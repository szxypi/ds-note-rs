//! 3-way sync conflict resolution modal with plain-text line diff (`UI-12`).

use crate::ai_state::{AiAction, AiTask, AiUiState};
use crate::i18n_ui::{UiLocaleExt, tr};
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::dialogs::DialogAction;
use crate::views::ai_modals::{AI_ICON, ai_button, caption, diff_counts, diff_view, emit, footer, notice};
use crate::views::dialogs_extra::modal_shell;
use crate::views::widgets::ui_button;
use ds_sync::conflict::{DiffKind, diff_plain_lines};
use ds_types::sync_types::{ConflictInfo, ConflictResolution};
use gpui::{
    Context, Div, FontWeight, InteractiveElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

/// Renders the 3-way Conflict resolution card with plain-text line diff (`UI-12`).
pub fn render_conflict_card<T: 'static>(
    info: &ConflictInfo,
    state: &AppState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> Stateful<gpui::Div> {
    let locale = state.locale;
    let ai_cb = {
        let cb = on_action.clone();
        move |this: &mut T, a: AiAction, cx: &mut Context<T>| cb(this, DialogAction::Ai(a), cx)
    };
    let ai_section = render_ai_merge_section(info, state, ai, theme, cx, &ai_cb);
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

    let total_conflicts = state.conflict_count;
    let modal_title = if total_conflicts > 1 {
        if locale.is_cjk_zh() {
            format!("检测到同步冲突 (1064) · 剩余 {total_conflicts} 篇")
        } else {
            format!("Sync Conflict Detected (1064) · {total_conflicts} remaining")
        }
    } else {
        locale
            .pick("Sync Conflict Detected (1064)", "检测到同步冲突 (1064)")
            .to_owned()
    };

    modal_shell(
        "conflict-modal-card",
        680.0,
        &modal_title,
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
    .children(ai_section)
    .child({
        let mut row = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .justify_between();
        if total_conflicts > 1 {
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        ui_button(
                            "conf-all-server",
                            locale.pick("Keep Server (All)", "全部保留服务器"),
                            false,
                            theme,
                        )
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            move |this, _, _, cx| {
                                cb(
                                    this,
                                    DialogAction::ResolveAllConflicts(
                                        ConflictResolution::KeepServer,
                                    ),
                                    cx,
                                );
                            }
                        })),
                    )
                    .child(
                        ui_button(
                            "conf-all-mine",
                            locale.pick("Keep Mine (All)", "全部保留本地"),
                            false,
                            theme,
                        )
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            move |this, _, _, cx| {
                                cb(
                                    this,
                                    DialogAction::ResolveAllConflicts(
                                        ConflictResolution::KeepMine,
                                    ),
                                    cx,
                                );
                            }
                        })),
                    ),
            );
        } else {
            row = row.child(div());
        }
        row.child(
            div()
                .flex()
                .items_center()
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
    })
}

/// Renders the `#14` AI merge suggestion block, or `None` when AI is not configured.
fn render_ai_merge_section<T: 'static, F>(
    info: &ConflictInfo,
    state: &AppState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> Option<Div>
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    state.ai_readiness().ok()?;
    let locale = state.locale;
    let section = div().flex().flex_col().gap_2().pt_1().border_t_1().border_color(theme.divider);
    if conflict_ai_blocked(info, state) {
        return Some(section.child(notice(
            "icons/lock.svg",
            crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::ConflictEncryptedNote),
            theme.warning,
            theme.warning_soft,
        )));
    }
    let start = ai_button(
        "conf-ai-merge",
        Some(AI_ICON),
        crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::ConflictAiMergeBtn),
        false,
        true,
        theme,
    )
    .on_click(emit(cx, cb, AiAction::ConflictMerge(info.clone())));
    let task = &ai.session.conflict;
    if ai.session.conflict_note_id.as_ref() != Some(&info.note_id) {
        return Some(section.child(footer().child(start)));
    }
    Some(match task {
        AiTask::Idle => section.child(footer().child(start)),
        AiTask::Loading => section.child(notice(
            "icons/sync.svg",
            locale.pick("AI is merging both versions…", "AI 正在合并两个版本…"),
            theme.primary,
            theme.primary_soft,
        )),
        AiTask::Failed(msg) => section
            .child(notice("icons/warning.svg", msg.clone(), theme.danger, theme.danger_soft))
            .child(footer().child(
                ai_button("conf-ai-retry", Some("icons/redo.svg"), locale.pick("Retry", "重试"), false, true, theme)
                    .on_click(emit(cx, cb, AiAction::ConflictMerge(info.clone()))),
            )),
        AiTask::Ready(merge) => section
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(crate::views::widgets::svg_icon(AI_ICON, 14.0, theme.primary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(merged_title(info, &merge.merged_title)),
                    ),
            )
            .child(div().text_size(px(13.0)).text_color(theme.text_secondary).child(merge.summary.trim().to_owned()))
            .child(diff_header(crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::ConflictMergedVsLocal), &merge.diff_vs_local, theme))
            .child(diff_view("conf-ai-diff-local", &merge.diff_vs_local, 160.0, locale, theme))
            .child(diff_header(crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::ConflictMergedVsServer), &merge.diff_vs_server, theme))
            .child(diff_view("conf-ai-diff-server", &merge.diff_vs_server, 160.0, locale, theme))
            .child(
                footer()
                    .child(
                        ai_button("conf-ai-discard", None, crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::DiscardProposal), false, true, theme)
                            .on_click(emit(cx, cb, AiAction::DismissConflictMerge)),
                    )
                    .child(
                        ai_button("conf-ai-apply", Some("icons/check.svg"), crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::ApplyAiMerge), true, true, theme)
                            .on_click(emit(cx, cb, AiAction::ApplyConflictMerge(info.clone()))),
                    ),
            ),
    })
}

fn conflict_ai_blocked(info: &ConflictInfo, state: &AppState) -> bool {
    if ds_ai::ensure_conflict_not_encrypted(info).is_err() {
        return true;
    }
    let active = state.active_note.as_ref().filter(|n| n.object_id == info.note_id);
    match active {
        Some(note) => ds_ai::ensure_note_ai_allowed(note, &state.settings.ai).is_err(),
        None => state
            .note_store
            .get_note(&info.note_id)
            .is_ok_and(|n| ds_ai::ensure_note_ai_allowed(&n, &state.settings.ai).is_err()),
    }
}

fn merged_title(info: &ConflictInfo, title: &str) -> String {
    let t = title.trim();
    if t.is_empty() { info.local_title.clone() } else { t.to_owned() }
}

fn diff_header(label: &'static str, lines: &[ds_ai::TextDiffLine], theme: &DsTheme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(caption(label, theme))
        .child(diff_counts(lines, theme))
}
