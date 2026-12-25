//! File picker, attachment save/drop, Markdown/HTML export, print, and settings handlers for [`DsNoteShell`].

use crate::i18n_ui::{UiLocaleExt, tr};
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::tray::SystemTrayHandle;
use crate::views::settings::{SettingsAction, apply_settings_action};
use crate::views::shell::{CloseToTraySetting, DsNoteShell};
use ds_types::id::ObjectId;
use gpui::{Context, ExternalPaths, PathPromptOptions, WeakEntity};
use std::collections::BTreeMap;

impl DsNoteShell {
    pub(crate) fn save_attachment_as(
        &mut self,
        file_id: ObjectId,
        filename: String,
        cx: &mut Context<Self>,
    ) {
        let bytes = match self.ensure_decrypted_attachment_bytes(&file_id, cx) {
            Ok(b) => b,
            Err(err) => {
                let msg = crate::error_ui::localize_error_with_context(
                    "Failed to save attachment",
                    "保存附件失败",
                    &err,
                    self.state.locale,
                );
                self.show_toast_with_detail(msg, true, Some(err), cx);
                return;
            }
        };
        let rx = cx.prompt_for_new_path(&std::env::temp_dir(), Some(&filename));
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if let Ok(Ok(Some(dest))) = rx.await {
                let res = std::fs::write(&dest, bytes).map_err(|e| e.to_string());
                let _ = this.update(cx, |shell, cx| match res {
                    Ok(()) => shell.show_toast(
                        format!("{} {}", shell.state.locale.pick("Saved", "已保存"), dest.display()),
                        false,
                        cx,
                    ),
                    Err(e) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Failed to save attachment",
                            "保存附件失败",
                            &e,
                            shell.state.locale,
                        );
                        shell.show_toast_with_detail(msg, true, Some(e), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn attach_dropped_paths(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        if !self.state.is_active_note_editable() {
            return;
        }
        let mut attached = 0usize;
        for p in &paths.0 {
            if let Ok(bytes) = read_attachment_file_bounded(p)
                && let Some(name) = p.file_name().and_then(|s| s.to_str())
                && self.attach_bytes_to_note(name, &bytes, cx)
            {
                attached += 1;
            }
        }
        if attached > 0 {
            let msg = if self.state.locale.is_cjk_zh() {
                format!("已添加 {attached} 个附件")
            } else {
                format!("Attached {attached} file(s)")
            };
            self.show_toast(msg, false, cx);
        }
    }

    pub(crate) fn prompt_attach_files(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(
                self.state
                    .locale
                    .pick("Select Attachment(s)", "选择附件")
                    .into(),
            ),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |shell, cx| {
                    let mut added = 0usize;
                    for p in paths {
                        if let Ok(bytes) = read_attachment_file_bounded(&p)
                            && let Some(name) = p.file_name().and_then(|s| s.to_str())
                            && shell.attach_bytes_to_note(name, &bytes, cx)
                        {
                            added += 1;
                        }
                    }
                    if should_toast_attachments_added(added) {
                        shell.show_toast(
                            shell.state.locale.pick("Attachment(s) added", "已添加附件"),
                            false,
                            cx,
                        );
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn prompt_export_markdown(&mut self, id: ObjectId, cx: &mut Context<Self>) {
        let Some((note, _)) = prepare_export_note_and_blobs(&self.state, &id) else {
            return;
        };
        let md = ds_core::export::note_to_markdown(&note);
        let suggested = format!("{}.md", sanitize_file_stem(&note.title));
        let rx = cx.prompt_for_new_path(&std::env::temp_dir(), Some(&suggested));
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if let Ok(Ok(Some(dest))) = rx.await {
                let res = std::fs::write(&dest, md).map_err(|e| e.to_string());
                let _ = this.update(cx, |shell, cx| match res {
                    Ok(()) => shell.show_toast(
                        format!("{} {}", shell.state.locale.pick("Exported", "已导出"), dest.display()),
                        false,
                        cx,
                    ),
                    Err(e) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Markdown export failed",
                            "导出 Markdown 失败",
                            &e,
                            shell.state.locale,
                        );
                        shell.show_toast_with_detail(msg, true, Some(e), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn prompt_export_html(&mut self, id: ObjectId, cx: &mut Context<Self>) {
        let Some((note, blobs)) = prepare_export_note_and_blobs(&self.state, &id) else {
            return;
        };
        let html = ds_core::export::note_to_standalone_html(&note, &blobs);
        let suggested = format!("{}.html", sanitize_file_stem(&note.title));
        let rx = cx.prompt_for_new_path(&std::env::temp_dir(), Some(&suggested));
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if let Ok(Ok(Some(dest))) = rx.await {
                let res = std::fs::write(&dest, html).map_err(|e| e.to_string());
                let _ = this.update(cx, |shell, cx| match res {
                    Ok(()) => shell.show_toast(
                        format!("{} {}", shell.state.locale.pick("Exported", "已导出"), dest.display()),
                        false,
                        cx,
                    ),
                    Err(e) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "HTML export failed",
                            "导出 HTML 失败",
                            &e,
                            shell.state.locale,
                        );
                        shell.show_toast_with_detail(msg, true, Some(e), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn print_note(&mut self, id: &ObjectId, cx: &mut Context<Self>) {
        let Some((note, blobs)) = prepare_export_note_and_blobs(&self.state, id) else {
            return;
        };
        let html = ds_core::export::note_to_printable_html(&note, &blobs);
        let filename = format!("print_{}.html", note.object_id);
        let write_res = if let Some(fs_blobs) = &self.state.fs_blobs {
            fs_blobs
                .write_temp_preview(&note.object_id, &filename, html.as_bytes())
                .map_err(|e| e.to_string())
        } else {
            let dest = crate::views::shell_handlers::sanitize_temp_preview_paths(
                &std::env::temp_dir().join("ds-note-rs"),
                &note.object_id,
                &filename,
            );
            dest.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .map_err(|e| e.to_string())
                .and_then(|()| {
                    std::fs::write(&dest, html.as_bytes()).map_err(|e| e.to_string())?;
                    Ok(dest)
                })
        };
        if let Ok(dest) = write_res {
            let _ = open::that(&dest);
            self.show_toast(
                self.state.locale.pick("Opened print view", "已打开打印视图"),
                false,
                cx,
            );
        }
    }

    pub(crate) fn handle_settings_action(
        &mut self,
        action: SettingsAction,
        cx: &mut Context<Self>,
    ) {
        if let SettingsAction::Ai(ai_action) = action {
            self.handle_ai_action(ai_action, cx);
            return;
        }
        if matches!(action, SettingsAction::SelectTab(crate::state::SettingsTab::Ai)) {
            self.ai_refresh_key_status();
        } else if matches!(action, SettingsAction::SelectTab(_) | SettingsAction::Close) {
            self.ai_ui.session.pending_bg_quick = None;
        }
        if matches!(action, SettingsAction::ApplyCustomFontFamily) {
            self.apply_custom_font_from_input(cx);
            return;
        }
        if matches!(action, SettingsAction::ExportDiagnostics) {
            let rx = cx.prompt_for_new_path(&std::env::temp_dir(), Some("ds-note-diagnostics.zip"));
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                if let Ok(Ok(Some(dest))) = rx.await {
                    let _ = this.update(cx, |shell, cx| {
                        match shell.state.export_diagnostics_zip(&dest) {
                            Ok(msg) => shell.show_toast(msg, false, cx),
                            Err(e) => {
                                let msg = crate::error_ui::localize_error_with_context(
                                    "Failed to export diagnostics",
                                    "导出诊断包失败",
                                    &e,
                                    shell.state.locale,
                                );
                                shell.show_toast_with_detail(msg, true, Some(e), cx);
                            }
                        }
                    });
                }
            })
            .detach();
            return;
        }
        if matches!(action, SettingsAction::ImportLegacyNoteData) {
            let rx = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(
                    self.state
                        .locale
                        .pick("Select Legacy NoteStation Profile Folder", "选择旧版 NoteStation 数据目录")
                        .into(),
                ),
            });
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                if let Ok(Ok(Some(paths))) = rx.await
                    && let Some(dir) = paths.into_iter().next()
                {
                    let _ = this.update(cx, |shell, cx| {
                        let sqlite_db_path = [
                            dir.join("notestation"),
                            dir.join("notestation.sqlite"),
                            dir.join("databases").join("file__0").join("1"),
                        ]
                        .into_iter()
                        .find(|p| p.exists())
                        .unwrap_or_else(|| dir.join("notestation"));
                        if let (Some(sqlite), Some(blobs)) =
                            (&shell.state.sqlite_store, &shell.state.fs_blobs)
                        {
                            let src = ds_storage::legacy_import::LegacySourcePaths {
                                sqlite_db_path,
                                fs_root_dir: Some(dir),
                            };
                            match ds_storage::legacy_import::import_legacy_readonly(
                                &src,
                                sqlite.as_ref(),
                                blobs.as_ref(),
                            ) {
                                Ok(rep) => {
                                    let _ = sqlite.set_meta("legacy_imported", "1");
                                    shell.cancel_async_note_list_load();
                                    shell.state.refresh_all();
                                    shell.show_toast(
                                        format!("Imported {} notebooks, {} notes", rep.notebooks, rep.notes),
                                        false,
                                        cx,
                                    );
                                }
                                Err(e) => {
                                    let raw = e.to_string();
                                    let msg = crate::error_ui::localize_error_with_context(
                                        "Legacy import failed",
                                        "导入旧版数据失败",
                                        &raw,
                                        shell.state.locale,
                                    );
                                    shell.show_toast_with_detail(msg, true, Some(raw), cx);
                                }
                            }
                        }
                    });
                }
            })
            .detach();
            return;
        }

        let is_close = matches!(action, SettingsAction::Close);
        let is_tray = matches!(action, SettingsAction::ToggleCloseToTray);
        let is_locale = matches!(action, SettingsAction::SetLocale(_));
        let is_font = matches!(
            action,
            SettingsAction::CycleFontSize
                | SettingsAction::SetFontSize(_)
                | SettingsAction::SetEditorFontFamily(_)
        );
        let is_auto_lock = matches!(action, SettingsAction::SetEncryptAutoLockMins(_));
        let prev_auto_lock = self.state.settings.encrypt_auto_lock_mins;
        let is_unlink = matches!(action, SettingsAction::UnlinkAccount);
        let is_nsx = match action {
            SettingsAction::OpenNsxTransfer(is_export) => Some(is_export),
            _ => None,
        };
        if let Some(is_export) = is_nsx {
            self.dialog_ui.prepare_input("", false, "", cx);
            self.dialog_ui.prepare_secondary_masked(
                self.state.locale.pick("Encrypted notes passphrase...", "加密笔记密码..."),
                is_export,
                "",
                cx,
            );
        }
        let prev_mode = self.state.editor_mode;
        if let Some(new_mode) = apply_settings_action(&mut self.state, action) {
            self.theme = DsTheme::shared(new_mode);
            cx.set_global(DsTheme::from_mode(new_mode));
            self.editor_ui.remeasure_blocks();
        }
        if is_close {
            self.ai_ui.clear_sensitive_inputs(cx);
        }
        if is_unlink {
            self.pdf_cache.clear_all();
            self.pdf_viewer_ui.clear_sensitive_inputs(cx);
            crate::views::note_popout::close_all_popouts(cx);
            self.sync_editor_inputs_to_active_note(cx);
        }
        self.sync_after_settings_action(prev_mode, cx);
        if is_auto_lock {
            if prev_auto_lock.is_none() && self.state.settings.encrypt_auto_lock_mins.is_some() {
                self.state
                    .touch_all_unlocked_notes(chrono::Utc::now().timestamp());
            } else if self.state.settings.encrypt_auto_lock_mins.is_some() {
                self.enforce_auto_lock_encrypted_notes(cx);
            }
        }
        if is_font {
            self.sync_editor_font_settings(cx);
            self.sync_custom_font_input(cx);
        }
        if is_tray {
            let enabled = self.state.settings.close_to_tray;
            cx.set_global(CloseToTraySetting(enabled));
            if let Some(tray) = cx.try_global::<SystemTrayHandle>() {
                tray.set_close_to_tray(enabled);
            }
        }
        if is_locale {
            self.sync_localized_placeholders(cx);
            if let Some(tray) = cx.try_global::<SystemTrayHandle>() {
                tray.update_locale(self.state.locale);
            }
        }
        cx.notify();
    }

    /// Synchronizes all persistent [`TextInput`] placeholders with `self.state.locale`.
    pub(crate) fn sync_localized_placeholders(&mut self, cx: &mut Context<Self>) {
        let loc = self.state.locale;
        self.global_search_input
            .update(cx, |inp, cx| inp.set_placeholder(tr(loc, "search_placeholder"), cx));
        self.list_ui
            .adv_title_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Title contains...", "标题包含..."), cx));
        self.list_ui
            .adv_tags_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Tags (comma-separated)...", "标签 (逗号分隔)..."), cx));
        self.list_ui
            .adv_date_from_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("From YYYY-MM-DD", "起始 YYYY-MM-DD"), cx));
        self.list_ui
            .adv_date_to_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("To YYYY-MM-DD", "截止 YYYY-MM-DD"), cx));
        self.list_ui
            .smart_name_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Smart notebook name...", "智能笔记本名称..."), cx));

        self.editor_ui
            .title_input
            .update(cx, |inp, cx| inp.set_placeholder(tr(loc, "untitled_note"), cx));
        self.editor_ui
            .tag_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Add tag (Enter)", "添加标签（回车）"), cx));
        self.editor_ui
            .find_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Find in note...", "在笔记中查找..."), cx));
        self.editor_ui
            .replace_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Replace with...", "替换为..."), cx));
        self.editor_ui
            .unlock_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Passphrase...", "输入密码..."), cx));
        self.editor_ui
            .linked_todo_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("New linked task...", "新建关联待办..."), cx));

        self.todo_ui
            .quick_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Add a new task and press Enter...", "输入新任务并按回车添加..."), cx));
        self.todo_ui
            .title_edit_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Task title...", "任务标题..."), cx));
        self.todo_ui
            .subtask_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Add subtask...", "添加子任务..."), cx));
        self.todo_ui
            .comment_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("Add remarks...", "添加备注..."), cx));

        self.login_ui
            .host_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("192.168.1.10:5001 or QuickConnect ID", "192.168.1.10:5001 或 QuickConnect ID"), cx));
        self.login_ui
            .user_input
            .update(cx, |inp, cx| inp.set_placeholder(loc.pick("DSM account", "DSM 账号"), cx));
        self.custom_font_input.update(cx, |inp, cx| {
            inp.set_placeholder(
                loc.pick(
                    "Custom font family (e.g. PingFang SC, LXGW WenKai)...",
                    "输入本机字体名，如 PingFang SC、LXGW WenKai...",
                ),
                cx,
            );
        });
        self.ai_ui.sync_placeholders(loc, cx);
        self.web_clip_ui.sync_placeholders(loc, cx);
    }

    pub(crate) fn sync_custom_font_input(&mut self, cx: &mut Context<Self>) {
        let target = self
            .state
            .settings
            .editor_font_family
            .as_deref()
            .unwrap_or("")
            .to_owned();
        if self.custom_font_input.read(cx).text != target {
            self.custom_font_input
                .update(cx, |inp, cx| inp.set_text(target, cx));
        }
    }

    pub(crate) fn apply_custom_font_from_input(&mut self, cx: &mut Context<Self>) {
        let raw = self.custom_font_input.read(cx).text.trim().to_owned();
        if raw.is_empty() {
            self.state.settings.editor_font_family = None;
            let _ = self.state.note_store.save_settings(&self.state.settings);
            self.sync_editor_font_settings(cx);
            self.sync_custom_font_input(cx);
            self.show_toast(
                self.state
                    .locale
                    .pick("Restored default font", "已恢复默认字体"),
                false,
                cx,
            );
            cx.notify();
            return;
        }
        let installed = cx.text_system().all_font_names();
        let matched = installed
            .into_iter()
            .find(|name| name.eq_ignore_ascii_case(&raw));
        let found_installed = matched.is_some();
        let final_name = matched.unwrap_or(raw);
        self.state.settings.editor_font_family = Some(final_name.clone());
        let _ = self.state.note_store.save_settings(&self.state.settings);
        self.sync_editor_font_settings(cx);
        self.sync_custom_font_input(cx);
        let msg = if found_installed {
            if self.state.locale.is_cjk_zh() {
                format!("已应用字体：{final_name}")
            } else {
                format!("Applied font: {final_name}")
            }
        } else if self.state.locale.is_cjk_zh() {
            format!("已设置自定义字体：{final_name}（未匹配到系统精确字体名时将自动回退渲染）")
        } else {
            format!("Set custom font: {final_name} (falls back if not installed)")
        };
        self.show_toast(msg, false, cx);
        cx.notify();
    }
}

