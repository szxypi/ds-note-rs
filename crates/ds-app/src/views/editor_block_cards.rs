//! Beautified block card renderers for code blocks, tables, blockquotes, and inline images.

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::rich_model::BlockAlign;
use crate::rich_table::{MAX_TABLE_COLS, MAX_TABLE_ROWS, TableAction};
use crate::state::CachedImageEntry;
use crate::theme::{DsTheme, mono_font, resolve_editor_font};
use crate::views::editor_block_runs::render_highlighted_text;
use crate::views::editor_body::EditorCtxTarget;
use crate::views::editor_md_chrome::{parse_gfm_callout, render_gfm_callout};
use crate::views::editor_table_ui::render_table_toolbar;
use crate::views::widgets::{hint, svg_icon};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ObjectFit, ParentElement, StatefulInteractiveElement, Styled, StyledImage,
    Window, div, img, px,
};

use crate::text_input::TextInput;

/// Shared heading scale helper so RichBlock renderers and active block inputs stay aligned.
#[must_use]
pub(crate) fn heading_font_size(level: u8, base_font_size: f32) -> f32 {
    match level {
        1 => base_font_size + 9.0,
        2 => base_font_size + 5.5,
        3 => base_font_size + 3.0,
        _ => base_font_size + 1.5,
    }
}

/// Shared code-block font size helper so static view and active editing stay aligned.
#[must_use]
pub(crate) fn code_block_font_size(base_font_size: f32) -> f32 {
    (base_font_size - 1.5).max(14.0)
}

