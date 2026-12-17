//! Tabbed Settings modal (General, Desktop/Tray, To-Do, Import/Export, Account, Admin)
//! and shared card/row primitives for settings tab renderers.

use crate::ai_state::{AiAction, AiUiState};
use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::state::{ActiveModal, AppState, EditorMode, SettingsTab};
use crate::text_input::TextInput;
use crate::theme::{DsTheme, ThemeMode};
use crate::views::settings_tabs::render_settings_tab_body;
use crate::views::widgets::{close_icon_button, hint, pill_badge, svg_icon, toggle_switch};
use ds_types::models::{DefaultEditorMode, TodoPriority};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementId, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Window, div, px,
};

/// Actions triggered inside the Settings modal.
#[derive(Debug, Clone)]
pub enum SettingsAction {
    Close,
    SelectTab(SettingsTab),
    CycleFontSize,
    SetFontSize(u8),
    SetEditorFontFamily(Option<String>),
    ApplyCustomFontFamily,
    SetDefaultEditorMode(DefaultEditorMode),
    ToggleMdFocusMode,
    ToggleMdAutoPair,
    ToggleCopyDeleteOrig,
    SetEncryptAutoLockMins(Option<u32>),
    ToggleSearchAttachment,
    ToggleCloseToTray,
    ToggleTodoShowBadge,
    CycleTodoPurgeMonths,
    SetTodoPurgeMonths(Option<u8>),
    SetTodoDefaultPriority(TodoPriority),
    SetTodoDefaultReminder(Option<i64>),
    SetTheme(ThemeMode),
    SetLocale(UiLocale),
    OpenNsxTransfer(bool),
    ImportLegacyNoteData,
    ExportDiagnostics,
    OpenLogin,
    UnlinkAccount,
    SetShareMode(String),
    Ai(AiAction),
}

fn tab_meta(tab: SettingsTab, locale: UiLocale) -> (&'static str, &'static str, &'static str) {
    match tab {
        SettingsTab::General => (
            "icons/sliders.svg",
            locale.pick("General", "常规"),
            locale.pick(
                "Typography, editing workflow, encryption & search",
                "排版、编辑方式、加密锁定与检索偏好",
            ),
        ),
        SettingsTab::DesktopTray => (
            "icons/palette.svg",
            locale.pick("Desktop & Theme", "桌面与主题"),
            locale.pick(
                "Window behavior, visual themes & interface language",
                "托盘行为、外观主题与界面语言",
            ),
        ),
        SettingsTab::TodoSettings => (
            "icons/todo.svg",
            locale.pick("To-Do", "待办设置"),
            locale.pick(
                "Sidebar badges, auto-cleanup & default task options",
                "待办角标、自动清理与新建默认项",
            ),
        ),
        SettingsTab::ImportExport => (
            "icons/archive.svg",
            locale.pick("Import & Export", "导入与导出"),
            locale.pick(
                "Archive transfer, legacy migration & diagnostics",
                "归档导入导出、旧版迁移与诊断日志",
            ),
        ),
        SettingsTab::Account => (
            "icons/cloud.svg",
            locale.pick("Account & Sync", "账号与同步"),
            locale.pick(
                "Synology NAS connection & sync credentials",
                "群晖 NAS 连接状态与账号关联",
            ),
        ),
        SettingsTab::Admin => (
            "icons/shield.svg",
            locale.pick("Admin", "管理"),
            locale.pick(
                "Server-level sharing policy for administrators",
                "管理员级别的公开共享策略",
            ),
        ),
        SettingsTab::Ai => (
            "icons/sparkles.svg",
            locale.pick("AI Assistant", "AI 助手"),
            locale.pick(
                "Model providers, API keys, privacy & custom prompts",
                "模型服务、API Key、隐私与自定义提示词",
            ),
        ),
    }
}