fn sanitize_file_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "note".to_owned()
    } else {
        cleaned
    }
}

pub(crate) fn parse_ymd_epoch(raw: &str, end_of_day: bool) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let date = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").ok()?;
    let time = if end_of_day {
        chrono::NaiveTime::from_hms_opt(23, 59, 59)?
    } else {
        chrono::NaiveTime::from_hms_opt(0, 0, 0)?
    };
    Some(date.and_time(time).and_utc().timestamp())
}

pub(crate) type ExportBlobMap = BTreeMap<String, (String, Vec<u8>)>;

/// Builds note + attachment blob map for export/print (`SH-5`).
pub(crate) fn prepare_export_note_and_blobs(
    state: &AppState,
    id: &ObjectId,
) -> Option<(ds_types::models::Note, ExportBlobMap)> {
    let mut note = state.note_store.get_note(id).ok()?;
    let is_unlocked = state.unlocked_notes.contains_key(id);
    let is_active = state.active_note.as_ref().is_some_and(|n| &n.object_id == id);
    if note.encrypt && is_unlocked {
        note.encrypt = false;
    }
    if !note.encrypt {
        if is_active {
            note.content = state.editor_doc.to_html();
        } else if let Some(unlocked_html) = state.unlocked_notes.get(id) {
            note.content = unlocked_html.clone();
        } else if let Ok(raw) = state.blob_store.get_note_content(id)
            && let Ok(html) = String::from_utf8(raw)
        {
            note.content = html;
        }
    }
    let passphrase = state.unlocked_passphrases.get(id).map(|z| z.as_str());
    let mut blobs = BTreeMap::new();
    for att in note.attachments.values() {
        if let Some(ref_id) = &att.ref_id
            && let Ok(bytes) = state.blob_store.get_attachment(&att.file_id)
        {
            if ds_core::crypto::is_encrypted_attachment_blob(&bytes) {
                if !ds_core::crypto::is_saltv2_ciphertext(&bytes)
                    && let Some(pass) = passphrase
                    && let Ok(pt) = ds_core::crypto::decrypt_openssl_salted_bytes(&bytes, pass)
                {
                    blobs.insert(ref_id.clone(), (att.mime_type.clone(), pt));
                }
            } else {
                blobs.insert(ref_id.clone(), (att.mime_type.clone(), bytes));
            }
        }
    }
    Some((note, blobs))
}

