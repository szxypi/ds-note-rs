//! Virtualized Rich Note Editor & Viewer pane (`gpui::list` + `FindMatchCache`) + Markdown modes.

use crate::i18n_ui::{UiLocaleExt, tr};
use crate::pdf_cache::PdfInlinePreviewState;
use crate::rich_model::RichBlock;
use crate::rich_selection::RichBlockSelection;
use crate::state::{AppState, EditorMode};
use crate::theme::DsTheme;
use crate::views::editor_blocks::{RICH_BLOCK_GUTTER_PAD, RichBlockStyle, render_rich_block};
pub use crate::views::editor_body::{EditorCallbacks, EditorUiState};
use crate::views::editor_body::{
    RcBlankClickCb, RcDragHoverBlockCb, RcEditorCtxCb, RcOpenBlockMenuCb, RcSelectBlockCb, centered_editor_row,
    render_attachments_section, render_editor_header,
};
use crate::views::shell_workspace::PaneWidths;
use crate::views::editor_linked_todos::render_note_todo_drawer;
use crate::views::editor_markdown::{
    MdPaneCallbacks, render_markdown_edit_pane, render_markdown_preview_pane,
    render_markdown_split_pane,
};
use crate::views::editor_md_chrome::{
    render_md_outline_panel, render_md_status_bar, render_rich_outline_panel, render_rich_status_bar,
};
use crate::views::editor_popups::{
    render_floating_selection_toolbar, render_slash_command_menu, render_tag_suggest_menu,
};
use crate::views::editor_toolbar::{EditorToolbarAction, ToolbarState, render_editor_toolbar};
use crate::views::pdf_viewer::PdfInlineCallbacks;
use crate::views::widgets::{RcArgCb, RcClickCb, RcTwoArgCb, svg_icon, ui_button};
use ds_types::id::ObjectId;
use ds_types::models::{Note, PermissionLevel};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, ExternalPaths, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, list, px,
};
use std::rc::Rc;

fn clone_note_metadata(note: &Note) -> Note {
    Note {
        object_id: note.object_id.clone(),
        remote_object_id: note.remote_object_id.clone(),
        parent_id: note.parent_id.clone(),
        title: note.title.clone(),
        brief: note.brief.clone(),
        content: String::new(),
        thumb: note.thumb.clone(),
        thumb_path: note.thumb_path.clone(),
        thumb_url: note.thumb_url.clone(),
        source_url: note.source_url.clone(),
        latitude: note.latitude,
        longitude: note.longitude,
        location: note.location.clone(),
        owner: note.owner.clone(),
        commit_msg: note.commit_msg.clone(),
        acl: note.acl.clone(),
        perm: note.perm,
        ver: note.ver.clone(),
        mtime: note.mtime,
        ctime: note.ctime,
        recycle: note.recycle,
        encrypt: note.encrypt,
        token: note.token.clone(),
        individual_joined: note.individual_joined,
        individual_shared: note.individual_shared,
        archive: note.archive,
        empty: note.empty,
        tags: note.tags.clone(),
        attachments: note.attachments.clone(),
    }
}

