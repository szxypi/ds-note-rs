//! Top app bar, modal dispatcher, and toast overlay for [`DsNoteShell`].

use crate::i18n_ui::{UiLocaleExt, tr};
use crate::state::{ActiveModal, SettingsTab, SidebarNav};
use crate::theme::DsTheme;
use crate::views::dialogs::render_dialog_modal;
use crate::views::error_modal::{ErrorModalCallbacks, render_sync_error_modal};
use crate::views::login::{LoginCallbacks, render_login_modal};
use crate::views::settings::render_settings_modal;
use crate::views::shell::{DsNoteShell, ToastNotice};
use crate::views::pdf_viewer::{PdfViewerMeta, reader_target_render_width, render_pdf_viewer};
use crate::views::viewer::{ImageViewerMeta, render_image_viewer};
use crate::views::titlebar::drag_region;
use crate::views::widgets::{hint, menu_trigger_button, pill_badge, svg_icon, tool_button, tool_divider};
use gpui::prelude::FluentBuilder;
use ds_types::sync_types::{LoginState, SyncStatus};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

impl DsNoteShell {
    pub(crate) fn render_new_note_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme.as_ref();
        let locale = self.state.locale;
        let compact = self.state.sidebar_collapsed;
        let new_label = tr(locale, "new_note");
        let encrypted = locale.pick("New encrypted note", "新建加密笔记");
        let create = div()
            .id("top-new-note")
            .aria_label(new_label)
            .tooltip(hint(format!("{new_label}  Ctrl+N")))
            .h(px(36.0))
            .when(compact, |el| el.w(px(36.0)))
            .when(!compact, |el| el.flex_1().min_w_0())
            .rounded(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .cursor_pointer()
            .text_size(px(14.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.primary_fg)
            .bg(theme.primary)
            .hover(|s| s.bg(theme.primary_hover))
            .active(|s| s.opacity(0.85))
            .on_click(cx.listener(|this, _, _, cx| {
                this.cancel_async_note_list_load();
                this.state.create_new_note(false);
                if this.state.nav.is_todo() {
                    this.state.select_nav(SidebarNav::AllNotes);
                }
                this.sync_editor_inputs_to_active_note(cx);
                this.focus_editor_body_on_next_render();
                cx.notify();
            }))
            .child(svg_icon("icons/plus.svg", 18.0, theme.primary_fg))
            .when(!compact, |el| el.child(div().min_w_0().truncate().child(new_label)));
        let encrypt = tool_button("top-new-enc-note", encrypted, false, theme)
            .size(px(36.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.card_bg)
            .on_click(cx.listener(|this, _, w, cx| {
                this.dialog_ui.prepare_input(
                    this.state.locale.pick("Passphrase...", "输入密码..."), true, "", cx,
                );
                this.dialog_ui.input.read(cx).focus_handle.clone().focus(w, cx);
                this.state.active_modal = Some(ActiveModal::NewEncryptedNote);
                cx.notify();
            }))
            .child(svg_icon("icons/lock.svg", 16.0, theme.text_secondary));
        let web_clip_label = locale.pick("Web Clip & Organize", "网页自动整理归纳");
        let web_clip_running = self.web_clip_ui.session.running;
        let web_clip = tool_button("top-web-clip-btn", web_clip_label, web_clip_running, theme)
            .size(px(36.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if web_clip_running {
                theme.primary_border
            } else {
                theme.border
            })
            .bg(if web_clip_running {
                theme.primary_soft
            } else {
                theme.card_bg
            })
            .on_click(cx.listener(|this, _, w, cx| {
                this.open_web_clip_modal(None, w, cx);
            }))
            .child(svg_icon(
                "icons/globe.svg",
                16.0,
                if web_clip_running {
                    theme.primary
                } else {
                    theme.text_secondary
                },
            ));
        div()
            .flex()
            .flex_none()
            .gap_1p5()
            .items_center()
            .when(compact, |el| el.flex_col().pt_3())
            .when(!compact, |el| el.h(px(60.0)).px_3())
            .child(create)
            .child(web_clip)
            .child(encrypt)
            .into_any_element()
    }

    pub(crate) fn render_top_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme.as_ref();
        let locale = self.state.locale;

        let width = f32::from(window.viewport_size().width);
        let compact = width < if cfg!(target_os = "windows") { 1220.0 } else { 1140.0 };
        let account = if self.state.server_info.is_some() {
            locale.pick("NAS Account", "NAS 账号")
        } else {
            locale.pick("Connect NAS", "连接 NAS")
        };
        let focused = window.is_window_active()
            && self.global_search_input.read(cx).focus_handle.is_focused(window);
        let empty = self.global_search_input.read(cx).text.is_empty();
        let filtering = self.state.advanced_search_open || self.state.has_active_list_filters();
        let search = div()
            .id("global-search")
            .flex()
            .flex_initial()
            .min_w_0()
            .w(px(440.0))
            .h(px(36.0))
            .pl_3()
            .pr_1()
            .items_center()
            .gap_2()
            .rounded(px(8.0))
            .border_1()
            .border_color(if focused { theme.primary } else { theme.border })
            .bg(if focused { theme.input_focus_bg } else { theme.input_bg })
            .cursor_text()
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, w, cx| {
                cx.stop_propagation();
                this.global_search_input.read(cx).focus_handle.clone().focus(w, cx);
            }))
            .child(svg_icon("icons/search.svg", 16.0, if focused { theme.primary } else { theme.muted }))
            .child(div().flex_1().min_w_0().child(self.global_search_input.clone()))
            .when(!empty, |el| {
                el.child(
                    tool_button("search-clear", locale.pick("Clear search", "清空搜索"), false, theme)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.global_search_input.update(cx, |input, cx| {
                                input.clear(cx);
                                cx.emit(crate::text_input::TextInputEvent::Changed(String::new()));
                            });
                            cx.notify();
                        }))
                        .child(svg_icon("icons/close.svg", 14.0, theme.muted)),
                )
            })
            .when(empty && !compact && !focused, |el| {
                el.child(
                    div().flex_none().px_1p5().py_0p5().rounded(px(4.0)).mr_1()
                        .border_1().border_color(theme.border).bg(theme.card_bg)
                        .text_size(px(11.0)).text_color(theme.muted).child("Ctrl+Shift+F"),
                )
            });

        let ai_counts = self.state.ai_bg_queue_counts_cached();
        let ai_queued = ai_counts.queued + ai_counts.running;
        let ai_failed = ai_counts.failed;
        let ai_badge_spec = if self.ai_bg_running || ai_queued > 0 {
            Some((
                "top-ai-bg-status-btn",
                "icons/sparkles.svg",
                format!(
                    "{} ({ai_queued})",
                    crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::TopbarAiRunning)
                ),
                theme.primary,
                theme.primary_soft,
                theme.primary_border,
            ))
        } else if ai_failed > 0 {
            Some((
                "top-ai-bg-failed-btn",
                "icons/warning.svg",
                format!(
                    "{} ({ai_failed})",
                    crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::TopbarAiFailed)
                ),
                theme.danger,
                theme.danger_soft,
                theme.danger,
            ))
        } else {
            None
        };
        let ai_badge = match ai_badge_spec {
            Some((id, icon, label, fg, bg, border)) => div()
                .id(id)
                .h(px(24.0))
                .px_2p5()
                .rounded_full()
                .bg(bg)
                .border_1()
                .border_color(border)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.ai_refresh_key_status();
                    this.ai_ui.session.settings_section =
                        crate::ai_state::AiSettingsSection::BgTasks;
                    this.state.active_modal = Some(ActiveModal::Settings(SettingsTab::Ai));
                    cx.notify();
                }))
                .child(svg_icon(icon, 12.0, fg))
                .child(label)
                .into_any_element(),
            None => div().into_any_element(),
        };

        let conflict_badge = if !self.state.offline_demo_mode && self.state.conflict_count > 0 {
            let count = self.state.conflict_count;
            let label = if locale == crate::i18n_ui::UiLocale::ZhCn {
                format!("冲突 ({count})")
            } else {
                format!("Conflicts ({count})")
            };
            div()
                .id("top-sync-conflict-btn")
                .h(px(24.0))
                .px_2p5()
                .rounded_full()
                .bg(theme.danger_soft)
                .border_1()
                .border_color(theme.danger)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.danger)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(rec) = this.state.next_sync_conflict() {
                        this.state.active_modal = Some(ActiveModal::Conflict(rec.info));
                        cx.notify();
                    }
                }))
                .child(svg_icon("icons/warning.svg", 12.5, theme.danger))
                .child(label)
                .into_any_element()
        } else {
            div().into_any_element()
        };

        let sync_badge = match &self.state.sync_status {
            SyncStatus::Idle if self.state.offline_demo_mode => div().into_any_element(),
            SyncStatus::Idle | SyncStatus::Synced { .. }
                if !self.state.offline_demo_mode && self.state.pending_sync_count > 0 =>
            {
                let count = self.state.pending_sync_count;
                let label = if locale == crate::i18n_ui::UiLocale::ZhCn {
                    format!("待同步 ({count})")
                } else {
                    format!("Pending ({count})")
                };
                div()
                    .id("top-sync-pending-btn")
                    .h(px(24.0))
                    .px_2p5()
                    .rounded_full()
                    .bg(theme.warning_soft)
                    .border_1()
                    .border_color(theme.warning)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.warning)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_sync_manual(cx);
                    }))
                    .child(svg_icon("icons/sync.svg", 12.5, theme.warning))
                    .child(label)
                    .into_any_element()
            }
            SyncStatus::Idle | SyncStatus::Synced { .. } => div()
                .flex().gap_1().items_center().text_size(px(12.0)).text_color(theme.success)
                .child(svg_icon("icons/check.svg", 14.0, theme.success))
                .child(tr(locale, "synced")).into_any_element(),
            SyncStatus::Syncing { progress_pct, .. } => pill_badge(
                format!("{} {progress_pct}%", tr(locale, "syncing")),
                theme.primary,
                theme.primary_soft,
            ).into_any_element(),
            SyncStatus::Offline { pending_count, .. } => {
                let n = (*pending_count).max(self.state.pending_sync_count);
                let label = if n > 0 {
                    if locale == crate::i18n_ui::UiLocale::ZhCn {
                        format!("离线 ({n})")
                    } else {
                        format!("Offline ({n})")
                    }
                } else {
                    locale.pick("Offline", "离线").to_owned()
                };
                div()
                    .id("top-sync-offline-btn")
                    .h(px(24.0))
                    .px_2p5()
                    .rounded_full()
                    .bg(theme.warning_soft)
                    .border_1()
                    .border_color(theme.warning)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.warning)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_sync_manual(cx);
                    }))
                    .child(svg_icon("icons/warning.svg", 12.5, theme.warning))
                    .child(label)
                    .into_any_element()
            }
            SyncStatus::Error {
                message,
                auth_required,
                ..
            } => {
                let raw_err = message.clone();
                let label = self.last_sync_error.as_ref().map_or_else(
                    || {
                        if *auth_required {
                            locale.pick("Re-login", "会话过期").to_owned()
                        } else {
                            locale.pick("Sync Error", "同步失败").to_owned()
                        }
                    },
                    |fe| fe.badge.clone(),
                );
                div()
                    .id("top-sync-error-btn")
                    .h(px(24.0))
                    .px_2p5()
                    .rounded_full()
                    .bg(theme.danger_soft)
                    .border_1()
                    .border_color(theme.danger)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.danger)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_sync_error_modal(&raw_err, cx);
                    }))
                    .child(svg_icon("icons/warning.svg", 12.5, theme.danger))
                    .child(label)
                    .into_any_element()
            }
        };

        div()
            .h_full()
            .flex_1()
            .min_w_0()
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .child(search)
            .child(
                tool_button("top-adv-search-btn", locale.pick("Advanced filters", "高级筛选"), filtering, theme)
                    .px_2()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.advanced_search_open = !this.state.advanced_search_open;
                        cx.notify();
                    }))
                    .child(svg_icon("icons/filter.svg", 16.0, if filtering { theme.primary } else { theme.text_secondary }))
                    .when(!compact, |el| el.child(locale.pick("Filter", "筛选"))),
            )
            .child(drag_region("titlebar-drag-spacer").min_w(px(20.0)).flex_1())
            .child(ai_badge)
            .child(conflict_badge)
            .child(sync_badge)
            .child(
                tool_button("top-sync-btn", format!("{}  F5", tr(locale, "sync_now")), false, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.trigger_sync_manual(cx)))
                    .child(svg_icon("icons/sync.svg", 16.0, theme.text_secondary))
                    .when(!compact && self.state.offline_demo_mode, |el| el.px_2().child(tr(locale, "sync_now"))),
            )
            .child(tool_divider(theme))
            .child(
                tool_button("top-login-btn", account, false, theme)
                    .px_2()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(info) = this.state.server_info.clone() {
                            this.login_ui.prefill_from_server(&info, cx);
                        } else {
                            this.login_ui.clear_sensitive_inputs(cx);
                        }
                        this.state.active_modal = Some(ActiveModal::Login { is_relogin: false });
                        cx.notify();
                    }))
                    .child(svg_icon("icons/server.svg", 16.0, theme.text_secondary))
                    .when(!compact, |el| el.child(account)),
            )
            .child(
                menu_trigger_button("top-theme-btn", locale.pick("Appearance", "外观主题"), self.theme_menu_open, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.theme_menu_open = !this.theme_menu_open;
                        cx.notify();
                    }))
                    .child(svg_icon(
                        if theme.is_dark() { "icons/sun.svg" } else { "icons/moon.svg" },
                        16.0,
                        if self.theme_menu_open { theme.primary } else { theme.text_secondary },
                    )),
            )
            .child(
                menu_trigger_button(
                    "top-settings-btn",
                    tr(locale, "settings"),
                    matches!(self.state.active_modal, Some(ActiveModal::Settings(_))),
                    theme,
                )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync_custom_font_input(cx);
                        this.state.active_modal = Some(ActiveModal::Settings(SettingsTab::General));
                        cx.notify();
                    }))
                    .child(svg_icon("icons/settings.svg", 16.0, theme.text_secondary)),
            )
            .when(cfg!(target_os = "windows"), |el| el.child(tool_divider(theme)))
            .into_any_element()
    }

    pub(crate) fn render_active_modal(
        &mut self,
        modal: ActiveModal,
        theme: &DsTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match modal {
            ActiveModal::Login { is_relogin } => Some(render_login_modal(
                &self.login_ui,
                self.state.login_state,
                is_relogin,
                self.state.server_info.as_ref(),
                &self.state.sync_status,
                self.state.pending_sync_count,
                self.state.pending_tls_pin.as_ref(),
                self.state.pending_tls_mismatch.as_ref(),
                self.state.locale,
                theme,
                cx,
                LoginCallbacks {
                    on_close: Box::new(|this, _, _, cx| {
                        this.login_ui.clear_sensitive_inputs(cx);
                        this.state.active_modal = None;
                        cx.notify();
                    }),
                    on_toggle_https: Box::new(|this, _, _, cx| {
                        this.login_ui.use_https = !this.login_ui.use_https;
                        cx.notify();
                    }),
                    on_toggle_remember: Box::new(|this, _, _, cx| {
                        this.login_ui.remember_device = !this.login_ui.remember_device;
                        cx.notify();
                    }),
                    on_toggle_show_password: Box::new(move |this, _, _, cx| {
                        if this.state.login_state == LoginState::Login && !is_relogin {
                            return;
                        }
                        let show = !this.login_ui.show_password;
                        this.login_ui.show_password = show;
                        this.login_ui
                            .pass_input
                            .update(cx, |inp, cx| inp.set_masked(!show, cx));
                        cx.notify();
                    }),
                    on_submit: Box::new(|this, _, _, cx| this.submit_login(cx)),
                    on_send_otp_mail: Box::new(|this, _, _, cx| this.send_otp_recovery_mail(cx)),
                    on_offline: Box::new(|this, _, _, cx| {
                        this.login_ui.clear_sensitive_inputs(cx);
                        this.state.offline_demo_mode = true;
                        this.state.active_modal = None;
                        this.show_toast(
                            this.state
                                .locale
                                .pick("Running in offline local-first mode", "已进入离线本地模式"),
                            false,
                            cx,
                        );
                    }),
                    on_trust_tls: Box::new(|this, _, _, cx| {
                        this.state.pending_tls_mismatch = None;
                        if let Some(pin) = this.state.pending_tls_pin.take() {
                            let _ = this.state.vault_store.save_tls_pin(&pin);
                            this.show_toast(
                                this.state
                                    .locale
                                    .pick("Trusted and pinned TLS certificate", "已信任并固定 TLS 证书"),
                                false,
                                cx,
                            );
                        }
                        cx.notify();
                    }),
                    on_replace_tls_pin: Box::new(|this, _, _, cx| {
                        if let Some(alert) = this.state.pending_tls_mismatch.take() {
                            let pin = ds_types::sync_types::TlsPinRecord {
                                host_port: alert.host_port.clone(),
                                sha256_fingerprint: alert.actual_fingerprint,
                                subject: alert.host_port,
                                trusted_at: chrono::Utc::now().timestamp(),
                            };
                            let _ = this.state.vault_store.save_tls_pin(&pin);
                            this.show_toast(
                                this.state
                                    .locale
                                    .pick("Replaced pinned TLS certificate", "已替换固定的 TLS 证书"),
                                false,
                                cx,
                            );
                        }
                        cx.notify();
                    }),
                    on_reject_tls: Box::new(|this, _, _, cx| {
                        this.state.pending_tls_pin = None;
                        this.state.pending_tls_mismatch = None;
                        cx.notify();
                    }),
                    on_sync_now: Box::new(|this, _, _, cx| {
                        this.state.active_modal = None;
                        this.trigger_sync_manual(cx);
                    }),
                    on_sign_out: Box::new(|this, _, _, cx| {
                        this.state.unlink_account();
                        this.state.cleanup_temp_previews();
                        this.pdf_cache.clear_all();
                        this.pdf_viewer_ui.clear_sensitive_inputs(cx);
                        crate::views::note_popout::close_all_popouts(cx);
                        this.sync_editor_inputs_to_active_note(cx);
                        this.login_ui.clear_sensitive_inputs(cx);
                        this.state.active_modal = Some(ActiveModal::Login { is_relogin: false });
                        this.show_toast(
                            this.state
                                .locale
                                .pick("Signed out of NAS account", "已退出 NAS 账号"),
                            false,
                            cx,
                        );
                    }),
                },
            )),
            ActiveModal::Settings(tab) => Some(render_settings_modal(
                &self.state,
                tab,
                self.custom_font_input.clone(),
                &self.ai_ui,
                theme,
                cx,
                Self::handle_settings_action,
            )),
            ActiveModal::ImageViewer {
                title,
                ref_id,
                dimensions,
            } => {
                let image = self.state.cached_image(&ref_id);
                let natural_size = self.state.cached_image_dimensions(&ref_id);
                let external_target = self.state.active_note.as_ref().and_then(|n| {
                    n.attachments
                        .values()
                        .find(|a| {
                            a.ref_id.as_deref() == Some(ref_id.as_str())
                                || a.file_id.as_str() == ref_id.as_str()
                                || a.remote_file_id.as_ref().map(|id| id.as_str())
                                    == Some(ref_id.as_str())
                        })
                        .map(|a| (a.file_id.clone(), a.filename.clone()))
                });
                let can_open_external = external_target.is_some();
                let ext_target_cb = external_target;
                Some(render_image_viewer(
                    ImageViewerMeta {
                        title: &title,
                        ref_id: &ref_id,
                        dimensions: &dimensions,
                        natural_size,
                        image,
                        locale: self.state.locale,
                        is_loading: self.editor_ui.hydrating_images,
                        can_open_external,
                    },
                    &self.viewer_ui,
                    theme,
                    cx,
                    |this, _, _, cx| {
                        this.state.active_modal = None;
                        cx.notify();
                    },
                    |this, zoom, cx| {
                        this.viewer_ui.zoom_pct = zoom;
                        cx.notify();
                    },
                    move |this, _, _, cx| {
                        if let Some((fid, fname)) = ext_target_cb.clone() {
                            this.open_attachment_externally(fid, fname, cx);
                        }
                    },
                ))
            }
            ActiveModal::PdfViewer { file_id, filename } => {
                let fid_str = file_id.as_str();
                let cur_page = self.pdf_viewer_ui.current_page;
                let zoom = self.pdf_viewer_ui.zoom_pct;
                let page_pts = self
                    .pdf_cache
                    .get_any_width_page(fid_str, cur_page, 0)
                    .map(|c| c.page_pts);
                let width_bucket = crate::pdf_render::quantize_pdf_width(
                    reader_target_render_width(zoom, page_pts),
                );
                let cached = self
                    .pdf_cache
                    .get_any_width_page(fid_str, cur_page, width_bucket);
                let file_size = self
                    .state
                    .active_note
                    .as_ref()
                    .and_then(|n| n.attachments.values().find(|a| a.file_id == file_id))
                    .map_or(0, |a| a.size);
                let page_count = cached
                    .as_ref()
                    .map(|c| c.page_count)
                    .or_else(|| self.pdf_cache.doc_page_counts.get(fid_str).copied());
                let doc_err = self.pdf_cache.doc_errors.get(fid_str);
                let password_required = matches!(
                    doc_err,
                    Some(
                        crate::pdf_render::PdfRenderError::PasswordRequired
                            | crate::pdf_render::PdfRenderError::InvalidPassword
                    )
                );
                let error = match doc_err {
                    Some(
                        crate::pdf_render::PdfRenderError::PasswordRequired
                        | crate::pdf_render::PdfRenderError::InvalidPassword,
                    )
                    | None => None,
                    Some(err) => Some(crate::views::shell_pdf::localize_pdf_error(
                        err,
                        self.state.locale,
                    )),
                };
                let is_hydrating_remote = self.pdf_cache.fetching_remote_blobs.contains(&file_id)
                    || (self.editor_ui.hydrating_images && cached.is_none());
                let is_loading = self.pdf_cache.is_page_in_flight(fid_str, cur_page)
                    || is_hydrating_remote;
                Some(render_pdf_viewer(
                    PdfViewerMeta {
                        file_id: &file_id,
                        filename: &filename,
                        file_size,
                        page_count,
                        page_pts: cached.as_ref().map(|c| c.page_pts),
                        pixel_size: cached.as_ref().map(|c| c.pixel_size),
                        page_image: cached.as_ref().map(|c| c.image.clone()),
                        is_loading,
                        is_hydrating_remote,
                        password_required,
                        error: error.as_deref(),
                        locale: self.state.locale,
                    },
                    &self.pdf_viewer_ui,
                    theme,
                    window,
                    cx,
                    Self::handle_pdf_viewer_action,
                ))
            }
            ActiveModal::SyncError {
                title,
                hint,
                detail,
                auth_required,
            } => {
                let detail_copy = detail.clone();
                Some(render_sync_error_modal(
                    &title,
                    &hint,
                    &detail,
                    auth_required,
                    self.state.locale,
                    theme,
                    cx,
                    ErrorModalCallbacks {
                        on_close: Box::new(|this, _, _, cx| {
                            this.state.active_modal = None;
                            cx.notify();
                        }),
                        on_copy: Box::new(move |this, _, _, cx| {
                            this.copy_text_with_toast(detail_copy.clone(), cx);
                        }),
                        on_dismiss: Box::new(|this, _, _, cx| {
                            this.state.sync_status = SyncStatus::Idle;
                            this.last_sync_error = None;
                            this.state.active_modal = None;
                            cx.notify();
                        }),
                        on_retry: Box::new(move |this, _, _, cx| {
                            this.state.active_modal = None;
                            if auth_required {
                                if let Some(info) = this.state.server_info.clone() {
                                    this.login_ui.prefill_from_server(&info, cx);
                                }
                                this.state.active_modal =
                                    Some(ActiveModal::Login { is_relogin: true });
                                cx.notify();
                            } else {
                                this.trigger_sync_manual(cx);
                            }
                        }),
                    },
                ))
            }
            ActiveModal::Ai(kind) => Some(crate::views::ai_modals::render_ai_modal(
                &kind,
                &self.state,
                &self.ai_ui,
                theme,
                cx,
                Self::handle_ai_action,
            )),
            ActiveModal::WebClip => Some(crate::views::web_clip_modal::render_web_clip_modal(
                &self.state,
                &self.web_clip_ui,
                theme,
                cx,
                Self::handle_web_clip_action,
            )),
            other => render_dialog_modal(
                &other,
                &self.state,
                &self.dialog_ui,
                &self.ai_ui,
                theme,
                cx,
                Self::handle_dialog_action,
            ),
        }
    }

    pub(crate) fn render_toast_pill(
        &self,
        toast: &ToastNotice,
        theme: &DsTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.state.locale;
        let is_err = toast.is_error;
        let accent = if is_err { theme.danger } else { theme.primary };
        let mut row = div()
            .id("app-toast-card")
            .absolute()
            .bottom(px(20.0))
            .right(px(24.0))
            .max_w(px(420.0))
            .min_w(px(220.0))
            .rounded(px(10.0))
            .bg(theme.modal_bg)
            .border_1()
            .border_color(if is_err { theme.danger } else { theme.border })
            .shadow(theme.modal_shadow())
            .px_3p5()
            .py_2p5()
            .flex()
            .items_center()
            .gap_2p5()
            .child(svg_icon(
                if is_err { "icons/warning.svg" } else { "icons/check.svg" },
                16.0,
                accent,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(toast.message.clone()),
            );

        if let Some(detail) = &toast.detail {
            let detail_owned = detail.clone();
            row = row.child(
                div()
                    .id("toast-detail-btn")
                    .flex_none()
                    .px_2()
                    .py_0p5()
                    .rounded(px(6.0))
                    .bg(theme.danger_soft)
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.danger)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toast = None;
                        this.open_sync_error_modal(&detail_owned, cx);
                    }))
                    .child(locale.pick("Details", "详情")),
            );
        }

        row.child(
            div()
                .id("toast-close-btn")
                .flex_none()
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|s| s.bg(theme.control_hover_bg))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toast = None;
                    cx.notify();
                }))
                .child(svg_icon("icons/close.svg", 11.0, theme.muted)),
        )
        .into_any_element()
    }
}
