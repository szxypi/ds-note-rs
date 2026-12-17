//! Image Lightbox Viewer modal rendering real `gpui::img` blobs with zoom presets.

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::theme::DsTheme;
use crate::views::widgets::{svg_icon, ui_button};
use gpui::prelude::FluentBuilder;
use gpui::{
    ClickEvent, Context, FontWeight, Image, InteractiveElement, IntoElement, MouseButton,
    ObjectFit, ParentElement, StatefulInteractiveElement, Styled, StyledImage, Window, div, img,
    px,
};
use std::sync::Arc;

/// State for the Image Lightbox viewer modal (`zoom_pct == 0` means Fit-to-Window).
#[derive(Debug, Clone, Default)]
pub struct ImageViewerState {
    pub zoom_pct: u16,
}

const ZOOM_PRESETS: &[u16] = &[50, 75, 100, 125, 150, 200, 300];

/// Metadata for the currently viewed image in the lightbox.
#[derive(Debug, Clone)]
pub struct ImageViewerMeta<'a> {
    pub title: &'a str,
    pub ref_id: &'a str,
    pub dimensions: &'a str,
    pub natural_size: Option<(u32, u32)>,
    pub image: Option<Arc<Image>>,
    pub locale: UiLocale,
    pub is_loading: bool,
    pub can_open_external: bool,
}

