//! Event subscriptions for global search, editor inputs, and To-Do inputs on [`DsNoteShell`].

use crate::i18n_ui::UiLocaleExt;
use crate::rich_input_rules::{
    BlockConvertKind, detect_block_input_rule, detect_inline_tag_query, detect_slash_query,
};
use crate::rich_model::{InlineRun, RichBlock};
use crate::rich_ops::sync_runs_with_plain_edit;
use crate::rich_table::{TableAction, parse_pasted_table_grid};
use crate::state::{ActiveModal, EditorMode};
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::DsTheme;
use crate::views::dialogs::{
    DialogAction, DialogUiState, filter_writable_notebooks, shared_parent_notebook,
};
use crate::views::editor::EditorUiState;
use crate::views::editor_popups::{BlockMenuAction, SlashMenuState, TagSuggestState};
use crate::views::editor_toolbar::EditorToolbarAction;
use crate::views::login::LoginFormState;
use crate::views::shell::DsNoteShell;
use crate::views::todo_center::{TodoAction, TodoUiState};
use ds_types::id::ObjectId;
use gpui::{Context, Entity, Subscription, Window};
use std::sync::Arc;
use std::time::Duration;

#[allow(clippy::too_many_arguments)]
pub(crate) fn attach_shell_subscriptions(
    global_search_input: &Entity<TextInput>,
    custom_font_input: &Entity<TextInput>,
    login_ui: &LoginFormState,
    editor_ui: &EditorUiState,
    todo_ui: &TodoUiState,
    dialog_ui: &DialogUiState,
    pdf_viewer_ui: &crate::views::pdf_viewer::PdfViewerState,
    window: &mut Window,
    cx: &mut Context<DsNoteShell>,
) -> Vec<Subscription> {
    let mut subs = vec![
        cx.observe_global::<DsTheme>(|shell, cx| {
            let mode = cx.global::<DsTheme>().mode;
            if shell.theme.mode != mode {
                shell.theme = DsTheme::shared(mode);
                cx.notify();
            }
        }),
        // Zen shows the focused block in a virtualized list. Once it scrolls out of view, keys such
        // as Esc reach the shell only if the shell takes over the focus.
        cx.on_focus_lost(window, |shell, win, cx| {
            if shell.state.is_zen() {
                shell.focus_handle.focus(win, cx);
            }
        }),
        cx.observe_window_activation(window, |shell, win, cx| {
            if !win.is_window_active() {
                shell.cancel_block_quick_edit(Some(win), cx);
            } else if !shell.state.offline_demo_mode
                && shell.state.server_info.is_some()
                && !shell.sync_in_flight
                && !shell.state.login_state.is_auth_blocked()
            {
                if shell.was_offline
                    || matches!(
                        shell.state.sync_status,
                        ds_types::sync_types::SyncStatus::Offline { .. }
                    )
                {
                    shell.last_recovery_probe_at = 0;
                    shell.consecutive_offline_probes = 0;
                    shell.trigger_sync_recovery(cx);
                } else if shell.state.pending_sync_count > 0 {
                    shell.trigger_sync(cx);
                }
            }
            cx.notify();
        }),
        cx.observe_window_bounds(window, |shell, win, cx| {
            let b = win.bounds();
            shell.editor_ui.menu = None;
            shell.state.settings.window_width = f32::from(b.size.width).clamp(930.0, 3840.0);
            shell.state.settings.window_height = f32::from(b.size.height).clamp(480.0, 2160.0);
            cx.notify();
        }),
        cx.on_app_quit(|shell, _cx| {
            shell.flush_pending_edits_on_close();
            async {}
        }),
    ];

    subs.push(cx.subscribe(global_search_input, |this, ent, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Changed(txt) = ev {
            if ent.read(cx).marked_range.is_some() {
                return;
            }
            this.state.search_query.keyword = txt.clone();
            this.search_debounce_task = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
                let _ = weak.update(cx, |shell, cx| {
                    shell.search_debounce_task = None;
                    shell.refresh_note_list_async(false, false, cx);
                    cx.notify();
                });
            }));
        }
    }));
    subs.push(cx.subscribe(&login_ui.pass_input, |this, _, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Submit(_) = ev {
            this.submit_login(cx);
        }
    }));
    subs.push(cx.subscribe(&login_ui.otp_input, |this, _, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Submit(_) = ev {
            this.submit_login(cx);
        }
    }));
    subs.push(cx.subscribe(&editor_ui.title_input, |this, ent, ev: &TextInputEvent, cx| {
        if !this.state.is_active_note_editable() {
            return;
        }
        match ev {
            TextInputEvent::Changed(txt) => {
                if ent.read(cx).marked_range.is_some() {
                    return;
                }
                let prev_dirty = this.state.editor_dirty;
                let prev_undo = this.state.editor_undo.can_undo();
                let prev_redo = this.state.editor_undo.can_redo();
                this.state.set_editor_title(txt.clone());
                this.schedule_autosave(cx);
                if this.state.editor_dirty != prev_dirty
                    || this.state.editor_undo.can_undo() != prev_undo
                    || this.state.editor_undo.can_redo() != prev_redo
                {
                    cx.notify();
                }
            }
            TextInputEvent::Submit(_) => {
                if this.state.save_active_note().is_ok() {
                    this.schedule_auto_sync(cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }));
    subs.push(cx.subscribe(&editor_ui.tag_input, |this, ent, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Submit(tag) = ev {
            this.state.add_tag_to_active_note(tag);
            ent.update(cx, |inp, cx| inp.clear(cx));
            if this.editor_ui.block_list_state.item_count() > 0 {
                this.editor_ui.block_list_state.splice(0..1, 1);
            }
            this.schedule_auto_sync(cx);
            cx.notify();
        }
    }));
    subs.push(cx.subscribe(&editor_ui.find_input, |this, ent, ev: &TextInputEvent, cx| {
        match ev {
            TextInputEvent::Changed(q) => {
                if ent.read(cx).marked_range.is_some() {
                    return;
                }
                this.state.find_in_note_query = q.clone();
                this.state.find_match_index = 0;
                this.focus_current_find_match(cx);
                cx.notify();
            }
            TextInputEvent::Submit(_) => {
                this.navigate_find_match(1, cx);
            }
            _ => {}
        }
    }));
    subs.push(cx.subscribe(&editor_ui.unlock_input, |this, _, ev: &TextInputEvent, cx| {
        match ev {
            TextInputEvent::Submit(_) => this.submit_note_unlock(cx),
            TextInputEvent::Changed(_) if this.editor_ui.unlock_error.take().is_some() => {
                cx.notify();
            }
            _ => {}
        }
    }));
    subs.push(cx.subscribe_in(&editor_ui.block_input, window, |this, ent, ev: &TextInputEvent, window, cx| {
        match ev {
            TextInputEvent::SelectionStarted { shift } => {
                if !shift {
                    this.clear_rich_selection(cx);
                }
                if this.editor_ui.active_table_cell.is_none() {
                    this.editor_ui.rich_drag_anchor = Some(this.editor_ui.active_block_idx);
                }
                return;
            }
            TextInputEvent::CopyRequested { plain } => {
                this.copy_active_rich_selection(*plain, cx);
                return;
            }
            TextInputEvent::SelectAllBlocks => {
                this.select_all_rich_blocks(cx);
                return;
            }
            TextInputEvent::ExtendSelectionBlock(delta) => {
                if this.editor_ui.active_table_cell.is_none() {
                    this.step_rich_selection_vertical(*delta, cx);
                }
                return;
            }
            TextInputEvent::ClearSelection => {
                this.clear_rich_selection(cx);
                this.dismiss_editor_popups(cx);
                if this.editor_ui.active_table_cell.is_some() {
                    let cur_idx = this.editor_ui.active_block_idx;
                    this.editor_ui.active_table_cell = None;
                    this.splice_block_list_item(cur_idx);
                    this.editor_ui.body_focus.focus(window, cx);
                    cx.notify();
                }
                return;
            }
            TextInputEvent::DeleteMultiBlockSelection => {
                this.delete_active_rich_selection(false, Some(window), cx);
                return;
            }
            TextInputEvent::CutRequested => {
                this.delete_active_rich_selection(true, Some(window), cx);
                return;
            }
            TextInputEvent::NavigateBlock(delta) => {
                if this.editor_ui.active_table_cell.is_some() {
                    this.handle_table_vertical_nav(*delta, cx);
                } else {
                    this.navigate_block_vertical(*delta, cx);
                }
                return;
            }
            TextInputEvent::PopupNavigate(delta) => {
                this.step_popup_selection(*delta, cx);
                return;
            }
            TextInputEvent::PopupConfirm => {
                this.confirm_active_popup(cx);
                return;
            }
            _ => {}
        }
        if !this.state.is_active_note_editable() || this.state.editor_mode != EditorMode::RichText {
            return;
        }
        this.editor_ui.rich_selection = None;
        this.sync_multi_selection_flag(cx);
        let idx = this.editor_ui.active_block_idx;
        let cell = this.editor_ui.active_table_cell;
        match ev {
            TextInputEvent::Changed(new_text) => {
                let composing = ent.read(cx).marked_range.is_some();
                if composing {
                    return;
                }
                let prev_dirty = this.state.editor_dirty;
                let prev_undo = this.state.editor_undo.can_undo();
                let prev_redo = this.state.editor_undo.can_redo();
                if cell.is_none()
                    && matches!(this.state.editor_doc.block(idx), Some(RichBlock::Paragraph { .. }))
                    && let Some(trigger) = detect_block_input_rule(new_text)
                {
                    let table_target_cell = match &trigger.kind {
                        BlockConvertKind::TableWithHeaders(_) => Some((1, 0)),
                        BlockConvertKind::Table { .. } => Some((0, 0)),
                        _ => None,
                    };
                    if let Some((next_idx, cur)) =
                        this.state.convert_editor_block(idx, trigger.kind, Some(trigger.remainder))
                    {
                        this.editor_ui.slash_menu = None;
                        this.editor_ui.tag_suggest = None;
                        this.sync_popup_active_flag(cx);
                        this.editor_ui.active_block_idx = next_idx;
                        this.editor_ui.active_table_cell = table_target_cell;
                        this.sync_block_list();
                        this.editor_ui.block_list.reveal_block(next_idx);
                        this.sync_block_input_to_active(cx);
                        if table_target_cell.is_some() {
                            this.editor_ui.pending_focus_block_input = true;
                        } else {
                            ent.update(cx, |inp, cx| inp.set_cursor(cur, cx));
                        }
                        this.schedule_autosave(cx);
                        cx.notify();
                        return;
                    }
                }
                let (prev_newlines, prev_len) = this
                    .state
                    .editor_doc
                    .block(idx)
                    .map_or((0, 0), |b| {
                        let p = b.plain_text();
                        (p.bytes().filter(|&c| c == b'\n').count(), p.len())
                    });
                let next_newlines = new_text.bytes().filter(|&c| c == b'\n').count();
                let mut updated_runs: Option<Arc<Vec<InlineRun>>> = None;
                if this.state.mutate_editor_block(idx, |target| {
                    match target {
                        RichBlock::Table { rows, .. } if cell.is_some() => {
                            if let Some((r, c)) = cell
                                && let Some(row) = rows.get_mut(r)
                                && let Some(cell_ref) = row.get_mut(c)
                            {
                                *cell_ref = new_text.clone();
                            }
                        }
                        RichBlock::Paragraph { runs, .. }
                        | RichBlock::Heading { runs, .. }
                        | RichBlock::BulletItem { runs, .. }
                        | RichBlock::OrderedItem { runs, .. } => {
                            sync_runs_with_plain_edit(runs, new_text);
                            updated_runs = Some(Arc::new(runs.clone()));
                        }
                        RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                            *text = new_text.clone();
                        }
                        RichBlock::CodeBlock { code, .. } => *code = new_text.clone(),
                        _ => {}
                    }
                }) {
                    if let Some(runs) = updated_runs {
                        ent.update(cx, |inp, cx| inp.set_styled_runs(Some(runs), cx));
                    }
                    if prev_newlines != next_newlines || prev_len / 24 != new_text.len() / 24 {
                        this.splice_block_list_item(idx);
                    }
                    this.schedule_autosave(cx);
                    if this.state.editor_dirty != prev_dirty
                        || this.state.editor_undo.can_undo() != prev_undo
                        || this.state.editor_undo.can_redo() != prev_redo
                    {
                        cx.notify();
                    }
                } else if this.state.editor_dirty != prev_dirty
                    || this.state.editor_undo.can_undo() != prev_undo
                    || this.state.editor_undo.can_redo() != prev_redo
                {
                    cx.notify();
                }
                if cell.is_none() {
                    let can_popup = window.is_window_active()
                        && ent.read(cx).focus_handle.is_focused(window);
                    let is_para =
                        matches!(this.state.editor_doc.block(idx), Some(RichBlock::Paragraph { .. }));
                    if can_popup && is_para && let Some(q) = detect_slash_query(new_text) {
                        let query = q.to_owned();
                        this.editor_ui.tag_suggest = None;
                        this.editor_ui.slash_menu = Some(SlashMenuState {
                            block_idx: idx,
                            query,
                            selected: 0,
                        });
                        this.sync_popup_active_flag(cx);
                        cx.notify();
                    } else if can_popup
                        && crate::views::shell_editor::should_offer_inline_tag_for_block(
                            this.state.editor_doc.block(idx),
                        )
                        && let Some((hash_off, q)) =
                            detect_inline_tag_query(new_text, ent.read(cx).cursor_offset())
                    {
                        let query = q.to_owned();
                        this.editor_ui.slash_menu = None;
                        this.editor_ui.tag_suggest = Some(TagSuggestState {
                            block_idx: idx,
                            hash_offset: hash_off,
                            query,
                            selected: 0,
                        });
                        this.sync_popup_active_flag(cx);
                        cx.notify();
                    } else if this.editor_ui.slash_menu.is_some()
                        || this.editor_ui.tag_suggest.is_some()
                    {
                        this.editor_ui.slash_menu = None;
                        this.editor_ui.tag_suggest = None;
                        this.sync_popup_active_flag(cx);
                        cx.notify();
                    }
                }
            }
            TextInputEvent::BackspaceAtStart => {
                if this.state.editor_mode == EditorMode::RichText {
                    if cell.is_some() {
                        this.handle_table_backspace_at_start(cx);
                    } else if let Some((target_idx, join_off)) =
                        this.state.merge_editor_block_with_prev(idx)
                    {
                        this.finish_block_merge(target_idx, join_off, Some(window), cx);
                    }
                }
            }
            TextInputEvent::DeleteAtEnd => {
                if this.state.editor_mode == EditorMode::RichText
                    && cell.is_none()
                    && let Some((target_idx, join_off)) = this.state.merge_editor_block_with_next(idx)
                {
                    this.finish_block_merge(target_idx, join_off, Some(window), cx);
                }
            }
            TextInputEvent::Submit(_) => {
                if cell.is_some() {
                    this.handle_table_enter(cx);
                    return;
                }
                let cursor_off = ent.read(cx).cursor_offset();
                if let Some((next_idx, next_cursor)) =
                    this.state.split_editor_block(idx, cursor_off)
                {
                    this.editor_ui.slash_menu = None;
                    this.editor_ui.tag_suggest = None;
                    this.editor_ui.block_menu = None;
                    this.sync_popup_active_flag(cx);
                    this.editor_ui.active_block_idx = next_idx;
                    this.editor_ui.active_table_cell = None;
                    this.sync_block_list();
                    this.editor_ui.block_list.reveal_block(next_idx);
                    this.sync_block_input_to_active(cx);
                    ent.update(cx, |inp, cx| inp.set_cursor(next_cursor, cx));
                    this.schedule_autosave(cx);
                    cx.notify();
                }
            }
            TextInputEvent::IndentBlock(delta) => {
                if cell.is_some() {
                    this.handle_table_tab(*delta < 0, cx);
                } else {
                    this.handle_editor_toolbar_action(
                        EditorToolbarAction::ChangeIndent(*delta),
                        cx,
                    );
                }
            }
            TextInputEvent::MoveBlock(delta) => {
                if let Some((r, _)) = cell {
                    let act = if *delta < 0 {
                        TableAction::MoveRowUp(r)
                    } else {
                        TableAction::MoveRowDown(r)
                    };
                    this.handle_table_action(idx, act, cx);
                } else {
                    let act = if *delta < 0 {
                        BlockMenuAction::MoveUp
                    } else {
                        BlockMenuAction::MoveDown
                    };
                    this.handle_block_menu_action(idx, act, cx);
                }
            }
            TextInputEvent::MoveColumn(delta) => {
                if let Some((_, c)) = cell {
                    let act = if *delta < 0 {
                        TableAction::MoveColLeft(c)
                    } else {
                        TableAction::MoveColRight(c)
                    };
                    this.handle_table_action(idx, act, cx);
                }
            }
            TextInputEvent::DuplicateBlock => {
                if let Some((r, _)) = cell {
                    this.handle_table_action(idx, TableAction::DuplicateRow(r), cx);
                } else {
                    this.handle_block_menu_action(idx, BlockMenuAction::Duplicate, cx);
                }
            }
            TextInputEvent::PasteTableText(pasted) => {
                if let Some((r, c)) = cell
                    && let Some(grid) = parse_pasted_table_grid(pasted)
                {
                    let gr = grid.len();
                    let gc = grid.first().map_or(0, Vec::len);
                    this.handle_table_action(
                        idx,
                        TableAction::PasteGrid { row: r, col: c, grid },
                        cx,
                    );
                    let msg = if this.state.locale.is_cjk_zh() {
                        format!("已粘贴 {gr}×{gc} 单元格")
                    } else {
                        format!("Pasted {gr}×{gc} cells")
                    };
                    this.show_toast(msg, false, cx);
                }
            }
            TextInputEvent::PasteUrlOnSelection { range, url } => {
                if cell.is_none() && this.state.apply_link_to_selection(idx, range.clone(), url.clone()) {
                    this.splice_block_list_item(idx);
                    this.sync_block_input_to_active(cx);
                    this.schedule_autosave(cx);
                    this.show_toast(
                        this.state
                            .locale
                            .pick("Added link to selection", "已为选中文本添加链接"),
                        false,
                        cx,
                    );
                }
            }
            TextInputEvent::PasteImage { bytes, ext } => {
                let name = format!("clipboard_{}.{}", chrono::Utc::now().timestamp_millis(), ext);
                this.attach_bytes_to_note(&name, bytes, cx);
            }
            TextInputEvent::SelectionStarted { .. }
            | TextInputEvent::CopyRequested { .. }
            | TextInputEvent::SelectAllBlocks
            | TextInputEvent::ExtendSelectionBlock(_)
            | TextInputEvent::NavigateBlock(_)
            | TextInputEvent::PopupNavigate(_)
            | TextInputEvent::PopupConfirm
            | TextInputEvent::ClearSelection
            | TextInputEvent::DeleteMultiBlockSelection
            | TextInputEvent::CutRequested => {}
        }
    }));
    subs.push(cx.subscribe(&editor_ui.md_input, |this, ent, ev: &TextInputEvent, cx| {
        if !this.state.is_active_note_editable() {
            return;
        }
        match ev {
            TextInputEvent::Changed(md_text)
                if matches!(
                    this.state.editor_mode,
                    EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
                ) =>
            {
                if ent.read(cx).marked_range.is_some() {
                    return;
                }
                this.state.set_editor_markdown_lazy(md_text.clone());
                if this.state.editor_mode == EditorMode::MarkdownSplit {
                    let cur = this.editor_ui.md_input.read(cx).cursor_offset();
                    this.sync_split_preview_scroll(cur);
                    this.schedule_md_preview_flush(cx);
                } else {
                    this.md_preview_debounce_task = None;
                }
                this.schedule_autosave(cx);
                // The status bar, word count, and outline live in the shell-observed cached editor
                // pane, so they only refresh when the shell is notified.
                cx.notify();
            }
            TextInputEvent::PasteImage { bytes, ext } => {
                let name = format!("clipboard_{}.{}", chrono::Utc::now().timestamp_millis(), ext);
                this.attach_bytes_to_note(&name, bytes, cx);
            }
            _ => {}
        }
    }));
    subs.push(cx.subscribe(&todo_ui.quick_input, |this, _, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Submit(_) = ev {
            this.handle_todo_action(TodoAction::AddQuickTodo, cx);
        }
    }));
    subs.push(cx.subscribe(&todo_ui.title_edit_input, |this, ent, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Changed(txt) = ev
            && ent.read(cx).marked_range.is_none()
            && let Some(tid) = this.state.selected_todo_id.clone()
            && this.update_todo_title_in_memory(&tid, txt.clone())
        {
            this.schedule_todo_save_flush(cx);
            cx.notify();
        }
    }));
    subs.push(cx.subscribe(&todo_ui.comment_input, |this, ent, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Changed(txt) = ev
            && ent.read(cx).marked_range.is_none()
            && let Some(tid) = this.state.selected_todo_id.clone()
            && this.update_todo_comment_in_memory(&tid, txt.clone())
        {
            this.schedule_todo_save_flush(cx);
        }
    }));
    subs.push(cx.subscribe(&todo_ui.subtask_input, |this, _, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Submit(_) = ev
            && let Some(tid) = this.state.selected_todo_id.clone()
        {
            this.handle_todo_action(TodoAction::AddSubtask(tid), cx);
        }
    }));
    subs.push(cx.subscribe(custom_font_input, |this, _, ev: &TextInputEvent, cx| {
        if let TextInputEvent::Submit(_) = ev {
            this.apply_custom_font_from_input(cx);
        }
    }));
    subs.push(cx.subscribe(&dialog_ui.input, |this, ent, ev: &TextInputEvent, cx| {
        let Some(ActiveModal::CopyMove { note_ids, .. }) = this.state.active_modal.clone() else {
            return;
        };
        match ev {
            TextInputEvent::Changed(_) => {
                cx.notify();
            }
            TextInputEvent::Submit(_) => {
                let is_move = this.dialog_ui.copy_move_is_move;
                let query = ent.read(cx).text.clone();
                let (stacks, unstacked) = filter_writable_notebooks(&this.state, &query);
                let visible_ids: Vec<ObjectId> = stacks
                    .into_iter()
                    .flat_map(|(_, nbs)| nbs)
                    .chain(unstacked)
                    .map(|nb| nb.object_id.clone())
                    .collect();
                let current_nb = shared_parent_notebook(&this.state, &note_ids);
                let target_nb = this
                    .dialog_ui
                    .selected_target_nb
                    .clone()
                    .filter(|id| visible_ids.iter().any(|v| v == id))
                    .filter(|id| !is_move || current_nb.as_ref() != Some(id))
                    .or_else(|| {
                        visible_ids
                            .into_iter()
                            .find(|id| !is_move || current_nb.as_ref() != Some(id))
                    });
                if let Some(target_nb) = target_nb {
                    this.handle_dialog_action(
                        DialogAction::ConfirmCopyMoveTo {
                            note_ids,
                            target_nb,
                            is_move,
                        },
                        cx,
                    );
                }
            }
            _ => {}
        }
    }));

    let block_focus_handle = editor_ui.block_input.read(cx).focus_handle.clone();
    subs.push(cx.on_blur(&block_focus_handle, window, |this, window, cx| {
        if this.state.editor_mode == EditorMode::RichText
            && this.editor_ui.body_focus.is_focused(window)
        {
            this.editor_ui.slash_menu = None;
            this.editor_ui.tag_suggest = None;
            this.sync_popup_active_flag(cx);
            this.editor_ui.block_input.update(cx, |inp, _| {
                inp.stop_selecting();
                inp.pending_click_pos = None;
                inp.last_bounds = None;
            });
            cx.notify();
            return;
        }
        let had_state = this.clear_block_quick_edit_state(cx);
        if !had_state {
            if this.state.editor_mode == EditorMode::RichText {
                this.splice_block_list_item(this.editor_ui.active_block_idx);
            }
            cx.notify();
        }
    }));
    subs.push(cx.on_blur(&editor_ui.body_focus, window, |this, window, cx| {
        if this.editor_ui.block_input.read(cx).focus_handle.is_focused(window) {
            return;
        }
        if this.state.editor_mode == EditorMode::RichText {
            let had_state = this.clear_block_quick_edit_state(cx);
            if !had_state {
                this.splice_block_list_item(this.editor_ui.active_block_idx);
                cx.notify();
            }
        }
    }));

    subs.push(cx.subscribe(&pdf_viewer_ui.password_input, |this, _, ev, cx| {
        if let TextInputEvent::Submit(_) = ev {
            this.handle_pdf_viewer_action(
                crate::views::pdf_viewer::PdfViewerAction::SubmitPassword,
                cx,
            );
        }
    }));

    subs
}

