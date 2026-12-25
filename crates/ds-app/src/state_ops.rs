//! Note editing, tag, shortcut, and recycle operations on [`AppState`].

use crate::i18n_ui::tr;
use crate::rich_markdown::{ParsedMarkdown, rich_doc_to_markdown};
use crate::rich_model::{RichBlock, RichDocument};
use crate::state::{AppState, EditorMode, SidebarNav};
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::{Note, OwnerInfo, PermissionLevel, Shortcut};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) const DEFAULT_EDIT_COMMIT_MSG: &str = r#"{"device":"DS Note RS","listable":true}"#;

impl AppState {
    /// Opens `note_id` into the editor pane (flushing any dirty edits first).
    pub fn open_note(&mut self, note_id: &ObjectId) {
        if self.editor_dirty {
            let _ = self.save_active_note();
        }
        self.selected_note_ids = vec![note_id.clone()];
        self.editor_undo.clear();

        if let Ok(note) = self.note_store.get_note(note_id) {
            self.editor_title = note.title.clone();
            if note.encrypt {
                if let Some(unlocked_html) = self.unlocked_notes.get(note_id) {
                    self.unlocked_at
                        .insert(note_id.clone(), chrono::Utc::now().timestamp());
                    self.editor_doc = RichDocument::from_html(unlocked_html);
                } else {
                    self.editor_doc = RichDocument::empty();
                }
            } else {
                let html = self
                    .blob_store
                    .get_note_content(note_id)
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| note.content.clone());
                self.editor_doc = RichDocument::from_html(&html);
            }
            self.active_note = Some(note);
            self.active_diverged_from_server = false;
            self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
            self.md_parse = ParsedMarkdown::default();
            self.editor_dirty = false;
            self.editor_markdown_ahead = false;
            self.editor_revision = self.editor_revision.wrapping_add(1);
            self.editor_doc_revision = self.editor_doc_revision.wrapping_add(1);
            self.editor_markdown_revision = self.editor_markdown_revision.wrapping_add(1);
            self.find_cache.clear();
        }
    }

    /// Clears the active note and resets editor buffers when no note is open.
    pub fn clear_active_note(&mut self) {
        self.active_note = None;
        self.active_diverged_from_server = false;
        self.selected_note_ids.clear();
        self.editor_title.clear();
        self.editor_doc = RichDocument::empty();
        self.editor_markdown.clear();
        self.md_parse = ParsedMarkdown::default();
        self.editor_dirty = false;
        self.editor_markdown_ahead = false;
        self.editor_undo.clear();
        self.find_cache.clear();
        self.editor_revision = self.editor_revision.wrapping_add(1);
        self.editor_doc_revision = self.editor_doc_revision.wrapping_add(1);
        self.editor_markdown_revision = self.editor_markdown_revision.wrapping_add(1);
    }

    /// Creates a new unencrypted note in the active or preset notebook and opens it.
    pub fn create_new_note(&mut self, encrypted: bool) -> ObjectId {
        let _ = encrypted;
        self.create_note_inner(None)
    }

    /// Creates a new AES-256 encrypted note using a user-supplied `passphrase`.
    pub fn create_encrypted_note(&mut self, passphrase: &str) -> Result<ObjectId, String> {
        if passphrase.trim().is_empty() {
            return Err("Passphrase cannot be empty".to_owned());
        }
        Ok(self.create_note_inner(Some(passphrase)))
    }

    fn create_note_inner(&mut self, passphrase: Option<&str>) -> ObjectId {
        // A new note must be editable.
        self.leave_zen_mode();
        let now = chrono::Utc::now().timestamp();
        let parent_id = match &self.nav {
            SidebarNav::Notebook(id) => id.clone(),
            _ => self.default_notebook_id(),
        };
        let id = ObjectId::mint_local(LocalPrefix::Note);
        let encrypted = passphrase.is_some();
        let content = match passphrase {
            Some(pass) => ds_core::crypto::encrypt_note_html("<div></div>", pass).unwrap_or_default(),
            None => "<div></div>".to_owned(),
        };
        let note = Note {
            object_id: id.clone(),
            remote_object_id: None,
            parent_id,
            title: tr(self.locale, "untitled_note").to_owned(),
            brief: String::new(),
            content,
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo {
                uid: self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024),
                display_name: self
                    .server_info
                    .as_ref()
                    .map(|s| s.username.clone())
                    .unwrap_or_else(|| "scott".to_owned()),
            },
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".to_owned(),
            mtime: now,
            ctime: now,
            recycle: false,
            encrypt: encrypted,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: Vec::new(),
            attachments: BTreeMap::new(),
        };
        let _ = self.note_store.save_note(&note, true);
        if let Some(pass) = passphrase {
            self.unlocked_notes.insert(id.clone(), "<div></div>".to_owned());
            self.unlocked_passphrases
                .insert(id.clone(), zeroize::Zeroizing::new(pass.to_owned()));
            self.unlocked_at.insert(id.clone(), now);
        } else {
            let _ = self.blob_store.put_note_content(&id, note.content.as_bytes());
        }
        self.refresh_all();
        self.open_note(&id);
        id
    }

    /// Returns `true` if the active note can be edited in the editor.
    #[must_use]
    pub fn is_active_note_editable(&self) -> bool {
        if self.is_zen() {
            return false;
        }
        let Some(note) = &self.active_note else {
            return false;
        };
        if note.recycle || note.archive || note.perm == PermissionLevel::Ro {
            return false;
        }
        if note.encrypt && !self.unlocked_notes.contains_key(&note.object_id) {
            return false;
        }
        true
    }

    fn touch_active_encrypted_note(&mut self) {
        if let Some(active_id) = self
            .active_note
            .as_ref()
            .filter(|n| n.encrypt)
            .map(|n| n.object_id.clone())
        {
            self.touch_unlocked_note(&active_id, chrono::Utc::now().timestamp());
        }
    }

    /// Marks the active note dirty and increments the editor revision counters.
    pub fn mark_editor_dirty(&mut self) {
        self.editor_dirty = true;
        self.editor_revision = self.editor_revision.wrapping_add(1);
        self.editor_doc_revision = self.editor_doc_revision.wrapping_add(1);
        self.editor_markdown_revision = self.editor_markdown_revision.wrapping_add(1);
        self.touch_active_encrypted_note();
    }

    /// Updates `editor_markdown` and immediately synchronizes `editor_doc` (used in Split/Preview).
    pub fn set_editor_markdown(&mut self, md: String) {
        self.editor_markdown = md;
        self.editor_doc = self.md_parse.update(&self.editor_markdown);
        self.editor_markdown_ahead = false;
        self.editor_dirty = true;
        self.editor_revision = self.editor_revision.wrapping_add(1);
        self.editor_doc_revision = self.editor_doc_revision.wrapping_add(1);
        self.editor_markdown_revision = self.editor_markdown_revision.wrapping_add(1);
        self.touch_active_encrypted_note();
    }

    /// Updates `editor_markdown` lazily without reparsing `editor_doc` until save or mode switch.
    pub fn set_editor_markdown_lazy(&mut self, md: String) {
        self.editor_markdown = md;
        self.editor_markdown_ahead = true;
        self.editor_dirty = true;
        self.editor_revision = self.editor_revision.wrapping_add(1);
        self.editor_markdown_revision = self.editor_markdown_revision.wrapping_add(1);
        self.touch_active_encrypted_note();
    }

    /// Materializes pending `editor_markdown` into `editor_doc` when `editor_markdown_ahead` is set.
    pub fn flush_markdown_to_doc(&mut self) {
        if self.editor_markdown_ahead {
            self.editor_doc = self.md_parse.update(&self.editor_markdown);
            self.editor_doc_revision = self.editor_doc_revision.wrapping_add(1);
            self.editor_markdown_ahead = false;
        }
    }

    /// Switches editor mode while keeping `editor_doc` and `editor_markdown` synchronized.
    pub fn set_editor_mode(&mut self, mode: EditorMode) {
        if self.editor_mode == mode {
            return;
        }
        if self.editor_mode == EditorMode::RichText {
            self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
            self.md_parse = ParsedMarkdown::default();
            self.editor_markdown_revision = self.editor_markdown_revision.wrapping_add(1);
            self.editor_markdown_ahead = false;
        } else if self.editor_markdown_ahead
            || matches!(
                mode,
                EditorMode::RichText | EditorMode::MarkdownPreview | EditorMode::MarkdownSplit
            )
        {
            self.flush_markdown_to_doc();
        }
        self.editor_mode = mode;
    }

    /// Returns `true` while the read-only Zen reading view is on.
    #[must_use]
    pub fn is_zen(&self) -> bool {
        self.zen_return_mode.is_some()
    }

    /// Saves pending edits and switches to the Zen reading view.
    ///
    /// Returns `Ok(false)` when there is nothing to read: Zen mode is already on, the To-Do
    /// center is showing, no note is open, or the note is encrypted and locked.
    ///
    /// # Errors
    ///
    /// Returns the save error, leaving Zen mode off so the unsaved edits stay editable.
    pub fn enter_zen_mode(&mut self) -> Result<bool, String> {
        if self.is_zen() || self.nav.is_todo() {
            return Ok(false);
        }
        let readable = self.active_note.as_ref().is_some_and(|n| {
            !n.encrypt || self.unlocked_notes.contains_key(&n.object_id)
        });
        if !readable {
            return Ok(false);
        }
        self.flush_markdown_to_doc();
        if self.editor_dirty && self.is_active_note_editable() {
            self.save_active_note()?;
        }
        let prev = self.editor_mode;
        self.set_editor_mode(EditorMode::MarkdownPreview);
        self.zen_return_mode = Some(prev);
        Ok(true)
    }

    /// Leaves Zen mode and restores the previous editor mode. Returns `false` if it was off.
    pub fn leave_zen_mode(&mut self) -> bool {
        let Some(prev) = self.zen_return_mode.take() else {
            return false;
        };
        self.set_editor_mode(prev);
        true
    }

    /// Updates the editor title and pushes a coalesced delta undo entry.
    pub fn set_editor_title(&mut self, next_title: String) {
        if self.editor_title != next_title {
            let old = std::mem::replace(&mut self.editor_title, next_title.clone());
            self.editor_undo.push_title_change(old, next_title);
            self.mark_editor_dirty();
        }
    }

    /// Mutates block `idx` via copy-on-write (`Arc::make_mut`) and pushes a coalesced delta undo entry.
    pub fn mutate_editor_block(&mut self, idx: usize, f: impl FnOnce(&mut RichBlock)) -> bool {
        let Some(old_arc) = self.editor_doc.blocks.get(idx).cloned() else {
            return false;
        };
        let block_mut = Arc::make_mut(&mut self.editor_doc.blocks[idx]);
        f(block_mut);
        let new_arc = Arc::clone(&self.editor_doc.blocks[idx]);
        if old_arc != new_arc {
            if matches!(
                old_arc.as_ref(),
                RichBlock::OrderedItem { .. } | RichBlock::BulletItem { .. }
            ) || matches!(
                new_arc.as_ref(),
                RichBlock::OrderedItem { .. } | RichBlock::BulletItem { .. }
            ) {
                crate::rich_model::renumber_ordered_lists(&mut self.editor_doc.blocks);
            }
            self.editor_undo.push_modify_block(idx, old_arc, new_arc);
            self.mark_editor_dirty();
            true
        } else {
            false
        }
    }

    /// Inserts `block` at `idx` and records a delta undo entry.
    pub fn insert_editor_block(&mut self, idx: usize, block: RichBlock) -> usize {
        let at = idx.min(self.editor_doc.blocks.len());
        let arc = Arc::new(block);
        self.editor_doc.blocks.insert(at, Arc::clone(&arc));
        crate::rich_model::renumber_ordered_lists(&mut self.editor_doc.blocks);
        self.editor_undo.push_insert_block(at, arc);
        self.mark_editor_dirty();
        at
    }

    /// Ensures `find_cache` is synchronized with the current `editor_doc` revision and query.
    pub fn ensure_find_cache(&mut self) {
        self.find_cache
            .ensure(&self.editor_doc, self.editor_revision, &self.find_in_note_query);
    }

    /// Persists the active note title and rich HTML document to storage.
    pub fn save_active_note(&mut self) -> Result<(), String> {
        let Some(mut note) = self.active_note.clone() else {
            return Ok(());
        };
        if !self.is_active_note_editable() {
            return Err("Active note is read-only or locked".to_owned());
        }
        self.flush_markdown_to_doc();
        let trimmed = self.editor_title.trim();
        let title = if trimmed.is_empty() {
            tr(self.locale, "untitled_note").to_owned()
        } else {
            trimmed.chars().take(256).collect()
        };
        note.title = title.clone();
        self.editor_title = title;
        note.mtime = chrono::Utc::now().timestamp();
        note.commit_msg = Some(DEFAULT_EDIT_COMMIT_MSG.to_owned());

        let html = self.editor_doc.to_html();
        let old_id = note.object_id.clone();
        let old_parent_id = note.parent_id.clone();
        if note.encrypt {
            let pass = self
                .unlocked_passphrases
                .get(&note.object_id)
                .cloned()
                .ok_or_else(|| "Note is locked; unlock before saving".to_owned())?;
            self.unlocked_notes.insert(note.object_id.clone(), html.clone());
            self.unlocked_at.insert(note.object_id.clone(), note.mtime);
            note.brief.clear();
            note.content =
                ds_core::crypto::encrypt_note_html(&html, &pass).map_err(|e| e.to_string())?;
        } else {
            note.brief = self
                .editor_doc
                .plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);
            note.content = html.clone();
            if self.sqlite_store.is_none() {
                let _ = self.blob_store.put_note_content(&note.object_id, html.as_bytes());
            }
        }

        let mut remapped_pair = None;
        let mut parent_remapped = false;
        if let Some(sqlite) = &self.sqlite_store {
            let meta = if self.active_diverged_from_server {
                sqlite
                    .save_note_revision_forcing_ver(&note)
                    .map_err(|e| e.to_string())?
            } else {
                let expected = (!note.ver.is_empty()).then_some(note.ver.as_str());
                sqlite
                    .save_note_revision_meta(&note, expected)
                    .map_err(|e| e.to_string())?
            };
            if meta.object_id != old_id {
                remapped_pair = Some((old_id, meta.object_id.clone()));
            }
            parent_remapped = meta.parent_id != old_parent_id;
            note.object_id = meta.object_id;
            note.parent_id = meta.parent_id;
            note.remote_object_id = meta.remote_object_id;
            note.ver = meta.ver;
        } else {
            self.note_store.save_note(&note, true).map_err(|e| e.to_string())?;
        }
        let saved_note = note.clone();
        self.active_note = Some(note);
        self.active_diverged_from_server = false;
        self.editor_dirty = false;
        let previous_id = remapped_pair.as_ref().map(|(from_id, _)| from_id.clone());
        if let Some((from_id, to_id)) = remapped_pair {
            self.apply_push_updates(&[(from_id, to_id)], &[]);
        }
        self.bump_ai_bg_revision();
        if !parent_remapped
            && previous_id.is_none()
            && self.upsert_note_summary_in_place(&saved_note, None)
        {
            self.refresh_pending_sync_count();
        } else {
            self.refresh_note_list();
        }
        Ok(())
    }

    /// Applies ID remappings and server `ver` updates from a completed/partial push cycle
    /// while preserving any unsaved in-progress edits (`editor_dirty`).
    pub fn apply_push_updates(
        &mut self,
        remapped: &[(ObjectId, ObjectId)],
        updated_vers: &[(ObjectId, String)],
    ) -> bool {
        let mut changed = false;
        for (old_id, new_id) in remapped {
            if old_id == new_id {
                continue;
            }
            match &mut self.nav {
                SidebarNav::Notebook(id)
                | SidebarNav::ArchiveNotebook(id)
                | SidebarNav::SmartNotebook(id)
                    if id == old_id =>
                {
                    *id = new_id.clone();
                    changed = true;
                }
                _ => {}
            }
            if let Some(active) = &mut self.active_note {
                if active.object_id == *old_id {
                    active.object_id = new_id.clone();
                    active.remote_object_id = Some(new_id.clone());
                    changed = true;
                }
                if active.parent_id == *old_id {
                    active.parent_id = new_id.clone();
                    changed = true;
                }
            }
            for id in &mut self.selected_note_ids {
                if id == old_id {
                    *id = new_id.clone();
                    changed = true;
                }
            }
            if self.selected_todo_id.as_ref() == Some(old_id) {
                self.selected_todo_id = Some(new_id.clone());
                changed = true;
            }
            if self.search_query.notebook_id.as_ref() == Some(old_id) {
                self.search_query.notebook_id = Some(new_id.clone());
                changed = true;
            }
            for nb_id in &mut self.search_query.notebook_ids {
                if nb_id == old_id {
                    *nb_id = new_id.clone();
                    changed = true;
                }
            }
            if let Some(v) = self.unlocked_notes.remove(old_id) {
                self.unlocked_notes.insert(new_id.clone(), v);
                changed = true;
            }
            if let Some(v) = self.unlocked_passphrases.remove(old_id) {
                self.unlocked_passphrases.insert(new_id.clone(), v);
                changed = true;
            }
            if let Some(v) = self.unlocked_at.remove(old_id) {
                self.unlocked_at.insert(new_id.clone(), v);
                changed = true;
            }
            if let Some(v) = self.version_cache.remove(old_id) {
                self.version_cache.insert(new_id.clone(), v);
                changed = true;
            }
            if let Some(v) = self.local_version_cache.remove(old_id) {
                self.local_version_cache.insert(new_id.clone(), v);
                changed = true;
            }
            let matching_ver_keys: Vec<(ObjectId, String)> = self
                .version_content_cache
                .keys()
                .filter(|(nid, _)| nid == old_id)
                .cloned()
                .collect();
            for key in matching_ver_keys {
                if let Some(v) = self.version_content_cache.remove(&key) {
                    self.version_content_cache
                        .insert((new_id.clone(), key.1), v);
                    changed = true;
                }
            }
            if let Some(v) = self.share_cache.remove(old_id) {
                self.share_cache.insert(new_id.clone(), v);
                changed = true;
            }
        }
        for (note_id, ver) in updated_vers {
            if ver.is_empty() {
                continue;
            }
            if let Some(active) = &mut self.active_note
                && active.object_id == *note_id
                && active.ver != *ver
            {
                active.ver = ver.clone();
                changed = true;
            }
        }
        if changed {
            self.refresh_note_list();
        } else {
            self.refresh_pending_sync_count();
        }
        changed
    }

    /// Applies O(1) delta undo on the editor document and returns the affected [`UndoTarget`].
    pub fn editor_undo_with_target(&mut self) -> Option<crate::rich_undo::UndoTarget> {
        let target = self
            .editor_undo
            .undo_with_target(&mut self.editor_title, &mut self.editor_doc)?;
        crate::rich_model::renumber_ordered_lists(&mut self.editor_doc.blocks);
        self.mark_editor_dirty();
        Some(target)
    }

    /// Applies O(1) delta undo on the editor document.
    pub fn editor_undo(&mut self) -> bool {
        self.editor_undo_with_target().is_some()
    }

    /// Applies O(1) delta redo on the editor document and returns the affected [`UndoTarget`].
    pub fn editor_redo_with_target(&mut self) -> Option<crate::rich_undo::UndoTarget> {
        let target = self
            .editor_undo
            .redo_with_target(&mut self.editor_title, &mut self.editor_doc)?;
        crate::rich_model::renumber_ordered_lists(&mut self.editor_doc.blocks);
        self.mark_editor_dirty();
        Some(target)
    }

    /// Applies O(1) delta redo on the editor document.
    pub fn editor_redo(&mut self) -> bool {
        self.editor_redo_with_target().is_some()
    }

    /// Soft-deletes or permanently deletes the currently selected notes.
    pub fn delete_selected_notes(&mut self) {
        let permanent = self.nav == SidebarNav::RecycleBin;
        let ids = self.selected_note_ids.clone();
        for id in &ids {
            self.purge_unlocked_note_state(id);
            let _ = self.note_store.delete_note(id, permanent, true);
            if permanent {
                let _ = self.blob_store.delete_note_blobs(id);
            }
        }
        self.selected_note_ids.clear();
        if self.active_note.as_ref().is_some_and(|n| ids.contains(&n.object_id)) {
            self.clear_active_note();
        }
        self.refresh_all();
        if self.active_note.is_none()
            && let Some(first) = self.note_summaries.first().map(|n| n.object_id.clone())
        {
            self.open_note(&first);
        }
    }

    /// Restores selected notes from the Recycle Bin.
    pub fn restore_selected_notes(&mut self) {
        let ids = self.selected_note_ids.clone();
        for id in &ids {
            let _ = self.note_store.restore_note(id, true);
        }
        self.clear_active_note();
        self.refresh_all();
        if let Some(first) = self.note_summaries.first().map(|n| n.object_id.clone()) {
            self.open_note(&first);
        }
    }

    /// Empties all notes in the Recycle Bin.
    pub fn empty_recycle_bin(&mut self) {
        let trashed: Vec<ObjectId> = self
            .note_store
            .list_notes(None, true, self.sort_by, self.sort_dir)
            .unwrap_or_default()
            .into_iter()
            .map(|n| n.object_id)
            .collect();
        for id in trashed {
            self.purge_unlocked_note_state(&id);
            let _ = self.note_store.delete_note(&id, true, true);
            let _ = self.blob_store.delete_note_blobs(&id);
        }
        if let Some(demo) = &self.demo_store {
            demo.empty_recycle_bin();
        }
        self.clear_active_note();
        self.refresh_all();
    }

    /// Toggles favorite/shortcut status for `note_id`.
    pub fn toggle_note_favorite(&mut self, note_id: &ObjectId) -> bool {
        let is_fav = self.is_note_favorite(note_id);
        let title = self
            .note_summaries
            .iter()
            .find(|n| &n.object_id == note_id)
            .map(|n| n.title.clone())
            .unwrap_or_else(|| crate::i18n_ui::tr(self.locale, "untitled_note").to_owned());
        let sc = Shortcut {
            ref_object_id: note_id.as_str().to_owned(),
            owner: self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024),
            owner_name: self
                .server_info
                .as_ref()
                .map(|s| s.username.clone())
                .unwrap_or_else(|| "scott".to_owned()),
            category: "note".to_owned(),
            title,
        };
        let added = if is_fav {
            let _ = self.note_store.delete_shortcut(note_id.as_str(), "note", true);
            false
        } else {
            let _ = self.note_store.save_shortcut(&sc, true);
            true
        };
        self.shortcuts = self.note_store.list_shortcuts().unwrap_or_default();
        self.mark_sidebar_data_dirty();
        if self.nav == SidebarNav::Favorites {
            self.refresh_note_list();
        }
        added
    }

    #[must_use]
    pub fn is_note_favorite(&self, note_id: &ObjectId) -> bool {
        self.shortcuts
            .iter()
            .any(|s| s.category == "note" && s.ref_object_id == note_id.as_str())
    }

    pub fn add_tag_to_active_note(&mut self, raw_tag: &str) {
        if !self.is_active_note_editable() {
            return;
        }
        let tag = raw_tag.trim().to_owned();
        if tag.is_empty() {
            return;
        }
        if self.active_note.as_ref().is_some_and(|n| n.tags.contains(&tag)) {
            return;
        }
        if self.editor_dirty {
            let _ = self.save_active_note();
        }
        if let Some(note) = &mut self.active_note
            && !note.tags.contains(&tag)
        {
            note.tags.push(tag);
            let cloned = note.clone();
            let _ = self.note_store.save_note(&cloned, true);
            self.refresh_all();
        }
    }

    pub fn remove_tag_from_active_note(&mut self, tag: &str) {
        if !self.is_active_note_editable() {
            return;
        }
        if !self.active_note.as_ref().is_some_and(|n| n.tags.iter().any(|t| t == tag)) {
            return;
        }
        if self.editor_dirty {
            let _ = self.save_active_note();
        }
        if let Some(note) = &mut self.active_note {
            note.tags.retain(|t| t != tag);
            let cloned = note.clone();
            let _ = self.note_store.save_note(&cloned, true);
            self.refresh_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::{BlockAlign, InlineRun, RichBlock};
    use ds_types::models::{Notebook, PermissionLevel};
    use std::sync::Arc;

    #[test]
    fn delete_restore_and_empty_trash_purge_unlocked_secrets_and_clear_editor_buffers() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Arc::new(ds_storage::SqliteNoteStore::open_in_memory().unwrap());
        let blobs = Arc::new(crate::demo_store::MemoryDemoStore::seeded());
        let nb = Notebook {
            object_id: ObjectId::from("nb_only"),
            remote_object_id: None,
            title: "Only".to_owned(),
            owner: OwnerInfo { uid: 1, display_name: "scott".to_owned() },
            acl: None,
            ver: "1".to_owned(),
            mtime: 1,
            ctime: 1,
            preset: true,
            stack: None,
            archive: false,
            perm: PermissionLevel::Rw,
            items: 0,
        };
        db.save_notebook(&nb, false).unwrap();
        let mut state = AppState::from_stores(db.clone(), blobs.clone(), blobs, Some(db), None, None);
        let enc_id = state.create_encrypted_note("pw123").unwrap();
        state.mutate_editor_block(0, |b| {
            *b = RichBlock::Paragraph {
                runs: vec![InlineRun::plain("Top Secret Text")],
                align: BlockAlign::Left,
                indent: 0,
            };
        });
        state.save_active_note().unwrap();
        assert!(state.unlocked_notes.contains_key(&enc_id));

        state.delete_selected_notes();
        assert!(!state.unlocked_notes.contains_key(&enc_id));
        assert!(!state.unlocked_passphrases.contains_key(&enc_id));
        assert!(!state.unlocked_at.contains_key(&enc_id));
        assert!(state.active_note.is_none());
        assert!(state.editor_doc.plain_text().is_empty());
        assert!(state.editor_title.is_empty());

        state.select_nav(SidebarNav::RecycleBin);
        state.open_note(&enc_id);
        state.restore_selected_notes();
        assert!(state.active_note.is_none());
        assert!(state.editor_doc.plain_text().is_empty());
        assert!(state.editor_title.is_empty());

        state.select_nav(SidebarNav::AllNotes);
        state.unlock_note(&enc_id, "pw123").unwrap();
        state.delete_selected_notes();
        state.select_nav(SidebarNav::RecycleBin);
        state.empty_recycle_bin();
        assert!(state.unlocked_notes.is_empty());
        assert!(state.unlocked_passphrases.is_empty());
        let _ = tmp;
    }

    #[test]
    fn apply_push_updates_remaps_active_state_and_preserves_dirty_edits() {
        let mut s = AppState::with_demo_store();
        let nb_local = ObjectId::from("nb_local_push");
        let nb_remote = ObjectId::from("1026_NB_PUSH");
        s.nav = SidebarNav::Notebook(nb_local.clone());

        let enc_id = s.create_encrypted_note("pw123").unwrap();
        if let Some(active) = &mut s.active_note {
            active.parent_id = nb_local.clone();
        }
        s.mutate_editor_block(0, |b| {
            *b = RichBlock::Paragraph {
                runs: vec![InlineRun::plain("Edited while syncing")],
                align: BlockAlign::Left,
                indent: 0,
            };
        });
        assert!(s.editor_dirty);

        let remote_note_id = ObjectId::from("1026_NOTE_PUSH");
        let changed = s.apply_push_updates(
            &[
                (nb_local.clone(), nb_remote.clone()),
                (enc_id.clone(), remote_note_id.clone()),
            ],
            &[(remote_note_id.clone(), "7".to_owned())],
        );
        assert!(changed);
        assert!(s.editor_dirty, "apply_push_updates must never discard unsaved editor_dirty");
        assert_eq!(s.nav, SidebarNav::Notebook(nb_remote.clone()));
        assert_eq!(s.selected_note_ids, vec![remote_note_id.clone()]);
        let active = s.active_note.as_ref().unwrap();
        assert_eq!(active.object_id, remote_note_id);
        assert_eq!(active.remote_object_id.as_ref(), Some(&remote_note_id));
        assert_eq!(active.parent_id, nb_remote);
        assert_eq!(active.ver, "7");
        assert!(s.unlocked_notes.contains_key(&remote_note_id));
        assert!(s.unlocked_passphrases.contains_key(&remote_note_id));
        assert!(s.unlocked_at.contains_key(&remote_note_id));
        assert!(!s.unlocked_notes.contains_key(&enc_id));

        // Clean note state: syncing when editor_dirty == false must not create spurious SetNote items.
        let tmp = tempfile::tempdir().unwrap();
        let mut sqlite_state = AppState::open_local(tmp.path()).unwrap();
        let note_id = sqlite_state.create_new_note(false);
        sqlite_state.save_active_note().unwrap();
        sqlite_state.note_store.complete_sync_item(sqlite_state.note_store.peek_sync_head(i64::MAX).unwrap().unwrap().id).unwrap();
        sqlite_state.open_note(&note_id);
        assert!(!sqlite_state.editor_dirty);
        if sqlite_state.editor_dirty {
            let _ = sqlite_state.save_active_note();
        }
        assert_eq!(sqlite_state.note_store.sync_queue_len().unwrap(), 0);
    }

    #[test]
    fn readonly_or_locked_note_rejects_save_and_tag_mutations_and_dirty_tag_preserves_edits() {
        let mut state = AppState::with_demo_store();
        let enc_id = state.create_encrypted_note("pw123").unwrap();
        assert!(state.lock_note(&enc_id));
        state.editor_title = "Tamper".to_owned();
        assert!(state.save_active_note().is_err());
        state.add_tag_to_active_note("hijack");
        assert!(state.note_store.get_note(&enc_id).unwrap().tags.is_empty());

        let id = state.create_new_note(false);
        state.mutate_editor_block(0, |b| {
            *b = RichBlock::Paragraph {
                runs: vec![InlineRun::plain("Unsaved body")],
                align: BlockAlign::Left,
                indent: 0,
            };
        });
        assert!(state.editor_dirty);
        state.add_tag_to_active_note("work");
        let saved = state.note_store.get_note(&id).unwrap();
        assert_eq!(saved.tags, vec!["work"]);
        assert!(saved.content.contains("Unsaved body"));
    }

    fn paragraph(text: &str) -> RichBlock {
        RichBlock::Paragraph {
            runs: vec![InlineRun::plain(text)],
            align: BlockAlign::Left,
            indent: 0,
        }
    }

    #[test]
    fn zen_mode_saves_pending_edits_and_is_read_only_until_left() {
        let mut state = AppState::with_demo_store();
        state.editor_mode = EditorMode::RichText;
        let id = state.create_new_note(false);
        state.mutate_editor_block(0, |b| *b = paragraph("Unsaved zen body"));
        assert!(state.editor_dirty);
        let doc = state.editor_doc.clone();

        assert_eq!(state.enter_zen_mode(), Ok(true));
        assert!(state.is_zen());
        assert!(!state.is_active_note_editable());
        assert!(!state.editor_dirty);
        let saved = state.note_store.get_note(&id).unwrap();
        assert!(saved.content.contains("Unsaved zen body"));
        assert!(state.save_active_note().is_err());
        state.add_tag_to_active_note("blocked");
        assert!(state.note_store.get_note(&id).unwrap().tags.is_empty());
        assert_eq!(state.editor_doc.to_html(), doc.to_html());

        assert!(state.leave_zen_mode());
        assert_eq!(state.editor_mode, EditorMode::RichText);
        assert!(state.is_active_note_editable());
        assert!(!state.leave_zen_mode());
    }

    #[test]
    fn zen_mode_restores_every_editor_mode() {
        let mut state = AppState::with_demo_store();
        state.create_new_note(false);
        for mode in [
            EditorMode::RichText,
            EditorMode::MarkdownEdit,
            EditorMode::MarkdownPreview,
            EditorMode::MarkdownSplit,
        ] {
            state.set_editor_mode(mode);
            assert_eq!(state.enter_zen_mode(), Ok(true));
            assert_eq!(state.editor_mode, EditorMode::MarkdownPreview);
            assert_eq!(state.enter_zen_mode(), Ok(false));
            assert!(state.leave_zen_mode());
            assert_eq!(state.editor_mode, mode);
        }
    }

    #[test]
    fn zen_mode_rejects_locked_notes_and_todo_center_and_new_note_leaves_it() {
        let mut state = AppState::with_demo_store();
        let enc_id = state.create_encrypted_note("pw123").unwrap();
        assert!(state.lock_note(&enc_id));
        assert_eq!(state.enter_zen_mode(), Ok(false));

        state.create_new_note(false);
        state.select_nav(SidebarNav::TodoAll);
        assert_eq!(state.enter_zen_mode(), Ok(false));
        assert!(!state.is_zen());

        state.select_nav(SidebarNav::AllNotes);
        state.create_new_note(false);
        state.set_editor_mode(EditorMode::MarkdownSplit);
        assert_eq!(state.enter_zen_mode(), Ok(true));
        state.create_new_note(false);
        assert!(!state.is_zen());
        assert_eq!(state.editor_mode, EditorMode::MarkdownSplit);
        assert!(state.is_active_note_editable());
    }
}
