//! [`NoteStore`] trait implementation for [`crate::sqlite_store::SqliteNoteStore`].

use crate::migrations::db_err;
use crate::sqlite_batch::{
    apply_blob_cleanup, delete_note_in_tx, delete_notebook_in_tx, sync_note_content_blob,
};
use crate::sqlite_entity_ops::{
    SaveNoteTxOptions, delete_shortcut_in_tx, delete_smart_notebook_in_tx, delete_todo_in_tx,
    load_settings_from_conn, restore_note_in_tx, save_note_in_tx, save_notebook_in_tx,
    save_settings_to_conn, save_shortcut_in_tx, save_smart_notebook_in_tx,
};
use crate::sqlite_mappers::{
    hydrate_note_summaries, row_to_note, row_to_note_summary_base, row_to_notebook,
    row_to_smart_notebook, row_to_todo,
};
use crate::sqlite_mutations::{
    enqueue_in_tx, upsert_attachment_stmt, upsert_tag_in_tx, upsert_todo_in_tx,
};
use crate::sqlite_remap::remap_all_tables_in_tx;
use crate::sqlite_search::order_clause;
use crate::sqlite_sidebar::{
    list_notebooks_fast, list_shortcuts_fast, list_smart_notebooks_fast, list_tags_fast,
    list_todos_fast,
};
use crate::sqlite_store::SqliteNoteStore;
use crate::sqlite_sync_meta;
use crate::sync_queue;
use ds_types::{
    Attachment, BlobStore, ConflictMarkResult, Note, NoteSortBy, NoteStore, NoteSummary,
    NoteSyncBase, Notebook, ObjectId, SearchQuery, Shortcut, SmartNotebook, SortDirection,
    StorageError, SyncActionKind, SyncConflictRecord, SyncQueueItem, Tag, Todo, UserSetting,
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::sync::atomic::Ordering as AtomicOrdering;

impl NoteStore for SqliteNoteStore {
    fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
        list_notebooks_fast(&*self.lock_conn()?)
    }

    fn get_notebook(&self, notebook_id: &ObjectId) -> Result<Option<Notebook>, StorageError> {
        let conn = self.lock_conn()?;
        conn.prepare_cached(
            "SELECT nb.object_id, nb.remote_object_id, nb.title, nb.owner, nb.owner_name,
                    nb.acl, nb.ver, nb.mtime, nb.ctime, nb.preset, nb.stack, nb.archive,
                    nb.perm, (SELECT COUNT(*) FROM note n WHERE n.parent_id = nb.object_id AND n.recycle = 0) AS item_count
             FROM notebook nb
             WHERE nb.object_id = ?1",
        )
        .map_err(db_err)?
        .query_row(params![notebook_id.as_str()], row_to_notebook)
        .optional()
        .map_err(db_err)
    }

    fn list_notes(
        &self,
        notebook_id: Option<&ObjectId>,
        recycle: bool,
        sort_by: NoteSortBy,
        direction: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let conn = self.lock_conn()?;
        let order = order_clause(sort_by, direction);
        let parent_str = notebook_id.map(ObjectId::as_str);
        let mut out = Vec::new();
        if let Some(nb) = parent_str {
            let sql = format!(
                "SELECT n.object_id, n.parent_id, n.title, n.brief, n.thumb_path,
                        n.mtime, n.ctime, n.recycle, n.encrypt, n.archive
                 FROM note n
                 WHERE n.parent_id = ?1 AND n.recycle = ?2 {order}"
            );
            let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
            let mut rows = stmt
                .query(params![nb, i64::from(recycle)])
                .map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                out.push(row_to_note_summary_base(row)?);
            }
        } else {
            let sql = format!(
                "SELECT n.object_id, n.parent_id, n.title, n.brief, n.thumb_path,
                        n.mtime, n.ctime, n.recycle, n.encrypt, n.archive
                 FROM note n
                 WHERE n.recycle = ?1 {order}"
            );
            let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
            let mut rows = stmt.query(params![i64::from(recycle)]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                out.push(row_to_note_summary_base(row)?);
            }
        }
        hydrate_note_summaries(&conn, &mut out, parent_str, Some(recycle))?;
        Ok(out)
    }

    fn get_note(&self, note_id: &ObjectId) -> Result<Note, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT object_id, remote_object_id, parent_id, title, brief, content,
                        thumb, thumb_path, thumb_url, source_url, latitude, longitude,
                        location, owner, owner_name, commit_msg, perm, acl, ver, mtime,
                        ctime, recycle, encrypt, token, individual_joined,
                        individual_shared, archive, empty
                 FROM note WHERE object_id = ?1",
            )
            .map_err(db_err)?;
        let mut rows = stmt.query(params![note_id.as_str()]).map_err(db_err)?;
        let row = rows
            .next()
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("note '{}'", note_id.as_str())))?;
        let mut note = row_to_note(&conn, row)?;
        if note.content.is_empty()
            && !note.empty
            && let Some(ref blobs) = self.blobs
            && let Ok(bytes) = blobs.get_note_content(note_id)
            && let Ok(html) = String::from_utf8(bytes)
        {
            note.content = html;
        }
        Ok(note)
    }

    fn save_note(&self, note: &Note, enqueue_sync: bool) -> Result<(), StorageError> {
        // `save_note` is a generic local write (tag renames, archive toggles, legacy imports,
        // server-version restore, …); it does NOT prove the note matches a server revision, so it
        // must never rewrite `note_sync_base`. Baselines are updated only by explicit
        // server-confirmed paths (pull batch, conflict resolution, push success, auto-merge).
        self.save_note_inner(
            note,
            enqueue_sync,
            enqueue_sync.then_some(None),
            false,
            false,
            &[],
        )
        .map(|_| ())
    }

    fn delete_note(
        &self,
        note_id: &ObjectId,
        permanent: bool,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let effects = delete_note_in_tx(&tx, note_id, permanent, enqueue_sync)?;
        tx.commit().map_err(db_err)?;
        if !permanent {
            self.apply_index_after_write(&conn, |idx| idx.set_note_recycled(note_id, true));
        } else {
            let mut has_after = None;
            self.apply_index_after_write(&conn, |idx| {
                idx.remove_note(note_id);
                has_after = Some(idx.has_files_fts_entries());
            });
            if let Some(flag) = has_after {
                self.files_fts_non_empty
                    .store(flag, AtomicOrdering::Release);
            } else if let Ok(has) = crate::sqlite_search::has_any_files_fts(&conn) {
                self.files_fts_non_empty.store(has, AtomicOrdering::Release);
            }
        }
        drop(conn);
        apply_blob_cleanup(self.blobs.as_ref(), &effects)
    }

    fn restore_note(&self, note_id: &ObjectId, enqueue_sync: bool) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        restore_note_in_tx(&tx, note_id, enqueue_sync)?;
        tx.commit().map_err(db_err)?;
        self.apply_index_after_write(&conn, |idx| idx.set_note_recycled(note_id, false));
        Ok(())
    }

    fn search_notes(&self, query: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError> {
        let conn = self.lock_conn()?;
        if let Some(guard) = self.ensure_search_index_guard(&conn)? {
            let idx = guard.as_ref().expect("index initialized");
            let search_att = self.search_attachment.load(AtomicOrdering::Acquire);
            return idx.search_summaries(&conn, query, search_att);
        }
        self.execute_direct_sql_under_conn(&conn, query, None)
    }

    fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
        list_tags_fast(&*self.lock_conn()?)
    }

    fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
        list_shortcuts_fast(&*self.lock_conn()?)
    }

    fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
        list_smart_notebooks_fast(&*self.lock_conn()?)
    }

    fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
        list_todos_fast(&*self.lock_conn()?)
    }

    fn save_todo(&self, todo: &Todo, enqueue_sync: bool) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let existed = upsert_todo_in_tx(&tx, todo)?;
        if enqueue_sync {
            let action = if existed || todo.remote_object_id.is_some() {
                SyncActionKind::SetTodo
            } else {
                SyncActionKind::CreateTodo
            };
            let payload =
                serde_json::to_string(todo).map_err(|e| StorageError::Serde(e.to_string()))?;
            enqueue_in_tx(&tx, action, &todo.object_id, &payload)?;
        }
        tx.commit().map_err(db_err)
    }

    fn save_attachment(&self, attachment: &Attachment) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        upsert_attachment_stmt(&conn, attachment)?;
        if self.has_live_search_index() {
            let cnt: i64 = conn
                .prepare_cached("SELECT COUNT(*) FROM file WHERE parent_id = ?1")
                .map_err(db_err)?
                .query_row(params![attachment.parent_id.as_str()], |row| row.get(0))
                .map_err(db_err)?;
            let att_count = usize::try_from(cnt.max(0)).unwrap_or(0);
            self.apply_index_after_write(&conn, |idx| {
                idx.update_attachment_count(&attachment.parent_id, att_count);
            });
        }
        Ok(())
    }

    fn peek_sync_head(&self, now_epoch: i64) -> Result<Option<SyncQueueItem>, StorageError> {
        sync_queue::peek_eligible_head(&*self.lock_conn()?, now_epoch)
    }

    fn enqueue_sync(&self, item: &SyncQueueItem) -> Result<i64, StorageError> {
        sync_queue::enqueue(&*self.lock_conn()?, item)
    }

    fn mark_sync_retry(&self, qid: i64, next_retry_at: i64, err: &str) -> Result<(), StorageError> {
        sync_queue::mark_retry(&*self.lock_conn()?, qid, next_retry_at, err)
    }

    fn complete_sync_item(&self, queue_id: i64) -> Result<(), StorageError> {
        sync_queue::complete(&*self.lock_conn()?, queue_id)
    }

    fn remap_local_id(
        &self,
        local_id: &ObjectId,
        remote_id: &ObjectId,
    ) -> Result<usize, StorageError> {
        if local_id == remote_id {
            return Ok(0);
        }
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let outcome = remap_all_tables_in_tx(&tx, local_id, remote_id)?;
        tx.commit().map_err(db_err)?;
        self.invalidate_search_index_under_conn(&conn, false);
        if let Some(ref blobs) = self.blobs {
            if outcome.note_remapped {
                blobs.rename_note_blobs(local_id, remote_id)?;
            }
            if outcome.file_remapped {
                blobs.rename_attachment_blob(local_id, remote_id)?;
            }
        }
        drop(conn);
        Ok(outcome.changed)
    }

    fn load_settings(&self) -> Result<UserSetting, StorageError> {
        load_settings_from_conn(&*self.lock_conn()?)
    }

    fn save_settings(&self, settings: &UserSetting) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        save_settings_to_conn(&conn, settings)?;
        self.search_attachment
            .store(settings.search_attachment, AtomicOrdering::Release);
        Ok(())
    }

    fn save_notebook(&self, notebook: &Notebook, enqueue_sync: bool) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        save_notebook_in_tx(&tx, notebook, enqueue_sync)?;
        tx.commit().map_err(db_err)?;
        self.apply_index_after_write(&conn, |idx| idx.upsert_notebook(notebook));
        Ok(())
    }

    fn delete_notebook(
        &self,
        notebook_id: &ObjectId,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let effects = delete_notebook_in_tx(&tx, notebook_id, enqueue_sync)?;
        tx.commit().map_err(db_err)?;
        self.invalidate_search_index_under_conn(&conn, true);
        drop(conn);
        apply_blob_cleanup(self.blobs.as_ref(), &effects)
    }

    fn get_smart_notebook(
        &self,
        smart_id: &ObjectId,
    ) -> Result<Option<SmartNotebook>, StorageError> {
        let conn = self.lock_conn()?;
        conn.prepare_cached(
            "SELECT object_id, remote_object_id, title, owner, owner_name, acl,
                    mtime, ctime, link_id, query, category, perm
             FROM smart_notebook
             WHERE object_id = ?1",
        )
        .map_err(db_err)?
        .query_row(params![smart_id.as_str()], row_to_smart_notebook)
        .optional()
        .map_err(db_err)
    }

    fn get_todo(&self, todo_id: &ObjectId) -> Result<Option<Todo>, StorageError> {
        let conn = self.lock_conn()?;
        conn.prepare_cached(
            "SELECT object_id, remote_object_id, title, done, due_date, priority,
                    reminder_offset, note_id, new_add, star, parent_id, comment, subtasks_json
             FROM todo
             WHERE object_id = ?1",
        )
        .map_err(db_err)?
        .query_row(params![todo_id.as_str()], row_to_todo)
        .optional()
        .map_err(db_err)
    }

    fn save_smart_notebook(
        &self,
        smart: &SmartNotebook,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        save_smart_notebook_in_tx(&tx, smart, enqueue_sync)?;
        tx.commit().map_err(db_err)
    }

    fn delete_smart_notebook(&self, id: &ObjectId, enqueue_sync: bool) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        delete_smart_notebook_in_tx(&tx, id, enqueue_sync)?;
        tx.commit().map_err(db_err)
    }

    fn save_shortcut(&self, shortcut: &Shortcut, enqueue_sync: bool) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        save_shortcut_in_tx(&tx, shortcut, enqueue_sync)?;
        tx.commit().map_err(db_err)
    }

    fn delete_shortcut(
        &self,
        ref_id: &str,
        category: &str,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        delete_shortcut_in_tx(&tx, ref_id, category, enqueue_sync)?;
        tx.commit().map_err(db_err)
    }

    fn delete_todo(&self, todo_id: &ObjectId, enqueue_sync: bool) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        delete_todo_in_tx(&tx, todo_id, enqueue_sync)?;
        tx.commit().map_err(db_err)
    }

    fn save_tag(&self, tag: &Tag) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        upsert_tag_in_tx(&tx, tag)?;
        tx.commit().map_err(db_err)?;
        self.invalidate_search_index_under_conn(&conn, false);
        Ok(())
    }

    fn delete_tag(&self, tag_id: &str) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.prepare_cached("DELETE FROM mapper_tag_note WHERE tag_id = ?1")
            .map_err(db_err)?
            .execute(params![tag_id])
            .map_err(db_err)?;
        tx.prepare_cached("DELETE FROM tag WHERE tag_id = ?1")
            .map_err(db_err)?
            .execute(params![tag_id])
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        self.invalidate_search_index_under_conn(&conn, false);
        Ok(())
    }

    fn update_note_remote_ver(&self, note_id: &ObjectId, ver: &str) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let affected = tx
            .prepare_cached("UPDATE note SET ver = ?1 WHERE object_id = ?2")
            .map_err(db_err)?
            .execute(params![ver, note_id.as_str()])
            .map_err(db_err)?;
        if affected == 0 {
            return Err(StorageError::NotFound(format!(
                "note '{}'",
                note_id.as_str()
            )));
        }
        sqlite_sync_meta::update_note_sync_base_ver_in_tx(&tx, note_id, ver)?;
        tx.commit().map_err(db_err)
    }

    fn apply_pull_snapshot_batch(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        tags: &[Tag],
        shortcuts: &[Shortcut],
        smarts: &[SmartNotebook],
        todos: &[Todo],
        pruned_note_ids: &[ObjectId],
    ) -> Result<(), StorageError> {
        self.apply_pull_snapshot_batch_inner(
            notebooks,
            notes,
            tags,
            shortcuts,
            smarts,
            todos,
            pruned_note_ids,
            false,
            true,
        )
    }

    fn apply_pull_snapshot_batch_guarded(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        tags: &[Tag],
        shortcuts: &[Shortcut],
        smarts: &[SmartNotebook],
        todos: &[Todo],
        pruned_note_ids: &[ObjectId],
    ) -> Result<(), StorageError> {
        self.apply_pull_snapshot_batch_inner(
            notebooks,
            notes,
            tags,
            shortcuts,
            smarts,
            todos,
            pruned_note_ids,
            true,
            true,
        )
    }

    fn apply_pull_notes_partial(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        tags: &[Tag],
    ) -> Result<bool, StorageError> {
        self.apply_pull_snapshot_batch_inner(
            notebooks,
            notes,
            tags,
            &[],
            &[],
            &[],
            &[],
            true,
            false,
        )?;
        Ok(true)
    }

    fn pending_sync_sources(&self) -> Result<std::collections::HashSet<String>, StorageError> {
        sync_queue::pending_source_ids(&*self.lock_conn()?)
    }

    fn pending_notebook_deletions(
        &self,
    ) -> Result<std::collections::HashSet<ObjectId>, StorageError> {
        sync_queue::pending_notebook_deletions(&*self.lock_conn()?)
    }

    fn list_note_sync_meta(
        &self,
    ) -> Result<std::collections::HashMap<ObjectId, (String, Option<String>)>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare_cached("SELECT object_id, ver, thumb FROM note")
            .map_err(db_err)?;
        let mut rows = stmt.query([]).map_err(db_err)?;
        let mut meta = std::collections::HashMap::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            let object_id: String = row.get(0).map_err(db_err)?;
            let ver: String = row.get(1).map_err(db_err)?;
            let thumb: Option<String> = row.get(2).map_err(db_err)?;
            meta.insert(ObjectId::from(object_id), (ver, thumb));
        }
        Ok(meta)
    }

    fn list_shared_note_ids(&self) -> Result<std::collections::HashSet<ObjectId>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT object_id FROM note
                 WHERE recycle = 0 AND (individual_shared = 1 OR individual_joined = 1)",
            )
            .map_err(db_err)?;
        let mut rows = stmt.query([]).map_err(db_err)?;
        let mut shared = std::collections::HashSet::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            let object_id: String = row.get(0).map_err(db_err)?;
            shared.insert(ObjectId::from(object_id));
        }
        Ok(shared)
    }

    fn sync_queue_len(&self) -> Result<usize, StorageError> {
        sync_queue::queue_len(&*self.lock_conn()?)
    }

    fn reset_sync_backoff(&self) -> Result<usize, StorageError> {
        sync_queue::reset_backoff(&*self.lock_conn()?)
    }

    fn enqueue_ai_jobs(
        &self,
        jobs: &[ds_types::AiBackgroundJobDraft],
    ) -> Result<usize, StorageError> {
        let mut conn = self.lock_conn()?;
        crate::sqlite_ai_jobs::enqueue_ai_jobs_conn(&mut conn, jobs)
    }

    fn list_ai_jobs(&self, limit: usize) -> Result<Vec<ds_types::AiBackgroundJob>, StorageError> {
        crate::sqlite_ai_jobs::list_ai_jobs_conn(&*self.lock_conn()?, limit)
    }

    fn claim_next_ai_job(&self) -> Result<Option<ds_types::AiBackgroundJob>, StorageError> {
        let mut conn = self.lock_conn()?;
        crate::sqlite_ai_jobs::claim_next_ai_job_conn(&mut conn)
    }

    fn reset_running_ai_jobs(&self) -> Result<usize, StorageError> {
        let mut conn = self.lock_conn()?;
        crate::sqlite_ai_jobs::reset_running_ai_jobs_conn(&mut conn)
    }

    fn complete_ai_job(
        &self,
        job_id: i64,
        note_id: &ObjectId,
        kind: ds_types::AiBgTaskKind,
        note_mtime: i64,
        error_msg: Option<&str>,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        crate::sqlite_ai_jobs::complete_ai_job_conn(
            &mut conn, job_id, note_id, kind, note_mtime, error_msg,
        )
    }

    fn set_ai_note_state(
        &self,
        note_id: &ObjectId,
        kind: ds_types::AiBgTaskKind,
        note_mtime: i64,
        error_msg: Option<&str>,
    ) -> Result<(), StorageError> {
        crate::sqlite_ai_jobs::set_ai_note_state_conn(
            &*self.lock_conn()?,
            note_id,
            kind,
            note_mtime,
            error_msg,
        )
    }

    fn retry_failed_ai_jobs(
        &self,
        kind: Option<ds_types::AiBgTaskKind>,
    ) -> Result<usize, StorageError> {
        let mut conn = self.lock_conn()?;
        crate::sqlite_ai_jobs::retry_failed_ai_jobs_conn(&mut conn, kind)
    }

    fn clear_finished_ai_jobs(&self) -> Result<usize, StorageError> {
        crate::sqlite_ai_jobs::clear_finished_ai_jobs_conn(&*self.lock_conn()?)
    }

    fn cancel_queued_ai_jobs(
        &self,
        kind: Option<ds_types::AiBgTaskKind>,
    ) -> Result<usize, StorageError> {
        crate::sqlite_ai_jobs::cancel_queued_ai_jobs_conn(&*self.lock_conn()?, kind)
    }

    fn list_ai_note_states(&self) -> Result<Vec<ds_types::AiNoteTaskState>, StorageError> {
        crate::sqlite_ai_jobs::list_ai_note_states_conn(&*self.lock_conn()?)
    }

    fn ai_job_queue_counts(&self) -> Result<ds_types::AiJobQueueCounts, StorageError> {
        crate::sqlite_ai_jobs::ai_job_queue_counts_conn(&*self.lock_conn()?)
    }

    fn list_failed_ai_job_note_ids(
        &self,
        kind: ds_types::AiBgTaskKind,
    ) -> Result<std::collections::HashSet<ObjectId>, StorageError> {
        crate::sqlite_ai_jobs::list_failed_ai_job_note_ids_conn(&*self.lock_conn()?, kind)
    }

    fn advance_fresh_ai_note_states(
        &self,
        note_id: &ObjectId,
        prev_mtime: i64,
        new_mtime: i64,
    ) -> Result<usize, StorageError> {
        let mut conn = self.lock_conn()?;
        crate::sqlite_ai_jobs::advance_fresh_ai_note_states_conn(
            &mut conn, note_id, prev_mtime, new_mtime,
        )
    }

    fn list_non_writable_or_encrypted_note_ids(
        &self,
    ) -> Result<std::collections::HashSet<ObjectId>, StorageError> {
        self.list_non_writable_or_encrypted_note_ids_inner()
    }

    fn peek_sync_head_with_revision(
        &self,
        now_epoch: i64,
    ) -> Result<Option<(SyncQueueItem, i64)>, StorageError> {
        sync_queue::peek_eligible_head_with_revision(&*self.lock_conn()?, now_epoch)
    }

    fn complete_sync_item_checked(
        &self,
        queue_id: i64,
        expected_revision: i64,
        sent_deleted_attachments: &[String],
        remapped_from_create: bool,
    ) -> Result<bool, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let completed = sync_queue::complete_checked_in_tx(
            &tx,
            queue_id,
            expected_revision,
            sent_deleted_attachments,
            remapped_from_create,
        )?;
        tx.commit().map_err(db_err)?;
        Ok(completed)
    }

    fn mark_sync_conflict(
        &self,
        queue_id: i64,
        expected_revision: i64,
        record: &SyncConflictRecord,
    ) -> Result<ConflictMarkResult, StorageError> {
        let mut conn = self.lock_conn()?;
        sync_queue::mark_conflict(&mut conn, queue_id, expected_revision, record)
    }

    fn list_sync_conflicts(&self) -> Result<Vec<SyncConflictRecord>, StorageError> {
        sync_queue::list_conflicts(&*self.lock_conn()?)
    }

    fn get_sync_conflict_for_note(
        &self,
        note_id: &ObjectId,
    ) -> Result<Option<SyncConflictRecord>, StorageError> {
        sync_queue::get_conflict_for_note(&*self.lock_conn()?, note_id)
    }

    fn clear_sync_conflict_for_note(&self, note_id: &ObjectId) -> Result<usize, StorageError> {
        sync_queue::clear_conflict_for_note(&*self.lock_conn()?, note_id)
    }

    fn pending_non_conflict_sync_len(&self) -> Result<usize, StorageError> {
        sync_queue::pending_non_conflict_len(&*self.lock_conn()?)
    }

    fn sync_conflict_count(&self) -> Result<usize, StorageError> {
        sync_queue::conflict_count(&*self.lock_conn()?)
    }

    fn get_note_sync_base(&self, note_id: &ObjectId) -> Result<Option<NoteSyncBase>, StorageError> {
        sqlite_sync_meta::get_note_sync_base_in_conn(&*self.lock_conn()?, note_id)
    }

    fn save_note_sync_base(&self, base: &NoteSyncBase) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        sqlite_sync_meta::upsert_note_sync_base_in_tx(&tx, base)?;
        tx.commit().map_err(db_err)
    }

    fn resolve_remapped_id(&self, id: &ObjectId) -> Result<Option<ObjectId>, StorageError> {
        sqlite_sync_meta::resolve_remapped_id_in_conn(&*self.lock_conn()?, id)
    }

    fn save_note_resolving_conflict(
        &self,
        note: &Note,
        enqueue_sync: bool,
        deleted_attachments: &[String],
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let capture = self.has_live_search_index();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        sync_queue::delete_note_actions_for_source_in_tx(&tx, &note.object_id)?;
        let (outcome, _, effective) = save_note_in_tx(
            &tx,
            note,
            SaveNoteTxOptions {
                record_snapshot: enqueue_sync,
                sync_ver: enqueue_sync.then_some(Some(note.ver.as_str())),
                force_ver: true,
                update_sync_base: !enqueue_sync,
                update_sync_base_ver: enqueue_sync,
                extra_deleted_attachments: deleted_attachments,
                capture_index_fields: capture,
            },
        )?;
        tx.commit().map_err(db_err)?;
        self.apply_note_upsert_to_index(&conn, &effective, &outcome);
        drop(conn);
        sync_note_content_blob(self.blobs.as_ref(), &effective)?;
        apply_blob_cleanup(
            self.blobs.as_ref(),
            &crate::sqlite_batch::BatchBlobEffects {
                deleted_file_ids: outcome.removed_files,
                ..Default::default()
            },
        )
    }

    fn commit_auto_merged_note(
        &self,
        queue_id: i64,
        expected_revision: i64,
        merged: &Note,
        sent_deleted_attachments: &[String],
        _now_epoch: i64,
    ) -> Result<bool, StorageError> {
        let mut conn = self.lock_conn()?;
        let capture = self.has_live_search_index();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;

        let current_row: Option<(i64, String)> = tx
            .prepare_cached("SELECT revision, status FROM sync WHERE id = ?1")
            .map_err(db_err)?
            .query_row(params![queue_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(db_err)?;
        let has_other_note_sync =
            sync_queue::has_note_sync_for_source_in_tx(&tx, &merged.object_id, Some(queue_id))?;
        let note_exists: bool = tx
            .prepare_cached("SELECT 1 FROM note WHERE object_id = ?1")
            .map_err(db_err)?
            .query_row(params![merged.object_id.as_str()], |_| Ok(()))
            .optional()
            .map_err(db_err)?
            .is_some();

        let can_write_merged = note_exists
            && !has_other_note_sync
            && current_row
                .as_ref()
                .is_some_and(|(rev, status)| *rev == expected_revision && status == "pending");

        if can_write_merged {
            sync_queue::complete(&tx, queue_id)?;
            let (outcome, _, effective) = save_note_in_tx(
                &tx,
                merged,
                SaveNoteTxOptions {
                    record_snapshot: false,
                    sync_ver: None,
                    force_ver: true,
                    update_sync_base: true,
                    update_sync_base_ver: false,
                    extra_deleted_attachments: &[],
                    capture_index_fields: capture,
                },
            )?;
            tx.commit().map_err(db_err)?;
            self.apply_note_upsert_to_index(&conn, &effective, &outcome);
            drop(conn);
            sync_note_content_blob(self.blobs.as_ref(), &effective)?;
            apply_blob_cleanup(
                self.blobs.as_ref(),
                &crate::sqlite_batch::BatchBlobEffects {
                    deleted_file_ids: outcome.removed_files,
                    ..Default::default()
                },
            )?;
            Ok(true)
        } else {
            // Preserve the pre-merge `note.ver` and `note_sync_base` so any unmerged concurrent
            // local edit still triggers 1064 against the NAS merged revision rather than silently
            // clobbering server edits.
            if current_row
                .as_ref()
                .is_some_and(|(_, status)| status != "conflict")
            {
                sync_queue::complete_checked_in_tx(
                    &tx,
                    queue_id,
                    expected_revision,
                    sent_deleted_attachments,
                    false,
                )?;
            }
            tx.commit().map_err(db_err)?;
            Ok(false)
        }
    }

    fn update_attachment_remote_meta(
        &self,
        note_id: &ObjectId,
        file_id: &ObjectId,
        remote_file_id: &ObjectId,
        md5: Option<&str>,
    ) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let affected = conn
            .prepare_cached(
                "UPDATE file
                 SET remote_file_id = ?1,
                     md5 = COALESCE(?2, md5),
                     progress = 100
                 WHERE file_id = ?3 AND parent_id = ?4",
            )
            .map_err(db_err)?
            .execute(params![
                remote_file_id.as_str(),
                md5.filter(|s| !s.is_empty()),
                file_id.as_str(),
                note_id.as_str(),
            ])
            .map_err(db_err)?;
        Ok(affected > 0)
    }

    fn try_acquire_sync_lease(
        &self,
        owner: &str,
        now_epoch: i64,
        ttl_secs: i64,
    ) -> Result<bool, StorageError> {
        let mut conn = self.lock_conn()?;
        sqlite_sync_meta::try_acquire_sync_lease(&mut conn, owner, now_epoch, ttl_secs)
    }

    fn renew_sync_lease(
        &self,
        owner: &str,
        now_epoch: i64,
        ttl_secs: i64,
    ) -> Result<bool, StorageError> {
        let mut conn = self.lock_conn()?;
        sqlite_sync_meta::renew_sync_lease(&mut conn, owner, now_epoch, ttl_secs)
    }

    fn release_sync_lease(&self, owner: &str) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        sqlite_sync_meta::release_sync_lease(&mut conn, owner)
    }

    fn list_eligible_sync_batch(
        &self,
        now_epoch: i64,
        limit: usize,
    ) -> Result<Vec<(SyncQueueItem, i64)>, StorageError> {
        sync_queue::list_eligible_batch(&*self.lock_conn()?, now_epoch, limit)
    }

    fn supports_batch_push_commit(&self) -> bool {
        true
    }

    fn apply_sync_batch_writes(
        &self,
        writes: &[ds_types::SyncBatchWrite],
    ) -> Result<(), StorageError> {
        if writes.is_empty() {
            return Ok(());
        }
        let effects = crate::sqlite_push_batch::apply_sync_batch_writes_conn(self, writes)?;
        crate::sqlite_push_batch::finish_push_effects(self, effects);
        Ok(())
    }
}