impl DsNoteShell {
    pub(crate) fn attach_bytes_to_note(
        &mut self,
        filename: &str,
        bytes: &[u8],
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.state.is_active_note_editable() {
            return false;
        }
        let Some(att) = self.state.attach_file_to_active_note(filename, bytes) else {
            return false;
        };
        if matches!(
            self.state.editor_mode,
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
        ) {
            if let Some(ref_id) = &att.ref_id {
                let snippet = format!("![{}](notestation-img://{})\n", att.filename, ref_id);
                let (mut next, sel) = {
                    let inp = self.editor_ui.md_input.read(cx);
                    (inp.text.clone(), inp.selected_range.clone())
                };
                let range = crate::text_input_utf16::clamp_byte_range(&next, sel);
                next.replace_range(range.clone(), &snippet);
                let caret = range.start + snippet.len();
                self.editor_ui.md_input.update(cx, |inp, cx| {
                    inp.set_text_and_selection(next.clone(), caret..caret, true, cx);
                });
                self.md_preview_debounce_task = None;
                self.state.set_editor_markdown(next);
            } else {
                let md = self.state.editor_markdown.clone();
                self.editor_ui.md_input.update(cx, |inp, cx| inp.set_text(md, cx));
            }
        } else {
            let md = self.state.editor_markdown.clone();
            self.editor_ui.md_input.update(cx, |inp, cx| inp.set_text(md, cx));
        }
        self.sync_block_list();
        if crate::pdf_render::is_pdf_attachment(&att.mime_type, &att.filename) {
            self.request_pdf_inline_preview(&att.file_id, 0, cx);
        }
        self.schedule_autosave(cx);
        cx.notify();
        true
    }

    pub(crate) fn remove_attachment_by_id(&mut self, file_id: &ObjectId, cx: &mut Context<Self>) {
        if !self.state.is_active_note_editable() {
            return;
        }
        if self.state.remove_attachment_from_active_note(file_id) {
            self.pdf_cache.evict_file(file_id.as_str());
            if matches!(
                &self.state.active_modal,
                Some(ActiveModal::PdfViewer { file_id: open_id, .. }) if open_id == file_id
            ) {
                self.pdf_viewer_ui.clear_sensitive_inputs(cx);
                self.state.active_modal = None;
            }
            let md = self.state.editor_markdown.clone();
            self.editor_ui.md_input.update(cx, |inp, cx| inp.set_text(md, cx));
            self.sync_block_list();
            self.sync_block_input_to_active(cx);
            self.schedule_autosave(cx);
            cx.notify();
        }
    }
}
