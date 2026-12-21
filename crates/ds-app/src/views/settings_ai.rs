//! Settings > AI tab: provider profiles, API keys, local-only mode, language policy, privacy exclusions, and prompts (`#1`, `#10`).

use crate::ai_i18n::{AiText, ai_t};
use crate::ai_state::{AiAction, AiSettingsSection, AiTask, AiUiState};
use crate::i18n_ui::UiLocale;
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::ai_modals::{AI_ICON, ai_button, ai_chip, caption, emit, field, footer, notice};
use crate::views::settings::{
    SettingsAction, segment_pill, segmented_container, setting_card, setting_card_rows,
    setting_row_header, setting_section, setting_toggle_row,
};
use crate::views::settings_ai_bg::render_bg_inference_card;
use crate::views::widgets::{pill_badge, svg_icon};
use ds_ai::{AiPromptSummary, all_prompt_summaries_for_locale};
use ds_core::i18n::Locale;
use ds_types::{AiOutputLanguage, AiPromptScope, AiProviderKind, AiProviderProfile};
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

const SCOPES: [AiPromptScope; 4] = [
    AiPromptScope::Any,
    AiPromptScope::Selection,
    AiPromptScope::Note,
    AiPromptScope::MultiNote,
];

const QUICK_OUTPUT_LOCALES: [Locale; 8] = [
    Locale::En,
    Locale::ZhCn,
    Locale::ZhTw,
    Locale::Ja,
    Locale::Ko,
    Locale::De,
    Locale::Fr,
    Locale::Es,
];

const fn kind_label(kind: AiProviderKind) -> &'static str {
    match kind {
        AiProviderKind::OpenAiCompatible => "OpenAI-compatible",
        AiProviderKind::Anthropic => "Anthropic",
        AiProviderKind::Gemini => "Gemini",
        AiProviderKind::Ollama => "Ollama",
    }
}

