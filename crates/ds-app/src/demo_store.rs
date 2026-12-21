//! In-memory `NoteStore`, `BlobStore`, and `VaultStore` fallback used in unit tests.

use crate::demo_seed::build_seed_bundle;
use crate::demo_store_helpers::search_demo_notes;
use ds_types::error::StorageError;
use ds_types::id::{ObjectId, TagId};
use ds_types::models::{
    Attachment, Note, NoteSortBy, NoteSummary, Notebook, SearchQuery, Shortcut, SmartNotebook,
    SortDirection, Tag, Todo, UserSetting,
};
use ds_types::sync_types::{ServerInfo, SyncQueueItem, TlsPinRecord};
use ds_types::traits::NoteStore;
use ds_types::{
    AiBackgroundJob, AiBackgroundJobDraft, AiBgTaskKind, AiJobQueueCounts, AiJobStatus,
    AiNoteTaskState, AiNoteTaskStatus,
};
use parking_lot::RwLock;
use std::collections::{BTreeMap, HashMap, HashSet};

/// In-memory `NoteStore` + `BlobStore` + `VaultStore` seeded via [`build_seed_bundle`].
pub struct MemoryDemoStore {
    notebooks: RwLock<Vec<Notebook>>,
    pub(crate) notes: RwLock<HashMap<ObjectId, Note>>,
    shortcuts: RwLock<Vec<Shortcut>>,
    smart_notebooks: RwLock<Vec<SmartNotebook>>,
    todos: RwLock<Vec<Todo>>,
    sync_queue: RwLock<Vec<SyncQueueItem>>,
    ai_jobs: RwLock<Vec<AiBackgroundJob>>,
    ai_states: RwLock<HashMap<(ObjectId, AiBgTaskKind), AiNoteTaskState>>,
    settings: RwLock<UserSetting>,
    pub(crate) note_blobs: RwLock<HashMap<ObjectId, Vec<u8>>>,
    pub(crate) thumb_blobs: RwLock<HashMap<ObjectId, Vec<u8>>>,
    pub(crate) attachment_blobs: RwLock<HashMap<ObjectId, Vec<u8>>>,
    pub(crate) server_info: RwLock<Option<ServerInfo>>,
    pub(crate) secrets: RwLock<HashMap<String, String>>,
    pub(crate) tls_pins: RwLock<HashMap<String, TlsPinRecord>>,
}

impl Default for MemoryDemoStore {
    fn default() -> Self {
        Self::seeded()
    }
}

impl MemoryDemoStore {
    /// Creates a seeded in-memory store.
    #[must_use]
    pub fn seeded() -> Self {
        let seed = build_seed_bundle();
        let mut notes = HashMap::new();
        for note in seed.notes {
            notes.insert(note.object_id.clone(), note);
        }
        Self {
            notebooks: RwLock::new(seed.notebooks),
            notes: RwLock::new(notes),
            shortcuts: RwLock::new(seed.shortcuts),
            smart_notebooks: RwLock::new(seed.smart_notebooks),
            todos: RwLock::new(seed.todos),
            sync_queue: RwLock::new(Vec::new()),
            ai_jobs: RwLock::new(Vec::new()),
            ai_states: RwLock::new(HashMap::new()),
            settings: RwLock::new(UserSetting::default()),
            note_blobs: RwLock::new(HashMap::new()),
            thumb_blobs: RwLock::new(HashMap::new()),
            attachment_blobs: RwLock::new(HashMap::new()),
            server_info: RwLock::new(None),
            secrets: RwLock::new(HashMap::new()),
            tls_pins: RwLock::new(HashMap::new()),
        }
    }

    pub fn upsert_notebook(&self, nb: Notebook) {
        let mut guard = self.notebooks.write();
        if let Some(existing) = guard.iter_mut().find(|n| n.object_id == nb.object_id) {
            *existing = nb;
        } else {
            guard.push(nb);
        }
    }

