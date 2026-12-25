//! Modal dialog action dispatcher for [`DsNoteShell`].

use crate::i18n_ui::UiLocaleExt;
use crate::rich_model::{InlineRun, InlineStyle};
use crate::rich_ops::splice_runs;
use crate::state::{ActiveModal, EditorMode, NewItemKind, RenameKind, SidebarNav};
use crate::views::dialogs::{DialogAction, shared_parent_notebook};
use crate::views::shell::DsNoteShell;
use ds_types::id::ObjectId;
use gpui::{ClipboardItem, Context, PathPromptOptions, WeakEntity};
use std::collections::HashSet;
use std::path::PathBuf;

impl DsNoteShell {
    pub(crate) fn open_copy_move_modal(
        &mut self,
        mut note_ids: Vec<ObjectId>,
        is_move: bool,
        cx: &mut Context<Self>,
    ) {
        let mut seen = HashSet::new();
        note_ids.retain(|id| seen.insert(id.clone()));
        if note_ids.is_empty() {
            return;
        }
        let current_nb = shared_parent_notebook(&self.state, &note_ids);
        let (stacks, unstacked) = self.state.writable_notebooks_grouped();
        let writable_ids: Vec<ObjectId> = stacks
            .into_iter()
            .flat_map(|(_, nbs)| nbs)
            .chain(unstacked)
            .filter(|nb| !nb.archive)
            .map(|nb| nb.object_id.clone())
            .collect();
        let def_id = self.state.default_notebook_id();
        let default_target = if current_nb.as_ref() != Some(&def_id)
            && writable_ids.iter().any(|id| id == &def_id)
        {
            Some(def_id)
        } else {
            writable_ids
                .into_iter()
                .find(|id| current_nb.as_ref() != Some(id))
                .or(current_nb)
        };
        self.dialog_ui.selected_target_nb = default_target;
        self.dialog_ui.copy_move_is_move = is_move;
        self.dialog_ui.prepare_input(
            self.state
                .locale
                .pick("Search notebooks or stacks...", "搜索笔记本或分组..."),
            false,
            "",
            cx,
        );
        self.state.active_modal = Some(ActiveModal::CopyMove { note_ids, is_move });
        cx.notify();
    }

    fn execute_copy_move(
        &mut self,
        note_ids: Vec<ObjectId>,
        target_nb: ObjectId,
        is_move: bool,
        cx: &mut Context<Self>,
    ) {
        if is_move && shared_parent_notebook(&self.state, &note_ids).as_ref() == Some(&target_nb) {
            return;
        }
        let active_moved = is_move
            && self
                .state
                .active_note
                .as_ref()
                .is_some_and(|n| note_ids.contains(&n.object_id));
        self.cancel_async_note_list_load();
        let outcome = self.state.copy_or_move_notes(&note_ids, &target_nb, is_move);
        if active_moved && outcome.moved_or_copied > 0 && self.editor_ui.block_list_state.item_count() > 0 {
            self.editor_ui.block_list_state.splice(0..1, 1);
        }
        self.state.active_modal = None;
        self.dialog_ui.clear_sensitive_inputs(cx);

        let locale = self.state.locale;
        let skipped = outcome.skipped_same_notebook + outcome.skipped_readonly;
        let (msg, is_err) = if outcome.moved_or_copied > 0 {
            let base = if outcome.moved_or_copied == 1 && skipped == 0 {
                if is_move {
                    if locale.is_cjk_zh() {
                        format!("已移动到「{}」", outcome.target_title)
                    } else {
                        format!("Moved to \"{}\"", outcome.target_title)
                    }
                } else if locale.is_cjk_zh() {
                    format!("已复制到「{}」", outcome.target_title)
                } else {
                    format!("Copied to \"{}\"", outcome.target_title)
                }
            } else if is_move {
                if locale.is_cjk_zh() {
                    format!("已移动 {} 篇笔记到「{}」", outcome.moved_or_copied, outcome.target_title)
                } else {
                    format!("Moved {} notes to \"{}\"", outcome.moved_or_copied, outcome.target_title)
                }
            } else if locale.is_cjk_zh() {
                format!("已复制 {} 篇笔记到「{}」", outcome.moved_or_copied, outcome.target_title)
            } else {
                format!("Copied {} notes to \"{}\"", outcome.moved_or_copied, outcome.target_title)
            };
            let full = if skipped > 0 {
                if locale.is_cjk_zh() {
                    format!("{base}（跳过 {skipped} 篇）")
                } else {
                    format!("{base} ({skipped} skipped)")
                }
            } else {
                base
            };
            (full, false)
        } else if outcome.skipped_readonly > 0 {
            (
                locale
                    .pick(
                        "Selected notes are read-only and cannot be moved or copied",
                        "所选笔记为只读，无法移动或复制",
                    )
                    .to_owned(),
                true,
            )
        } else if outcome.skipped_same_notebook > 0 {
            (
                locale
                    .pick(
                        "Notes are already in the target notebook",
                        "笔记已在目标笔记本中",
                    )
                    .to_owned(),
                false,
            )
        } else {
            (
                locale
                    .pick("No notes moved or copied", "没有可移动或复制的笔记")
                    .to_owned(),
                false,
            )
        };
        self.show_toast(msg, is_err, cx);
        if outcome.moved_or_copied > 0 {
            self.schedule_auto_sync(cx);
        }
    }