/// Renders the Image Lightbox overlay modal with Fit-to-Window, true-scale zoom, and scrolling.
pub fn render_image_viewer<T: 'static>(
    meta: ImageViewerMeta<'_>,
    viewer: &ImageViewerState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_close: impl Fn(&mut T, &ClickEvent, &mut Window, &mut Context<T>) + Clone + 'static,
    on_zoom: impl Fn(&mut T, u16, &mut Context<T>) + Clone + 'static,
    on_open_external: impl Fn(&mut T, &ClickEvent, &mut Window, &mut Context<T>) + Clone + 'static,
) -> gpui::AnyElement {
    let title = meta.title;
    let _ = meta.ref_id;
    let dimensions = if !meta.dimensions.is_empty() {
        meta.dimensions.to_owned()
    } else if let Some((w, h)) = meta.natural_size {
        format!("{w}×{h}")
    } else {
        String::new()
    };
    let (nat_w, nat_h) = meta
        .natural_size
        .filter(|&(w, h)| w > 0 && h > 0)
        .unwrap_or((960, 640));
    let zoom = viewer.zoom_pct;
    let is_fit = zoom == 0;
    let prev_zoom = if is_fit {
        75
    } else {
        ZOOM_PRESETS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < zoom)
            .unwrap_or(ZOOM_PRESETS[0])
    };
    let next_zoom = if is_fit {
        125
    } else {
        ZOOM_PRESETS
            .iter()
            .copied()
            .find(|&z| z > zoom)
            .unwrap_or(*ZOOM_PRESETS.last().unwrap_or(&300))
    };
    let draw_w = (f32::from(zoom) / 100.0 * nat_w as f32).clamp(120.0, 6400.0);
    let draw_h = (f32::from(zoom) / 100.0 * nat_h as f32).clamp(80.0, 6400.0);
    let zoom_label = if is_fit {
        meta.locale.pick("Fit to Window", "适应窗口").to_owned()
    } else {
        format!("{zoom}%")
    };
    let footer_text = if dimensions.is_empty() {
        zoom_label
    } else {
        format!("{dimensions} • {zoom_label}")
    };

    let close_scrim = on_close.clone();
    let card = div()
        .id("image-lightbox-card")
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
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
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
                        .child(svg_icon("icons/image.svg", 16.0, theme.primary))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text)
                                .truncate()
                                .child(title.to_owned()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted)
                                .child(dimensions),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            ui_button(
                                "zoom-fit",
                                meta.locale.pick("Fit", "适应"),
                                is_fit,
                                theme,
                            )
                            .on_click(cx.listener({
                                let z = on_zoom.clone();
                                move |this, _, _, cx| z(this, 0, cx)
                            })),
                        )
                        .child(
                            ui_button("zoom-minus", "−", false, theme).on_click(cx.listener({
                                let z = on_zoom.clone();
                                move |this, _, _, cx| z(this, prev_zoom, cx)
                            })),
                        )
                        .child(
                            ui_button("zoom-100", "100%", zoom == 100, theme).on_click(
                                cx.listener({
                                    let z = on_zoom.clone();
                                    move |this, _, _, cx| z(this, 100, cx)
                                }),
                            ),
                        )
                        .child(
                            ui_button("zoom-150", "150%", zoom == 150, theme).on_click(
                                cx.listener({
                                    let z = on_zoom.clone();
                                    move |this, _, _, cx| z(this, 150, cx)
                                }),
                            ),
                        )
                        .child(
                            ui_button("zoom-200", "200%", zoom == 200, theme).on_click(
                                cx.listener({
                                    let z = on_zoom.clone();
                                    move |this, _, _, cx| z(this, 200, cx)
                                }),
                            ),
                        )
                        .child(
                            ui_button("zoom-plus", "+", false, theme).on_click(cx.listener({
                                let z = on_zoom.clone();
                                move |this, _, _, cx| z(this, next_zoom, cx)
                            })),
                        )
                        .when(meta.can_open_external, |el| {
                            el.child(
                                ui_button(
                                    "viewer-open-external",
                                    meta.locale.pick("Open", "系统查看"),
                                    false,
                                    theme,
                                )
                                .on_click(cx.listener(on_open_external)),
                            )
                        })
                        .child(
                            ui_button("viewer-close", tr(meta.locale, "close"), false, theme)
                                .on_click(cx.listener(on_close)),
                        ),
                ),
        )
        .child(
            div()
                .id("lightbox-scroll")
                .flex_1()
                .w_full()
                .min_h_0()
                .rounded(px(10.0))
                .bg(theme.input_bg)
                .border_1()
                .border_color(theme.divider)
                .p_3()
                .when(is_fit && meta.image.is_some(), |el| {
                    el.overflow_hidden().flex().items_center().justify_center()
                })
                .when(!is_fit && meta.image.is_some(), |el| el.overflow_scroll())
                .when(meta.image.is_none(), |el| {
                    let status = if meta.is_loading {
                        meta.locale
                            .pick("Decrypting image from NAS…", "正在从 NAS 解密加载图片…")
                    } else {
                        meta.locale
                            .pick("Image preview unavailable", "图片暂无法预览")
                    };
                    el.flex()
                        .flex_col()
                        .gap_2()
                        .items_center()
                        .justify_center()
                        .child(svg_icon("icons/image.svg", 36.0, theme.muted_subtle))
                        .child(div().text_size(px(12.5)).text_color(theme.muted).child(status))
                })
                .when_some(meta.image.clone(), |el, image_handle| {
                    let toggle_target = if is_fit { 100 } else { 0 };
                    let z = on_zoom.clone();
                    if is_fit {
                        el.child(
                            div()
                                .id("lightbox-img-fit-wrap")
                                .w_full()
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    z(this, toggle_target, cx);
                                }))
                                .child(
                                    img(image_handle)
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Contain)
                                        .rounded(px(6.0)),
                                ),
                        )
                    } else {
                        el.child(
                            div()
                                .id("lightbox-img-zoom-wrap")
                                .min_w_full()
                                .min_h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    z(this, toggle_target, cx);
                                }))
                                .child(
                                    img(image_handle)
                                        .w(px(draw_w))
                                        .h(px(draw_h))
                                        .flex_shrink_0()
                                        .object_fit(ObjectFit::Contain)
                                        .rounded(px(6.0)),
                                ),
                        )
                    }
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(11.5))
                .text_color(theme.muted)
                .child(footer_text)
                .child(meta.locale.pick(
                    "Click image to toggle Fit / 1:1",
                    "点击图片可切换适应窗口 / 原始 1:1 大小",
                )),
        );

    div()
        .id("image-lightbox-scrim")
        .absolute()
        .inset_0()
        .p_4()
        .bg(theme.modal_scrim)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(move |this, ev, w, cx| close_scrim(this, ev, w, cx)))
        .child(card)
        .into_any_element()
}
