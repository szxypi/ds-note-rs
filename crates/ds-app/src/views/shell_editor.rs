//! Editor mode switching, font settings sync, block merge/removal, and Markdown toolbar helpers.

use crate::i18n_ui::UiLocaleExt;
use crate::rich_input_rules::{
    BlockConvertKind, filter_slash_commands, filter_tag_suggestions, resolve_slash_command_kind,
};
use crate::rich_model::{BlockAlign, InlineRun, RichBlock};
use crate::rich_ops::sync_runs_with_plain_edit;
use crate::rich_selection::RichBlockSelection;
use crate::rich_table::{TableAction, TableTabTarget, step_table_tab, table_to_markdown};
use crate::shortcuts::{
    CycleEditorMode, FormatBlockquote, FormatBold, FormatBulletList, FormatChecklist,
    FormatCodeBlock, FormatHighlight, FormatInlineCode, FormatItalic, FormatLink,
    FormatOrderedList, FormatStrikethrough, FormatTable, FormatUnderline, Heading0, Heading1,
    Heading2, Heading3, InsertHorizontalRule,
};
use crate::state::EditorMode;
use crate::views::editor::is_blank_point;
use crate::views::editor_blocks::{load_block_input, set_block_font};
use crate::views::editor_fmt_actions::{apply_formatting_action, apply_markdown_toolbar_edit};
use crate::views::editor_popups::BlockMenuAction;
use crate::views::editor_toolbar::{EditorMenu, EditorToolbarAction};
use crate::views::shell::DsNoteShell;
use gpui::{
    Context, Div, InteractiveElement, ListOffset, MouseButton, MouseMoveEvent, Pixels, Point,
    Stateful, WeakEntity, Window, point, px,
};
use std::sync::Arc;
use std::time::Duration;

/// Horizontal padding inside the Markdown edit and preview scroll panes.
const PREVIEW_PAD_X: f32 = 24.0;

impl DsNoteShell {
    /// Returns `true` while any active editor field is mid-IME composition.
    pub(crate) fn is_editor_composing(&self, cx: &gpui::App) -> bool {
        self.editor_ui.title_input.read(cx).marked_range.is_some()
            || self.editor_ui.block_input.read(cx).marked_range.is_some()
            || self.editor_ui.md_input.read(cx).marked_range.is_some()
    }

    /// Returns `true` while any To-Do detail field is mid-IME composition.
    pub(crate) fn is_todo_composing(&self, cx: &gpui::App) -> bool {
        self.todo_ui.title_edit_input.read(cx).marked_range.is_some()
            || self.todo_ui.comment_input.read(cx).marked_range.is_some()
    }

    /// Requests focus on the editable body input at the start of the next render.
    pub(crate) fn focus_editor_body_on_next_render(&mut self) {
        match self.state.editor_mode {
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit => {
                self.editor_ui.pending_focus_md_input = true;
            }
            EditorMode::RichText => {
                self.editor_ui.pending_focus_block_input = true;
            }
            EditorMode::MarkdownPreview => {}
        }
    }

    pub(crate) fn sync_editor_inputs_to_active_note(&mut self, cx: &mut Context<Self>) {
        self.md_preview_debounce_task = None;
        let title = self.state.editor_title.clone();
        let md = self.state.editor_markdown.clone();
        let read_only = !self.state.is_active_note_editable();
        let focus_mode = self.state.settings.md_focus_mode;
        let auto_pair = self.state.settings.md_auto_pair;
        self.editor_ui.title_input.update(cx, |inp, cx| {
            inp.read_only = read_only;
            inp.set_soft_wrap(true);
            inp.set_text(title, cx);
        });
        self.editor_ui.md_input.update(cx, |inp, cx| {
            inp.read_only = read_only;
            inp.set_focus_mode(focus_mode, cx);
            inp.set_auto_pair(auto_pair, cx);
            inp.set_text(md, cx);
        });
        self.editor_ui.active_block_idx = 0;
        self.editor_ui.active_table_cell = None;
        self.editor_ui.rich_selection = None;
        self.editor_ui.rich_drag_anchor = None;
        self.editor_ui.slash_menu = None;
        self.editor_ui.tag_suggest = None;
        self.editor_ui.block_menu = None;
        self.sync_popup_active_flag(cx);
        self.sync_multi_selection_flag(cx);
        self.editor_ui.menu = None;
        self.editor_ui.unlock_error = None;
        self.editor_ui.unlock_show_password = false;
        self.editor_ui.unlock_input.update(cx, |inp, cx| {
            inp.clear(cx);
            inp.set_masked(true, cx);
        });
        self.editor_ui.block_list.forget_other_notes(None);
        self.sync_block_list();
        let open_id = self
            .state
            .active_note
            .as_ref()
            .filter(|n| !n.encrypt || self.state.unlocked_notes.contains_key(&n.object_id))
            .map(|n| &n.object_id);
        self.editor_ui.md_preview_list.forget_other_notes(open_id);
        self.editor_ui.md_split_preview_list.forget_other_notes(open_id);
        self.sync_editor_font_settings(cx);
        self.sync_block_input_to_active(cx);
        if self.state.find_in_note_open && !self.state.find_in_note_query.trim().is_empty() {
            self.focus_current_find_match(cx);
        } else {
            self.clear_find_highlights(cx);
        }
        // Zen renders no inputs: a note switch must not leave the focus on one.
        if self.state.is_zen() && !self.state.find_in_note_open && self.state.active_modal.is_none() {
            self.editor_ui.pending_focus_shell = true;
        }
        let active_id = self.state.active_note.as_ref().map(|n| n.object_id.clone());
        self.pdf_cache.sync_active_note(active_id.as_ref());
        self.maybe_hydrate_active_encrypted_attachments(cx);
        self.prefetch_active_note_pdf_previews(cx);
    }

    pub(crate) fn sync_block_input_to_active(&mut self, cx: &mut Context<Self>) {
        let idx = self.editor_ui.active_block_idx;
        let cell = self.editor_ui.active_table_cell;
        let base_sz = f32::from(self.state.settings.font_size.clamp(12, 32));
        let ff = self.state.settings.editor_font_family.clone();
        let Some(block) = self.state.editor_doc.block(idx) else {
            self.editor_ui.block_input.update(cx, |inp, cx| {
                inp.read_only = true;
                inp.clear(cx);
            });
            return;
        };
        let read_only = !self.state.is_active_note_editable()
            || self.state.editor_mode != EditorMode::RichText;
        self.editor_ui.block_input.update(cx, |inp, cx| {
            inp.read_only = read_only;
            load_block_input(inp, block, cell, base_sz, ff, cx);
        });
    }

    pub(crate) fn finish_block_merge(
        &mut self,
        target_idx: usize,
        join_off: usize,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.editor_ui.active_block_idx = target_idx;
        self.editor_ui.active_table_cell = None;
        self.editor_ui.rich_selection = None;
        self.editor_ui.rich_drag_anchor = None;
        self.editor_ui.slash_menu = None;
        self.editor_ui.tag_suggest = None;
        self.editor_ui.block_menu = None;
        self.sync_popup_active_flag(cx);
        self.sync_multi_selection_flag(cx);
        self.sync_block_list();
        self.editor_ui.block_list.reveal_block(target_idx);
        self.sync_block_input_to_active(cx);
        self.editor_ui
            .block_input
            .update(cx, |inp, cx| inp.set_cursor(join_off, cx));
        if let Some(w) = window {
            self.focus_active_editor_target(w, cx);
        }
        self.schedule_autosave(cx);
        cx.notify();
    }

    pub(crate) fn remove_active_editor_block(
        &mut self,
        idx: usize,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.state.remove_editor_block(idx) {
            let next_idx = idx.min(self.state.editor_doc.blocks.len().saturating_sub(1));
            self.editor_ui.active_block_idx = next_idx;
            self.editor_ui.active_table_cell = None;
            self.editor_ui.rich_selection = None;
            self.editor_ui.rich_drag_anchor = None;
            self.editor_ui.slash_menu = None;
            self.editor_ui.tag_suggest = None;
            self.editor_ui.block_menu = None;
            self.sync_popup_active_flag(cx);
            self.sync_multi_selection_flag(cx);
            self.sync_block_list();
            self.editor_ui.block_list.reveal_block(next_idx);
            self.sync_block_input_to_active(cx);
            if let Some(w) = window {
                self.focus_active_editor_target(w, cx);
            }
            self.schedule_autosave(cx);
            cx.notify();
        }
    }

