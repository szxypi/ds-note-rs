//! To-Do, notebook/stack/tag CRUD, and conflict resolution actions on [`AppState`].

use crate::i18n_ui::UiLocaleExt;
use crate::sidebar_tree_build::{sort_items_by_notebook_order, sort_stacks_by_order};
use crate::state::{AppState, SidebarNav};
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::{Notebook, OwnerInfo, PermissionLevel, SmartNotebook, Subtask, Todo};
use ds_types::sync_types::{ConflictInfo, ConflictResolution};
use ds_types::traits::NoteStore;
use std::collections::{BTreeMap, HashSet};

/// Summary of a batch copy or move operation into a target notebook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveCopyOutcome {
    pub moved_or_copied: usize,
    pub skipped_same_notebook: usize,
    pub skipped_readonly: usize,
    pub target_title: String,
}

impl AppState {
    /// Returns the localized display title for `nb`, matching sidebar fallback rules.
    #[must_use]
    pub fn notebook_display_title(&self, nb: &Notebook) -> String {
        let trimmed = nb.title.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        if nb.preset {
            self.locale.pick("My Notebook", "我的记事本").to_owned()
        } else {
            self.locale
                .pick("Untitled Notebook", "未命名记事本")
                .to_owned()
        }
    }

    /// Returns writable (`!archive && Rw`) notebooks grouped as `(stack_groups, unstacked)` in sidebar order.
    #[must_use]
    pub fn writable_notebooks_grouped(&self) -> (Vec<(String, Vec<&Notebook>)>, Vec<&Notebook>) {
        let mut stack_map: BTreeMap<String, Vec<&Notebook>> = BTreeMap::new();
        let mut unstacked = Vec::new();
        for nb in &self.notebooks {
            if nb.archive || nb.perm != PermissionLevel::Rw {
                continue;
            }
            if let Some(stack) = nb
                .stack
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                stack_map.entry(stack.to_owned()).or_default().push(nb);
            } else {
                unstacked.push(nb);
            }
        }
        let mut stack_groups: Vec<(String, Vec<&Notebook>)> = stack_map.into_iter().collect();
        sort_stacks_by_order(&mut stack_groups, &self.stack_order);
        for (_, items) in &mut stack_groups {
            sort_items_by_notebook_order(items, &self.notebook_order, |nb| &nb.object_id);
        }
        sort_items_by_notebook_order(&mut unstacked, &self.notebook_order, |nb| &nb.object_id);
        (stack_groups, unstacked)
    }

    /// Copies or moves notes into `target_notebook_id`.
    pub fn copy_or_move_notes(
        &mut self,
        note_ids: &[ObjectId],
        target_notebook_id: &ObjectId,
        is_move: bool,
    ) -> MoveCopyOutcome {
        let Some(target_nb) = self
            .notebooks
            .iter()
            .find(|nb| &nb.object_id == target_notebook_id)
        else {
            return MoveCopyOutcome {
                moved_or_copied: 0,
                skipped_same_notebook: 0,
                skipped_readonly: note_ids.len(),
                target_title: String::new(),
            };
        };
        let target_title = self.notebook_display_title(target_nb);
        if target_nb.archive || target_nb.perm != PermissionLevel::Rw {
            return MoveCopyOutcome {
                moved_or_copied: 0,
                skipped_same_notebook: 0,
                skipped_readonly: note_ids.len(),
                target_title,
            };
        }

        if self.editor_dirty
            && self.is_active_note_editable()
            && self
                .active_note
                .as_ref()
                .is_some_and(|a| note_ids.contains(&a.object_id))
        {
            let _ = self.save_active_note();
        }

        let mut seen = HashSet::with_capacity(note_ids.len());
        let unique_ids: Vec<&ObjectId> = note_ids.iter().filter(|id| seen.insert(*id)).collect();
        let now = chrono::Utc::now().timestamp();
        let mut moved_or_copied = 0usize;
        let mut skipped_same_notebook = 0usize;
        let mut skipped_readonly = 0usize;

        for id in unique_ids {
            let Ok(mut note) = self.note_store.get_note(id) else {
                continue;
            };
            if is_move {
                if note.recycle || note.archive || note.perm == PermissionLevel::Ro {
                    skipped_readonly += 1;
                    continue;
                }
                if &note.parent_id == target_notebook_id {
                    skipped_same_notebook += 1;
                    continue;
                }
                note.parent_id = target_notebook_id.clone();
                note.mtime = now;
                let _ = self.note_store.save_note(&note, true);
                if self.active_note.as_ref().is_some_and(|a| &a.object_id == id) {
                    self.active_note = Some(note);
                }
                moved_or_copied += 1;
            } else {
                let new_id = ObjectId::mint_local(LocalPrefix::Note);
                note.object_id = new_id.clone();
                note.remote_object_id = None;
                note.parent_id = target_notebook_id.clone();
                note.title = format!("{} (Copy)", note.title);
                note.ctime = now;
                note.mtime = now;
                note.recycle = false;
                note.archive = false;
                note.attachments =
                    self.clone_note_attachments_for_copy(&note.attachments, &new_id);
                let _ = self.note_store.save_note(&note, true);
                if !note.encrypt {
                    let _ = self
                        .blob_store
                        .put_note_content(&new_id, note.content.as_bytes());
                }
                moved_or_copied += 1;
            }
        }

        self.refresh_all();
        let visible: HashSet<&ObjectId> =
            self.note_summaries.iter().map(|s| &s.object_id).collect();
        self.selected_note_ids.retain(|id| visible.contains(id));
        if self.selected_note_ids.is_empty()
            && let Some(active_id) = self.active_note.as_ref().map(|n| &n.object_id)
            && visible.contains(active_id)
        {
            self.selected_note_ids.push(active_id.clone());
        }

        MoveCopyOutcome {
            moved_or_copied,
            skipped_same_notebook,
            skipped_readonly,
            target_title,
        }
    }

    pub fn create_todo(&mut self, title: &str, due_date: Option<i64>, note_id: Option<ObjectId>) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let todo = Todo {
            object_id: ObjectId::mint_local(LocalPrefix::Todo),
            remote_object_id: None,
            title: trimmed.to_owned(),
            done: false,
            due_date,
            priority: self.settings.todo_priority,
            reminder_offset: self.settings.todo_reminder_offset,
            note_id,
            new_add: true,
            star: false,
            parent_id: None,
            comment: String::new(),
            subtasks: Vec::new(),
        };
        let id = todo.object_id.clone();
        let _ = self.note_store.save_todo(&todo, true);
        self.todos = self.note_store.list_todos().unwrap_or_default();
        self.mark_sidebar_data_dirty();
        self.selected_todo_id = Some(id);
        self.refresh_pending_sync_count();
    }

    pub fn update_todo(&mut self, todo: Todo) {
        let _ = self.note_store.save_todo(&todo, true);
        self.todos = self.note_store.list_todos().unwrap_or_default();
        self.mark_sidebar_data_dirty();
        self.refresh_pending_sync_count();
    }

    pub fn add_subtask(&mut self, todo_id: &ObjectId, title: &str) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(mut todo) = self.todos.iter().find(|t| &t.object_id == todo_id).cloned() {
            todo.subtasks.push(Subtask {
                id: format!("sub_{}", todo.subtasks.len() + 1),
                title: trimmed.to_owned(),
                done: false,
            });
            self.update_todo(todo);
        }
    }

    pub fn delete_todo(&mut self, todo_id: &ObjectId) {
        let _ = self.note_store.delete_todo(todo_id, true);
        if self.selected_todo_id.as_ref() == Some(todo_id) {
            self.selected_todo_id = None;
        }
        self.todos = self.note_store.list_todos().unwrap_or_default();
        self.mark_sidebar_data_dirty();
        self.refresh_pending_sync_count();
    }

    pub fn create_notebook(&mut self, title: &str, stack: Option<String>) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        let nb = Notebook {
            object_id: ObjectId::mint_local(LocalPrefix::Notebook),
            remote_object_id: None,
            title: trimmed.to_owned(),
            owner: OwnerInfo {
                uid: self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024),
                display_name: self
                    .server_info
                    .as_ref()
                    .map(|s| s.username.clone())
                    .unwrap_or_else(|| "scott".to_owned()),
            },
            acl: None,
            ver: "1".to_owned(),
            mtime: now,
            ctime: now,
            preset: false,
            stack,
            archive: false,
            perm: PermissionLevel::Rw,
            items: 0,
        };
        let id = nb.object_id.clone();
        let _ = self.note_store.save_notebook(&nb, true);
        self.refresh_all();
        self.select_nav(SidebarNav::Notebook(id));
    }

    pub fn create_stack(&mut self, stack_name: &str, first_notebook_title: Option<&str>) -> bool {
        let trimmed = stack_name.trim();
        if trimmed.is_empty() { return false; }
        self.collapsed_stacks.remove(trimmed);
        self.mark_sidebar_view_dirty();
        let nb = first_notebook_title.map(str::trim).filter(|s| !s.is_empty()).unwrap_or_else(|| crate::i18n_ui::UiLocaleExt::pick(self.locale, "General", "默认记事本"));
        self.create_notebook(nb, Some(trimmed.to_owned()));
        self.select_nav(SidebarNav::Stack(trimmed.to_owned()));
        true
    }

    pub fn rename_notebook(&mut self, notebook_id: &ObjectId, new_title: &str) {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(mut nb) = self.notebooks.iter().find(|n| &n.object_id == notebook_id).cloned() {
            nb.title = trimmed.to_owned();
            nb.mtime = chrono::Utc::now().timestamp();
            let _ = self.note_store.save_notebook(&nb, true);
            self.refresh_all();
        }
    }

    /// Deletes a non-preset notebook and returns its removed note IDs (empty if refused or failed).
    pub fn delete_notebook(&mut self, notebook_id: &ObjectId) -> Vec<ObjectId> {
        if self.notebooks.iter().any(|n| &n.object_id == notebook_id && n.preset) {
            return Vec::new();
        }
        let mut note_ids = Vec::new();
        for recycle in [false, true] {
            if let Ok(notes) =
                self.note_store
                    .list_notes(Some(notebook_id), recycle, self.sort_by, self.sort_dir)
            {
                note_ids.extend(notes.into_iter().map(|s| s.object_id));
            }
        }
        if let Err(err) = self.note_store.delete_notebook(notebook_id, true) {
            tracing::warn!(notebook_id = notebook_id.as_str(), error = %err, "failed to delete notebook");
            return Vec::new();
        }
        for id in &note_ids {
            self.purge_unlocked_note_state(id);
        }
        if self
            .active_note
            .as_ref()
            .is_some_and(|n| &n.parent_id == notebook_id)
        {
            self.clear_active_note();
        }
        if self.nav == SidebarNav::Notebook(notebook_id.clone())
            || self.nav == SidebarNav::ArchiveNotebook(notebook_id.clone())
        {
            self.nav = SidebarNav::AllNotes;
        }
        let prev_len = self.notebook_order.len();
        self.notebook_order.retain(|id| id != notebook_id);
        if self.notebook_order.len() != prev_len {
            self.persist_ui_geometry();
        }
        self.refresh_all();
        note_ids
    }

    pub fn delete_smart_notebook(&mut self, smart_id: &ObjectId) {
        let _ = self.note_store.delete_smart_notebook(smart_id, true);
        if self.nav == SidebarNav::SmartNotebook(smart_id.clone()) {
            self.nav = SidebarNav::AllNotes;
        }
        self.refresh_all();
    }

    pub fn save_current_search_as_smart(&mut self, title: &str) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        let query_json =
            serde_json::to_string(&self.search_query).unwrap_or_else(|_| "{}".to_owned());
        let smart = SmartNotebook {
            object_id: ObjectId::mint_local(LocalPrefix::SmartNotebook),
            remote_object_id: None,
            title: trimmed.to_owned(),
            owner: OwnerInfo {
                uid: self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024),
                display_name: self
                    .server_info
                    .as_ref()
                    .map(|s| s.username.clone())
                    .unwrap_or_else(|| "scott".to_owned()),
            },
            acl: None,
            mtime: now,
            ctime: now,
            link_id: None,
            query: query_json,
            category: "smart".to_owned(),
            perm: PermissionLevel::Rw,
        };
        let id = smart.object_id.clone();
        let _ = self.note_store.save_smart_notebook(&smart, true);
        self.refresh_all();
        self.select_nav(SidebarNav::SmartNotebook(id));
    }

    fn flush_dirty_editor_into_note(
        &mut self,
        note: &mut ds_types::models::Note,
        write_plain_blob_if_no_sqlite: bool,
    ) -> Result<(), String> {
        self.flush_markdown_to_doc();
        let trimmed = self.editor_title.trim();
        let title = if trimmed.is_empty() {
            crate::i18n_ui::tr(self.locale, "untitled_note").to_owned()
        } else {
            trimmed.chars().take(256).collect()
        };
        note.title = title.clone();
        self.editor_title = title;
        note.mtime = chrono::Utc::now().timestamp();
        note.commit_msg = Some(crate::state_ops::DEFAULT_EDIT_COMMIT_MSG.to_owned());
        let html = self.editor_doc.to_html();
        if note.encrypt {
            let pass = self
                .unlocked_passphrases
                .get(&note.object_id)
                .cloned()
                .ok_or_else(|| "note is locked; unlock before resolving conflict".to_owned())?;
            let ct = ds_core::crypto::encrypt_note_html(&html, &pass)
                .map_err(|e| format!("encrypt conflict edit failed: {e}"))?;
            self.unlocked_notes.insert(note.object_id.clone(), html);
            self.unlocked_at.insert(note.object_id.clone(), note.mtime);
            note.brief.clear();
            note.content = ct;
        } else {
            note.brief = self
                .editor_doc
                .plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);
            note.content = html.clone();
            if write_plain_blob_if_no_sqlite && self.sqlite_store.is_none() {
                self.blob_store
                    .put_note_content(&note.object_id, html.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn resolve_conflict_record(
        &mut self,
        info: &ConflictInfo,
        record: Option<ds_types::sync_types::SyncConflictRecord>,
        resolution: ConflictResolution,
    ) -> Result<(), String> {
        let is_active = self
            .active_note
            .as_ref()
            .is_some_and(|a| a.object_id == info.note_id);
        let deleted_atts = record
            .as_ref()
            .map(|r| r.deleted_attachments.clone())
            .unwrap_or_default();
        let server_snapshot = record.as_ref().and_then(|r| r.server_note.clone());

        let apply_server_fields = |dst: &mut ds_types::models::Note| {
            if let Some(srv) = &server_snapshot {
                let att_key = |a: &ds_types::models::Attachment| -> String {
                    a.remote_file_id
                        .as_ref()
                        .map(|id| id.as_str().to_owned())
                        .unwrap_or_else(|| a.file_id.as_str().to_owned())
                };
                let srv_ids: std::collections::BTreeSet<String> =
                    srv.attachments.values().map(att_key).collect();
                let dst_ids: std::collections::BTreeSet<String> =
                    dst.attachments.values().map(att_key).collect();
                let atts_differ = dst.attachments.values().any(|a| a.remote_file_id.is_none())
                    || dst_ids != srv_ids;
                // Prune local-only or server-deleted attachments so deferred pulls never leave
                // discarded attachments visible or re-upload them on the next edit.
                dst.attachments.retain(|_, a| {
                    a.remote_file_id
                        .as_ref()
                        .is_some_and(|rid| srv_ids.contains(rid.as_str()))
                });
                let kept_ver = if atts_differ {
                    String::new()
                } else {
                    srv.ver.clone()
                };
                let keep_local_thumb = !kept_ver.is_empty() && dst.thumb != srv.thumb;
                dst.title = srv.title.clone();
                dst.content = srv.content.clone();
                dst.brief = srv.brief.clone();
                dst.ver = kept_ver;
                dst.mtime = srv.mtime;
                dst.tags = srv.tags.clone();
                dst.parent_id = srv.parent_id.clone();
                dst.source_url = srv.source_url.clone();
                dst.latitude = srv.latitude;
                dst.longitude = srv.longitude;
                dst.location = srv.location.clone();
                dst.recycle = srv.recycle;
                dst.archive = srv.archive;
                dst.encrypt = srv.encrypt;
                dst.commit_msg = srv.commit_msg.clone();
                dst.acl = srv.acl.clone();
                dst.perm = srv.perm;
                if !keep_local_thumb {
                    dst.thumb = srv.thumb.clone();
                    dst.thumb_url = srv.thumb_url.clone();
                }
            } else {
                dst.title = info.server_title.clone();
                dst.content = info.server_content.clone();
                dst.ver = info.server_ver.clone();
                dst.mtime = info.server_mtime;
            }
        };

        match resolution {
            ConflictResolution::KeepMine => {
                if is_active && self.editor_dirty && self.is_active_note_editable() {
                    let mut note = self
                        .active_note
                        .clone()
                        .ok_or_else(|| "active note missing".to_owned())?;
                    note.ver = info.server_ver.clone();
                    self.flush_dirty_editor_into_note(&mut note, true)?;
                    if self.sqlite_store.is_none() {
                        self.clear_pending_sync_for_note(&info.note_id);
                    }
                    self.note_store
                        .save_note_resolving_conflict(&note, true, &deleted_atts)
                        .map_err(|e| e.to_string())?;
                    self.active_note = Some(note);
                    self.editor_dirty = false;
                } else {
                    let mut note = self
                        .note_store
                        .get_note(&info.note_id)
                        .map_err(|e| e.to_string())?;
                    note.ver = info.server_ver.clone();
                    if self.sqlite_store.is_none() {
                        self.clear_pending_sync_for_note(&info.note_id);
                    }
                    self.note_store
                        .save_note_resolving_conflict(&note, true, &deleted_atts)
                        .map_err(|e| e.to_string())?;
                    if is_active {
                        self.editor_dirty = false;
                    }
                }
            }
            ConflictResolution::KeepServer => {
                let mut note = self
                    .note_store
                    .get_note(&info.note_id)
                    .map_err(|e| e.to_string())?;
                apply_server_fields(&mut note);
                if self.sqlite_store.is_none() {
                    self.blob_store
                        .put_note_content(&note.object_id, note.content.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
                self.note_store
                    .save_note_resolving_conflict(&note, false, &[])
                    .map_err(|e| e.to_string())?;
                if self.sqlite_store.is_none() {
                    self.clear_pending_sync_for_note(&info.note_id);
                }
                self.sync_unlocked_state_after_server_pull(&note);
                if is_active {
                    self.editor_dirty = false;
                }
            }
            ConflictResolution::DuplicateBoth => {
                let mut mine = self
                    .note_store
                    .get_note(&info.note_id)
                    .map_err(|e| e.to_string())?;
                let dup_id = ObjectId::mint_local(LocalPrefix::Note);
                if is_active && self.editor_dirty && self.is_active_note_editable() {
                    self.flush_dirty_editor_into_note(&mut mine, false)?;
                } else {
                    mine.title = info.local_title.clone();
                    mine.content = info.local_content.clone();
                    if !mine.encrypt {
                        mine.brief = crate::rich_model::RichDocument::from_html(&mine.content)
                            .plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);
                    }
                }
                mine.object_id = dup_id.clone();
                mine.remote_object_id = None;
                mine.ver.clear();
                mine.recycle = false;
                mine.archive = false;
                mine.title = format!("{} (Conflict Copy)", mine.title);
                mine.attachments = self.clone_note_attachments_for_copy(&mine.attachments, &dup_id);
                if !mine.encrypt && self.sqlite_store.is_none() {
                    self.blob_store
                        .put_note_content(&dup_id, mine.content.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
                self.note_store
                    .save_note(&mine, true)
                    .map_err(|e| e.to_string())?;

                let mut server = self
                    .note_store
                    .get_note(&info.note_id)
                    .map_err(|e| e.to_string())?;
                apply_server_fields(&mut server);
                if self.sqlite_store.is_none() {
                    self.blob_store
                        .put_note_content(&server.object_id, server.content.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
                self.note_store
                    .save_note_resolving_conflict(&server, false, &[])
                    .map_err(|e| e.to_string())?;
                if self.sqlite_store.is_none() {
                    self.clear_pending_sync_for_note(&info.note_id);
                }
                self.sync_unlocked_state_after_server_pull(&server);
                if is_active {
                    self.editor_dirty = false;
                }
            }
        }
        Ok(())
    }

    pub fn resolve_conflict(
        &mut self,
        info: &ConflictInfo,
        resolution: ConflictResolution,
    ) -> Result<(), String> {
        let is_active = self
            .active_note
            .as_ref()
            .is_some_and(|a| a.object_id == info.note_id);
        let record = self
            .note_store
            .get_sync_conflict_for_note(&info.note_id)
            .ok()
            .flatten();
        self.resolve_conflict_record(info, record, resolution)?;
        self.refresh_all();
        self.refresh_pending_sync_count();
        self.active_modal = self
            .next_sync_conflict()
            .map(|r| crate::state_types::ActiveModal::Conflict(r.info));
        // Avoid calling `open_note` while another dirty conflicted note is active, which would
        // auto-save that note and wipe its `conflict_json`.
        if is_active || !self.editor_dirty {
            self.active_diverged_from_server = false;
            self.open_note(&info.note_id);
        }
        Ok(())
    }

    /// Resolves all currently quarantined sync conflicts with the given strategy without
    /// switching the active editor mid-loop (preventing auto-save from clearing `conflict_json`).
    pub fn resolve_all_conflicts(&mut self, resolution: ConflictResolution) -> usize {
        let conflicts = self.note_store.list_sync_conflicts().unwrap_or_default();
        let active_id = self.active_note.as_ref().map(|n| n.object_id.clone());
        let mut resolved = 0usize;
        let mut active_resolved = false;
        for rec in conflicts {
            let note_id = rec.info.note_id.clone();
            let info = rec.info.clone();
            if self
                .resolve_conflict_record(&info, Some(rec), resolution)
                .is_ok()
            {
                resolved += 1;
                if active_id.as_ref() == Some(&note_id) {
                    active_resolved = true;
                }
            }
        }
        self.refresh_all();
        self.refresh_pending_sync_count();
        self.active_modal = self
            .next_sync_conflict()
            .map(|r| crate::state_types::ActiveModal::Conflict(r.info));
        if active_resolved
            && let Some(id) = active_id
        {
            self.active_diverged_from_server = false;
            self.open_note(&id);
        }
        resolved
    }

    pub(crate) fn sync_unlocked_state_after_server_pull(&mut self, note: &ds_types::models::Note) {
        self.invalidate_note_image_cache(note);
        if note.encrypt || ds_core::crypto::is_salted_ciphertext(&note.content) {
            if self.unlocked_notes.contains_key(&note.object_id) {
                if let Some(pass) = self.unlocked_passphrases.get(&note.object_id)
                    && let Ok(pt) = ds_core::crypto::decrypt_note_html(&note.content, pass)
                {
                    self.unlocked_notes.insert(note.object_id.clone(), pt);
                    self.unlocked_at
                        .insert(note.object_id.clone(), chrono::Utc::now().timestamp());
                } else {
                    self.purge_unlocked_note_state(&note.object_id);
                }
            }
        } else if self.unlocked_notes.contains_key(&note.object_id)
            || self.unlocked_passphrases.contains_key(&note.object_id)
        {
            self.purge_unlocked_note_state(&note.object_id);
        }
    }

    pub(crate) fn clear_pending_sync_for_note(&self, note_id: &ObjectId) {
        if let Some(sqlite) = &self.sqlite_store
            && let Ok(items) = sqlite.list_pending_sync()
        {
            for item in items {
                if &item.source_id == note_id {
                    let _ = sqlite.complete_sync_item(item.id);
                }
            }
        } else if let Some(demo) = &self.demo_store {
            demo.clear_sync_for_source(note_id);
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn create_stack_and_move_notebook() {
        let mut s = super::AppState::with_demo_store();
        assert!(!s.create_stack("  ", None) && s.create_stack("Work", Some("Sprint")));
        assert_eq!(s.nav, super::SidebarNav::Stack("Work".into()));
        let id = s.notebooks.iter().find(|n| n.title == "Sprint" && n.stack.as_deref() == Some("Work")).unwrap().object_id.clone();
        let rows = s.ensure_sidebar_tree();
        assert!(rows.iter().any(|r| matches!(r, crate::sidebar_tree::SidebarRow::Stack { name, .. } if name.as_ref() == "Work")));
        assert!(rows.iter().any(|r| matches!(r, crate::sidebar_tree::SidebarRow::Notebook { object_id, indent: 1, .. } if object_id == &id)));
        s.set_notebook_stack(&id, None); assert!(s.notebooks.iter().any(|n| n.object_id == id && n.stack.is_none()));
        s.set_notebook_stack(&id, Some("Work".into())); assert!(s.notebooks.iter().any(|n| n.object_id == id && n.stack.as_deref() == Some("Work")));
    }

    #[test]
    fn copy_note_and_conflict_duplicate_both_isolate_attachment_ids_and_blobs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = super::AppState::open_local(tmp.path()).unwrap();
        let nb2 = s.default_notebook_id();
        let orig_id = s.create_new_note(false);
        let orig_att = s.attach_file_to_active_note("photo.png", b"IMG_BYTES").unwrap();

        s.copy_or_move_notes(std::slice::from_ref(&orig_id), &nb2, false);
        let copy_id = s
            .note_summaries
            .iter()
            .find(|n| n.object_id != orig_id && n.title.ends_with("(Copy)"))
            .expect("copied note")
            .object_id
            .clone();
        let copy_note = s.note_store.get_note(&copy_id).unwrap();
        let copy_att = copy_note.attachments.values().next().expect("copied att");
        assert_ne!(copy_att.file_id, orig_att.file_id);
        assert_eq!(copy_att.parent_id, copy_id);

        s.note_store.delete_note(&orig_id, true, false).unwrap();
        assert_eq!(
            s.blob_store.get_attachment(&copy_att.file_id).unwrap(),
            b"IMG_BYTES"
        );

        let conflict = super::ConflictInfo {
            note_id: copy_id.clone(),
            local_title: "Local".to_owned(),
            local_content: "<div>local</div>".to_owned(),
            local_mtime: 10,
            server_title: "Server".to_owned(),
            server_content: "<div>server</div>".to_owned(),
            server_mtime: 20,
            server_ver: "v2".to_owned(),
        };
        s.resolve_conflict(&conflict, super::ConflictResolution::DuplicateBoth).unwrap();
        let dup_id = s
            .note_summaries
            .iter()
            .find(|n| n.title.ends_with("(Conflict Copy)"))
            .expect("conflict copy")
            .object_id
            .clone();
        let dup_note = s.note_store.get_note(&dup_id).unwrap();
        let dup_att = dup_note.attachments.values().next().expect("conflict copy att");
        assert_ne!(dup_att.file_id, copy_att.file_id);
        assert_eq!(dup_att.parent_id, dup_id);
    }

    #[test]
    fn move_active_note_updates_active_note_parent_and_survives_autosave() {
        let mut s = super::AppState::with_demo_store();
        s.create_notebook("Target NB", None);
        let target_nb = s.notebooks.iter().find(|n| n.title == "Target NB").unwrap().object_id.clone();
        s.select_nav(super::SidebarNav::AllNotes);
        let note_id = s.create_new_note(false);
        let orig_nb = s.active_note.as_ref().unwrap().parent_id.clone();
        assert_ne!(orig_nb, target_nb);

        s.set_editor_title("Edited Before Move".to_owned());
        s.copy_or_move_notes(std::slice::from_ref(&note_id), &target_nb, true);
        assert_eq!(s.active_note.as_ref().unwrap().parent_id, target_nb);

        s.set_editor_title("Edited After Move".to_owned());
        s.save_active_note().unwrap();
        assert_eq!(s.note_store.get_note(&note_id).unwrap().parent_id, target_nb);
    }

    #[test]
    fn resolve_conflict_keep_server_discards_dirty_buffer_and_updates_unlocked_encrypted_note() {
        let mut s = super::AppState::with_demo_store();
        let plain_id = s.create_new_note(false);
        s.set_editor_title("Dirty Local".to_owned());
        assert!(s.editor_dirty);
        let c1 = super::ConflictInfo {
            note_id: plain_id.clone(),
            local_title: "Dirty Local".to_owned(),
            local_content: "<div>local</div>".to_owned(),
            local_mtime: 10,
            server_title: "Authoritative Server".to_owned(),
            server_content: "<div>Server Body</div>".to_owned(),
            server_mtime: 20,
            server_ver: "v9".to_owned(),
        };
        s.resolve_conflict(&c1, super::ConflictResolution::KeepServer).unwrap();
        assert_eq!(s.note_store.get_note(&plain_id).unwrap().ver, "v9");
        assert_eq!(s.editor_doc.plain_text().trim(), "Server Body");

        let enc_id = s.create_encrypted_note("pw123").unwrap();
        let server_ct = ds_core::crypto::encrypt_note_html("<div>Server Encrypted</div>", "pw123").unwrap();
        let c2 = super::ConflictInfo {
            note_id: enc_id.clone(),
            local_title: "Local".to_owned(),
            local_content: String::new(),
            local_mtime: 10,
            server_title: "Server Enc".to_owned(),
            server_content: server_ct,
            server_mtime: 30,
            server_ver: "v10".to_owned(),
        };
        s.resolve_conflict(&c2, super::ConflictResolution::KeepServer).unwrap();
        assert_eq!(s.editor_doc.plain_text().trim(), "Server Encrypted");
    }

    #[test]
    fn resolve_conflict_preserves_deleted_attachments_full_server_fields_and_drains_all() {
        use ds_types::{NoteStore, ObjectId};
        let tmp = tempfile::tempdir().unwrap();
        let mut s = super::AppState::open_local(tmp.path()).unwrap();
        let nb1 = s.default_notebook_id();
        s.create_notebook("Server Target", None);
        let nb2 = s
            .notebooks
            .iter()
            .find(|n| n.title == "Server Target")
            .unwrap()
            .object_id
            .clone();
        s.select_nav(super::SidebarNav::Notebook(nb1.clone()));
        let n1_id = s.create_new_note(false);
        let n2_id = s.create_new_note(false);
        let n3_id = s.create_new_note(false);
        if let Some(sqlite) = &s.sqlite_store {
            for item in sqlite.list_pending_sync().unwrap() {
                sqlite.complete_sync_item(item.id).unwrap();
            }
        }

        let quarantine = |s: &super::AppState, note_id: &ObjectId, deleted_atts: Vec<String>, srv_parent: &ObjectId, srv_tags: Vec<String>| {
            let mut local = s.note_store.get_note(note_id).unwrap();
            local.ver = "1".to_owned();
            s.note_store.save_note(&local, true).unwrap();
            let (item, rev) = s.note_store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
            assert_eq!(&item.source_id, note_id);
            let mut srv = local.clone();
            srv.title = format!("Server {}", note_id.as_str());
            srv.content = "<p>server-body</p>".to_owned();
            srv.ver = "9".to_owned();
            srv.parent_id = srv_parent.clone();
            srv.tags = srv_tags;
            let rec = ds_types::SyncConflictRecord {
                queue_id: item.id,
                info: super::ConflictInfo {
                    note_id: note_id.clone(),
                    local_title: local.title,
                    server_title: srv.title.clone(),
                    local_content: local.content,
                    server_content: srv.content.clone(),
                    local_mtime: 10,
                    server_mtime: 20,
                    server_ver: "9".to_owned(),
                },
                server_note: Some(srv),
                deleted_attachments: deleted_atts,
            };
            s.note_store.mark_sync_conflict(item.id, rev, &rec).unwrap();
            rec.info
        };

        let c1 = quarantine(&s, &n1_id, vec!["rf_gone".to_owned()], &nb1, vec![]);
        let c2 = quarantine(&s, &n2_id, vec![], &nb2, vec!["srv-tag".to_owned()]);
        let _c3 = quarantine(&s, &n3_id, vec![], &nb1, vec![]);

        s.resolve_conflict(&c1, super::ConflictResolution::KeepMine).unwrap();
        let q_after_c1 = s.sqlite_store.as_ref().unwrap().list_pending_sync().unwrap();
        let row_n1 = q_after_c1.iter().find(|i| i.source_id == n1_id).unwrap();
        assert!(row_n1.payload_json.contains("\"ver\":\"9\""));
        assert!(row_n1.payload_json.contains("rf_gone"));

        s.resolve_conflict(&c2, super::ConflictResolution::KeepServer).unwrap();
        let saved_n2 = s.note_store.get_note(&n2_id).unwrap();
        assert_eq!(saved_n2.parent_id, nb2);
        assert_eq!(saved_n2.tags, vec!["srv-tag".to_owned()]);
        assert_eq!(saved_n2.ver, "9");

        let resolved = s.resolve_all_conflicts(super::ConflictResolution::KeepServer);
        assert_eq!(resolved, 1);
        assert_eq!(s.note_store.sync_conflict_count().unwrap(), 0);
        assert!(s.active_modal.is_none());
    }

    #[test]
    fn resolve_conflict_keep_server_clears_ver_only_when_server_attachments_differ() {
        use ds_types::{Attachment, NoteStore, ObjectId};
        let tmp = tempfile::tempdir().unwrap();
        let mut s = super::AppState::open_local(tmp.path()).unwrap();
        let nb1 = s.default_notebook_id();
        s.select_nav(super::SidebarNav::Notebook(nb1));
        let n_match_id = s.create_new_note(false);
        let n_diff_id = s.create_new_note(false);
        if let Some(sqlite) = &s.sqlite_store {
            for item in sqlite.list_pending_sync().unwrap() {
                sqlite.complete_sync_item(item.id).unwrap();
            }
        }

        let make_att = |parent: &ObjectId, fid: &str| Attachment {
            file_id: ObjectId::from(fid),
            remote_file_id: Some(ObjectId::from(fid)),
            parent_id: parent.clone(),
            md5: String::new(),
            path: String::new(),
            filename: format!("{fid}.bin"),
            size: 12,
            width: 0,
            height: 0,
            mime_type: "application/octet-stream".to_owned(),
            ctime: 1,
            ref_id: None,
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: false,
            extra: None,
        };

        // Matching remote attachment preserves srv.ver.
        let mut n_match = s.note_store.get_note(&n_match_id).unwrap();
        n_match.ver = "1".to_owned();
        n_match
            .attachments
            .insert("rf_same".to_owned(), make_att(&n_match_id, "rf_same"));
        s.note_store.save_note(&n_match, true).unwrap();
        let (q1, rev1) = s.note_store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
        let mut srv1 = n_match.clone();
        srv1.ver = "12".to_owned();
        s.note_store
            .mark_sync_conflict(
                q1.id,
                rev1,
                &ds_types::SyncConflictRecord {
                    queue_id: q1.id,
                    info: super::ConflictInfo {
                        note_id: n_match_id.clone(),
                        local_title: n_match.title.clone(),
                        server_title: srv1.title.clone(),
                        local_content: n_match.content.clone(),
                        server_content: srv1.content.clone(),
                        local_mtime: 10,
                        server_mtime: 20,
                        server_ver: "12".to_owned(),
                    },
                    server_note: Some(srv1),
                    deleted_attachments: vec![],
                },
            )
            .unwrap();
        let c1 = s
            .note_store
            .get_sync_conflict_for_note(&n_match_id)
            .unwrap()
            .unwrap()
            .info;
        s.resolve_conflict(&c1, super::ConflictResolution::KeepServer).unwrap();
        assert_eq!(s.note_store.get_note(&n_match_id).unwrap().ver, "12");

        // Missing server attachment clears ver so follow-up pull hydrates it.
        let mut n_diff = s.note_store.get_note(&n_diff_id).unwrap();
        n_diff.ver = "1".to_owned();
        s.note_store.save_note(&n_diff, true).unwrap();
        let (q2, rev2) = s.note_store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
        let mut srv2 = n_diff.clone();
        srv2.ver = "15".to_owned();
        srv2.attachments
            .insert("rf_new".to_owned(), make_att(&n_diff_id, "rf_new"));
        s.note_store
            .mark_sync_conflict(
                q2.id,
                rev2,
                &ds_types::SyncConflictRecord {
                    queue_id: q2.id,
                    info: super::ConflictInfo {
                        note_id: n_diff_id.clone(),
                        local_title: n_diff.title.clone(),
                        server_title: srv2.title.clone(),
                        local_content: n_diff.content.clone(),
                        server_content: srv2.content.clone(),
                        local_mtime: 10,
                        server_mtime: 20,
                        server_ver: "15".to_owned(),
                    },
                    server_note: Some(srv2),
                    deleted_attachments: vec![],
                },
            )
            .unwrap();
        let c2 = s
            .note_store
            .get_sync_conflict_for_note(&n_diff_id)
            .unwrap()
            .unwrap()
            .info;
        s.resolve_conflict(&c2, super::ConflictResolution::KeepServer).unwrap();
        assert_eq!(s.note_store.get_note(&n_diff_id).unwrap().ver, "");
    }

    #[test]
    fn delete_notebook_clears_active_note_and_purges_unlocked_passphrase() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = super::AppState::open_local(tmp.path()).unwrap();
        s.create_notebook("Doomed", None);
        let nb_id = s.notebooks.iter().find(|n| n.title == "Doomed").unwrap().object_id.clone();
        s.select_nav(super::SidebarNav::Notebook(nb_id.clone()));
        let enc_id = s.create_encrypted_note("pw123").unwrap();
        assert!(s.unlocked_passphrases.contains_key(&enc_id));

        let _ = s.delete_notebook(&nb_id);
        assert!(s.active_note.is_none());
        assert!(s.editor_doc.plain_text().is_empty());
        assert!(!s.unlocked_notes.contains_key(&enc_id));
        assert!(!s.unlocked_passphrases.contains_key(&enc_id));
    }

    #[test]
    fn preset_notebook_is_not_deleted_by_delete_notebook() {
        let mut s = super::AppState::with_demo_store();
        s.create_notebook("PresetGuard", None);
        let nb_id = s
            .notebooks
            .iter()
            .find(|n| n.title == "PresetGuard")
            .unwrap()
            .object_id
            .clone();
        let mut nb = s.note_store.get_notebook(&nb_id).unwrap().unwrap();
        nb.preset = true;
        s.note_store.save_notebook(&nb, false).unwrap();
        s.refresh_all();
        let before = s.note_store.list_notebooks().unwrap().len();
        let _ = s.delete_notebook(&nb_id);
        assert_eq!(s.note_store.list_notebooks().unwrap().len(), before);
        assert!(s.note_store.get_notebook(&nb_id).unwrap().is_some_and(|n| n.preset));
    }

    #[test]
    fn copy_or_move_notes_reports_outcomes_skips_and_prunes_stale_selection() {
        let mut s = super::AppState::with_demo_store();
        s.create_notebook("Src NB", Some("Work".to_owned()));
        let src_nb = s
            .notebooks
            .iter()
            .find(|n| n.title == "Src NB")
            .unwrap()
            .object_id
            .clone();
        s.create_notebook("Dst NB", None);
        let dst_nb = s
            .notebooks
            .iter()
            .find(|n| n.title == "Dst NB")
            .unwrap()
            .object_id
            .clone();
        s.create_notebook("Archived NB", None);
        let arch_nb = s
            .notebooks
            .iter()
            .find(|n| n.title == "Archived NB")
            .unwrap()
            .object_id
            .clone();
        s.toggle_notebook_archive(&arch_nb);

        s.select_nav(super::SidebarNav::Notebook(src_nb.clone()));
        let n_move = s.create_new_note(false);
        let n_stay = s.create_new_note(false);
        let n_ro = s.create_new_note(false);
        let mut ro_note = s.note_store.get_note(&n_ro).unwrap();
        ro_note.perm = super::PermissionLevel::Ro;
        s.note_store.save_note(&ro_note, false).unwrap();
        s.refresh_all();

        let missing = s.copy_or_move_notes(
            std::slice::from_ref(&n_move),
            &super::ObjectId::from("nb_missing"),
            true,
        );
        assert_eq!(missing.moved_or_copied, 0);
        assert_eq!(missing.skipped_readonly, 1);
        assert_eq!(missing.target_title, "");

        let arch_res = s.copy_or_move_notes(&[n_move.clone(), n_stay.clone()], &arch_nb, true);
        assert_eq!(arch_res.moved_or_copied, 0);
        assert_eq!(arch_res.skipped_readonly, 2);
        assert_eq!(arch_res.target_title, "Archived NB");

        let before_mtime = s.note_store.get_note(&n_stay).unwrap().mtime;
        let same_res = s.copy_or_move_notes(&[n_stay.clone(), n_ro.clone()], &src_nb, true);
        assert_eq!(same_res.moved_or_copied, 0);
        assert_eq!(same_res.skipped_same_notebook, 1);
        assert_eq!(same_res.skipped_readonly, 1);
        assert_eq!(s.note_store.get_note(&n_stay).unwrap().mtime, before_mtime);

        s.selected_note_ids = vec![n_move.clone(), n_stay.clone()];
        let move_res = s.copy_or_move_notes(
            &[n_move.clone(), n_move.clone(), n_ro.clone()],
            &dst_nb,
            true,
        );
        assert_eq!(move_res.moved_or_copied, 1);
        assert_eq!(move_res.skipped_readonly, 1);
        assert_eq!(move_res.skipped_same_notebook, 0);
        assert_eq!(move_res.target_title, "Dst NB");
        assert_eq!(s.note_store.get_note(&n_move).unwrap().parent_id, dst_nb);
        assert_eq!(s.selected_note_ids, vec![n_stay.clone()]);

        let n_trash = s.create_new_note(false);
        s.note_store.delete_note(&n_trash, false, false).unwrap();
        let copy_res = s.copy_or_move_notes(std::slice::from_ref(&n_trash), &dst_nb, false);
        assert_eq!(copy_res.moved_or_copied, 1);
        let copied = s
            .note_store
            .list_notes(Some(&dst_nb), false, s.sort_by, s.sort_dir)
            .unwrap();
        assert!(copied.iter().any(|n| n.object_id != n_move && !n.recycle && !n.archive));
    }

    #[test]
    fn writable_notebooks_grouped_and_delete_notebook_order_cleanup() {
        let mut s = super::AppState::with_demo_store();
        s.create_notebook("Zeta", Some("StackZ".to_owned()));
        let zeta = s.notebooks.iter().find(|n| n.title == "Zeta").unwrap().object_id.clone();
        s.create_notebook("Alpha", Some("StackA".to_owned()));
        let alpha = s.notebooks.iter().find(|n| n.title == "Alpha").unwrap().object_id.clone();
        s.create_notebook("Un1", None);
        let un1 = s.notebooks.iter().find(|n| n.title == "Un1").unwrap().object_id.clone();
        s.create_notebook("Un2", None);
        let un2 = s.notebooks.iter().find(|n| n.title == "Un2").unwrap().object_id.clone();
        s.create_notebook("RO_NB", None);
        let mut ro_nb = s.notebooks.iter().find(|n| n.title == "RO_NB").unwrap().clone();
        ro_nb.perm = super::PermissionLevel::Ro;
        s.note_store.save_notebook(&ro_nb, false).unwrap();
        s.stack_order = vec!["StackZ".to_owned()];
        s.notebook_order = vec![un2.clone(), un1.clone(), alpha.clone(), zeta.clone()];
        s.refresh_all();

        let (stacks, unstacked) = s.writable_notebooks_grouped();
        let stack_names: Vec<&str> = stacks.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(stack_names, vec!["StackZ", "Engineering", "StackA"]);
        let unstacked_ids: Vec<&super::ObjectId> = unstacked.iter().map(|n| &n.object_id).collect();
        assert_eq!(unstacked_ids[0], &un2);
        assert_eq!(unstacked_ids[1], &un1);
        assert!(!unstacked.iter().any(|n| n.object_id == ro_nb.object_id));

        let _ = s.delete_notebook(&un2);
        assert!(!s.notebook_order.contains(&un2));
        assert_eq!(
            s.note_store.load_settings().unwrap().notebook_order,
            s.notebook_order
        );
    }

    #[test]
    fn resolve_conflict_preserves_dirty_active_note_and_duplicate_both_flushes_edits() {
        use ds_types::NoteStore;
        let tmp = tempfile::tempdir().unwrap();
        let mut s = super::AppState::open_local(tmp.path()).unwrap();
        let nb = s.default_notebook_id();
        s.select_nav(super::SidebarNav::Notebook(nb));
        let active_id = s.create_new_note(false);
        let other_id = s.create_new_note(false);
        if let Some(sqlite) = &s.sqlite_store {
            for item in sqlite.list_pending_sync().unwrap() {
                sqlite.complete_sync_item(item.id).unwrap();
            }
        }

        let quarantine = |s: &super::AppState, id: &super::ObjectId, srv_title: &str, srv_body: &str| {
            let mut local = s.note_store.get_note(id).unwrap();
            local.ver = "1".to_owned();
            s.note_store.save_note(&local, true).unwrap();
            let mut srv = local.clone();
            srv.title = srv_title.to_owned();
            srv.content = srv_body.to_owned();
            srv.ver = "5".to_owned();
            let mut rec = ds_types::SyncConflictRecord {
                queue_id: 0,
                info: super::ConflictInfo {
                    note_id: id.clone(),
                    local_title: local.title,
                    server_title: srv.title.clone(),
                    local_content: local.content,
                    server_content: srv.content.clone(),
                    local_mtime: 10,
                    server_mtime: 20,
                    server_ver: "5".to_owned(),
                },
                server_note: Some(srv),
                deleted_attachments: vec![],
            };
            let (head, hrev) = s
                .note_store
                .peek_sync_head_with_revision(i64::MAX)
                .unwrap()
                .unwrap();
            assert_eq!(head.source_id, *id);
            rec.queue_id = head.id;
            s.note_store.mark_sync_conflict(head.id, hrev, &rec).unwrap();
            rec.info
        };

        let other_info = quarantine(&s, &other_id, "Other Server", "<p>other srv</p>");
        let _active_info = quarantine(&s, &active_id, "Active Server", "<p>active srv</p>");

        // Make `active_id` dirty in the editor before resolving `other_id`.
        s.open_note(&active_id);
        s.editor_title = "Dirty Local Title".to_owned();
        s.editor_doc = crate::rich_model::RichDocument::from_html("<p>Dirty Local Body</p>");
        s.editor_dirty = true;

        s.resolve_conflict(&other_info, super::ConflictResolution::KeepServer)
            .unwrap();
        assert!(s.editor_dirty);
        assert_eq!(s.editor_title, "Dirty Local Title");
        assert!(s.editor_doc.to_html().contains("Dirty Local Body"));
        assert!(s.note_store.get_sync_conflict_for_note(&active_id).unwrap().is_some());

        // `resolve_all_conflicts` with `DuplicateBoth` flushes dirty active content and updates brief.
        let resolved = s.resolve_all_conflicts(super::ConflictResolution::DuplicateBoth);
        assert_eq!(resolved, 1);
        assert_eq!(s.note_store.sync_conflict_count().unwrap(), 0);
        assert!(!s.editor_dirty);

        let orig = s.note_store.get_note(&active_id).unwrap();
        assert_eq!(orig.title, "Active Server");
        assert_eq!(orig.content, "<p>active srv</p>");
        let notes = s
            .note_store
            .list_notes(None, false, s.sort_by, s.sort_dir)
            .unwrap();
        let dup_summary = notes
            .iter()
            .find(|n| n.title == "Dirty Local Title (Conflict Copy)")
            .expect("expected conflict copy carrying dirty title");
        let dup = s.note_store.get_note(&dup_summary.object_id).unwrap();
        assert!(dup.content.contains("Dirty Local Body"));
        assert!(dup.brief.contains("Dirty Local Body"));
    }

    #[test]
    fn sync_unlocked_state_after_server_pull_purges_passphrase_when_decrypted_remotely() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = super::AppState::open_local(tmp.path()).unwrap();
        let enc_id = s.create_encrypted_note("pw123").unwrap();
        assert!(s.unlocked_notes.contains_key(&enc_id));
        assert!(s.unlocked_passphrases.contains_key(&enc_id));

        let mut remote_plain = s.note_store.get_note(&enc_id).unwrap();
        remote_plain.encrypt = false;
        remote_plain.content = "<p>now plain</p>".to_owned();
        s.note_store.save_note(&remote_plain, false).unwrap();

        s.sync_unlocked_state_after_server_pull(&remote_plain);
        assert!(!s.unlocked_notes.contains_key(&enc_id));
        assert!(!s.unlocked_passphrases.contains_key(&enc_id));
    }
}
