//! AI workflow modal bodies: title/summary, to-dos, tags, synthesis, and smart query (`#6`, `#9`, `#11`-`#13`).

use crate::ai_i18n::{AiText, ai_t, ai_t_create_n_todos, ai_t_source_notes_count};
use crate::ai_state::{AiAction, AiTask, AiUiState};
use crate::i18n_ui::UiLocale;
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::ai_modals::{
    AI_ICON, ai_button, ai_chip, caption, emit, field, footer, notice, task_status,
};
use crate::views::widgets::{format_epoch, pill_badge, svg_icon};
use ds_types::id::ObjectId;
use ds_types::models::{SearchQuery, TodoPriority};
use gpui::prelude::FluentBuilder;
use gpui::{
    Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

const SMART_PREVIEW_MAX: usize = 12;
const SMART_PREVIEW_LIMIT: usize = 50;

fn column() -> Div {
    div().flex().flex_col().gap_3()
}

fn text_block(text: impl Into<SharedString>, theme: &DsTheme) -> Div {
    div()
        .p_3()
        .rounded(px(8.0))
        .bg(theme.control_bg)
        .text_size(px(13.5))
        .text_color(theme.text)
        .child(text.into())
}

fn idle_run<T: 'static, F>(
    id: &'static str,
    enabled: bool,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> Div
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    footer().child(
        ai_button(
            id,
            Some(AI_ICON),
            ai_t(locale, AiText::GenerateBtn),
            true,
            enabled,
            theme,
        )
        .when(enabled, |el| el.on_click(emit(cx, cb, AiAction::Retry))),
    )
}

fn notebook_title(state: &AppState, id: &ObjectId) -> String {
    state
        .notebooks
        .iter()
        .find(|nb| &nb.object_id == id)
        .map_or_else(|| id.to_string(), |nb| state.notebook_display_title(nb))
}

/// Renders `#13` title, TL;DR summary, and key points across all 21 UI locales.
pub(crate) fn render_title_summary_body<T: 'static, F>(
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
    let task = &ai.session.title_summary;
    let editable = state.ai_note_guard(true).is_ok();
    let mut body = column();
    if let Some(status) = task_status("ai-ts-retry", task, AiAction::Retry, locale, theme, cx, cb) {
        body = body.child(status);
    }
    let Some(ts) = task.ready() else {
        return match task {
            AiTask::Idle => body.child(idle_run("ai-ts-run", state.ai_readiness().is_ok(), locale, theme, cx, cb)),
            _ => body,
        };
    };
    let mut points = div().flex().flex_col().gap_1();
    for point in ts.key_points.iter().filter(|p| !p.trim().is_empty()) {
        points = points.child(
            div()
                .flex()
                .items_start()
                .gap_2()
                .text_size(px(13.5))
                .text_color(theme.text)
                .child(div().text_color(theme.primary).child("•"))
                .child(div().flex_1().min_w_0().child(point.trim().to_owned())),
        );
    }
    body.child(caption(ai_t(locale, AiText::SuggestedTitleLabel), theme))
        .child(
            text_block(ts.title.clone(), theme)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(15.0)),
        )
        .child(caption(ai_t(locale, AiText::TldrSummaryLabel), theme))
        .child(text_block(ts.summary.clone(), theme))
        .when(!ts.key_points.is_empty(), |el| {
            el.child(caption(ai_t(locale, AiText::KeyPointsLabel), theme))
                .child(points)
        })
        .child(
            footer()
                .child(
                    ai_button(
                        "ai-ts-copy",
                        Some("icons/copy.svg"),
                        ai_t(locale, AiText::CopyOutput),
                        false,
                        true,
                        theme,
                    )
                    .on_click(emit(cx, cb, AiAction::CopySummary)),
                )
                .child(
                    ai_button(
                        "ai-ts-insert",
                        Some("icons/plus.svg"),
                        ai_t(locale, AiText::InsertSummaryTop),
                        false,
                        editable,
                        theme,
                    )
                    .when(editable, |el| el.on_click(emit(cx, cb, AiAction::InsertSummary))),
                )
                .child(
                    ai_button(
                        "ai-ts-title",
                        Some("icons/check.svg"),
                        ai_t(locale, AiText::ApplyTitle),
                        true,
                        editable,
                        theme,
                    )
                    .when(editable, |el| el.on_click(emit(cx, cb, AiAction::ApplyTitle))),
                ),
        )
}

