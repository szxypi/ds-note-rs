//! Editor AI rewrite modal body: prompt picker, instruction, and line-diff preview (`#8`, `#10`).

use crate::ai_state::{AiAction, AiApplyMode, AiTask, AiUiState};
use crate::i18n_ui::UiLocaleExt;
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::ai_modals::{
    AI_ICON, ai_button, ai_chip, caption, diff_counts, diff_view, emit, footer, notice,
    task_status,
};
use ds_types::AiPromptScope;
use gpui::prelude::FluentBuilder;
use gpui::{
    Context, Div, FontWeight, ParentElement, StatefulInteractiveElement, Styled, div, px,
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
    let ready = state.ai_readiness().is_ok() && state.ai_note_guard(true).is_ok();
    let loading = session.rewrite.is_loading();
    let custom = session.selected_prompt_id.is_none();

    let mut chips = div().flex().flex_wrap().gap_1p5();
    for (i, prompt) in ds_ai::all_prompts(&state.settings.ai)
        .into_iter()
        .filter(|p| p.scope != AiPromptScope::MultiNote)
        .enumerate()
    {
        let selected = session.selected_prompt_id.as_deref() == Some(prompt.id.as_str());
        let chip = ai_chip(("ai-rw-prompt", i), prompt.name.clone(), selected, theme)
            .on_click(emit(cx, cb, AiAction::SelectPrompt(Some(prompt.id.clone()))));
        chips = chips.child(chip);
    }
    chips = chips.child(
        ai_chip("ai-rw-custom", locale.pick("Custom instruction", "自定义指令"), custom, theme)
            .on_click(emit(cx, cb, AiAction::SelectPrompt(None))),
    );

    let run_enabled = ready && !loading;
    let run_label = if session.rewrite.ready().is_some() {
        locale.pick("Regenerate", "重新生成")
    } else {
        locale.pick("Run", "生成")
    };
    let run = ai_button("ai-rw-run", Some(AI_ICON), run_label, true, run_enabled, theme)
        .when(run_enabled, |el| el.on_click(emit(cx, cb, AiAction::RunRewrite)));

    let mut body = div()
        .flex()
        .flex_col()
        .gap_3()
        .child(caption(locale.pick("Prompt", "提示词"), theme))
        .child(chips)
        .when(custom, |el| el.child(ai.instruction_input.clone()))
        .child(footer().child(run));

    if let Some(status) =
        task_status("ai-rw-retry", &session.rewrite, AiAction::Retry, locale, theme, cx, cb)
    {
        body = body.child(status);
    }

    if let AiTask::Ready(job) = &session.rewrite {
        let diff = &job.result.diff;
        let empty_proposal = job.result.proposed.trim().is_empty();
        let can_apply = ready && !empty_proposal;
        let unchanged = job.result.original.trim() == job.result.proposed.trim();
        let orig_chars = job.result.original.chars().filter(|c| !c.is_whitespace()).count();
        let prop_chars = job.result.proposed.chars().filter(|c| !c.is_whitespace()).count();
        let is_whole_note = matches!(
            job.target,
            crate::ai_state::RewriteTarget::RichWhole
                | crate::ai_state::RewriteTarget::Markdown { range: None }
        );
        let is_shorten = session.selected_prompt_id.as_deref() == Some("shorten");
        let drastic_shrink = !empty_proposal
            && is_whole_note
            && !is_shorten
            && orig_chars >= 200
            && prop_chars.saturating_mul(5) < orig_chars;

        body = body
            .child(div().h(px(1.0)).bg(theme.divider))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(job.prompt_label.clone()),
                    )
                    .child(diff_counts(diff, theme)),
            )
            .when(empty_proposal, |el| {
                el.child(notice(
                    "icons/warning.svg",
                    locale.pick(
                        "AI returned empty content and cannot be applied.",
                        "AI 返回内容为空，无法应用。",
                    ),
                    theme.danger,
                    theme.danger_soft,
                ))
            })
            .when(!empty_proposal && job.result.truncated, |el| {
                el.child(notice(
                    "icons/warning.svg",
                    locale.pick(
                        "Output was truncated by the model's token limit. Clear or increase Max Tokens in Settings > AI, or use Insert Below.",
                        "输出受模型 Max Tokens 上限截断。请在 设置 > AI 中留空或调大 Max Tokens，或改用“插入到下方”。",
                    ),
                    theme.warning,
                    theme.warning_soft,
                ))
            })
            .when(!job.result.truncated && drastic_shrink, |el| {
                el.child(notice(
                    "icons/warning.svg",
                    locale.pick(
                        "AI output is much shorter than the original note (<20%). Review carefully before replacing.",
                        "AI 输出比原文大幅缩短（不足 20%），请仔细核对后再替换。",
                    ),
                    theme.warning,
                    theme.warning_soft,
                ))
            })
            .child(diff_view("ai-rw-diff", diff, 300.0, locale, theme))
            .when(unchanged, |el| {
                el.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(locale.pick("The AI proposal matches the original text.", "AI 建议与原文一致。")),
                )
            })
            .child(
                footer()
                    .child(
                        ai_button("ai-rw-reject", None, locale.pick("Reject", "放弃"), false, true, theme)
                            .on_click(emit(cx, cb, AiAction::Close)),
                    )
                    .child(
                        ai_button(
                            "ai-rw-below",
                            Some("icons/plus.svg"),
                            locale.pick("Insert Below", "插入到下方"),
                            false,
                            can_apply,
                            theme,
                        )
                        .when(can_apply, |el| {
                            el.on_click(emit(cx, cb, AiAction::ApplyRewrite(AiApplyMode::InsertBelow)))
                        }),
                    )
                    .child(
                        ai_button(
                            "ai-rw-accept",
                            Some("icons/check.svg"),
                            locale.pick("Accept", "接受替换"),
                            true,
                            can_apply,
                            theme,
                        )
                        .when(can_apply, |el| {
                            el.on_click(emit(cx, cb, AiAction::ApplyRewrite(AiApplyMode::Replace)))
                        }),
                    ),
            );
    }
    body
}