/// Renders the right-hand Note Editor / Viewer pane across RichText and Markdown modes.
pub fn render_editor_pane<T: 'static>(
    state: &mut AppState,
    ui: &EditorUiState,
    pdf_previews: &[PdfInlinePreviewState],
    theme: &DsTheme,
    window: &Window,
    cx: &mut Context<T>,
    cb: EditorCallbacks<T>,
) -> AnyElement {
    let locale = state.locale;
    let zen = state.is_zen();
    let Some(note) = state.active_note.as_ref().map(clone_note_metadata) else {
        return div()
            .flex_1()
            .h_full()
            .bg(theme.editor_bg)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(svg_icon("icons/note.svg", 42.0, theme.muted_subtle))
            .child(div().text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme.text).child(locale.pick("Select a note or create a new one", "选择一篇笔记或新建笔记")))
            .child(ui_button("empty-new-note", tr(locale, "new_note"), true, theme).on_click(cx.listener(cb.on_new_note)))
            .into_any_element();
    };

    let is_locked = note.encrypt && !state.unlocked_notes.contains_key(&note.object_id);
    let editable = state.is_active_note_editable();
    let on_toolbar_rc: RcArgCb<T, EditorToolbarAction> = cb.on_toolbar.into();
    let undo_redo = match state.editor_mode {
        EditorMode::MarkdownEdit | EditorMode::MarkdownSplit => {
            let md = ui.md_input.read(cx);
            (
                md.can_md_undo() || state.editor_undo.peek_undo_is_title(),
                md.can_md_redo() || state.editor_undo.peek_redo_is_title(),
            )
        }
        _ => (state.editor_undo.can_undo(), state.editor_undo.can_redo()),
    };

    let layout = ToolbarState {
        width: PaneWidths::new(state, window).editor,
        menu: ui.menu,
        undo_redo,
        active_block: ui.active_block_idx,
        active_table_cell: ui.active_table_cell,
        table_picker_size: ui.table_picker_size,
        editable,
    };
    let (toolbar, menu) = if zen {
        (None, None)
    } else {
        let (toolbar, menu) = render_editor_toolbar(state, layout, theme, cx, on_toolbar_rc.clone());
        (Some(toolbar), menu)
    };
    let mut root = div()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .bg(theme.editor_bg)
        .flex()
        .flex_col()
        .children(toolbar);

    if zen {
    } else if note.recycle {
        root = root.child(
            div()
                .px_4()
                .py_2()
                .bg(theme.warning_soft)
                .border_b_1()
                .border_color(theme.divider)
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_size(px(13.0)).text_color(theme.warning).child(locale.pick("Recycle Bin (Read-Only)", "回收站 (只读模式)")))
                .child(ui_button("ed-restore-note", tr(locale, "restore"), true, theme).on_click(cx.listener(cb.on_restore_trash))),
        );
    } else if note.archive || note.perm == PermissionLevel::Ro {
        root = root.child(
            div()
                .px_4()
                .py_1p5()
                .bg(theme.control_bg)
                .border_b_1()
                .border_color(theme.divider)
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(if note.archive {
                    locale.pick("Archived Notebook — Read-Only", "归档笔记本 — 只读")
                } else {
                    locale.pick("Shared Read-Only Note", "共享只读笔记")
                }),
        );
    }

    if state.find_in_note_open {
        let match_count = match state.editor_mode {
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit => {
                crate::rich_find::find_all_match_ranges(
                    &state.editor_markdown,
                    &state.find_in_note_query,
                )
                .len()
            }
            EditorMode::RichText | EditorMode::MarkdownPreview => {
                state.ensure_find_cache();
                state.find_cache.occurrences.len()
            }
        };
        let nav_prev = Rc::new(cb.on_find_nav);
        let nav_next = nav_prev.clone();
        let rep_one: RcArgCb<T, bool> = cb.on_replace.into();
        let rep_all = rep_one.clone();
        let cur_idx = if match_count == 0 {
            0
        } else {
            (state.find_match_index % match_count) + 1
        };
        root = root.child(
            div()
                .px_4()
                .py_1p5()
                .bg(theme.topbar_bg)
                .border_b_1()
                .border_color(theme.divider)
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .child(div().w(px(180.0)).child(ui.find_input.clone()))
                .when(!zen, |el| el.child(div().w(px(160.0)).child(ui.replace_input.clone())))
                .child(div().text_size(px(12.5)).text_color(theme.muted).child(format!("{cur_idx}/{match_count}")))
                .child(ui_button("find-prev-btn", locale.pick("Prev", "上一个"), false, theme).on_click(cx.listener(move |this, _, _, cx| nav_prev(this, -1, cx))))
                .child(ui_button("find-next-btn", locale.pick("Next", "下一个"), false, theme).on_click(cx.listener(move |this, _, _, cx| nav_next(this, 1, cx))))
                .when(editable, |el| {
                    el.child(ui_button("find-rep-btn", locale.pick("Replace", "替换"), false, theme).on_click(cx.listener(move |this, _, _, cx| rep_one(this, false, cx))))
                        .child(ui_button("find-rep-all-btn", locale.pick("Replace All", "全部替换"), false, theme).on_click(cx.listener(move |this, _, _, cx| rep_all(this, true, cx))))
                }),
        );
    }

    if is_locked {
        return root
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .p_6()
                    .child(svg_icon("icons/lock.svg", 36.0, theme.warning))
                    .child(div().text_size(px(17.0)).font_weight(FontWeight::BOLD).text_color(theme.text).child(note.title.clone()))
                    .child(div().text_size(px(13.5)).text_color(theme.muted).child(locale.pick("This note is encrypted. Enter passphrase to unlock.", "此笔记已加密，请输入密码解锁查看。")))
                    .child(
                        div()
                            .w(px(300.0))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(ui.unlock_input.clone()))
                            .child(
                                div()
                                    .id("unlock-show-pass-btn")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(theme.control_bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .hover(|s| s.bg(theme.primary_soft).border_color(theme.primary_border))
                                    .text_size(px(12.0))
                                    .text_color(theme.primary)
                                    .on_click(cx.listener(cb.on_toggle_unlock_password))
                                    .child(if ui.unlock_show_password {
                                        locale.pick("Hide", "隐藏")
                                    } else {
                                        locale.pick("Show", "显示")
                                    }),
                            ),
                    )
                    .when_some(ui.unlock_error.clone(), |el, err| {
                        el.child(div().text_size(px(12.5)).text_color(theme.danger).child(err))
                    })
                    .child(ui_button("unlock-note-btn", tr(locale, "decrypt"), true, theme).on_click(cx.listener(cb.on_unlock_submit))),
            )
            .children(menu)
            .into_any_element();
    }

    let nb_name = state
        .notebooks
        .iter()
        .find(|n| n.object_id == note.parent_id)
        .map(|n| state.notebook_display_title(n))
        .unwrap_or_else(|| locale.pick("Notebook", "笔记本").to_owned());

    let rm_att_rc: RcArgCb<T, ObjectId> = cb.on_remove_attachment.into();
    let open_att_rc: RcTwoArgCb<T, ObjectId, String> = cb.on_open_attachment.into();
    let save_att_rc: RcTwoArgCb<T, ObjectId, String> = cb.on_save_attachment.into();
    let pdf_inline_cb = PdfInlineCallbacks {
        on_open_pdf: cb.on_open_pdf.into(),
        on_inline_page: cb.on_pdf_inline_page.into(),
        on_inline_toggle: cb.on_pdf_inline_toggle.into(),
        on_inline_retry: cb.on_pdf_inline_retry.into(),
        on_save_attachment: save_att_rc.clone(),
        on_open_external: open_att_rc.clone(),
    };
    let ctx_menu_rc: RcEditorCtxCb<T> = cb.on_editor_context_menu.into();
    let copy_text_rc: RcArgCb<T, String> = cb.on_copy_text.into();
    let move_active_rc: RcClickCb<T> = cb.on_move_active_note.into();
    let is_md_mode = matches!(
        state.editor_mode,
        EditorMode::MarkdownEdit | EditorMode::MarkdownPreview | EditorMode::MarkdownSplit
    );
    let win_active = window.is_window_active();
    let modal_open = state.active_modal.is_some();
    let block_input_focused = win_active
        && !modal_open
        && ui.block_input.read(cx).focus_handle.is_focused(window);
    let show_floating_sel = !is_md_mode
        && editable
        && block_input_focused
        && ui.active_table_cell.is_none()
        && ui.rich_selection.is_none()
        && ui.rich_drag_anchor.is_none()
        && ui.slash_menu.is_none()
        && ui.tag_suggest.is_none()
        && ui.block_menu.is_none()
        && !ui.block_input.read(cx).selected_text().is_empty();
    let tag_suggestions_src: Vec<String> = if ui.tag_suggest.is_some() {
        let mut names: Vec<String> = state.tags.iter().map(|t| t.title.clone()).collect();
        names.sort_unstable();
        names.dedup();
        names
    } else {
        Vec::new()
    };
    let main_pane: AnyElement = match state.editor_mode {
        EditorMode::MarkdownEdit | EditorMode::MarkdownPreview | EditorMode::MarkdownSplit => {
            let md_cb = MdPaneCallbacks {
                on_body_blank_click: cb.on_body_blank_click.into(),
                block_at: cb.block_at,
                is_find_match: cb.is_find_match,
                cached_image: cb.cached_image,
                on_toggle_meta: cb.on_toggle_meta.into(),
                on_move_active_note: move_active_rc.clone(),
                on_remove_tag: cb.on_remove_tag.into(),
                on_open_link: cb.on_open_link.into(),
                on_toggle_check: cb.on_toggle_check.into(),
                on_open_image: cb.on_open_image.into(),
                on_open_attachment: open_att_rc.clone(),
                on_save_attachment: save_att_rc.clone(),
                on_remove_attachment: rm_att_rc.clone(),
                pdf_previews,
                pdf_cb: pdf_inline_cb.clone(),
                on_select_block: cb.on_select_block.into(),
                on_drag_hover_block: cb.on_drag_hover_block.into(),
                on_editor_context_menu: ctx_menu_rc,
                on_copy_text: copy_text_rc,
            };
            match state.editor_mode {
                EditorMode::MarkdownEdit => render_markdown_edit_pane(state, ui, &note, &nb_name, editable, theme, window, cx, md_cb),
                EditorMode::MarkdownPreview => render_markdown_preview_pane(state, ui, &note, &nb_name, editable, theme, window, cx, md_cb),
                EditorMode::MarkdownSplit => render_markdown_split_pane(state, ui, &note, &nb_name, editable, theme, window, cx, md_cb),
                EditorMode::RichText => unreachable!(),
            }
        }
        EditorMode::RichText => {
            let blocks_len = state.editor_doc.blocks.len();
            let has_attachments = !note.attachments.is_empty();
            let total_items = 1 + blocks_len + usize::from(has_attachments);
            if ui.block_list_state.item_count() != total_items {
                ui.block_list.sync(&note.object_id, &state.editor_doc.blocks, has_attachments);
            }
            let title_focused = win_active
                && !modal_open
                && ui.title_input.read(cx).focus_handle.is_focused(window);
            let body_focused = is_rich_body_edit_active(
                win_active,
                modal_open,
                ui.body_focus.is_focused(window),
                ui.block_input.read(cx).focus_handle.is_focused(window),
            );
            let base_font_size = f32::from(state.settings.font_size.clamp(12, 32));
            let base_font_family = state.settings.editor_font_family.clone();
            let reading_width = theme.reading_width(state.settings.font_size);
            let max_image_width =
                (reading_width - (RICH_BLOCK_GUTTER_PAD + 8.0)).clamp(560.0, 920.0);
            let metadata_expanded = state.metadata_expanded;
            let image_loading = ui.hydrating_images;
            let find_active =
                state.find_in_note_open && !state.find_in_note_query.trim().is_empty();
            let find_query_s = find_active.then(|| state.find_in_note_query.clone());
            let active_occ = find_active
                .then(|| {
                    let total = state.find_cache.occurrences.len();
                    (total > 0)
                        .then(|| state.find_cache.occurrences[state.find_match_index % total].clone())
                })
                .flatten();
            let active_block_idx = ui.active_block_idx;
            let active_table_cell = ui.active_table_cell;
            let multi_sel_range = ui
                .rich_selection
                .as_ref()
                .filter(|s| s.is_multi_block())
                .map(RichBlockSelection::block_range);
            let title_input = ui.title_input.clone();
            let tag_input = ui.tag_input.clone();
            let block_input = ui.block_input.clone();
            let theme_c = theme.clone();
            let view_entity = cx.entity();

            let block_at = cb.block_at;
            let is_find_match = cb.is_find_match;
            let cached_image = cb.cached_image;
            let toggle_meta_rc: RcClickCb<T> = cb.on_toggle_meta.into();
            let rm_tag_rc: RcArgCb<T, String> = cb.on_remove_tag.into();
            let open_link_rc: RcArgCb<T, String> = cb.on_open_link.into();
            let table_act_rc: RcArgCb<T, (usize, crate::rich_table::TableAction)> = cb.on_table_action.into();
            let sel_rc: RcSelectBlockCb<T> = cb.on_select_block.into();
            let drag_hover_rc: RcDragHoverBlockCb<T> = cb.on_drag_hover_block.into();
            let block_menu_rc: RcOpenBlockMenuCb<T> = cb.on_open_block_menu.into();
            let copy_active_rc: RcArgCb<T, bool> = cb.on_copy_active.into();
            let select_all_cb = Rc::new(cb.on_select_all_blocks);
            let clear_sel_cb = Rc::new(cb.on_clear_rich_selection);
            let chk_rc: RcArgCb<T, usize> = cb.on_toggle_check.into();
            let img_rc: RcTwoArgCb<T, String, String> = cb.on_open_image.into();
            let note_c = note.clone();
            let inline_pdf_refs_c: std::sync::Arc<[String]> =
                if !note.attachments.is_empty() && !pdf_previews.is_empty() {
                    state
                        .editor_doc
                        .blocks
                        .iter()
                        .filter_map(|b| match b.as_ref() {
                            RichBlock::InlinePdf { pdf_ref, .. } => Some(pdf_ref.clone()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .into()
                } else {
                    std::sync::Arc::from([])
                };
            let pdf_previews_c: std::sync::Arc<[PdfInlinePreviewState]> =
                pdf_previews.to_vec().into();
            let pdf_cb_c = pdf_inline_cb.clone();
            let copy_list_rc = copy_text_rc.clone();
            let rich_focus_dim = state.settings.md_focus_mode;

            let virtual_list = list(ui.block_list_state.clone(), move |item_idx, _window, cx| {
                if item_idx == 0 {
                    let ti = title_input.clone();
                    let tgi = tag_input.clone();
                    let n = note_c.clone();
                    let nb = nb_name.clone();
                    let tm = theme_c.clone();
                    let tmc = toggle_meta_rc.clone();
                    let mvc = move_active_rc.clone();
                    let rmc = rm_tag_rc.clone();
                    let olc = open_link_rc.clone();
                    return view_entity.update(cx, |_, cx| {
                        centered_editor_row(reading_width, render_editor_header(
                            ti, tgi, title_focused, RICH_BLOCK_GUTTER_PAD, &n, &nb, metadata_expanded, editable, locale, &tm, cx,
                            tmc, mvc, rmc, olc,
                        ))
                    });
                }
                if item_idx <= blocks_len {
                    let block_idx = item_idx - 1;
                    let bi = block_input.clone();
                    let tm = theme_c.clone();
                    let ff = base_font_family.clone();
                    let sc = sel_rc.clone();
                    let dhc = drag_hover_rc.clone();
                    let bmc = block_menu_rc.clone();
                    let cc = chk_rc.clone();
                    let ic = img_rc.clone();
                    let lc = open_link_rc.clone();
                    let cmc = ctx_menu_rc.clone();
                    let cpc = copy_list_rc.clone();
                    let tac = table_act_rc.clone();
                    let fq = find_query_s.clone();
                    let aocc = active_occ.clone();
                    let pdf_cb_item = pdf_cb_c.clone();
                    let pdf_previews_item = pdf_previews_c.clone();
                    let note_item = note_c.clone();
                    return view_entity.update(cx, |this, cx| {
                        let Some(block) = (block_at)(this, block_idx) else {
                            return div().into_any_element();
                        };
                        let highlight = (is_find_match)(this, block_idx);
                        let img = if let RichBlock::InlineImage { ref_id, .. } = block.as_ref() {
                            (cached_image)(this, ref_id)
                        } else {
                            None
                        };
                        let pdf_preview = if let RichBlock::InlinePdf { pdf_ref, .. } = block.as_ref() {
                            note_item
                                .attachments
                                .values()
                                .find(|a| crate::views::shell_pdf::attachment_matches_pdf_ref(a, pdf_ref))
                                .and_then(|a| pdf_previews_item.iter().find(|p| p.file_id == a.file_id))
                        } else {
                            None
                        };
                        let multi_selected = multi_sel_range
                            .is_some_and(|(lo, hi)| block_idx >= lo && block_idx <= hi);
                        centered_editor_row(reading_width, div().w_full().min_w_0().pb_1().child(render_rich_block(
                            block_idx,
                            block.as_ref(),
                            body_focused && active_block_idx == block_idx,
                            RichBlockStyle {
                                base_font_size,
                                base_font_family: ff.as_deref(),
                                highlight_match: highlight,
                                editable,
                                locale,
                                image_loading,
                                max_image_width,
                                find_query: fq.as_deref(),
                                is_active_find_block: aocc
                                    .as_ref()
                                    .is_some_and(|o| o.block_idx == block_idx),
                                active_find_cell: aocc
                                    .as_ref()
                                    .filter(|o| o.block_idx == block_idx)
                                    .and_then(|o| o.table_cell),
                                multi_selected,
                                focus_dimmed: body_focused && rich_focus_dim && active_block_idx != block_idx && !multi_selected,
                                show_gutter: true,
                            },
                            active_table_cell.filter(|_| active_block_idx == block_idx),
                            &bi,
                            img,
                            pdf_preview,
                            &tm,
                            cx,
                            move |this, i, cell, ev, w, cx| sc(this, i, cell, ev, w, cx),
                            move |this, i, ev, cx| dhc(this, i, ev, cx),
                            move |this, i, x, y, cx| bmc(this, i, x, y, cx),
                            move |this, i, cx| cc(this, i, cx),
                            move |this, t, r, cx| ic(this, t, r, cx),
                            Some(&pdf_cb_item),
                            move |this, u, cx| lc(this, u, cx),
                            move |this, target, lnk, x, y, cx| cmc(this, target, lnk, x, y, cx),
                            move |this, txt, cx| cpc(this, txt, cx),
                            move |this, i, act, cx| tac(this, (i, act), cx),
                        )))
                    });
                }
                let n = note_c.clone();
                let inline_refs_att = inline_pdf_refs_c.clone();
                let tm = theme_c.clone();
                let ic = img_rc.clone();
                let oac = open_att_rc.clone();
                let sac = save_att_rc.clone();
                let rac = rm_att_rc.clone();
                let pcb = pdf_cb_c.clone();
                let pdf_previews_att = pdf_previews_c.clone();
                view_entity.update(cx, |_, cx| {
                    centered_editor_row(
                        reading_width,
                        render_attachments_section(
                            &n,
                            &inline_refs_att,
                            RICH_BLOCK_GUTTER_PAD,
                            max_image_width,
                            editable,
                            locale,
                            &tm,
                            cx,
                            ic,
                            oac,
                            sac,
                            rac,
                            &pcb,
                            &pdf_previews_att,
                        ),
                    )
                })
            })
            .flex_1()
            .w_full()
            .min_w_0()
            .h_full();

            let blank_click_cb: RcBlankClickCb<T> = cb.on_body_blank_click.into();
            let rm_blk_cb = Rc::new(cb.on_remove_block);
            let del_sel_cb = Rc::new(cb.on_delete_rich_selection);
            let has_multi_sel =
                editable && ui.rich_selection.as_ref().is_some_and(RichBlockSelection::is_multi_block);
            let can_del_nontext = editable
                && active_table_cell.is_none()
                && state.editor_doc.block(active_block_idx).is_some_and(|b| {
                    matches!(
                        b,
                        RichBlock::HorizontalRule
                            | RichBlock::InlineImage { .. }
                            | RichBlock::InlinePdf { .. }
                            | RichBlock::Table { .. }
                    )
                });
            div()
                .id("editor-body-scroll")
                .key_context("EditorBody")
                .track_focus(&ui.body_focus)
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .px_6()
                .py_5()
                .flex()
                .flex_col()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, w, cx| {
                        blank_click_cb(this, ev, w, cx);
                    }),
                )
                .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                    let key = ev.keystroke.key.as_str();
                    let mods = ev.keystroke.modifiers;
                    if (mods.control || mods.platform) && !mods.alt && key == "c" {
                        copy_active_rc(this, mods.shift, cx);
                        cx.stop_propagation();
                    } else if has_multi_sel && (mods.control || mods.platform) && !mods.alt && key == "x" {
                        del_sel_cb(this, true, w, cx);
                        cx.stop_propagation();
                    } else if (mods.control || mods.platform) && !mods.alt && key == "a" {
                        select_all_cb(this, cx);
                        cx.stop_propagation();
                    } else if key == "escape" && !mods.alt && !mods.control && !mods.platform {
                        clear_sel_cb(this, cx);
                    } else if has_multi_sel
                        && !mods.alt
                        && (key == "backspace" || key == "delete")
                    {
                        del_sel_cb(this, false, w, cx);
                        cx.stop_propagation();
                    } else if can_del_nontext
                        && !mods.alt
                        && !mods.control
                        && !mods.platform
                        && (key == "backspace" || key == "delete")
                    {
                        rm_blk_cb(this, active_block_idx, w, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(virtual_list)
                .into_any_element()
        }
    };

    let drop_cb = Rc::new(cb.on_drop_files);
    let toolbar_float_rc = on_toolbar_rc.clone();
    let mut drop_pane = div()
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .when(editable, |el| {
            el.on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                drop_cb(this, paths, cx);
            }))
        })
        .child(main_pane);
    if show_floating_sel {
        drop_pane = drop_pane.child(render_floating_selection_toolbar(
            locale,
            theme,
            cx,
            toolbar_float_rc,
        ));
    }
    if let Some(slash_state) = &ui.slash_menu {
        drop_pane = drop_pane.child(render_slash_command_menu(
            slash_state,
            locale,
            theme,
            cx,
            cb.on_apply_slash_cmd,
            cb.on_dismiss_editor_popups,
        ));
    } else if let Some(tag_state) = &ui.tag_suggest {
        drop_pane = drop_pane.child(render_tag_suggest_menu(
            tag_state,
            &tag_suggestions_src,
            locale,
            theme,
            cx,
            cb.on_apply_tag_suggest,
            cb.on_dismiss_editor_popups,
        ));
    }

    let mut body_row = div().relative().flex_1().min_w_0().min_h_0().flex().child(drop_pane);
    let md_cursor = ui.md_input.read(cx).cursor_offset();
    let outline_open = ui.md_outline_open;
    let tasks_open = state.note_todo_drawer_open;
    if !zen && (outline_open || tasks_open) {
        let outline_width = if outline_open { 220.0 } else { 0.0 };
        let tasks_width = if tasks_open { 270.0 } else { 0.0 };
        let min_body = if state.editor_mode == EditorMode::MarkdownSplit { 560.0 } else { 360.0 };
        let stacked = layout.width - outline_width - tasks_width < min_body;
        let mut panels = div().flex().h_full().flex_none().when(stacked, |el| {
            el.absolute().top_0().right_0().w(px(if tasks_open { tasks_width } else { outline_width }))
                .flex_col().occlude().shadow(theme.modal_shadow())
        });
        let panel = |width: f32| {
            div().min_h_0()
                .when(stacked, |el| el.w_full().flex_1())
                .when(!stacked, |el| el.w(px(width)).h_full())
        };
        if outline_open {
            let outline_el = if is_md_mode {
                render_md_outline_panel(state, md_cursor, theme, cx, cb.on_jump_outline)
            } else {
                render_rich_outline_panel(
                    state,
                    ui.active_block_idx,
                    theme,
                    cx,
                    cb.on_jump_rich_outline,
                )
            };
            panels = panels.child(panel(outline_width).child(outline_el));
        }
        if tasks_open {
            panels = panels.child(panel(tasks_width).child(render_note_todo_drawer(
                &note.object_id,
                state,
                &ui.linked_todo_input,
                theme,
                cx,
                move |this, cx| on_toolbar_rc(this, EditorToolbarAction::ToggleNoteTodos, cx),
                cb.on_toggle_linked_todo.into(),
                cb.on_add_linked_todo,
                cb.on_convert_todo_to_note.into(),
            )));
        }
        body_row = body_row.child(panels);
    }

    root = root.child(body_row);
    if zen {
    } else if is_md_mode {
        let heading_count = state.cached_markdown_outline().len();
        root = root.child(render_md_status_bar(
            state, ui, md_cursor, heading_count, layout.width, theme, cx,
            cb.on_toggle_md_focus, cb.on_toggle_md_outline, cb.on_toggle_md_sync,
        ));
    } else {
        root = root.child(render_rich_status_bar(
            state,
            ui,
            layout.width,
            theme,
            cx,
            cb.on_toggle_md_focus,
            cb.on_toggle_md_outline,
        ));
    }
    root.children(menu).into_any_element()
}