const fn scope_label(scope: AiPromptScope, locale: Locale) -> &'static str {
    match scope {
        AiPromptScope::Any => ai_t(locale, AiText::ScopeAny),
        AiPromptScope::Selection => ai_t(locale, AiText::ScopeSelection),
        AiPromptScope::Note => ai_t(locale, AiText::ScopeNote),
        AiPromptScope::MultiNote => ai_t(locale, AiText::ScopeMultiNote),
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
    let cb = move |this: &mut T, a: AiAction, cx: &mut Context<T>| {
        on_action(this, SettingsAction::Ai(a), cx);
    };
    let locale = state.locale;
    let settings = &state.settings.ai;

    let section = ai.session.settings_section;
    let mut subtabs = segmented_container(theme);
    for (id, icon, label_key, target) in [
        ("ai-sub-all", None, AiText::SubtabAll, AiSettingsSection::All),
        ("ai-sub-bg", Some(AI_ICON), AiText::SubtabBgTasks, AiSettingsSection::BgTasks),
        (
            "ai-sub-general",
            Some("icons/shield.svg"),
            AiText::SubtabGeneralPrivacy,
            AiSettingsSection::LanguagePrivacy,
        ),
        (
            "ai-sub-providers",
            Some("icons/server.svg"),
            AiText::SubtabProviders,
            AiSettingsSection::Providers,
        ),
        (
            "ai-sub-prompts",
            Some("icons/type.svg"),
            AiText::SubtabPrompts,
            AiSettingsSection::Prompts,
        ),
    ] {
        subtabs = subtabs.child(
            segment_pill(id, icon, ai_t(locale, label_key), section == target, theme)
                .on_click(emit(cx, &cb, AiAction::SetSettingsSection(target))),
        );
    }

    let show_language_privacy = matches!(
        section,
        AiSettingsSection::All | AiSettingsSection::LanguagePrivacy
    );
    let show_bg = matches!(section, AiSettingsSection::All | AiSettingsSection::BgTasks);
    let show_providers = matches!(section, AiSettingsSection::All | AiSettingsSection::Providers);
    let show_prompts = matches!(section, AiSettingsSection::All | AiSettingsSection::Prompts);

    let mut root = div().flex().flex_col().gap_5().child(subtabs);
    if section == AiSettingsSection::BgTasks
        && let Err(block) = state.ai_readiness()
    {
        root = root.child(notice(
            "icons/warning.svg",
            block.message(locale),
            theme.warning,
            theme.warning_soft,
        ));
    }
    if show_language_privacy {
        let mut lang_modes = segmented_container(theme);
        let is_match = matches!(settings.output_language, AiOutputLanguage::MatchSource);
        let is_follow = matches!(settings.output_language, AiOutputLanguage::FollowAppLocale);
        let specific_code = settings.output_language.specific_code().map(ToOwned::to_owned);
        lang_modes = lang_modes
            .child(
                segment_pill(
                    "ai-lang-match",
                    None,
                    ai_t(locale, AiText::OutputLangMatchSource),
                    is_match,
                    theme,
                )
                .on_click(emit(cx, &cb, AiAction::SetOutputLanguage(AiOutputLanguage::MatchSource))),
            )
            .child(
                segment_pill(
                    "ai-lang-ui",
                    None,
                    ai_t(locale, AiText::OutputLangFollowUi),
                    is_follow,
                    theme,
                )
                .on_click(emit(
                    cx,
                    &cb,
                    AiAction::SetOutputLanguage(AiOutputLanguage::FollowAppLocale),
                )),
            );

        let mut quick_lang_chips = div().flex().flex_wrap().gap_1();
        for (i, loc) in QUICK_OUTPUT_LOCALES.into_iter().enumerate() {
            let active = specific_code
                .as_deref()
                .and_then(Locale::parse_exact)
                == Some(loc);
            quick_lang_chips = quick_lang_chips.child(
                ai_chip(("ai-out-loc", i), loc.native_name(), active, theme).on_click(emit(
                    cx,
                    &cb,
                    AiAction::SetOutputLanguage(AiOutputLanguage::specific(loc.bcp47())),
                )),
            );
        }

        let output_language_row = div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_2p5()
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
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(ai_t(locale, AiText::OutputLanguageTitle)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.muted)
                                    .child(ai_t(locale, AiText::OutputLanguageHint)),
                            ),
                    )
                    .when_some(specific_code.clone(), |el, code| {
                        el.child(pill_badge(
                            format!("{}: {code}", ai_t(locale, AiText::OutputLangSpecific)),
                            theme.primary,
                            theme.primary_soft,
                        ))
                    }),
            )
            .child(lang_modes)
            .child(quick_lang_chips)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(ai.output_lang_input.clone()))
                    .child(
                        ai_button(
                            "ai-lang-custom-apply",
                            Some("icons/globe.svg"),
                            ai_t(locale, AiText::ApplyCustomLanguage),
                            false,
                            true,
                            theme,
                        )
                        .on_click(emit(cx, &cb, AiAction::ApplyCustomOutputLanguage)),
                    ),
            )
            .into_any_element();

        let general = setting_card_rows(
            theme,
            vec![
                setting_toggle_row(
                    "ai-set-enabled",
                    AI_ICON,
                    ai_t(locale, AiText::AiMasterSwitch),
                    Some(ai_t(locale, AiText::SettingsAiSubtitle)),
                    settings.enabled,
                    theme,
                    emit(cx, &cb, AiAction::ToggleEnabled),
                )
                .into_any_element(),
                setting_toggle_row(
                    "ai-set-local",
                    "icons/shield.svg",
                    ai_t(locale, AiText::LocalOnlyMode),
                    Some(ai_t(locale, AiText::LocalOnlyHint)),
                    settings.local_only,
                    theme,
                    emit(cx, &cb, AiAction::ToggleLocalOnly),
                )
                .into_any_element(),
                output_language_row,
            ],
        );
        root = root.child(setting_section(
            AI_ICON,
            ai_t(locale, AiText::SettingsAiTitle),
            None,
            theme,
            general,
        ));
    }
    if show_bg {
        let bg_card = render_bg_inference_card(state, ai, theme, cx, &cb);
        root = root.child(bg_card);
    }
    if show_providers {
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
                    .child(ai_t(locale, AiText::NoProfilesYet))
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
                .child(caption(ai_t(locale, AiText::Add), theme))
                .child(add)
                .into_any_element(),
        );
        let mut providers = div().flex().flex_col().gap_3().child(setting_card_rows(theme, provider_rows));
        if ai.session.editing_profile_id.is_some() {
            providers = providers.child(profile_form(state, ai, theme, cx, &cb));
        }
        root = root.child(setting_section(
            "icons/server.svg",
            ai_t(locale, AiText::ProviderProfilesTitle),
            Some(SharedString::from(settings.profiles.len().to_string())),
            theme,
            providers,
        ));
    }
    if show_language_privacy {
        let exclusion_count = settings.excluded_notebook_ids.len() + settings.excluded_tags.len();
        let mut nb_chips = div().flex().flex_wrap().gap_1p5();
        for (i, nb) in state.notebooks.iter().filter(|n| !n.archive).enumerate() {
            let excluded = settings.excluded_notebook_ids.iter().any(|id| id == &nb.object_id);
            nb_chips = nb_chips.child(
                ai_chip(
                    ("ai-ex-nb", i),
                    state.notebook_display_title(nb),
                    excluded,
                    theme,
                )
                .when(excluded, |el| el.child(svg_icon("icons/lock.svg", 12.0, theme.warning)))
                .on_click(emit(cx, &cb, AiAction::ToggleExcludedNotebook(nb.object_id.clone()))),
            );
        }

        let mut tag_chips = div().flex().flex_wrap().gap_1p5();
        if settings.excluded_tags.is_empty() {
            tag_chips = tag_chips.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(ai_t(locale, AiText::NoExcludedTags)),
            );
        } else {
            for (i, tag) in settings.excluded_tags.iter().enumerate() {
                tag_chips = tag_chips.child(
                    ai_chip(("ai-ex-tag", i), format!("#{tag} ×"), true, theme)
                        .on_click(emit(cx, &cb, AiAction::RemoveExcludedTag(tag.clone()))),
                );
            }
        }

        let privacy_card = setting_card(theme)
            .p_4()
            .gap_3()
            .child(div().text_size(px(12.5)).text_color(theme.muted).child(ai_t(locale, AiText::PrivacyExclusionsHint)))
            .child(caption(ai_t(locale, AiText::ExcludedNotebooksLabel), theme))
            .child(nb_chips)
            .child(caption(ai_t(locale, AiText::ExcludedTagsLabel), theme))
            .child(tag_chips)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(ai.excluded_tag_input.clone()))
                    .child(
                        ai_button(
                            "ai-ex-tag-add",
                            Some("icons/plus.svg"),
                            ai_t(locale, AiText::Add),
                            false,
                            true,
                            theme,
                        )
                        .on_click(emit(cx, &cb, AiAction::AddExcludedTag)),
                    ),
            );
        root = root.child(setting_section(
            "icons/lock.svg",
            ai_t(locale, AiText::PrivacyExclusionsTitle),
            Some(SharedString::from(exclusion_count.to_string())),
            theme,
            privacy_card,
        ));
    }
    if show_prompts {
        let prompts = all_prompt_summaries_for_locale(settings, locale);
        let mut prompt_rows: Vec<AnyElement> = prompts
            .iter()
            .enumerate()
            .map(|(i, p)| prompt_row(i, p, locale, theme, cx, &cb))
            .collect();
        if settings.custom_prompts.is_empty() {
            prompt_rows.push(
                div()
                    .px_4()
                    .py_2p5()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(ai_t(locale, AiText::NoCustomPrompts))
                    .into_any_element(),
            );
        }
        prompt_rows.push(
            div()
                .px_3p5()
                .py_3()
                .child(
                    ai_button(
                        "ai-prompt-new",
                        Some("icons/plus.svg"),
                        ai_t(locale, AiText::NewPrompt),
                        false,
                        true,
                        theme,
                    )
                    .on_click(emit(cx, &cb, AiAction::NewPrompt)),
                )
                .into_any_element(),
        );
        let mut prompt_box = div().flex().flex_col().gap_3().child(setting_card_rows(theme, prompt_rows));
        if ai.session.editing_prompt_id.is_some() {
            prompt_box = prompt_box.child(prompt_form(state, ai, theme, cx, &cb));
        }
        root = root.child(setting_section(
            "icons/type.svg",
            ai_t(locale, AiText::CustomPromptsTitle),
            Some(SharedString::from(prompts.len().to_string())),
            theme,
            prompt_box,
        ));
    }
    root.into_any_element()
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
    let mut badges = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .child(pill_badge(kind_label(p.kind), theme.text_secondary, theme.control_bg));
    if active {
        badges = badges.child(pill_badge(
            ai_t(locale, AiText::ActiveBadge),
            theme.primary_fg,
            theme.primary,
        ));
    }
    if p.kind != AiProviderKind::Ollama || has_key {
        badges = badges.child(if has_key {
            pill_badge("API Key ✓", theme.success, theme.success_soft)
        } else {
            pill_badge(ai_t(locale, AiText::KeyMissingHint), theme.warning, theme.warning_soft)
        });
    }
    if p.local_only_compatible() {
        badges = badges.child(pill_badge(
            ai_t(locale, AiText::LoopbackBadge),
            theme.success,
            theme.success_soft,
        ));
    } else {
        badges = badges.child(pill_badge(
            ai_t(locale, AiText::RemoteBadge),
            theme.muted,
            theme.control_bg,
        ));
    }
    let mut actions = div().flex().flex_wrap().gap_1p5();
    if !active {
        actions = actions.child(
            ai_button(
                ("ai-prof-use", i),
                Some("icons/check.svg"),
                ai_t(locale, AiText::UseProfile),
                true,
                true,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SelectProfile(p.id.clone()))),
        );
    }
    actions = actions.child(
        ai_button(
            ("ai-prof-edit", i),
            Some("icons/sliders.svg"),
            ai_t(locale, AiText::Edit),
            false,
            true,
            theme,
        )
        .on_click(emit(cx, cb, AiAction::EditProfile(p.id.clone()))),
    );
    if has_key {
        actions = actions.child(
            ai_button(
                ("ai-prof-clear", i),
                Some("icons/eraser.svg"),
                ai_t(locale, AiText::ClearKey),
                false,
                true,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::ClearApiKey(p.id.clone()))),
        );
    }
    actions = actions.child(
        ai_button(
            ("ai-prof-del", i),
            Some("icons/trash.svg"),
            ai_t(locale, AiText::Delete),
            false,
            true,
            theme,
        )
        .text_color(theme.danger)
        .on_click(emit(cx, cb, AiAction::DeleteProfile(p.id.clone()))),
    );
    let temp_note = p
        .temperature
        .map(|t| format!(" · T={t:.1}"))
        .unwrap_or_default();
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
                .flex_wrap()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(p.name.clone()),
                )
                .child(badges),
        )
        .child(
            div()
                .truncate()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .font(crate::theme::mono_font())
                .child(format!("{} · {} · {}s{temp_note}", p.model, p.base_url, p.timeout_secs)),
        )
        .child(actions)
        .into_any_element()
}

