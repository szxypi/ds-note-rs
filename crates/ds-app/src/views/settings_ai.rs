//! Settings > AI tab: provider profiles, API keys, local-only mode, and custom prompts (`#1`, `#10`).

use crate::ai_state::{AiAction, AiTask, AiUiState};
use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::ai_modals::{AI_ICON, ai_button, caption, emit, field, footer, notice};
use crate::views::settings::{
    SettingsAction, segment_pill, segmented_container, setting_card, setting_card_rows,
    setting_row_header, setting_section, setting_toggle_row,
};
use crate::views::widgets::pill_badge;
use ds_types::{AiPromptTemplate, AiProviderKind, AiProviderProfile};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

const KINDS: [AiProviderKind; 4] = [
    AiProviderKind::OpenAiCompatible,
    AiProviderKind::Anthropic,
    AiProviderKind::Gemini,
    AiProviderKind::Ollama,
];

const fn kind_label(kind: AiProviderKind) -> &'static str {
    match kind {
        AiProviderKind::OpenAiCompatible => "OpenAI-compatible",
        AiProviderKind::Anthropic => "Anthropic",
        AiProviderKind::Gemini => "Gemini",
        AiProviderKind::Ollama => "Ollama",
    }
}

/// Renders the AI settings tab body; every control emits `SettingsAction::Ai(AiAction::..)`.
pub fn render_ai_settings_tab<T: 'static>(
    state: &AppState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, SettingsAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let cb = move |this: &mut T, a: AiAction, cx: &mut Context<T>| on_action(this, SettingsAction::Ai(a), cx);
    let locale = state.locale;
    let settings = &state.settings.ai;

    let general = setting_card_rows(
        theme,
        vec![
            setting_toggle_row(
                "ai-set-enabled",
                AI_ICON,
                locale.pick("Enable AI assistant", "启用 AI 助手"),
                Some(locale.pick(
                    "Encrypted notes are never sent to any AI provider.",
                    "加密笔记永远不会发送给任何 AI 服务。",
                )),
                settings.enabled,
                theme,
                emit(cx, &cb, AiAction::ToggleEnabled),
            )
            .into_any_element(),
            setting_toggle_row(
                "ai-set-local",
                "icons/shield.svg",
                locale.pick("Local-only mode", "仅本地模式"),
                Some(locale.pick(
                    "Only loopback endpoints (e.g. Ollama on 127.0.0.1) are allowed.",
                    "只允许本机回环地址（如 127.0.0.1 上的 Ollama）。",
                )),
                settings.local_only,
                theme,
                emit(cx, &cb, AiAction::ToggleLocalOnly),
            )
            .into_any_element(),
        ],
    );

    let mut provider_rows: Vec<AnyElement> = settings
        .profiles
        .iter()
        .enumerate()
        .map(|(i, p)| profile_row(i, p, state, ai, theme, cx, &cb))
        .collect();
    if provider_rows.is_empty() {
        provider_rows.push(
            div()
                .px_4()
                .py_3()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(locale.pick("No providers yet. Add one below.", "尚未添加 AI 服务，请在下方添加。"))
                .into_any_element(),
        );
    }
    let mut add = segmented_container(theme);
    for (i, kind) in KINDS.into_iter().enumerate() {
        add = add.child(
            segment_pill(("ai-add-kind", i), Some("icons/plus.svg"), kind_label(kind), false, theme)
                .on_click(emit(cx, &cb, AiAction::NewProfile(kind))),
        );
    }
    provider_rows.push(
        div()
            .px_3p5()
            .py_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(caption(locale.pick("Add provider", "添加服务"), theme))
            .child(add)
            .into_any_element(),
    );

    let mut providers = div().flex().flex_col().gap_3().child(setting_card_rows(theme, provider_rows));
    if ai.session.editing_profile_id.is_some() {
        providers = providers.child(profile_form(state, ai, theme, cx, &cb));
    }

    let prompts = ds_ai::all_prompts(settings);
    let mut prompt_rows: Vec<AnyElement> =
        prompts.iter().enumerate().map(|(i, p)| prompt_row(i, p, locale, theme, cx, &cb)).collect();
    prompt_rows.push(
        div()
            .px_3p5()
            .py_3()
            .child(
                ai_button("ai-prompt-new", Some("icons/plus.svg"), locale.pick("New prompt", "新建提示词"), false, true, theme)
                    .on_click(emit(cx, &cb, AiAction::NewPrompt)),
            )
            .into_any_element(),
    );
    let mut prompt_box = div().flex().flex_col().gap_3().child(setting_card_rows(theme, prompt_rows));
    if ai.session.editing_prompt_id.is_some() {
        prompt_box = prompt_box.child(prompt_form(state, ai, theme, cx, &cb));
    }

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(setting_section(AI_ICON, locale.pick("AI Assistant", "AI 助手"), None, theme, general))
        .child(setting_section(
            "icons/server.svg",
            locale.pick("Model providers", "模型服务"),
            Some(SharedString::from(settings.profiles.len().to_string())),
            theme,
            providers,
        ))
        .child(setting_section(
            "icons/type.svg",
            locale.pick("Prompt templates", "提示词模板"),
            Some(SharedString::from(prompts.len().to_string())),
            theme,
            prompt_box,
        ))
        .into_any_element()
}

