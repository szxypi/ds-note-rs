//! AI diff preview modal bodies for inline rewrite (`#8`/`#10`) and multilingual translation.

use crate::ai_i18n::{AiText, ai_t, ai_t_diff_stats};
use crate::ai_state::{AiAction, AiApplyMode, AiUiState, RewriteTarget};
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::ai_modals::{
    AI_ICON, ai_button, ai_chip, caption, diff_counts_from_summary, diff_view, emit, field,
    footer, notice, target_language_chips, task_status,
};
use crate::views::widgets::pill_badge;
use ds_types::AiPromptScope;
use gpui::prelude::FluentBuilder;
use gpui::{
    Context, Div, FontWeight, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px,
};

/// Renders the rewrite modal body for the active note selection or whole document.
pub(crate) fn render_rewrite_body<T: 'static, F>(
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
    let session = &ai.session;
    let editable = state.ai_readiness().is_ok() && state.ai_note_guard(true).is_ok();
    let loading = session.rewrite.is_loading();
    let custom = session.selected_prompt_id.is_none();

    let mut chips = div().flex().flex_wrap().gap_1p5();
    for (i, prompt) in ds_ai::all_prompt_summaries_for_locale(&state.settings.ai, locale)
        .into_iter()
        .filter(|p| p.scope != AiPromptScope::MultiNote)
        .enumerate()
    {
        let selected = session.selected_prompt_id.as_deref() == Some(prompt.id.as_ref());
        let chip = ai_chip(("ai-rw-prompt", i), prompt.name.into_owned(), selected, theme)
            .on_click(emit(cx, cb, AiAction::SelectPrompt(Some(prompt.id.into_owned()))));
        chips = chips.child(chip);
    }
    chips = chips.child(
        ai_chip("ai-rw-custom", ai_t(locale, AiText::CustomInstructionRun), custom, theme)
            .on_click(emit(cx, cb, AiAction::SelectPrompt(None))),
    );

    let run_enabled = editable && !loading;
    let run_label = if session.rewrite.ready().is_some_and(|j| !j.kind.is_translate()) {
        ai_t(locale, AiText::Regenerate)
    } else {
        ai_t(locale, AiText::CustomInstructionRun)
    };
    let run = ai_button("ai-rw-run", Some(AI_ICON), run_label, true, run_enabled, theme)
        .when(run_enabled, |el| el.on_click(emit(cx, cb, AiAction::RunRewrite)));

    let body = div()
        .flex()
        .flex_col()
        .gap_3()
        .child(caption(ai_t(locale, AiText::PromptVarsHint), theme))
        .child(chips)
        .when(custom, |el| el.child(ai.instruction_input.clone()))
        .child(footer().child(run));

    render_diff_proposal_section(body, state, ai, false, editable, theme, cx, cb)
}

/// Renders the dedicated 21+ language translation modal body with bilingual & save-as-note controls.
pub(crate) fn render_translate_body<T: 'static, F>(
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
    let session = &ai.session;
    let can_read = state.ai_readiness().is_ok() && state.ai_note_guard(false).is_ok();
    let editable = state.ai_readiness().is_ok() && state.ai_note_guard(true).is_ok();
    let loading = session.rewrite.is_loading();

    let lang_chips = target_language_chips(
        "ai-tr-loc",
        "ai-tr-loc-custom",
        session.translate_target,
        session.translate_use_custom,
        locale,
        theme,
        cx,
        cb,
        AiAction::SetTranslateTarget,
        AiAction::SetTranslateCustom(!session.translate_use_custom),
    );

    let options_row = div()
        .flex()
        .flex_wrap()
        .gap_1p5()
        .child(
            ai_chip(
                "ai-tr-opt-bilingual",
                ai_t(locale, AiText::TranslateBilingual),
                session.translate_bilingual,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::ToggleTranslateBilingual)),
        )
        .child(
            ai_chip(
                "ai-tr-opt-md",
                ai_t(locale, AiText::TranslatePreserveFmt),
                session.translate_preserve_fmt,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::ToggleTranslatePreserveFmt)),
        );

    let run_enabled = can_read && !loading;
    let run_label = if session.rewrite.ready().is_some_and(|j| j.kind.is_translate()) {
        ai_t(locale, AiText::Regenerate)
    } else {
        ai_t(locale, AiText::TranslateRun)
    };
    let run = ai_button("ai-tr-run", Some("icons/globe.svg"), run_label, true, run_enabled, theme)
        .when(run_enabled, |el| el.on_click(emit(cx, cb, AiAction::RunTranslate)));

    let body = div()
        .flex()
        .flex_col()
        .gap_2p5()
        .child(caption(ai_t(locale, AiText::TargetLanguageLabel), theme))
        .child(lang_chips)
        .when(session.translate_use_custom, |el| {
            el.child(ai.translate_custom_lang_input.clone())
        })
        .child(options_row)
        .child(field(
            ai_t(locale, AiText::PhGlossary),
            &ai.translate_glossary_input,
            theme,
        ))
        .child(footer().child(run));

    render_diff_proposal_section(body, state, ai, true, editable, theme, cx, cb)
}