/// Renders the `#11` extracted to-do checklist with batch select-all / deselect-all controls.
pub(crate) fn render_extract_todos_body<T: 'static, F>(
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
    let task = &ai.session.todos;
    let mut body = column();
    if let Some(status) = task_status("ai-td-retry", task, AiAction::Retry, locale, theme, cx, cb) {
        body = body.child(status);
    }
    let Some(picks) = task.ready() else {
        return match task {
            AiTask::Idle => body.child(idle_run("ai-td-run", state.ai_readiness().is_ok(), locale, theme, cx, cb)),
            _ => body,
        };
    };
    if picks.is_empty() {
        return body.child(notice(
            "icons/info.svg",
            ai_t(locale, AiText::NoTodosExtracted),
            theme.muted,
            theme.control_bg,
        ));
    }
    let bulk_row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    ai_button(
                        "ai-td-all",
                        None,
                        ai_t(locale, AiText::SelectAll),
                        false,
                        true,
                        theme,
                    )
                    .on_click(emit(cx, cb, AiAction::SelectAllTodos(true))),
                )
                .child(
                    ai_button(
                        "ai-td-none",
                        None,
                        ai_t(locale, AiText::DeselectAll),
                        false,
                        true,
                        theme,
                    )
                    .on_click(emit(cx, cb, AiAction::SelectAllTodos(false))),
                ),
        )
        .child(pill_badge(
            format!("{}/{}", picks.iter().filter(|p| p.selected).count(), picks.len()),
            theme.muted,
            theme.control_bg,
        ));

    let mut list = div()
        .id("ai-td-list")
        .max_h(px(340.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1p5();
    for (idx, pick) in picks.iter().enumerate() {
        let item = &pick.item;
        let check = div()
            .mt(px(1.0))
            .size(px(18.0))
            .rounded(px(5.0))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .when(pick.selected, |el| {
                el.bg(theme.primary).child(svg_icon("icons/check.svg", 12.0, theme.primary_fg))
            })
            .when(!pick.selected, |el| {
                el.border_1().border_color(theme.control_border).bg(theme.input_bg)
            });
        let priority = match item.priority {
            TodoPriority::High => Some((ai_t(locale, AiText::PriorityHigh), theme.danger, theme.danger_soft)),
            TodoPriority::Medium => Some((ai_t(locale, AiText::PriorityMedium), theme.warning, theme.warning_soft)),
            TodoPriority::Low => Some((ai_t(locale, AiText::PriorityLow), theme.primary, theme.primary_soft)),
            TodoPriority::None => None,
        };
        let mut meta = div().flex().flex_wrap().items_center().gap_1p5();
        if let Some((label, fg, bg)) = priority {
            meta = meta.child(pill_badge(label, fg, bg));
        }
        if let Some(due) = item.due_date.filter(|d| *d > 0) {
            meta = meta.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.0))
                    .text_color(theme.text_secondary)
                    .child(svg_icon("icons/calendar.svg", 12.0, theme.muted))
                    .child(format_epoch(due)),
            );
        }
        let mut text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(item.title.clone()),
            )
            .child(meta);
        for sub in item.subtasks.iter().filter(|s| !s.trim().is_empty()) {
            text = text.child(
                div()
                    .pl_2()
                    .text_size(px(12.5))
                    .text_color(theme.text_secondary)
                    .child(format!("◦ {}", sub.trim())),
            );
        }
        if !item.comment.trim().is_empty() {
            text = text.child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(item.comment.trim().to_owned()),
            );
        }
        list = list.child(
            div()
                .id(("ai-td-row", idx))
                .p_2p5()
                .rounded(px(8.0))
                .bg(theme.control_bg)
                .border_1()
                .border_color(if pick.selected { theme.primary } else { theme.border })
                .cursor_pointer()
                .flex()
                .items_start()
                .gap_2p5()
                .on_click(emit(cx, cb, AiAction::ToggleTodo(idx)))
                .child(check)
                .child(text),
        );
    }
    let n = picks.iter().filter(|p| p.selected).count();
    let enabled = n > 0;
    body.child(bulk_row).child(list).child(
        footer().child(
            ai_button(
                "ai-td-create",
                Some("icons/todo.svg"),
                ai_t_create_n_todos(locale, n),
                true,
                enabled,
                theme,
            )
            .when(enabled, |el| el.on_click(emit(cx, cb, AiAction::CreateTodos))),
        ),
    )
}

