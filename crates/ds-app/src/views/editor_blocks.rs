//! Rich block rendering (with multi-run inline spans, cards, tables,
//! and IME-enabled `TextInput` overlay for the active block).

use crate::i18n_ui::UiLocale;
use crate::pdf_cache::PdfInlinePreviewState;
use crate::rich_model::{BlockAlign, RichBlock};
use crate::state::CachedImageEntry;
use crate::text_input::TextInput;
use crate::theme::{DsTheme, resolve_editor_font};
use crate::views::editor_block_cards::{
    code_block_font_size, heading_font_size, table_cell_font_size, render_blockquote_card, render_code_block_card, render_inline_image_card,
    render_table_card,
};
use crate::views::editor_block_runs::{render_highlighted_text, render_runs};
use crate::i18n_ui::UiLocaleExt;
use crate::views::editor_body::EditorCtxTarget;
use crate::views::pdf_viewer::{PdfInlineCallbacks, render_inline_pdf_card};
use crate::views::widgets::{hint, svg_icon};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Entity, FontFeatures, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use std::sync::Arc;

/// Left padding (px) for rich blocks so the block handle sits in the `4..24px` gutter while content aligns at `28px`.
pub(crate) const RICH_BLOCK_GUTTER_PAD: f32 = 28.0;
/// Left/right horizontal content padding (px) when the rich-text block gutter is hidden (Markdown/split modes).
pub(crate) const EDITOR_CONTENT_PAD: f32 = 8.0;

/// Keep selection and editing aligned with the type scale of the rendered block.
pub(super) fn set_block_font(
    input: &mut TextInput,
    block: &RichBlock,
    size: f32,
    family: Option<String>,
    cx: &mut Context<TextInput>,
) {
    let (size, family) = match block {
        RichBlock::Heading { level, .. } => (heading_font_size(*level, size), family),
        RichBlock::CodeBlock { .. } => (code_block_font_size(size), Some("Consolas".to_owned())),
        RichBlock::Table { .. } => (table_cell_font_size(size), family),
        _ => (size, family),
    };
    input.font_weight = if matches!(block, RichBlock::Heading { .. }) {
        FontWeight::BOLD
    } else {
        FontWeight::NORMAL
    };
    input.set_font_size(size, cx);
    input.set_font_family(family, cx);
}

pub(super) fn load_block_input(
    input: &mut TextInput,
    block: &RichBlock,
    cell: Option<(usize, usize)>,
    size: f32,
    family: Option<String>,
    cx: &mut Context<TextInput>,
) {
    let text = match (block, cell) {
        (RichBlock::Table { rows, .. }, Some((r, c))) => {
            rows.get(r).and_then(|row| row.get(c)).cloned().unwrap_or_default()
        }
        _ => block.plain_text(),
    };
    let is_table_cell = matches!((block, cell), (RichBlock::Table { .. }, Some(_)));
    let runs = block.runs().map(|runs| Arc::new(runs.to_vec()));
    input.table_cell_mode = is_table_cell;
    input.set_soft_wrap(true);
    input.set_multiline(matches!(block, RichBlock::CodeBlock { .. } | RichBlock::Blockquote { .. }) || is_table_cell);
    set_block_font(input, block, size, family, cx);
    if matches!((block, cell), (RichBlock::Table { .. }, Some((0, _)))) {
        input.font_weight = FontWeight::SEMIBOLD;
    }
    input.set_text_and_runs(text, runs, cx);
}

/// Typography & locale configuration passed to [`render_rich_block`].
#[derive(Clone, Copy)]
pub struct RichBlockStyle<'a> {
    pub base_font_size: f32,
    pub base_font_family: Option<&'a str>,
    pub highlight_match: bool,
    pub editable: bool,
    pub locale: UiLocale,
    pub image_loading: bool,
    pub max_image_width: f32,
    pub find_query: Option<&'a str>,
    pub is_active_find_block: bool,
    pub active_find_cell: Option<(usize, usize)>,
    pub multi_selected: bool,
    pub focus_dimmed: bool,
    pub show_gutter: bool,
}

