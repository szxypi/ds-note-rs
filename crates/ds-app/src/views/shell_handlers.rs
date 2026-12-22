//! UI interaction, debounced autosave, editor toolbar, and link navigation handlers.

use crate::i18n_ui::UiLocaleExt;
use crate::rich_find::find_all_match_ranges;
use crate::rich_markdown::rich_doc_to_markdown;
use crate::rich_model::RichBlock;
use crate::rich_table::{DEFAULT_TABLE_COLS, DEFAULT_TABLE_ROWS, TableAction};
use crate::rich_undo::UndoTarget;
use crate::state::{ActiveModal, AppState, EditorMode, SidebarNav};
use crate::views::editor_toolbar::{EditorToolbarAction, apply_formatting_action};
use crate::views::note_popout::NotePopoutWindow;
use crate::views::shell::{DsNoteShell, ToastNotice};
use crate::views::shell_files::parse_ymd_epoch;
use ds_types::id::ObjectId;
use gpui::{Context, SharedString, WeakEntity, Window, point, px};
use std::time::Duration;

impl DsNoteShell {
    /// Displays an ephemeral toast notification banner.
    pub fn show_toast(
        &mut self,
        msg: impl Into<SharedString>,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_with_detail(msg, is_error, None, cx);
    }

    /// Displays a toast banner with an optional expandable technical error detail.
    pub fn show_toast_with_detail(
        &mut self,
        msg: impl Into<SharedString>,
        is_error: bool,
        detail: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let raw_msg: String = msg.into().to_string();
        let (message, detail) = if is_error {
            let localized = crate::error_ui::localize_error_message(&raw_msg, self.state.locale);
            let next_detail = detail.or_else(|| (localized != raw_msg).then_some(raw_msg));
            (SharedString::from(localized), next_detail)
        } else {
            (SharedString::from(raw_msg), detail)
        };
        self.toast = Some(ToastNotice {
            message,
            is_error,
            detail,
        });
        let wait_ms = if is_error { 5500 } else { 2800 };
        self.toast_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(wait_ms))
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Schedules a 1500ms debounced auto-save for editor mutations (`UI-23`).
    pub fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        let rev = self.state.editor_revision;
        self.autosave_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell.state.editor_revision == rev && shell.state.editor_dirty {
                    if shell.is_editor_composing(cx) {
                        shell.schedule_autosave(cx);
                        return;
                    }
                    if shell.state.save_active_note().is_ok() {
                        shell.schedule_auto_sync(cx);
                    }
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn editor_total_items(&self) -> usize {
        let has_att = self.state.active_note.as_ref().is_some_and(|n| !n.attachments.is_empty());
        1 + self.state.editor_doc.blocks.len() + usize::from(has_att)
    }

    pub(crate) fn splice_block_list_item(&self, block_idx: usize) {
        let item = block_idx + 1;
        if item < self.editor_ui.block_list_state.item_count() {
            self.editor_ui.block_list_state.splice(item..item + 1, 1);
        }
    }

    pub(crate) fn splice_attachments_list_item(&self) {
        let has_att = self
            .state
            .active_note
            .as_ref()
            .is_some_and(|n| !n.attachments.is_empty());
        if !has_att {
            return;
        }
        let item = 1 + self.state.editor_doc.blocks.len();
        if item < self.editor_ui.block_list_state.item_count() {
            self.editor_ui.block_list_state.splice(item..item + 1, 1);
        }
    }

    /// Cancels any in-flight background note-list refresh and pending search debounce
    /// so older queries cannot overwrite a newer navigation or synchronous refresh.
    pub(crate) fn cancel_async_note_list_load(&mut self) {
        self.search_debounce_task = None;
        self.note_list_load_gen = self.note_list_load_gen.wrapping_add(1);
        self.note_list_load_task = None;
    }

    /// Refreshes the note list off the UI thread when backed by SQLite, discarding stale results.
    pub(crate) fn refresh_note_list_async(
        &mut self,
        reset_scroll: bool,
        update_sync_count: bool,
        cx: &mut Context<Self>,
    ) {
        self.refresh_note_list_async_inner(reset_scroll, update_sync_count, 3, cx);
    }

    fn refresh_note_list_async_inner(
        &mut self,
        reset_scroll: bool,
        update_sync_count: bool,
        retries_left: u8,
        cx: &mut Context<Self>,
    ) {
        self.cancel_async_note_list_load();

        if let Some(req) = self.state.build_async_note_list_request() {
            let load_gen = self.note_list_load_gen;
            let start_rev = self.state.note_list_revision;
            self.note_list_load_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
                let loaded = cx
                    .background_executor()
                    .spawn(async move { crate::state_nav::load_note_list_for_sqlite(&req) })
                    .await;
                let _ = this.update(cx, |shell, cx| {
                    if shell.note_list_load_gen != load_gen {
                        return;
                    }
                    shell.note_list_load_task = None;
                    if shell.state.note_list_revision != start_rev {
                        if retries_left > 0 {
                            shell.refresh_note_list_async_inner(
                                reset_scroll,
                                update_sync_count,
                                retries_left - 1,
                                cx,
                            );
                        } else {
                            // Exhausted background retries under continuous concurrent mutations:
                            // converge synchronously so the UI never stays stuck on stale rows.
                            if update_sync_count {
                                shell.state.refresh_note_list();
                            } else {
                                shell.state.refresh_note_list_for_search();
                            }
                            if reset_scroll {
                                shell.list_ui.reset_scroll();
                            }
                            cx.notify();
                        }
                        return;
                    }
                    shell.state.replace_note_summaries(loaded);
                    if reset_scroll {
                        shell.list_ui.reset_scroll();
                    }
                    if update_sync_count {
                        shell.state.refresh_pending_sync_count();
                    }
                    cx.notify();
                });
            }));
        } else {
            if update_sync_count {
                self.state.refresh_note_list();
            } else {
                self.state.refresh_note_list_for_search();
            }
            if reset_scroll {
                self.list_ui.reset_scroll();
            }
        }
    }

    pub(crate) fn apply_advanced_search(&mut self, cx: &mut Context<Self>) {
        let t = self.list_ui.adv_title_input.read(cx).text.trim().to_owned();
        self.state.search_query.title = (!t.is_empty()).then_some(t);
        self.state.search_query.tags = self
            .list_ui
            .adv_tags_input
            .read(cx)
            .text
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        self.state.search_query.notebook_id = self.list_ui.adv_notebook_id.clone();
        self.state.search_query.mtime_from =
            parse_ymd_epoch(&self.list_ui.adv_date_from_input.read(cx).text, false);
        self.state.search_query.mtime_to =
            parse_ymd_epoch(&self.list_ui.adv_date_to_input.read(cx).text, true);
        self.refresh_note_list_async(true, true, cx);
        cx.notify();
    }

    pub(crate) fn clear_advanced_search(&mut self, cx: &mut Context<Self>) {
        self.state.search_query = ds_types::models::SearchQuery::default();
        self.list_ui.adv_notebook_id = None;
        self.global_search_input.update(cx, |inp, cx| inp.clear(cx));
        self.list_ui.adv_title_input.update(cx, |inp, cx| inp.clear(cx));
        self.list_ui.adv_tags_input.update(cx, |inp, cx| inp.clear(cx));
        self.list_ui
            .adv_date_from_input
            .update(cx, |inp, cx| inp.clear(cx));
        self.list_ui
            .adv_date_to_input
            .update(cx, |inp, cx| inp.clear(cx));
        self.refresh_note_list_async(true, true, cx);
        cx.notify();
    }

    pub(crate) fn submit_note_unlock(&mut self, cx: &mut Context<Self>) {
        if let Some(note_id) = self.state.active_note.as_ref().map(|n| n.object_id.clone()) {
            let pass = self.editor_ui.unlock_input.read(cx).text.clone();
            match self.state.unlock_note(&note_id, &pass) {
                Ok(()) => {
                    self.editor_ui.unlock_error = None;
                    self.editor_ui.unlock_show_password = false;
                    self.editor_ui.unlock_input.update(cx, |inp, cx| {
                        inp.clear(cx);
                        inp.set_masked(true, cx);
                    });
                    self.sync_editor_inputs_to_active_note(cx);
                }
                Err(err) => {
                    self.editor_ui.unlock_error =
                        Some(crate::error_ui::localize_error_message(&err, self.state.locale));
                }
            }
            cx.notify();
        }
    }

    pub(crate) fn clear_find_highlights(&mut self, cx: &mut Context<Self>) {
        self.editor_ui
            .md_input
            .update(cx, |inp, cx| inp.clear_search_highlights(cx));
        self.editor_ui
            .block_input
            .update(cx, |inp, cx| inp.clear_search_highlights(cx));
    }

    pub(crate) fn scroll_md_to_byte(&self, byte_offset: usize, cx: &Context<Self>) {
        let scroll = match self.state.editor_mode {
            EditorMode::MarkdownEdit => &self.editor_ui.md_edit_scroll,
            EditorMode::MarkdownSplit => &self.editor_ui.md_split_edit_scroll,
            _ => return,
        };
        let max_y = f32::from(scroll.max_offset().y).max(0.0);
        let inp = self.editor_ui.md_input.read(cx);
        let vp_h = f32::from(scroll.bounds().size.height).max(0.0);
        let desired_top = if let (Some(rel_y), Some(inp_bounds)) =
            (inp.y_offset_for_byte(byte_offset), inp.last_bounds)
            && vp_h > 0.0
        {
            let content_y =
                inp_bounds.top() - scroll.offset().y - scroll.bounds().top() + rel_y;
            (f32::from(content_y) - vp_h * 0.32).clamp(0.0, max_y)
        } else {
            let clamped = byte_offset.min(self.state.editor_markdown.len());
            let line_idx = self.state.editor_markdown[..clamped]
                .bytes()
                .filter(|&b| b == b'\n')
                .count();
            let total_lines = (self
                .state
                .editor_markdown
                .bytes()
                .filter(|&b| b == b'\n')
                .count()
                + 1)
            .saturating_sub(1)
            .max(1);
            ((line_idx as f32 / total_lines as f32) * max_y).clamp(0.0, max_y)
        };
        scroll.set_offset(point(px(0.0), px(-desired_top)));
        self.sync_split_preview_scroll(byte_offset);
    }

    pub(crate) fn focus_current_find_match(&mut self, cx: &mut Context<Self>) {
        if self.state.find_in_note_query.trim().is_empty() {
            self.clear_find_highlights(cx);
            return;
        }
        match self.state.editor_mode {
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit => {
                self.editor_ui
                    .block_input
                    .update(cx, |inp, cx| inp.clear_search_highlights(cx));
                let matches = find_all_match_ranges(
                    &self.state.editor_markdown,
                    &self.state.find_in_note_query,
                );
                if matches.is_empty() {
                    self.editor_ui
                        .md_input
                        .update(cx, |inp, cx| inp.clear_search_highlights(cx));
                    return;
                }
                let idx = self.state.find_match_index % matches.len();
                self.state.find_match_index = idx;
                let active = matches[idx].clone();
                let target_start = active.start;
                self.editor_ui.md_input.update(cx, |inp, cx| {
                    inp.selected_range = active.clone();
                    inp.selection_reversed = false;
                    inp.marked_range = None;
                    inp.pending_click_pos = None;
                    inp.set_search_highlights(matches, Some(active), cx);
                });
                self.scroll_md_to_byte(target_start, cx);
            }
            EditorMode::RichText | EditorMode::MarkdownPreview => {
                self.editor_ui
                    .md_input
                    .update(cx, |inp, cx| inp.clear_search_highlights(cx));
                self.state.ensure_find_cache();
                let total = self.state.find_cache.occurrences.len();
                if total == 0 {
                    self.editor_ui
                        .block_input
                        .update(cx, |inp, cx| inp.clear_search_highlights(cx));
                    return;
                }
                let idx = self.state.find_match_index % total;
                self.state.find_match_index = idx;
                let occ = self.state.find_cache.occurrences[idx].clone();
                let prev_block = self.editor_ui.active_block_idx;
                let prev_cell = self.editor_ui.active_table_cell;
                self.editor_ui.active_block_idx = occ.block_idx;
                self.editor_ui.active_table_cell = occ.table_cell;

                if self.state.editor_mode == EditorMode::RichText {
                    if prev_block != occ.block_idx || prev_cell != occ.table_cell {
                        self.splice_block_list_item(prev_block);
                        self.splice_block_list_item(occ.block_idx);
                        self.sync_block_input_to_active(cx);
                    }
                    self.editor_ui
                        .block_list_state
                        .scroll_to_reveal_item(occ.block_idx + 1);
                    let query = self.state.find_in_note_query.clone();
                    self.editor_ui.block_input.update(cx, |inp, cx| {
                        let ranges = if occ.byte_range.is_empty() {
                            Vec::new()
                        } else {
                            find_all_match_ranges(&inp.text, &query)
                        };
                        let active_r = (!occ.byte_range.is_empty()).then(|| occ.byte_range.clone());
                        if let Some(ar) = &active_r {
                            inp.selected_range = ar.clone();
                            inp.selection_reversed = false;
                            inp.marked_range = None;
                            inp.pending_click_pos = None;
                        }
                        inp.set_search_highlights(ranges, active_r, cx);
                    });
                } else {
                    self.editor_ui
                        .block_input
                        .update(cx, |inp, cx| inp.clear_search_highlights(cx));
                    let total_blocks = self.state.editor_doc.blocks.len().saturating_sub(1).max(1);
                    let ratio = (occ.block_idx as f32 / total_blocks as f32).clamp(0.0, 1.0);
                    let max_y = f32::from(self.editor_ui.md_preview_scroll.max_offset().y).max(0.0);
                    self.editor_ui
                        .md_preview_scroll
                        .set_offset(point(px(0.0), px(-ratio * max_y)));
                }
            }
        }
    }

    pub(crate) fn navigate_find_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = match self.state.editor_mode {
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit => {
                find_all_match_ranges(&self.state.editor_markdown, &self.state.find_in_note_query)
                    .len()
            }
            EditorMode::RichText | EditorMode::MarkdownPreview => {
                self.state.ensure_find_cache();
                self.state.find_cache.occurrences.len()
            }
        };
        if len == 0 {
            self.clear_find_highlights(cx);
            return;
        }
        let next = if delta >= 0 {
            (self.state.find_match_index + 1) % len
        } else {
            (self.state.find_match_index + len - 1) % len
        };
        self.state.find_match_index = next;
        self.focus_current_find_match(cx);
        cx.notify();
    }

    pub(crate) fn replace_find_match(&mut self, replace_all: bool, cx: &mut Context<Self>) {
        let q = self.state.find_in_note_query.clone();
        let rep = self.editor_ui.replace_input.read(cx).text.clone();
        if q.trim().is_empty() || !self.state.is_active_note_editable() {
            return;
        }
        if matches!(
            self.state.editor_mode,
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
        ) {
            let matches = find_all_match_ranges(&self.state.editor_markdown, &q);
            if matches.is_empty() {
                return;
            }
            let count;
            let next_md;
            let caret;
            if replace_all {
                count = matches.len();
                let mut out = String::with_capacity(self.state.editor_markdown.len());
                let mut cursor = 0usize;
                for r in &matches {
                    out.push_str(&self.state.editor_markdown[cursor..r.start]);
                    out.push_str(&rep);
                    cursor = r.end;
                }
                out.push_str(&self.state.editor_markdown[cursor..]);
                next_md = out;
                caret = matches
                    .first()
                    .map_or(0, |r| r.start + rep.len())
                    .min(next_md.len());
                self.state.find_match_index = 0;
            } else {
                count = 1;
                let idx = self.state.find_match_index % matches.len();
                let r = &matches[idx];
                let mut out = self.state.editor_markdown.clone();
                out.replace_range(r.clone(), &rep);
                caret = (r.start + rep.len()).min(out.len());
                next_md = out;
            }
            self.editor_ui.md_input.update(cx, |inp, cx| {
                inp.set_text_and_selection(next_md, caret..caret, true, cx);
            });
            self.focus_current_find_match(cx);
            let msg = if self.state.locale.is_cjk_zh() {
                format!("已替换 {count} 处")
            } else {
                format!("Replaced {count}")
            };
            self.show_toast(msg, false, cx);
            return;
        }
        let match_idx = self.state.find_match_index;
        let count = replace_rich_text_matches(
            &mut self.state,
            &q,
            &rep,
            replace_all,
            self.editor_ui.active_block_idx,
            self.editor_ui.active_table_cell,
            match_idx,
        );
        if count > 0 {
            self.editor_ui.block_list_state.reset(self.editor_total_items());
        }
        let md = rich_doc_to_markdown(&self.state.editor_doc);
        self.state.editor_markdown = md.clone();
        self.editor_ui.md_input.update(cx, |inp, cx| inp.set_text(md, cx));
        self.sync_block_input_to_active(cx);
        self.focus_current_find_match(cx);
        self.schedule_autosave(cx);
        let msg = if self.state.locale.is_cjk_zh() {
            format!("已替换 {count} 处")
        } else {
            format!("Replaced {count}")
        };
        self.show_toast(msg, false, cx);
    }

    pub(crate) fn handle_editor_toolbar_action(
        &mut self,
        action: EditorToolbarAction,
        cx: &mut Context<Self>,
    ) {
        if let EditorToolbarAction::Ai(ai_action) = action {
            self.editor_ui.menu = None;
            self.handle_ai_action(ai_action, cx);
            return;
        }
        match action {
            EditorToolbarAction::PreviewTableSize { rows, cols } => {
                let next = (rows.clamp(1, 20), cols.clamp(1, 12));
                if self.editor_ui.table_picker_size != next {
                    self.editor_ui.table_picker_size = next;
                    cx.notify();
                }
                return;
            }
            EditorToolbarAction::AdjustTablePickerSize { d_rows, d_cols } => {
                let (r, c) = self.editor_ui.table_picker_size;
                let nr = (r as isize + d_rows).clamp(1, 20) as usize;
                let nc = (c as isize + d_cols).clamp(1, 12) as usize;
                if (nr, nc) != (r, c) {
                    self.editor_ui.table_picker_size = (nr, nc);
                    cx.notify();
                }
                return;
            }
            _ => {}
        }
        let previous_menu = self.editor_ui.menu.take();
        if previous_menu.is_some() {
            cx.notify();
        }
        match action {
            EditorToolbarAction::ToggleMenu(menu) => {
                self.editor_ui.menu = (previous_menu != Some(menu)).then_some(menu);
                cx.notify();
            }
            EditorToolbarAction::SaveNow => {
                match self.state.save_active_note() {
                    Ok(()) => {
                        self.show_toast(self.state.locale.pick("Note saved", "笔记已保存"), false, cx);
                        self.schedule_auto_sync(cx);
                    }
                    Err(err) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Failed to save note",
                            "保存失败",
                            &err,
                            self.state.locale,
                        );
                        self.show_toast_with_detail(msg, true, Some(err), cx);
                    }
                }
            }
            EditorToolbarAction::ToggleFavorite(id) => {
                let pinned = self.state.toggle_note_favorite(&id);
                let msg = if pinned {
                    self.state.locale.pick("Pinned to Favorites", "已添加到收藏")
                } else {
                    self.state.locale.pick("Removed from Favorites", "已取消收藏")
                };
                self.show_toast(msg, false, cx);
                self.schedule_auto_sync(cx);
            }
            EditorToolbarAction::OpenCopyMove(id, is_move) => {
                self.open_copy_move_modal(vec![id], is_move, cx);
            }
            EditorToolbarAction::OpenInfo(id) => self.open_note_info_modal(id, cx),
            EditorToolbarAction::OpenVersionHistory(id) => {
                self.state.active_modal = Some(ActiveModal::VersionHistory(id.clone()));
                self.fetch_note_versions(id, cx);
                cx.notify();
            }
            EditorToolbarAction::ToggleEncrypt(id) => {
                let is_enc = self.state.active_note.as_ref().is_some_and(|n| n.encrypt);
                self.dialog_ui.prepare_input(self.state.locale.pick("Passphrase...", "输入密码..."), true, "", cx);
                self.state.active_modal = Some(if is_enc { ActiveModal::Decrypt(id) } else { ActiveModal::Encrypt(id) });
                cx.notify();
            }
            EditorToolbarAction::LockNote(id) => {
                if self.state.lock_note(&id) {
                    self.evict_pdf_for_notes(std::slice::from_ref(&id), cx);
                    self.state.cleanup_temp_previews();
                    self.pdf_viewer_ui.clear_sensitive_inputs(cx);
                    crate::views::note_popout::close_popouts_for_note(id.as_str(), cx);
                    self.sync_editor_inputs_to_active_note(cx);
                    self.show_toast(
                        self.state.locale.pick("Encrypted note locked", "已锁定加密笔记"),
                        false,
                        cx,
                    );
                    cx.notify();
                }
            }
            EditorToolbarAction::OpenShare(id) => {
                self.dialog_ui.prepare_secondary(self.state.locale.pick("Username or group...", "输入用户名或群组..."), "", cx);
                self.state.active_modal = Some(ActiveModal::Share(id.clone()));
                self.sync_share_settings(id, false, cx);
                cx.notify();
            }
            EditorToolbarAction::ToggleNoteTodos => {
                self.state.note_todo_drawer_open = !self.state.note_todo_drawer_open;
                cx.notify();
            }
            EditorToolbarAction::CopyPlainText => {
                let raw = self
                    .active_selected_text(cx)
                    .unwrap_or_else(|| self.active_note_copy_text());
                self.copy_plain_text_with_toast(&raw, cx);
            }
            EditorToolbarAction::ExportMarkdown(id) => {
                self.flush_pending_markdown_preview();
                self.prompt_export_markdown(id, cx);
            }
            EditorToolbarAction::ExportHtml(id) => {
                self.flush_pending_markdown_preview();
                self.prompt_export_html(id, cx);
            }
            EditorToolbarAction::PrintNote(id) => {
                self.flush_pending_markdown_preview();
                self.print_note(&id, cx);
            }
            EditorToolbarAction::OpenInWindow(id) => {
                self.flush_pending_markdown_preview();
                NotePopoutWindow::open(&id, &mut self.state, cx);
            }
            EditorToolbarAction::DeleteOrRestore(id) => {
                let target_id = id.clone();
                self.state.selected_note_ids = vec![id];
                if self.state.nav == SidebarNav::RecycleBin {
                    self.state.restore_selected_notes();
                    self.show_toast(self.state.locale.pick("Note restored", "已还原笔记"), false, cx);
                } else {
                    self.evict_pdf_for_notes(std::slice::from_ref(&target_id), cx);
                    self.state.delete_selected_notes();
                    crate::views::note_popout::close_popouts_for_note(target_id.as_str(), cx);
                    self.show_toast(self.state.locale.pick("Moved to Recycle Bin", "已移入回收站"), false, cx);
                }
                self.sync_editor_inputs_to_active_note(cx);
                self.schedule_auto_sync(cx);
            }
            EditorToolbarAction::Undo => self.perform_editor_undo_redo(false, None, cx),
            EditorToolbarAction::Redo => self.perform_editor_undo_redo(true, None, cx),
            EditorToolbarAction::ToggleFindBar => {
                self.state.find_in_note_open = !self.state.find_in_note_open;
                if self.state.find_in_note_open {
                    self.focus_current_find_match(cx);
                } else {
                    self.clear_find_highlights(cx);
                }
                cx.notify();
            }
            EditorToolbarAction::SetEditorMode(mode) => self.set_editor_mode(mode, cx),
            EditorToolbarAction::OpenCustomFontSettings => {
                self.editor_ui.menu = None;
                self.sync_custom_font_input(cx);
                self.state.active_modal =
                    Some(ActiveModal::Settings(crate::state::SettingsTab::General));
                cx.notify();
            }
            EditorToolbarAction::SetFontFamily(_)
            | EditorToolbarAction::SetFontSize(_)
            | EditorToolbarAction::AdjustFontSize(_) => self.apply_font_toolbar_action(action, cx),
            EditorToolbarAction::InsertLinkPrompt => {
                if !self.state.is_active_note_editable()
                    || self.state.editor_mode == EditorMode::MarkdownPreview
                {
                    return;
                }
                if matches!(
                    self.state.editor_mode,
                    EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
                ) {
                    self.apply_markdown_toolbar_action(&EditorToolbarAction::InsertLinkPrompt, cx);
                    return;
                }
                let block_idx = self.editor_ui.active_block_idx;
                let inp = self.editor_ui.block_input.read(cx);
                let range = inp.selected_range.clone();
                let sel_text = if !range.is_empty() {
                    inp.text.get(range.clone()).unwrap_or("").to_owned()
                } else {
                    String::new()
                };
                let clip_url = cx
                    .read_from_clipboard()
                    .and_then(|c| c.text())
                    .filter(|u| crate::rich_input_rules::is_http_url(u))
                    .map(|u| u.trim().to_owned())
                    .unwrap_or_else(|| "https://".to_owned());
                self.dialog_ui.prepare_input("https:// or notestation://", false, &clip_url, cx);
                self.dialog_ui.prepare_secondary(
                    self.state.locale.pick("Link text...", "显示文本..."),
                    &sel_text,
                    cx,
                );
                self.state.active_modal = Some(ActiveModal::InsertLink { block_idx, range });
                cx.notify();
            }
            EditorToolbarAction::AttachFilePicker => self.prompt_attach_files(cx),
            EditorToolbarAction::InsertTable => {
                self.insert_sized_table(DEFAULT_TABLE_ROWS, DEFAULT_TABLE_COLS, cx);
            }
            EditorToolbarAction::InsertTableSized { rows, cols } => {
                self.insert_sized_table(rows, cols, cx);
            }
            EditorToolbarAction::SetAlign(align)
                if self.state.is_active_note_editable()
                    && self.state.editor_mode == EditorMode::RichText
                    && matches!(
                        self.state.editor_doc.block(self.editor_ui.active_block_idx),
                        Some(RichBlock::Table { .. })
                    )
                    && self.editor_ui.active_table_cell.is_some() =>
            {
                if let Some((_, col)) = self.editor_ui.active_table_cell {
                    self.handle_table_action(
                        self.editor_ui.active_block_idx,
                        TableAction::SetColAlign(col, align),
                        cx,
                    );
                }
            }
            other => {
                if !self.state.is_active_note_editable()
                    || self.state.editor_mode == EditorMode::MarkdownPreview
                {
                    return;
                }
                if matches!(
                    self.state.editor_mode,
                    EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
                ) {
                    let _ = self.apply_markdown_toolbar_action(&other, cx);
                    return;
                }
                let sel = self.editor_ui.block_input.read(cx).selected_range.clone();
                let prev_len = self.state.editor_doc.blocks.len();
                if apply_rich_toolbar_mutation(
                    &mut self.state,
                    self.editor_ui.active_block_idx,
                    sel,
                    &other,
                    &mut self.editor_ui.active_table_cell,
                ) {
                    if self.state.editor_doc.blocks.len() != prev_len {
                        self.editor_ui
                            .block_list_state
                            .reset(self.editor_total_items());
                    } else {
                        self.splice_block_list_item(self.editor_ui.active_block_idx);
                    }
                    self.sync_block_input_to_active(cx);
                    self.schedule_autosave(cx);
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn open_note_info_modal(&mut self, note_id: ObjectId, cx: &mut Context<Self>) {
        let note = self.state.note_store.get_note(&note_id).ok();
        let src = note.as_ref().and_then(|n| n.source_url.as_deref()).unwrap_or("");
        let loc = note.as_ref().and_then(|n| n.location.as_deref()).unwrap_or("");
        self.dialog_ui.prepare_secondary("https://...", src, cx);
        self.dialog_ui.prepare_extra(
            self.state.locale.pick("Location...", "位置..."),
            loc,
            cx,
        );
        self.state.active_modal = Some(ActiveModal::NoteInfo(note_id));
        cx.notify();
    }

    pub(crate) fn handle_open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Some(rest) = url.trim().strip_prefix("notestation://") {
            let last = rest.rsplit('/').next().unwrap_or("");
            if !last.is_empty() {
                self.flush_pending_todo_saves();
                self.md_preview_debounce_task = None;
                self.state.open_note(&ObjectId::from(last));
                self.sync_editor_inputs_to_active_note(cx);
                cx.notify();
            } else {
                self.show_toast(
                    self.state
                        .locale
                        .pick("Blocked invalid internal note link", "已阻止无效的内部笔记链接"),
                    true,
                    cx,
                );
            }
            return;
        }
        let Some(safe_url) = crate::rich_html_write::normalize_external_url(url) else {
            self.show_toast(
                self.state
                    .locale
                    .pick("Blocked unsafe link scheme", "已阻止不安全的链接协议"),
                true,
                cx,
            );
            return;
        };
        if let Err(err) = open::that(&safe_url) {
            let raw = err.to_string();
            let msg = crate::error_ui::localize_error_with_context(
                "Failed to open link",
                "打开链接失败",
                &raw,
                self.state.locale,
            );
            self.show_toast_with_detail(msg, true, Some(raw), cx);
        }
    }

    pub(crate) fn ensure_decrypted_attachment_bytes(
        &mut self,
        file_id: &ObjectId,
        cx: &mut Context<Self>,
    ) -> Result<Vec<u8>, String> {
        let bytes = self
            .state
            .blob_store
            .get_attachment(file_id)
            .map_err(|e| e.to_string())?;
        if !ds_core::crypto::is_encrypted_attachment_blob(&bytes) {
            return Ok(bytes);
        }
        if !ds_core::crypto::is_saltv2_ciphertext(&bytes)
            && let Some(active) = self.state.active_note.as_ref()
            && let Some(pass) = self.state.unlocked_passphrases.get(&active.object_id)
            && let Ok(pt) = ds_core::crypto::decrypt_openssl_salted_bytes(&bytes, pass)
        {
            return Ok(pt);
        }
        self.maybe_hydrate_active_encrypted_attachments(cx);
        Err(self
            .state
            .locale
            .pick(
                "Encrypted attachment is decrypting from NAS, please try again shortly",
                "加密附件正在从 NAS 解密加载，请稍后重试",
            )
            .to_owned())
    }

    pub(crate) fn open_attachment_externally(
        &mut self,
        file_id: ObjectId,
        filename: String,
        cx: &mut Context<Self>,
    ) {
        if is_blocked_executable_filename(&filename) {
            self.show_toast(
                self.state.locale.pick(
                    "Blocked opening executable attachment; save it explicitly instead",
                    "已阻止直接打开可执行附件，请先另存为",
                ),
                true,
                cx,
            );
            return;
        }
        let bytes = match self.ensure_decrypted_attachment_bytes(&file_id, cx) {
            Ok(b) => b,
            Err(err) => {
                let msg = crate::error_ui::localize_error_with_context(
                    "Failed to open attachment",
                    "打开附件失败",
                    &err,
                    self.state.locale,
                );
                self.show_toast_with_detail(msg, true, Some(err), cx);
                return;
            }
        };
        let path_res = if let Some(blobs) = &self.state.fs_blobs {
            blobs
                .write_temp_preview(&file_id, &filename, &bytes)
                .map_err(|e| e.to_string())
        } else {
            let dest = sanitize_temp_preview_paths(&std::env::temp_dir().join("ds-note-rs"), &file_id, &filename);
            dest.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .map_err(|e| e.to_string())
                .and_then(|()| {
                    std::fs::write(&dest, bytes).map_err(|e| e.to_string())?;
                    Ok(dest)
                })
        };
        match path_res {
            Ok(path) => {
                if let Err(err) = open::that(&path) {
                    let raw = err.to_string();
                    let msg = crate::error_ui::localize_error_with_context(
                        "Failed to open attachment",
                        "打开附件失败",
                        &raw,
                        self.state.locale,
                    );
                    self.show_toast_with_detail(msg, true, Some(raw), cx);
                }
            }
            Err(err) => {
                let msg = crate::error_ui::localize_error_with_context(
                    "Failed to open attachment",
                    "打开附件失败",
                    &err,
                    self.state.locale,
                );
                self.show_toast_with_detail(msg, true, Some(err), cx);
            }
        }
    }

    pub(crate) fn perform_editor_undo_redo(
        &mut self,
        is_redo: bool,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.state.active_modal.is_some()
            || self.state.nav.is_todo()
            || !can_undo_or_redo_in_current_mode(&self.state)
        {
            return;
        }
        if matches!(
            self.state.editor_mode,
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
        ) {
            let title_focused = window
                .as_deref()
                .is_some_and(|w| self.editor_ui.title_input.read(cx).focus_handle.is_focused(w));
            let pending_title = if is_redo {
                self.state.editor_undo.peek_redo_is_title()
            } else {
                self.state.editor_undo.peek_undo_is_title()
            };
            if title_focused && pending_title {
                let applied = if is_redo {
                    self.state.editor_redo_with_target()
                } else {
                    self.state.editor_undo_with_target()
                };
                if applied.is_some() {
                    let title = self.state.editor_title.clone();
                    self.editor_ui
                        .title_input
                        .update(cx, |inp, cx| inp.set_text(title, cx));
                    self.schedule_autosave(cx);
                    cx.notify();
                }
                return;
            }
            if self.apply_md_undo_redo(is_redo, window.as_deref_mut(), cx) {
                return;
            }
            if pending_title {
                let applied = if is_redo {
                    self.state.editor_redo_with_target()
                } else {
                    self.state.editor_undo_with_target()
                };
                if applied.is_some() {
                    let title = self.state.editor_title.clone();
                    self.editor_ui
                        .title_input
                        .update(cx, |inp, cx| inp.set_text(title, cx));
                    self.schedule_autosave(cx);
                    cx.notify();
                }
            }
            return;
        }

        let target = if is_redo {
            self.state.editor_redo_with_target()
        } else {
            self.state.editor_undo_with_target()
        };
        let Some(target) = target else {
            return;
        };

        self.state.editor_markdown = rich_doc_to_markdown(&self.state.editor_doc);
        self.editor_ui.rich_selection = None;
        self.editor_ui.rich_drag_anchor = None;
        self.editor_ui.slash_menu = None;
        self.editor_ui.tag_suggest = None;
        self.editor_ui.block_menu = None;
        self.sync_popup_active_flag(cx);
        self.sync_multi_selection_flag(cx);

        let block_count = self.state.editor_doc.blocks.len();
        let prev_idx = self.editor_ui.active_block_idx;
        match target {
            UndoTarget::Title => {
                let title = self.state.editor_title.clone();
                self.editor_ui.title_input.update(cx, |inp, cx| {
                    if inp.text != title {
                        inp.set_text(title, cx);
                    }
                });
                if self.editor_ui.block_list_state.item_count() > 0 {
                    self.editor_ui.block_list_state.splice(0..1, 1);
                }
                if let Some(w) = window {
                    self.editor_ui.title_input.read(cx).focus_handle.clone().focus(w, cx);
                }
            }
            UndoTarget::Block(idx) => {
                let next_idx = idx.min(block_count.saturating_sub(1));
                self.editor_ui.active_block_idx = next_idx;
                self.editor_ui.active_table_cell = None;
                let total = self.editor_total_items();
                if self.editor_ui.block_list_state.item_count() != total {
                    self.editor_ui.block_list_state.reset(total);
                } else {
                    if prev_idx != next_idx {
                        self.splice_block_list_item(prev_idx);
                    }
                    self.splice_block_list_item(next_idx);
                }
                self.editor_ui.block_list_state.scroll_to_reveal_item(next_idx + 1);
                self.sync_block_input_to_active(cx);
                if prev_idx != next_idx {
                    self.editor_ui.block_input.update(cx, |inp, cx| {
                        let end = inp.text.len();
                        inp.set_cursor(end, cx);
                    });
                }
                if let Some(w) = window {
                    self.focus_active_editor_target(w, cx);
                }
            }
            UndoTarget::Document => {
                let title = self.state.editor_title.clone();
                self.editor_ui.title_input.update(cx, |inp, cx| {
                    if inp.text != title {
                        inp.set_text(title, cx);
                    }
                });
                let next_idx = prev_idx.min(block_count.saturating_sub(1));
                self.editor_ui.active_block_idx = next_idx;
                self.editor_ui.active_table_cell = None;
                self.editor_ui.block_list_state.reset(self.editor_total_items());
                self.editor_ui.block_list_state.scroll_to_reveal_item(next_idx + 1);
                self.sync_block_input_to_active(cx);
                if let Some(w) = window {
                    self.focus_active_editor_target(w, cx);
                }
            }
        }
        self.schedule_autosave(cx);
        cx.notify();
    }
}