/// Renders `#12` tag chips and the notebook suggestion with combined apply + move convenience.
pub(crate) fn render_auto_tag_body<T: 'static, F>(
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
    let task = &ai.session.tags;
    let editable = state.ai_note_guard(true).is_ok();
    let mut body = column();
    if let Some(status) = task_status("ai-tg-retry", task, AiAction::Retry, locale, theme, cx, cb) {
        body = body.child(status);
    }
    let Some(pick) = task.ready() else {
        return match task {
            AiTask::Idle => body.child(idle_run("ai-tg-run", state.ai_readiness().is_ok(), locale, theme, cx, cb)),
            _ => body,
        };
    };
    let sug = &pick.suggestion;
    let mut chips = div().flex().flex_wrap().gap_1p5();
    let tagged = sug
        .existing_tags
        .iter()
        .map(|t| (t, false))
        .chain(sug.new_tags.iter().map(|t| (t, true)));
    for (i, (tag, is_new)) in tagged.enumerate() {
        let selected = pick.selected.iter().any(|s| s == tag);
        let badge = if is_new {
            ai_t(locale, AiText::BadgeNew)
        } else {
            ai_t(locale, AiText::BadgeExisting)
        };
        chips = chips.child(
            ai_chip(("ai-tg-chip", i), format!("#{tag}"), selected, theme)
                .child(pill_badge(
                    badge,
                    if is_new { theme.success } else { theme.muted },
                    if is_new { theme.success_soft } else { theme.control_bg },
                ))
                .on_click(emit(cx, cb, AiAction::ToggleTag(tag.clone()))),
        );
    }
    if sug.existing_tags.is_empty() && sug.new_tags.is_empty() {
        chips = chips.child(
            div()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(ai_t(locale, AiText::NoSuggestedTags)),
        );
    }
    let parent = state.active_note.as_ref().map(|n| &n.parent_id);
    let move_target = sug
        .suggested_notebook_id
        .as_ref()
        .filter(|id| Some(*id) != parent)
        .map(|id| {
            sug.suggested_notebook_title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| notebook_title(state, id))
        });
    let has_move = move_target.is_some();
    let can_apply = editable && !pick.selected.is_empty();
    body.child(caption(ai_t(locale, AiText::ExistingTagsLabel), theme))
        .child(chips)
        .when(!sug.rationale.trim().is_empty(), |el| {
            el.child(caption(ai_t(locale, AiText::RationaleLabel), theme)).child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.text_secondary)
                    .child(sug.rationale.trim().to_owned()),
            )
        })
        .child(
            footer()
                .when_some(move_target, |el, title| {
                    el.child(
                        ai_button(
                            "ai-tg-move",
                            Some("icons/move.svg"),
                            format!("{}: {title}", ai_t(locale, AiText::MoveToNotebook)),
                            false,
                            editable,
                            theme,
                        )
                        .when(editable, |b| b.on_click(emit(cx, cb, AiAction::MoveToSuggestedNotebook))),
                    )
                })
                .child(
                    ai_button(
                        "ai-tg-apply",
                        Some("icons/tag.svg"),
                        ai_t(locale, AiText::ApplyTags),
                        !has_move,
                        can_apply,
                        theme,
                    )
                    .when(can_apply, |b| b.on_click(emit(cx, cb, AiAction::ApplyTags))),
                )
                .when(editable && has_move && !pick.selected.is_empty(), |el| {
                    el.child(
                        ai_button(
                            "ai-tg-both",
                            Some("icons/check.svg"),
                            ai_t(locale, AiText::ApplyTagsAndMove),
                            true,
                            true,
                            theme,
                        )
                        .on_click(emit(cx, cb, AiAction::ApplyTagsAndMove)),
                    )
                }),
        )
}