pub(crate) fn is_rich_body_edit_active(
    window_active: bool,
    modal_open: bool,
    body_focused: bool,
    block_input_focused: bool,
) -> bool {
    window_active && !modal_open && (body_focused || block_input_focused)
}

/// Returns `true` when `x` is left or right of the text in the `width`-wide column centered in
/// `viewport`. The gutter that holds the block handle counts as beside the text.
pub(crate) fn is_beside_text(
    x: gpui::Pixels,
    viewport: gpui::Bounds<gpui::Pixels>,
    width: f32,
) -> bool {
    let half = viewport.size.width.min(px(width)) / 2.0;
    let center = viewport.center().x;
    x < center - half + px(RICH_BLOCK_GUTTER_PAD) || x > center + half
}

/// Returns `true` when `pos` lies beside the `column_width`-wide column centered in `viewport`,
/// or below `content_bottom`, the bottom edge of the last item when it is on screen.
pub(crate) fn is_blank_point(
    pos: gpui::Point<gpui::Pixels>,
    viewport: gpui::Bounds<gpui::Pixels>,
    column_width: f32,
    content_bottom: Option<gpui::Pixels>,
) -> bool {
    let half = viewport.size.width.min(px(column_width)) / 2.0;
    let center = viewport.center().x;
    pos.x < center - half
        || pos.x > center + half
        || content_bottom.is_some_and(|bottom| pos.y > bottom)
}

