//! DSM Login screen & ReLogin modal (host/QuickConnect, HTTPS, 2FA/OTP, mail_otp, TLS TOFU).

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::text_input::TextInput;
use crate::theme::DsTheme;
use crate::views::login_account::render_connected_account_modal;
use crate::views::widgets::{ClickCb, RcClickCb, close_icon_button, hint, svg_icon, toggle_switch, ui_button};
use ds_types::sync_types::{LoginState, ServerInfo, SyncStatus, TlsPinRecord};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, StatefulInteractiveElement, Styled, div, px,
};

/// Interactive state for the DSM login & re-authentication dialog.
pub struct LoginFormState {
    pub host_input: Entity<TextInput>,
    pub user_input: Entity<TextInput>,
    pub pass_input: Entity<TextInput>,
    pub otp_input: Entity<TextInput>,
    pub use_https: bool,
    pub remember_device: bool,
    pub show_password: bool,
    pub error_message: Option<String>,
    pub info_message: Option<String>,
    pub sync_progress_pct: Option<u8>,
}

impl LoginFormState {
    /// Initializes form [`TextInput`] entities.
    pub fn new(cx: &mut App) -> Self {
        Self {
            host_input: cx.new(|cx| TextInput::new(cx).with_placeholder("192.168.1.10:5001 or QuickConnect ID")),
            user_input: cx.new(|cx| TextInput::new(cx).with_placeholder("DSM account")),
            pass_input: cx.new(|cx| TextInput::new(cx).with_placeholder("••••••••").with_masked(true)),
            otp_input: cx.new(|cx| TextInput::new(cx).with_placeholder("123456")),
            use_https: true,
            remember_device: true,
            show_password: false,
            error_message: None,
            info_message: None,
            sync_progress_pct: None,
        }
    }

    /// Pre-fills saved host, username, and HTTPS toggle from persisted [`ServerInfo`],
    /// and clears any previously typed password or OTP input.
    pub fn prefill_from_server(&mut self, info: &ServerInfo, cx: &mut App) {
        let host_val = if info.server_input.is_empty() {
            info.host.clone()
        } else {
            info.server_input.clone()
        };
        let https = info.host.starts_with("https://");
        self.use_https = https;
        self.host_input.update(cx, |inp, cx| inp.set_text(host_val, cx));
        self.user_input.update(cx, |inp, cx| inp.set_text(info.username.clone(), cx));
        self.clear_sensitive_inputs(cx);
        self.error_message = None;
        self.info_message = None;
    }

    /// Clears password & OTP text inputs and resets password visibility to masked.
    pub fn clear_sensitive_inputs(&mut self, cx: &mut App) {
        self.show_password = false;
        self.pass_input.update(cx, |inp, cx| {
            inp.clear(cx);
            inp.set_masked(true, cx);
        });
        self.otp_input.update(cx, |inp, cx| inp.clear(cx));
    }
}

/// Returns `true` when the NAS Account modal should display the read-only connected view
/// (authenticated, not in a re-login prompt, with server info present).
#[must_use]
pub(crate) fn should_show_connected_account_view(
    login_state: LoginState,
    is_relogin: bool,
    has_server_info: bool,
) -> bool {
    login_state == LoginState::Login && !is_relogin && has_server_info
}

/// Callback bundle for [`render_login_modal`].
pub struct LoginCallbacks<T: 'static> {
    pub on_close: ClickCb<T>,
    pub on_toggle_https: ClickCb<T>,
    pub on_toggle_remember: ClickCb<T>,
    pub on_toggle_show_password: ClickCb<T>,
    pub on_submit: ClickCb<T>,
    pub on_send_otp_mail: ClickCb<T>,
    pub on_offline: ClickCb<T>,
    pub on_trust_tls: ClickCb<T>,
    pub on_replace_tls_pin: ClickCb<T>,
    pub on_reject_tls: ClickCb<T>,
    pub on_sync_now: ClickCb<T>,
    pub on_sign_out: ClickCb<T>,
}

