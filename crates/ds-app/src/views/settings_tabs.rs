//! Tab body renderers for the Settings modal across all 6 settings sections.

use crate::ai_state::AiUiState;
use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::state::{AppState, SettingsTab};
use crate::text_input::TextInput;
use crate::theme::{
    DsTheme, EDITOR_FONT_PRESETS, editor_font_display_label, is_preset_editor_font,
};
use crate::views::settings::{
    SettingsAction, icon_action_button, segment_pill, segmented_container, setting_action_row,
    setting_card, setting_card_rows, setting_icon_badge, setting_row_header, setting_section,
    setting_toggle_row,
};
use crate::views::theme_picker::render_settings_theme_gallery;
use crate::views::widgets::svg_icon;
use ds_types::models::{DefaultEditorMode, TodoPriority};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, ElementId, Entity, FontFeatures, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div, px,
};
use std::sync::Arc;

/// Renders the active settings tab body using grouped sections and card rows.
pub fn render_settings_tab_body<T: 'static>(
    state: &AppState,
    active_tab: SettingsTab,
    custom_font_input: Entity<TextInput>,
    ai_ui: &AiUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    match active_tab {
        SettingsTab::General => {
            render_general_tab(state, custom_font_input, theme, cx, on_action)
        }
        SettingsTab::DesktopTray => render_desktop_tab(state, theme, cx, on_action),
        SettingsTab::TodoSettings => render_todo_tab(state, theme, cx, on_action),
        SettingsTab::ImportExport => render_import_export_tab(state.locale, theme, cx, on_action),
        SettingsTab::Account => render_account_tab(state, theme, cx, on_action),
        SettingsTab::Admin => render_admin_tab(state, theme, cx, on_action),
        SettingsTab::Ai => crate::views::settings_ai::render_ai_settings_tab(state, ai_ui, theme, cx, on_action),
    }
}