pub(crate) fn editor_body_click_hits_block(
    block_input_focused: bool,
    block_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    click: &gpui::Point<gpui::Pixels>,
) -> bool {
    if !block_input_focused {
        return false;
    }
    block_bounds.is_some_and(|bounds| bounds.contains(click))
}

#[cfg(test)]
mod tests {
    use super::{
        editor_body_click_hits_block, is_beside_text, is_blank_point, is_rich_body_edit_active,
    };
    use gpui::{Bounds, point, px, size};

    #[test]
    fn rich_body_edit_requires_active_window_no_modal_and_focus() {
        assert!(is_rich_body_edit_active(true, false, true, false));
        assert!(is_rich_body_edit_active(true, false, false, true));
        assert!(is_rich_body_edit_active(true, false, true, true));

        assert!(!is_rich_body_edit_active(false, false, true, true));
        assert!(!is_rich_body_edit_active(true, true, true, true));
        assert!(!is_rich_body_edit_active(true, false, false, false));
    }

    #[test]
    fn beside_text_covers_margins_pane_padding_and_block_gutter() {
        // A 1000px list holds an 800px column at x = 200..=1000, with text from x = 228.
        let wide = Bounds::new(point(px(100.0), px(0.0)), size(px(1000.0), px(500.0)));
        assert!(is_beside_text(px(150.0), wide, 800.0));
        assert!(is_beside_text(px(210.0), wide, 800.0));
        assert!(!is_beside_text(px(230.0), wide, 800.0));
        assert!(!is_beside_text(px(990.0), wide, 800.0));
        assert!(is_beside_text(px(1050.0), wide, 800.0));
        // A narrow list is all column; only the gutter and the pane padding are beside the text.
        let narrow = Bounds::new(point(px(100.0), px(0.0)), size(px(500.0), px(500.0)));
        assert!(is_beside_text(px(110.0), narrow, 800.0));
        assert!(!is_beside_text(px(130.0), narrow, 800.0));
        assert!(is_beside_text(px(90.0), narrow, 800.0));
        assert!(is_beside_text(px(610.0), narrow, 800.0));
    }