fn profile_form<T: 'static, F>(
    state: &AppState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> Div
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let locale = state.locale;
    let session = &ai.session;
    let mut kinds = segmented_container(theme);
    for (i, kind) in KINDS.into_iter().enumerate() {
        kinds = kinds.child(
            segment_pill(
                ("ai-form-kind", i),
                None,
                kind_label(kind),
                session.profile_form_kind == kind,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetFormKind(kind))),
        );
    }
    let test_status = match &session.test_connection {
        AiTask::Idle => None,
        AiTask::Loading => Some(notice(
            "icons/sync.svg",
            ai_t(locale, AiText::TestingConnection),
            theme.primary,
            theme.primary_soft,
        )),
        AiTask::Ready(msg) => Some(notice(
            "icons/check.svg",
            msg.clone(),
            theme.success,
            theme.success_soft,
        )),
        AiTask::Failed(msg) => Some(notice(
            "icons/warning.svg",
            msg.clone(),
            theme.danger,
            theme.danger_soft,
        )),
    };
    let testing = session.test_connection.is_loading();
    setting_card(theme)
        .p_4()
        .gap_3()
        .child(setting_row_header(
            "icons/server.svg",
            ai_t(locale, AiText::EditProfileTitle),
            None,
            None,
            theme,
        ))
        .child(kinds)
        .child(field(ai_t(locale, AiText::ProfileNameLabel), &ai.profile_name_input, theme))
        .child(field(ai_t(locale, AiText::ProfileBaseUrlLabel), &ai.profile_url_input, theme))
        .child(field(ai_t(locale, AiText::ProfileModelLabel), &ai.profile_model_input, theme))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .child(div().flex_1().min_w(px(140.0)).child(field(
                    ai_t(locale, AiText::ProfileTempLabel),
                    &ai.profile_temp_input,
                    theme,
                )))
                .child(div().flex_1().min_w(px(160.0)).child(field(
                    ai_t(locale, AiText::ProfileMaxTokensLabel),
                    &ai.profile_max_tokens_input,
                    theme,
                )))
                .child(div().flex_1().min_w(px(120.0)).child(field(
                    ai_t(locale, AiText::ProfileTimeoutLabel),
                    &ai.profile_timeout_input,
                    theme,
                ))),
        )
        .child(field(ai_t(locale, AiText::ProfileApiKeyLabel), &ai.api_key_input, theme))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .child(ai_t(locale, AiText::KeyStoredInVault)),
        )
        .when_some(test_status, |el, s| el.child(s))
        .child(
            footer()
                .child(
                    ai_button(
                        "ai-form-test",
                        Some("icons/globe.svg"),
                        ai_t(locale, AiText::TestConnection),
                        false,
                        !testing,
                        theme,
                    )
                    .when(!testing, |b| b.on_click(emit(cx, cb, AiAction::TestConnection))),
                )
                .child(
                    ai_button(
                        "ai-form-cancel",
                        None,
                        ai_t(locale, AiText::Cancel),
                        false,
                        true,
                        theme,
                    )
                    .on_click(emit(cx, cb, AiAction::CancelProfileEdit)),
                )
                .child(
                    ai_button(
                        "ai-form-save",
                        Some("icons/check.svg"),
                        ai_t(locale, AiText::SaveProfile),
                        true,
                        true,
                        theme,
                    )
                    .on_click(emit(cx, cb, AiAction::SaveProfile)),
                ),
        )
}