/// Renders the `#9` multi-note synthesis body for `note_ids`.
pub(crate) fn render_synthesize_body<T: 'static, F>(
    note_ids: &[ObjectId],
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
    let task = &ai.session.synth;
    let titles: Vec<String> = note_ids
        .iter()
        .take(6)
        .map(|id| {
            state
                .note_summaries
                .iter()
                .find(|n| &n.object_id == id)
                .map_or_else(|| id.to_string(), |n| n.title.clone())
        })
        .collect();
    let more = note_ids.len().saturating_sub(titles.len());
    let mut names = titles.join(" · ");
    if more > 0 {
        names.push_str(&format!(" +{more}"));
    }
    let run_enabled = state.ai_readiness().is_ok() && !task.is_loading() && note_ids.len() >= 2;
    let mut body = column()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(pill_badge(
                    ai_t_source_notes_count(locale, note_ids.len()),
                    theme.primary,
                    theme.primary_soft,
                )),
        )
        .child(div().text_size(px(12.5)).text_color(theme.text_secondary).child(names))
        .child(field(
            ai_t(locale, AiText::PhInstruction),
            &ai.instruction_input,
            theme,
        ))
        .child(
            footer().child(
                ai_button(
                    "ai-sy-run",
                    Some(AI_ICON),
                    ai_t(locale, AiText::RunSynthesis),
                    true,
                    run_enabled,
                    theme,
                )
                .when(run_enabled, |el| el.on_click(emit(cx, cb, AiAction::RunSynthesize))),
            ),
        );
    if let Some(status) = task_status("ai-sy-retry", task, AiAction::Retry, locale, theme, cx, cb) {
        body = body.child(status);
    }
    let Some(synth) = task.ready() else { return body };
    let mut tags = div().flex().flex_wrap().gap_1p5();
    for tag in &synth.suggested_tags {
        tags = tags.child(pill_badge(format!("#{tag}"), theme.primary, theme.primary_soft));
    }
    body.child(div().h(px(1.0)).bg(theme.divider))
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(synth.title.clone()),
        )
        .child(
            div()
                .id("ai-sy-preview")
                .max_h(px(280.0))
                .overflow_y_scroll()
                .p_3()
                .rounded(px(8.0))
                .bg(theme.control_bg)
                .border_1()
                .border_color(theme.border)
                .font(crate::theme::mono_font())
                .text_size(px(12.5))
                .text_color(theme.text)
                .child(synth.markdown.clone()),
        )
        .when(!synth.suggested_tags.is_empty(), |el| {
            el.child(caption(ai_t(locale, AiText::SuggestedTagsLabel), theme))
                .child(tags)
        })
        .child(
            footer().child(
                ai_button(
                    "ai-sy-create",
                    Some("icons/note.svg"),
                    ai_t(locale, AiText::CreateSynthesizedNote),
                    true,
                    true,
                    theme,
                )
                .on_click(emit(cx, cb, AiAction::CreateSynthNote)),
            ),
        )
}