    #[test]
    fn blank_point_is_beside_the_column_or_below_the_last_item() {
        // A 1000px viewport holds an 800px column at x = 200..=1000.
        let viewport = Bounds::new(point(px(100.0), px(0.0)), size(px(1000.0), px(500.0)));
        let bottom = Some(px(300.0));
        assert!(is_blank_point(point(px(150.0), px(100.0)), viewport, 800.0, bottom));
        assert!(is_blank_point(point(px(1050.0), px(100.0)), viewport, 800.0, bottom));
        assert!(!is_blank_point(point(px(210.0), px(100.0)), viewport, 800.0, bottom));
        assert!(!is_blank_point(point(px(600.0), px(300.0)), viewport, 800.0, bottom));
        assert!(is_blank_point(point(px(600.0), px(310.0)), viewport, 800.0, bottom));
        assert!(!is_blank_point(point(px(600.0), px(490.0)), viewport, 800.0, None));
    }

    #[test]
    fn body_click_hits_focused_block_only_inside_input_bounds() {
        let bounds = Bounds::new(point(px(10.0), px(20.0)), size(px(100.0), px(30.0)));
        assert!(editor_body_click_hits_block(
            true,
            Some(bounds),
            &point(px(50.0), px(30.0)),
        ));
        assert!(!editor_body_click_hits_block(
            true,
            Some(bounds),
            &point(px(50.0), px(80.0)),
        ));
        assert!(!editor_body_click_hits_block(
            false,
            Some(bounds),
            &point(px(50.0), px(30.0)),
        ));
        assert!(!editor_body_click_hits_block(
            true,
            None,
            &point(px(50.0), px(30.0)),
        ));
    }
}