    pub fn toggle_shortcut(&self, shortcut: Shortcut) -> bool {
        let mut guard = self.shortcuts.write();
        if let Some(pos) = guard
            .iter()
            .position(|s| s.ref_object_id == shortcut.ref_object_id && s.category == shortcut.category)
        {
            guard.remove(pos);
            false
        } else {
            guard.push(shortcut);
            true
        }
    }

    pub fn delete_todo(&self, todo_id: &ObjectId) {
        self.todos.write().retain(|t| &t.object_id != todo_id);
    }

    pub fn upsert_smart_notebook(&self, smart: SmartNotebook) {
        let mut guard = self.smart_notebooks.write();
        if let Some(existing) = guard.iter_mut().find(|s| s.object_id == smart.object_id) {
            *existing = smart;
        } else {
            guard.push(smart);
        }
    }

    pub fn empty_recycle_bin(&self) -> usize {
        let mut guard = self.notes.write();
        let before = guard.len();
        guard.retain(|_, n| !n.recycle);
        before - guard.len()
    }

    pub fn clear_sync_for_source(&self, source_id: &ObjectId) {
        self.sync_queue
            .write()
            .retain(|item| &item.source_id != source_id);
    }
}

fn sort_summaries(list: &mut [NoteSummary], sort_by: NoteSortBy, direction: SortDirection) {
    list.sort_by(|a, b| {
        let ord = match sort_by {
            NoteSortBy::Title => crate::state_nav::cmp_str_case_insensitive(&a.title, &b.title),
            NoteSortBy::Ctime => a.ctime.cmp(&b.ctime),
            NoteSortBy::Mtime => a.mtime.cmp(&b.mtime),
        };
        match direction {
            SortDirection::Asc => ord,
            SortDirection::Desc => ord.reverse(),
        }
    });
}