impl SqliteNoteStore {
    #[allow(clippy::too_many_arguments)]
    fn apply_pull_snapshot_batch_inner(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        tags: &[Tag],
        shortcuts: &[Shortcut],
        smarts: &[SmartNotebook],
        todos: &[Todo],
        pruned_note_ids: &[ObjectId],
        preserve_pending: bool,
        prune_stale: bool,
    ) -> Result<(), StorageError> {
        let precomputed_fts = crate::sqlite_batch::precompute_note_fts_batch(notes);
        let mut conn = self.lock_conn()?;
        let capture = self.has_live_search_index();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let effects = crate::sqlite_batch::apply_pull_snapshot_batch_with_tokens_in_tx(
            &tx,
            notebooks,
            notes,
            &precomputed_fts,
            tags,
            shortcuts,
            smarts,
            todos,
            pruned_note_ids,
            preserve_pending,
            prune_stale,
            capture,
        )?;
        tx.commit().map_err(db_err)?;
        // Search-index maintenance: small incremental deltas update in place; larger pulls mark
        // the index stale so it rebuilds in one bulk pass on next search instead of blocking sync.
        let total_changes = effects.deleted_note_ids.len() + effects.upserted_notes.len();
        if !effects.touched_collections && total_changes <= 32 {
            for note_id in &effects.deleted_note_ids {
                self.apply_index_after_write(&conn, |idx| idx.remove_note(note_id));
            }
            for (idx, outcome) in &effects.upserted_notes {
                self.apply_note_upsert_to_index(&conn, &notes[*idx], outcome);
            }
            let has_removed_files = !effects.deleted_file_ids.is_empty()
                || effects
                    .upserted_notes
                    .iter()
                    .any(|(_, o)| !o.removed_files.is_empty());
            if has_removed_files && let Ok(has) = crate::sqlite_search::has_any_files_fts(&conn) {
                self.files_fts_non_empty
                    .store(has, std::sync::atomic::Ordering::Release);
            }
        } else {
            self.invalidate_search_index_under_conn(&conn, true);
        }
        drop(conn);
        crate::sqlite_batch::sync_note_content_blobs_parallel(
            &self.blobs,
            notes,
            &effects.skipped_note_ids,
        )?;
        apply_blob_cleanup(self.blobs.as_ref(), &effects)
    }
}