    pub(crate) fn focus_active_editor_target(&self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.state.editor_mode,
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
        ) {
            self.editor_ui
                .md_input
                .read(cx)
                .focus_handle
                .clone()
                .focus(window, cx);
            return;
        }
        let idx = self.editor_ui.active_block_idx;
        let is_nontext = self.editor_ui.active_table_cell.is_none()
            && self.state.editor_doc.block(idx).is_some_and(|b| {
                matches!(
                    b,
                    RichBlock::HorizontalRule
                        | RichBlock::InlineImage { .. }
                        | RichBlock::InlinePdf { .. }
                        | RichBlock::Table { .. }
                )
            });
        if is_nontext {
            self.editor_ui.body_focus.focus(window, cx);
        } else {
            self.editor_ui
                .block_input
                .read(cx)
                .focus_handle
                .clone()
                .focus(window, cx);
        }
    }

    pub(crate) fn clear_block_quick_edit_state(&mut self, cx: &mut Context<Self>) -> bool {
        let active_idx = self.editor_ui.active_block_idx;
        let had_pending = std::mem::take(&mut self.editor_ui.pending_focus_block_input);
        let had_cell = self.editor_ui.active_table_cell.take().is_some();
        let had_sel = self.editor_ui.rich_selection.take().is_some();
        let had_drag = self.editor_ui.rich_drag_anchor.take().is_some();
        let had_popups = self.editor_ui.slash_menu.take().is_some()
            | self.editor_ui.tag_suggest.take().is_some()
            | self.editor_ui.block_menu.take().is_some();
        self.sync_popup_active_flag(cx);
        self.sync_multi_selection_flag(cx);

        let (input_changed, had_marked) = self.editor_ui.block_input.update(cx, |inp, cx| {
            inp.stop_selecting();
            inp.pending_click_pos = None;
            inp.last_bounds = None;
            let had_marked = inp.marked_range.take().is_some();
            if had_marked {
                inp.bump_rev();
            }
            let sel_changed = !inp.selected_range.is_empty() || inp.selection_reversed;
            if sel_changed {
                let cur = inp.cursor_offset();
                inp.selected_range = cur..cur;
                inp.selection_reversed = false;
            }
            let changed = had_marked || sel_changed;
            if changed {
                cx.notify();
            }
            (changed, had_marked)
        });
        if had_marked {
            self.sync_block_input_to_active(cx);
        }
        let changed =
            had_pending || had_cell || had_sel || had_drag || had_popups || input_changed;
        if changed {
            if self.state.editor_mode == EditorMode::RichText {
                self.splice_block_list_item(active_idx);
            }
            cx.notify();
        }
        changed
    }

    /// Returns `true` when `x` lies in the blank area beside the rich editor's text.
    pub(crate) fn is_beside_rich_text(&self, x: Pixels) -> bool {
        crate::views::editor::is_beside_text(
            x,
            self.editor_ui.block_list_state.viewport_bounds(),
            self.theme.reading_width(self.state.settings.font_size),
        )
    }

    /// Ends the edit when the button is released where it went down in a block's gutter.
    ///
    /// Pressing there still activates the block, so a drag can select several blocks.
    pub(crate) fn finish_gutter_press(
        &mut self,
        released_at: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const CLICK_SLOP: f32 = 4.0;
        if let Some(pressed_at) = self.editor_ui.gutter_press.take()
            && self.editor_ui.rich_selection.is_none()
            && (released_at.x - pressed_at.x).abs() <= px(CLICK_SLOP)
            && (released_at.y - pressed_at.y).abs() <= px(CLICK_SLOP)
        {
            self.cancel_block_quick_edit(Some(window), cx);
        }
    }

    pub(crate) fn cancel_block_quick_edit(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let block_fh = self.editor_ui.block_input.read(cx).focus_handle.clone();
        let block_focused = window.as_deref().is_some_and(|w| block_fh.is_focused(w));
        let body_focused = self.state.editor_mode == EditorMode::RichText
            && window
                .as_deref()
                .is_some_and(|w| self.editor_ui.body_focus.is_focused(w));
        let had_focus = block_focused || body_focused;
        if had_focus && let Some(w) = window {
            if self.editor_ui.block_input.read(cx).marked_range.is_some() {
                w.notify_text_input_changed(&block_fh);
            }
            self.focus_handle.focus(w, cx);
        }
        let had_state = self.clear_block_quick_edit_state(cx);
        if had_focus && !had_state {
            if self.state.editor_mode == EditorMode::RichText {
                self.splice_block_list_item(self.editor_ui.active_block_idx);
            }
            cx.notify();
        }
        had_focus || had_state
    }

    pub(crate) fn delete_active_rich_selection(
        &mut self,
        cut: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.state.is_active_note_editable() || self.state.editor_mode != EditorMode::RichText {
            return false;
        }
        let Some(sel) = self
            .editor_ui
            .rich_selection
            .clone()
            .filter(RichBlockSelection::is_multi_block)
        else {
            return false;
        };
        if cut {
            let text = sel.extract_text(&self.state.editor_doc);
            if !text.is_empty() {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                self.show_toast(
                    self.state.locale.pick("Cut to clipboard", "已剪切到剪贴板"),
                    false,
                    cx,
                );
            }
        }
        let Some((next_idx, next_cursor)) = self.state.delete_rich_selection(&sel) else {
            return false;
        };
        self.editor_ui.active_block_idx = next_idx;
        self.editor_ui.active_table_cell = None;
        self.editor_ui.rich_selection = None;
        self.editor_ui.rich_drag_anchor = None;
        self.editor_ui.slash_menu = None;
        self.editor_ui.tag_suggest = None;
        self.editor_ui.block_menu = None;
        self.sync_popup_active_flag(cx);
        self.sync_multi_selection_flag(cx);
        self.sync_block_list();
        self.editor_ui.block_list.reveal_block(next_idx);
        self.sync_block_input_to_active(cx);
        self.editor_ui
            .block_input
            .update(cx, |inp, cx| inp.set_cursor(next_cursor, cx));
        if let Some(w) = window {
            self.focus_active_editor_target(w, cx);
        }
        self.schedule_autosave(cx);
        cx.notify();
        true
    }

    pub(crate) fn sync_editor_font_settings(&mut self, cx: &mut Context<Self>) {
        let base_sz = f32::from(self.state.settings.font_size.clamp(12, 32));
        let ff = self.state.settings.editor_font_family.clone();
        self.editor_ui.md_input.update(cx, |inp, cx| {
            inp.set_font_size(base_sz, cx);
            inp.set_font_family(ff.clone(), cx);
        });
        let idx = self.editor_ui.active_block_idx;
        if let Some(block) = self.state.editor_doc.block(idx) {
            self.editor_ui.block_input.update(cx, |inp, cx| {
                set_block_font(inp, block, base_sz, ff, cx);
            });
        }
        self.editor_ui.remeasure_blocks();
    }

    pub(crate) fn set_editor_mode(&mut self, mode: EditorMode, cx: &mut Context<Self>) {
        self.editor_ui.menu = None;
        self.editor_ui.rich_selection = None;
        self.editor_ui.rich_drag_anchor = None;
        self.editor_ui.slash_menu = None;
        self.editor_ui.tag_suggest = None;
        self.editor_ui.block_menu = None;
        self.sync_popup_active_flag(cx);
        self.sync_multi_selection_flag(cx);
        self.md_preview_debounce_task = None;
        if self.state.is_zen() {
            self.exit_zen(cx);
        }
        if self.state.editor_mode == mode {
            self.state.flush_markdown_to_doc();
            cx.notify();
            return;
        }
        let was_rich = self.state.editor_mode == EditorMode::RichText;
        self.state.set_editor_mode(mode);
        self.finish_editor_mode_change(was_rich, cx);
    }

    /// Brings the inputs, block list and find highlights in line with a new editor mode.
    fn finish_editor_mode_change(&mut self, was_rich: bool, cx: &mut Context<Self>) {
        if was_rich {
            let md = self.state.editor_markdown.clone();
            self.editor_ui.md_input.update(cx, |inp, cx| inp.set_text(md, cx));
        } else if self.state.editor_mode == EditorMode::RichText {
            self.editor_ui.active_block_idx = 0;
            self.editor_ui.active_table_cell = None;
            self.editor_ui.block_list.forget_other_notes(None);
            self.sync_block_list();
            self.sync_block_input_to_active(cx);
        }
        self.sync_editor_font_settings(cx);
        self.sync_block_input_to_active(cx);
        if self.state.find_in_note_open && !self.state.find_in_note_query.trim().is_empty() {
            self.focus_current_find_match(cx);
        } else {
            self.clear_find_highlights(cx);
        }
        cx.notify();
    }

    pub(crate) fn clear_rich_selection(&mut self, cx: &mut Context<Self>) {
        if self.editor_ui.rich_selection.take().is_some() {
            self.sync_multi_selection_flag(cx);
            cx.notify();
        }
    }

    pub(crate) fn select_all_rich_blocks(&mut self, cx: &mut Context<Self>) {
        let count = self.state.editor_doc.blocks.len();
        if count == 0 {
            return;
        }
        if count == 1 {
            self.editor_ui.rich_selection = None;
            self.sync_multi_selection_flag(cx);
            self.editor_ui.block_input.update(cx, |inp, cx| {
                let end = inp.text.len();
                inp.set_selection_range(0..end, false, cx);
            });
            return;
        }
        let next = RichBlockSelection::all(count);
        if self.editor_ui.rich_selection != next {
            self.editor_ui.rich_selection = next;
            self.sync_multi_selection_flag(cx);
            self.editor_ui.block_input.update(cx, |inp, cx| {
                let end = inp.text.len();
                inp.set_selection_range(0..end, false, cx);
            });
            cx.notify();
        }
    }

    pub(crate) fn extend_rich_selection_to_block(
        &mut self,
        head_block: usize,
        cx: &mut Context<Self>,
    ) {
        let blocks_len = self.state.editor_doc.blocks.len();
        if blocks_len == 0 {
            return;
        }
        let head_block = head_block.min(blocks_len - 1);
        let anchor_block = self
            .editor_ui
            .rich_drag_anchor
            .or_else(|| self.editor_ui.rich_selection.as_ref().map(|s| s.anchor_block))
            .unwrap_or(self.editor_ui.active_block_idx)
            .min(blocks_len - 1);
        if head_block == anchor_block {
            self.clear_rich_selection(cx);
            return;
        }
        let existing_byte = self
            .editor_ui
            .rich_selection
            .as_ref()
            .filter(|s| s.anchor_block == anchor_block)
            .and_then(|s| s.anchor_byte);
        let anchor_byte = existing_byte.or_else(|| {
            if self.editor_ui.active_block_idx == anchor_block {
                let inp = self.editor_ui.block_input.read(cx);
                if inp.pending_click_pos.is_none() {
                    let sel = inp.clamped_selected_range();
                    Some(if inp.selection_reversed { sel.end } else { sel.start })
                } else {
                    None
                }
            } else {
                None
            }
        });
        let next = Some(RichBlockSelection {
            anchor_block,
            anchor_byte,
            head_block,
        });
        if self.editor_ui.rich_selection != next {
            self.editor_ui.rich_selection = next;
            self.sync_multi_selection_flag(cx);
            if self.editor_ui.active_block_idx == anchor_block {
                self.editor_ui.block_input.update(cx, |inp, cx| {
                    let len = inp.text.len();
                    match anchor_byte {
                        Some(b) if head_block > anchor_block => {
                            inp.set_selection_range(b..len, false, cx);
                        }
                        Some(b) if head_block < anchor_block => {
                            inp.set_selection_range(0..b, true, cx);
                        }
                        _ => inp.set_selection_range(0..len, false, cx),
                    }
                });
            }
            cx.notify();
        }
    }

    pub(crate) fn step_rich_selection_vertical(&mut self, delta: isize, cx: &mut Context<Self>) {
        let blocks_len = self.state.editor_doc.blocks.len();
        if blocks_len == 0 {
            return;
        }
        if self.editor_ui.rich_drag_anchor.is_none() {
            self.editor_ui.rich_drag_anchor = Some(self.editor_ui.active_block_idx);
        }
        let base = self
            .editor_ui
            .rich_selection
            .as_ref()
            .map_or(self.editor_ui.active_block_idx, |s| s.head_block);
        let next = (base as isize + delta).clamp(0, blocks_len.saturating_sub(1) as isize) as usize;
        self.extend_rich_selection_to_block(next, cx);
        if self.state.editor_mode == EditorMode::RichText {
            self.editor_ui.block_list.reveal_block(next);
        }
    }

    fn hit_test_rich_block_at_y(&self, y: Pixels) -> Option<(usize, bool)> {
        let blocks_len = self.state.editor_doc.blocks.len();
        if blocks_len == 0 {
            return None;
        }
        let list = &self.editor_ui.block_list_state;
        let viewport = list.viewport_bounds();
        if viewport.size.height <= px(0.0) {
            return None;
        }
        let edge = px(28.0);
        let mut did_scroll = false;
        if y < viewport.top() + edge {
            let dist = ((y - (viewport.top() + edge)) * 0.45).max(px(-36.0));
            list.scroll_by(dist);
            did_scroll = true;
        } else if y > viewport.bottom() - edge {
            let dist = ((y - (viewport.bottom() - edge)) * 0.45).min(px(36.0));
            list.scroll_by(dist);
            did_scroll = true;
        }
        let start_item = list.logical_scroll_top().item_ix.max(1);
        let mut first_seen = None;
        let mut last_seen = None;
        for item_ix in start_item..=blocks_len {
            let Some(b) = list.bounds_for_item(item_ix) else {
                continue;
            };
            let blk_idx = item_ix - 1;
            first_seen.get_or_insert(blk_idx);
            last_seen = Some(blk_idx);
            if y <= b.bottom() {
                return Some((blk_idx, did_scroll));
            }
            if b.top() > viewport.bottom() {
                break;
            }
        }
        let edge_blk = if y < viewport.top() { first_seen } else { last_seen };
        edge_blk.map(|blk| (blk, did_scroll))
    }

    pub(crate) fn handle_root_drag_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some(anchor_idx) = self.editor_ui.rich_drag_anchor {
            if ev.pressed_button != Some(MouseButton::Left) {
                self.editor_ui.rich_drag_anchor = None;
                self.editor_ui.block_input.update(cx, |inp, _| inp.stop_selecting());
                return;
            }
            let block_bounds = self.editor_ui.block_input.read(cx).last_bounds;
            if let Some(b) = block_bounds
                && ev.position.y >= b.top()
                && ev.position.y <= b.bottom()
                && self.editor_ui.active_block_idx == anchor_idx
            {
                self.clear_rich_selection(cx);
                if ev.position.x < b.left() || ev.position.x > b.right() {
                    self.editor_ui
                        .block_input
                        .update(cx, |inp, cx| inp.update_drag_selection(ev.position, cx));
                }
                return;
            }
            if self.state.editor_mode == EditorMode::RichText
                && let Some((head, did_scroll)) = self.hit_test_rich_block_at_y(ev.position.y)
            {
                self.extend_rich_selection_to_block(head, cx);
                if did_scroll {
                    cx.notify();
                }
            }
        } else if self.editor_ui.md_input.read(cx).is_selecting {
            if ev.pressed_button != Some(MouseButton::Left) {
                self.editor_ui.md_input.update(cx, |inp, _| inp.stop_selecting());
            } else {
                self.editor_ui
                    .md_input
                    .update(cx, |inp, cx| inp.update_drag_selection(ev.position, cx));
            }
        }
    }

    pub(crate) fn sync_popup_active_flag(&mut self, cx: &mut Context<Self>) {
        let active = self.editor_ui.slash_menu.is_some() || self.editor_ui.tag_suggest.is_some();
        self.editor_ui
            .block_input
            .update(cx, |inp, _| inp.popup_active = active);
    }

    pub(crate) fn sync_multi_selection_flag(&mut self, cx: &mut Context<Self>) {
        let multi = self
            .editor_ui
            .rich_selection
            .as_ref()
            .is_some_and(RichBlockSelection::is_multi_block);
        self.editor_ui.block_input.update(cx, |inp, _| {
            if inp.multi_block_selection != multi {
                inp.multi_block_selection = multi;
            }
        });
    }

    pub(crate) fn dismiss_editor_popups(&mut self, cx: &mut Context<Self>) {
        let had = self.editor_ui.slash_menu.take().is_some()
            | self.editor_ui.tag_suggest.take().is_some()
            | self.editor_ui.block_menu.take().is_some();
        self.sync_popup_active_flag(cx);
        if had {
            cx.notify();
        }
    }

    pub(crate) fn workspace_tag_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.state.tags.iter().map(|t| t.title.clone()).collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    pub(crate) fn step_popup_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.editor_ui.slash_menu {
            let count = filter_slash_commands(&menu.query).len();
            if count > 0 {
                menu.selected = (menu.selected as isize + delta).rem_euclid(count as isize) as usize;
                cx.notify();
            }
        } else if self.editor_ui.tag_suggest.is_some() {
            let all = self.workspace_tag_names();
            if let Some(tag_menu) = &mut self.editor_ui.tag_suggest {
                let mut count = filter_tag_suggestions(&all, &tag_menu.query, 8).len();
                let trimmed = tag_menu.query.trim();
                if !trimmed.is_empty() && !all.iter().any(|t| t == trimmed) {
                    count += 1;
                }
                if count > 0 {
                    tag_menu.selected =
                        (tag_menu.selected as isize + delta).rem_euclid(count as isize) as usize;
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn confirm_active_popup(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = &self.editor_ui.slash_menu {
            let items = filter_slash_commands(&menu.query);
            if let Some(item) = items.get(menu.selected % items.len().max(1)) {
                let kind = resolve_slash_command_kind(item, &menu.query);
                self.apply_slash_command(kind, cx);
            }
        } else if let Some(tag_menu) = &self.editor_ui.tag_suggest {
            let all = self.workspace_tag_names();
            let mut matches: Vec<String> = filter_tag_suggestions(&all, &tag_menu.query, 8)
                .into_iter()
                .map(str::to_owned)
                .collect();
            let trimmed = tag_menu.query.trim();
            if !trimmed.is_empty() && !matches.iter().any(|t| t == trimmed) {
                matches.push(trimmed.to_owned());
            }
            if !matches.is_empty() {
                let picked = matches[tag_menu.selected % matches.len()].clone();
                self.apply_tag_suggestion(picked, cx);
            }
        }
    }

    pub(crate) fn apply_slash_command(
        &mut self,
        kind: BlockConvertKind,
        cx: &mut Context<Self>,
    ) {
        let idx = self
            .editor_ui
            .slash_menu
            .take()
            .map_or(self.editor_ui.active_block_idx, |m| m.block_idx);
        self.editor_ui.tag_suggest = None;
        self.editor_ui.block_menu = None;
        self.sync_popup_active_flag(cx);
        let table_cell = match &kind {
            BlockConvertKind::Table { .. } => Some((0, 0)),
            BlockConvertKind::TableWithHeaders(_) => Some((1, 0)),
            _ => None,
        };
        if let Some((next_idx, cur)) = self.state.convert_editor_block(idx, kind, Some(String::new())) {
            self.editor_ui.active_block_idx = next_idx;
            self.editor_ui.active_table_cell = table_cell;
            self.sync_block_list();
            self.editor_ui.block_list.reveal_block(next_idx);
            self.sync_block_input_to_active(cx);
            self.editor_ui
                .block_input
                .update(cx, |inp, cx| inp.set_cursor(cur, cx));
            if table_cell.is_some() {
                self.editor_ui.pending_focus_block_input = true;
            }
            self.schedule_autosave(cx);
            cx.notify();
        }
    }

    pub(crate) fn apply_tag_suggestion(&mut self, tag: String, cx: &mut Context<Self>) {
        let Some(tag_state) = self.editor_ui.tag_suggest.take() else {
            return;
        };
        self.editor_ui.slash_menu = None;
        self.editor_ui.block_menu = None;
        self.sync_popup_active_flag(cx);
        let idx = tag_state.block_idx;
        if !should_offer_inline_tag_for_block(self.state.editor_doc.block(idx)) {
            return;
        }
        let mut next_text = self
            .state
            .editor_doc
            .block(idx)
            .map(RichBlock::plain_text)
            .unwrap_or_default();
        let next_cursor = replace_inline_tag_in_text(
            &mut next_text,
            tag_state.hash_offset,
            tag_state.query.len(),
            &tag,
        );
        let mut updated_runs: Option<Arc<Vec<InlineRun>>> = None;
        if self.state.mutate_editor_block(idx, |blk| match blk {
            RichBlock::Paragraph { runs, .. }
            | RichBlock::Heading { runs, .. }
            | RichBlock::BulletItem { runs, .. }
            | RichBlock::OrderedItem { runs, .. } => {
                sync_runs_with_plain_edit(runs, &next_text);
                updated_runs = Some(Arc::new(runs.clone()));
            }
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                *text = next_text.clone();
            }
            _ => {}
        }) {
            self.editor_ui.active_block_idx = idx;
            self.editor_ui.active_table_cell = None;
            self.editor_ui.block_input.update(cx, |inp, cx| {
                inp.set_text_and_runs(next_text, updated_runs, cx);
                inp.set_cursor(next_cursor, cx);
            });
            self.splice_block_list_item(idx);
            self.schedule_autosave(cx);
        }
        self.state.add_tag_to_active_note(&tag);
        if self.editor_ui.block_list_state.item_count() > 0 {
            self.editor_ui.block_list_state.splice(0..1, 1);
        }
        self.show_toast(format!("#{tag}"), false, cx);
    }

    pub(crate) fn handle_block_menu_action(
        &mut self,
        idx: usize,
        action: BlockMenuAction,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_editor_popups(cx);
        match action {
            BlockMenuAction::Convert(kind) => {
                let table_cell = match &kind {
                    BlockConvertKind::Table { .. } => Some((0, 0)),
                    BlockConvertKind::TableWithHeaders(_) => Some((1, 0)),
                    _ => None,
                };
                if let Some((next_idx, cur)) = self.state.convert_editor_block(idx, kind, None) {
                    self.editor_ui.active_block_idx = next_idx;
                    self.editor_ui.active_table_cell = table_cell;
                    self.sync_block_list();
                    self.editor_ui.block_list.reveal_block(next_idx);
                    self.sync_block_input_to_active(cx);
                    self.editor_ui
                        .block_input
                        .update(cx, |inp, cx| inp.set_cursor(cur, cx));
                    if table_cell.is_some() {
                        self.editor_ui.pending_focus_block_input = true;
                    }
                    self.schedule_autosave(cx);
                    cx.notify();
                }
            }
            BlockMenuAction::MoveUp | BlockMenuAction::MoveDown => {
                let delta = if matches!(action, BlockMenuAction::MoveUp) { -1 } else { 1 };
                if let Some(next_idx) = self.state.move_editor_block(idx, delta) {
                    self.editor_ui.active_block_idx = next_idx;
                    self.editor_ui.active_table_cell = None;
                    self.sync_block_list();
                    self.editor_ui.block_list.reveal_block(next_idx);
                    self.sync_block_input_to_active(cx);
                    self.schedule_autosave(cx);
                    cx.notify();
                }
            }
            BlockMenuAction::Duplicate => {
                if let Some(next_idx) = self.state.duplicate_editor_block(idx) {
                    self.editor_ui.active_block_idx = next_idx;
                    self.editor_ui.active_table_cell = None;
                    self.sync_block_list();
                    self.editor_ui.block_list.reveal_block(next_idx);
                    self.sync_block_input_to_active(cx);
                    self.schedule_autosave(cx);
                    cx.notify();
                }
            }
            BlockMenuAction::InsertBelow => {
                let next_idx = self.state.insert_editor_block(
                    idx + 1,
                    RichBlock::Paragraph {
                        runs: vec![InlineRun::plain("")],
                        align: BlockAlign::Left,
                        indent: 0,
                    },
                );
                self.editor_ui.active_block_idx = next_idx;
                self.editor_ui.active_table_cell = None;
                self.sync_block_list();
                self.editor_ui.block_list.reveal_block(next_idx);
                self.sync_block_input_to_active(cx);
                self.schedule_autosave(cx);
                cx.notify();
            }
            BlockMenuAction::CopyText => {
                if let Some(txt) = self
                    .state
                    .editor_doc
                    .block(idx)
                    .map(RichBlock::plain_text)
                    .filter(|s| !s.is_empty())
                {
                    self.copy_text_with_toast(txt, cx);
                }
            }
            BlockMenuAction::Delete => self.remove_active_editor_block(idx, None, cx),
        }
    }

    pub(crate) fn insert_sized_table(
        &mut self,
        rows: usize,
        cols: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.state.is_active_note_editable()
            || self.state.editor_mode == EditorMode::MarkdownPreview
        {
            return;
        }
        if matches!(
            self.state.editor_mode,
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
        ) {
            if self.apply_markdown_toolbar_action(
                &EditorToolbarAction::InsertTableSized { rows, cols },
                cx,
            ) {
                self.editor_ui.pending_focus_md_input = true;
                cx.notify();
            }
            return;
        }
        self.dismiss_editor_popups(cx);
        let idx = self.editor_ui.active_block_idx;
        let reuse_empty_para = matches!(
            self.state.editor_doc.block(idx),
            Some(RichBlock::Paragraph { runs, .. }) if runs.iter().all(|r| r.text.trim().is_empty())
        );
        let target_idx = if reuse_empty_para {
            if let Some((next_idx, _)) = self
                .state
                .convert_editor_block(idx, BlockConvertKind::Table { rows, cols }, None)
            {
                next_idx
            } else {
                return;
            }
        } else {
            let at = (idx + 1).min(self.state.editor_doc.blocks.len());
            self.state
                .insert_editor_block(at, RichBlock::new_table(rows, cols))
        };
        self.editor_ui.active_block_idx = target_idx;
        self.editor_ui.active_table_cell = Some((0, 0));
        self.editor_ui.rich_selection = None;
        self.sync_block_list();
        self.editor_ui.block_list.reveal_block(target_idx);
        self.sync_block_input_to_active(cx);
        self.editor_ui.pending_focus_block_input = true;
        self.schedule_autosave(cx);
        cx.notify();
    }

    pub(crate) fn focus_table_cell(
        &mut self,
        idx: usize,
        cell: (usize, usize),
        select_all: bool,
        cx: &mut Context<Self>,
    ) {
        self.editor_ui.active_block_idx = idx;
        self.editor_ui.active_table_cell = Some(cell);
        self.editor_ui.rich_selection = None;
        self.splice_block_list_item(idx);
        self.sync_block_input_to_active(cx);
        self.editor_ui.block_input.update(cx, |inp, cx| {
            let len = inp.text.len();
            if select_all && len > 0 {
                inp.set_selection_range(0..len, false, cx);
            } else {
                inp.set_cursor(len, cx);
            }
        });
        self.editor_ui.pending_focus_block_input = true;
        cx.notify();
    }

    pub(crate) fn handle_table_action(
        &mut self,
        idx: usize,
        action: TableAction,
        cx: &mut Context<Self>,
    ) {
        if !self.state.is_active_note_editable() || self.state.editor_mode != EditorMode::RichText {
            return;
        }
        match action {
            TableAction::CopyAsMarkdown => {
                if let Some(RichBlock::Table { rows, alignments }) = self.state.editor_doc.block(idx)
                {
                    let md = table_to_markdown(rows, alignments);
                    self.copy_text_with_toast(md, cx);
                }
            }
            TableAction::InsertParagraphBelow => {
                let next_idx = self.state.insert_editor_block(
                    idx + 1,
                    RichBlock::Paragraph {
                        runs: vec![InlineRun::plain("")],
                        align: BlockAlign::Left,
                        indent: 0,
                    },
                );
                self.editor_ui.active_block_idx = next_idx;
                self.editor_ui.active_table_cell = None;
                self.sync_block_list();
                self.editor_ui.block_list.reveal_block(next_idx);
                self.sync_block_input_to_active(cx);
                self.editor_ui.pending_focus_block_input = true;
                self.schedule_autosave(cx);
                cx.notify();
            }
            TableAction::DeleteTable => {
                self.remove_active_editor_block(idx, None, cx);
                self.editor_ui.pending_focus_block_input = true;
                cx.notify();
            }
            other => {
                let cur_cell = (self.editor_ui.active_block_idx == idx)
                    .then_some(self.editor_ui.active_table_cell)
                    .flatten();
                if let Some(next_cell) = self.state.apply_table_action(idx, &other, cur_cell) {
                    self.editor_ui.active_block_idx = idx;
                    self.editor_ui.active_table_cell = next_cell;
                    self.splice_block_list_item(idx);
                    self.sync_block_input_to_active(cx);
                    self.editor_ui.pending_focus_block_input = true;
                    self.schedule_autosave(cx);
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn handle_table_tab(&mut self, backward: bool, cx: &mut Context<Self>) {
        let idx = self.editor_ui.active_block_idx;
        let Some((r, c)) = self.editor_ui.active_table_cell else {
            return;
        };
        let Some(RichBlock::Table { rows, .. }) = self.state.editor_doc.block(idx) else {
            return;
        };
        let row_count = rows.len();
        let col_count = rows.first().map_or(1, Vec::len);
        match step_table_tab(row_count, col_count, r, c, backward) {
            TableTabTarget::Cell(nr, nc) => self.focus_table_cell(idx, (nr, nc), true, cx),
            TableTabTarget::AppendRow => self.handle_table_action(idx, TableAction::AppendRow, cx),
            TableTabTarget::ExitAbove => self.navigate_block_vertical(-1, cx),
        }
    }

    pub(crate) fn handle_table_enter(&mut self, cx: &mut Context<Self>) {
        let idx = self.editor_ui.active_block_idx;
        let Some((r, c)) = self.editor_ui.active_table_cell else {
            return;
        };
        let Some(RichBlock::Table { rows, .. }) = self.state.editor_doc.block(idx) else {
            return;
        };
        let row_count = rows.len();
        let is_empty_row = rows.get(r).is_some_and(|row| row.iter().all(|s| s.trim().is_empty()));
        if r + 1 < row_count {
            self.focus_table_cell(idx, (r + 1, c), false, cx);
        } else if row_count > 1 && is_empty_row {
            let _ = self.state.apply_table_action(idx, &TableAction::DeleteRow(r), Some((r, c)));
            self.handle_table_action(idx, TableAction::InsertParagraphBelow, cx);
        } else if let Some(next_cell) =
            self.state
                .apply_table_action(idx, &TableAction::InsertRowBelow(r), Some((r, c)))
        {
            self.editor_ui.active_block_idx = idx;
            self.editor_ui.active_table_cell = next_cell;
            self.splice_block_list_item(idx);
            self.sync_block_input_to_active(cx);
            self.editor_ui.pending_focus_block_input = true;
            self.schedule_autosave(cx);
            cx.notify();
        }
    }

    pub(crate) fn handle_table_vertical_nav(&mut self, delta: isize, cx: &mut Context<Self>) {
        let idx = self.editor_ui.active_block_idx;
        let Some((r, c)) = self.editor_ui.active_table_cell else {
            return;
        };
        let Some(RichBlock::Table { rows, .. }) = self.state.editor_doc.block(idx) else {
            return;
        };
        if delta < 0 {
            if r > 0 {
                self.focus_table_cell(idx, (r - 1, c), false, cx);
            } else {
                self.navigate_block_vertical(-1, cx);
            }
        } else if delta > 0 {
            if r + 1 < rows.len() {
                self.focus_table_cell(idx, (r + 1, c), false, cx);
            } else if idx + 1 < self.state.editor_doc.blocks.len() {
                self.navigate_block_vertical(1, cx);
            } else {
                self.handle_table_action(idx, TableAction::InsertParagraphBelow, cx);
            }
        }
    }

    pub(crate) fn handle_table_backspace_at_start(&mut self, cx: &mut Context<Self>) {
        let idx = self.editor_ui.active_block_idx;
        let Some((r, c)) = self.editor_ui.active_table_cell else {
            return;
        };
        let Some(RichBlock::Table { rows, .. }) = self.state.editor_doc.block(idx) else {
            return;
        };
        let cur_empty = rows.get(r).and_then(|row| row.get(c)).is_some_and(String::is_empty);
        if !cur_empty {
            return;
        }
        let row_empty = rows.get(r).is_some_and(|row| row.iter().all(String::is_empty));
        if r > 0 && rows.len() > 1 && row_empty {
            if self
                .state
                .apply_table_action(idx, &TableAction::DeleteRow(r), Some((r, c)))
                .is_some()
            {
                self.focus_table_cell(idx, (r - 1, 0), false, cx);
                self.schedule_autosave(cx);
            }
        } else if c > 0 {
            self.focus_table_cell(idx, (r, c - 1), false, cx);
        } else if r > 0 {
            let last_c = rows.first().map_or(0, |row| row.len().saturating_sub(1));
            self.focus_table_cell(idx, (r - 1, last_c), false, cx);
        }
    }

    pub(crate) fn navigate_block_vertical(&mut self, delta: isize, cx: &mut Context<Self>) {
        if delta == 0 || self.state.editor_doc.blocks.is_empty() {
            return;
        }
        let len = self.state.editor_doc.blocks.len() as isize;
        let mut cursor = self.editor_ui.active_block_idx as isize + delta;
        let mut target = None;
        while cursor >= 0 && cursor < len {
            let idx = cursor as usize;
            if let Some(blk) = self.state.editor_doc.block(idx)
                && !matches!(
                    blk,
                    RichBlock::HorizontalRule
                        | RichBlock::InlineImage { .. }
                        | RichBlock::InlinePdf { .. }
                        | RichBlock::Table { .. }
                )
            {
                target = Some(idx);
                break;
            }
            cursor += delta;
        }
        let Some(next_idx) = target else {
            return;
        };
        let prev_idx = self.editor_ui.active_block_idx;
        self.editor_ui.active_block_idx = next_idx;
        self.editor_ui.active_table_cell = None;
        self.editor_ui.rich_selection = None;
        self.editor_ui.rich_drag_anchor = None;
        self.sync_multi_selection_flag(cx);
        self.dismiss_editor_popups(cx);
        self.splice_block_list_item(prev_idx);
        self.splice_block_list_item(next_idx);
        self.sync_block_input_to_active(cx);
        self.editor_ui.block_input.update(cx, |inp, cx| {
            let pos = if delta < 0 { inp.text.len() } else { 0 };
            inp.set_cursor(pos, cx);
        });
        if self.state.editor_mode == EditorMode::RichText {
            self.editor_ui.block_list.reveal_block(next_idx);
        }
        cx.notify();
    }

    pub(crate) fn jump_to_rich_outline_block(&mut self, block_idx: usize, cx: &mut Context<Self>) {
        let max_idx = self.state.editor_doc.blocks.len().saturating_sub(1);
        let idx = block_idx.min(max_idx);
        let prev_idx = self.editor_ui.active_block_idx;
        self.editor_ui.active_block_idx = idx;
        self.editor_ui.active_table_cell = None;
        self.editor_ui.rich_selection = None;
        self.sync_multi_selection_flag(cx);
        self.dismiss_editor_popups(cx);
        self.splice_block_list_item(prev_idx);
        self.splice_block_list_item(idx);
        self.sync_block_input_to_active(cx);
        self.editor_ui.block_list.reveal_block(idx);
        cx.notify();
    }

    pub(crate) fn copy_active_rich_selection(&mut self, plain: bool, cx: &mut Context<Self>) {
        let text = if let Some(sel) = self
            .editor_ui
            .rich_selection
            .as_ref()
            .filter(|s| s.is_multi_block())
        {
            sel.extract_text(&self.state.editor_doc)
        } else {
            let inp = self.editor_ui.block_input.read(cx);
            let sel = inp.selected_text();
            if !inp.masked && !sel.is_empty() {
                sel.to_owned()
            } else {
                self.state
                    .editor_doc
                    .block(self.editor_ui.active_block_idx)
                    .map(RichBlock::plain_text)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| self.state.editor_doc.plain_text())
            }
        };
        if text.is_empty() {
            return;
        }
        if plain {
            self.copy_plain_text_with_toast(&text, cx);
        } else {
            self.copy_text_with_toast(text, cx);
        }
    }

    pub(crate) fn apply_font_toolbar_action(
        &mut self,
        action: EditorToolbarAction,
        cx: &mut Context<Self>,
    ) {
        let sel = self.editor_ui.block_input.read(cx).selected_range.clone();
        if self.state.editor_mode == EditorMode::RichText && !sel.is_empty() {
            let idx = self.editor_ui.active_block_idx;
            apply_formatting_action(&mut self.state, idx, sel, &action);
            self.splice_block_list_item(idx);
            self.sync_block_input_to_active(cx);
            self.schedule_autosave(cx);
            cx.notify();
            return;
        }
        match action {
            EditorToolbarAction::SetFontFamily(fam) => {
                self.state.settings.editor_font_family = fam.filter(|s| !s.trim().is_empty());
            }
            EditorToolbarAction::SetFontSize(sz) => {
                self.state.settings.font_size = sz.clamp(12, 32);
            }
            EditorToolbarAction::AdjustFontSize(delta) => {
                let cur = self.state.settings.font_size.clamp(12, 32);
                self.state.settings.font_size =
                    ((cur as i16 + i16::from(delta)).clamp(12, 32)) as u8;
            }
            _ => {}
        }
        let _ = self.state.note_store.save_settings(&self.state.settings);
        self.sync_editor_font_settings(cx);
        self.sync_custom_font_input(cx);
        cx.notify();
    }

    pub(crate) fn enforce_auto_lock_encrypted_notes(&mut self, cx: &mut Context<Self>) {
        if self.state.unlocked_notes.is_empty()
            || self
                .state
                .settings
                .encrypt_auto_lock_mins
                .is_none_or(|m| m == 0)
        {
            return;
        }
        let active_id = self.state.active_note.as_ref().map(|n| n.object_id.clone());
        let locked = self
            .state
            .expire_unlocked_notes(chrono::Utc::now().timestamp());
        if locked.is_empty() {
            return;
        }
        for id in &locked {
            if let Ok(note) = self.state.note_store.get_note(id) {
                self.pdf_cache.evict_note(&note);
            }
            crate::views::note_popout::close_popouts_for_note(id.as_str(), cx);
        }
        self.state.cleanup_temp_previews();
        self.pdf_viewer_ui.clear_sensitive_inputs(cx);
        if active_id.as_ref().is_some_and(|aid| locked.contains(aid)) {
            self.sync_editor_inputs_to_active_note(cx);
        }
        let msg = if locked.len() == 1 {
            self.state
                .locale
                .pick("Encrypted note auto-locked", "加密笔记已自动锁定")
                .to_owned()
        } else if self.state.locale.is_cjk_zh() {
            format!("已自动锁定 {} 篇加密笔记", locked.len())
        } else {
            format!("Auto-locked {} encrypted notes", locked.len())
        };
        self.show_toast(msg, false, cx);
        cx.notify();
    }

    pub(crate) fn apply_markdown_toolbar_action(
        &mut self,
        action: &EditorToolbarAction,
        cx: &mut Context<Self>,
    ) -> bool {
        let clip_url = matches!(action, EditorToolbarAction::InsertLinkPrompt)
            .then(|| cx.read_from_clipboard().and_then(|c| c.text()))
            .flatten();
        let (text, sel) = {
            let inp = self.editor_ui.md_input.read(cx);
            (inp.text.clone(), inp.selected_range.clone())
        };
        let Some((next, next_sel)) =
            apply_markdown_toolbar_edit(&text, sel, action, clip_url.as_deref())
        else {
            return false;
        };
        self.md_preview_debounce_task = None;
        self.editor_ui.md_input.update(cx, |inp, cx| {
            inp.set_text_and_selection(next.clone(), next_sel, true, cx);
        });
        if self.state.editor_mode == EditorMode::MarkdownEdit {
            self.state.set_editor_markdown_lazy(next);
        } else {
            self.state.set_editor_markdown(next);
        }
        self.schedule_autosave(cx);
        cx.notify();
        true
    }

    pub(crate) fn apply_md_undo_redo(
        &mut self,
        is_redo: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let changed = self.editor_ui.md_input.update(cx, |inp, cx| {
            if is_redo { inp.md_redo(cx) } else { inp.md_undo(cx) }
        });
        if changed {
            if let Some(w) = window {
                let fh = self.editor_ui.md_input.read(cx).focus_handle.clone();
                w.notify_text_input_changed(&fh);
            }
            self.md_preview_debounce_task = None;
            let md = self.editor_ui.md_input.read(cx).text.clone();
            if self.state.editor_mode == EditorMode::MarkdownEdit {
                self.state.set_editor_markdown_lazy(md);
            } else {
                self.state.set_editor_markdown(md);
                let cur = self.editor_ui.md_input.read(cx).cursor_offset();
                self.sync_split_preview_scroll(cur);
            }
            self.schedule_autosave(cx);
            cx.notify();
        }
        changed
    }

    /// Debounces `flush_markdown_to_doc` (~80ms) for live Split preview during fast typing.
    pub(crate) fn schedule_md_preview_flush(&mut self, cx: &mut Context<Self>) {
        let md_rev = self.state.editor_markdown_revision;
        self.md_preview_debounce_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell.state.editor_markdown_revision == md_rev
                    && shell.state.editor_markdown_ahead
                    && shell.state.editor_mode == EditorMode::MarkdownSplit
                {
                    shell.state.flush_markdown_to_doc();
                    let cur = shell.editor_ui.md_input.read(cx).cursor_offset();
                    shell.sync_split_preview_scroll(cur);
                    cx.notify();
                }
            });
        }));
    }

    /// Cancels any pending Split preview timer and flushes `editor_markdown` into `editor_doc`.
    pub(crate) fn flush_pending_markdown_preview(&mut self) {
        self.md_preview_debounce_task = None;
        self.state.flush_markdown_to_doc();
    }

    pub(crate) fn sync_after_settings_action(
        &mut self,
        prev_mode: EditorMode,
        cx: &mut Context<Self>,
    ) {
        let focus_mode = self.state.settings.md_focus_mode;
        let auto_pair = self.state.settings.md_auto_pair;
        self.editor_ui.md_input.update(cx, |inp, cx| {
            inp.set_focus_mode(focus_mode, cx);
            inp.set_auto_pair(auto_pair, cx);
        });
        if self.state.editor_mode != prev_mode {
            let target = self.state.editor_mode;
            self.state.editor_mode = prev_mode;
            self.set_editor_mode(target, cx);
        }
    }

    pub(crate) fn toggle_zen_mode(&mut self, cx: &mut Context<Self>) {
        if self.state.is_zen() {
            self.exit_zen(cx);
        } else {
            self.enter_zen(cx);
        }
    }

    fn enter_zen(&mut self, cx: &mut Context<Self>) {
        let prev = self.state.editor_mode;
        let top_item = match prev {
            EditorMode::RichText => {
                Some(self.editor_ui.block_list_state.logical_scroll_top().item_ix)
            }
            EditorMode::MarkdownSplit => Some(
                self.editor_ui.md_split_preview_list.state.logical_scroll_top().item_ix,
            ),
            EditorMode::MarkdownEdit => Some(0),
            EditorMode::MarkdownPreview => None,
        };
        self.dismiss_transient_editor_ui(cx);
        self.md_preview_debounce_task = None;

        let was_dirty = self.state.editor_dirty;
        match self.state.enter_zen_mode() {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => {
                let msg = crate::error_ui::localize_error_with_context(
                    "Failed to save note",
                    "保存失败",
                    &err,
                    self.state.locale,
                );
                self.show_toast_with_detail(msg, true, Some(err), cx);
                return;
            }
        }
        self.autosave_task = None;
        if prev == EditorMode::RichText {
            let md = self.state.editor_markdown.clone();
            self.editor_ui.md_input.update(cx, |inp, cx| inp.set_text(md, cx));
        }
        if let Some(note) = &self.state.active_note {
            self.editor_ui.md_preview_list.sync(
                &note.object_id,
                &self.state.editor_doc.blocks,
                !note.attachments.is_empty(),
            );
        }
        if let Some(item_ix) = top_item {
            self.editor_ui
                .md_preview_list
                .state
                .scroll_to(ListOffset { item_ix, offset_in_item: px(0.0) });
        }
        self.refresh_input_read_only(cx);
        self.editor_ui.pending_focus_shell = true;
        if was_dirty {
            self.schedule_auto_sync(cx);
        }
        cx.notify();
    }

    /// Leaves Zen mode, keeping the rich editor at the block that was being read.
    pub(crate) fn exit_zen(&mut self, cx: &mut Context<Self>) {
        let top_item = self.editor_ui.md_preview_list.state.logical_scroll_top().item_ix;
        if !self.state.is_zen() {
            return;
        }
        self.dismiss_transient_editor_ui(cx);
        self.state.leave_zen_mode();
        self.refresh_input_read_only(cx);
        self.finish_editor_mode_change(false, cx);
        // The preview list keeps its own position; the other modes scroll their own panes.
        if self.state.editor_mode == EditorMode::RichText {
            self.editor_ui
                .block_list_state
                .scroll_to(ListOffset { item_ix: top_item, offset_in_item: px(0.0) });
            let block_idx = top_item
                .saturating_sub(crate::views::editor_block_list::LEAD_ITEMS)
                .min(self.state.editor_doc.blocks.len().saturating_sub(1));
            self.editor_ui.active_block_idx = block_idx;
            self.editor_ui.active_table_cell = None;
            self.sync_block_input_to_active(cx);
        }
        self.editor_ui.pending_focus_shell = true;
    }

    /// Drops selections, popups and menus that belong to the layout being left.
    fn dismiss_transient_editor_ui(&mut self, cx: &mut Context<Self>) {
        self.clear_block_quick_edit_state(cx);
        self.dismiss_editor_popups(cx);
        self.editor_ui.menu = None;
        self.editor_context_menu = None;
        self.context_menu = None;
        self.sidebar_context_menu = None;
        self.theme_menu_open = false;
        self.list_ui.view_menu_open = false;
        self.list_ui.sort_menu_open = false;
    }

    fn refresh_input_read_only(&mut self, cx: &mut Context<Self>) {
        let read_only = !self.state.is_active_note_editable();
        self.editor_ui.title_input.update(cx, |inp, _| inp.read_only = read_only);
        self.editor_ui.md_input.update(cx, |inp, _| inp.read_only = read_only);
        self.sync_block_input_to_active(cx);
    }

    /// Returns `true` when `pos` is in an area of the editor that holds no content.
    pub(crate) fn is_blank_editor_point(&self, pos: Point<Pixels>, cx: &gpui::App) -> bool {
        let reading_width = self.theme.reading_width(self.state.settings.font_size);
        let has_attachments =
            self.state.active_note.as_ref().is_some_and(|n| !n.attachments.is_empty());
        let last_bottom = |list: &gpui::ListState| {
            let last = list.item_count().checked_sub(1)?;
            list.bounds_for_item(last).map(|b| b.bottom())
        };
        let source = self.editor_ui.md_input.read(cx).last_bounds;
        match self.state.editor_mode {
            EditorMode::RichText => {
                // The block handle gutter counts as blank in the rich editor.
                self.is_beside_rich_text(pos.x)
                    || is_blank_point(
                        pos,
                        self.editor_ui.block_list_state.viewport_bounds(),
                        reading_width,
                        last_bottom(&self.editor_ui.block_list_state),
                    )
            }
            EditorMode::MarkdownPreview => {
                let list = &self.editor_ui.md_preview_list.state;
                let viewport = list.viewport_bounds();
                // The preview list pads its rows inside its own bounds.
                let inner = f32::from(viewport.size.width) - 2.0 * PREVIEW_PAD_X;
                is_blank_point(pos, viewport, reading_width.min(inner), last_bottom(list))
            }
            EditorMode::MarkdownEdit => {
                let viewport = self.editor_ui.md_edit_scroll.bounds();
                let inner = f32::from(viewport.size.width) - 2.0 * PREVIEW_PAD_X;
                let bottom = source.filter(|_| !has_attachments).map(|b| b.bottom());
                is_blank_point(pos, viewport, reading_width.min(inner), bottom)
            }
            EditorMode::MarkdownSplit => {
                if self.editor_ui.md_split_edit_scroll.bounds().contains(&pos) {
                    source.is_some_and(|b| !b.contains(&pos))
                } else {
                    let list = &self.editor_ui.md_split_preview_list.state;
                    list.viewport_bounds().contains(&pos)
                        && last_bottom(list).is_some_and(|bottom| pos.y > bottom)
                }
            }
        }
    }

    pub(crate) fn cycle_editor_mode(&mut self, cx: &mut Context<Self>) {
        if self.state.is_zen() {
            self.exit_zen(cx);
            return;
        }
        let next = match self.state.editor_mode {
            EditorMode::RichText => EditorMode::MarkdownEdit,
            EditorMode::MarkdownEdit => EditorMode::MarkdownPreview,
            EditorMode::MarkdownPreview => EditorMode::MarkdownSplit,
            EditorMode::MarkdownSplit => EditorMode::RichText,
        };
        self.set_editor_mode(next, cx);
    }

    pub(crate) fn sync_split_preview_scroll(&self, cursor_byte: usize) {
        if self.editor_ui.md_sync_scroll && self.state.editor_mode == EditorMode::MarkdownSplit {
            let stats = self.state.cached_markdown_stats(cursor_byte);
            let line_idx = stats.cursor_line.saturating_sub(1);
            let denom = stats.lines.saturating_sub(1).max(1);
            let ratio = (line_idx as f32 / denom as f32).clamp(0.0, 1.0);
            let blocks = self.state.editor_doc.blocks.len();
            let (block, within) =
                preview_block_for_line(self.state.md_parse.block_lines(), blocks, stats.lines, line_idx);
            self.editor_ui
                .md_split_preview_list
                .scroll_to_block(block, within, ratio);
        }
    }

    pub(crate) fn jump_to_md_outline(
        &mut self,
        byte_offset: usize,
        line_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor_ui.md_input.update(cx, |inp, cx| inp.set_cursor(byte_offset, cx));
        let fh = self.editor_ui.md_input.read(cx).focus_handle.clone();
        fh.focus(window, cx);
        let total = self.state.editor_markdown.bytes().filter(|&b| b == b'\n').count() + 1;
        let ratio = (line_idx as f32 / total.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0);
        match self.state.editor_mode {
            EditorMode::MarkdownEdit => {
                let max_y = f32::from(self.editor_ui.md_edit_scroll.max_offset().y).max(0.0);
                self.editor_ui
                    .md_edit_scroll
                    .set_offset(point(px(0.0), px(-ratio * max_y)));
            }
            EditorMode::MarkdownSplit => {
                let max_e = f32::from(self.editor_ui.md_split_edit_scroll.max_offset().y).max(0.0);
                self.editor_ui
                    .md_split_edit_scroll
                    .set_offset(point(px(0.0), px(-ratio * max_e)));
                self.sync_split_preview_scroll(byte_offset);
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn bind_editor_actions(
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &FormatBold, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::ToggleBold, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatItalic, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::ToggleItalic, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatUnderline, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::ToggleUnderline, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatStrikethrough, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::ToggleStrike, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatInlineCode, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::ToggleInlineCode, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatBlockquote, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::ToggleBlockquote, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatHighlight, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::ToggleHighlight, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatLink, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::InsertLinkPrompt, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatTable, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::ToggleMenu(EditorMenu::Table), cx);
        }))
        .on_action(cx.listener(|this, _: &Heading0, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::SetHeading(0), cx);
        }))
        .on_action(cx.listener(|this, _: &Heading1, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::SetHeading(1), cx);
        }))
        .on_action(cx.listener(|this, _: &Heading2, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::SetHeading(2), cx);
        }))
        .on_action(cx.listener(|this, _: &Heading3, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::SetHeading(3), cx);
        }))
        .on_action(cx.listener(|this, _: &FormatBulletList, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::InsertBullet, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatOrderedList, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::InsertOrdered, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatChecklist, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::InsertChecklist, cx);
        }))
        .on_action(cx.listener(|this, _: &FormatCodeBlock, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::InsertCodeBlock, cx);
        }))
        .on_action(cx.listener(|this, _: &InsertHorizontalRule, _, cx| {
            this.handle_editor_toolbar_action(EditorToolbarAction::InsertHr, cx);
        }))
        .on_action(cx.listener(|this, _: &CycleEditorMode, _, cx| {
            this.cycle_editor_mode(cx);
        }))
    }
}

