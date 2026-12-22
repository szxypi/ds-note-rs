//! Markdown source editor, styled Markdown preview, and 50/50 live split panes.

use crate::i18n_ui::UiLocaleExt;
use crate::pdf_cache::PdfInlinePreviewState;
use crate::rich_model::RichBlock;
use crate::rich_selection::RichBlockSelection;
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::editor_blocks::{EDITOR_CONTENT_PAD, RichBlockStyle, render_rich_block};
use crate::views::editor_body::{
    EditorCtxTarget, EditorUiState, RcDragHoverBlockCb, RcEditorCtxCb, RcSelectBlockCb,
    render_attachments_section, render_editor_header,
};
use crate::views::pdf_viewer::PdfInlineCallbacks;
use crate::views::widgets::{RcArgCb, RcClickCb, RcTwoArgCb};
use ds_types::id::ObjectId;
use ds_types::models::Note;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px,
};

/// Shared `Rc` callbacks used by the Markdown edit/preview/split panes.
pub struct MdPaneCallbacks<'a, T: 'static> {
    pub on_toggle_meta: RcClickCb<T>,
    pub on_move_active_note: RcClickCb<T>,
    pub on_remove_tag: RcArgCb<T, String>,
    pub on_open_link: RcArgCb<T, String>,
    pub on_toggle_check: RcArgCb<T, usize>,
    pub on_open_image: RcTwoArgCb<T, String, String>,
    pub on_open_attachment: RcTwoArgCb<T, ObjectId, String>,
    pub on_save_attachment: RcTwoArgCb<T, ObjectId, String>,
    pub on_remove_attachment: RcArgCb<T, ObjectId>,
    pub pdf_previews: &'a [PdfInlinePreviewState],
    pub pdf_cb: PdfInlineCallbacks<T>,
    pub on_select_block: RcSelectBlockCb<T>,
    pub on_drag_hover_block: RcDragHoverBlockCb<T>,
    pub on_editor_context_menu: RcEditorCtxCb<T>,
    pub on_copy_text: RcArgCb<T, String>,
}

/// Renders the standalone scrollable Markdown source editor pane.
#[allow(clippy::too_many_arguments)]
pub fn render_markdown_edit_pane<T: 'static>(
    state: &AppState,
    ui: &EditorUiState,
    note: &Note,
    nb_name: &str,
    editable: bool,
    theme: &DsTheme,
    window: &Window,
    cx: &mut Context<T>,
    cb: MdPaneCallbacks<T>,
) -> AnyElement {
    let header = render_md_header(state, ui, note, nb_name, editable, theme, window, cx, &cb);
    let ctx_cb = cb.on_editor_context_menu.clone();
    let mut inner = div()
        .w_full()
        .min_w_0()
        .max_w(px(theme.reading_width(state.settings.font_size)))
        .overflow_x_hidden()
        .flex()
        .flex_col()
        .gap_3()
        .child(header)
        .child(render_md_source_canvas(ui));
    if !note.attachments.is_empty() {
        let max_pdf_w = (theme.reading_width(state.settings.font_size) - (EDITOR_CONTENT_PAD + 8.0))
            .clamp(560.0, 920.0);
        inner = inner.child(render_attachments_section(
            note,
            &[],
            EDITOR_CONTENT_PAD,
            max_pdf_w,
            editable,
            state.locale,
            theme,
            cx,
            cb.on_open_image,
            cb.on_open_attachment,
            cb.on_save_attachment,
            cb.on_remove_attachment,
            &cb.pdf_cb,
            cb.pdf_previews,
        ));
    }
    div()
        .id("md-edit-scroll")
        .key_context("EditorBody")
        .track_focus(&ui.body_focus)
        .track_scroll(&ui.md_edit_scroll)
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .px_6()
        .py_5()
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                ctx_cb(
                    this,
                    EditorCtxTarget::Text(String::new()),
                    None,
                    f32::from(ev.position.x),
                    f32::from(ev.position.y),
                    cx,
                );
            }),
        )
        .child(div().w_full().min_w_0().flex().justify_center().child(inner))
        .into_any_element()
}

/// Renders the styled Markdown preview pane using `state.editor_doc` with interactive checklists.
#[allow(clippy::too_many_arguments)]
pub fn render_markdown_preview_pane<T: 'static>(
    state: &mut AppState,
    ui: &EditorUiState,
    note: &Note,
    nb_name: &str,
    editable: bool,
    theme: &DsTheme,
    window: &Window,
    cx: &mut Context<T>,
    cb: MdPaneCallbacks<T>,
) -> AnyElement {
    let header = render_md_header(state, ui, note, nb_name, editable, theme, window, cx, &cb);
    let max_content_w = (theme.reading_width(state.settings.font_size) - (EDITOR_CONTENT_PAD + 8.0))
        .clamp(320.0, 920.0);
    let preview_body = render_md_preview_blocks(state, ui, note, editable, max_content_w, theme, window, cx, &cb);
    div()
        .id("md-preview-scroll")
        .track_scroll(&ui.md_preview_scroll)
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .px_6()
        .py_5()
        .child(
            div().w_full().min_w_0().flex().justify_center().child(
                div()
                    .w_full()
                    .min_w_0()
                    .max_w(px(theme.reading_width(state.settings.font_size)))
                    .overflow_x_hidden()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(header)
                    .child(preview_body),
            ),
        )
        .into_any_element()
}

