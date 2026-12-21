//! AI workflow modal dispatcher (scrim + card) for `ActiveModal::Ai` and shared AI view primitives.

use crate::ai_i18n::{AiText, ai_t, ai_t_omitted_diff_lines};
use crate::ai_state::{AiAction, AiModalKind, AiTask, AiUiState};
use crate::i18n_ui::UiLocale;
use crate::state::AppState;
use crate::text_input::TextInput;
use crate::theme::DsTheme;
use crate::views::ai_batch_modal::render_batch_modal_body;
use crate::views::ai_diff_modal::{render_rewrite_body, render_translate_body};
use crate::views::ai_workflow_modals::{
    render_auto_tag_body, render_extract_todos_body, render_smart_query_body,
    render_synthesize_body, render_title_summary_body,
};
use crate::views::widgets::{close_icon_button, pill_badge, svg_icon};
use ds_ai::{TextDiffKind, TextDiffLine, TextDiffSummary};
use ds_core::i18n::Locale;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};

/// Embedded sparkles icon used for AI entry points.
pub(crate) const AI_ICON: &str = "icons/sparkles.svg";

/// Renders the modal for `kind` inside a dismissable scrim; scrim click emits [`AiAction::Close`].
pub fn render_ai_modal<T: 'static>(
    kind: &AiModalKind,
    state: &AppState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let editor_modal = !matches!(
        kind,
        AiModalKind::Synthesize(_) | AiModalKind::SmartQuery | AiModalKind::BatchProcess(_)
    );
    let (id, width, title) = match kind {
        AiModalKind::Rewrite => ("ai-rewrite-card", 680.0, ai_t(locale, AiText::ModalRewriteTitle)),
        AiModalKind::Translate => ("ai-translate-card", 720.0, ai_t(locale, AiText::ModalTranslateTitle)),
        AiModalKind::TitleSummary => ("ai-summary-card", 560.0, ai_t(locale, AiText::ModalTitleSummaryTitle)),
        AiModalKind::ExtractTodos => ("ai-todos-card", 600.0, ai_t(locale, AiText::ModalExtractTodosTitle)),
        AiModalKind::AutoTag => ("ai-tags-card", 560.0, ai_t(locale, AiText::ModalAutoTagTitle)),
        AiModalKind::Synthesize(_) => ("ai-synth-card", 640.0, ai_t(locale, AiText::ModalSynthesizeTitle)),
        AiModalKind::SmartQuery => ("ai-smart-card", 620.0, ai_t(locale, AiText::ModalSmartQueryTitle)),
        AiModalKind::BatchProcess(_) => ("ai-batch-card", 620.0, ai_t(locale, AiText::BatchModalTitle)),
    };
    let require_editable = matches!(kind, AiModalKind::Rewrite);
    let blocked = state
        .ai_readiness()
        .err()
        .or_else(|| editor_modal.then(|| state.ai_note_guard(require_editable).err()).flatten())
        .map(|b| b.message(locale));
    let body = match kind {
        AiModalKind::Rewrite => render_rewrite_body(state, ai, theme, cx, &on_action),
        AiModalKind::Translate => render_translate_body(state, ai, theme, cx, &on_action),
        AiModalKind::TitleSummary => render_title_summary_body(state, ai, theme, cx, &on_action),
        AiModalKind::ExtractTodos => render_extract_todos_body(state, ai, theme, cx, &on_action),
        AiModalKind::AutoTag => render_auto_tag_body(state, ai, theme, cx, &on_action),
        AiModalKind::Synthesize(ids) => {
            render_synthesize_body(ids, state, ai, theme, cx, &on_action)
        }
        AiModalKind::SmartQuery => render_smart_query_body(state, ai, theme, cx, &on_action),
        AiModalKind::BatchProcess(scope) => {
            render_batch_modal_body(scope, state, ai, theme, cx, &on_action)
        }
    };
    let card = ai_card_shell(id, width, title, theme, cx, &on_action)
        .when_some(blocked, |el, msg| {
            el.child(notice("icons/shield.svg", msg, theme.warning, theme.warning_soft))
        })
        .child(body);

    let on_scrim = on_action;
    div()
        .id("ai-modal-scrim")
        .occlude()
        .absolute()
        .inset_0()
        .p_4()
        .bg(theme.modal_scrim)
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| on_scrim(this, AiAction::Close, cx)))
        .child(card)
        .into_any_element()
}