fn render_general_tab<T: 'static>(
    state: &AppState,
    custom_font_input: Entity<TextInput>,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let cur_size = state.settings.font_size;
    let cur_ff = state.settings.editor_font_family.as_deref();
    let cur_mode = state.settings.default_editor_mode;
    let cur_auto_lock = state.settings.encrypt_auto_lock_mins.filter(|&m| m > 0);

    let font_size_row = card_row_block(
        setting_row_header(
            "icons/type.svg",
            locale.pick("Default editor font size", "默认编辑器字号"),
            None,
            Some(format!("{cur_size} px").into()),
            theme,
        ),
        render_font_size_controls(cur_size, theme, cx, on_action.clone()),
    );

    let mut font_chips = div().flex().flex_wrap().gap_1p5().child(
        selectable_chip("set-ff-default", locale.pick("Default", "默认"), cur_ff.is_none(), theme)
            .on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, SettingsAction::SetEditorFontFamily(None), cx)
            })),
    );
    for (i, &(id, zh, en)) in EDITOR_FONT_PRESETS.iter().enumerate() {
        let active = cur_ff.is_some_and(|f| f.eq_ignore_ascii_case(id));
        font_chips = font_chips.child(
            selectable_chip(("set-ff", i), locale.pick(en, zh), active, theme).on_click(
                cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| {
                        cb(this, SettingsAction::SetEditorFontFamily(Some(id.to_owned())), cx)
                    }
                }),
            ),
        );
    }
    let has_custom = cur_ff.is_some_and(|f| !f.trim().is_empty() && !is_preset_editor_font(f));
    if let Some(custom_name) = cur_ff.filter(|_| has_custom) {
        font_chips = font_chips.child(
            selectable_chip(
                "set-ff-custom-chip",
                format!("{}: {}", locale.pick("Custom", "自定义"), custom_name.trim()),
                true,
                theme,
            )
            .on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, SettingsAction::ApplyCustomFontFamily, cx)
            })),
        );
    } else {
        font_chips = font_chips.child(
            selectable_chip("set-ff-custom-chip", locale.pick("Custom", "自定义"), false, theme)
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, SettingsAction::ApplyCustomFontFamily, cx)
                })),
        );
    }
    let custom_bar = div()
        .flex()
        .flex_col()
        .gap_1p5()
        .pt_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(custom_font_input))
                .child(
                    icon_action_button(
                        "set-ff-custom-apply",
                        "icons/check.svg",
                        locale.pick("Apply", "应用"),
                        true,
                        false,
                        theme,
                    )
                    .on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, SettingsAction::ApplyCustomFontFamily, cx)
                    })),
                )
                .when(cur_ff.is_some(), |el| {
                    el.child(
                        icon_action_button(
                            "set-ff-custom-reset",
                            "icons/eraser.svg",
                            locale.pick("Reset", "恢复默认"),
                            false,
                            false,
                            theme,
                        )
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            move |this, _, _, cx| {
                                cb(this, SettingsAction::SetEditorFontFamily(None), cx)
                            }
                        })),
                    )
                }),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(theme.muted)
                .child(locale.pick(
                    "Enter any installed system font family and press Enter or click Apply.",
                    "支持输入本机已安装的任意字体族名（按回车或点击“应用”生效，留空则恢复默认）。",
                )),
        );
    let font_controls = div().flex().flex_col().gap_2().child(font_chips).child(custom_bar);
    let font_family_row = card_row_block(
        setting_row_header(
            "icons/type.svg",
            locale.pick("Default editor font", "默认编辑器字体"),
            None,
            Some(editor_font_display_label(cur_ff, locale)),
            theme,
        ),
        font_controls,
    );

    let mut mode_pills = segmented_container(theme);
    for (id, icon, mode, label) in [
        ("set-ed-rich", "icons/note.svg", DefaultEditorMode::RichText, locale.pick("Rich", "富文本")),
        ("set-ed-md", "icons/code.svg", DefaultEditorMode::MarkdownEdit, locale.pick("MD Edit", "MD 编辑")),
        ("set-ed-prev", "icons/eye.svg", DefaultEditorMode::MarkdownPreview, locale.pick("MD Preview", "MD 预览")),
        ("set-ed-split", "icons/columns.svg", DefaultEditorMode::MarkdownSplit, locale.pick("Split", "分屏")),
    ] {
        mode_pills = mode_pills.child(
            segment_pill(id, Some(icon), label, cur_mode == mode, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, SettingsAction::SetDefaultEditorMode(mode), cx)
            })),
        );
    }
    let editor_mode_row = card_row_block(
        setting_row_header(
            "icons/columns.svg",
            locale.pick("Default editor mode", "默认编辑模式"),
            Some(locale.pick("Applied when opening or creating notes.", "打开或新建笔记时默认使用的编辑视图。")),
            None,
            theme,
        ),
        mode_pills,
    );

    let md_focus_row = setting_toggle_row(
        "set-md-focus",
        "icons/eye.svg",
        locale.pick("Markdown focus mode", "Markdown 专注模式"),
        Some(locale.pick("Highlight the active paragraph while dimming surrounding text.", "高亮当前编辑段落并柔和淡化上下文。")),
        state.settings.md_focus_mode,
        theme,
        cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, SettingsAction::ToggleMdFocusMode, cx)
        }),
    )
    .into_any_element();

    let md_autopair_row = setting_toggle_row(
        "set-md-autopair",
        "icons/code.svg",
        locale.pick("Markdown auto-pair syntax", "Markdown 符号自动补全"),
        Some(locale.pick("Automatically close brackets, quotes, and Markdown delimiters.", "输入括号、引号或 Markdown 符号时自动成对补全。")),
        state.settings.md_auto_pair,
        theme,
        cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, SettingsAction::ToggleMdAutoPair, cx)
        }),
    )
    .into_any_element();

    let mut auto_lock_pills = segmented_container(theme).flex_wrap();
    for (id, mins, label) in [
        ("set-enc-lock-5m", Some(5), locale.pick("5 min", "5 分钟")),
        ("set-enc-lock-30m", Some(30), locale.pick("30 min", "30 分钟")),
        ("set-enc-lock-4h", Some(240), locale.pick("4 hours", "4 小时")),
        ("set-enc-lock-6h", Some(360), locale.pick("6 hours", "6 小时")),
        ("set-enc-lock-8h", Some(480), locale.pick("8 hours", "8 小时")),
        ("set-enc-lock-1d", Some(1440), locale.pick("1 day", "1 天")),
        ("set-enc-lock-never", None, locale.pick("Never", "永久")),
    ] {
        auto_lock_pills = auto_lock_pills.child(
            segment_pill(id, None, label, cur_auto_lock == mins, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, SettingsAction::SetEncryptAutoLockMins(mins), cx)
            })),
        );
    }
    let auto_lock_row = card_row_block(
        setting_row_header(
            "icons/lock.svg",
            locale.pick("Auto-lock encrypted notes", "加密笔记自动锁定"),
            Some(locale.pick(
                "Re-lock decrypted notes after inactivity (unsaved edits are saved first).",
                "解密后在无操作达到设定时长时自动恢复锁定（锁定前自动保存）。",
            )),
            Some(format_auto_lock_label(cur_auto_lock, locale).into()),
            theme,
        ),
        auto_lock_pills,
    );

    let copy_del_row = setting_toggle_row(
        "set-copy-del-orig",
        "icons/copy.svg",
        locale.pick("Remove original after encrypt/decrypt copy", "加密/解密副本后删除原笔记"),
        None,
        state.settings.copy_delete_orig,
        theme,
        cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, SettingsAction::ToggleCopyDeleteOrig, cx)
        }),
    )
    .into_any_element();

    let search_att_row = setting_toggle_row(
        "set-search-att",
        "icons/search.svg",
        locale.pick("Index attachment text for full-text search", "索引附件文本用于全文搜索"),
        None,
        state.settings.search_attachment,
        theme,
        cx.listener(move |this, _, _, cx| on_action(this, SettingsAction::ToggleSearchAttachment, cx)),
    )
    .into_any_element();

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(setting_section(
            "icons/type.svg",
            locale.pick("Editor & Typography", "编辑与排版"),
            None,
            theme,
            setting_card_rows(
                theme,
                vec![font_size_row, font_family_row, editor_mode_row, md_focus_row, md_autopair_row],
            ),
        ))
        .child(setting_section(
            "icons/shield.svg",
            locale.pick("Security & Search", "安全与检索"),
            None,
            theme,
            setting_card_rows(theme, vec![auto_lock_row, copy_del_row, search_att_row]),
        ))
        .into_any_element()
}