/// Renders a 50/50 side-by-side Markdown Edit | Markdown Preview split pane.
#[allow(clippy::too_many_arguments)]
pub fn render_markdown_split_pane<T: 'static>(
    state: &mut AppState,
    ui: &EditorUiState,
    note: &Note,
    nb_name: &str,
    editable: bool,
    theme: &DsTheme,
    window: &Window,
    cx: &mut Context<T>,
    cb: MdPaneCallbacks<T>,
) -> AnyElement {
    let locale = state.locale;
    let header = render_md_header(state, ui, note, nb_name, editable, theme, window, cx, &cb);
    let max_content_w = (crate::views::shell_workspace::PaneWidths::new(state, window).editor * 0.5 - 48.0)
        .clamp(260.0, 820.0);
    let preview_body = render_md_preview_blocks(state, ui, note, editable, max_content_w, theme, window, cx, &cb);
    let ctx_edit = cb.on_editor_context_menu.clone();

    div()
        .key_context("EditorBody")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(div().px_6().pt_4().pb_2().min_w_0().child(header))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .border_t_1()
                .border_color(theme.divider)
                .flex()
                .child(
                    div()
                        .id("md-split-edit")
                        .track_focus(&ui.body_focus)
                        .track_scroll(&ui.md_split_edit_scroll)
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                ctx_edit(
                                    this,
                                    EditorCtxTarget::Text(String::new()),
                                    None,
                                    f32::from(ev.position.x),
                                    f32::from(ev.position.y),
                                    cx,
                                );
                            }),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(locale.pick("Markdown Source", "Markdown 源码")),
                        )
                        .child(render_md_source_canvas(ui)),
                )
                .child(div().w(px(1.0)).h_full().bg(theme.divider).flex_none())
                .child(
                    div()
                        .id("md-split-preview")
                        .track_scroll(&ui.md_split_preview_scroll)
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(locale.pick("Live Preview", "实时预览")),
                        )
                        .child(preview_body),
                ),
        )
        .into_any_element()
}

fn render_md_source_canvas(ui: &EditorUiState) -> gpui::Div {
    div()
        .flex_1()
        .w_full()
        .min_w_0()
        .min_h(px(420.0))
        .px_2()
        .py_1()
        .cursor_text()
        .child(ui.md_input.clone())
}