fn query_chips(q: &SearchQuery, state: &AppState, locale: UiLocale) -> Vec<String> {
    let mut out = Vec::new();
    if !q.keyword.trim().is_empty() {
        out.push(format!("{}: {}", ai_t(locale, AiText::QueryKeyword), q.keyword.trim()));
    }
    if let Some(t) = q.title.as_deref().filter(|t| !t.trim().is_empty()) {
        out.push(format!("{}: {t}", ai_t(locale, AiText::QueryTitle)));
    }
    if !q.tags.is_empty() {
        let join = if q.intersect_tags { " & " } else { " | " };
        out.push(format!("#{}", q.tags.join(join)));
    }
    for id in q.notebook_id.iter().chain(&q.notebook_ids) {
        out.push(format!(
            "{}: {}",
            ai_t(locale, AiText::QueryNotebook),
            notebook_title(state, id)
        ));
    }
    if let Some(s) = q.stack.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push(format!("{}: {s}", ai_t(locale, AiText::QueryStack)));
    }
    let range = |label: &str, from: Option<i64>, to: Option<i64>| -> Option<String> {
        (from.is_some() || to.is_some()).then(|| {
            let f = from.map_or_else(|| "…".to_owned(), format_epoch);
            let t = to.map_or_else(|| "…".to_owned(), format_epoch);
            format!("{label}: {f} → {t}")
        })
    };
    out.extend(range(ai_t(locale, AiText::QueryDate), q.date_from, q.date_to));
    out.extend(range(ai_t(locale, AiText::QueryModified), q.mtime_from, q.mtime_to));
    out.extend(range(ai_t(locale, AiText::QueryCreated), q.ctime_from, q.ctime_to));
    out
}

/// Renders the `#6` natural-language smart notebook builder.
pub(crate) fn render_smart_query_body<T: 'static, F>(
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
    let task = &ai.session.smart;
    let run_enabled = state.ai_readiness().is_ok() && !task.is_loading();
    let mut body = column()
        .child(field(
            ai_t(locale, AiText::DescribeNotesWanted),
            &ai.nl_query_input,
            theme,
        ))
        .child(
            footer().child(
                ai_button(
                    "ai-sq-run",
                    Some(AI_ICON),
                    ai_t(locale, AiText::BuildSmartQuery),
                    true,
                    run_enabled,
                    theme,
                )
                .when(run_enabled, |el| el.on_click(emit(cx, cb, AiAction::RunSmartQuery))),
            ),
        );
    if let Some(status) = task_status("ai-sq-retry", task, AiAction::Retry, locale, theme, cx, cb) {
        body = body.child(status);
    }
    let Some(pick) = task.ready() else { return body };
    let mut chips = div().flex().flex_wrap().gap_1p5();
    for chip in query_chips(&pick.draft.query, state, locale) {
        chips = chips.child(pill_badge(chip, theme.primary, theme.primary_soft));
    }
    let mut list = div()
        .id("ai-sq-preview")
        .max_h(px(220.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_0p5();
    for note in pick.preview.iter().take(SMART_PREVIEW_MAX) {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .bg(theme.control_bg)
                .child(div().flex_1().min_w_0().truncate().text_size(px(13.0)).text_color(theme.text).child(note.title.clone()))
                .child(div().text_size(px(11.5)).text_color(theme.muted).child(format_epoch(note.mtime))),
        );
    }
    let total = pick.preview.len();
    let count = if total > SMART_PREVIEW_MAX {
        let more = if total >= SMART_PREVIEW_LIMIT { "+" } else { "" };
        format!("{} {SMART_PREVIEW_MAX} / {total}{more}", ai_t(locale, AiText::QueryShowing))
    } else {
        format!("{total} {}", ai_t(locale, AiText::QueryMatchingNotes))
    };
    body.child(div().h(px(1.0)).bg(theme.divider))
        .when(!pick.draft.explanation.trim().is_empty(), |el| {
            el.child(caption(ai_t(locale, AiText::ExplanationLabel), theme)).child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.text_secondary)
                    .child(pick.draft.explanation.trim().to_owned()),
            )
        })
        .child(chips)
        .child(field(
            ai_t(locale, AiText::PhSmartTitle),
            &ai.smart_title_input,
            theme,
        ))
        .child(caption(count, theme))
        .child(list)
        .child(
            footer().child(
                ai_button(
                    "ai-sq-save",
                    Some("icons/smart.svg"),
                    ai_t(locale, AiText::CreateSmartNotebook),
                    true,
                    true,
                    theme,
                )
                .on_click(emit(cx, cb, AiAction::SaveSmartQuery)),
            ),
        )
}
