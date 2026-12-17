//! Sync Error Diagnostics modal displaying friendly error summary, raw detail, copy & retry.

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::theme::{DsTheme, mono_font};
use crate::views::widgets::{ClickCb, RcClickCb, close_icon_button, pill_badge, svg_icon, ui_button};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

/// Callback bundle for [`render_sync_error_modal`].
pub struct ErrorModalCallbacks<T: 'static> {
    pub on_close: ClickCb<T>,
    pub on_copy: ClickCb<T>,
    pub on_dismiss: ClickCb<T>,
    pub on_retry: ClickCb<T>,
}

/// Renders the Sync Error diagnostics dialog with copy/dismiss/retry actions.
#[allow(clippy::too_many_arguments)]
pub fn render_sync_error_modal<T: 'static>(
    title: &str,
    hint: &str,
    detail: &str,
    auth_required: bool,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    cb: ErrorModalCallbacks<T>,
) -> AnyElement {
    let close_rc: RcClickCb<T> = cb.on_close.into();
    let close_scrim = close_rc.clone();
    let retry_label = if auth_required {
        locale.pick("Sign In Again", "重新登录")
    } else {
        locale.pick("Retry Sync", "立即重试")
    };

    let card = div()
        .id("sync-error-modal-card")
        .w(px(460.0))
        .max_w_full()
        .max_h_full()
        .overflow_y_scroll()
        .p_6()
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
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(svg_icon("icons/warning.svg", 20.0, theme.danger))
                        .child(
                            div()
                                .text_size(px(17.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text)
                                .child(locale.pick("Sync Diagnostics", "同步异常详情")),
                        )
                        .child(pill_badge(
                            if auth_required {
                                locale.pick("Auth", "认证")
                            } else {
                                locale.pick("Error", "异常")
                            },
                            theme.danger,
                            theme.danger_soft,
                        )),
                )
                .child(close_icon_button(
                    "sync-err-close-btn",
                    theme,
                    cx.listener(move |this, ev, w, cx| close_rc(this, ev, w, cx)),
                )),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .p_3()
                .rounded(px(8.0))
                .bg(theme.danger_soft)
                .border_1()
                .border_color(theme.danger)
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.danger)
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(13.0))
                        .text_color(theme.text_secondary)
                        .child(hint.to_owned()),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(locale.pick("Technical Error Detail", "技术错误信息")),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .p_2p5()
                        .rounded(px(8.0))
                        .bg(theme.input_bg)
                        .border_1()
                        .border_color(theme.border)
                        .font(mono_font())
                        .text_size(px(12.0))
                        .text_color(theme.text)
                        .child(if detail.is_empty() {
                            "-".to_owned()
                        } else {
                            detail.to_owned()
                        }),
                ),
        )
        .child(
            div()
                .pt_2()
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
                        .child(
                            ui_button(
                                "sync-err-copy-btn",
                                locale.pick("Copy Details", "复制错误"),
                                false,
                                theme,
                            )
                            .on_click(cx.listener(cb.on_copy)),
                        )
                        .child(
                            ui_button(
                                "sync-err-dismiss-btn",
                                locale.pick("Clear Alert", "清除提示"),
                                false,
                                theme,
                            )
                            .on_click(cx.listener(cb.on_dismiss)),
                        ),
                )
                .child(
                    ui_button("sync-err-retry-btn", retry_label, true, theme)
                        .on_click(cx.listener(cb.on_retry)),
                ),
        );

    div()
        .id("sync-err-modal-scrim")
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