/// Builds a click listener that forwards `action` to the shared AI callback.
pub(crate) fn emit<T: 'static, F>(
    cx: &Context<T>,
    cb: &F,
    action: AiAction,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let cb = cb.clone();
    cx.listener(move |this, _: &ClickEvent, _, cx| cb(this, action.clone(), cx))
}

/// Renders the AI modal card with a sparkles title row and a close button emitting [`AiAction::Close`].
pub(crate) fn ai_card_shell<T: 'static, F>(
    id: &'static str,
    width: f32,
    title: &str,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> Stateful<Div>
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    div()
        .id(id)
        .occlude()
        .w(px(width))
        .max_w_full()
        .max_h_full()
        .overflow_y_scroll()
        .p_5()
        .rounded(px(12.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(
            div()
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
                        .child(svg_icon(AI_ICON, 17.0, theme.primary))
                        .child(
                            div()
                                .text_size(px(17.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text)
                                .truncate()
                                .child(title.to_owned()),
                        ),
                )
                .child(close_icon_button("ai-x-close", theme, emit(cx, cb, AiAction::Close))),
        )
}

/// Renders an action button; disabled buttons are dimmed and the caller attaches no click handler.
pub(crate) fn ai_button(
    id: impl Into<ElementId>,
    icon: Option<&'static str>,
    label: impl Into<SharedString>,
    primary: bool,
    enabled: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let (bg, fg, hover) = if primary {
        (theme.primary, theme.primary_fg, theme.primary_hover)
    } else {
        (theme.control_bg, theme.text, theme.control_hover_bg)
    };
    div()
        .id(id)
        .h(px(32.0))
        .px_3()
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .flex_none()
        .text_size(px(13.5))
        .font_weight(FontWeight::MEDIUM)
        .bg(bg)
        .text_color(fg)
        .when(!primary, |el| el.border_1().border_color(theme.border))
        .when(enabled, |el| el.cursor_pointer().hover(move |s| s.bg(hover)))
        .when(!enabled, |el| el.opacity(0.45).cursor_default())
        .when_some(icon, |el, path| el.child(svg_icon(path, 14.0, fg)))
        .child(label.into())
}

/// Renders a selectable chip.
pub(crate) fn ai_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let hover = theme.control_hover_bg;
    div()
        .id(id)
        .h(px(28.0))
        .px_2p5()
        .rounded_full()
        .flex()
        .items_center()
        .gap_1()
        .flex_none()
        .cursor_pointer()
        .text_size(px(12.5))
        .border_1()
        .when(selected, |el| {
            el.bg(theme.primary_soft)
                .border_color(theme.primary_border)
                .text_color(theme.primary)
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!selected, |el| {
            el.bg(theme.control_bg)
                .border_color(theme.border)
                .text_color(theme.text_secondary)
                .font_weight(FontWeight::MEDIUM)
                .hover(move |s| s.bg(hover))
        })
        .child(label.into())
}

/// Renders a tinted notice banner with a leading icon.
pub(crate) fn notice(icon: &'static str, text: impl Into<SharedString>, fg: Hsla, bg: Hsla) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(bg)
        .flex()
        .items_start()
        .gap_2()
        .child(div().pt(px(2.0)).child(svg_icon(icon, 14.0, fg)))
        .child(div().flex_1().min_w_0().text_size(px(13.0)).text_color(fg).child(text.into()))
}

/// Renders a small uppercase-style section caption.
pub(crate) fn caption(text: impl Into<SharedString>, theme: &DsTheme) -> Div {
    div()
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted)
        .child(text.into())
}

/// Renders a labeled text input field.
pub(crate) fn field(label: impl Into<SharedString>, input: &Entity<TextInput>, theme: &DsTheme) -> Div {
    div().flex().flex_col().gap_1().child(caption(label, theme)).child(input.clone())
}

/// Renders a right-aligned wrapping button row.
pub(crate) fn footer() -> Div {
    div().flex().items_center().justify_end().flex_wrap().gap_2()
}