fn prompt_row<T: 'static, F>(
    i: usize,
    p: &AiPromptSummary<'_>,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> AnyElement
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let badge = if p.builtin {
        pill_badge(
            ai_t(locale, AiText::BadgeBuiltin),
            theme.muted,
            theme.control_bg,
        )
    } else {
        pill_badge(
            ai_t(locale, AiText::BadgeCustom),
            theme.primary,
            theme.primary_soft,
        )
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
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(p.name.to_string()),
                        )
                        .child(badge)
                        .child(pill_badge(
                            scope_label(p.scope, locale),
                            theme.text_secondary,
                            theme.control_bg,
                        )),
                )
                .when(!p.description.trim().is_empty(), |el| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child(p.description.to_string()),
                    )
                }),
        );
    if p.builtin {
        row = row.child(
            ai_button(
                ("ai-prompt-dup", i),
                Some("icons/copy.svg"),
                ai_t(locale, AiText::DuplicateBuiltin),
                false,
                true,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::DuplicatePrompt(p.id.to_string()))),
        );
    } else {
        row = row
            .child(
                ai_button(
                    ("ai-prompt-edit", i),
                    None,
                    ai_t(locale, AiText::Edit),
                    false,
                    true,
                    theme,
                )
                .on_click(emit(cx, cb, AiAction::EditPrompt(p.id.to_string()))),
            )
            .child(
                ai_button(
                    ("ai-prompt-del", i),
                    None,
                    ai_t(locale, AiText::Delete),
                    false,
                    true,
                    theme,
                )
                .text_color(theme.danger)
                .on_click(emit(cx, cb, AiAction::DeletePrompt(p.id.to_string()))),
            );
    }
    row.into_any_element()
}

