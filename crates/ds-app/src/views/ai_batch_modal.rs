//! Batch AI processing modal for notebooks, checked notes, or filtered note lists.

use crate::ai_i18n::{AiText, ai_t, ai_t_bg_task_kind, ai_t_notes_count};
use crate::ai_state::{AiAction, AiUiState, BatchAiFilter, BatchAiScope};
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::ai_modals::{
    AI_ICON, ai_button, ai_chip, caption, emit, footer, notice, target_language_chips,
};
use crate::views::widgets::{pill_badge, svg_icon};
use ds_types::{AiBgTaskKind, AiPromptScope};
use gpui::prelude::FluentBuilder;
use gpui::{Context, Div, FontWeight, ParentElement, StatefulInteractiveElement, Styled, div, px};

const BATCH_KINDS: [AiBgTaskKind; 6] = [
    AiBgTaskKind::Tag,
    AiBgTaskKind::Summary,
    AiBgTaskKind::Title,
    AiBgTaskKind::Todos,
    AiBgTaskKind::Translate,
    AiBgTaskKind::Rewrite,
];

fn scope_description(scope: &BatchAiScope, state: &AppState) -> String {
    let locale = state.locale;
    match scope {
        BatchAiScope::AllNotes => ai_t(locale, AiText::BgScopeAllNotes).to_owned(),
        BatchAiScope::Notebook(nb_id) => state
            .notebooks
            .iter()
            .find(|n| &n.object_id == nb_id)
            .map_or_else(|| nb_id.to_string(), |nb| state.notebook_display_title(nb)),
        BatchAiScope::Selected(ids) => {
            format!(
                "{} ({})",
                ai_t(locale, AiText::BgScopeSelectedNotes),
                ai_t_notes_count(locale, ids.len())
            )
        }
        BatchAiScope::CurrentList { label, note_ids } => {
            if label.trim().is_empty() {
                ai_t_notes_count(locale, note_ids.len())
            } else {
                format!("{label} ({})", ai_t_notes_count(locale, note_ids.len()))
            }
        }
    }
}

