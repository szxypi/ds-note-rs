//! Settings > AI background inference queue dashboard (`推理任务`) inspired by modern batch queue UX.

use crate::ai_i18n::{AiText, ai_t, ai_t_bg_task_kind, ai_t_selected_notes_count};
use crate::ai_state::{AiAction, AiBgScopeChoice, AiUiState, BatchAiFilter};
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::ai_modals::{AI_ICON, ai_button, emit, notice};
use crate::views::settings::{
    segment_pill, segmented_container, setting_card, setting_toggle_row,
};
use crate::views::widgets::{pill_badge, svg_icon, tabular_numerals};
use ds_types::{AiBackgroundJob, AiBgTaskKind, AiJobStatus};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px,
};

fn metric_pill(
    icon_path: &'static str,
    icon_color: Hsla,
    label: &'static str,
    count: usize,
    theme: &DsTheme,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(svg_icon(icon_path, 14.0, icon_color))
        .child(
            div()
                .text_size(px(13.0))
                .text_color(theme.text_secondary)
                .child(label),
        )
        .child(
            div()
                .px_2()
                .py(px(2.0))
                .rounded_full()
                .bg(theme.control_bg)
                .border_1()
                .border_color(theme.border)
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(tabular_numerals())
                .text_color(theme.text)
                .child(count.to_string()),
        )
}

#[allow(clippy::too_many_arguments)]
fn full_width_action_button<T: 'static, F>(
    id: impl Into<ElementId>,
    label: &'static str,
    count: usize,
    enabled: bool,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
    action: AiAction,
) -> AnyElement
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let hover_bg = theme.control_hover_bg;
    let base = div()
        .id(id)
        .w_full()
        .h(px(36.0))
        .px_3p5()
        .rounded(px(8.0))
        .bg(theme.control_bg)
        .border_1()
        .border_color(theme.border)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text)
        .when(enabled, |el| el.cursor_pointer().hover(move |s| s.bg(hover_bg)))
        .when(!enabled, |el| el.opacity(0.45).cursor_default())
        .child(div().w(px(28.0)).flex_none())
        .child(div().flex_1().min_w_0().truncate().text_center().child(label))
        .child(
            div()
                .w(px(28.0))
                .flex_none()
                .flex()
                .justify_end()
                .child(
                    div()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded_full()
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .text_size(px(11.0))
                        .font_features(tabular_numerals())
                        .text_color(theme.muted)
                        .child(count.to_string()),
                ),
        );
    if enabled {
        base.on_click(emit(cx, cb, action)).into_any_element()
    } else {
        base.into_any_element()
    }
}

fn format_bg_job_label(
    job: &AiBackgroundJob,
    state: &AppState,
    locale: ds_core::i18n::Locale,
) -> String {
    let base = ai_t_bg_task_kind(locale, job.kind);
    if job.kind != AiBgTaskKind::Rewrite {
        return base.to_owned();
    }
    if let Some(prompt_id) = job.prompt_id.as_deref() {
        let tpl_name = ds_ai::find_prompt(&state.settings.ai, prompt_id)
            .map(|p| ds_ai::localize_prompt_template(p, locale).name)
            .unwrap_or_else(|| prompt_id.to_owned());
        format!("{base} · {tpl_name}")
    } else if job.custom_instruction.is_some() {
        format!(
            "{base} · {}",
            ai_t(locale, AiText::BatchRewriteCustomInstruction)
        )
    } else {
        base.to_owned()
    }
}