fn render_font_size_controls<T: 'static>(
    cur_size: u8,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> Div {
    let dec_fg = if cur_size <= 12 { theme.muted } else { theme.text };
    let inc_fg = if cur_size >= 32 { theme.muted } else { theme.text };
    let stepper = div()
        .flex()
        .items_center()
        .gap_1()
        .p(px(3.0))
        .rounded(px(8.0))
        .bg(theme.control_bg)
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .id("set-font-dec")
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme.control_hover_bg))
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| {
                        cb(this, SettingsAction::SetFontSize(cur_size.saturating_sub(1).max(12)), cx);
                    }
                }))
                .child(svg_icon("icons/minus.svg", 13.0, dec_fg)),
        )
        .child(
            div()
                .min_w(px(34.0))
                .text_center()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])))
                .text_color(theme.text)
                .child(format!("{cur_size}")),
        )
        .child(
            div()
                .id("set-font-inc")
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme.control_hover_bg))
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| {
                        cb(this, SettingsAction::SetFontSize(cur_size.saturating_add(1).min(32)), cx);
                    }
                }))
                .child(svg_icon("icons/plus.svg", 13.0, inc_fg)),
        );

    let mut presets = segmented_container(theme);
    for sz in [14u8, 16, 18, 20, 22, 24] {
        presets = presets.child(
            segment_pill(("set-font-preset", sz as usize), None, format!("{sz}"), cur_size == sz, theme)
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, SettingsAction::SetFontSize(sz), cx)
                })),
        );
    }

    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(stepper)
        .child(presets)
}

fn render_desktop_tab<T: 'static>(
    state: &AppState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let tray_row = setting_toggle_row(
        "set-close-tray",
        "icons/monitor.svg",
        locale.pick("Minimize to system tray on close", "关闭窗口时最小化到系统托盘"),
        Some(locale.pick("Keep DS Note running quietly in the tray instead of quitting.", "点击关闭按钮时保留在系统托盘后台运行。")),
        state.settings.close_to_tray,
        theme,
        cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, SettingsAction::ToggleCloseToTray, cx)
        }),
    )
    .into_any_element();

    let theme_gallery = render_settings_theme_gallery(
        state.theme_mode,
        locale,
        theme,
        cx,
        {
            let cb = on_action.clone();
            move |this, mode, cx| cb(this, SettingsAction::SetTheme(mode), cx)
        },
    );

    let mut lang_grid = div().flex().flex_wrap().gap_1p5();
    for (i, &loc) in UiLocale::all().iter().enumerate() {
        lang_grid = lang_grid.child(
            selectable_chip(("set-lang", i), loc.native_name(), state.locale == loc, theme).on_click(
                cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, SettingsAction::SetLocale(loc), cx)
                }),
            ),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(setting_section(
            "icons/monitor.svg",
            locale.pick("Desktop Behavior", "桌面行为"),
            None,
            theme,
            setting_card_rows(theme, vec![tray_row]),
        ))
        .child(setting_section(
            "icons/palette.svg",
            locale.pick("Appearance & Themes", "外观与主题"),
            Some(state.theme_mode.label(locale).into()),
            theme,
            theme_gallery,
        ))
        .child(setting_section(
            "icons/globe.svg",
            locale.pick("Language (21 Locales)", "界面语言 (21 种语言)"),
            Some(state.locale.native_name().into()),
            theme,
            setting_card(theme).p_3().child(lang_grid),
        ))
        .into_any_element()
}