#[allow(clippy::too_many_arguments)]
fn render_diff_proposal_section<T: 'static, F>(
    mut body: Div,
    state: &AppState,
    ai: &AiUiState,
    translate_mode: bool,
    editable: bool,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> Div
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let locale = state.locale;
    let session = &ai.session;
    let retry_action = if translate_mode {
        AiAction::RunTranslate
    } else {
        AiAction::Retry
    };

    if let Some(status) = task_status("ai-rw-retry", &session.rewrite, retry_action, locale, theme, cx, cb) {
        body = body.child(status);
    }

    let Some(job) = session
        .rewrite
        .ready()
        .filter(|j| j.kind.is_translate() == translate_mode)
    else {
        return body;
    };

    let diff = &job.result.diff;
    let sum = job.result.summary;
    let empty_proposal = job.result.proposed.trim().is_empty();
    let is_truncated = job.result.is_truncated();
    let can_apply_edit = editable && !empty_proposal;
    let can_replace = can_apply_edit && !is_truncated;
    let unchanged = job.unchanged;
    let is_selection = !matches!(
        job.target,
        RewriteTarget::RichWhole | RewriteTarget::Markdown { range: None }
    );
    let orig_chars = job.orig_non_ws_chars;
    let prop_chars = job.prop_non_ws_chars;
    let shrink_factor = if job.cross_script_compact { 8 } else { 5 };
    let is_shorten = session.selected_prompt_id.as_deref() == Some("shorten");
    let drastic_shrink = !empty_proposal
        && !is_selection
        && !is_shorten
        && !session.translate_bilingual
        && orig_chars >= 200
        && prop_chars.saturating_mul(shrink_factor) < orig_chars;

    let scope_badge = if is_selection {
        ai_t(locale, AiText::SelectionScopeSelection)
    } else {
        ai_t(locale, AiText::SelectionScopeWholeNote)
    };
    let stats_line = ai_t_diff_stats(locale, sum.added, sum.removed, prop_chars);
    let replace_label = if is_selection {
        ai_t(locale, AiText::ReplaceSelection)
    } else {
        ai_t(locale, AiText::ReplaceNote)
    };

    let mut actions = footer()
        .child(
            ai_button("ai-rw-reject", None, ai_t(locale, AiText::Reject), false, true, theme)
                .on_click(emit(cx, cb, AiAction::Close)),
        )
        .child(
            ai_button(
                "ai-rw-copy",
                Some("icons/copy.svg"),
                ai_t(locale, AiText::CopyOutput),
                false,
                !empty_proposal,
                theme,
            )
            .when(!empty_proposal, |el| el.on_click(emit(cx, cb, AiAction::CopyRewrite))),
        );

    if translate_mode {
        let can_create_note = !empty_proposal;
        actions = actions.child(
            ai_button(
                "ai-tr-save-note",
                Some("icons/note.svg"),
                ai_t(locale, AiText::SaveAsNewNote),
                false,
                can_create_note,
                theme,
            )
            .when(can_create_note, |el| {
                el.on_click(emit(cx, cb, AiAction::SaveTranslationAsNote))
            }),
        );
    }

    actions = actions
        .child(
            ai_button(
                "ai-rw-below",
                Some("icons/plus.svg"),
                ai_t(locale, AiText::InsertBelow),
                false,
                can_apply_edit,
                theme,
            )
            .when(can_apply_edit, |el| {
                el.on_click(emit(cx, cb, AiAction::ApplyRewrite(AiApplyMode::InsertBelow)))
            }),
        )
        .child(
            ai_button(
                "ai-rw-accept",
                Some("icons/check.svg"),
                replace_label,
                true,
                can_replace,
                theme,
            )
            .when(can_replace, |el| {
                el.on_click(emit(cx, cb, AiAction::ApplyRewrite(AiApplyMode::Replace)))
            }),
        );

    let target_lang_badge = translate_mode
        .then(|| job.kind.lang_display().map(ToOwned::to_owned))
        .flatten();

    body.child(div().h(px(1.0)).bg(theme.divider))
        .child(
            div()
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
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .child(job.prompt_label.clone()),
                        )
                        .child(pill_badge(scope_badge, theme.muted, theme.control_bg))
                        .when_some(target_lang_badge, |el, lang| {
                            el.child(pill_badge(lang, theme.primary, theme.primary_soft))
                        }),
                )
                .child(diff_counts_from_summary(sum, theme)),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(theme.muted)
                .child(stats_line),
        )
        .when(is_truncated, |el| {
            el.child(notice(
                "icons/warning.svg",
                ai_t(locale, AiText::TruncatedWarning),
                theme.warning,
                theme.warning_soft,
            ))
        })
        .when(drastic_shrink, |el| {
            el.child(notice(
                "icons/warning.svg",
                ai_t(locale, AiText::DrasticShrinkWarning),
                theme.warning,
                theme.warning_soft,
            ))
        })
        .when(unchanged && !empty_proposal, |el| {
            el.child(notice(
                "icons/info.svg",
                ai_t(locale, AiText::UnchangedNotice),
                theme.muted,
                theme.control_bg,
            ))
        })
        .child(if empty_proposal {
            notice(
                "icons/warning.svg",
                ai_t(locale, AiText::EmptyProposalError),
                theme.danger,
                theme.danger_soft,
            )
            .into_any_element()
        } else {
            diff_view("ai-rw-diff", diff, 280.0, locale, theme).into_any_element()
        })
        .child(actions)
}