/// Renders the Settings > AI Background Inference Tasks card (`推理任务`).
pub(crate) fn render_bg_inference_card<T: 'static, F>(
    state: &AppState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    cb: &F,
) -> Div
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let locale = state.locale;
    let settings = &state.settings.ai;
    let ready = state.ai_readiness().is_ok();
    let scope = state.resolve_bg_scope(ai.session.bg_scope);
    let (overview, recent_jobs) = state.ai_bg_overview_cached(&scope);
    let running_job = recent_jobs
        .iter()
        .find(|(j, _)| j.status == AiJobStatus::Running);
    let active_in_queue = overview.queued + overview.running;

    let (status_label, status_fg, status_bg) = if settings.bg_queue_paused {
        (
            ai_t(locale, AiText::BgPausedBadge),
            theme.warning,
            theme.warning_soft,
        )
    } else if running_job.is_some() || active_in_queue > 0 {
        (
            ai_t(locale, AiText::BgRunningBadge),
            theme.primary,
            theme.primary_soft,
        )
    } else {
        (
            ai_t(locale, AiText::BgIdleBadge),
            theme.muted,
            theme.control_bg,
        )
    };

    let mut queue_controls = div().flex().items_center().flex_wrap().gap_1p5();
    queue_controls = queue_controls.child(
        ai_button(
            "ai-bg-pause-btn",
            Some(if settings.bg_queue_paused {
                "icons/play.svg"
            } else {
                "icons/pause.svg"
            }),
            ai_t(
                locale,
                if settings.bg_queue_paused {
                    AiText::BgResumeQueue
                } else {
                    AiText::BgPauseQueue
                },
            ),
            false,
            true,
            theme,
        )
        .on_click(emit(cx, cb, AiAction::ToggleBgQueuePaused)),
    );
    if overview.failed > 0 {
        queue_controls = queue_controls.child(
            ai_button(
                "ai-bg-retry-failed-btn",
                Some("icons/redo.svg"),
                ai_t(locale, AiText::BgRetryFailed),
                false,
                ready,
                theme,
            )
            .when(ready, |el| {
                el.on_click(emit(cx, cb, AiAction::RetryFailedBgJobs(None)))
            }),
        );
    }
    if overview.queued > 0 {
        queue_controls = queue_controls.child(
            ai_button(
                "ai-bg-cancel-queued-btn",
                Some("icons/close.svg"),
                ai_t(locale, AiText::BgCancelQueued),
                false,
                true,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::CancelQueuedBgJobs)),
        );
    }
    if overview.completed + overview.failed > 0 {
        queue_controls = queue_controls.child(
            ai_button(
                "ai-bg-clear-hist-btn",
                None,
                ai_t(locale, AiText::BgClearHistory),
                false,
                true,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::ClearFinishedBgJobs)),
        );
    }

    let header = div()
        .flex()
        .items_start()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(svg_icon(AI_ICON, 17.0, theme.primary))
                        .child(
                            div()
                                .text_size(px(15.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .child(ai_t(locale, AiText::BgTasksTitle)),
                        )
                        .child(pill_badge(status_label, status_fg, status_bg)),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.muted)
                        .child(ai_t(locale, AiText::BgTasksSubtitle)),
                ),
        )
        .child(queue_controls);

    let mut metrics = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap_4()
        .child(metric_pill(
            "icons/clock.svg",
            theme.primary,
            ai_t(locale, AiText::BgQueuedLabel),
            active_in_queue,
            theme,
        ))
        .child(metric_pill(
            "icons/sync.svg",
            theme.warning,
            ai_t(locale, AiText::BgUnprocessedLabel),
            overview.unprocessed_primary,
            theme,
        ));
    if overview.failed > 0 {
        metrics = metrics.child(metric_pill(
            "icons/warning.svg",
            theme.danger,
            ai_t(locale, AiText::BgFailedLabel),
            overview.failed,
            theme,
        ));
    }
    if overview.completed > 0 {
        metrics = metrics.child(metric_pill(
            "icons/check.svg",
            theme.success,
            ai_t(locale, AiText::BgCompletedLabel),
            overview.completed,
            theme,
        ));
    }

    let selected_count = state.selected_note_ids.len();
    let scope_pills = segmented_container(theme)
        .child(
            segment_pill(
                "ai-bg-scope-all",
                None,
                ai_t(locale, AiText::BgScopeAllNotes),
                ai.session.bg_scope == AiBgScopeChoice::AllNotes,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetBgScope(AiBgScopeChoice::AllNotes))),
        )
        .child(
            segment_pill(
                "ai-bg-scope-nb",
                None,
                ai_t(locale, AiText::BgScopeCurrentNotebook),
                ai.session.bg_scope == AiBgScopeChoice::CurrentNotebook,
                theme,
            )
            .on_click(emit(
                cx,
                cb,
                AiAction::SetBgScope(AiBgScopeChoice::CurrentNotebook),
            )),
        )
        .child(
            segment_pill(
                "ai-bg-scope-sel",
                None,
                SharedString::from(format!(
                    "{} ({selected_count})",
                    ai_t(locale, AiText::BgScopeSelectedNotes)
                )),
                ai.session.bg_scope == AiBgScopeChoice::SelectedNotes,
                theme,
            )
            .on_click(emit(
                cx,
                cb,
                AiAction::SetBgScope(AiBgScopeChoice::SelectedNotes),
            )),
        );

    let mut scope_row = div()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted)
                        .child(ai_t(locale, AiText::BgScopeLabel)),
                )
                .child(scope_pills),
        );
    if overview.skipped_excluded_or_encrypted > 0 {
        let skipped_msg = format!(
            "{} · {} ({})",
            ai_t_selected_notes_count(locale, overview.eligible_total),
            ai_t(locale, AiText::BatchExcludedSkippedHint),
            overview.skipped_excluded_or_encrypted
        );
        scope_row = scope_row.child(
            div()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .child(skipped_msg),
        );
    }

    let mut card_inner = div()
        .p_5()
        .flex()
        .flex_col()
        .gap_3p5()
        .child(header)
        .child(metrics)
        .child(scope_row);

    if ai.session.bg_scope == AiBgScopeChoice::CurrentNotebook {
        if let Some(nb) = state.current_scope_notebook() {
            card_inner = card_inner.child(notice(
                "icons/folder.svg",
                format!(
                    "{}: {}",
                    ai_t(locale, AiText::BgScopeCurrentNotebook),
                    state.notebook_display_title(nb)
                ),
                theme.muted,
                theme.control_bg,
            ));
        } else {
            card_inner = card_inner.child(notice(
                "icons/warning.svg",
                ai_t(locale, AiText::BgNoNotebookSelectedHint),
                theme.warning,
                theme.warning_soft,
            ));
        }
    }

    if let Some(err) = &ai.session.bg_worker_error {
        card_inner = card_inner.child(notice(
            "icons/warning.svg",
            err.clone(),
            theme.danger,
            theme.danger_soft,
        ));
    }

    if let Some(pending) = &ai.session.pending_bg_quick {
        card_inner = card_inner.child(
            div()
                .px_3()
                .py_2p5()
                .rounded(px(8.0))
                .bg(theme.warning_soft)
                .border_1()
                .border_color(theme.warning)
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
                        .text_size(px(12.5))
                        .text_color(theme.text)
                        .child(svg_icon("icons/warning.svg", 14.0, theme.warning))
                        .child(format!(
                            "{} · {} ({})",
                            ai_t(locale, AiText::BgConfirmEnqueuePrompt),
                            ai_t_bg_task_kind(locale, pending.kind),
                            pending.count
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            ai_button(
                                "ai-bg-confirm-cancel",
                                None,
                                ai_t(locale, AiText::Cancel),
                                false,
                                true,
                                theme,
                            )
                            .on_click(emit(cx, cb, AiAction::CancelEnqueueBgQuick)),
                        )
                        .child(
                            ai_button(
                                "ai-bg-confirm-ok",
                                Some("icons/check.svg"),
                                ai_t(locale, AiText::BgConfirmEnqueueBtn),
                                true,
                                true,
                                theme,
                            )
                            .on_click(emit(cx, cb, AiAction::ConfirmEnqueueBgQuick)),
                        ),
                ),
        );
    }

    if let Some((job, note_title)) = running_job {
        card_inner = card_inner.child(notice(
            "icons/sync.svg",
            format!(
                "{}: {} — {}",
                ai_t(locale, AiText::BgCurrentProgressLabel),
                format_bg_job_label(job, state, locale),
                note_title
            ),
            theme.primary,
            theme.primary_soft,
        ));
    }

    let quick_btn =
        |id: &'static str, text_key: AiText, count: usize, kind: AiBgTaskKind, filter: BatchAiFilter| {
            full_width_action_button(
                id,
                ai_t(locale, text_key),
                count,
                ready && count > 0,
                theme,
                cx,
                cb,
                AiAction::EnqueueBgQuick { kind, filter },
            )
        };
    let mut action_list = div().flex().flex_col().gap_2();
    for (id, text_key, count, kind, filter) in [
        ("ai-bg-tag-pending", AiText::BgActionTagPending, overview.tag.pending, AiBgTaskKind::Tag, BatchAiFilter::PendingOnly),
        ("ai-bg-tag-failed", AiText::BgActionTagFailed, overview.tag.failed, AiBgTaskKind::Tag, BatchAiFilter::FailedOnly),
        ("ai-bg-tag-all", AiText::BgActionTagAll, overview.tag.eligible, AiBgTaskKind::Tag, BatchAiFilter::AllEligible),
        ("ai-bg-sum-pending", AiText::BgActionSummaryPending, overview.summary.pending, AiBgTaskKind::Summary, BatchAiFilter::PendingOnly),
        ("ai-bg-sum-failed", AiText::BgActionSummaryFailed, overview.summary.failed, AiBgTaskKind::Summary, BatchAiFilter::FailedOnly),
        ("ai-bg-sum-all", AiText::BgActionSummaryAll, overview.summary.eligible, AiBgTaskKind::Summary, BatchAiFilter::AllEligible),
    ] {
        action_list = action_list.child(quick_btn(id, text_key, count, kind, filter));
    }
    action_list = action_list.child(
        div()
            .flex()
            .gap_2()
            .child(div().flex_1().min_w_0().child(quick_btn(
                "ai-bg-title-pending",
                AiText::BgActionTitlePending,
                overview.title.pending,
                AiBgTaskKind::Title,
                BatchAiFilter::PendingOnly,
            )))
            .child(div().flex_1().min_w_0().child(quick_btn(
                "ai-bg-todos-pending",
                AiText::BgActionTodosPending,
                overview.todos.pending,
                AiBgTaskKind::Todos,
                BatchAiFilter::PendingOnly,
            ))),
    );

    card_inner = card_inner
        .child(div().h(px(1.0)).w_full().bg(theme.divider))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted)
                .child(ai_t(locale, AiText::BgAvailableActions)),
        )
        .child(action_list);

    let mut card = setting_card(theme).child(card_inner).child(
        div()
            .border_t_1()
            .border_color(theme.divider)
            .child(setting_toggle_row(
                "ai-bg-auto-move-toggle",
                "icons/folder.svg",
                ai_t(locale, AiText::BgAutoMoveNotebook),
                None,
                settings.bg_tags_auto_move,
                theme,
                emit(cx, cb, AiAction::ToggleBgTagsAutoMove),
            )),
    );

    if !recent_jobs.is_empty() {
        let mut activity = div()
            .border_t_1()
            .border_color(theme.divider)
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(ai_t(locale, AiText::BgRecentJobsTitle)),
            );
        for (idx, (job, title)) in recent_jobs.iter().take(5).enumerate() {
            let (icon, color) = match job.status {
                AiJobStatus::Queued => ("icons/clock.svg", theme.muted),
                AiJobStatus::Running => ("icons/sync.svg", theme.primary),
                AiJobStatus::Completed => ("icons/check.svg", theme.success),
                AiJobStatus::Failed => ("icons/warning.svg", theme.danger),
            };
            let mut row = div()
                .id(("ai-bg-recent", idx))
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(12.5))
                .child(svg_icon(icon, 13.0, color))
                .child(pill_badge(
                    format_bg_job_label(job, state, locale),
                    color,
                    theme.control_bg,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.text)
                        .child(title.clone()),
                );
            if !job.error_msg.trim().is_empty() && job.status == AiJobStatus::Failed {
                row = row.child(
                    div()
                        .max_w(px(220.0))
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(theme.danger)
                        .child(job.error_msg.clone()),
                );
            }
            activity = activity.child(row);
        }
        card = card.child(activity);
    }

    div().child(card)
}