#[allow(clippy::too_many_arguments)]
fn render_md_header<T: 'static>(
    state: &AppState,
    ui: &EditorUiState,
    note: &Note,
    nb_name: &str,
    editable: bool,
    theme: &DsTheme,
    window: &Window,
    cx: &mut Context<T>,
    cb: &MdPaneCallbacks<T>,
) -> AnyElement {
    let title_focused = window.is_window_active()
        && state.active_modal.is_none()
        && ui.title_input.read(cx).focus_handle.is_focused(window);
    render_editor_header(
        ui.title_input.clone(),
        ui.tag_input.clone(),
        title_focused,
        EDITOR_CONTENT_PAD,
        note,
        nb_name,
        state.metadata_expanded,
        editable,
        state.locale,
        theme,
        cx,
        cb.on_toggle_meta.clone(),
        cb.on_move_active_note.clone(),
        cb.on_remove_tag.clone(),
        cb.on_open_link.clone(),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_md_preview_blocks<T: 'static>(
    state: &mut AppState,
    ui: &EditorUiState,
    note: &Note,
    editable: bool,
    max_content_w: f32,
    theme: &DsTheme,
    window: &Window,
    cx: &mut Context<T>,
    cb: &MdPaneCallbacks<T>,
) -> gpui::Div {
    let base_font_size = f32::from(state.settings.font_size.clamp(12, 32));
    let base_font_family = state.settings.editor_font_family.clone();
    let preview_focused = window.is_window_active()
        && state.active_modal.is_none()
        && ui.block_input.read(cx).focus_handle.is_focused(window);
    let find_active = state.find_in_note_open && !state.find_in_note_query.trim().is_empty();
    if find_active {
        state.ensure_find_cache();
    }
    let find_query_s = find_active.then(|| state.find_in_note_query.clone());
    let active_occ = find_active
        .then(|| {
            let total = state.find_cache.occurrences.len();
            (total > 0).then(|| state.find_cache.occurrences[state.find_match_index % total].clone())
        })
        .flatten();
    let blocks = state.editor_doc.blocks.clone();
    let multi_sel_range = ui
        .rich_selection
        .as_ref()
        .filter(|s| s.is_multi_block())
        .map(RichBlockSelection::block_range);
    let mut col = div().w_full().min_w_0().flex().flex_col().gap_2();

    for (idx, block) in blocks.iter().enumerate() {
        let img = if let RichBlock::InlineImage { ref_id, .. } = block.as_ref() {
            state.cached_image_with_dims(ref_id)
        } else {
            None
        };
        let pdf_preview = if let RichBlock::InlinePdf { pdf_ref, .. } = block.as_ref() {
            note.attachments
                .values()
                .find(|a| crate::views::shell_pdf::attachment_matches_pdf_ref(a, pdf_ref))
                .and_then(|a| cb.pdf_previews.iter().find(|p| p.file_id == a.file_id))
        } else {
            None
        };
        let sel_cb = cb.on_select_block.clone();
        let drag_cb = cb.on_drag_hover_block.clone();
        let chk_cb = cb.on_toggle_check.clone();
        let img_cb = cb.on_open_image.clone();
        let link_cb = cb.on_open_link.clone();
        let ctx_cb = cb.on_editor_context_menu.clone();
        let copy_cb = cb.on_copy_text.clone();
        let block_style = md_preview_block_style(
            base_font_size,
            base_font_family.as_deref(),
            state.find_cache.contains_block(idx),
            editable,
            state.locale,
            ui.hydrating_images,
            max_content_w,
            find_query_s.as_deref(),
            active_occ.as_ref(),
            idx,
            multi_sel_range,
        );
        col = col.child(render_rich_block(
            idx,
            block.as_ref(),
            preview_focused && ui.active_block_idx == idx,
            block_style,
            ui.active_table_cell.filter(|_| ui.active_block_idx == idx),
            &ui.block_input,
            img,
            pdf_preview,
            theme,
            cx,
            move |this, i, cell, ev, w, cx| sel_cb(this, i, cell, ev, w, cx),
            move |this, i, ev, cx| drag_cb(this, i, ev, cx),
            move |_, _, _, _, _| {},
            move |this, i, cx| chk_cb(this, i, cx),
            move |this, t, r, cx| img_cb(this, t, r, cx),
            Some(&cb.pdf_cb),
            move |this, u, cx| link_cb(this, u, cx),
            move |this, target, lnk, x, y, cx| ctx_cb(this, target, lnk, x, y, cx),
            move |this, txt, cx| copy_cb(this, txt, cx),
            move |_, _, _, _| {},
        ));
    }

    if !note.attachments.is_empty() {
        let inline_pdf_refs: Vec<String> = blocks
            .iter()
            .filter_map(|b| match b.as_ref() {
                RichBlock::InlinePdf { pdf_ref, .. } => Some(pdf_ref.clone()),
                _ => None,
            })
            .collect();
        col = col.child(render_attachments_section(
            note,
            &inline_pdf_refs,
            EDITOR_CONTENT_PAD,
            max_content_w,
            editable,
            state.locale,
            theme,
            cx,
            cb.on_open_image.clone(),
            cb.on_open_attachment.clone(),
            cb.on_save_attachment.clone(),
            cb.on_remove_attachment.clone(),
            &cb.pdf_cb,
            cb.pdf_previews,
        ));
    }
    col
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn md_preview_block_style<'a>(
    base_font_size: f32,
    base_font_family: Option<&'a str>,
    highlight_match: bool,
    editable: bool,
    locale: crate::i18n_ui::UiLocale,
    image_loading: bool,
    max_content_width: f32,
    find_query: Option<&'a str>,
    active_occ: Option<&crate::rich_find::BlockMatch>,
    idx: usize,
    multi_sel_range: Option<(usize, usize)>,
) -> RichBlockStyle<'a> {
    RichBlockStyle {
        base_font_size,
        base_font_family,
        highlight_match,
        editable,
        locale,
        image_loading,
        max_image_width: max_content_width,
        find_query,
        is_active_find_block: active_occ.is_some_and(|o| o.block_idx == idx),
        active_find_cell: active_occ
            .filter(|o| o.block_idx == idx)
            .and_then(|o| o.table_cell),
        multi_selected: multi_sel_range.is_some_and(|(lo, hi)| idx >= lo && idx <= hi),
        focus_dimmed: false,
        show_gutter: false,
    }
}

#[cfg(test)]
mod tests {
    use super::md_preview_block_style;
    use crate::i18n_ui::UiLocale;

    #[test]
    fn md_preview_block_style_hides_gutter_and_keeps_readonly_flag_false() {
        let ro = md_preview_block_style(
            16.0,
            None,
            true,
            false,
            UiLocale::En,
            false,
            640.0,
            Some("test"),
            None,
            0,
            None,
        );
        assert!(!ro.editable);
        assert!(!ro.show_gutter);
        assert!(ro.highlight_match);
        assert_eq!(ro.max_image_width, 640.0);
    }

    #[test]
    fn md_preview_block_style_forwards_editable_flag() {
        let rw = md_preview_block_style(
            16.0,
            None,
            false,
            true,
            UiLocale::En,
            false,
            820.0,
            None,
            None,
            0,
            None,
        );
        assert!(rw.editable);
    }
}
