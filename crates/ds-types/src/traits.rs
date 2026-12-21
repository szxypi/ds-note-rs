//! Cross-crate storage, blob, vault, and sync boundary traits.

use crate::ai_models::{
    AiBackgroundJob, AiBackgroundJobDraft, AiBgTaskKind, AiJobQueueCounts, AiNoteTaskState,
};
use crate::error::StorageError;
use crate::id::ObjectId;
use crate::models::{
    Attachment, Note, NoteSortBy, NoteSummary, Notebook, SearchQuery, Shortcut, SmartNotebook,
    SortDirection, Tag, Todo, UserSetting,
};
use crate::sync_types::{ServerInfo, SyncQueueItem, TlsPinRecord};

/// Persistent relational + full-text storage contract implemented by `ds-storage`.
pub trait NoteStore: Send + Sync {
    /// Lists all notebooks ordered by stack and title.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the underlying database query fails.
    fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError>;

    /// Lists note summaries matching optional notebook/tag/recycle filters.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the query fails.
    fn list_notes(
        &self,
        notebook_id: Option<&ObjectId>,
        recycle: bool,
        sort_by: NoteSortBy,
        direction: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError>;

    /// Loads a full note record (including HTML body and attachments).
    ///
    /// # Errors
    /// Returns [`StorageError::NotFound`] if the note does not exist.
    fn get_note(&self, note_id: &ObjectId) -> Result<Note, StorageError>;

    /// Creates or updates a note in SQLite + FTS5 and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the transaction fails.
    fn save_note(&self, note: &Note, enqueue_sync: bool) -> Result<(), StorageError>;

    /// Soft-deletes or permanently deletes a note and its local blobs.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deletion fails.
    fn delete_note(
        &self,
        note_id: &ObjectId,
        permanent: bool,
        enqueue_sync: bool,
    ) -> Result<(), StorageError>;

    /// Restores a note from the Recycle Bin.
    ///
    /// # Errors
    /// Returns [`StorageError`] if restoration fails.
    fn restore_note(&self, note_id: &ObjectId, enqueue_sync: bool) -> Result<(), StorageError>;

    /// Executes an FTS5 + metadata search query.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the search query fails.
    fn search_notes(&self, query: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError>;

    /// Lists all tags with active note counts.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the query fails.
    fn list_tags(&self) -> Result<Vec<Tag>, StorageError>;

    /// Lists all pinned shortcuts.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the query fails.
    fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError>;

    /// Lists all smart notebooks.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the query fails.
    fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError>;

    /// Lists all to-do tasks.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the query fails.
    fn list_todos(&self) -> Result<Vec<Todo>, StorageError>;

    /// Creates or updates a to-do task.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    fn save_todo(&self, todo: &Todo, enqueue_sync: bool) -> Result<(), StorageError>;

    /// Persists attachment metadata row.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    fn save_attachment(&self, attachment: &Attachment) -> Result<(), StorageError>;

    /// Returns the oldest eligible sync queue item ready at `now_epoch`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the queue read fails.
    fn peek_sync_head(&self, now_epoch: i64) -> Result<Option<SyncQueueItem>, StorageError>;

    /// Enqueues a new offline mutation.
    ///
    /// # Errors
    /// Returns [`StorageError`] if insertion fails.
    fn enqueue_sync(&self, item: &SyncQueueItem) -> Result<i64, StorageError>;

    /// Records a retry backoff delay after a failed sync attempt.
    ///
    /// # Errors
    /// Returns [`StorageError`] if update fails.
    fn mark_sync_retry(
        &self,
        queue_id: i64,
        next_retry_at: i64,
        error_msg: &str,
    ) -> Result<(), StorageError>;

    /// Removes a successfully pushed sync item.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deletion fails.
    fn complete_sync_item(&self, queue_id: i64) -> Result<(), StorageError>;

    /// Rewrites references to a local ID inside pending `sync` rows once synced to server.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the rewrite transaction fails.
    fn remap_local_id(
        &self,
        local_id: &ObjectId,
        remote_id: &ObjectId,
    ) -> Result<usize, StorageError>;

    /// Loads persisted user settings.
    ///
    /// # Errors
    /// Returns [`StorageError`] if loading fails.
    fn load_settings(&self) -> Result<UserSetting, StorageError>;

    /// Persists user settings.
    ///
    /// # Errors
    /// Returns [`StorageError`] if saving fails.
    fn save_settings(&self, settings: &UserSetting) -> Result<(), StorageError>;

    /// Creates or updates a notebook and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    fn save_notebook(&self, _notebook: &Notebook, _enqueue_sync: bool) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Deletes a notebook and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deletion fails.
    fn delete_notebook(
        &self,
        _notebook_id: &ObjectId,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Creates or updates a smart notebook and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    fn save_smart_notebook(
        &self,
        _smart: &SmartNotebook,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Deletes a smart notebook and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deletion fails.
    fn delete_smart_notebook(
        &self,
        _id: &ObjectId,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Creates or updates a shortcut and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    fn save_shortcut(&self, _shortcut: &Shortcut, _enqueue_sync: bool) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Deletes a shortcut by reference ID and category, optionally enqueueing a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deletion fails.
    fn delete_shortcut(
        &self,
        _ref_id: &str,
        _category: &str,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Deletes a to-do task and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deletion fails.
    fn delete_todo(&self, _todo_id: &ObjectId, _enqueue_sync: bool) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Persists a tag record.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    fn save_tag(&self, _tag: &Tag) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Deletes a tag record by tag ID.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deletion fails.
    fn delete_tag(&self, _tag_id: &str) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Loads a single notebook by ID.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the underlying lookup fails.
    fn get_notebook(&self, id: &ObjectId) -> Result<Option<Notebook>, StorageError> {
        Ok(self
            .list_notebooks()?
            .into_iter()
            .find(|nb| &nb.object_id == id))
    }

    /// Loads a single to-do task by ID.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the underlying lookup fails.
    fn get_todo(&self, id: &ObjectId) -> Result<Option<Todo>, StorageError> {
        Ok(self.list_todos()?.into_iter().find(|t| &t.object_id == id))
    }

    /// Loads a single smart notebook by ID.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the underlying lookup fails.
    fn get_smart_notebook(&self, id: &ObjectId) -> Result<Option<SmartNotebook>, StorageError> {
        Ok(self
            .list_smart_notebooks()?
            .into_iter()
            .find(|s| &s.object_id == id))
    }

    /// Updates the stored remote `ver` token for a synced note.
    ///
    /// # Errors
    /// Returns [`StorageError`] if update fails.
    fn update_note_remote_ver(&self, _note_id: &ObjectId, _ver: &str) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Atomically applies a full pull-snapshot batch from server sync.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the batch transaction fails.
    #[allow(clippy::too_many_arguments)]
    fn apply_pull_snapshot_batch(
        &self,
        _notebooks: &[Notebook],
        _notes: &[Note],
        _tags: &[Tag],
        _shortcuts: &[Shortcut],
        _smarts: &[SmartNotebook],
        _todos: &[Todo],
        _pruned_note_ids: &[ObjectId],
    ) -> Result<(), StorageError> {
        Err(StorageError::Database("unimplemented".into()))
    }

    /// Atomically applies a full pull-snapshot batch while protecting any entities
    /// that have newly enqueued offline mutations in `sync` (preventing concurrent
    /// edits made during an in-flight pull from being overwritten or pruned).
    ///
    /// # Errors
    /// Returns [`StorageError`] if the batch transaction fails.
    #[allow(clippy::too_many_arguments)]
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
        self.apply_pull_snapshot_batch(
            notebooks,
            notes,
            tags,
            shortcuts,
            smarts,
            todos,
            pruned_note_ids,
        )
    }

    /// Lists `(ver, thumb)` sync metadata keyed by `object_id` across active and recycled notes.
    ///
    /// # Errors
    /// Returns [`StorageError`] if listing or loading notes fails.
    fn list_note_sync_meta(
        &self,
    ) -> Result<std::collections::HashMap<ObjectId, (String, Option<String>)>, StorageError> {
        let mut meta = std::collections::HashMap::new();
        for recycle in [false, true] {
            let summaries = self.list_notes(None, recycle, NoteSortBy::Mtime, SortDirection::Desc)?;
            meta.reserve(summaries.len());
            for summary in summaries {
                let note = self.get_note(&summary.object_id)?;
                meta.insert(note.object_id, (note.ver, note.thumb));
            }
        }
        Ok(meta)
    }

    /// Lists object IDs of active (non-recycled) notes with `individual_shared` or `individual_joined`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if listing or loading notes fails.
    fn list_shared_note_ids(&self) -> Result<std::collections::HashSet<ObjectId>, StorageError> {
        let summaries = self.list_notes(None, false, NoteSortBy::Mtime, SortDirection::Desc)?;
        let mut shared = std::collections::HashSet::new();
        for summary in summaries {
            let note = self.get_note(&summary.object_id)?;
            if note.individual_shared || note.individual_joined {
                shared.insert(note.object_id);
            }
        }
        Ok(shared)
    }

    /// Returns the number of pending mutations waiting in the persistent sync queue.
    ///
    /// # Errors
    /// Returns [`StorageError`] if reading queue status fails.
    fn sync_queue_len(&self) -> Result<usize, StorageError> {
        Ok(usize::from(self.peek_sync_head(i64::MAX)?.is_some()))
    }

    /// Clears transient retry backoff timers on queued sync items so recovery can drain immediately.
    ///
    /// # Errors
    /// Returns [`StorageError`] if updating the queue fails.
    fn reset_sync_backoff(&self) -> Result<usize, StorageError> {
        Ok(0)
    }

    /// Enqueues persistent background AI jobs (deduplicated per active `(note_id, kind, target_lang)`).
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    fn enqueue_ai_jobs(&self, _jobs: &[AiBackgroundJobDraft]) -> Result<usize, StorageError> {
        Ok(0)
    }

    /// Lists recent background AI jobs ordered with active/queued jobs first.
    ///
    /// # Errors
    /// Returns [`StorageError`] if querying fails.
    fn list_ai_jobs(&self, _limit: usize) -> Result<Vec<AiBackgroundJob>, StorageError> {
        Ok(Vec::new())
    }

    /// Atomically claims the oldest queued background AI job and marks it `running`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if querying or updating fails.
    fn claim_next_ai_job(&self) -> Result<Option<AiBackgroundJob>, StorageError> {
        Ok(None)
    }

    /// Resets any `running` background AI jobs left open by an interrupted session back to `queued`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if updating fails.
    fn reset_running_ai_jobs(&self) -> Result<usize, StorageError> {
        Ok(0)
    }

    /// Records completion or failure of a background AI job and updates per-note AI state.
    ///
    /// # Errors
    /// Returns [`StorageError`] if updating fails.
    fn complete_ai_job(
        &self,
        _job_id: i64,
        _note_id: &ObjectId,
        _kind: AiBgTaskKind,
        _note_mtime: i64,
        _error_msg: Option<&str>,
    ) -> Result<(), StorageError> {
        Ok(())
    }

    /// Marks per-note AI processing status directly (e.g. after single-note UI AI actions).
    ///
    /// # Errors
    /// Returns [`StorageError`] if updating fails.
    fn set_ai_note_state(
        &self,
        _note_id: &ObjectId,
        _kind: AiBgTaskKind,
        _note_mtime: i64,
        _error_msg: Option<&str>,
    ) -> Result<(), StorageError> {
        Ok(())
    }

    /// Re-queues failed background AI jobs (optionally filtered to `kind`).
    ///
    /// # Errors
    /// Returns [`StorageError`] if updating fails.
    fn retry_failed_ai_jobs(&self, _kind: Option<AiBgTaskKind>) -> Result<usize, StorageError> {
        Ok(0)
    }

    /// Removes completed/failed history rows from the background AI queue.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deleting fails.
    fn clear_finished_ai_jobs(&self) -> Result<usize, StorageError> {
        Ok(0)
    }

    /// Cancels queued (waiting) background AI jobs (optionally filtered to `kind`).
    ///
    /// # Errors
    /// Returns [`StorageError`] if deleting fails.
    fn cancel_queued_ai_jobs(&self, _kind: Option<AiBgTaskKind>) -> Result<usize, StorageError> {
        Ok(0)
    }

    /// Lists all persisted per-note AI task states.
    ///
    /// # Errors
    /// Returns [`StorageError`] if querying fails.
    fn list_ai_note_states(&self) -> Result<Vec<AiNoteTaskState>, StorageError> {
        Ok(Vec::new())
    }

    /// Returns exact row counts grouped by job status across the entire AI job queue.
    ///
    /// # Errors
    /// Returns [`StorageError`] if querying fails.
    fn ai_job_queue_counts(&self) -> Result<AiJobQueueCounts, StorageError> {
        Ok(AiJobQueueCounts::default())
    }

    /// Lists distinct note IDs that have a failed background job for `kind`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if querying fails.
    fn list_failed_ai_job_note_ids(
        &self,
        _kind: AiBgTaskKind,
    ) -> Result<std::collections::HashSet<ObjectId>, StorageError> {
        Ok(std::collections::HashSet::new())
    }

    /// Carries forward `succeeded` per-note AI states that were fresh at `prev_mtime`
    /// to `new_mtime` when an automated AI write-back advances the note's `mtime`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if updating fails.
    fn advance_fresh_ai_note_states(
        &self,
        _note_id: &ObjectId,
        _prev_mtime: i64,
        _new_mtime: i64,
    ) -> Result<usize, StorageError> {
        Ok(0)
    }

    /// Returns IDs of notes that are read-only, recycled, archived, or encrypted.
    ///
    /// # Errors
    /// Returns [`StorageError`] if querying fails.
    fn list_non_writable_or_encrypted_note_ids(
        &self,
    ) -> Result<std::collections::HashSet<ObjectId>, StorageError> {
        Ok(std::collections::HashSet::new())
    }
}

/// Atomic local filesystem storage for note HTML, thumbnails, and attachments.
pub trait BlobStore: Send + Sync {
    /// Atomically writes note HTML bytes and returns the relative blob path.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] on disk errors.
    fn put_note_content(&self, note_id: &ObjectId, html: &[u8]) -> Result<String, StorageError>;

    /// Reads note HTML bytes for `note_id`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if missing or unreadable.
    fn get_note_content(&self, note_id: &ObjectId) -> Result<Vec<u8>, StorageError>;

    /// Deletes note HTML and thumbnail blobs for `note_id` (fixing legacy orphan leaks).
    ///
    /// # Errors
    /// Returns [`StorageError`] on I/O failure.
    fn delete_note_blobs(&self, note_id: &ObjectId) -> Result<(), StorageError>;

    /// Atomically stores an attachment payload and returns its relative path.
    ///
    /// # Errors
    /// Returns [`StorageError`] on I/O failure.
    fn put_attachment(&self, file_id: &ObjectId, bytes: &[u8]) -> Result<String, StorageError>;

    /// Reads an attachment payload by `file_id`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if missing or unreadable.
    fn get_attachment(&self, file_id: &ObjectId) -> Result<Vec<u8>, StorageError>;

    /// Reads at most `max_bytes` from the start of an attachment payload.
    ///
    /// # Errors
    /// Returns [`StorageError`] if missing or unreadable.
    fn read_attachment_prefix(
        &self,
        file_id: &ObjectId,
        max_bytes: usize,
    ) -> Result<Vec<u8>, StorageError> {
        let mut bytes = self.get_attachment(file_id)?;
        bytes.truncate(max_bytes);
        Ok(bytes)
    }

    /// Stores a note thumbnail PNG and returns its relative path.
    ///
    /// # Errors
    /// Returns [`StorageError`] on I/O failure.
    fn put_thumb(&self, note_id: &ObjectId, png_bytes: &[u8]) -> Result<String, StorageError>;

    /// Reads a note thumbnail PNG.
    ///
    /// # Errors
    /// Returns [`StorageError`] if missing or unreadable.
    fn get_thumb(&self, note_id: &ObjectId) -> Result<Vec<u8>, StorageError>;

    /// Deletes a single attachment blob by `file_id`.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] on I/O failure.
    fn delete_attachment(&self, _file_id: &ObjectId) -> Result<(), StorageError> {
        Err(StorageError::Io(std::io::Error::other("unimplemented")))
    }

    /// Renames note HTML and thumbnail blobs from `old_id` to `new_id`.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] on I/O failure.
    fn rename_note_blobs(&self, _old_id: &ObjectId, _new_id: &ObjectId) -> Result<(), StorageError> {
        Err(StorageError::Io(std::io::Error::other("unimplemented")))
    }

    /// Renames an attachment blob from `old_id` to `new_id`.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] on I/O failure.
    fn rename_attachment_blob(
        &self,
        _old_id: &ObjectId,
        _new_id: &ObjectId,
    ) -> Result<(), StorageError> {
        Err(StorageError::Io(std::io::Error::other("unimplemented")))
    }
}

/// Secure credential and TLS pin store implemented by `ds-storage`.
pub trait VaultStore: Send + Sync {
    /// Saves authenticated server session metadata (without plaintext password).
    ///
    /// # Errors
    /// Returns [`StorageError::Vault`] on failure.
    fn save_server_info(&self, info: &ServerInfo) -> Result<(), StorageError>;

    /// Loads saved server session metadata if present.
    ///
    /// # Errors
    /// Returns [`StorageError::Vault`] on failure.
    fn load_server_info(&self) -> Result<Option<ServerInfo>, StorageError>;

    /// Clears all saved server session and password entries on unlink/logout.
    ///
    /// # Errors
    /// Returns [`StorageError::Vault`] on failure.
    fn clear_session(&self) -> Result<(), StorageError>;

    /// Stores user password in OS keyring / encrypted vault for silent `105`/`119` renewal.
    ///
    /// # Errors
    /// Returns [`StorageError::Vault`] on failure.
    fn save_secret(&self, account: &str, secret: &str) -> Result<(), StorageError>;

    /// Loads user password from OS keyring / encrypted vault.
    ///
    /// # Errors
    /// Returns [`StorageError::Vault`] on failure.
    fn load_secret(&self, account: &str) -> Result<Option<String>, StorageError>;

    /// Persists a user-trusted TOFU TLS certificate fingerprint.
    ///
    /// # Errors
    /// Returns [`StorageError::Vault`] on failure.
    fn save_tls_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError>;

    /// Looks up a previously trusted TOFU TLS certificate fingerprint for `host_port`.
    ///
    /// # Errors
    /// Returns [`StorageError::Vault`] on failure.
    fn load_tls_pin(&self, host_port: &str) -> Result<Option<TlsPinRecord>, StorageError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{OwnerInfo, PermissionLevel};
    use std::collections::{BTreeMap, HashMap};

    struct MockStore {
        notes: HashMap<ObjectId, Note>,
    }

    impl MockStore {
        fn make_note(
            id: &str,
            ver: &str,
            thumb: Option<&str>,
            recycle: bool,
            individual_shared: bool,
            individual_joined: bool,
        ) -> Note {
            Note {
                object_id: ObjectId::from(id),
                remote_object_id: None,
                parent_id: ObjectId::from("nb1"),
                title: id.to_owned(),
                brief: String::new(),
                content: String::new(),
                thumb: thumb.map(ToOwned::to_owned),
                thumb_path: None,
                thumb_url: None,
                source_url: None,
                latitude: None,
                longitude: None,
                location: None,
                owner: OwnerInfo::default(),
                commit_msg: None,
                acl: None,
                perm: PermissionLevel::Rw,
                ver: ver.to_owned(),
                mtime: 0,
                ctime: 0,
                recycle,
                encrypt: false,
                token: None,
                individual_joined,
                individual_shared,
                archive: false,
                empty: false,
                tags: Vec::new(),
                attachments: BTreeMap::new(),
            }
        }
    }

    impl NoteStore for MockStore {
        fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
            Ok(Vec::new())
        }

        fn list_notes(
            &self,
            _notebook_id: Option<&ObjectId>,
            recycle: bool,
            _sort_by: NoteSortBy,
            _direction: SortDirection,
        ) -> Result<Vec<NoteSummary>, StorageError> {
            Ok(self
                .notes
                .values()
                .filter(|n| n.recycle == recycle)
                .map(Note::to_summary)
                .collect())
        }

        fn get_note(&self, note_id: &ObjectId) -> Result<Note, StorageError> {
            self.notes
                .get(note_id)
                .cloned()
                .ok_or_else(|| StorageError::NotFound(note_id.to_string()))
        }

        fn save_note(&self, _note: &Note, _enqueue_sync: bool) -> Result<(), StorageError> {
            Ok(())
        }

        fn delete_note(
            &self,
            _note_id: &ObjectId,
            _permanent: bool,
            _enqueue_sync: bool,
        ) -> Result<(), StorageError> {
            Ok(())
        }

        fn restore_note(&self, _note_id: &ObjectId, _enqueue_sync: bool) -> Result<(), StorageError> {
            Ok(())
        }

        fn search_notes(&self, _query: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError> {
            Ok(Vec::new())
        }

        fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
            Ok(Vec::new())
        }

        fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
            Ok(Vec::new())
        }

        fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
            Ok(Vec::new())
        }

        fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
            Ok(Vec::new())
        }

        fn save_todo(&self, _todo: &Todo, _enqueue_sync: bool) -> Result<(), StorageError> {
            Ok(())
        }

        fn save_attachment(&self, _attachment: &Attachment) -> Result<(), StorageError> {
            Ok(())
        }

        fn peek_sync_head(&self, _now_epoch: i64) -> Result<Option<SyncQueueItem>, StorageError> {
            Ok(None)
        }

        fn enqueue_sync(&self, _item: &SyncQueueItem) -> Result<i64, StorageError> {
            Ok(1)
        }

        fn mark_sync_retry(
            &self,
            _queue_id: i64,
            _next_retry_at: i64,
            _error_msg: &str,
        ) -> Result<(), StorageError> {
            Ok(())
        }

        fn complete_sync_item(&self, _queue_id: i64) -> Result<(), StorageError> {
            Ok(())
        }

        fn remap_local_id(
            &self,
            _local_id: &ObjectId,
            _remote_id: &ObjectId,
        ) -> Result<usize, StorageError> {
            Ok(0)
        }

        fn load_settings(&self) -> Result<UserSetting, StorageError> {
            Ok(UserSetting::default())
        }

        fn save_settings(&self, _settings: &UserSetting) -> Result<(), StorageError> {
            Ok(())
        }
    }

    #[test]
    fn default_sync_meta_and_shared_ids_cover_active_and_recycled_notes() {
        let mut notes = HashMap::new();
        notes.insert(
            ObjectId::from("n1"),
            MockStore::make_note("n1", "v1", Some("t1"), false, true, false),
        );
        notes.insert(
            ObjectId::from("n2"),
            MockStore::make_note("n2", "v2", None, false, false, true),
        );
        notes.insert(
            ObjectId::from("n3"),
            MockStore::make_note("n3", "v3", Some("t3"), true, true, true),
        );
        notes.insert(
            ObjectId::from("n4"),
            MockStore::make_note("n4", "v4", None, false, false, false),
        );
        let store = MockStore { notes };

        let meta = store.list_note_sync_meta().expect("sync meta");
        assert_eq!(meta.len(), 4);
        assert_eq!(
            meta.get(&ObjectId::from("n1")),
            Some(&(String::from("v1"), Some(String::from("t1"))))
        );
        assert_eq!(
            meta.get(&ObjectId::from("n3")),
            Some(&(String::from("v3"), Some(String::from("t3"))))
        );

        let shared = store.list_shared_note_ids().expect("shared ids");
        assert_eq!(shared.len(), 2);
        assert!(shared.contains(&ObjectId::from("n1")));
        assert!(shared.contains(&ObjectId::from("n2")));
        assert!(!shared.contains(&ObjectId::from("n3")));
        assert!(!shared.contains(&ObjectId::from("n4")));
    }
}