fn profile_row<T: 'static, F>(
    i: usize,
    p: &AiProviderProfile,
    state: &AppState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> AnyElement
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let locale = state.locale;
    let active = state.settings.ai.active_profile_id.as_deref() == Some(p.id.as_str());
    let has_key = ai.session.key_status.get(&p.id).copied().unwrap_or(false);
    let mut badges = div().flex().flex_wrap().items_center().gap_1p5().child(pill_badge(kind_label(p.kind), theme.text_secondary, theme.control_bg));
    if active {
        badges = badges.child(pill_badge(locale.pick("Active", "当前"), theme.primary_fg, theme.primary));
    }
    if p.kind != AiProviderKind::Ollama || has_key {
        badges = badges.child(if has_key {
            pill_badge(locale.pick("Key ✓", "Key ✓"), theme.success, theme.success_soft)
        } else {
            pill_badge(locale.pick("No key", "无 Key"), theme.warning, theme.warning_soft)
        });
    }
    if p.local_only_compatible() {
        badges = badges.child(pill_badge(locale.pick("Local", "本地"), theme.success, theme.success_soft));
    }
    let mut actions = div().flex().flex_wrap().gap_1p5();
    if !active {
        actions = actions.child(
            ai_button(("ai-prof-use", i), Some("icons/check.svg"), locale.pick("Use", "使用"), true, true, theme)
                .on_click(emit(cx, cb, AiAction::SelectProfile(p.id.clone()))),
        );
    }
    actions = actions.child(
        ai_button(("ai-prof-edit", i), Some("icons/sliders.svg"), locale.pick("Edit", "编辑"), false, true, theme)
            .on_click(emit(cx, cb, AiAction::EditProfile(p.id.clone()))),
    );
    if has_key {
        actions = actions.child(
            ai_button(("ai-prof-clear", i), Some("icons/eraser.svg"), locale.pick("Clear key", "清除 Key"), false, true, theme)
                .on_click(emit(cx, cb, AiAction::ClearApiKey(p.id.clone()))),
        );
    }
    actions = actions.child(
        ai_button(("ai-prof-del", i), Some("icons/trash.svg"), locale.pick("Delete", "删除"), false, true, theme)
            .text_color(theme.danger)
            .on_click(emit(cx, cb, AiAction::DeleteProfile(p.id.clone()))),
    );
    div()
        .px_3p5()
        .py_3()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().min_w_0().truncate().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme.text).child(p.name.clone()))
                .child(badges),
        )
        .child(
            div()
                .truncate()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .font(crate::theme::mono_font())
                .child(format!("{} · {}", p.model, p.base_url)),
        )
        .child(actions)
        .into_any_element()
}