/// Locates source `line` in the preview as `(block index, fraction through that block)`.
///
/// `block_lines` holds each block's first source line. When it does not describe the current
/// document, the position is estimated from the line's share of the source.
fn preview_block_for_line(
    block_lines: &[usize],
    blocks: usize,
    total_lines: usize,
    line: usize,
) -> (usize, f32) {
    if blocks == 0 {
        return (0, 0.0);
    }
    if block_lines.len() != blocks {
        let pos = (line as f32 / total_lines.max(1) as f32).clamp(0.0, 1.0) * blocks as f32;
        let block = (pos as usize).min(blocks - 1);
        return (block, (pos - block as f32).clamp(0.0, 1.0));
    }
    let block = block_lines.partition_point(|&start| start <= line).saturating_sub(1);
    let start = block_lines[block];
    let end = block_lines.get(block + 1).copied().unwrap_or(total_lines).max(start + 1);
    let within = line.saturating_sub(start) as f32 / (end - start) as f32;
    (block, within.clamp(0.0, 1.0))
}

/// Returns whether `#tag` autocomplete may trigger inside `block` (`SH-14`).
pub(crate) fn should_offer_inline_tag_for_block(block: Option<&RichBlock>) -> bool {
    matches!(
        block,
        Some(
            RichBlock::Paragraph { .. }
                | RichBlock::Heading { .. }
                | RichBlock::BulletItem { .. }
                | RichBlock::OrderedItem { .. }
                | RichBlock::ChecklistItem { .. }
                | RichBlock::Blockquote { .. }
        )
    )
}

