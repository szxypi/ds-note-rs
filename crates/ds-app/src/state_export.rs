//! `.nsx` import/export, diagnostics ZIP export, settings toggles, To-Do filter/sort, and state tests.

use crate::i18n_ui::UiLocale;
use crate::state::{AppState, TodoCompletionFilter, TodoSort};
use crate::theme::ThemeMode;
use ds_core::nsx::{NsxExportBundle, export_nsx, import_nsx};
use ds_types::models::{NoteSortBy, SortDirection, Todo};
use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

impl AppState {
    /// Exports all active notebooks, notes, and optional todos to an `.nsx` ZIP archive via `ds_core::nsx`.
    pub fn export_all_to_nsx_with_options(
        &self,
        dest_path: &Path,
        include_todos: bool,
        fallback_passphrase: Option<&str>,
    ) -> Result<String, String> {
        let summaries = self
            .note_store
            .list_notes(None, false, NoteSortBy::Mtime, SortDirection::Desc)
            .map_err(|e| e.to_string())?;
        let mut notes = Vec::with_capacity(summaries.len());
        for s in summaries {
            if let Ok(n) = self.note_store.get_note(&s.object_id) {
                notes.push(n);
            }
        }
        let bundle = NsxExportBundle {
            notebooks: self.notebooks.clone(),
            notes,
            todos: if include_todos {
                self.todos.clone()
            } else {
                Vec::new()
            },
        };
        let file = File::create(dest_path).map_err(|e| e.to_string())?;
        let blobs = self.blob_store.clone();
        let pass_map = &self.unlocked_passphrases;
        let stats = export_nsx(
            file,
            &bundle,
            &|file_id| blobs.get_attachment(file_id),
            &mut |note| {
                pass_map
                    .get(&note.object_id)
                    .map(|z| z.as_str().to_owned())
                    .or_else(|| {
                        fallback_passphrase
                            .filter(|p| !p.trim().is_empty())
                            .map(ToOwned::to_owned)
                    })
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(format!(
            "Exported {} notebooks, {} notes to {}",
            stats.notebooks,
            stats.notes,
            dest_path.display()
        ))
    }

    /// Imports notebooks, notes, todos, and attachment blobs from an `.nsx` archive via `ds_core::nsx`.
    pub fn import_from_nsx(&mut self, src_path: &Path) -> Result<String, String> {
        let file = File::open(src_path).map_err(|e| e.to_string())?;
        let imported = import_nsx(file).map_err(|e| e.to_string())?;
        for nb in &imported.notebooks {
            let _ = self.note_store.save_notebook(nb, true);
        }
        let mut stored_paths = std::collections::HashMap::new();
        for (file_id, bytes) in &imported.file_blobs {
            if let Ok(path) = self.blob_store.put_attachment(file_id, bytes) {
                stored_paths.insert(file_id.clone(), path);
            }
        }
        let imported_notes_len = imported.notes.len();
        for mut note in imported.notes {
            for att in note.attachments.values_mut() {
                if let Some(path) = stored_paths.get(&att.file_id) {
                    att.path = path.clone();
                }
            }
            let _ = self.note_store.save_note(&note, true);
            for att in note.attachments.values() {
                let _ = self.note_store.save_attachment(att);
            }
            if !note.encrypt {
                let _ = self
                    .blob_store
                    .put_note_content(&note.object_id, note.content.as_bytes());
            }
        }
        for todo in &imported.todos {
            let _ = self.note_store.save_todo(todo, true);
        }
        if let Some(sqlite) = &self.sqlite_store {
            let _ = sqlite.set_meta("legacy_imported", "1");
        }
        self.refresh_all();
        Ok(format!(
            "Imported {} notebooks and {} notes",
            imported.notebooks.len(),
            imported_notes_len
        ))
    }

    /// Exports sanitized settings, SQLite metadata summary, and rotated logs into a diagnostic ZIP bundle.
    pub fn export_diagnostics_zip(&self, dest_path: &Path) -> Result<String, String> {
        let file = File::create(dest_path).map_err(|e| e.to_string())?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        let sanitized_server = self.server_info.as_ref().map(|s| {
            serde_json::json!({
                "host": s.host,
                "server_input": s.server_input,
                "username": s.username,
                "quickconnect": s.quickconnect,
                "uid": s.uid,
                "is_admin": s.is_admin,
                "build_version": s.build_version,
                "sid": "<redacted>",
                "did": "<redacted>",
            })
        });
        let settings_json = serde_json::to_string_pretty(&serde_json::json!({
            "settings": &self.settings,
            "server_info": sanitized_server,
        }))
        .unwrap_or_default();
        zip.start_file("settings_sanitized.json", opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(settings_json.as_bytes())
            .map_err(|e| e.to_string())?;

        let pending_sync = self
            .sqlite_store
            .as_ref()
            .and_then(|s| s.sync_queue_len().ok())
            .unwrap_or(0);
        let meta_json = serde_json::to_string_pretty(&serde_json::json!({
            "notebooks": self.notebooks.len(),
            "notes_visible": self.note_summaries.len(),
            "tags": self.tags.len(),
            "todos": self.todos.len(),
            "pending_sync_items": pending_sync,
            "offline_demo_mode": self.offline_demo_mode,
        }))
        .unwrap_or_default();
        zip.start_file("metadata_summary.json", opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(meta_json.as_bytes())
            .map_err(|e| e.to_string())?;

        if let Some(log_dir) = self.data_dir.as_deref().map(|d| d.join("logs"))
            && let Ok(entries) = std::fs::read_dir(&log_dir)
        {
            for entry in entries.flatten().take(5) {
                let p = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    continue;
                };
                if !meta.file_type().is_symlink()
                    && meta.is_file()
                    && let Some(raw_text) = read_log_tail_capped(&p, 256 * 1024)
                    && let Some(name) = p.file_name().and_then(|s| s.to_str())
                {
                    let redacted = redact_diagnostic_log(&raw_text);
                    let _ = zip.start_file(format!("logs/{name}"), opts);
                    let _ = zip.write_all(redacted.as_bytes());
                }
            }
        }
        zip.finish().map_err(|e| e.to_string())?;
        Ok(format!("Exported diagnostics to {}", dest_path.display()))
    }

    /// Switches to `mode` and persists `theme_id` and `dark_mode` in settings.
    pub fn set_theme(&mut self, mode: ThemeMode) -> ThemeMode {
        self.theme_mode = mode;
        self.settings.theme_id = Some(mode.id().to_owned());
        self.settings.dark_mode = mode.is_dark();
        let _ = self.note_store.save_settings(&self.settings);
        self.theme_mode
    }

    /// Toggles between Light and Dark within the active appearance family.
    pub fn toggle_theme(&mut self) -> ThemeMode {
        self.set_theme(self.theme_mode.toggled())
    }

    pub fn set_locale(&mut self, locale: UiLocale) {
        self.locale = locale;
        self.settings.locale = locale.code().to_owned();
        let _ = self.note_store.save_settings(&self.settings);
        self.mark_sidebar_view_dirty();
    }

    pub fn set_close_to_tray(&mut self, enabled: bool) {
        self.settings.close_to_tray = enabled;
        let _ = self.note_store.save_settings(&self.settings);
    }

    /// Returns the persisted `<host>|<username>` key of the last linked NAS account.
    #[allow(dead_code)]
    #[must_use]
    pub(crate) fn last_account_key(&self) -> Option<String> {
        self.sqlite_store
            .as_ref()
            .and_then(|s| s.get_meta("last_account_key").ok().flatten())
            .filter(|s| !s.is_empty())
    }

    /// Persists `<host>|<username>` as the last linked NAS account key in SQLite metadata.
    #[allow(dead_code)]
    pub(crate) fn set_last_account_key(&self, host: &str, username: &str) {
        if let Some(sqlite) = &self.sqlite_store {
            let key = format!("{}|{}", host.trim(), username.trim());
            let _ = sqlite.set_meta("last_account_key", &key);
        }
    }

    pub fn unlink_account(&mut self) {
        if self.editor_dirty && self.is_active_note_editable() {
            let _ = self.save_active_note();
        }
        let _ = self.vault_store.clear_session();
        self.server_info = None;
        self.sync_client = None;
        self.login_state = ds_types::sync_types::LoginState::Logout;
        self.offline_demo_mode = true;
        self.pending_sync_count = 0;
        self.unlocked_notes.clear();
        self.unlocked_passphrases.clear();
        self.unlocked_at.clear();
        self.image_cache.clear();
        self.image_dims_cache.clear();
        self.image_cache_order.clear();
        self.image_dims_cache_order.clear();
        self.image_cache_sizes.clear();
        self.image_cache_bytes = 0;
        self.version_cache.clear();
        self.local_version_cache.clear();
        self.version_content_cache.clear();
        self.share_cache.clear();
        self.pending_tls_pin = None;
        self.pending_tls_mismatch = None;
        self.clear_active_note();
        self.active_modal = None;
    }

    #[must_use]
    pub fn filtered_sorted_todos(&self) -> Vec<Todo> {
        let now = chrono::Utc::now().timestamp();
        let mut items: Vec<Todo> = self
            .todos
            .iter()
            .filter(|t| match self.todo_completion_filter {
                TodoCompletionFilter::All => true,
                TodoCompletionFilter::Active => !t.done,
                TodoCompletionFilter::Completed => t.done,
            })
            .filter(|t| self.todo_priority_filter.is_none_or(|prio| t.priority == prio))
            .filter(|t| match &self.nav {
                crate::state::SidebarNav::TodoStarred => t.star,
                crate::state::SidebarNav::TodoOverdue => {
                    !t.done && t.due_date.is_some_and(|d| d > 0 && d < now)
                }
                crate::state::SidebarNav::TodoToday => {
                    !t.done && t.due_date.is_some_and(|d| d > 0 && d >= now - 3600 && d <= now + 86_400)
                }
                crate::state::SidebarNav::TodoNext7Days => {
                    !t.done && t.due_date.is_some_and(|d| d > 0 && d >= now && d <= now + 86_400 * 7)
                }
                _ => true,
            })
            .cloned()
            .collect();

        items.sort_by(|a, b| match self.todo_sort {
            TodoSort::DueDate => a
                .due_date
                .filter(|&d| d > 0)
                .unwrap_or(i64::MAX)
                .cmp(&b.due_date.filter(|&d| d > 0).unwrap_or(i64::MAX)),
            TodoSort::Priority => b.priority.cmp(&a.priority),
            TodoSort::Title => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            TodoSort::Star => b.star.cmp(&a.star),
        });
        items
    }
}

fn read_log_tail_capped(path: &Path, max_bytes: usize) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let cap = max_bytes as u64;
    if len > cap {
        f.seek(SeekFrom::Start(len - cap)).ok()?;
    }
    let mut buf = Vec::new();
    f.take(cap).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    if len > cap
        && let Some(pos) = text.find('\n')
    {
        return Some(text[pos + 1..].to_owned());
    }
    Some(text)
}

pub(crate) fn redact_diagnostic_log(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let mut i = 0usize;
    while i < input.len() {
        if let Some(prefix_len) = ["U2FsdGVkX1", "Saltv2__"]
            .into_iter()
            .find(|p| input[i..].starts_with(p))
            .map(str::len)
        {
            out.push_str("[REDACTED_CIPHERTEXT]");
            i += prefix_len;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || matches!(bytes[i], b'+' | b'/' | b'=' | b'_' | b'-'))
            {
                i += 1;
            }
            continue;
        }
        let mut matched_key = None;
        for key in [
            "_sid",
            "passwd",
            "password",
            "syno_token",
            "x-syno-token",
            "passphrase",
            "otp_code",
        ] {
            if lower[i..].starts_with(key)
                && (i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            {
                let mut j = i + key.len();
                if bytes.get(j) == Some(&b'"') {
                    j += 1;
                }
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if matches!(bytes.get(j), Some(b'=' | b':')) {
                    j += 1;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    if bytes.get(j) == Some(&b'"') {
                        j += 1;
                    }
                    matched_key = Some(j);
                    break;
                }
            }
        }
        if let Some(val_start) = matched_key {
            out.push_str(&input[i..val_start]);
            out.push_str("[REDACTED]");
            let mut k = val_start;
            while k < bytes.len()
                && !matches!(
                    bytes[k],
                    b'&' | b'"' | b'\'' | b',' | b'\n' | b'\r' | b' ' | b'\t' | b'}'
                )
            {
                k += 1;
            }
            i = k;
            continue;
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_types::sync_types::{ConflictInfo, ConflictResolution};

    #[test]
    fn app_state_creates_edits_undoes_and_saves_notes() {
        let mut state = AppState::with_demo_store();
        assert!(!state.notebooks.is_empty());
        let new_id = state.create_new_note(false);
        state.set_editor_title("Updated Title".to_owned());
        state.save_active_note().expect("save");
        assert_eq!(state.note_store.get_note(&new_id).unwrap().title, "Updated Title");
        state.editor_undo.clear();
        state.set_editor_title("Second Edit".to_owned());
        assert!(state.editor_undo());
        assert_eq!(state.editor_title, "Updated Title");
        assert!(state.editor_redo());
        assert_eq!(state.editor_title, "Second Edit");
    }

    #[test]
    fn app_state_toggles_theme_exports_nsx_and_verifies_decrypt_password() {
        let mut state = AppState::with_demo_store();
        assert_eq!(state.locale, UiLocale::ZhCn);
        assert_eq!(state.theme_mode, ThemeMode::WorkBuddyLight);
        assert_eq!(state.set_theme(ThemeMode::FolioDark), ThemeMode::FolioDark);
        assert_eq!(state.settings.theme_id.as_deref(), Some("folio_dark"));
        assert!(state.settings.dark_mode);
        assert_eq!(state.toggle_theme(), ThemeMode::FolioLight);
        assert_eq!(state.settings.theme_id.as_deref(), Some("folio_light"));
        assert!(!state.settings.dark_mode);
        let enc_id = state.create_encrypted_note("my-secret-pass").unwrap();
        assert!(state.set_note_encrypted(&enc_id, false, "wrong-pass").is_err());
        assert!(state.note_store.get_note(&enc_id).unwrap().encrypt);
        state.set_note_encrypted(&enc_id, false, "my-secret-pass").unwrap();
        assert!(!state.note_store.get_note(&enc_id).unwrap().encrypt);
        let enc2_id = state.create_encrypted_note("custom-note-pass").unwrap();
        state.unlock_note(&enc2_id, "custom-note-pass").unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let nsx_path = tmp.path().join("backup.nsx");
        let summary = state
            .export_all_to_nsx_with_options(&nsx_path, true, Some("1234"))
            .unwrap();
        assert!(summary.contains("Exported"));
        let imported = state.import_from_nsx(&nsx_path).unwrap();
        assert!(imported.contains("Imported"));

        let diag_path = tmp.path().join("diag.zip");
        let diag = state.export_diagnostics_zip(&diag_path).unwrap();
        assert!(diag.contains("Exported diagnostics"));
        assert!(diag_path.exists());
    }

    #[test]
    fn conflict_duplicate_both_updates_blob_store_and_preserves_both_versions() {
        let mut state = AppState::with_demo_store();
        let note_id = state.create_new_note(false);
        let note = state.note_store.get_note(&note_id).unwrap();
        let conflict = ConflictInfo {
            note_id: note_id.clone(),
            local_title: "Local Title".to_owned(),
            local_content: "<div>local body</div>".to_owned(),
            local_mtime: 100,
            server_title: "Server Title".to_owned(),
            server_content: "<div>server body</div>".to_owned(),
            server_mtime: 200,
            server_ver: "v2".to_owned(),
        };
        let prev_count = state.note_summaries.len();
        state.resolve_conflict(&conflict, ConflictResolution::DuplicateBoth).unwrap();
        assert_eq!(state.note_store.get_note(&note_id).unwrap().content, "<div>server body</div>");
        assert_eq!(
            String::from_utf8(state.blob_store.get_note_content(&note_id).unwrap()).unwrap(),
            "<div>server body</div>"
        );
        assert!(state.note_summaries.len() > prev_count);
        drop(note);
    }

    #[test]
    fn unlink_account_flushes_dirty_encrypted_note_and_clears_caches() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = AppState::open_local(tmp.path()).unwrap();
        state.set_last_account_key("https://nas:5001", "alice");
        let enc_id = state.create_encrypted_note("pw123").unwrap();
        state.mutate_editor_block(0, |b| {
            *b = crate::rich_model::RichBlock::Paragraph {
                runs: vec![crate::rich_model::InlineRun::plain("Keep secret")],
                align: crate::rich_model::BlockAlign::Left,
                indent: 0,
            };
        });
        assert!(state.editor_dirty);
        state.image_cache.insert("k".to_owned(), None);
        state.version_cache.insert(enc_id.clone(), Vec::new());
        state.share_cache.insert(enc_id.clone(), Default::default());

        state.unlink_account();
        assert!(state.unlocked_notes.is_empty());
        assert!(state.unlocked_passphrases.is_empty());
        assert!(state.unlocked_at.is_empty());
        assert!(state.active_note.is_none());
        assert!(state.editor_doc.plain_text().is_empty());
        assert!(state.editor_markdown.is_empty());
        assert!(state.image_cache.is_empty());
        assert!(state.version_cache.is_empty());
        assert!(state.share_cache.is_empty());

        state.unlock_note(&enc_id, "pw123").unwrap();
        assert_eq!(state.editor_doc.plain_text().trim(), "Keep secret");
        assert_eq!(
            state.last_account_key().as_deref(),
            Some("https://nas:5001|alice")
        );
    }

    #[test]
    fn import_from_nsx_persists_blob_store_attachment_path() {
        let tmp1 = tempfile::tempdir().unwrap();
        let mut src = AppState::open_local(tmp1.path()).unwrap();
        src.create_new_note(false);
        src.attach_file_to_active_note("diagram.png", b"PNG").unwrap();
        let nsx_path = tmp1.path().join("export.nsx");
        src.export_all_to_nsx_with_options(&nsx_path, false, None).unwrap();

        let tmp2 = tempfile::tempdir().unwrap();
        let mut dst = AppState::open_local(tmp2.path()).unwrap();
        dst.import_from_nsx(&nsx_path).unwrap();
        let imported_note = dst
            .note_summaries
            .iter()
            .filter_map(|s| dst.note_store.get_note(&s.object_id).ok())
            .find(|n| !n.attachments.is_empty())
            .expect("imported note with attachment");
        let att = imported_note.attachments.values().next().unwrap();
        assert!(
            att.path.starts_with("blobs/"),
            "expected BlobStore path starting with blobs/, got {:?}",
            att.path
        );
    }

    #[test]
    fn redact_diagnostic_log_strips_secrets_and_ciphertext() {
        let sample = "GET /webapi/entry.cgi?_sid=SECRET123&passwd=MYPW&syno_token=TOK9 x-syno-token: HDR\nbody=U2FsdGVkX1abc123==\nblob=Saltv2__xyz789\n";
        let clean = redact_diagnostic_log(sample);
        assert!(!clean.contains("SECRET123"), "{clean}");
        assert!(!clean.contains("MYPW"), "{clean}");
        assert!(!clean.contains("TOK9"), "{clean}");
        assert!(!clean.contains("HDR"), "{clean}");
        assert!(!clean.contains("U2FsdGVkX1abc123"), "{clean}");
        assert!(!clean.contains("Saltv2__xyz789"), "{clean}");
        assert!(clean.contains("[REDACTED]"));
    }
}