fn render_todo_tab<T: 'static>(
    state: &AppState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let cur_purge = state.settings.todo_purge_months;

    let badge_row = setting_toggle_row(
        "set-td-badge",
        "icons/bell.svg",
        locale.pick("Show due task count badge in sidebar", "在侧边栏显示待办数量角标"),
        None,
        state.settings.todo_show_badge,
        theme,
        cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, SettingsAction::ToggleTodoShowBadge, cx)
        }),
    )
    .into_any_element();

    let mut purge_pills = segmented_container(theme);
    for (id, months, label) in [
        ("set-td-purge-none", None, locale.pick("Never", "从不")),
        ("set-td-purge-1m", Some(1), locale.pick("1 mo", "1 个月")),
        ("set-td-purge-3m", Some(3), locale.pick("3 mo", "3 个月")),
        ("set-td-purge-6m", Some(6), locale.pick("6 mo", "6 个月")),
        ("set-td-purge-12m", Some(12), locale.pick("12 mo", "12 个月")),
    ] {
        purge_pills = purge_pills.child(
            segment_pill(id, None, label, cur_purge == months, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, SettingsAction::SetTodoPurgeMonths(months), cx)
            })),
        );
    }
    let purge_row = card_row_block(
        setting_row_header(
            "icons/trash.svg",
            locale.pick("Auto-purge completed tasks", "自动清理已完成任务"),
            Some(locale.pick(
                "Automatically remove completed tasks older than the selected period.",
                "超过所选时长的已完成任务将被自动清理。",
            )),
            Some(format_purge_label(cur_purge, locale).into()),
            theme,
        ),
        purge_pills,
    );

    let mut prio_pills = segmented_container(theme);
    for (id, prio, label) in [
        ("set-td-p0", TodoPriority::None, locale.pick("None", "无")),
        ("set-td-p1", TodoPriority::Low, locale.pick("Low", "低")),
        ("set-td-p2", TodoPriority::Medium, locale.pick("Med", "中")),
        ("set-td-p3", TodoPriority::High, locale.pick("High", "高")),
    ] {
        prio_pills = prio_pills.child(
            segment_pill(id, None, label, state.settings.todo_priority == prio, theme).on_click(
                cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, SettingsAction::SetTodoDefaultPriority(prio), cx)
                }),
            ),
        );
    }
    let priority_row = inline_setting_row(
        "icons/warning.svg",
        locale.pick("Default Priority", "默认优先级"),
        theme,
        prio_pills,
    );

    let mut reminder_pills = segmented_container(theme);
    for (id, offset, label) in [
        ("set-td-r0", None, locale.pick("None", "无")),
        ("set-td-r15", Some(900), "15m"),
        ("set-td-r60", Some(3600), "1h"),
    ] {
        reminder_pills = reminder_pills.child(
            segment_pill(id, None, label, state.settings.todo_reminder_offset == offset, theme)
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| {
                        cb(this, SettingsAction::SetTodoDefaultReminder(offset), cx)
                    }
                })),
        );
    }
    let reminder_row = inline_setting_row(
        "icons/clock.svg",
        locale.pick("Default Reminder", "默认提醒时间"),
        theme,
        reminder_pills,
    );

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(setting_section(
            "icons/todo.svg",
            locale.pick("Display & Cleanup", "显示与清理"),
            None,
            theme,
            setting_card_rows(theme, vec![badge_row, purge_row]),
        ))
        .child(setting_section(
            "icons/sliders.svg",
            locale.pick("Default Task Options", "新建任务默认值"),
            None,
            theme,
            setting_card_rows(theme, vec![priority_row, reminder_row]),
        ))
        .into_any_element()
}