/// Renders the batch AI configuration modal body for `scope`.
pub(crate) fn render_batch_modal_body<T: 'static, F>(
    scope: &BatchAiScope,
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
    let overwrite_flag = match session.batch_kind {
        AiBgTaskKind::Translate => session.batch_translate_overwrite,
        AiBgTaskKind::Rewrite => session.batch_rewrite_overwrite,
        _ => false,
    };
    let (overview, drafts_len, skipped) = state.ai_batch_preview_cached(
        scope,
        session.batch_kind,
        session.batch_filter,
        overwrite_flag,
    );
    let ready = state.ai_readiness().is_ok();

    let (kind_pending, kind_failed, kind_eligible) = match session.batch_kind {
        AiBgTaskKind::Tag => (overview.tag.pending, overview.tag.failed, overview.tag.eligible),
        AiBgTaskKind::Summary => (
            overview.summary.pending,
            overview.summary.failed,
            overview.summary.eligible,
        ),
        AiBgTaskKind::Title => (overview.title.pending, overview.title.failed, overview.title.eligible),
        AiBgTaskKind::Todos => (overview.todos.pending, overview.todos.failed, overview.todos.eligible),
        AiBgTaskKind::Translate => (
            overview.eligible_total,
            overview.translate_failed,
            overview.eligible_total,
        ),
        AiBgTaskKind::Rewrite => (
            overview.eligible_total,
            overview.rewrite_failed,
            overview.eligible_total,
        ),
    };

    let scope_banner = div()
        .px_3p5()
        .py_2p5()
        .rounded(px(8.0))
        .bg(theme.control_bg)
        .border_1()
        .border_color(theme.border)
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
                .child(svg_icon("icons/layers.svg", 15.0, theme.primary))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .truncate()
                        .child(scope_description(scope, state)),
                ),
        )
        .child(pill_badge(
            ai_t_notes_count(locale, overview.eligible_total),
            theme.primary,
            theme.primary_soft,
        ));

    let mut kind_row = div().flex().flex_wrap().gap_1p5();
    for (i, kind) in BATCH_KINDS.into_iter().enumerate() {
        kind_row = kind_row.child(
            ai_chip(
                ("ai-batch-kind", i),
                ai_t_bg_task_kind(locale, kind),
                session.batch_kind == kind,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetBatchKind(kind))),
        );
    }

    let filter_row = div()
        .flex()
        .flex_wrap()
        .gap_1p5()
        .child(
            ai_chip(
                "ai-batch-f-pending",
                format!("{} ({kind_pending})", ai_t(locale, AiText::BatchFilterPending)),
                session.batch_filter == BatchAiFilter::PendingOnly,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetBatchFilter(BatchAiFilter::PendingOnly))),
        )
        .child(
            ai_chip(
                "ai-batch-f-failed",
                format!("{} ({kind_failed})", ai_t(locale, AiText::BatchFilterFailed)),
                session.batch_filter == BatchAiFilter::FailedOnly,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetBatchFilter(BatchAiFilter::FailedOnly))),
        )
        .child(
            ai_chip(
                "ai-batch-f-all",
                format!("{} ({kind_eligible})", ai_t(locale, AiText::BatchFilterAll)),
                session.batch_filter == BatchAiFilter::AllEligible,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetBatchFilter(BatchAiFilter::AllEligible))),
        );

    let mut body = div()
        .flex()
        .flex_col()
        .gap_3()
        .child(caption(ai_t(locale, AiText::BatchScopeLabel), theme))
        .child(scope_banner)
        .child(caption(ai_t(locale, AiText::BatchActionLabel), theme))
        .child(kind_row)
        .child(caption(ai_t(locale, AiText::BatchFilterLabel), theme))
        .child(filter_row);

    if session.batch_kind == AiBgTaskKind::Translate {
        let lang_chips = target_language_chips(
            "ai-batch-tr-loc",
            "ai-batch-tr-custom",
            session.batch_translate_target,
            session.batch_translate_use_custom,
            locale,
            theme,
            cx,
            cb,
            AiAction::SetBatchTranslateTarget,
            AiAction::SetBatchTranslateCustom(!session.batch_translate_use_custom),
        );
        let save_mode = div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .child(
                ai_chip(
                    "ai-batch-tr-copy",
                    ai_t(locale, AiText::BatchTranslateSaveCopy),
                    !session.batch_translate_overwrite,
                    theme,
                )
                .on_click(emit(cx, cb, AiAction::SetBatchTranslateOverwrite(false))),
            )
            .child(
                ai_chip(
                    "ai-batch-tr-overwrite",
                    ai_t(locale, AiText::BatchTranslateOverwrite),
                    session.batch_translate_overwrite,
                    theme,
                )
                .on_click(emit(cx, cb, AiAction::SetBatchTranslateOverwrite(true))),
            );
        body = body
            .child(caption(ai_t(locale, AiText::TargetLanguageLabel), theme))
            .child(lang_chips)
            .when(session.batch_translate_use_custom, |el| {
                el.child(ai.translate_custom_lang_input.clone())
            })
            .child(save_mode);
    }

    if session.batch_kind == AiBgTaskKind::Rewrite {
        body = append_batch_rewrite_section(body, state, ai, theme, cx, cb);
    }

    if skipped > 0 {
        body = body.child(notice(
            "icons/lock.svg",
            format!(
                "{} ({skipped})",
                ai_t(locale, AiText::BatchExcludedSkippedHint)
            ),
            theme.warning,
            theme.warning_soft,
        ));
    }

    let can_submit = ready && drafts_len > 0;
    let submit_label = if drafts_len == 0 {
        ai_t(locale, AiText::BatchEnqueueAndStart).to_owned()
    } else {
        format!(
            "{} ({drafts_len})",
            ai_t(locale, AiText::BatchEnqueueAndStart)
        )
    };

    body.child(
        footer()
            .child(
                ai_button(
                    "ai-batch-cancel",
                    None,
                    ai_t(locale, AiText::Close),
                    false,
                    true,
                    theme,
                )
                .on_click(emit(cx, cb, AiAction::Close)),
            )
            .child(
                ai_button(
                    "ai-batch-submit",
                    Some(AI_ICON),
                    submit_label,
                    true,
                    can_submit,
                    theme,
                )
                .when(can_submit, |el| el.on_click(emit(cx, cb, AiAction::SubmitBatchModal))),
            ),
    )
}