fn render_nav_group<T: 'static>(
    group_label: &'static str,
    items: &[(&'static str, SettingsTab)],
    active_tab: SettingsTab,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: &(impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static),
) -> Div {
    let hover_bg = theme.sidebar_hover;
    let hover_fg = theme.text;
    let mut group = div().flex().flex_col().gap_0p5().child(
        div()
            .px_2p5()
            .pb_1()
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted)
            .child(group_label),
    );
    for &(id, tab) in items {
        let (icon, label, _) = tab_meta(tab, locale);
        let active = tab == active_tab;
        let item = div()
            .id(id)
            .px_2p5()
            .py_2()
            .rounded(px(8.0))
            .flex()
            .items_center()
            .gap_2p5()
            .cursor_pointer()
            .text_size(px(13.0))
            .when(active, |el| {
                el.bg(theme.primary_soft)
                    .text_color(theme.primary)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(svg_icon(icon, 16.0, theme.primary))
            })
            .when(!active, |el| {
                el.text_color(theme.text_secondary)
                    .font_weight(FontWeight::MEDIUM)
                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                    .child(svg_icon(icon, 16.0, theme.muted))
            })
            .on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, SettingsAction::SelectTab(tab), cx)
            }))
            .child(div().min_w_0().truncate().child(label));
        group = group.child(item);
    }
    group
}

const SETTINGS_MODAL_RADIUS: f32 = 14.0;
const SETTINGS_MODAL_INNER_RADIUS: f32 = SETTINGS_MODAL_RADIUS - 1.0;
const SETTING_CARD_RADIUS: f32 = 10.0;
const SETTING_CARD_INNER_RADIUS: f32 = SETTING_CARD_RADIUS - 1.0;