fn render_import_export_tab<T: 'static>(
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let nsx_row = div()
        .px_3p5()
        .py_3()
        .flex()
        .flex_wrap()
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
                .child(setting_icon_badge("icons/archive.svg", theme.primary, theme.primary_soft))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(locale.pick("Synology .nsx Archive", "Synology .nsx 归档")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(locale.pick(
                                    "Import or export notebooks and notes in .nsx format.",
                                    "以标准 .nsx 归档格式导入或导出笔记本与笔记。",
                                )),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_none()
                .child(
                    icon_action_button(
                        "set-nsx-import",
                        "icons/upload.svg",
                        locale.pick("Import .nsx", "导入 .nsx"),
                        false,
                        false,
                        theme,
                    )
                    .on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, SettingsAction::OpenNsxTransfer(false), cx)
                    })),
                )
                .child(
                    icon_action_button(
                        "set-nsx-export",
                        "icons/download.svg",
                        locale.pick("Export .nsx", "导出 .nsx"),
                        true,
                        false,
                        theme,
                    )
                    .on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, SettingsAction::OpenNsxTransfer(true), cx)
                    })),
                ),
        )
        .into_any_element();

    let legacy_row = setting_action_row(
        "set-legacy-import",
        "icons/folder.svg",
        locale.pick("Import Legacy Note Station", "导入旧版 Note Station (.note_data)"),
        Some(locale.pick(
            "Read-only migration from a local .note_data folder.",
            "从本地旧版 .note_data 目录只读迁移笔记与笔记本。",
        )),
        locale.pick("Select Folder", "选择目录"),
        theme,
        cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, SettingsAction::ImportLegacyNoteData, cx)
        }),
    )
    .into_any_element();

    let diag_row = setting_action_row(
        "set-diag-logs",
        "icons/download.svg",
        locale.pick("Export Diagnostic Log Bundle", "导出诊断日志包"),
        Some(locale.pick(
            "Save sanitized settings, metadata summary, and rotated logs as ZIP.",
            "导出脱敏配置、元数据摘要与滚动日志 ZIP 包。",
        )),
        locale.pick("Save ZIP...", "保存 ZIP..."),
        theme,
        cx.listener(move |this, _, _, cx| on_action(this, SettingsAction::ExportDiagnostics, cx)),
    )
    .into_any_element();

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(setting_section(
            "icons/archive.svg",
            locale.pick("Archive & Migration", "归档与迁移"),
            None,
            theme,
            setting_card_rows(theme, vec![nsx_row, legacy_row]),
        ))
        .child(setting_section(
            "icons/info.svg",
            locale.pick("Diagnostics", "诊断与排错"),
            None,
            theme,
            setting_card_rows(theme, vec![diag_row]),
        ))
        .into_any_element()
}

fn render_account_tab<T: 'static>(
    state: &AppState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let linked = state.server_info.is_some();
    let title = if let Some(info) = &state.server_info {
        format!("{} @ {}", info.username, info.host)
    } else {
        locale.pick("Offline Local-First Mode", "离线本地模式").to_owned()
    };
    let subtitle = if linked {
        locale.pick("Synced with Synology Note Station", "已连接群晖 Note Station")
    } else {
        locale.pick(
            "Notes are stored locally. Link a NAS to sync across devices.",
            "当前仅在本地存储，关联 NAS 后可多端同步。",
        )
    };
    let status_fg = if linked { theme.success } else { theme.muted };
    let status_bg = if linked { theme.success_soft } else { theme.control_bg };
    let status_text = if linked {
        locale.pick("Connected", "已连接")
    } else {
        locale.pick("Offline", "未连接")
    };

    let hero_card = setting_card(theme)
        .p_4()
        .flex()
        .flex_col()
        .gap_4()
        .child(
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
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .w(px(40.0))
                                .h(px(40.0))
                                .rounded(px(10.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_none()
                                .bg(status_bg)
                                .child(svg_icon("icons/cloud.svg", 20.0, status_fg)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.text)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.muted)
                                        .child(subtitle),
                                ),
                        ),
                )
                .child(
                    div()
                        .px_2p5()
                        .py_1()
                        .rounded_full()
                        .bg(status_bg)
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .flex_none()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(status_fg)
                        .child(div().size(px(6.0)).rounded_full().bg(status_fg))
                        .child(status_text),
                ),
        )
        .child(
            div()
                .pt_3()
                .border_t_1()
                .border_color(theme.divider)
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    icon_action_button(
                        "set-connect-nas",
                        "icons/server.svg",
                        locale.pick("Connect / Switch NAS", "连接 / 切换 NAS"),
                        true,
                        false,
                        theme,
                    )
                    .on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, SettingsAction::OpenLogin, cx)
                    })),
                )
                .child(
                    icon_action_button(
                        "set-unlink",
                        "icons/logout.svg",
                        locale.pick("Unlink Account", "解除关联"),
                        false,
                        linked,
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        on_action(this, SettingsAction::UnlinkAccount, cx);
                    })),
                ),
        );

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(setting_section(
            "icons/cloud.svg",
            locale.pick("NAS Connection", "NAS 连接与同步"),
            None,
            theme,
            hero_card,
        ))
        .into_any_element()
}