/// Renders the loading row or the failure banner with a retry button for `task`.
pub(crate) fn task_status<T: 'static, X, F>(
    id: &'static str,
    task: &AiTask<X>,
    retry: AiAction,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> Option<Div>
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    match task {
        AiTask::Loading => Some(notice(
            "icons/sync.svg",
            ai_t(locale, AiText::Generating),
            theme.primary,
            theme.primary_soft,
        )),
        AiTask::Failed(msg) => Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(notice("icons/warning.svg", msg.clone(), theme.danger, theme.danger_soft))
                .child(footer().child(
                    ai_button(id, Some("icons/redo.svg"), ai_t(locale, AiText::Retry), false, true, theme)
                        .on_click(emit(cx, cb, retry)),
                )),
        ),
        AiTask::Idle | AiTask::Ready(_) => None,
    }
}

/// Renders the 21 built-in locale chips followed by a custom-language toggle chip.
#[allow(clippy::too_many_arguments)]
pub(crate) fn target_language_chips<T: 'static, F>(
    id_prefix: &'static str,
    custom_id: &'static str,
    selected_target: Locale,
    use_custom: bool,
    ui_locale: UiLocale,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
    on_select: impl Fn(Locale) -> AiAction,
    on_custom: AiAction,
) -> Div
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let mut lang_chips = div().flex().flex_wrap().gap_1();
    for (i, target_loc) in Locale::all().iter().enumerate() {
        let selected = !use_custom && selected_target == *target_loc;
        lang_chips = lang_chips.child(
            ai_chip((id_prefix, i), target_loc.native_name(), selected, theme)
                .on_click(emit(cx, cb, on_select(*target_loc))),
        );
    }
    lang_chips.child(
        ai_chip(
            custom_id,
            ai_t(ui_locale, AiText::OutputLangSpecific),
            use_custom,
            theme,
        )
        .on_click(emit(cx, cb, on_custom)),
    )
}

/// Renders `+added` / `−removed` count pills from a precomputed [`TextDiffSummary`].
pub(crate) fn diff_counts_from_summary(sum: TextDiffSummary, theme: &DsTheme) -> Div {
    div()
        .flex()
        .gap_1p5()
        .child(pill_badge(format!("+{}", sum.added), theme.success, theme.success_soft))
        .child(pill_badge(format!("−{}", sum.removed), theme.danger, theme.danger_soft))
}

/// Renders `+added` / `−removed` count pills for a line diff.
pub(crate) fn diff_counts(lines: &[TextDiffLine], theme: &DsTheme) -> Div {
    diff_counts_from_summary(ds_ai::summarize_diff(lines), theme)
}

const MAX_DIFF_PREVIEW_LINES: usize = 400;

/// Renders a scrollable line diff (Equal muted, Removed danger, Added success), capped for large notes.
pub(crate) fn diff_view(
    id: impl Into<ElementId>,
    lines: &[TextDiffLine],
    max_h: f32,
    locale: UiLocale,
    theme: &DsTheme,
) -> Stateful<Div> {
    let mut rows = div()
        .id(id)
        .max_h(px(max_h))
        .overflow_y_scroll()
        .rounded(px(8.0))
        .bg(theme.control_bg)
        .border_1()
        .border_color(theme.border)
        .p_2()
        .flex()
        .flex_col()
        .gap_0p5()
        .font(crate::theme::mono_font());
    if lines.is_empty() {
        return rows.child(div().text_size(px(12.5)).text_color(theme.muted).child("—"));
    }
    for line in lines.iter().take(MAX_DIFF_PREVIEW_LINES) {
        let (mark, bg, fg) = match line.kind {
            TextDiffKind::Equal => (" ", gpui::transparent_black(), theme.muted),
            TextDiffKind::Removed => ("−", theme.danger_soft, theme.danger),
            TextDiffKind::Added => ("+", theme.success_soft, theme.success),
        };
        let text = if line.text.is_empty() { " ".to_owned() } else { line.text.clone() };
        rows = rows.child(
            div()
                .px_2()
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(bg)
                .flex()
                .items_start()
                .gap_2()
                .text_size(px(12.5))
                .child(div().w(px(12.0)).flex_none().font_weight(FontWeight::BOLD).text_color(fg).child(mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(if line.kind == TextDiffKind::Equal { theme.text_secondary } else { theme.text })
                        .child(text),
                ),
        );
    }
    if lines.len() > MAX_DIFF_PREVIEW_LINES {
        let omitted = lines.len() - MAX_DIFF_PREVIEW_LINES;
        let msg = ai_t_omitted_diff_lines(locale, omitted);
        rows = rows.child(
            div()
                .px_2()
                .pt_1()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .child(msg),
        );
    }
    rows
}