fn block_gutter_badge(block: &RichBlock) -> &'static str {
    match block {
        RichBlock::Paragraph { .. } => "¶",
        RichBlock::Heading { level: 1, .. } => "H1",
        RichBlock::Heading { level: 2, .. } => "H2",
        RichBlock::Heading { level: 3, .. } => "H3",
        RichBlock::Heading { .. } => "H",
        RichBlock::BulletItem { .. } => "•",
        RichBlock::OrderedItem { .. } => "1.",
        RichBlock::ChecklistItem { .. } => "☐",
        RichBlock::Table { .. } => "⊞",
        RichBlock::CodeBlock { .. } => "<>",
        RichBlock::Blockquote { .. } => ">",
        RichBlock::HorizontalRule => "—",
        RichBlock::InlineImage { .. } => "□",
        RichBlock::InlinePdf { .. } => "PDF",
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_rich_block<T: 'static>(
    idx: usize,
    block: &RichBlock,
    is_active: bool,
    style: RichBlockStyle<'_>,
    active_table_cell: Option<(usize, usize)>,
    block_input: &Entity<TextInput>,
    cached_img: Option<CachedImageEntry>,
    pdf_preview: Option<&PdfInlinePreviewState>,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_select: impl Fn(&mut T, usize, Option<(usize, usize)>, &MouseDownEvent, &mut Window, &mut Context<T>) + Clone + 'static,
    on_drag_hover: impl Fn(&mut T, usize, &MouseMoveEvent, &mut Context<T>) + Clone + 'static,
    on_open_block_menu: impl Fn(&mut T, usize, f32, f32, &mut Context<T>) + Clone + 'static,
    on_toggle_check: impl Fn(&mut T, usize, &mut Context<T>) + 'static,
    on_open_image: impl Fn(&mut T, String, String, &mut Context<T>) + 'static,
    pdf_cb: Option<&PdfInlineCallbacks<T>>,
    on_open_link: impl Fn(&mut T, String, &mut Context<T>) + Clone + 'static,
    on_context_menu: impl Fn(&mut T, EditorCtxTarget, Option<String>, f32, f32, &mut Context<T>) + Clone + 'static,
    on_copy_text: impl Fn(&mut T, String, &mut Context<T>) + Clone + 'static,
    on_table_action: impl Fn(&mut T, usize, crate::rich_table::TableAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let ctx_wrap = on_context_menu.clone();
    let mut active_bg = theme.primary_soft;
    active_bg.a = active_bg.a.min(0.42);
    let mut multi_bg = theme.primary;
    multi_bg.a = 0.24;
    let gutter_pad = if style.show_gutter {
        RICH_BLOCK_GUTTER_PAD
    } else {
        EDITOR_CONTENT_PAD
    };
    let show_handle = style.show_gutter && is_active && active_table_cell.is_none();
    let mut wrapper = div()
        .id(("ed-block", idx))
        .relative()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .pl(px(gutter_pad))
        .pr_2()
        .py_1()
        .rounded(px(6.0))
        .when(style.focus_dimmed, |el| el.opacity(0.42))
        .bg(if style.highlight_match {
            theme.warning_soft
        } else if style.multi_selected && !is_active {
            multi_bg
        } else if is_active && active_table_cell.is_none() {
            active_bg
        } else {
            gpui::transparent_black()
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener({
                let sel = on_select.clone();
                move |this, ev: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    sel(this, idx, None, ev, w, cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
            if ev.pressed_button == Some(MouseButton::Left) {
                on_drag_hover(this, idx, ev, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                ctx_wrap(
                    this,
                    EditorCtxTarget::Block(idx),
                    None,
                    f32::from(ev.position.x),
                    f32::from(ev.position.y),
                    cx,
                );
            }),
        );
    if show_handle {
        let badge = block_gutter_badge(block);
        let tip = style.locale.pick("Block menu", "块菜单 / 转换格式");
        wrapper = wrapper.child(
            div()
                .id(("ed-gutter", idx))
                .absolute()
                .left(px(4.0))
                .top(px(5.0))
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .bg(theme.card_bg)
                .border_1()
                .border_color(theme.border)
                .hover(|s| s.bg(theme.primary_soft).border_color(theme.primary_border))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.primary)
                .tooltip(hint(tip))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener({
                        let open = on_open_block_menu.clone();
                        move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            open(
                                this,
                                idx,
                                f32::from(ev.position.x),
                                f32::from(ev.position.y),
                                cx,
                            );
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        on_open_block_menu(
                            this,
                            idx,
                            f32::from(ev.position.x),
                            f32::from(ev.position.y),
                            cx,
                        );
                    }),
                )
                .child(badge),
        );
    }

    let base_font_size = style.base_font_size;
    let base_font_family = theme.reading_family(style.base_font_family);

    match block {
        RichBlock::Paragraph {
            runs,
            align,
            indent,
        } => {
            if !is_active && runs.iter().all(|r| r.text.trim().is_empty()) {
                return wrapper.py_0().h(px(10.0)).into_any_element();
            }
            let content = if is_active {
                block_input.clone().into_any_element()
            } else {
                render_runs(
                    runs,
                    base_font_size,
                    base_font_family,
                    false,
                    *align,
                    style.find_query,
                    style.is_active_find_block,
                    theme,
                    cx,
                    on_open_link,
                    on_context_menu,
                )
            };
            wrapper
                .pl(px(gutter_pad + f32::from(*indent) * 24.0))
                .child(content)
        }
        RichBlock::Heading { level, runs, align } => {
            let size = heading_font_size(*level, base_font_size);
            let content = if is_active {
                block_input.clone().into_any_element()
            } else {
                render_runs(
                    runs,
                    size,
                    base_font_family,
                    true,
                    *align,
                    style.find_query,
                    style.is_active_find_block,
                    theme,
                    cx,
                    on_open_link,
                    on_context_menu,
                )
            };
            let styled = match level {
                _ if idx == 0 => wrapper,
                1 => wrapper.mt_4(),
                2 => wrapper.mt_3(),
                _ => wrapper.mt_2(),
            };
            styled.child(content)
        }
        RichBlock::BulletItem { runs, indent } => {
            let content = if is_active {
                block_input.clone().into_any_element()
            } else {
                render_runs(
                    runs,
                    base_font_size,
                    base_font_family,
                    false,
                    BlockAlign::Left,
                    style.find_query,
                    style.is_active_find_block,
                    theme,
                    cx,
                    on_open_link,
                    on_context_menu,
                )
            };
            let dot_mt = (base_font_size * theme.body_leading() / 2.0 - 3.0).round();
            let bullet = if *indent == 0 {
                div().w(px(6.0)).h(px(6.0)).mt(px(dot_mt)).rounded_full().flex_none().bg(theme.primary)
            } else {
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .mt(px(dot_mt))
                    .rounded_full()
                    .flex_none()
                    .border_1()
                    .border_color(theme.primary)
            };
            wrapper.pl(px(gutter_pad + f32::from(*indent) * 24.0)).child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap_2p5()
                    .child(bullet)
                    .child(div().flex_1().min_w_0().child(content)),
            )
        }
        RichBlock::OrderedItem {
            index,
            runs,
            indent,
        } => {
            let content = if is_active {
                block_input.clone().into_any_element()
            } else {
                render_runs(
                    runs,
                    base_font_size,
                    base_font_family,
                    false,
                    BlockAlign::Left,
                    style.find_query,
                    style.is_active_find_block,
                    theme,
                    cx,
                    on_open_link,
                    on_context_menu,
                )
            };
            wrapper.pl(px(gutter_pad + f32::from(*indent) * 24.0)).child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .min_w(px(22.0))
                            .text_right()
                            .flex_none()
                            .font(resolve_editor_font(base_font_family))
                            .font_features(FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])))
                            .text_size(px(base_font_size))
                            .line_height(gpui::relative(theme.body_leading()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .child(format!("{index}.")),
                    )
                    .child(div().flex_1().min_w_0().child(content)),
            )
        }
        RichBlock::ChecklistItem { checked, text } => {
            let content = if is_active {
                block_input.clone().into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .w_full()
                    .font(resolve_editor_font(base_font_family))
                    .text_size(px(base_font_size))
                    .line_height(gpui::relative(theme.body_leading()))
                    .text_color(if *checked { theme.muted } else { theme.text })
                    .when(*checked, |el| el.line_through())
                    .child(render_highlighted_text(
                        text,
                        style.find_query,
                        style.is_active_find_block,
                        theme,
                    ))
                    .into_any_element()
            };
            let editable = style.editable;
            let chk_mt = (base_font_size * theme.body_leading() / 2.0 - 8.0).round();
            wrapper.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap_2p5()
                    .child(
                        div()
                            .id(("ed-chk", idx))
                            .mt(px(chk_mt))
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_none()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if *checked { theme.primary } else { theme.border })
                            .bg(if *checked { theme.primary } else { theme.editor_bg })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(editable, |el| el.cursor_pointer())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if editable {
                                    on_toggle_check(this, idx, cx);
                                }
                            }))
                            .when(*checked, |el| el.child(svg_icon("icons/check.svg", 11.0, theme.primary_fg))),
                    )
                    .child(div().flex_1().min_w_0().child(content)),
            )
        }
        RichBlock::Table { rows, alignments } => wrapper.child(render_table_card(
            idx,
            rows,
            alignments,
            is_active,
            style.editable && style.show_gutter,
            active_table_cell,
            block_input,
            base_font_size,
            base_font_family,
            style.locale,
            (style.find_query, style.active_find_cell),
            theme,
            cx,
            on_select,
            on_context_menu,
            on_table_action,
        )),
        RichBlock::CodeBlock { language, code } => wrapper.child(render_code_block_card(
            idx,
            language,
            code,
            is_active,
            block_input,
            base_font_size,
            style.locale,
            (style.find_query, style.is_active_find_block),
            theme,
            cx,
            on_copy_text,
        )),
        RichBlock::Blockquote { text } => wrapper.child(render_blockquote_card(
            text,
            is_active,
            block_input,
            base_font_size,
            base_font_family,
            (style.find_query, style.is_active_find_block),
            theme,
        )),
        RichBlock::HorizontalRule => wrapper.child(div().my_3().h(px(1.0)).w_full().bg(theme.divider)),
        RichBlock::InlineImage {
            ref_id,
            alt,
            width_px,
        } => wrapper.child(render_inline_image_card(
            idx,
            (ref_id, alt, *width_px),
            cached_img,
            (style.locale, style.image_loading, style.max_image_width),
            theme,
            cx,
            on_open_image,
        )),
        RichBlock::InlinePdf { pdf_ref, filename } => {
            let content = if let (Some(preview), Some(callbacks)) = (pdf_preview, pdf_cb) {
                render_inline_pdf_card(
                    idx,
                    preview,
                    style.max_image_width,
                    style.locale,
                    theme,
                    cx,
                    callbacks,
                )
            } else {
                let label = if filename.trim().is_empty() {
                    pdf_ref.as_str()
                } else {
                    filename.as_str()
                };
                div()
                    .w_full()
                    .max_w(px(style.max_image_width.max(260.0)))
                    .px_3()
                    .py_2p5()
                    .rounded(px(10.0))
                    .bg(theme.card_bg)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(svg_icon("icons/file-pdf.svg", 16.0, theme.primary))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(theme.text_secondary)
                            .child(format!("{label} (PDF)")),
                    )
                    .into_any_element()
            };
            wrapper.child(content)
        }
    }
    .into_any_element()
}
