//! 3-way sync conflict resolution modal with plain-text line diff (`UI-12`).

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::theme::DsTheme;
use crate::views::dialogs::DialogAction;
use crate::views::dialogs_extra::modal_shell;
use crate::views::widgets::ui_button;
use ds_sync::conflict::{DiffKind, diff_plain_lines};
use ds_types::sync_types::{ConflictInfo, ConflictResolution};
use gpui::{
    Context, FontWeight, InteractiveElement, ParentElement, Stateful, StatefulInteractiveElement,
    Styled, div, px,
};

/// Renders the 3-way Conflict resolution card with plain-text line diff (`UI-12`).
pub fn render_conflict_card<T: 'static>(
    info: &ConflictInfo,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> Stateful<gpui::Div> {
    let (i1, i2, i3) = (info.clone(), info.clone(), info.clone());
    let lines = diff_plain_lines(&info.local_content, &info.server_content);
    let mut diff_rows = div()
        .id("diff-lines-scroll")
        .max_h(px(220.0))
        .overflow_y_scroll()
        .rounded(px(8.0))
        .bg(theme.control_bg)
        .border_1()
        .border_color(theme.border)
        .p_2()
        .flex()
        .flex_col()
        .gap_1();
    for line in lines {
        let (badge, bg, fg) = match line.kind {
            DiffKind::Equal => ("=", gpui::transparent_black(), theme.text_secondary),
            DiffKind::LocalAdded => ("+ Local", theme.primary_soft, theme.primary),
            DiffKind::ServerOnly => ("- Server", theme.warning_soft, theme.warning),
        };
        diff_rows = diff_rows.child(
            div()
                .px_2()
                .py_0p5()
                .rounded(px(4.0))
                .bg(bg)
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(58.0))
                        .flex_none()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(fg)
                        .child(badge),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.0))
                        .text_color(theme.text)
                        .child(line.text),
                ),
        );
    }

    modal_shell(
        "conflict-modal-card",
        680.0,
        locale.pick(
            "Sync Conflict Detected (1064)",
            "检测到同步冲突 (1064)",
        ),
        theme,
        cx,
        on_action.clone(),
    )
    .child(
        div()
            .flex()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .p_2()
                    .rounded(px(8.0))
                    .bg(theme.control_bg)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.primary)
                            .child(locale.pick("Local Title", "本地标题")),
                    )
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(info.local_title.clone()),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .p_2()
                    .rounded(px(8.0))
                    .bg(theme.control_bg)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.warning)
                            .child(locale.pick("Server Title", "服务器标题")),
                    )
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(info.server_title.clone()),
                    ),
            ),
    )
    .child(diff_rows)
    .child(
        div()
            .flex()
            .items_center()
            .justify_end()
            .flex_wrap()
            .gap_2()
            .child(ui_button("conf-server", tr(locale, "keep_server"), false, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, DialogAction::ResolveConflict(i1.clone(), ConflictResolution::KeepServer), cx)
            })))
            .child(ui_button("conf-dup", tr(locale, "duplicate_both"), false, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, DialogAction::ResolveConflict(i2.clone(), ConflictResolution::DuplicateBoth), cx)
            })))
            .child(ui_button("conf-mine", tr(locale, "keep_mine"), true, theme).on_click(cx.listener({
                let cb = on_action;
                move |this, _, _, cx| cb(this, DialogAction::ResolveConflict(i3.clone(), ConflictResolution::KeepMine), cx)
            }))),
    )
}
