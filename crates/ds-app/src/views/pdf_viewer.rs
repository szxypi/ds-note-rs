//! Full-screen in-app PDF Reader modal and reusable inline PDF preview card.

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::pdf_cache::PdfInlinePreviewState;
use crate::pdf_render::format_file_size;
use crate::text_input::TextInput;
use crate::theme::DsTheme;
use crate::views::editor_block_cards::compute_inline_image_size;
use crate::views::widgets::{RcArgCb, RcTwoArgCb, hint, svg_icon, tabular_numerals, ui_button};
use ds_types::id::ObjectId;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, FontWeight, Image,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement,
    ScrollHandle, StatefulInteractiveElement, Styled, StyledImage, Window, div, img, px, rgb,
};
use std::rc::Rc;
use std::sync::Arc;

const ZOOM_PRESETS: &[u16] = &[50, 75, 100, 125, 150, 200, 300];

/// Transient UI state for the full-screen PDF Reader modal (`zoom_pct == 0` means Fit to Window).
pub struct PdfViewerState {
    pub current_page: u32,
    pub zoom_pct: u16,
    pub password_input: Entity<TextInput>,
    pub password_error: Option<String>,
    pub focus_handle: FocusHandle,
    pub scroll_handle: ScrollHandle,
    pub pending_focus: bool,
}

impl PdfViewerState {
    /// Allocates focus/scroll handles and a masked password input entity.
    pub fn new(cx: &mut App) -> Self {
        let password_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("PDF password…")
                .with_masked(true)
                .with_min_height(34.0)
        });
        Self {
            current_page: 0,
            zoom_pct: 0,
            password_input,
            password_error: None,
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            pending_focus: false,
        }
    }

    /// Clears sensitive password input text and any stale error banner.
    pub fn clear_sensitive_inputs(&mut self, cx: &mut App) {
        self.password_error = None;
        self.password_input.update(cx, |inp, cx| inp.clear(cx));
    }
}

/// Actions emitted by the full-screen PDF Reader modal.
#[derive(Debug, Clone)]
pub enum PdfViewerAction {
    Close,
    GoToPage(u32),
    SetZoom(u16),
    SubmitPassword,
    Retry,
    SaveAs,
    OpenExternal,
}

/// Metadata snapshot rendered inside [`render_pdf_viewer`].
#[derive(Debug, Clone)]
pub struct PdfViewerMeta<'a> {
    pub file_id: &'a ObjectId,
    pub filename: &'a str,
    pub file_size: u64,
    pub page_count: Option<u32>,
    pub page_pts: Option<(f32, f32)>,
    pub pixel_size: Option<(u32, u32)>,
    pub page_image: Option<Arc<Image>>,
    pub is_loading: bool,
    pub is_hydrating_remote: bool,
    pub password_required: bool,
    pub error: Option<&'a str>,
    pub locale: UiLocale,
}

/// Reusable callback bundle for [`render_inline_pdf_card`].
pub struct PdfInlineCallbacks<T: 'static> {
    pub on_open_pdf: RcArgCb<T, (ObjectId, String, u32)>,
    pub on_inline_page: RcArgCb<T, (ObjectId, u32)>,
    pub on_inline_toggle: RcArgCb<T, ObjectId>,
    pub on_inline_retry: RcArgCb<T, ObjectId>,
    pub on_save_attachment: RcTwoArgCb<T, ObjectId, String>,
    pub on_open_external: RcTwoArgCb<T, ObjectId, String>,
}

impl<T: 'static> Clone for PdfInlineCallbacks<T> {
    fn clone(&self) -> Self {
        Self {
            on_open_pdf: Rc::clone(&self.on_open_pdf),
            on_inline_page: Rc::clone(&self.on_inline_page),
            on_inline_toggle: Rc::clone(&self.on_inline_toggle),
            on_inline_retry: Rc::clone(&self.on_inline_retry),
            on_save_attachment: Rc::clone(&self.on_save_attachment),
            on_open_external: Rc::clone(&self.on_open_external),
        }
    }
}