const MAX_UI_ATTACHMENT_BYTES: u64 = 256 * 1024 * 1024;

fn read_attachment_file_bounded(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Refusing symlink or non-regular attachment file".to_owned());
    }
    if meta.len() > MAX_UI_ATTACHMENT_BYTES {
        return Err("Attachment file exceeds 256 MiB limit".to_owned());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

/// Returns whether an attachment-added toast should be shown (`SH-15`).
pub(crate) fn should_toast_attachments_added(added_count: usize) -> bool {
    added_count > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_types::id::LocalPrefix;
    use ds_types::models::Attachment;

    #[test]
    fn characterization_plain_note_export_includes_content_and_blobs() {
        let mut s = AppState::with_demo_store();
        let id = s.create_new_note(false);
        s.editor_doc = crate::rich_markdown::markdown_to_rich_doc("Hello plain export");
        let _att = s.attach_file_to_active_note("pic.png", b"PNGDATA").unwrap();
        let (note, blobs) = prepare_export_note_and_blobs(&s, &id).unwrap();
        assert!(!note.encrypt);
        let md = ds_core::export::note_to_markdown(&note);
        assert!(md.contains("Hello plain export"));
        assert!(blobs.values().any(|(_, b)| b == b"PNGDATA"));
    }

    #[test]
    fn sh5_export_unlocked_encrypted_note_outputs_plaintext_and_decrypts_salted_attachments() {
        let mut s = AppState::with_demo_store();
        s.settings.copy_delete_orig = true;
        let id = s.create_new_note(false);
        s.editor_doc = crate::rich_markdown::markdown_to_rich_doc("Top secret export body");
        s.set_note_encrypted(&id, true, "pass123").unwrap();
        s.unlock_note(&id, "pass123").unwrap();

        let fid = ObjectId::mint_local(LocalPrefix::File);
        let encrypted_blob = ds_core::crypto::encrypt_openssl_salted(b"RAWIMG", "pass123")
            .unwrap()
            .into_bytes();
        let path = s.blob_store.put_attachment(&fid, &encrypted_blob).unwrap();
        let mut note = s.note_store.get_note(&id).unwrap();
        note.attachments.insert(
            fid.as_str().to_owned(),
            Attachment {
                file_id: fid.clone(),
                remote_file_id: None,
                parent_id: id.clone(),
                md5: String::new(),
                path,
                filename: "enc.png".to_owned(),
                size: encrypted_blob.len() as u64,
                width: 0,
                height: 0,
                mime_type: "image/png".to_owned(),
                ctime: 0,
                ref_id: Some("ref_enc".to_owned()),
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: true,
                extra: None,
            },
        );
        s.note_store.save_note(&note, false).unwrap();

        let (export_note, blobs) = prepare_export_note_and_blobs(&s, &id).unwrap();
        assert!(!export_note.encrypt);
        let md = ds_core::export::note_to_markdown(&export_note);
        assert!(md.contains("Top secret export body"));
        assert_eq!(blobs.get("ref_enc").map(|(_, b)| b.as_slice()), Some(b"RAWIMG".as_slice()));
    }

    #[test]
    fn sh15_zero_successful_attachments_suppresses_added_toast() {
        assert!(!should_toast_attachments_added(0));
        assert!(should_toast_attachments_added(1));
    }
}
