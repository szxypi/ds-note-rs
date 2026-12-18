//! AI action dispatcher, async provider runner, privacy gate, and AI settings handlers for [`DsNoteShell`].

use crate::ai_ops::{AiBlock, ai_error_text};
use crate::ai_state::{AiAction, AiModalKind, AiTask};
use crate::i18n_ui::UiLocaleExt;
use crate::state::{ActiveModal, SettingsTab};
use crate::views::shell::DsNoteShell;
use ds_ai::{AiClient, AiError};
use ds_types::{AiPromptScope, AiPromptTemplate, AiProviderKind, AiProviderProfile};
use gpui::{Context, WeakEntity};
use std::future::Future;

/// Maps a delivered result into an [`AiTask`].
pub(crate) fn to_task<T>(res: Result<T, String>) -> AiTask<T> {
    match res {
        Ok(v) => AiTask::Ready(v),
        Err(e) => AiTask::Failed(e),
    }
}

impl DsNoteShell {
    fn ai_client(&self) -> Result<AiClient, AiError> {
        AiClient::from_settings(&self.state.settings.ai, Some(self.state.vault_store.as_ref()))
    }

    /// Runs `job` with the active provider client on the shared tokio runtime and hands the
    /// localized result to `deliver` on the UI thread; superseded requests are dropped.
    pub(crate) fn spawn_ai<R, Fut>(
        &mut self,
        cx: &mut Context<Self>,
        job: impl FnOnce(AiClient) -> Fut + Send + 'static,
        deliver: impl FnOnce(&mut Self, Result<R, String>, &mut Context<Self>) + 'static,
    ) where
        R: Send + 'static,
        Fut: Future<Output = Result<R, AiError>> + Send + 'static,
    {
        let client = self.ai_client();
        self.spawn_ai_with(client, cx, job, deliver);
    }