/// Shared table-cell font size helper so static view and active cell editing stay aligned.
#[must_use]
pub(crate) fn table_cell_font_size(base_font_size: f32) -> f32 {
    (base_font_size - 1.0).max(14.0)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_code_block_card<T: 'static>(
    idx: usize,
    language: &str,
    code: &str,
    is_active: bool,
    block_input: &Entity<TextInput>,
    base_font_size: f32,
    locale: UiLocale,
    (find_query, active_find): (Option<&str>, bool),
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_copy_text: impl Fn(&mut T, String, &mut Context<T>) + Clone + 'static,
) -> gpui::Div {
    let lang_label = if language.trim().is_empty() {
        locale.pick("Code", "代码").to_owned()
    } else {
        language.trim().to_owned()
    };
    let code_copy = code.to_owned();
    let content = if is_active {
        block_input.clone().into_any_element()
    } else {
        div()
            .w_full()
            .min_w_0()
            .child(render_highlighted_text(code, find_query, active_find, theme))
            .into_any_element()
    };
    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(10.0))
        .bg(theme.input_bg)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .px_3()
                .py_1p5()
                .bg(theme.control_bg)
                .border_b_1()
                .border_color(theme.divider)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(svg_icon("icons/code.svg", 13.0, theme.muted))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted)
                                .child(lang_label),
                        ),
                )
                .child(
                    div()
                        .id(("ed-code-copy", idx))
                        .px_2()
                        .py_0p5()
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.control_hover_bg))
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            on_copy_text(this, code_copy.clone(), cx);
                        }))
                        .child(svg_icon("icons/copy.svg", 12.0, theme.muted))
                        .child(locale.pick("Copy", "复制")),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .px_3p5()
                .py_3()
                .font(mono_font())
                .text_size(px(code_block_font_size(base_font_size)))
                .line_height(gpui::relative(1.55))
                .text_color(theme.text)
                .child(content),
        )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_table_card<T: 'static>(
    idx: usize,
    rows: &[Vec<String>],
    alignments: &[BlockAlign],
    is_active: bool,
    show_controls: bool,
    active_table_cell: Option<(usize, usize)>,
    block_input: &Entity<TextInput>,
    base_font_size: f32,
    base_font_family: Option<&str>,
    locale: UiLocale,
    (find_query, active_find_cell): (Option<&str>, Option<(usize, usize)>),
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_select: impl Fn(&mut T, usize, Option<(usize, usize)>, &MouseDownEvent, &mut Window, &mut Context<T>) + Clone + 'static,
    on_context_menu: impl Fn(&mut T, EditorCtxTarget, Option<String>, f32, f32, &mut Context<T>) + Clone + 'static,
    on_table_action: impl Fn(&mut T, usize, TableAction, &mut Context<T>) + Clone + 'static,
) -> gpui::Div {
    let cell_size = table_cell_font_size(base_font_size);
    let row_count = rows.len();
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut table = div()
        .flex_1()
        .min_w_0()
        .border_1()
        .border_color(if is_active { theme.primary_border } else { theme.border })
        .rounded(px(8.0))
        .overflow_hidden()
        .flex()
        .flex_col();
    for (r_idx, row) in rows.iter().enumerate() {
        let row_bg = if r_idx == 0 {
            theme.sidebar_bg
        } else if r_idx % 2 == 0 {
            theme.list_bg
        } else {
            theme.editor_bg
        };
        let mut row_el = div()
            .w_full()
            .min_w_0()
            .flex()
            .bg(row_bg)
            .when(r_idx + 1 < row_count, |el| {
                el.border_b_1()
                    .border_color(if r_idx == 0 { theme.border } else { theme.divider })
            });
        for (c_idx, cell) in row.iter().enumerate() {
            let align = alignments.get(c_idx).copied().unwrap_or(BlockAlign::Left);
            let is_cell_active = is_active && active_table_cell == Some((r_idx, c_idx));
            let is_cell_find_active = active_find_cell == Some((r_idx, c_idx));
            let sel = on_select.clone();
            let ctx_cell = on_context_menu.clone();
            let col_lbl = locale.pick("Col", "列");
            row_el = row_el.child(
                div()
                    .id(("ed-tbl-cell", (idx << 16) | (r_idx << 6) | c_idx))
                    .flex_1()
                    .min_w_0()
                    .min_h(px(30.0))
                    .overflow_hidden()
                    .px_3()
                    .py_1p5()
                    .when(c_idx + 1 < row.len(), |el| {
                        el.border_r_1().border_color(if is_cell_active {
                            theme.primary
                        } else {
                            theme.divider
                        })
                    })
                    .when(is_cell_active, |el| {
                        let mut cell_bg = theme.primary_soft;
                        cell_bg.a = cell_bg.a.min(0.42);
                        el.bg(cell_bg).border_1().border_color(theme.primary)
                    })
                    .cursor_text()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            sel(this, idx, Some((r_idx, c_idx)), ev, w, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            ctx_cell(
                                this,
                                EditorCtxTarget::TableCell(idx, r_idx, c_idx),
                                None,
                                f32::from(ev.position.x),
                                f32::from(ev.position.y),
                                cx,
                            );
                        }),
                    )
                    .child(if is_cell_active {
                        block_input.clone().into_any_element()
                    } else if cell.is_empty() && r_idx == 0 && show_controls {
                        div()
                            .w_full()
                            .min_w_0()
                            .min_h(px(20.0))
                            .font(resolve_editor_font(base_font_family))
                            .text_size(px(cell_size))
                            .line_height(gpui::relative(1.55))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_subtle)
                            .when(align == BlockAlign::Center, Styled::text_center)
                            .when(align == BlockAlign::Right, Styled::text_right)
                            .child(format!("{col_lbl} {}", c_idx + 1))
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .min_w_0()
                            .min_h(px(20.0))
                            .font(resolve_editor_font(base_font_family))
                            .text_size(px(cell_size))
                            .line_height(gpui::relative(1.55))
                            .font_weight(if r_idx == 0 {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(theme.text)
                            .when(align == BlockAlign::Center, Styled::text_center)
                            .when(align == BlockAlign::Right, Styled::text_right)
                            .child(render_highlighted_text(
                                cell,
                                find_query,
                                is_cell_find_active,
                                theme,
                            ))
                            .into_any_element()
                    }),
            );
        }
        table = table.child(row_el);
    }

    let mut container = div().w_full().min_w_0().flex().flex_col();
    if show_controls && is_active {
        container = container.child(render_table_toolbar(
            idx,
            row_count,
            col_count,
            active_table_cell,
            alignments,
            locale,
            theme,
            cx,
            on_table_action.clone(),
        ));
        let add_col_cb = on_table_action.clone();
        let add_row_cb = on_table_action;
        let grid_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_stretch()
            .gap_1()
            .child(table)
            .when(col_count < MAX_TABLE_COLS, |el| {
                el.child(
                    div()
                        .id(("ed-tbl-add-col", idx))
                        .w(px(22.0))
                        .flex_none()
                        .rounded(px(6.0))
                        .bg(theme.control_bg)
                        .border_1()
                        .border_color(theme.border)
                        .hover(|s| s.bg(theme.primary_soft).border_color(theme.primary))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .tooltip(hint(locale.pick("Add column", "右侧新增一列")))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            add_col_cb(this, idx, TableAction::AppendCol, cx);
                        }))
                        .child(svg_icon("icons/plus.svg", 13.0, theme.text_secondary)),
                )
            });
        container = container.child(grid_row).when(row_count < MAX_TABLE_ROWS, |el| {
            el.child(
                div()
                    .id(("ed-tbl-add-row", idx))
                    .mt_1()
                    .when(col_count < MAX_TABLE_COLS, |b| b.mr(px(26.0)))
                    .h(px(22.0))
                    .rounded(px(6.0))
                    .bg(theme.control_bg)
                    .border_1()
                    .border_color(theme.border)
                    .hover(|s| s.bg(theme.primary_soft).border_color(theme.primary))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .tooltip(hint(locale.pick("Add row", "下方新增一行")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        add_row_cb(this, idx, TableAction::AppendRow, cx);
                    }))
                    .child(svg_icon("icons/plus.svg", 13.0, theme.text_secondary)),
            )
        });
    } else {
        container = container.child(table);
    }
    container
}