/// Computes the target raster width (in pixels) for the PDF Reader viewport zoom setting.
#[must_use]
pub fn reader_target_render_width(zoom_pct: u16, page_pts: Option<(f32, f32)>) -> u32 {
    if zoom_pct == 0 {
        return 1400;
    }
    let pt_w = page_pts
        .map(|(w, _)| w)
        .filter(|w| w.is_finite() && *w > 0.0)
        .unwrap_or(612.0);
    // 96 DPI CSS reference scaling: 1 pt = 96/72 px = 1.333 px.
    let base_px = pt_w * (96.0 / 72.0);
    ((base_px * f32::from(zoom_pct) / 100.0).round() as u32).clamp(240, 2400)
}

fn prev_zoom_preset(zoom: u16) -> u16 {
    if zoom == 0 {
        75
    } else {
        ZOOM_PRESETS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < zoom)
            .unwrap_or(ZOOM_PRESETS[0])
    }
}

fn next_zoom_preset(zoom: u16) -> u16 {
    if zoom == 0 {
        125
    } else {
        ZOOM_PRESETS
            .iter()
            .copied()
            .find(|&z| z > zoom)
            .unwrap_or(*ZOOM_PRESETS.last().unwrap_or(&300))
    }
}

/// Renders the full-screen in-app PDF Reader modal overlay with keyboard navigation,
/// Fit/Zoom presets, password unlock, Save As, and Open External fallback.
pub fn render_pdf_viewer<T: 'static>(
    meta: PdfViewerMeta<'_>,
    viewer: &PdfViewerState,
    theme: &DsTheme,
    _window: &Window,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, PdfViewerAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = meta.locale;
    let cur_page = viewer.current_page;
    let page_count = meta.page_count.unwrap_or(0);
    let max_page = page_count.saturating_sub(1);
    let can_prev = cur_page > 0;
    let can_next = page_count > 0 && cur_page < max_page;
    let zoom = viewer.zoom_pct;
    let is_fit = zoom == 0;
    let prev_z = prev_zoom_preset(zoom);
    let next_z = next_zoom_preset(zoom);
    let size_label = format_file_size(meta.file_size);
    let pt_label = meta
        .page_pts
        .filter(|&(w, h)| w > 0.0 && h > 0.0)
        .map(|(w, h)| format!("{:.0}×{:.0} pt", w, h))
        .unwrap_or_default();
    let meta_summary = if pt_label.is_empty() {
        size_label.clone()
    } else {
        format!("{size_label} • {pt_label}")
    };
    let page_badge = if page_count > 0 {
        format!("{} / {page_count}", cur_page + 1)
    } else {
        format!("{} / —", cur_page + 1)
    };
    let zoom_label = if is_fit {
        locale.pick("Fit to Window", "适应窗口").to_owned()
    } else {
        format!("{zoom}%")
    };
    let footer_left = if page_count > 0 {
        if locale.is_cjk_zh() {
            format!("第 {} / {page_count} 页 • {zoom_label} • {size_label}", cur_page + 1)
        } else {
            format!("Page {} / {page_count} • {zoom_label} • {size_label}", cur_page + 1)
        }
    } else {
        format!("{zoom_label} • {size_label}")
    };

    let (base_pt_w, base_pt_h) = meta
        .page_pts
        .filter(|&(w, h)| w.is_finite() && w > 0.0 && h.is_finite() && h > 0.0)
        .or_else(|| meta.pixel_size.map(|(w, h)| (w as f32 * 0.75, h as f32 * 0.75)))
        .unwrap_or((612.0, 792.0));
    let draw_scale = (f32::from(zoom) / 100.0) * (96.0 / 72.0);
    let draw_w = (base_pt_w * draw_scale).clamp(160.0, 4800.0);
    let draw_h = (base_pt_h * draw_scale).clamp(120.0, 6400.0);

    let pw_focused = viewer.password_input.read(cx).focus_handle.clone();
    let password_required_for_keys = meta.password_required;
    let act_key = on_action.clone();
    let act_scrim = on_action.clone();
    let act_empty_retry = on_action.clone();
    let card_focus = viewer.focus_handle.clone();

    let nav_btn = |id: &'static str, icon_path: &'static str, tip: &'static str, enabled: bool, target: u32| {
        let cb = on_action.clone();
        div()
            .id(id)
            .size(px(28.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(theme.border)
            .bg(theme.control_bg)
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(theme.control_hover_bg).border_color(theme.primary_border))
                    .tooltip(hint(tip))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cb(this, PdfViewerAction::GoToPage(target), cx);
                    }))
            })
            .when(!enabled, |el| el.opacity(0.4))
            .child(svg_icon(icon_path, 14.0, theme.text_secondary))
    };

    let nav_first = nav_btn(
        "pdf-page-first",
        "icons/chevrons-left.svg",
        locale.pick("First page", "第一页"),
        can_prev,
        0,
    );
    let nav_prev = nav_btn(
        "pdf-page-prev",
        "icons/chevron-left.svg",
        locale.pick("Previous page", "上一页"),
        can_prev,
        cur_page.saturating_sub(1),
    );
    let nav_next = nav_btn(
        "pdf-page-next",
        "icons/chevron-right.svg",
        locale.pick("Next page", "下一页"),
        can_next,
        cur_page.saturating_add(1).min(max_page),
    );
    let nav_last = nav_btn(
        "pdf-page-last",
        "icons/chevrons-right.svg",
        locale.pick("Last page", "最后一页"),
        can_next,
        max_page,
    );

    let act_fit = on_action.clone();
    let act_zm = on_action.clone();
    let act_z100 = on_action.clone();
    let act_z150 = on_action.clone();
    let act_z200 = on_action.clone();
    let act_zp = on_action.clone();
    let act_save = on_action.clone();
    let act_open = on_action.clone();
    let act_close = on_action.clone();

    let header = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .flex_1()
                .child(svg_icon("icons/file-pdf.svg", 18.0, theme.primary))
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.text)
                        .truncate()
                        .child(meta.filename.to_owned()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .font_features(tabular_numerals())
                        .text_color(theme.muted)
                        .child(meta_summary),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .flex_none()
                .child(nav_first)
                .child(nav_prev)
                .child(
                    div()
                        .px_2p5()
                        .h(px(28.0))
                        .rounded(px(6.0))
                        .bg(theme.input_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .flex()
                        .items_center()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .font_features(tabular_numerals())
                        .text_color(theme.text)
                        .child(page_badge),
                )
                .child(nav_next)
                .child(nav_last),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .flex_none()
                .child(
                    ui_button("pdf-zoom-fit", locale.pick("Fit", "适应"), is_fit, theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            act_fit(this, PdfViewerAction::SetZoom(0), cx);
                        })),
                )
                .child(
                    ui_button("pdf-zoom-minus", "−", false, theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            act_zm(this, PdfViewerAction::SetZoom(prev_z), cx);
                        },
                    )),
                )
                .child(
                    ui_button("pdf-zoom-100", "100%", zoom == 100, theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            act_z100(this, PdfViewerAction::SetZoom(100), cx);
                        },
                    )),
                )
                .child(
                    ui_button("pdf-zoom-150", "150%", zoom == 150, theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            act_z150(this, PdfViewerAction::SetZoom(150), cx);
                        },
                    )),
                )
                .child(
                    ui_button("pdf-zoom-200", "200%", zoom == 200, theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            act_z200(this, PdfViewerAction::SetZoom(200), cx);
                        },
                    )),
                )
                .child(
                    ui_button("pdf-zoom-plus", "+", false, theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            act_zp(this, PdfViewerAction::SetZoom(next_z), cx);
                        },
                    )),
                )
                .child(
                    ui_button("pdf-save-as", locale.pick("Save As", "另存为"), false, theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            act_save(this, PdfViewerAction::SaveAs, cx);
                        })),
                )
                .child(
                    ui_button("pdf-open-external", locale.pick("Open", "系统打开"), false, theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            act_open(this, PdfViewerAction::OpenExternal, cx);
                        })),
                )
                .child(
                    ui_button("pdf-viewer-close", tr(locale, "close"), false, theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            act_close(this, PdfViewerAction::Close, cx);
                        }),
                    ),
                ),
        );

    let act_pw = on_action.clone();
    let act_retry = on_action.clone();
    let act_ext = on_action.clone();
    let act_toggle_zoom = on_action;

    let viewport = div()
        .id("pdf-viewer-scroll")
        .track_scroll(&viewer.scroll_handle)
        .relative()
        .flex_1()
        .w_full()
        .min_h_0()
        .rounded(px(10.0))
        .bg(theme.input_bg)
        .border_1()
        .border_color(theme.divider)
        .p_4()
        .when(meta.password_required || meta.page_image.is_none(), |el| {
            el.flex().items_center().justify_center()
        })
        .when(!meta.password_required && is_fit && meta.page_image.is_some(), |el| {
            el.overflow_hidden().flex().items_center().justify_center()
        })
        .when(!meta.password_required && !is_fit && meta.page_image.is_some(), |el| {
            el.overflow_scroll()
        })
        .child(if meta.password_required {
            div()
                .w(px(360.0))
                .p_5()
                .rounded(px(12.0))
                .bg(theme.card_bg)
                .border_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap_3()
                .items_center()
                .child(svg_icon("icons/lock.svg", 30.0, theme.warning))
                .child(
                    div()
                        .text_size(px(14.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(locale.pick("This PDF is password-protected", "此 PDF 已加密保护")),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(locale.pick("Enter the document password to preview.", "请输入文档密码以直接预览。")),
                )
                .child(div().w_full().child(viewer.password_input.clone()))
                .when_some(viewer.password_error.clone(), |el, err| {
                    el.child(div().text_size(px(12.0)).text_color(theme.danger).child(err))
                })
                .child(
                    ui_button("pdf-unlock-btn", locale.pick("Unlock Preview", "解锁预览"), true, theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            act_pw(this, PdfViewerAction::SubmitPassword, cx);
                        })),
                )
                .into_any_element()
        } else if let Some(image_handle) = meta.page_image.clone() {
            let toggle_target = if is_fit { 100 } else { 0 };
            if is_fit {
                div()
                    .id("pdf-page-fit-wrap")
                    .w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        act_toggle_zoom(this, PdfViewerAction::SetZoom(toggle_target), cx);
                    }))
                    .child(
                        img(image_handle)
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Contain)
                            .rounded(px(6.0)),
                    )
                    .into_any_element()
            } else {
                div()
                    .id("pdf-page-zoom-wrap")
                    .w(px(draw_w + 10.0))
                    .h(px(draw_h + 10.0))
                    .min_w_full()
                    .min_h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        act_toggle_zoom(this, PdfViewerAction::SetZoom(toggle_target), cx);
                    }))
                    .child(
                        div()
                            .p_1()
                            .rounded(px(6.0))
                            .bg(rgb(0xFFFFFF))
                            .border_1()
                            .border_color(theme.border)
                            .shadow(theme.modal_shadow())
                            .flex_shrink_0()
                            .child(
                                img(image_handle)
                                    .w(px(draw_w))
                                    .h(px(draw_h))
                                    .flex_shrink_0()
                                    .object_fit(ObjectFit::Contain)
                                    .rounded(px(4.0)),
                            ),
                    )
                    .into_any_element()
            }
        } else if let Some(err) = meta.error {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .p_4()
                .child(svg_icon("icons/warning.svg", 32.0, theme.warning))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(locale.pick("Unable to preview PDF inline", "暂时无法预览此 PDF")),
                )
                .child(div().max_w(px(520.0)).text_size(px(12.0)).text_color(theme.muted).child(err.to_owned()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            ui_button("pdf-retry-btn", locale.pick("Retry", "重试"), true, theme)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    act_retry(this, PdfViewerAction::Retry, cx);
                                })),
                        )
                        .child(
                            ui_button("pdf-fallback-ext", locale.pick("Open Externally", "用系统程序打开"), false, theme)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    act_ext(this, PdfViewerAction::OpenExternal, cx);
                                })),
                        ),
                )
                .into_any_element()
        } else if meta.is_loading || meta.is_hydrating_remote {
            let status = if meta.is_hydrating_remote {
                locale.pick("Loading PDF from NAS…", "正在从 NAS 加载 PDF…").to_owned()
            } else if locale.is_cjk_zh() {
                format!("正在渲染第 {} 页…", cur_page + 1)
            } else {
                format!("Rendering page {}…", cur_page + 1)
            };
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(svg_icon("icons/file-pdf.svg", 36.0, theme.muted_subtle))
                .child(div().text_size(px(13.0)).text_color(theme.muted).child(status))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(svg_icon("icons/file-pdf.svg", 36.0, theme.muted_subtle))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.muted)
                        .child(locale.pick("Preview not loaded", "预览未加载")),
                )
                .child(
                    ui_button("pdf-empty-retry", locale.pick("Retry", "重试"), true, theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            act_empty_retry(this, PdfViewerAction::Retry, cx);
                        })),
                )
                .into_any_element()
        })
        .when(meta.is_loading && meta.page_image.is_some(), |el| {
            el.child(
                div()
                    .absolute()
                    .top_3()
                    .right_3()
                    .px_2p5()
                    .py_1()
                    .rounded(px(999.0))
                    .bg(theme.card_bg)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.muted)
                    .child(locale.pick("Refining…", "正在高清渲染…")),
            )
        });

    let card = div()
        .id("pdf-viewer-card")
        .track_focus(&viewer.focus_handle)
        .w_full()
        .h_full()
        .max_w(px(1600.0))
        .max_h(px(1080.0))
        .p_4()
        .rounded(px(12.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .gap_3()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&card_focus, cx);
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
            if password_required_for_keys || pw_focused.is_focused(window) {
                return;
            }
            let key = ev.keystroke.key.as_str();
            let mods = ev.keystroke.modifiers;
            if mods.control || mods.platform || mods.alt {
                return;
            }
            let action = match key {
                "left" | "pageup" if can_prev => Some(PdfViewerAction::GoToPage(cur_page.saturating_sub(1))),
                "right" | "pagedown" | "space" if can_next => {
                    Some(PdfViewerAction::GoToPage(cur_page.saturating_add(1).min(max_page)))
                }
                "home" if can_prev => Some(PdfViewerAction::GoToPage(0)),
                "end" if can_next => Some(PdfViewerAction::GoToPage(max_page)),
                "+" | "=" => Some(PdfViewerAction::SetZoom(next_z)),
                "-" => Some(PdfViewerAction::SetZoom(prev_z)),
                "0" => Some(PdfViewerAction::SetZoom(0)),
                _ => None,
            };
            if let Some(act) = action {
                cx.stop_propagation();
                act_key(this, act, cx);
            }
        }))
        .child(header)
        .child(viewport)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .text_size(px(11.5))
                .font_features(tabular_numerals())
                .text_color(theme.muted)
                .child(footer_left)
                .child(locale.pick(
                    "← / → pages • + / − zoom • 0 fit • Esc close",
                    "← / → 翻页 • + / − 缩放 • 0 适应窗口 • Esc 关闭",
                )),
        );

    div()
        .id("pdf-viewer-scrim")
        .occlude()
        .absolute()
        .inset_0()
        .p_4()
        .bg(theme.modal_scrim)
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            act_scrim(this, PdfViewerAction::Close, cx);
        }))
        .child(card)
        .into_any_element()
}

