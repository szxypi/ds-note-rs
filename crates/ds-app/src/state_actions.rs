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

    pub fn delete_notebook(&mut self, notebook_id: &ObjectId) {
        for recycle in [false, true] {
            if let Ok(notes) =
                self.note_store
                    .list_notes(Some(notebook_id), recycle, self.sort_by, self.sort_dir)
            {
                for s in notes {
                    self.purge_unlocked_note_state(&s.object_id);
                }
            }
        }
        let _ = self.note_store.delete_notebook(notebook_id, true);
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

    pub fn resolve_conflict(&mut self, info: &ConflictInfo, resolution: ConflictResolution) {
        let is_active = self
            .active_note
            .as_ref()
            .is_some_and(|a| a.object_id == info.note_id);
        match resolution {
            ConflictResolution::KeepMine => {
                self.clear_pending_sync_for_note(&info.note_id);
                if is_active && self.editor_dirty && self.is_active_note_editable() {
                    if let Some(active) = &mut self.active_note {
                        active.ver = info.server_ver.clone();
                    }
                    let _ = self.save_active_note();
                } else if let Ok(mut note) = self.note_store.get_note(&info.note_id) {
                    note.ver = info.server_ver.clone();
                    let _ = self.note_store.save_note(&note, true);
                    if is_active {
                        self.editor_dirty = false;
                    }
                }
            }
            ConflictResolution::KeepServer => {
                if is_active {
                    self.editor_dirty = false;
                }
                if let Ok(mut note) = self.note_store.get_note(&info.note_id) {
                    note.title = info.server_title.clone();
                    note.content = info.server_content.clone();
                    note.ver = info.server_ver.clone();
                    note.mtime = info.server_mtime;
                    let _ = self
                        .blob_store
                        .put_note_content(&note.object_id, note.content.as_bytes());
                    let _ = self.note_store.save_note(&note, false);
                    self.sync_unlocked_state_after_server_pull(&note);
                }
                self.clear_pending_sync_for_note(&info.note_id);
            }
            ConflictResolution::DuplicateBoth => {
                if is_active {
                    self.editor_dirty = false;
                }
                if let Ok(mut mine) = self.note_store.get_note(&info.note_id) {
                    let dup_id = ObjectId::mint_local(LocalPrefix::Note);
                    mine.object_id = dup_id.clone();
                    mine.remote_object_id = None;
                    mine.ver.clear();
                    mine.title = format!("{} (Conflict Copy)", info.local_title);
                    mine.content = info.local_content.clone();
                    mine.attachments =
                        self.clone_note_attachments_for_copy(&mine.attachments, &dup_id);
                    let _ = self.note_store.save_note(&mine, true);
                    if !mine.encrypt {
                        let _ = self
                            .blob_store
                            .put_note_content(&dup_id, info.local_content.as_bytes());
                    }
                }
                if let Ok(mut server) = self.note_store.get_note(&info.note_id) {
                    server.title = info.server_title.clone();
                    server.content = info.server_content.clone();
                    server.ver = info.server_ver.clone();
                    server.mtime = info.server_mtime;
                    let _ = self
                        .blob_store
                        .put_note_content(&server.object_id, server.content.as_bytes());
                    let _ = self.note_store.save_note(&server, false);
                    self.sync_unlocked_state_after_server_pull(&server);
                }
                self.clear_pending_sync_for_note(&info.note_id);
            }
        }
        self.active_modal = None;
        self.refresh_all();
        self.open_note(&info.note_id);
    }

    fn sync_unlocked_state_after_server_pull(&mut self, note: &ds_types::models::Note) {
        self.invalidate_note_image_cache(note);
        if (note.encrypt || ds_core::crypto::is_salted_ciphertext(&note.content))
            && self.unlocked_notes.contains_key(&note.object_id)
        {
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
        s.resolve_conflict(&conflict, super::ConflictResolution::DuplicateBoth);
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
        s.resolve_conflict(&c1, super::ConflictResolution::KeepServer);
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
        s.resolve_conflict(&c2, super::ConflictResolution::KeepServer);
        assert_eq!(s.editor_doc.plain_text().trim(), "Server Encrypted");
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

        s.delete_notebook(&nb_id);
        assert!(s.active_note.is_none());
        assert!(s.editor_doc.plain_text().is_empty());
        assert!(!s.unlocked_notes.contains_key(&enc_id));
        assert!(!s.unlocked_passphrases.contains_key(&enc_id));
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

        s.delete_notebook(&un2);
        assert!(!s.notebook_order.contains(&un2));
        assert_eq!(
            s.note_store.load_settings().unwrap().notebook_order,
            s.notebook_order
        );
    }
}