/// Renders the two-pane Settings modal dialog with responsive clamping and scrim dismiss.
pub fn render_settings_modal<T: 'static>(
    state: &AppState,
    active_tab: SettingsTab,
    custom_font_input: Entity<TextInput>,
    ai_ui: &AiUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let is_admin = state.server_info.as_ref().is_some_and(|s| s.is_admin);

    let pref_tabs = [
        ("tab-general", SettingsTab::General),
        ("tab-desktop", SettingsTab::DesktopTray),
        ("tab-todo", SettingsTab::TodoSettings),
        ("tab-ai", SettingsTab::Ai),
    ];
    let mut data_tabs = vec![
        ("tab-import", SettingsTab::ImportExport),
        ("tab-account", SettingsTab::Account),
    ];
    if is_admin {
        data_tabs.push(("tab-admin", SettingsTab::Admin));
    }

    let nav_header = div()
        .flex_none()
        .px_4()
        .pt_4()
        .pb_3()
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
                .child(
                    div()
                        .size(px(28.0))
                        .rounded(px(8.0))
                        .bg(theme.primary_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .child(svg_icon("icons/settings.svg", 15.0, theme.primary)),
                )
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.text)
                        .truncate()
                        .child(tr(locale, "settings")),
                ),
        )
        .child(
            div()
                .px_1p5()
                .py(px(2.0))
                .rounded(px(5.0))
                .bg(theme.control_bg)
                .border_1()
                .border_color(theme.divider)
                .text_size(px(11.0))
                .text_color(theme.muted)
                .flex_none()
                .child("Ctrl+,"),
        );

    let nav_list = div()
        .id("settings-nav-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_4()
        .child(render_nav_group(
            locale.pick("Preferences", "偏好设置"),
            &pref_tabs,
            active_tab,
            locale,
            theme,
            cx,
            &on_action,
        ))
        .child(render_nav_group(
            locale.pick("Data & Account", "数据与账号"),
            &data_tabs,
            active_tab,
            locale,
            theme,
            cx,
            &on_action,
        ));

    let account_label: SharedString = state
        .server_info
        .as_ref()
        .map(|info| info.username.clone().into())
        .unwrap_or_else(|| locale.pick("Local Mode", "本地模式").into());
    let dot_color = if state.server_info.is_some() {
        theme.success
    } else {
        theme.muted_subtle
    };
    let nav_hover_bg = theme.sidebar_hover;
    let toggle_hover_bg = theme.control_hover_bg;
    let toggled_theme = state.theme_mode.toggled();

    let nav_footer = div()
        .flex_none()
        .p_3()
        .border_t_1()
        .border_color(theme.divider)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .id("settings-nav-account-pill")
                .flex_1()
                .min_w_0()
                .px_2()
                .py_1p5()
                .rounded(px(7.0))
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .hover(move |s| s.bg(nav_hover_bg))
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, SettingsAction::SelectTab(SettingsTab::Account), cx)
                }))
                .child(div().size(px(7.0)).rounded_full().flex_none().bg(dot_color))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .child(account_label),
                ),
        )
        .child(
            div()
                .id("settings-nav-theme-toggle")
                .size(px(28.0))
                .rounded(px(7.0))
                .bg(theme.control_bg)
                .border_1()
                .border_color(theme.divider)
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .cursor_pointer()
                .hover(move |s| s.bg(toggle_hover_bg))
                .tooltip(hint(locale.pick("Toggle Light / Dark", "切换浅色 / 深色")))
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, SettingsAction::SetTheme(toggled_theme), cx)
                }))
                .child(svg_icon(
                    if state.theme_mode.is_dark() {
                        "icons/sun.svg"
                    } else {
                        "icons/moon.svg"
                    },
                    14.0,
                    theme.text_secondary,
                )),
        );

    let left_rail = div()
        .w(px(236.0))
        .flex_none()
        .h_full()
        .rounded_l(px(SETTINGS_MODAL_INNER_RADIUS))
        .bg(theme.sidebar_bg)
        .border_r_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .child(nav_header)
        .child(nav_list)
        .child(nav_footer);

    let (active_icon, active_title, active_subtitle) = tab_meta(active_tab, locale);
    let close_scrim = on_action.clone();
    let close_btn_cb = on_action.clone();
    let body = render_settings_tab_body(state, active_tab, custom_font_input, ai_ui, theme, cx, on_action);

    let content_header = div()
        .flex_none()
        .px_6()
        .py_4()
        .border_b_1()
        .border_color(theme.divider)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .size(px(34.0))
                        .rounded(px(9.0))
                        .bg(theme.primary_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .child(svg_icon(active_icon, 17.0, theme.primary)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(17.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text)
                                .truncate()
                                .child(active_title),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .truncate()
                                .child(active_subtitle),
                        ),
                ),
        )
        .child(
            close_icon_button(
                "settings-close-btn",
                theme,
                cx.listener(move |this, _, _, cx| close_btn_cb(this, SettingsAction::Close, cx)),
            )
            .tooltip(hint(tr(locale, "close"))),
        );

    let right_pane = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(content_header)
        .child(
            div()
                .id("settings-modal-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_6()
                .py_5()
                .child(body),
        );

    let card = div()
        .id("settings-modal-card")
        .occlude()
        .w(px(1020.0))
        .h(px(720.0))
        .max_w_full()
        .max_h_full()
        .overflow_hidden()
        .rounded(px(SETTINGS_MODAL_RADIUS))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_row()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(left_rail)
        .child(right_pane);

    div()
        .id("settings-modal-scrim")
        .occlude()
        .absolute()
        .inset_0()
        .p_4()
        .bg(theme.modal_scrim)
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| close_scrim(this, SettingsAction::Close, cx)))
        .child(card)
        .into_any_element()
}