/// Splices `#<tag> ` into `next_text` at `[hash_offset .. hash_offset + 1 + query_len]` (`SH-14`).
pub(crate) fn replace_inline_tag_in_text(
    next_text: &mut String,
    hash_offset: usize,
    query_len: usize,
    tag: &str,
) -> usize {
    let replacement = format!("#{tag} ");
    let range = crate::text_input_utf16::clamp_byte_range(
        next_text,
        hash_offset..hash_offset.saturating_add(1 + query_len),
    );
    let start = range.start;
    next_text.replace_range(range, &replacement);
    start + replacement.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;

    #[test]
    fn preview_block_for_line_maps_and_falls_back() {
        // Blocks start on lines 0, 2, 10; the source has 12 lines.
        let lines = [0, 2, 10];
        assert_eq!(super::preview_block_for_line(&lines, 3, 12, 0), (0, 0.0));
        assert_eq!(super::preview_block_for_line(&lines, 3, 12, 6), (1, 0.5));
        assert_eq!(super::preview_block_for_line(&lines, 3, 12, 11), (2, 0.5));
        assert_eq!(super::preview_block_for_line(&[], 4, 8, 4), (2, 0.0));
        assert_eq!(super::preview_block_for_line(&[], 4, 8, 99), (3, 1.0));
        assert_eq!(super::preview_block_for_line(&[], 0, 1, 0), (0, 0.0));
    }

    #[test]
    fn characterization_inline_tag_splices_in_paragraph() {
        let mut txt = "hello #wo".to_owned();
        let cursor = replace_inline_tag_in_text(&mut txt, 6, 2, "work");
        assert_eq!(txt, "hello #work ");
        assert_eq!(cursor, txt.len());
        assert!(should_offer_inline_tag_for_block(Some(
            &RichBlock::Paragraph {
                runs: vec![],
                align: BlockAlign::Left,
                indent: 0,
            }
        )));
    }

    #[test]
    fn sh14_inline_tag_skips_code_block_and_clamps_multibyte_boundaries() {
        let code = RichBlock::CodeBlock {
            language: "rs".into(),
            code: "let #x = 1;".into(),
        };
        assert!(!should_offer_inline_tag_for_block(Some(&code)));

        let mut txt = "中文#标签".to_owned();
        let cursor = replace_inline_tag_in_text(&mut txt, 1, 2, "ok");
        assert!(txt.is_char_boundary(cursor));
        assert!(txt.contains("#ok "));
    }

    #[test]
    fn lazy_markdown_edits_defer_doc_parse_until_mode_switch_or_save() {
        let mut state = AppState::with_demo_store();
        let nid = state.create_new_note(false);
        state.set_editor_mode(EditorMode::MarkdownEdit);
        let doc_rev_before = state.editor_doc_revision;
        state.set_editor_markdown_lazy("# Heading One\n\nBody text".to_owned());

        assert!(state.editor_markdown_ahead);
        assert!(state.editor_dirty);
        assert_eq!(state.cached_markdown_outline().len(), 1);
        assert_eq!(state.editor_doc_revision, doc_rev_before);
        assert!(!state.editor_doc.blocks.iter().any(|b| b.plain_text().contains("Heading One")));

        state.set_editor_mode(EditorMode::MarkdownSplit);
        assert!(!state.editor_markdown_ahead);
        assert!(state.editor_doc_revision > doc_rev_before);
        assert!(state.editor_doc.blocks.iter().any(|b| b.plain_text().contains("Heading One")));

        state.set_editor_markdown_lazy("# Heading Two\n\nSaved body".to_owned());
        assert!(state.editor_markdown_ahead);
        state.save_active_note().unwrap();
        assert!(!state.editor_markdown_ahead);
        let saved = state.note_store.get_note(&nid).unwrap();
        assert!(saved.content.contains("Heading Two"));
        assert!(saved.content.contains("Saved body"));
    }
}