fn collapse_preview_text(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn append_batch_rewrite_section<T: 'static, F>(
    mut body: Div,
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
    let templates: Vec<_> = ds_ai::all_prompt_summaries_for_locale(&state.settings.ai, locale)
        .into_iter()
        .filter(|p| p.scope != AiPromptScope::MultiNote)
        .collect();
    let custom_templates: Vec<_> = templates.iter().filter(|p| !p.builtin).collect();
    let builtin_templates: Vec<_> = templates.iter().filter(|p| p.builtin).collect();
    let total_templates = templates.len();

    let active_prompt_id = if session.batch_rewrite_use_custom {
        None
    } else {
        state.resolve_batch_rewrite_prompt_id(session.batch_rewrite_prompt_id.as_deref())
    };

    let template_header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(caption(ai_t(locale, AiText::BatchRewriteTemplateLabel), theme))
        .child(pill_badge(
            total_templates.to_string(),
            theme.primary,
            theme.primary_soft,
        ));
    body = body.child(template_header);

    let custom_chip = ai_chip(
        "ai-batch-rw-custom",
        ai_t(locale, AiText::BatchRewriteCustomInstruction),
        session.batch_rewrite_use_custom,
        theme,
    )
    .on_click(emit(cx, cb, AiAction::SetBatchRewritePrompt(None)));

    if !custom_templates.is_empty() {
        let mut custom_row = div().flex().flex_wrap().gap_1p5();
        for (i, prompt) in custom_templates.iter().enumerate() {
            let selected = active_prompt_id.as_deref() == Some(prompt.id.as_ref());
            custom_row = custom_row.child(
                ai_chip(
                    ("ai-batch-rw-tpl-custom", i),
                    prompt.name.to_string(),
                    selected,
                    theme,
                )
                .on_click(emit(
                    cx,
                    cb,
                    AiAction::SetBatchRewritePrompt(Some(prompt.id.to_string())),
                )),
            );
        }
        let mut builtin_row = div().flex().flex_wrap().gap_1p5();
        for (i, prompt) in builtin_templates.iter().enumerate() {
            let selected = active_prompt_id.as_deref() == Some(prompt.id.as_ref());
            builtin_row = builtin_row.child(
                ai_chip(
                    ("ai-batch-rw-tpl-builtin", i),
                    prompt.name.to_string(),
                    selected,
                    theme,
                )
                .on_click(emit(
                    cx,
                    cb,
                    AiAction::SetBatchRewritePrompt(Some(prompt.id.to_string())),
                )),
            );
        }
        builtin_row = builtin_row.child(custom_chip);
        body = body
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted)
                    .child(ai_t(locale, AiText::BatchRewriteCustomTemplatesLabel)),
            )
            .child(custom_row)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted)
                    .child(ai_t(locale, AiText::BatchRewriteBuiltinTemplatesLabel)),
            )
            .child(builtin_row);
    } else {
        let mut builtin_row = div().flex().flex_wrap().gap_1p5();
        for (i, prompt) in builtin_templates.iter().enumerate() {
            let selected = active_prompt_id.as_deref() == Some(prompt.id.as_ref());
            builtin_row = builtin_row.child(
                ai_chip(
                    ("ai-batch-rw-tpl-builtin", i),
                    prompt.name.to_string(),
                    selected,
                    theme,
                )
                .on_click(emit(
                    cx,
                    cb,
                    AiAction::SetBatchRewritePrompt(Some(prompt.id.to_string())),
                )),
            );
        }
        builtin_row = builtin_row.child(custom_chip);
        body = body.child(builtin_row);
    }

    if session.batch_rewrite_use_custom {
        body = body
            .child(ai.instruction_input.clone())
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.muted)
                    .child(ai_t(locale, AiText::PromptVarsHint)),
            );
    } else if let Some(tpl) = active_prompt_id
        .as_deref()
        .and_then(|id| ds_ai::find_prompt(&state.settings.ai, id))
        .map(|p| ds_ai::localize_prompt_template(p, locale))
    {
        let badge_label = if tpl.builtin {
            ai_t(locale, AiText::BadgeBuiltin)
        } else {
            ai_t(locale, AiText::BadgeCustom)
        };
        let (badge_fg, badge_bg) = if tpl.builtin {
            (theme.muted, theme.card_bg)
        } else {
            (theme.primary, theme.primary_soft)
        };
        let tpl_preview = collapse_preview_text(&tpl.user_template, 120);
        let preview_card = div()
            .px_3()
            .py_2p5()
            .rounded(px(8.0))
            .bg(theme.control_bg)
            .border_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(tpl.name),
                    )
                    .child(pill_badge(badge_label, badge_fg, badge_bg)),
            )
            .when(!tpl.description.trim().is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .child(tpl.description),
                )
            })
            .when(!tpl_preview.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.muted)
                        .font(crate::theme::mono_font())
                        .truncate()
                        .child(tpl_preview),
                )
            });
        body = body.child(preview_card);
    }

    let save_mode = div()
        .flex()
        .flex_wrap()
        .gap_1p5()
        .child(
            ai_chip(
                "ai-batch-rw-copy",
                ai_t(locale, AiText::BatchRewriteSaveCopy),
                !session.batch_rewrite_overwrite,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetBatchRewriteOverwrite(false))),
        )
        .child(
            ai_chip(
                "ai-batch-rw-overwrite",
                ai_t(locale, AiText::BatchTranslateOverwrite),
                session.batch_rewrite_overwrite,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetBatchRewriteOverwrite(true))),
        );
    body.child(save_mode)
}