/// Applies a [`SettingsAction`] to [`AppState`] and returns the new [`ThemeMode`] if changed.
pub fn apply_settings_action(state: &mut AppState, action: SettingsAction) -> Option<ThemeMode> {
    match action {
        SettingsAction::Close => state.active_modal = None,
        SettingsAction::SelectTab(tab) => state.active_modal = Some(ActiveModal::Settings(tab)),
        SettingsAction::CycleFontSize => {
            state.settings.font_size = match state.settings.font_size {
                14 => 15,
                15 => 16,
                16 => 18,
                18 => 20,
                20 => 22,
                22 => 24,
                _ => 14,
            };
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::SetFontSize(size) => {
            state.settings.font_size = size.clamp(12, 32);
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::SetEditorFontFamily(family) => {
            state.settings.editor_font_family = family.filter(|s| !s.trim().is_empty());
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::SetDefaultEditorMode(mode) => {
            state.settings.default_editor_mode = mode;
            state.editor_mode = EditorMode::from_default(mode);
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::ToggleMdFocusMode => {
            state.settings.md_focus_mode = !state.settings.md_focus_mode;
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::ToggleMdAutoPair => {
            state.settings.md_auto_pair = !state.settings.md_auto_pair;
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::ToggleCopyDeleteOrig => {
            state.settings.copy_delete_orig = !state.settings.copy_delete_orig;
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::SetEncryptAutoLockMins(mins) => {
            state.settings.encrypt_auto_lock_mins = mins.filter(|&m| m > 0);
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::ToggleSearchAttachment => {
            state.settings.search_attachment = !state.settings.search_attachment;
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::ToggleCloseToTray => state.set_close_to_tray(!state.settings.close_to_tray),
        SettingsAction::ToggleTodoShowBadge => {
            state.settings.todo_show_badge = !state.settings.todo_show_badge;
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::CycleTodoPurgeMonths => {
            state.settings.todo_purge_months = match state.settings.todo_purge_months {
                None => Some(1),
                Some(1) => Some(3),
                Some(3) => Some(6),
                Some(6) => Some(12),
                _ => None,
            };
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::SetTodoPurgeMonths(months) => {
            state.settings.todo_purge_months = months.filter(|&m| m > 0);
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::SetTodoDefaultPriority(prio) => {
            state.settings.todo_priority = prio;
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::SetTodoDefaultReminder(off) => {
            state.settings.todo_reminder_offset = off;
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::SetTheme(mode) if state.theme_mode != mode => {
            return Some(state.set_theme(mode));
        }
        SettingsAction::SetTheme(_) => {}
        SettingsAction::SetLocale(loc) => state.set_locale(loc),
        SettingsAction::OpenNsxTransfer(is_export) => {
            state.active_modal = Some(ActiveModal::NsxTransfer { is_export });
        }
        SettingsAction::ApplyCustomFontFamily
        | SettingsAction::ImportLegacyNoteData
        | SettingsAction::ExportDiagnostics => {}
        SettingsAction::OpenLogin => {
            state.active_modal = Some(ActiveModal::Login { is_relogin: false })
        }
        SettingsAction::UnlinkAccount => state.unlink_account(),
        SettingsAction::SetShareMode(mode) => {
            state.settings.share_mode = Some(mode);
            let _ = state.note_store.save_settings(&state.settings);
        }
        SettingsAction::Ai(_) => {}
    }
    None
}

/// Renders a `30x30` rounded square icon badge with `fg` tint over `bg`.
pub(crate) fn setting_icon_badge(icon_path: &'static str, fg: Hsla, bg: Hsla) -> Div {
    div()
        .size(px(30.0))
        .rounded(px(8.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .child(svg_icon(icon_path, 15.0, fg))
}

/// Renders a settings section with an icon-prefixed header, optional right badge, and content.
pub(crate) fn setting_section(
    icon_path: &'static str,
    title: impl Into<SharedString>,
    badge: Option<SharedString>,
    theme: &DsTheme,
    content: impl IntoElement,
) -> Div {
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .child(svg_icon(icon_path, 14.0, theme.muted))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_secondary)
                        .truncate()
                        .child(title.into()),
                ),
        )
        .when_some(badge, |el, b| {
            el.child(pill_badge(b, theme.primary, theme.primary_soft))
        });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(header)
        .child(content)
}

/// Renders an elevated card container for settings controls.
pub(crate) fn setting_card(theme: &DsTheme) -> Div {
    div()
        .rounded(px(SETTING_CARD_RADIUS))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.divider)
        .overflow_hidden()
        .flex()
        .flex_col()
}

/// Renders a [`setting_card`] populated with rows separated by hairline dividers.
pub(crate) fn setting_card_rows(theme: &DsTheme, rows: Vec<AnyElement>) -> Div {
    let mut card = setting_card(theme);
    for (idx, row) in rows.into_iter().enumerate() {
        if idx > 0 {
            card = card.child(div().border_t_1().border_color(theme.divider).child(row));
        } else {
            card = card.child(row);
        }
    }
    card
}

/// Renders a header row with an icon badge, title, optional description, and optional right pill badge.
pub(crate) fn setting_row_header(
    icon_path: &'static str,
    label: impl Into<SharedString>,
    desc: Option<&str>,
    right_badge: Option<SharedString>,
    theme: &DsTheme,
) -> Div {
    let desc_owned = desc.map(str::to_owned);
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flex_1()
                .min_w_0()
                .child(setting_icon_badge(
                    icon_path,
                    theme.text_secondary,
                    theme.control_bg,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(label.into()),
                        )
                        .when_some(desc_owned, |el, d| {
                            el.child(div().text_size(px(12.0)).text_color(theme.muted).child(d))
                        }),
                ),
        )
        .when_some(right_badge, |el, b| {
            el.child(pill_badge(b, theme.primary, theme.primary_soft))
        })
}

/// Renders a clickable toggle setting row with an icon badge and capsule switch.
pub(crate) fn setting_toggle_row(
    id: &'static str,
    icon_path: &'static str,
    label: impl Into<SharedString>,
    desc: Option<&str>,
    checked: bool,
    theme: &DsTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let hover_bg = theme.card_hover_bg;
    let (icon_fg, icon_bg) = if checked {
        (theme.primary, theme.primary_soft)
    } else {
        (theme.text_secondary, theme.control_bg)
    };
    let desc_owned = desc.map(str::to_owned);

    div()
        .id(id)
        .px_4()
        .py_3()
        .rounded(px(SETTING_CARD_INNER_RADIUS))
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flex_1()
                .min_w_0()
                .child(setting_icon_badge(icon_path, icon_fg, icon_bg))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(label.into()),
                        )
                        .when_some(desc_owned, |el, d| {
                            el.child(div().text_size(px(12.0)).text_color(theme.muted).child(d))
                        }),
                ),
        )
        .child(toggle_switch(checked, theme))
}

/// Renders a clickable setting row with a right-side action value pill and chevron.
pub(crate) fn setting_action_row(
    id: &'static str,
    icon_path: &'static str,
    label: impl Into<SharedString>,
    desc: Option<&str>,
    value: impl Into<SharedString>,
    theme: &DsTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let hover_bg = theme.card_hover_bg;
    let desc_owned = desc.map(str::to_owned);

    div()
        .id(id)
        .px_4()
        .py_3()
        .rounded(px(SETTING_CARD_INNER_RADIUS))
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flex_1()
                .min_w_0()
                .child(setting_icon_badge(
                    icon_path,
                    theme.text_secondary,
                    theme.control_bg,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(label.into()),
                        )
                        .when_some(desc_owned, |el, d| {
                            el.child(div().text_size(px(12.0)).text_color(theme.muted).child(d))
                        }),
                ),
        )
        .child(
            div()
                .px_2p5()
                .py_1()
                .rounded(px(6.0))
                .bg(theme.primary_soft)
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.primary)
                .flex()
                .items_center()
                .gap_1()
                .flex_none()
                .child(value.into())
                .child(svg_icon("icons/chevron-right.svg", 13.0, theme.primary)),
        )
}

/// Renders a recessed segmented pill container.
pub(crate) fn segmented_container(theme: &DsTheme) -> Div {
    div()
        .p(px(3.0))
        .rounded(px(8.0))
        .bg(theme.input_bg)
        .border_1()
        .border_color(theme.divider)
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
}

/// Renders an option pill inside [`segmented_container`].
pub(crate) fn segment_pill(
    id: impl Into<ElementId>,
    icon_path: Option<&'static str>,
    label: impl Into<SharedString>,
    selected: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .h(px(28.0))
        .px_2p5()
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .cursor_pointer()
        .flex_none()
        .text_size(px(12.5));

    if selected {
        base.bg(theme.primary)
            .text_color(theme.primary_fg)
            .font_weight(FontWeight::SEMIBOLD)
            .when_some(icon_path, |el, path| {
                el.child(svg_icon(path, 13.0, theme.primary_fg))
            })
            .child(label.into())
    } else {
        let hover_bg = theme.control_hover_bg;
        let hover_fg = theme.text;
        base.text_color(theme.text_secondary)
            .font_weight(FontWeight::MEDIUM)
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            .when_some(icon_path, |el, path| {
                el.child(svg_icon(path, 13.0, theme.muted))
            })
            .child(label.into())
    }
}

/// Renders a compact button with a leading 14px SVG icon and label.
pub(crate) fn icon_action_button(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
    danger: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .h(px(32.0))
        .px_3()
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .cursor_pointer()
        .flex_none()
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM);

    if primary {
        let hover_bg = theme.primary_hover;
        base.bg(theme.primary)
            .text_color(theme.primary_fg)
            .hover(move |s| s.bg(hover_bg))
            .child(svg_icon(icon_path, 14.0, theme.primary_fg))
            .child(label.into())
    } else if danger {
        let hover_border = theme.danger;
        base.bg(theme.danger_soft)
            .border_1()
            .border_color(theme.divider)
            .text_color(theme.danger)
            .hover(move |s| s.border_color(hover_border))
            .child(svg_icon(icon_path, 14.0, theme.danger))
            .child(label.into())
    } else {
        let hover_bg = theme.control_hover_bg;
        base.bg(theme.control_bg)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .hover(move |s| s.bg(hover_bg))
            .child(svg_icon(icon_path, 14.0, theme.text_secondary))
            .child(label.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_font_size_clamps_to_supported_range() {
        let mut state = AppState::with_demo_store();

        apply_settings_action(&mut state, SettingsAction::SetFontSize(10));
        assert_eq!(state.settings.font_size, 12);

        apply_settings_action(&mut state, SettingsAction::SetFontSize(18));
        assert_eq!(state.settings.font_size, 18);

        apply_settings_action(&mut state, SettingsAction::SetFontSize(40));
        assert_eq!(state.settings.font_size, 32);
    }

    #[test]
    fn set_todo_purge_months_filters_zero_and_persists_valid_values() {
        let mut state = AppState::with_demo_store();

        apply_settings_action(&mut state, SettingsAction::SetTodoPurgeMonths(Some(0)));
        assert_eq!(state.settings.todo_purge_months, None);

        apply_settings_action(&mut state, SettingsAction::SetTodoPurgeMonths(Some(6)));
        assert_eq!(state.settings.todo_purge_months, Some(6));

        apply_settings_action(&mut state, SettingsAction::SetTodoPurgeMonths(None));
        assert_eq!(state.settings.todo_purge_months, None);
    }

    #[test]
    fn select_tab_and_close_update_active_modal() {
        let mut state = AppState::with_demo_store();

        apply_settings_action(&mut state, SettingsAction::SelectTab(SettingsTab::TodoSettings));
        assert!(matches!(
            state.active_modal,
            Some(ActiveModal::Settings(SettingsTab::TodoSettings))
        ));

        apply_settings_action(&mut state, SettingsAction::Close);
        assert!(state.active_modal.is_none());
    }

    #[test]
    fn concentric_corner_radii_stay_inset_by_border_width() {
        const {
            assert!(SETTINGS_MODAL_INNER_RADIUS > 0.0);
            assert!(SETTING_CARD_INNER_RADIUS > 0.0);
        }
        assert_eq!(SETTINGS_MODAL_INNER_RADIUS, SETTINGS_MODAL_RADIUS - 1.0);
        assert_eq!(SETTING_CARD_INNER_RADIUS, SETTING_CARD_RADIUS - 1.0);
    }
}