fn profile_form<T: 'static, F>(state: &AppState, ai: &AiUiState, theme: &DsTheme, cx: &Context<T>, cb: &F) -> Div
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let locale = state.locale;
    let session = &ai.session;
    let editing = session.editing_profile_id.as_deref().and_then(|id| state.settings.ai.find_profile(id)).is_some();
    let mut kinds = segmented_container(theme);
    for (i, kind) in KINDS.into_iter().enumerate() {
        kinds = kinds.child(
            segment_pill(("ai-form-kind", i), None, kind_label(kind), session.profile_form_kind == kind, theme)
                .on_click(emit(cx, cb, AiAction::SetFormKind(kind))),
        );
    }
    let test_status = match &session.test_connection {
        AiTask::Idle => None,
        AiTask::Loading => Some(notice("icons/sync.svg", locale.pick("Testing connection…", "正在测试连接…"), theme.primary, theme.primary_soft)),
        AiTask::Ready(msg) => Some(notice("icons/check.svg", msg.clone(), theme.success, theme.success_soft)),
        AiTask::Failed(msg) => Some(notice("icons/warning.svg", msg.clone(), theme.danger, theme.danger_soft)),
    };
    let testing = session.test_connection.is_loading();
    setting_card(theme)
        .p_4()
        .gap_3()
        .child(setting_row_header(
            "icons/server.svg",
            if editing { locale.pick("Edit provider", "编辑服务") } else { locale.pick("New provider", "新建服务") },
            None,
            None,
            theme,
        ))
        .child(kinds)
        .child(field(locale.pick("Name", "名称"), &ai.profile_name_input, theme))
        .child(field(locale.pick("Base URL", "服务地址"), &ai.profile_url_input, theme))
        .child(field(locale.pick("Model", "模型"), &ai.profile_model_input, theme))
        .child(field(locale.pick("Max tokens (optional)", "最大输出 Token（可选）"), &ai.profile_max_tokens_input, theme))
        .child(field(locale.pick("API key", "API Key"), &ai.api_key_input, theme))
        .child(div().text_size(px(12.0)).text_color(theme.muted).child(locale.pick(
            "Stored only in the OS credential vault. Leave blank to keep the current key.",
            "只保存在系统凭据库中。留空则保留当前 Key。",
        )))
        .when_some(test_status, |el, s| el.child(s))
        .child(
            footer()
                .child(
                    ai_button("ai-form-test", Some("icons/globe.svg"), locale.pick("Test", "测试连接"), false, !testing, theme)
                        .when(!testing, |b| b.on_click(emit(cx, cb, AiAction::TestConnection))),
                )
                .child(
                    ai_button("ai-form-cancel", None, locale.pick("Cancel", "取消"), false, true, theme)
                        .on_click(emit(cx, cb, AiAction::CancelProfileEdit)),
                )
                .child(
                    ai_button("ai-form-save", Some("icons/check.svg"), locale.pick("Save", "保存"), true, true, theme)
                        .on_click(emit(cx, cb, AiAction::SaveProfile)),
                ),
        )
}

fn prompt_row<T: 'static, F>(i: usize, p: &AiPromptTemplate, locale: UiLocale, theme: &DsTheme, cx: &Context<T>, cb: &F) -> AnyElement
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let badge = if p.builtin {
        pill_badge(locale.pick("Built-in", "内置"), theme.muted, theme.control_bg)
    } else {
        pill_badge(locale.pick("Custom", "自定义"), theme.primary, theme.primary_soft)
    };
    let mut row = div()
        .px_3p5()
        .py_2p5()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().min_w_0().truncate().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(theme.text).child(p.name.clone()))
                        .child(badge),
                )
                .when(!p.description.trim().is_empty(), |el| {
                    el.child(div().truncate().text_size(px(12.0)).text_color(theme.muted).child(p.description.clone()))
                }),
        );
    if !p.builtin {
        row = row
            .child(
                ai_button(("ai-prompt-edit", i), None, locale.pick("Edit", "编辑"), false, true, theme)
                    .on_click(emit(cx, cb, AiAction::EditPrompt(p.id.clone()))),
            )
            .child(
                ai_button(("ai-prompt-del", i), None, locale.pick("Delete", "删除"), false, true, theme)
                    .text_color(theme.danger)
                    .on_click(emit(cx, cb, AiAction::DeletePrompt(p.id.clone()))),
            );
    }
    row.into_any_element()
}

fn prompt_form<T: 'static, F>(state: &AppState, ai: &AiUiState, theme: &DsTheme, cx: &Context<T>, cb: &F) -> Div
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let locale = state.locale;
    let editing = ai
        .session
        .editing_prompt_id
        .as_deref()
        .is_some_and(|id| state.settings.ai.custom_prompts.iter().any(|p| p.id == id));
    setting_card(theme)
        .p_4()
        .gap_3()
        .child(setting_row_header(
            "icons/type.svg",
            if editing { locale.pick("Edit prompt", "编辑提示词") } else { locale.pick("New prompt", "新建提示词") },
            None,
            None,
            theme,
        ))
        .child(field(locale.pick("Name", "名称"), &ai.prompt_name_input, theme))
        .child(field(locale.pick("System prompt", "系统提示词"), &ai.prompt_system_input, theme))
        .child(field(locale.pick("User template", "用户模板"), &ai.prompt_template_input, theme))
        .child(
            div().text_size(px(12.0)).text_color(theme.muted).child(format!(
                "{} {{{{content}}}} {{{{title}}}} {{{{selection}}}} {{{{notes}}}}",
                locale.pick("Placeholders:", "可用占位符："),
            )),
        )
        .child(
            footer()
                .child(
                    ai_button("ai-pform-cancel", None, locale.pick("Cancel", "取消"), false, true, theme)
                        .on_click(emit(cx, cb, AiAction::CancelPromptEdit)),
                )
                .child(
                    ai_button("ai-pform-save", Some("icons/check.svg"), locale.pick("Save", "保存"), true, true, theme)
                        .on_click(emit(cx, cb, AiAction::SavePrompt)),
                ),
        )
}