pub(crate) fn render_blockquote_card(
    text: &str,
    is_active: bool,
    block_input: &Entity<TextInput>,
    base_font_size: f32,
    base_font_family: Option<&str>,
    (find_query, active_find): (Option<&str>, bool),
    theme: &DsTheme,
) -> AnyElement {
    if !is_active
        && find_query.is_none_or(|q| q.trim().is_empty())
        && let Some((label, body, kind)) = parse_gfm_callout(text)
    {
        return render_gfm_callout(label, body, kind, base_font_size, base_font_family, theme);
    }
    let content = if is_active {
        block_input.clone().into_any_element()
    } else {
        div()
            .w_full()
            .min_w_0()
            .child(render_highlighted_text(text, find_query, active_find, theme))
            .into_any_element()
    };
    div()
        .w_full()
        .min_w_0()
        .py_3()
        .px_4()
        .rounded(px(8.0))
        .bg(theme.input_bg)
        .border_l_2()
        .border_color(theme.primary_border)
        .font(resolve_editor_font(base_font_family))
        .text_size(px(base_font_size))
        .line_height(gpui::relative(theme.body_leading()))
        .text_color(theme.text_secondary)
        .child(content)
        .into_any_element()
}

pub(crate) fn compute_inline_image_size(
    nat_dims: Option<(u32, u32)>,
    width_px: Option<u32>,
    max_col_w: f32,
) -> Option<(f32, f32)> {
    let (nat_w, nat_h) = nat_dims?;
    if nat_w == 0 || nat_h == 0 {
        return None;
    }
    let max_col_w = max_col_w.max(160.0);
    let max_w = width_px
        .map(|w| (w as f32).clamp(160.0, max_col_w))
        .unwrap_or(max_col_w);
    let max_h = 620.0_f32;
    let mut w = (nat_w as f32).min(max_w);
    let mut h = w * (nat_h as f32 / nat_w as f32);
    if h > max_h {
        let s = max_h / h;
        w *= s;
        h = max_h;
    }
    Some((w.max(48.0).round(), h.max(32.0).round()))
}

pub(crate) fn render_inline_image_card<T: 'static>(
    idx: usize,
    (ref_id, alt, width_px): (&str, &str, Option<u32>),
    cached_img: Option<CachedImageEntry>,
    (locale, image_loading, max_image_width): (UiLocale, bool, f32),
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_open_image: impl Fn(&mut T, String, String, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let has_img = cached_img.is_some();
    let fallback_label = if has_img {
        locale.pick("Image", "图片").to_owned()
    } else if image_loading {
        locale
            .pick("Decrypting image…", "正在解密加载图片…")
            .to_owned()
    } else {
        locale
            .pick("Image preview unavailable", "图片暂无法预览")
            .to_owned()
    };
    let label = if alt.trim().is_empty() {
        fallback_label
    } else {
        alt.to_owned()
    };
    let (title_arg, ref_arg) = (label.clone(), ref_id.to_owned());
    let inner_max_w = (max_image_width - 20.0).max(200.0);
    let sized = cached_img
        .as_ref()
        .and_then(|(_, dims)| compute_inline_image_size(*dims, width_px, inner_max_w));
    let target_card_w = match (&cached_img, sized) {
        (Some(_), Some((disp_w, _))) => (disp_w + 20.0).max(220.0),
        (Some(_), None) => width_px
            .map(|w| (w as f32).clamp(160.0, max_image_width))
            .unwrap_or(max_image_width),
        (None, _) => 360.0,
    };
    div()
        .id(("ed-img", idx))
        .max_w_full()
        .w(px(target_card_w))
        .p_2p5()
        .rounded(px(10.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .gap_2()
        .cursor_pointer()
        .hover(|s| s.bg(theme.control_hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            on_open_image(this, title_arg.clone(), ref_arg.clone(), cx);
        }))
        .when_some(cached_img, |el, (image_handle, _)| {
            let mut img_el = img(image_handle)
                .max_w_full()
                .object_fit(ObjectFit::Contain)
                .rounded(px(6.0));
            if let Some((disp_w, disp_h)) = sized {
                img_el = img_el.w(px(disp_w)).h(px(disp_h));
            } else {
                img_el = img_el.w_full().max_h(px(520.0));
            }
            el.child(img_el)
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap_1p5()
                        .child(svg_icon("icons/image.svg", 14.0, theme.primary))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(12.5))
                                .text_color(theme.text_secondary)
                                .truncate()
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .when(has_img, |el| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.muted)
                                    .child(locale.pick("Click to zoom", "点击查看大图")),
                            )
                        })
                        .child(svg_icon("icons/external.svg", 12.0, theme.primary)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::compute_inline_image_size;

    #[test]
    fn compute_inline_image_size_matches_aspect_and_respects_bounds() {
        // Wide desktop screenshot fills column width with tight proportional height.
        let wide = compute_inline_image_size(Some((1920, 480)), None, 820.0).unwrap();
        assert_eq!(wide, (820.0, 205.0));

        // Small image stays 1:1 without upscaling.
        let small = compute_inline_image_size(Some((200, 80)), None, 820.0).unwrap();
        assert_eq!(small, (200.0, 80.0));

        // Tall portrait clamps height cleanly while preserving aspect ratio.
        let tall = compute_inline_image_size(Some((800, 1600)), None, 820.0).unwrap();
        assert_eq!(tall, (310.0, 620.0));
    }
}