fn render_admin_tab<T: 'static>(
    state: &AppState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let current = state.settings.share_mode.as_deref().unwrap_or("public");
    let mut pills = segmented_container(theme);
    for (id, mode, label) in [
        ("adm-off", "off", locale.pick("Off", "关闭")),
        ("adm-ro", "ro", locale.pick("Read Only", "仅只读")),
        ("adm-pub", "public", locale.pick("Public RW", "允许读写")),
    ] {
        pills = pills.child(
            segment_pill(id, None, label, current == mode, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, SettingsAction::SetShareMode(mode.to_owned()), cx)
            })),
        );
    }

    let policy_row = card_row_block(
        setting_row_header(
            "icons/share.svg",
            locale.pick("DSM Public Share Mode", "DSM 公开共享模式"),
            Some(locale.pick(
                "Control whether notes on this NAS can be shared via public links.",
                "控制此 NAS 上的笔记是否允许通过公开链接访问或协作。",
            )),
            None,
            theme,
        ),
        pills,
    );

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(setting_section(
            "icons/shield.svg",
            locale.pick("Administrator Policy", "管理员共享策略"),
            None,
            theme,
            setting_card_rows(theme, vec![policy_row]),
        ))
        .into_any_element()
}

fn card_row_block(header: Div, control: impl IntoElement) -> AnyElement {
    div()
        .px_3p5()
        .py_3()
        .flex()
        .flex_col()
        .gap_2p5()
        .child(header)
        .child(control)
        .into_any_element()
}

fn inline_setting_row(
    icon_path: &'static str,
    label: &'static str,
    theme: &DsTheme,
    control: impl IntoElement,
) -> AnyElement {
    div()
        .px_3p5()
        .py_3()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(setting_icon_badge(icon_path, theme.primary, theme.primary_soft))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(label),
                ),
        )
        .child(control)
        .into_any_element()
}

fn selectable_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let hover_bg = theme.control_hover_bg;
    let base = div()
        .id(id)
        .h(px(28.0))
        .px_2p5()
        .rounded(px(7.0))
        .flex()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .flex_none()
        .text_size(px(12.5));
    if selected {
        base.bg(theme.primary)
            .text_color(theme.primary_fg)
            .font_weight(FontWeight::SEMIBOLD)
            .child(svg_icon("icons/check.svg", 12.5, theme.primary_fg))
    } else {
        base.bg(theme.control_bg)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .hover(move |s| s.bg(hover_bg))
    }
    .child(label.into())
}

fn format_auto_lock_label(mins: Option<u32>, locale: UiLocale) -> String {
    match mins {
        None => locale.pick("Never", "永久").to_owned(),
        Some(m) if m >= 1440 && m.is_multiple_of(1440) => {
            let d = m / 1440;
            if locale.is_cjk_zh() {
                format!("{d} 天")
            } else if d == 1 {
                "1 day".to_owned()
            } else {
                format!("{d} days")
            }
        }
        Some(m) if m >= 60 && m.is_multiple_of(60) => {
            let h = m / 60;
            if locale.is_cjk_zh() {
                format!("{h} 小时")
            } else if h == 1 {
                "1 hour".to_owned()
            } else {
                format!("{h} hours")
            }
        }
        Some(m) => {
            if locale.is_cjk_zh() {
                format!("{m} 分钟")
            } else {
                format!("{m} min")
            }
        }
    }
}

fn format_purge_label(months: Option<u8>, locale: UiLocale) -> String {
    match months {
        None => locale.pick("Never", "从不").to_owned(),
        Some(1) => locale.pick("1 month", "1 个月").to_owned(),
        Some(m) => {
            if locale.is_cjk_zh() {
                format!("{m} 个月")
            } else {
                format!("{m} months")
            }
        }
    }
}