    pub(crate) fn handle_dialog_action(&mut self, action: DialogAction, cx: &mut Context<Self>) {
        match action {
            DialogAction::Ai(action) => {
                self.handle_ai_action(action, cx);
                return;
            }
            DialogAction::Close => {
                self.state.active_modal = None;
                self.dialog_ui.clear_sensitive_inputs(cx);
            }
            DialogAction::ResolveConflict(info, res) => {
                let evict_ids = matches!(
                    res,
                    ds_types::sync_types::ConflictResolution::KeepServer
                        | ds_types::sync_types::ConflictResolution::DuplicateBoth
                )
                .then(|| vec![info.note_id.clone()]);
                match self.state.resolve_conflict(&info, res) {
                    Ok(()) => {
                        self.ai_ui.session.conflict = crate::ai_state::AiTask::Idle;
                        self.ai_ui.session.conflict_note_id = None;
                        if let Some(ids) = evict_ids {
                            self.evict_pdf_for_notes(&ids, cx);
                        }
                        self.sync_editor_inputs_to_active_note(cx);
                        self.show_toast(
                            self.state.locale.pick("Conflict resolved", "冲突已解决"),
                            false,
                            cx,
                        );
                        if self.state.active_modal.is_none() {
                            self.trigger_sync_manual(cx);
                        } else {
                            self.schedule_auto_sync(cx);
                        }
                    }
                    Err(err) => {
                        self.show_toast_with_detail(
                            self.state
                                .locale
                                .pick("Failed to resolve conflict", "解决冲突失败"),
                            true,
                            Some(err),
                            cx,
                        );
                    }
                }
                return;
            }
            DialogAction::ResolveAllConflicts(res) => {
                let conflict_ids: Vec<ObjectId> = self
                    .state
                    .note_store
                    .list_sync_conflicts()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| r.info.note_id)
                    .collect();
                self.ai_ui.session.conflict = crate::ai_state::AiTask::Idle;
                self.ai_ui.session.conflict_note_id = None;
                let count = self.state.resolve_all_conflicts(res);
                if matches!(
                    res,
                    ds_types::sync_types::ConflictResolution::KeepServer
                        | ds_types::sync_types::ConflictResolution::DuplicateBoth
                ) {
                    self.evict_pdf_for_notes(&conflict_ids, cx);
                }
                self.sync_editor_inputs_to_active_note(cx);
                let msg = if self.state.locale.is_cjk_zh() {
                    format!("已批量解决 {count} 篇冲突")
                } else {
                    format!("Resolved {count} conflicts")
                };
                self.show_toast(msg, false, cx);
                self.trigger_sync_manual(cx);
                return;
            }
            DialogAction::ConfirmEncrypt(id) => {
                let pass = zeroize::Zeroizing::new(self.dialog_ui.input.read(cx).text.clone());
                match self.state.set_note_encrypted(&id, true, &pass) {
                    Ok(()) => {
                        self.dialog_ui.clear_sensitive_inputs(cx);
                        self.state.active_modal = None;
                        self.evict_pdf_for_notes(std::slice::from_ref(&id), cx);
                        crate::views::note_popout::close_popouts_for_note(id.as_str(), cx);
                        self.sync_editor_inputs_to_active_note(cx);
                        self.show_toast(self.state.locale.pick("Note encrypted", "笔记已加密"), false, cx);
                        self.schedule_auto_sync(cx);
                    }
                    Err(err) => {
                        self.dialog_ui.error_message =
                            Some(crate::error_ui::localize_error_message(&err, self.state.locale));
                    }
                }
            }
            DialogAction::ConfirmDecrypt(id) => {
                let pass = zeroize::Zeroizing::new(self.dialog_ui.input.read(cx).text.clone());
                match self.state.set_note_encrypted(&id, false, &pass) {
                    Ok(()) => {
                        self.dialog_ui.clear_sensitive_inputs(cx);
                        self.state.active_modal = None;
                        self.sync_editor_inputs_to_active_note(cx);
                        self.show_toast(self.state.locale.pick("Note decrypted", "笔记已解密"), false, cx);
                        self.schedule_auto_sync(cx);
                    }
                    Err(err) => {
                        self.dialog_ui.error_message =
                            Some(crate::error_ui::localize_error_message(&err, self.state.locale));
                    }
                }
            }
            DialogAction::ConfirmNewEncryptedNote => {
                let pass = zeroize::Zeroizing::new(self.dialog_ui.input.read(cx).text.clone());
                match self.state.create_encrypted_note(&pass) {
                    Ok(_) => {
                        self.dialog_ui.clear_sensitive_inputs(cx);
                        self.state.active_modal = None;
                        self.sync_editor_inputs_to_active_note(cx);
                        self.focus_editor_body_on_next_render();
                        self.show_toast(self.state.locale.pick("Encrypted note created", "已创建加密笔记"), false, cx);
                        self.schedule_auto_sync(cx);
                    }
                    Err(err) => {
                        self.dialog_ui.error_message =
                            Some(crate::error_ui::localize_error_message(&err, self.state.locale));
                    }
                }
            }
            DialogAction::SelectTargetNotebook(nb) => self.dialog_ui.selected_target_nb = Some(nb),
            DialogAction::SetCopyMoveMode(is_move) => self.dialog_ui.copy_move_is_move = is_move,
            DialogAction::ConfirmCopyMove { note_ids, .. } => {
                let is_move = self.dialog_ui.copy_move_is_move;
                if let Some(nb) = self.dialog_ui.selected_target_nb.clone() {
                    self.execute_copy_move(note_ids, nb, is_move, cx);
                    return;
                }
            }
            DialogAction::ConfirmCopyMoveTo {
                note_ids,
                target_nb,
                is_move,
            } => {
                self.dialog_ui.selected_target_nb = Some(target_nb.clone());
                self.dialog_ui.copy_move_is_move = is_move;
                self.execute_copy_move(note_ids, target_nb, is_move, cx);
                return;
            }
            DialogAction::TogglePublicShareRw(nid) => {
                self.dialog_ui.public_share_rw = !self.dialog_ui.public_share_rw;
                self.sync_share_settings(nid, true, cx);
            }
            DialogAction::CopyShareLink(nid) => {
                let link = self
                    .state
                    .share_cache
                    .get(&nid)
                    .and_then(|s| s.public_link.clone())
                    .unwrap_or_else(|| format!("https://nas.local/note/share/{nid}"));
                cx.write_to_clipboard(ClipboardItem::new_string(link));
                self.show_toast(self.state.locale.pick("Link copied", "链接已复制"), false, cx);
            }
            DialogAction::ToggleShareTargetGroup => {
                self.dialog_ui.share_target_is_group = !self.dialog_ui.share_target_is_group;
            }
            DialogAction::AddShareAcl(nid, perm) => {
                let name = self.dialog_ui.secondary_input.read(cx).text.trim().to_owned();
                let is_group = self.dialog_ui.share_target_is_group;
                if !name.is_empty() {
                    self.dialog_ui.secondary_input.update(cx, |inp, cx| inp.clear(cx));
                    self.add_share_acl(nid, name, is_group, perm, cx);
                }
            }
            DialogAction::RemoveShareAcl(nid, target_id, is_group) => {
                self.remove_share_acl(nid, target_id, is_group, cx);
            }
            DialogAction::SaveNoteInfo(nid) => {
                if let Ok(mut note) = self.state.note_store.get_note(&nid) {
                    let src = self.dialog_ui.secondary_input.read(cx).text.trim().to_owned();
                    let loc = self.dialog_ui.extra_input.read(cx).text.trim().to_owned();
                    note.source_url = (!src.is_empty()).then_some(src);
                    note.location = (!loc.is_empty()).then_some(loc);
                    let _ = self.state.note_store.save_note(&note, true);
                    if self.state.active_note.as_ref().is_some_and(|a| a.object_id == nid) {
                        self.state.active_note = Some(note);
                    }
                    self.state.active_modal = None;
                    self.show_toast(self.state.locale.pick("Note info saved", "属性已保存"), false, cx);
                    self.schedule_auto_sync(cx);
                    return;
                }
            }
            DialogAction::OpenHistoryFromInfo(nid) => {
                self.state.active_modal = Some(ActiveModal::VersionHistory(nid.clone()));
                self.fetch_note_versions(nid, cx);
            }
            DialogAction::RefreshVersions(nid) => {
                self.fetch_note_versions(nid, cx);
            }
            DialogAction::SelectVersion(vid) => {
                self.dialog_ui.selected_version_id = Some(vid.clone());
                if let Some(ActiveModal::VersionHistory(nid)) = self.state.active_modal.clone() {
                    self.fetch_version_preview(nid, vid, cx);
                }
            }
            DialogAction::RestoreVersion(nid, ver_id) => {
                self.restore_note_version(nid, ver_id, false, cx);
                return;
            }
            DialogAction::CopyVersionAsNew(nid, ver_id) => {
                self.restore_note_version(nid, ver_id, true, cx);
                return;
            }
            DialogAction::ToggleNsxTodos => {
                self.dialog_ui.nsx_include_todos = !self.dialog_ui.nsx_include_todos;
            }
            DialogAction::PickNsxPath(is_export) => {
                if is_export {
                    let rx = cx.prompt_for_new_path(&std::env::temp_dir(), Some("notestation-export.nsx"));
                    cx.spawn(async move |this: WeakEntity<Self>, cx| {
                        if let Ok(Ok(Some(dest))) = rx.await {
                            let _ = this.update(cx, |shell, cx| {
                                shell.dialog_ui.input.update(cx, |inp, cx| {
                                    inp.set_text(dest.display().to_string(), cx);
                                });
                            });
                        }
                    })
                    .detach();
                } else {
                    let rx = cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("Select .nsx Archive".into()),
                    });
                    cx.spawn(async move |this: WeakEntity<Self>, cx| {
                        if let Ok(Ok(Some(paths))) = rx.await
                            && let Some(p) = paths.into_iter().next()
                        {
                            let _ = this.update(cx, |shell, cx| {
                                shell.dialog_ui.input.update(cx, |inp, cx| {
                                    inp.set_text(p.display().to_string(), cx);
                                });
                            });
                        }
                    })
                    .detach();
                }
            }
            DialogAction::ConfirmNsxTransfer(is_export) => {
                let raw = self.dialog_ui.input.read(cx).text.trim().to_owned();
                let pass =
                    zeroize::Zeroizing::new(self.dialog_ui.secondary_input.read(cx).text.clone());
                self.dialog_ui.clear_sensitive_inputs(cx);
                let path = if raw.is_empty() {
                    std::env::temp_dir().join("notestation-export.nsx")
                } else {
                    PathBuf::from(&raw)
                };
                self.state.active_modal = None;
                let res = if is_export {
                    self.state.export_all_to_nsx_with_options(
                        &path,
                        self.dialog_ui.nsx_include_todos,
                        (!pass.trim().is_empty()).then_some(pass.as_str()),
                    )
                } else {
                    self.state.import_from_nsx(&path)
                };
                match res {
                    Ok(msg) => {
                        self.sync_editor_inputs_to_active_note(cx);
                        self.show_toast(msg, false, cx);
                    }
                    Err(err) => {
                        let (en, zh) = if is_export {
                            ("NSX export failed", "导出 NSX 失败")
                        } else {
                            ("NSX import failed", "导入 NSX 失败")
                        };
                        let msg = crate::error_ui::localize_error_with_context(
                            en,
                            zh,
                            &err,
                            self.state.locale,
                        );
                        self.show_toast_with_detail(msg, true, Some(err), cx);
                    }
                }
                return;
            }
            DialogAction::ConfirmNewItem(kind) => {
                let name = self.dialog_ui.input.read(cx).text.clone();
                self.dialog_ui.input.update(cx, |inp, cx| inp.clear(cx));
                self.state.active_modal = None;
                match kind {
                    NewItemKind::Notebook => self.state.create_notebook(&name, None),
                    NewItemKind::Stack => {
                        let nb_name = self.dialog_ui.secondary_input.read(cx).text.clone();
                        self.dialog_ui.secondary_input.update(cx, |inp, cx| inp.clear(cx));
                        if self.state.create_stack(&name, Some(&nb_name)) {
                            self.show_toast(
                                self.state.locale.pick("Notebook stack created", "已创建记事本组"),
                                false,
                                cx,
                            );
                        }
                    }
                    NewItemKind::NotebookInStack(stack) => {
                        if !name.trim().is_empty() {
                            self.state.create_notebook(&name, Some(stack));
                            self.show_toast(
                                self.state.locale.pick("Notebook created", "已创建记事本"),
                                false,
                                cx,
                            );
                        }
                    }
                    NewItemKind::StackWithNotebook(nb_id) => {
                        let st = name.trim().to_owned();
                        if !st.is_empty() {
                            self.state.set_notebook_stack(&nb_id, Some(st.clone()));
                            self.cancel_async_note_list_load();
                            self.state.select_nav(SidebarNav::Stack(st));
                            self.show_toast(
                                self.state.locale.pick("Moved to new stack", "已移入新建记事本组"),
                                false,
                                cx,
                            );
                        }
                    }
                    NewItemKind::Tag => {
                        if self.state.is_active_note_editable() {
                            self.state.add_tag_to_active_note(&name);
                            if self.state.tags_section_collapsed {
                                self.state.tags_section_collapsed = false;
                                self.state.mark_sidebar_view_dirty();
                                self.state.persist_ui_geometry();
                            }
                            if self.editor_ui.block_list_state.item_count() > 0 {
                                self.editor_ui.block_list_state.splice(0..1, 1);
                            }
                        } else {
                            self.show_toast(
                                self.state.locale.pick(
                                    "Read-only or locked note cannot be tagged",
                                    "只读或已锁定的笔记无法添加标签",
                                ),
                                true,
                                cx,
                            );
                        }
                    }
                    NewItemKind::SmartNotebook => self.state.save_current_search_as_smart(&name),
                    NewItemKind::AiSmartNotebook => {}
                }
                self.schedule_auto_sync(cx);
            }
            DialogAction::ConfirmRenameItem(kind) => {
                let new_name = self.dialog_ui.input.read(cx).text.clone();
                self.dialog_ui.input.update(cx, |inp, cx| inp.clear(cx));
                match kind {
                    RenameKind::Notebook(id) => self.state.rename_notebook(&id, &new_name),
                    RenameKind::Stack(old) => self.state.rename_stack(&old, &new_name),
                    RenameKind::Tag(old) => self.state.rename_tag(&old, &new_name),
                }
                self.state.active_modal = None;
                self.schedule_auto_sync(cx);
            }
            DialogAction::PickNoteLink(url, title) => {
                self.dialog_ui.input.update(cx, |inp, cx| inp.set_text(url, cx));
                if self.dialog_ui.secondary_input.read(cx).text.trim().is_empty() {
                    self.dialog_ui
                        .secondary_input
                        .update(cx, |inp, cx| inp.set_text(title, cx));
                }
            }
            DialogAction::ConfirmInsertLink { block_idx, range } => {
                if !self.state.is_active_note_editable()
                    || self.state.editor_mode == EditorMode::MarkdownPreview
                {
                    self.state.active_modal = None;
                    return;
                }
                let url = self.dialog_ui.input.read(cx).text.trim().to_owned();
                let txt = self.dialog_ui.secondary_input.read(cx).text.trim().to_owned();
                if !url.is_empty() {
                    if !crate::rich_html_write::is_safe_link_url(&url) {
                        let msg = self
                            .state
                            .locale
                            .pick("Blocked unsafe link scheme", "已阻止不安全的链接协议")
                            .to_owned();
                        self.dialog_ui.error_message = Some(msg.clone());
                        self.show_toast(msg, true, cx);
                        return;
                    }
                    let display = if txt.is_empty() { url.clone() } else { txt };
                    self.state.mutate_editor_block(block_idx, |block| {
                        if let Some(runs) = block.runs_mut() {
                            let style = InlineStyle {
                                link: Some(url),
                                ..Default::default()
                            };
                            if range.is_empty() {
                                runs.push(InlineRun { text: display, style });
                            } else {
                                splice_runs(runs, range, &display, Some(style));
                            }
                        }
                    });
                    self.splice_block_list_item(block_idx);
                    self.sync_block_input_to_active(cx);
                    self.schedule_autosave(cx);
                }
                self.dialog_ui.clear_sensitive_inputs(cx);
                self.state.active_modal = None;
            }
        }
        cx.notify();
    }
}