/// Returns whether undo/redo shortcuts may run for the current note and mode.
pub(crate) fn can_undo_or_redo_in_current_mode(state: &AppState) -> bool {
    state.is_active_note_editable() && state.editor_mode != EditorMode::MarkdownPreview
}

/// Applies a RichText toolbar mutation and reports whether the document changed.
pub(crate) fn apply_rich_toolbar_mutation(
    state: &mut AppState,
    active_block_idx: usize,
    sel: std::ops::Range<usize>,
    action: &EditorToolbarAction,
    active_table_cell: &mut Option<(usize, usize)>,
) -> bool {
    if !state.is_active_note_editable() || state.editor_mode != EditorMode::RichText {
        return false;
    }
    let changed = apply_formatting_action(state, active_block_idx, sel, action);
    if changed {
        *active_table_cell = None;
    }
    changed
}

/// Replaces one or all matches of `query` in `state.editor_doc`.
pub(crate) fn replace_rich_text_matches(
    state: &mut AppState,
    q: &str,
    rep: &str,
    replace_all: bool,
    _active_block_idx: usize,
    _active_table_cell: Option<(usize, usize)>,
    match_idx: usize,
) -> usize {
    let old_blocks = state.editor_doc.blocks.clone();
    let old_title = state.editor_title.clone();
    let count = if replace_all {
        crate::rich_find::replace_all_matches(&mut state.editor_doc, q, rep)
    } else if crate::rich_find::replace_match_at(&mut state.editor_doc, q, match_idx, rep).is_some()
    {
        1
    } else {
        0
    };
    if count > 0 {
        let new_blocks = state.editor_doc.blocks.clone();
        state
            .editor_undo
            .push_replace_all(old_title.clone(), old_blocks, old_title, new_blocks);
        state.mark_editor_dirty();
    }
    count
}

