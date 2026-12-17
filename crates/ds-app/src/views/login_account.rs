//! Read-only connected Synology NAS account card (never displays stored passwords).

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::theme::DsTheme;
use crate::views::widgets::{ClickCb, RcClickCb, close_icon_button, pill_badge, svg_icon, ui_button};
use ds_types::sync_types::{ServerInfo, SyncStatus};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

/// Renders the read-only connected NAS account summary modal without any password field.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_connected_account_modal<T: 'static>(
    info: &ServerInfo,
    sync_status: &SyncStatus,
    pending_sync_count: usize,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_close: RcClickCb<T>,
    on_sync_now: ClickCb<T>,
    on_sign_out: ClickCb<T>,
) -> AnyElement {
    let close_scrim = on_close.clone();
    let protocol = if info.host.starts_with("https://") {
        "HTTPS"
    } else {
        "HTTP"
    };
    let build_ver = if info.build_version == 0 {
        "-".to_owned()
    } else {
        info.build_version.to_string()
    };
    let (status_label, status_fg, status_bg) = match sync_status {
        SyncStatus::Offline { .. } => (
            locale.pick("Offline", "网络离线").to_owned(),
            theme.warning,
            theme.warning_soft,
        ),
        SyncStatus::Syncing { .. } => (
            tr(locale, "syncing").to_owned(),
            theme.primary,
            theme.primary_soft,
        ),
        SyncStatus::Error { .. } => (
            locale.pick("Sync Error", "同步异常").to_owned(),
            theme.danger,
            theme.danger_soft,
        ),
        SyncStatus::Idle | SyncStatus::Synced { .. } => (
            locale.pick("Connected", "已连接").to_owned(),
            theme.success,
            theme.success_soft,
        ),
    };

    let card = div()
        .id("login-modal-card")
        .w(px(430.0))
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
        .gap_4()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(svg_icon("icons/note.svg", 22.0, theme.primary))
                        .child(
                            div()
                                .text_size(px(18.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text)
                                .child(locale.pick("Synology NAS Account", "Synology NAS 账号")),
                        )
                        .child(pill_badge(status_label, status_fg, status_bg)),
                )
                .child(close_icon_button(
                    "login-close-btn",
                    theme,
                    cx.listener(move |this, ev, w, cx| on_close(this, ev, w, cx)),
                )),
        )
        .child(
            div()
                .p_3()
                .rounded(px(8.0))
                .bg(theme.input_bg)
                .border_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap_2p5()
                .child(info_row(
                    locale.pick("NAS Address", "NAS 地址"),
                    info.host.clone(),
                    theme,
                ))
                .children(
                    (info.quickconnect && info.quick_id.is_some()).then(|| {
                        info_row(
                            "QuickConnect ID",
                            info.quick_id.clone().unwrap_or_default(),
                            theme,
                        )
                    }),
                )
                .child(info_row(
                    locale.pick("Username", "用户名"),
                    info.username.clone(),
                    theme,
                ))
                .children((pending_sync_count > 0).then(|| {
                    info_row(
                        locale.pick("Pending Sync", "待同步变更"),
                        pending_sync_count.to_string(),
                        theme,
                    )
                }))
                .child(info_row(
                    locale.pick("Protocol", "连接协议"),
                    protocol.to_owned(),
                    theme,
                ))
                .child(info_row(
                    locale.pick("Note Station Build", "Note Station 版本"),
                    build_ver,
                    theme,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(theme.text_secondary)
                                .child(locale.pick("Password", "密码")),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(theme.muted)
                                .child(locale.pick(
                                    "Encrypted & hidden (cannot be viewed)",
                                    "已加密保存（禁止查看）",
                                )),
                        ),
                ),
        )
        .child(
            div()
                .pt_1()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    ui_button(
                        "account-signout-btn",
                        locale.pick("Sign Out / Switch", "退出登录 / 切换账号"),
                        false,
                        theme,
                    )
                    .on_click(cx.listener(on_sign_out)),
                )
                .child(
                    ui_button("account-sync-btn", tr(locale, "sync_now"), true, theme)
                        .on_click(cx.listener(on_sync_now)),
                ),
        );

    div()
        .id("login-modal-scrim")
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

fn info_row(label: &str, value: String, theme: &DsTheme) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .text_size(px(13.0))
                .text_color(theme.text_secondary)
                .flex_none()
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text)
                .truncate()
                .child(value),
        )
}