    fn spawn_ai_with<R, Fut>(
        &mut self,
        client: Result<AiClient, AiError>,
        cx: &mut Context<Self>,
        job: impl FnOnce(AiClient) -> Fut + Send + 'static,
        deliver: impl FnOnce(&mut Self, Result<R, String>, &mut Context<Self>) + 'static,
    ) where
        R: Send + 'static,
        Fut: Future<Output = Result<R, AiError>> + Send + 'static,
    {
        let seq = self.ai_ui.session.next_seq();
        let client = match client {
            Ok(c) => c,
            Err(err) => {
                let msg = ai_error_text(&err, self.state.locale);
                deliver(self, Err(msg), cx);
                cx.notify();
                return;
            }
        };
        let rt = self.state.tokio_rt.clone();
        let bg = cx.background_executor().spawn(async move { rt.block_on(job(client)) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |shell, cx| {
                if shell.ai_ui.session.seq != seq {
                    return;
                }
                let mapped = res.map_err(|e| ai_error_text(&e, shell.state.locale));
                deliver(shell, mapped, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Checks AI readiness and (optionally) the active-note privacy guard; shows a notice on refusal.
    pub(crate) fn ai_gate(&mut self, need_note: bool, editable: bool, cx: &mut Context<Self>) -> bool {
        let res = self.state.ai_readiness().and_then(|()| {
            if need_note { self.state.ai_note_guard(editable).map(|_| ()) } else { Ok(()) }
        });
        match res {
            Ok(()) => true,
            Err(block) => {
                if matches!(block, AiBlock::Disabled | AiBlock::NoProfile) {
                    self.ai_refresh_key_status();
                    self.state.active_modal = Some(ActiveModal::Settings(SettingsTab::Ai));
                }
                self.show_toast(block.message(self.state.locale), true, cx);
                false
            }
        }
    }

    /// Re-reads which provider profiles have a stored API key (presence only, never the value).
    pub(crate) fn ai_refresh_key_status(&mut self) {
        let vault = self.state.vault_store.clone();
        self.ai_ui.session.key_status = self
            .state
            .settings
            .ai
            .profiles
            .iter()
            .map(|p| (p.id.clone(), ds_ai::has_api_key(vault.as_ref(), &p.id).unwrap_or(false)))
            .collect();
    }

    pub(crate) fn ai_open_modal(&mut self, kind: AiModalKind, cx: &mut Context<Self>) {
        self.editor_ui.menu = None;
        self.ai_ui.session.reset_workflows();
        self.ai_ui.instruction_input.update(cx, |inp, cx| inp.clear(cx));
        self.state.active_modal = Some(ActiveModal::Ai(kind));
        cx.notify();
    }

    pub(crate) fn handle_ai_action(&mut self, action: AiAction, cx: &mut Context<Self>) {
        match action {
            AiAction::ToggleEnabled => self.state.ai_update_settings(|ai| ai.enabled = !ai.enabled),
            AiAction::ToggleLocalOnly => self.state.ai_update_settings(|ai| ai.local_only = !ai.local_only),
            AiAction::SelectProfile(id) => self.state.ai_update_settings(|ai| ai.active_profile_id = Some(id)),
            AiAction::NewProfile(kind) => {
                let id = format!("{}-{}", kind.as_str(), chrono::Utc::now().timestamp_millis());
                let name = format!("{kind}");
                self.ai_begin_profile_edit(AiProviderProfile::default_for_kind(id, name, kind), cx);
            }
            AiAction::EditProfile(id) => {
                if let Some(p) = self.state.settings.ai.find_profile(&id).cloned() {
                    self.ai_begin_profile_edit(p, cx);
                }
            }
            AiAction::SetFormKind(kind) => self.ai_set_form_kind(kind, cx),
            AiAction::SaveProfile => self.ai_save_profile(cx),
            AiAction::CancelProfileEdit => {
                self.ai_ui.session.editing_profile_id = None;
                self.ai_ui.session.test_connection = AiTask::Idle;
                self.ai_ui.api_key_input.update(cx, |inp, cx| inp.clear(cx));
            }
            AiAction::DeleteProfile(id) => {
                let _ = ds_ai::clear_api_key(self.state.vault_store.as_ref(), &id);
                self.state.ai_update_settings(|ai| {
                    ai.remove_profile(&id);
                });
                if self.ai_ui.session.editing_profile_id.as_deref() == Some(id.as_str()) {
                    self.ai_ui.session.editing_profile_id = None;
                }
                self.ai_refresh_key_status();
            }
            AiAction::ClearApiKey(id) => {
                let _ = ds_ai::clear_api_key(self.state.vault_store.as_ref(), &id);
                self.ai_refresh_key_status();
                self.show_toast(self.state.locale.pick("API key removed", "已移除 API Key"), false, cx);
            }
            AiAction::TestConnection => self.ai_test_connection(cx),
            AiAction::NewPrompt => {
                let id = format!("custom-{}", chrono::Utc::now().timestamp_millis());
                self.ai_begin_prompt_edit(id, "", "", "", cx);
            }
            AiAction::EditPrompt(id) => {
                if let Some(p) = ds_ai::find_prompt(&self.state.settings.ai, &id) {
                    self.ai_begin_prompt_edit(p.id, &p.name, &p.system_prompt, &p.user_template, cx);
                }
            }
            AiAction::SavePrompt => self.ai_save_prompt(cx),
            AiAction::CancelPromptEdit => self.ai_ui.session.editing_prompt_id = None,
            AiAction::DeletePrompt(id) => {
                self.state.ai_update_settings(|ai| {
                    ai.remove_custom_prompt(&id);
                });
                if self.ai_ui.session.selected_prompt_id.as_deref() == Some(id.as_str()) {
                    self.ai_ui.session.selected_prompt_id = None;
                }
            }
            AiAction::SelectPrompt(id) => self.ai_ui.session.selected_prompt_id = id,
            AiAction::ToggleTodo(idx) => self.ai_ui.session.toggle_todo(idx),
            AiAction::ToggleTag(tag) => self.ai_ui.session.toggle_tag(&tag),
            AiAction::DismissConflictMerge => {
                self.ai_ui.session.conflict = AiTask::Idle;
                self.ai_ui.session.conflict_note_id = None;
            }
            AiAction::Close => {
                if matches!(self.state.active_modal, Some(ActiveModal::Ai(_))) {
                    self.state.active_modal = None;
                }
            }
            other => self.handle_ai_flow_action(other, cx),
        }
        cx.notify();
    }

    fn ai_begin_profile_edit(&mut self, profile: AiProviderProfile, cx: &mut Context<Self>) {
        self.ai_ui.session.editing_profile_id = Some(profile.id.clone());
        self.ai_ui.session.profile_form_kind = profile.kind;
        self.ai_ui.session.test_connection = AiTask::Idle;
        self.ai_ui.profile_name_input.update(cx, |inp, cx| inp.set_text(profile.name, cx));
        self.ai_ui.profile_url_input.update(cx, |inp, cx| inp.set_text(profile.base_url, cx));
        self.ai_ui.profile_model_input.update(cx, |inp, cx| inp.set_text(profile.model, cx));
        let max_toks = profile.max_tokens.map(|v| v.to_string()).unwrap_or_default();
        self.ai_ui.profile_max_tokens_input.update(cx, |inp, cx| inp.set_text(max_toks, cx));
        self.ai_ui.api_key_input.update(cx, |inp, cx| inp.clear(cx));
    }

    fn ai_set_form_kind(&mut self, kind: AiProviderKind, cx: &mut Context<Self>) {
        let prev = self.ai_ui.session.profile_form_kind;
        self.ai_ui.session.profile_form_kind = kind;
        let url = self.ai_ui.profile_url_input.read(cx).text.trim().to_owned();
        if url.is_empty() || url == prev.default_base_url() {
            self.ai_ui.profile_url_input.update(cx, |inp, cx| inp.set_text(kind.default_base_url(), cx));
        }
        let model = self.ai_ui.profile_model_input.read(cx).text.trim().to_owned();
        if model.is_empty() || model == prev.default_model() {
            self.ai_ui.profile_model_input.update(cx, |inp, cx| inp.set_text(kind.default_model(), cx));
        }
    }

    fn ai_parse_max_tokens(&self, cx: &Context<Self>) -> Result<Option<u32>, String> {
        let raw = self.ai_ui.profile_max_tokens_input.read(cx).text.trim().to_owned();
        if raw.is_empty() {
            return Ok(None);
        }
        match raw.parse::<u32>() {
            Ok(v) if v > 0 => Ok(Some(v)),
            _ => Err(self
                .state
                .locale
                .pick(
                    "Max tokens must be a positive integer (or blank for model default).",
                    "最大输出 Token 必须是正整数（或留空使用模型默认）。",
                )
                .to_owned()),
        }
    }

    fn ai_form_profile(&self, cx: &Context<Self>) -> Option<AiProviderProfile> {
        let id = self.ai_ui.session.editing_profile_id.clone()?;
        let kind = self.ai_ui.session.profile_form_kind;
        let mut profile = self
            .state
            .settings
            .ai
            .find_profile(&id)
            .cloned()
            .unwrap_or_else(|| AiProviderProfile::default_for_kind(id.clone(), id.clone(), kind));
        profile.kind = kind;
        profile.name = self.ai_ui.profile_name_input.read(cx).text.trim().to_owned();
        profile.base_url = self.ai_ui.profile_url_input.read(cx).text.trim().to_owned();
        profile.model = self.ai_ui.profile_model_input.read(cx).text.trim().to_owned();
        if let Ok(max_tokens) = self.ai_parse_max_tokens(cx) {
            profile.max_tokens = max_tokens;
        }
        profile.sanitize();
        Some(profile)
    }

    fn ai_save_profile(&mut self, cx: &mut Context<Self>) {
        if let Err(msg) = self.ai_parse_max_tokens(cx) {
            self.ai_ui.session.test_connection = AiTask::Failed(msg);
            return;
        }
        let Some(profile) = self.ai_form_profile(cx) else {
            return;
        };
        let locale = self.state.locale;
        if let Err(err) = ds_ai::validate_endpoint_url(&profile.base_url, self.state.settings.ai.local_only) {
            self.ai_ui.session.test_connection = AiTask::Failed(ai_error_text(&err, locale));
            return;
        }
        let key = zeroize::Zeroizing::new(self.ai_ui.api_key_input.read(cx).text.trim().to_owned());
        if !key.is_empty()
            && let Err(err) = ds_ai::save_api_key(self.state.vault_store.as_ref(), &profile.id, &key)
        {
            self.ai_ui.session.test_connection = AiTask::Failed(ai_error_text(&err, locale));
            return;
        }
        self.state.ai_update_settings(|ai| ai.upsert_profile(profile, true));
        self.ai_ui.api_key_input.update(cx, |inp, cx| inp.clear(cx));
        self.ai_ui.session.editing_profile_id = None;
        self.ai_refresh_key_status();
        self.show_toast(locale.pick("AI provider saved", "AI 服务已保存"), false, cx);
    }

    fn ai_test_connection(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.ai_form_profile(cx).or_else(|| self.state.settings.ai.active_profile().cloned()) else {
            self.ai_ui.session.test_connection = AiTask::Failed(AiBlock::NoProfile.message(self.state.locale));
            return;
        };
        let local_only = self.state.settings.ai.local_only;
        let typed = self.ai_ui.api_key_input.read(cx).text.trim().to_owned();
        let client = if typed.is_empty() {
            AiClient::from_profile_with_vault(profile, local_only, Some(self.state.vault_store.as_ref()))
        } else {
            AiClient::new(profile, Some(typed), local_only)
        };
        self.ai_ui.session.test_connection = AiTask::Loading;
        self.spawn_ai_with(
            client,
            cx,
            |client| async move { client.test_connection().await },
            |shell, res, _| {
                shell.ai_ui.session.test_connection = to_task(res.map(|r| {
                    format!("OK · {} · {} ms · {}", r.model, r.latency_ms, r.reply_preview)
                }));
            },
        );
    }

    fn ai_begin_prompt_edit(&mut self, id: String, name: &str, system: &str, template: &str, cx: &mut Context<Self>) {
        self.ai_ui.session.editing_prompt_id = Some(id);
        let (n, s, t) = (name.to_owned(), system.to_owned(), template.to_owned());
        self.ai_ui.prompt_name_input.update(cx, |inp, cx| inp.set_text(n, cx));
        self.ai_ui.prompt_system_input.update(cx, |inp, cx| inp.set_text(s, cx));
        self.ai_ui.prompt_template_input.update(cx, |inp, cx| inp.set_text(t, cx));
    }

    fn ai_save_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.ai_ui.session.editing_prompt_id.clone() else {
            return;
        };
        let template = self.ai_ui.prompt_template_input.read(cx).text.trim().to_owned();
        if template.is_empty() {
            self.show_toast(self.state.locale.pick("Prompt template is empty", "提示词模板不能为空"), true, cx);
            return;
        }
        let existing = ds_ai::find_prompt(&self.state.settings.ai, &id);
        let prompt = AiPromptTemplate {
            id,
            name: self.ai_ui.prompt_name_input.read(cx).text.trim().to_owned(),
            description: existing.as_ref().map(|p| p.description.clone()).unwrap_or_default(),
            system_prompt: self.ai_ui.prompt_system_input.read(cx).text.trim().to_owned(),
            user_template: template,
            scope: existing.map_or(AiPromptScope::Any, |p| p.scope),
            builtin: false,
        };
        self.state.ai_update_settings(|ai| ai.upsert_custom_prompt(prompt));
        self.ai_ui.session.editing_prompt_id = None;
        self.show_toast(self.state.locale.pick("Prompt saved", "提示词已保存"), false, cx);
    }
}