/// Returns whether `url` uses an allowed external link scheme.
#[cfg(test)]
pub(crate) fn is_safe_external_link(url: &str) -> bool {
    crate::rich_html_write::normalize_external_url(url).is_some()
}

/// Returns whether `filename` carries an executable or script extension that should not be
/// launched directly into the OS shell on attachment preview click.
pub(crate) fn is_blocked_executable_filename(filename: &str) -> bool {
    let trimmed = filename.trim().trim_end_matches(['.', ' ']);
    let Some(ext) = std::path::Path::new(trimmed)
        .extension()
        .and_then(|s| s.to_str())
    else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "exe"
            | "msi"
            | "msp"
            | "bat"
            | "cmd"
            | "com"
            | "scr"
            | "pif"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "ps1"
            | "psm1"
            | "hta"
            | "lnk"
            | "cpl"
            | "msc"
            | "reg"
            | "jar"
            | "app"
            | "command"
            | "sh"
            | "bash"
            | "zsh"
            | "dll"
            | "ocx"
            | "inf"
            | "url"
    )
}

/// Builds a sanitized temp preview path under `base_dir`.
pub(crate) fn sanitize_temp_preview_paths(
    base_dir: &std::path::Path,
    file_id: &ObjectId,
    filename: &str,
) -> std::path::PathBuf {
    let safe_id: String = file_id
        .as_str()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_id = if safe_id.is_empty() {
        "file".to_owned()
    } else {
        safe_id
    };
    let leaf = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("attachment")
        .trim_matches(|c: char| c.is_control() || c == '\0');
    let safe_name = if leaf.is_empty() || leaf == "." || leaf == ".." {
        "attachment".to_owned()
    } else {
        leaf.replace("..", "_")
    };
    base_dir.join(safe_id).join(safe_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::{BlockAlign, InlineRun, RichBlock, RichDocument};
    use std::sync::Arc;

    #[test]
    fn characterization_editable_note_replace_and_safe_paths() {
        let mut s = AppState::with_demo_store();
        let _id = s.create_new_note(false);
        assert!(can_undo_or_redo_in_current_mode(&s));

        s.editor_doc = RichDocument {
            blocks: vec![Arc::new(RichBlock::Paragraph {
                runs: vec![InlineRun::plain("alpha beta alpha")],
                align: BlockAlign::Left,
                indent: 0,
            })],
        };
        let count = replace_rich_text_matches(&mut s, "alpha", "omega", true, 0, None, 0);
        assert_eq!(count, 2);
        assert_eq!(s.editor_doc.block(0).unwrap().plain_text(), "omega beta omega");
        assert!(is_safe_external_link("https://example.com"));
        assert!(!is_safe_external_link("notestation://note_1"));
        assert!(crate::rich_html_write::is_safe_link_url("notestation://note_1"));
    }

    #[test]
    fn sh1_eu4_eu5_readonly_locked_and_markdown_preview_reject_mutations() {
        let mut s = AppState::with_demo_store();
        let id = s.create_new_note(false);
        s.editor_doc = RichDocument {
            blocks: vec![Arc::new(RichBlock::table_from_rows(
                vec![vec!["a".into(), "b".into()]],
                Vec::new(),
            ))],
        };
        let mut cell = Some((0, 0));
        // Invalid table heading action returns false and leaves active_table_cell untouched.
        assert!(!apply_rich_toolbar_mutation(
            &mut s,
            0,
            0..0,
            &EditorToolbarAction::SetHeading(1),
            &mut cell
        ));
        assert_eq!(cell, Some((0, 0)));

        // Non-editable (trashed) note must reject undo/redo and formatting actions.
        s.selected_note_ids = vec![id.clone()];
        s.delete_selected_notes();
        s.open_note(&id);
        assert!(!can_undo_or_redo_in_current_mode(&s));
        assert!(!apply_rich_toolbar_mutation(
            &mut s,
            0,
            0..0,
            &EditorToolbarAction::ToggleBold,
            &mut cell
        ));

        // MarkdownPreview mode must reject Undo/Redo and RichText formatting mutations.
        let id2 = s.create_new_note(false);
        s.open_note(&id2);
        s.editor_mode = EditorMode::MarkdownPreview;
        assert!(!can_undo_or_redo_in_current_mode(&s));
        assert!(!apply_rich_toolbar_mutation(
            &mut s,
            0,
            0..0,
            &EditorToolbarAction::ToggleBold,
            &mut cell
        ));
    }

    #[test]
    fn sh10_replace_rich_text_handles_checklist_blockquote_code_cross_run_and_match_idx() {
        let mut s = AppState::with_demo_store();
        let _id = s.create_new_note(false);
        let mut r1 = InlineRun::plain("foo");
        r1.style.bold = true;
        let r2 = InlineRun::plain("bar foobar");
        s.editor_doc = RichDocument {
            blocks: vec![
                Arc::new(RichBlock::Paragraph {
                    runs: vec![r1, r2],
                    align: BlockAlign::Left,
                    indent: 0,
                }),
                Arc::new(RichBlock::ChecklistItem {
                    checked: false,
                    text: "todo foobar".into(),
                }),
                Arc::new(RichBlock::Blockquote {
                    text: "quote foobar".into(),
                }),
                Arc::new(RichBlock::CodeBlock {
                    language: "rust".into(),
                    code: "let x = foobar;".into(),
                }),
            ],
        };

        // Single replace targeting match_idx = 2 (the checklist item) must replace THAT occurrence.
        let n_single = replace_rich_text_matches(&mut s, "foobar", "baz", false, 0, None, 2);
        assert_eq!(n_single, 1);
        assert_eq!(s.editor_doc.block(1).unwrap().plain_text(), "todo baz");

        // Replace All must also cover cross-run paragraph, blockquote, and code block.
        let n_all = replace_rich_text_matches(&mut s, "foobar", "qux", true, 0, None, 0);
        assert_eq!(n_all, 4);
        assert_eq!(s.editor_doc.block(0).unwrap().plain_text(), "qux qux");
        assert_eq!(s.editor_doc.block(2).unwrap().plain_text(), "quote qux");
        assert_eq!(s.editor_doc.block(3).unwrap().plain_text(), "let x = qux;");
    }

    #[test]
    fn eu2_unsafe_external_link_schemes_are_rejected() {
        assert!(!is_safe_external_link("file:///etc/passwd"));
        assert!(!is_safe_external_link("javascript:alert(1)"));
        assert!(!is_safe_external_link("smb://nas/share/cmd"));
    }

    #[test]
    fn sh13_temp_preview_path_sanitizes_traversal_and_separators() {
        let base = std::path::Path::new("/tmp/ds-note-preview");
        let p1 = sanitize_temp_preview_paths(base, &ObjectId::from("../evil"), "../../etc/passwd");
        assert!(p1.starts_with(base));
        assert!(!p1.to_string_lossy().contains(".."));

        let p2 = sanitize_temp_preview_paths(base, &ObjectId::from("f1"), "/abs/path/secret.txt");
        assert!(p2.starts_with(base));
        assert_eq!(p2.file_name().and_then(|s| s.to_str()), Some("secret.txt"));
    }

    #[test]
    fn external_links_reject_notestation_and_control_chars() {
        assert!(is_safe_external_link("https://example.com/path"));
        assert!(is_safe_external_link("http://192.168.1.2:5000"));
        assert!(is_safe_external_link("mailto:alice@example.com"));
        assert!(!is_safe_external_link("notestation:///"));
        assert!(!is_safe_external_link("https://example.com\r\nHost: evil"));
        assert!(!is_safe_external_link("http://"));
        assert!(!is_safe_external_link("mailto:   "));
    }

    #[test]
    fn blocked_executable_attachments_reject_dangerous_extensions() {
        assert!(is_blocked_executable_filename("payload.exe"));
        assert!(is_blocked_executable_filename("run.BAT"));
        assert!(is_blocked_executable_filename("script.ps1 "));
        assert!(is_blocked_executable_filename("shortcut.lnk."));
        assert!(is_blocked_executable_filename("install.sh"));
        assert!(!is_blocked_executable_filename("report.pdf"));
        assert!(!is_blocked_executable_filename("photo.png"));
        assert!(!is_blocked_executable_filename("notes.txt"));
    }
}