impl NoteStore for MemoryDemoStore {
    fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
        let notes = self.notes.read();
        let mut out = self.notebooks.read().clone();
        for nb in &mut out {
            nb.items = notes
                .values()
                .filter(|n| !n.recycle && n.parent_id == nb.object_id)
                .count();
        }
        out.sort_by(|a, b| a.stack.cmp(&b.stack).then(a.title.cmp(&b.title)));
        Ok(out)
    }

    fn list_notes(
        &self,
        notebook_id: Option<&ObjectId>,
        recycle: bool,
        sort_by: NoteSortBy,
        direction: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let mut list: Vec<NoteSummary> = self
            .notes
            .read()
            .values()
            .filter(|n| n.recycle == recycle)
            .filter(|n| notebook_id.is_none_or(|id| &n.parent_id == id))
            .map(Note::to_summary)
            .collect();
        sort_summaries(&mut list, sort_by, direction);
        Ok(list)
    }

    fn get_note(&self, note_id: &ObjectId) -> Result<Note, StorageError> {
        self.notes
            .read()
            .get(note_id)
            .cloned()
            .ok_or_else(|| StorageError::NotFound(note_id.to_string()))
    }

    fn save_note(&self, note: &Note, _enqueue_sync: bool) -> Result<(), StorageError> {
        self.notes.write().insert(note.object_id.clone(), note.clone());
        Ok(())
    }

    fn delete_note(
        &self,
        note_id: &ObjectId,
        permanent: bool,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        let mut guard = self.notes.write();
        if permanent {
            guard.remove(note_id);
        } else if let Some(note) = guard.get_mut(note_id) {
            note.recycle = true;
        }
        Ok(())
    }

    fn restore_note(&self, note_id: &ObjectId, _enqueue_sync: bool) -> Result<(), StorageError> {
        if let Some(note) = self.notes.write().get_mut(note_id) {
            note.recycle = false;
            return Ok(());
        }
        Err(StorageError::NotFound(note_id.to_string()))
    }

    fn search_notes(&self, query: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError> {
        search_demo_notes(self, query, Note::to_summary, sort_summaries)
    }

    fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for note in self.notes.read().values().filter(|n| !n.recycle) {
            for tag in &note.tags {
                *counts.entry(tag.clone()).or_default() += 1;
            }
        }
        Ok(counts
            .into_iter()
            .map(|(title, item_count)| Tag {
                tag_id: TagId(format!("{title}@1024")),
                category: "tag".to_owned(),
                title,
                item_count,
            })
            .collect())
    }

    fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
        Ok(self.shortcuts.read().clone())
    }

    fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
        Ok(self.smart_notebooks.read().clone())
    }

    fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
        Ok(self.todos.read().clone())
    }

    fn save_todo(&self, todo: &Todo, _enqueue_sync: bool) -> Result<(), StorageError> {
        let mut guard = self.todos.write();
        if let Some(existing) = guard.iter_mut().find(|t| t.object_id == todo.object_id) {
            *existing = todo.clone();
        } else {
            guard.push(todo.clone());
        }
        Ok(())
    }

    fn save_attachment(&self, attachment: &Attachment) -> Result<(), StorageError> {
        if let Some(note) = self.notes.write().get_mut(&attachment.parent_id) {
            note.attachments
                .insert(attachment.file_id.as_str().to_owned(), attachment.clone());
        }
        Ok(())
    }

    fn peek_sync_head(&self, now_epoch: i64) -> Result<Option<SyncQueueItem>, StorageError> {
        Ok(self
            .sync_queue
            .read()
            .iter()
            .find(|item| item.next_retry_at <= now_epoch)
            .cloned())
    }

    fn enqueue_sync(&self, item: &SyncQueueItem) -> Result<i64, StorageError> {
        let mut guard = self.sync_queue.write();
        let next_id = guard.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        let mut pushed = item.clone();
        pushed.id = next_id;
        guard.push(pushed);
        Ok(next_id)
    }

    fn mark_sync_retry(
        &self,
        queue_id: i64,
        next_retry_at: i64,
        error_msg: &str,
    ) -> Result<(), StorageError> {
        if let Some(item) = self.sync_queue.write().iter_mut().find(|i| i.id == queue_id) {
            item.retry_count += 1;
            item.next_retry_at = next_retry_at;
            item.last_error = Some(error_msg.to_owned());
        }
        Ok(())
    }

    fn complete_sync_item(&self, queue_id: i64) -> Result<(), StorageError> {
        self.sync_queue.write().retain(|i| i.id != queue_id);
        Ok(())
    }

    fn remap_local_id(&self, local_id: &ObjectId, remote_id: &ObjectId) -> Result<usize, StorageError> {
        let mut count = 0;
        for item in self.sync_queue.write().iter_mut() {
            if &item.source_id == local_id {
                item.source_id = remote_id.clone();
                count += 1;
            }
        }
        Ok(count)
    }

    fn load_settings(&self) -> Result<UserSetting, StorageError> {
        Ok(self.settings.read().clone())
    }

    fn save_settings(&self, settings: &UserSetting) -> Result<(), StorageError> {
        *self.settings.write() = settings.clone();
        Ok(())
    }

    fn save_notebook(&self, notebook: &Notebook, _enqueue_sync: bool) -> Result<(), StorageError> {
        self.upsert_notebook(notebook.clone());
        Ok(())
    }

    fn delete_notebook(&self, notebook_id: &ObjectId, _enqueue_sync: bool) -> Result<(), StorageError> {
        self.notebooks.write().retain(|n| &n.object_id != notebook_id);
        Ok(())
    }

    fn save_smart_notebook(
        &self,
        smart: &SmartNotebook,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        self.upsert_smart_notebook(smart.clone());
        Ok(())
    }

    fn delete_smart_notebook(&self, id: &ObjectId, _enqueue_sync: bool) -> Result<(), StorageError> {
        self.smart_notebooks.write().retain(|s| &s.object_id != id);
        Ok(())
    }

    fn save_shortcut(&self, shortcut: &Shortcut, _enqueue_sync: bool) -> Result<(), StorageError> {
        let mut guard = self.shortcuts.write();
        if let Some(existing) = guard
            .iter_mut()
            .find(|s| s.ref_object_id == shortcut.ref_object_id && s.category == shortcut.category)
        {
            *existing = shortcut.clone();
        } else {
            guard.push(shortcut.clone());
        }
        Ok(())
    }

    fn delete_shortcut(
        &self,
        ref_id: &str,
        category: &str,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        self.shortcuts
            .write()
            .retain(|s| !(s.ref_object_id == ref_id && s.category == category));
        Ok(())
    }

    fn delete_todo(&self, todo_id: &ObjectId, _enqueue_sync: bool) -> Result<(), StorageError> {
        MemoryDemoStore::delete_todo(self, todo_id);
        Ok(())
    }

    fn save_tag(&self, _tag: &Tag) -> Result<(), StorageError> {
        Ok(())
    }

    fn delete_tag(&self, _tag_id: &str) -> Result<(), StorageError> {
        Ok(())
    }

    fn list_note_sync_meta(
        &self,
    ) -> Result<HashMap<ObjectId, (String, Option<String>)>, StorageError> {
        let notes = self.notes.read();
        Ok(notes
            .iter()
            .map(|(id, n)| (id.clone(), (n.ver.clone(), n.thumb.clone())))
            .collect())
    }

    fn list_shared_note_ids(&self) -> Result<HashSet<ObjectId>, StorageError> {
        let notes = self.notes.read();
        Ok(notes
            .values()
            .filter(|n| !n.recycle && (n.individual_shared || n.individual_joined))
            .map(|n| n.object_id.clone())
            .collect())
    }

    fn sync_queue_len(&self) -> Result<usize, StorageError> {
        Ok(self.sync_queue.read().len())
    }

    fn reset_sync_backoff(&self) -> Result<usize, StorageError> {
        let mut queue = self.sync_queue.write();
        let mut reset = 0usize;
        for item in queue.iter_mut() {
            if item.retry_count != 0 || item.next_retry_at != 0 {
                item.retry_count = 0;
                item.next_retry_at = 0;
                reset += 1;
            }
        }
        Ok(reset)
    }

    fn enqueue_ai_jobs(&self, jobs: &[AiBackgroundJobDraft]) -> Result<usize, StorageError> {
        let mut guard = self.ai_jobs.write();
        let now = chrono::Utc::now().timestamp();
        let mut next_id = guard.iter().map(|j| j.id).max().unwrap_or(0) + 1;
        let mut added = 0usize;
        for draft in jobs {
            let lang = draft
                .target_lang
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let prompt_id = draft
                .prompt_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let custom_instruction = draft
                .custom_instruction
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let exists_active = guard.iter().any(|j| {
                j.note_id == draft.note_id
                    && j.kind == draft.kind
                    && j.target_lang == lang
                    && j.prompt_id == prompt_id
                    && j.custom_instruction == custom_instruction
                    && j.overwrite_target == draft.overwrite_target
                    && matches!(j.status, AiJobStatus::Queued | AiJobStatus::Running)
            });
            if !exists_active {
                guard.push(AiBackgroundJob {
                    id: next_id,
                    note_id: draft.note_id.clone(),
                    kind: draft.kind,
                    target_lang: lang,
                    overwrite_target: draft.overwrite_target,
                    prompt_id,
                    custom_instruction,
                    status: AiJobStatus::Queued,
                    error_msg: String::new(),
                    created_at: now,
                    updated_at: now,
                });
                next_id += 1;
                added += 1;
            }
        }
        Ok(added)
    }

    fn list_ai_jobs(&self, limit: usize) -> Result<Vec<AiBackgroundJob>, StorageError> {
        let mut items = self.ai_jobs.read().clone();
        items.sort_by_key(|j| match j.status {
            AiJobStatus::Running => (0, j.id),
            AiJobStatus::Queued => (1, j.id),
            AiJobStatus::Failed => (2, -j.id),
            AiJobStatus::Completed => (3, -j.id),
        });
        items.truncate(limit.max(1));
        Ok(items)
    }

    fn claim_next_ai_job(&self) -> Result<Option<AiBackgroundJob>, StorageError> {
        let mut guard = self.ai_jobs.write();
        let now = chrono::Utc::now().timestamp();
        if let Some(job) = guard
            .iter_mut()
            .filter(|j| j.status == AiJobStatus::Queued)
            .min_by_key(|j| (j.created_at, j.id))
        {
            job.status = AiJobStatus::Running;
            job.updated_at = now;
            return Ok(Some(job.clone()));
        }
        Ok(None)
    }

    fn reset_running_ai_jobs(&self) -> Result<usize, StorageError> {
        let mut guard = self.ai_jobs.write();
        let now = chrono::Utc::now().timestamp();
        let mut active_keys: HashSet<_> = guard
            .iter()
            .filter(|j| j.status == AiJobStatus::Queued)
            .map(|j| {
                (
                    j.note_id.clone(),
                    j.kind,
                    j.target_lang.clone(),
                    j.prompt_id.clone(),
                    j.custom_instruction.clone(),
                    j.overwrite_target,
                )
            })
            .collect();
        let mut count = 0usize;
        let mut drop_ids = HashSet::new();
        for j in guard.iter_mut() {
            if j.status == AiJobStatus::Running {
                let key = (
                    j.note_id.clone(),
                    j.kind,
                    j.target_lang.clone(),
                    j.prompt_id.clone(),
                    j.custom_instruction.clone(),
                    j.overwrite_target,
                );
                if active_keys.insert(key) {
                    j.status = AiJobStatus::Queued;
                    j.updated_at = now;
                    count += 1;
                } else {
                    drop_ids.insert(j.id);
                }
            }
        }
        if !drop_ids.is_empty() {
            guard.retain(|j| !drop_ids.contains(&j.id));
        }
        Ok(count)
    }

    fn complete_ai_job(
        &self,
        job_id: i64,
        note_id: &ObjectId,
        kind: AiBgTaskKind,
        note_mtime: i64,
        error_msg: Option<&str>,
    ) -> Result<(), StorageError> {
        let now = chrono::Utc::now().timestamp();
        let mut jobs = self.ai_jobs.write();
        if let Some(job) = jobs.iter_mut().find(|j| j.id == job_id) {
            match error_msg {
                Some(err) => {
                    job.status = AiJobStatus::Failed;
                    job.error_msg = err.trim().to_owned();
                }
                None => {
                    job.status = AiJobStatus::Completed;
                    job.error_msg.clear();
                }
            }
            job.updated_at = now;
        }
        if error_msg.is_none() {
            const MAX_COMPLETED: usize = 2_000;
            let mut completed_idx: Vec<(i64, i64, usize)> = jobs
                .iter()
                .enumerate()
                .filter(|(_, j)| j.status == AiJobStatus::Completed)
                .map(|(idx, j)| (j.updated_at, j.id, idx))
                .collect();
            if completed_idx.len() > MAX_COMPLETED {
                completed_idx.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
                let drop_ids: HashSet<i64> = completed_idx
                    .into_iter()
                    .skip(MAX_COMPLETED)
                    .map(|(_, id, _)| id)
                    .collect();
                jobs.retain(|j| !(j.status == AiJobStatus::Completed && drop_ids.contains(&j.id)));
            }
        }
        drop(jobs);
        self.set_ai_note_state(note_id, kind, note_mtime, error_msg)
    }

    fn set_ai_note_state(
        &self,
        note_id: &ObjectId,
        kind: AiBgTaskKind,
        note_mtime: i64,
        error_msg: Option<&str>,
    ) -> Result<(), StorageError> {
        if !kind.tracks_note_state() {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let (status, last_error) = match error_msg {
            Some(err) => (AiNoteTaskStatus::Failed, err.trim().to_owned()),
            None => (AiNoteTaskStatus::Succeeded, String::new()),
        };
        self.ai_states.write().insert(
            (note_id.clone(), kind),
            AiNoteTaskState {
                note_id: note_id.clone(),
                kind,
                status,
                note_mtime,
                last_error,
                updated_at: now,
            },
        );
        Ok(())
    }

    fn retry_failed_ai_jobs(&self, kind: Option<AiBgTaskKind>) -> Result<usize, StorageError> {
        let now = chrono::Utc::now().timestamp();
        let mut guard = self.ai_jobs.write();
        let mut active_keys: HashSet<_> = guard
            .iter()
            .filter(|j| matches!(j.status, AiJobStatus::Queued | AiJobStatus::Running))
            .map(|j| {
                (
                    j.note_id.clone(),
                    j.kind,
                    j.target_lang.clone(),
                    j.prompt_id.clone(),
                    j.custom_instruction.clone(),
                    j.overwrite_target,
                )
            })
            .collect();
        let mut count = 0usize;
        let mut drop_ids = HashSet::new();
        for j in guard.iter_mut() {
            if j.status == AiJobStatus::Failed && kind.is_none_or(|k| j.kind == k) {
                let key = (
                    j.note_id.clone(),
                    j.kind,
                    j.target_lang.clone(),
                    j.prompt_id.clone(),
                    j.custom_instruction.clone(),
                    j.overwrite_target,
                );
                if active_keys.insert(key) {
                    j.status = AiJobStatus::Queued;
                    j.error_msg.clear();
                    j.updated_at = now;
                    count += 1;
                } else {
                    drop_ids.insert(j.id);
                }
            }
        }
        if !drop_ids.is_empty() {
            guard.retain(|j| !drop_ids.contains(&j.id));
        }
        Ok(count)
    }

    fn clear_finished_ai_jobs(&self) -> Result<usize, StorageError> {
        let mut guard = self.ai_jobs.write();
        let before = guard.len();
        guard.retain(|j| !matches!(j.status, AiJobStatus::Completed | AiJobStatus::Failed));
        Ok(before - guard.len())
    }

    fn cancel_queued_ai_jobs(&self, kind: Option<AiBgTaskKind>) -> Result<usize, StorageError> {
        let mut guard = self.ai_jobs.write();
        let before = guard.len();
        guard.retain(|j| !(j.status == AiJobStatus::Queued && kind.is_none_or(|k| j.kind == k)));
        Ok(before - guard.len())
    }

    fn list_ai_note_states(&self) -> Result<Vec<AiNoteTaskState>, StorageError> {
        Ok(self.ai_states.read().values().cloned().collect())
    }

    fn ai_job_queue_counts(&self) -> Result<AiJobQueueCounts, StorageError> {
        let mut counts = AiJobQueueCounts::default();
        for job in self.ai_jobs.read().iter() {
            match job.status {
                AiJobStatus::Queued => counts.queued += 1,
                AiJobStatus::Running => counts.running += 1,
                AiJobStatus::Completed => counts.completed += 1,
                AiJobStatus::Failed => counts.failed += 1,
            }
        }
        Ok(counts)
    }

    fn list_failed_ai_job_note_ids(&self, kind: AiBgTaskKind) -> Result<HashSet<ObjectId>, StorageError> {
        Ok(self
            .ai_jobs
            .read()
            .iter()
            .filter(|j| j.kind == kind && j.status == AiJobStatus::Failed)
            .map(|j| j.note_id.clone())
            .collect())
    }

    fn advance_fresh_ai_note_states(
        &self,
        note_id: &ObjectId,
        prev_mtime: i64,
        new_mtime: i64,
    ) -> Result<usize, StorageError> {
        if new_mtime <= prev_mtime {
            return Ok(0);
        }
        let mut updated = 0usize;
        for st in self.ai_states.write().values_mut() {
            if &st.note_id == note_id
                && st.status == AiNoteTaskStatus::Succeeded
                && st.note_mtime >= prev_mtime
                && st.note_mtime < new_mtime
            {
                st.note_mtime = new_mtime;
                updated += 1;
            }
        }
        Ok(updated)
    }

    fn list_non_writable_or_encrypted_note_ids(&self) -> Result<HashSet<ObjectId>, StorageError> {
        Ok(self
            .notes
            .read()
            .values()
            .filter(|n| {
                n.encrypt
                    || n.recycle
                    || n.archive
                    || n.perm != ds_types::models::PermissionLevel::Rw
                    || ds_core::crypto::is_salted_ciphertext(&n.content)
            })
            .map(|n| n.object_id.clone())
            .collect())
    }
}