/// Renders the Synology DSM Login / ReLogin / 2FA OTP / TLS TOFU modal overlay,
/// or the read-only connected NAS account card when already authenticated.
#[allow(clippy::too_many_arguments)]
pub fn render_login_modal<T: 'static>(
    form: &LoginFormState,
    login_state: LoginState,
    is_relogin: bool,
    server_info: Option<&ServerInfo>,
    sync_status: &SyncStatus,
    pending_sync_count: usize,
    pending_tls_pin: Option<&TlsPinRecord>,
    pending_tls_mismatch: Option<&crate::state_types::TlsPinMismatchAlert>,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    cb: LoginCallbacks<T>,
) -> AnyElement {
    let close_rc: RcClickCb<T> = cb.on_close.into();
    if should_show_connected_account_view(login_state, is_relogin, server_info.is_some())
        && let Some(info) = server_info
    {
        return render_connected_account_modal(
            info,
            sync_status,
            pending_sync_count,
            locale,
            theme,
            cx,
            close_rc,
            cb.on_sync_now,
            cb.on_sign_out,
        );
    }

    let title_text = if is_relogin {
        locale.pick("Session Expired — Re-authenticate", "会话已过期 — 请重新登录")
    } else {
        locale.pick("Connect to Synology NAS", "连接到 Synology NAS")
    };
    let close_scrim = close_rc.clone();

    let header = div()
        .flex_none()
        .px_6()
        .pt_5()
        .pb_3()
        .border_b_1()
        .border_color(theme.divider)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2p5()
                .min_w_0()
                .child(
                    div()
                        .size(px(32.0))
                        .rounded(px(8.0))
                        .bg(theme.primary_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .child(svg_icon("icons/server.svg", 16.0, theme.primary)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(18.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.text)
                        .child(title_text),
                ),
        )
        .child(
            close_icon_button(
                "login-close-btn",
                theme,
                cx.listener(move |this, ev, w, cx| close_rc(this, ev, w, cx)),
            )
            .tooltip(hint(tr(locale, "close"))),
        );

    let mut body = div()
        .id("login-modal-body")
        .min_h_0()
        .flex_shrink(1.0)
        .overflow_y_scroll()
        .px_6()
        .pt_4()
        .pb_5()
        .flex()
        .flex_col()
        .gap_3();

    if let Some(alert) = pending_tls_mismatch {
        body = body.child(
            div()
                .p_3()
                .rounded(px(10.0))
                .bg(theme.danger_soft)
                .border_1()
                .border_color(theme.danger)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.danger)
                        .child(locale.pick(
                            "TLS Certificate Pin Mismatch (Possible MITM)",
                            "TLS 证书指纹不匹配（可能存在中间人攻击）",
                        )),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.text_secondary)
                        .child(alert.host_port.clone()),
                )
                .child(
                    div()
                        .p_2()
                        .rounded(px(6.0))
                        .bg(theme.input_bg)
                        .text_size(px(11.5))
                        .text_color(theme.text)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(format!("Expected SHA-256: {}", alert.expected_fingerprint))
                        .child(format!("Received SHA-256: {}", alert.actual_fingerprint)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(
                            ui_button("tls-mismatch-reject-btn", tr(locale, "cancel"), false, theme)
                                .on_click(cx.listener(cb.on_reject_tls)),
                        )
                        .child(
                            ui_button(
                                "tls-mismatch-replace-btn",
                                locale.pick("Replace Pinned Certificate", "替换已固定证书"),
                                true,
                                theme,
                            )
                            .on_click(cx.listener(cb.on_replace_tls_pin)),
                        ),
                ),
        );
    } else if let Some(pin) = pending_tls_pin {
        body = body.child(
            div()
                .p_3()
                .rounded(px(10.0))
                .bg(theme.warning_soft)
                .border_1()
                .border_color(theme.warning)
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme.warning).child(locale.pick("Self-Signed TLS Certificate (TOFU)", "检测到自签名 TLS 证书 (TOFU)")))
                .child(div().text_size(px(12.5)).text_color(theme.text_secondary).child(format!("{} | {}", pin.host_port, pin.subject)))
                .child(div().p_2().rounded(px(6.0)).bg(theme.input_bg).text_size(px(12.0)).text_color(theme.text).child(format!("SHA-256: {}", pin.sha256_fingerprint)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(ui_button("tls-reject-btn", tr(locale, "cancel"), false, theme).on_click(cx.listener(cb.on_reject_tls)))
                        .child(ui_button("tls-trust-btn", locale.pick("Trust & Pin Certificate", "信任并固定证书"), true, theme).on_click(cx.listener(cb.on_trust_tls))),
                ),
        );
    }

    body = body
        .child(labeled_entity(
            locale.pick("NAS IP / Domain / QuickConnect ID", "NAS 地址 / 域名 / QuickConnect ID"),
            form.host_input.clone(),
            theme,
        ))
        .child(labeled_entity(
            locale.pick("Username", "用户名"),
            form.user_input.clone(),
            theme,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(theme.text_secondary)
                                .child(locale.pick("Password", "密码")),
                        )
                        .child(
                            div()
                                .id("login-show-pass-btn")
                                .px_2()
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.primary_soft))
                                .text_size(px(12.0))
                                .text_color(theme.primary)
                                .on_click(cx.listener(cb.on_toggle_show_password))
                                .child(if form.show_password {
                                    locale.pick("Hide", "隐藏")
                                } else {
                                    locale.pick("Show", "显示")
                                }),
                        ),
                )
                .child(form.pass_input.clone()),
        );

    if login_state == LoginState::OtpRequired {
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.0))
                .bg(theme.primary_soft)
                .border_1()
                .border_color(theme.primary_border)
                .child(labeled_entity(
                    locale.pick("2-Factor OTP Code (6/8 digits)", "两步验证动态口令 (6/8 位)"),
                    form.otp_input.clone(),
                    theme,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .id("login-trust-device-row")
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .on_click(cx.listener(cb.on_toggle_remember))
                                .child(toggle_switch(form.remember_device, theme))
                                .child(div().text_size(px(13.0)).text_color(theme.text_secondary).child(locale.pick("Trust this device", "信任此设备"))),
                        )
                        .child(ui_button("login-mail-otp-btn", locale.pick("Send OTP Email", "发送邮箱验证码"), false, theme).on_click(cx.listener(cb.on_send_otp_mail))),
                ),
        );
    }

    body = body.child(
        div()
            .id("login-https-row")
            .flex()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .on_click(cx.listener(cb.on_toggle_https))
            .child(div().text_size(px(13.5)).text_color(theme.text_secondary).child(locale.pick("Use HTTPS (recommended)", "使用 HTTPS 加密连接 (推荐)")))
            .child(toggle_switch(form.use_https, theme)),
    );

    if let Some(info) = &form.info_message {
        body = body.child(div().p_2p5().rounded(px(8.0)).bg(theme.success_soft).text_size(px(13.0)).text_color(theme.success).child(info.clone()));
    }
    if let Some(err) = &form.error_message {
        body = body.child(div().p_2p5().rounded(px(8.0)).bg(theme.danger_soft).text_size(px(13.0)).text_color(theme.danger).child(err.clone()));
    }

    if let Some(pct) = form.sync_progress_pct {
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(12.5)).text_color(theme.primary).child(format!("{}: {pct}%", locale.pick("Connecting / Syncing", "连接 / 同步中"))))
                .child(
                    div().w_full().h(px(6.0)).rounded_full().bg(theme.control_bg).overflow_hidden().child(
                        div().h_full().w(gpui::relative(f32::from(pct.min(100)) / 100.0)).bg(theme.primary),
                    ),
                ),
        );
    }

    body = body.child(
        div()
            .pt_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(ui_button("login-offline-btn", tr(locale, "offline_demo"), false, theme).on_click(cx.listener(cb.on_offline)))
            .child(ui_button("login-submit-btn", tr(locale, "sign_in"), true, theme).on_click(cx.listener(cb.on_submit))),
    );

    let card = div()
        .id("login-modal-card")
        .occlude()
        .w(px(430.0))
        .max_w_full()
        .max_h_full()
        .overflow_hidden()
        .rounded(px(12.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(header)
        .child(body);

    div()
        .id("login-modal-scrim")
        .occlude()
        .absolute()
        .inset_0()
        .p_4()
        .bg(theme.modal_scrim)
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, ev, w, cx| close_scrim(this, ev, w, cx)))
        .child(card)
        .into_any_element()
}

fn labeled_entity(label: &str, input: Entity<TextInput>, theme: &DsTheme) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(13.0)).text_color(theme.text_secondary).child(label.to_owned()))
        .child(input)
}

#[cfg(test)]
mod tests {
    use super::should_show_connected_account_view;
    use ds_types::sync_types::LoginState;

    #[test]
    fn connected_account_view_only_when_logged_in_without_relogin() {
        assert!(should_show_connected_account_view(LoginState::Login, false, true));
        assert!(!should_show_connected_account_view(LoginState::Login, true, true));
        assert!(!should_show_connected_account_view(LoginState::Login, false, false));
        assert!(!should_show_connected_account_view(LoginState::Logout, false, true));
        assert!(!should_show_connected_account_view(LoginState::OtpRequired, false, true));
        assert!(!should_show_connected_account_view(LoginState::PwdChange, false, true));
    }
}