/// Renders an inline PDF preview card suitable for both `RichBlock::InlinePdf` and note attachments.
#[allow(clippy::too_many_arguments)]
pub fn render_inline_pdf_card<T: 'static>(
    card_id: usize,
    preview: &PdfInlinePreviewState,
    max_width: f32,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    cb: &PdfInlineCallbacks<T>,
) -> AnyElement {
    let cur_page = preview.current_page;
    let page_count = preview.page_count.unwrap_or(0);
    let max_page = page_count.saturating_sub(1);
    let can_prev = cur_page > 0;
    let can_next = page_count > 1 && cur_page < max_page;
    let size_label = format_file_size(preview.file_size);
    let page_label = if page_count > 0 {
        format!("{} / {page_count}", cur_page + 1)
    } else if preview.loading {
        locale.pick("Loading…", "加载中…").to_owned()
    } else {
        "PDF".to_owned()
    };
    let fid = preview.file_id.clone();
    let fname = preview.filename.clone();

    let open_hdr = cb.on_open_pdf.clone();
    let open_body = cb.on_open_pdf.clone();
    let open_pw = cb.on_open_pdf.clone();
    let page_prev_cb = cb.on_inline_page.clone();
    let page_next_cb = cb.on_inline_page.clone();
    let toggle_cb = cb.on_inline_toggle.clone();
    let retry_cb = cb.on_inline_retry.clone();
    let save_cb = cb.on_save_attachment.clone();
    let ext_cb = cb.on_open_external.clone();

    let (fid_open_h, fn_open_h) = (fid.clone(), fname.clone());
    let (fid_open_b, fn_open_b) = (fid.clone(), fname.clone());
    let (fid_open_p, fn_open_p) = (fid.clone(), fname.clone());
    let fid_prev = fid.clone();
    let fid_next = fid.clone();
    let fid_toggle = fid.clone();
    let fid_retry = fid.clone();
    let (fid_save, fn_save) = (fid.clone(), fname.clone());
    let (fid_ext, fn_ext) = (fid, fname);

    let inner_max_w = (max_width - 28.0).max(200.0);
    let sized = compute_inline_image_size(preview.pixel_size, None, inner_max_w);

    let icon_btn = |id: (&'static str, usize), icon: &'static str, tip: &'static str| {
        div()
            .id(id)
            .size(px(24.0))
            .rounded(px(5.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(theme.control_hover_bg))
            .tooltip(hint(tip))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(svg_icon(icon, 13.0, theme.text_secondary))
    };

    let header = div()
        .w_full()
        .px_3()
        .py_2()
        .bg(theme.control_bg)
        .when(!preview.collapsed, |el| el.border_b_1().border_color(theme.divider))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .flex_1()
                .child(svg_icon("icons/file-pdf.svg", 16.0, theme.primary))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(preview.filename.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(theme.muted)
                        .font_features(tabular_numerals())
                        .child(size_label),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .flex_none()
                .when(page_count > 1, |el| {
                    el.child(
                        icon_btn(("pdf-in-prev", card_id), "icons/chevron-left.svg", locale.pick("Previous page", "上一页"))
                            .when(!can_prev, |b| b.opacity(0.35))
                            .when(can_prev, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    page_prev_cb(this, (fid_prev.clone(), cur_page.saturating_sub(1)), cx);
                                }))
                            }),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .text_size(px(11.5))
                            .font_features(tabular_numerals())
                            .text_color(theme.text_secondary)
                            .child(page_label.clone()),
                    )
                    .child(
                        icon_btn(("pdf-in-next", card_id), "icons/chevron-right.svg", locale.pick("Next page", "下一页"))
                            .when(!can_next, |b| b.opacity(0.35))
                            .when(can_next, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    page_next_cb(this, (fid_next.clone(), cur_page.saturating_add(1).min(max_page)), cx);
                                }))
                            }),
                    )
                })
                .when(page_count <= 1, |el| {
                    el.child(
                        div()
                            .px_1p5()
                            .text_size(px(11.5))
                            .font_features(tabular_numerals())
                            .text_color(theme.muted)
                            .child(page_label),
                    )
                })
                .child(
                    div()
                        .id(("pdf-in-open", card_id))
                        .h(px(24.0))
                        .px_2()
                        .rounded(px(5.0))
                        .bg(theme.primary_soft)
                        .border_1()
                        .border_color(theme.primary_border)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.primary)
                        .hover(|s| s.opacity(0.88))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            open_hdr(this, (fid_open_h.clone(), fn_open_h.clone(), cur_page), cx);
                        }))
                        .child(svg_icon("icons/eye.svg", 12.0, theme.primary))
                        .child(locale.pick("Reader", "全屏预览")),
                )
                .child(
                    icon_btn(("pdf-in-save", card_id), "icons/download.svg", locale.pick("Save As", "另存为"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            save_cb(this, fid_save.clone(), fn_save.clone(), cx);
                        })),
                )
                .child(
                    icon_btn(
                        ("pdf-in-toggle", card_id),
                        if preview.collapsed { "icons/chevron-down.svg" } else { "icons/chevron-up.svg" },
                        if preview.collapsed {
                            locale.pick("Expand preview", "展开预览")
                        } else {
                            locale.pick("Collapse preview", "收起预览")
                        },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        toggle_cb(this, fid_toggle.clone(), cx);
                    })),
                ),
        );

    let mut card = div()
        .id(("pdf-inline-card", card_id))
        .w_full()
        .max_w(px(max_width.max(260.0)))
        .rounded(px(10.0))
        .overflow_hidden()
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .child(header);

    if !preview.collapsed {
        let body = if preview.password_required {
            div()
                .id(("pdf-in-pw", card_id))
                .w_full()
                .py_6()
                .px_4()
                .bg(theme.input_bg)
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    open_pw(this, (fid_open_p.clone(), fn_open_p.clone(), cur_page), cx);
                }))
                .child(svg_icon("icons/lock.svg", 22.0, theme.warning))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.text_secondary)
                        .child(locale.pick("Password-protected PDF — click to unlock", "此 PDF 已加密 — 点击输入密码预览")),
                )
                .into_any_element()
        } else if let Some(image_handle) = preview.page_image.clone() {
            let mut img_el = img(image_handle)
                .max_w_full()
                .object_fit(ObjectFit::Contain)
                .rounded(px(4.0));
            if let Some((w, h)) = sized {
                img_el = img_el.w(px(w)).h(px(h));
            } else {
                img_el = img_el.w_full().max_h(px(620.0));
            }
            div()
                .id(("pdf-in-body", card_id))
                .relative()
                .w_full()
                .p_3()
                .bg(theme.input_bg)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    open_body(this, (fid_open_b.clone(), fn_open_b.clone(), cur_page), cx);
                }))
                .child(
                    div()
                        .max_w_full()
                        .p_0p5()
                        .rounded(px(6.0))
                        .bg(rgb(0xFFFFFF))
                        .border_1()
                        .border_color(theme.border)
                        .child(img_el),
                )
                .when(preview.loading, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_4()
                            .right_4()
                            .px_2()
                            .py_0p5()
                            .rounded(px(999.0))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .child(locale.pick("Loading…", "渲染中…")),
                    )
                })
                .into_any_element()
        } else if let Some(err) = &preview.error {
            div()
                .w_full()
                .py_5()
                .px_4()
                .bg(theme.input_bg)
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(svg_icon("icons/warning.svg", 22.0, theme.warning))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.text_secondary)
                        .child(locale.pick("Preview unavailable", "暂无法预览此 PDF")),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .text_size(px(11.5))
                        .text_color(theme.muted)
                        .truncate()
                        .child(err.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            ui_button(("pdf-in-retry", card_id), locale.pick("Retry", "重试"), false, theme)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    retry_cb(this, fid_retry.clone(), cx);
                                })),
                        )
                        .child(
                            ui_button(("pdf-in-ext", card_id), locale.pick("Open Externally", "系统打开"), false, theme)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    ext_cb(this, fid_ext.clone(), fn_ext.clone(), cx);
                                })),
                        ),
                )
                .into_any_element()
        } else if preview.loading {
            div()
                .w_full()
                .py_8()
                .bg(theme.input_bg)
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(svg_icon("icons/file-pdf.svg", 26.0, theme.muted_subtle))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(if locale.is_cjk_zh() {
                            format!("正在渲染第 {} 页…", cur_page + 1)
                        } else {
                            format!("Rendering page {}…", cur_page + 1)
                        }),
                )
                .into_any_element()
        } else {
            div()
                .w_full()
                .py_6()
                .px_4()
                .bg(theme.input_bg)
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(svg_icon("icons/file-pdf.svg", 24.0, theme.muted_subtle))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(locale.pick("Preview not loaded", "预览未加载")),
                )
                .child(
                    ui_button(("pdf-in-load", card_id), locale.pick("Retry", "重试"), false, theme)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            retry_cb(this, fid_retry.clone(), cx);
                        })),
                )
                .into_any_element()
        };
        card = card.child(body);
    }

    card.into_any_element()
}