fn prompt_form<T: 'static, F>(
    state: &AppState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> Div
where
    F: Fn(&mut T, AiAction, &mut Context<T>) + Clone + 'static,
{
    let locale = state.locale;
    let mut scopes = segmented_container(theme);
    for (i, scope) in SCOPES.into_iter().enumerate() {
        scopes = scopes.child(
            segment_pill(
                ("ai-pform-scope", i),
                None,
                scope_label(scope, locale),
                ai.session.prompt_form_scope == scope,
                theme,
            )
            .on_click(emit(cx, cb, AiAction::SetPromptFormScope(scope))),
        );
    }
    setting_card(theme)
        .p_4()
        .gap_3()
        .child(setting_row_header(
            "icons/type.svg",
            ai_t(locale, AiText::EditPromptTitle),
            None,
            None,
            theme,
        ))
        .child(field(ai_t(locale, AiText::PromptNameLabel), &ai.prompt_name_input, theme))
        .child(field(ai_t(locale, AiText::PromptDescLabel), &ai.prompt_desc_input, theme))
        .child(div().flex().flex_col().gap_1().child(caption(ai_t(locale, AiText::PromptScopeLabel), theme)).child(scopes))
        .child(field(ai_t(locale, AiText::PromptSystemLabel), &ai.prompt_system_input, theme))
        .child(field(ai_t(locale, AiText::PromptTemplateLabel), &ai.prompt_template_input, theme))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .child(ai_t(locale, AiText::PromptVarsHint)),
        )
        .child(
            footer()
                .child(
                    ai_button(
                        "ai-pform-cancel",
                        None,
                        ai_t(locale, AiText::Cancel),
                        false,
                        true,
                        theme,
                    )
                    .on_click(emit(cx, cb, AiAction::CancelPromptEdit)),
                )
                .child(
                    ai_button(
                        "ai-pform-save",
                        Some("icons/check.svg"),
                        ai_t(locale, AiText::SavePrompt),
                        true,
                        true,
                        theme,
                    )
                    .on_click(emit(cx, cb, AiAction::SavePrompt)),
                ),
        )
}
