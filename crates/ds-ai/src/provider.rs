//! Unified HTTP LLM provider client supporting OpenAI-compatible, Ollama, Anthropic, and Gemini.

use crate::config::{resolve_api_key, validate_endpoint_url};
use crate::error::{AiError, redact_secret};
use ds_types::{
    AiProviderKind, AiProviderProfile, AiSettings, VaultStore, is_loopback_endpoint,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// Conversation message role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    /// System instruction.
    System,
    /// End-user turn.
    User,
    /// Model reply turn.
    Assistant,
}

impl ChatRole {
    #[must_use]
    const fn as_openai_role(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// Single chat completion message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Message role.
    pub role: ChatRole,
    /// Plain-text or Markdown message content.
    pub content: String,
}

impl ChatMessage {
    /// Creates a [`ChatRole::System`] message.
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: content.into(),
        }
    }

    /// Creates a [`ChatRole::User`] message.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
        }
    }

    /// Creates a [`ChatRole::Assistant`] message.
    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
        }
    }
}

/// Provider-agnostic chat completion request.
#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    /// Ordered conversation messages.
    pub messages: Vec<ChatMessage>,
    /// Per-call temperature override (falls back to profile temperature).
    pub temperature: Option<f32>,
    /// Per-call token cap override (falls back to profile max_tokens).
    pub max_tokens: Option<u32>,
    /// Advisory flag indicating caller expects JSON output.
    pub json_mode: bool,
}

/// Optional token accounting returned by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChatUsage {
    /// Input/prompt tokens.
    pub prompt_tokens: Option<u64>,
    /// Output/completion tokens.
    pub completion_tokens: Option<u64>,
    /// Total tokens.
    pub total_tokens: Option<u64>,
}

/// Provider-agnostic chat completion response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatResponse {
    /// Assistant reply text.
    pub content: String,
    /// Model identifier reported by the provider (or requested model fallback).
    pub model: String,
    /// Optional token usage metadata.
    pub usage: Option<ChatUsage>,
    /// Provider finish/stop reason reported for this completion, if any.
    #[serde(default)]
    pub finish_reason: Option<String>,
    /// `true` when the provider stopped due to output token limits.
    #[serde(default)]
    pub truncated: bool,
}

/// Diagnostic result returned by [`AiClient::test_connection`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    /// `true` when the provider responded with a valid non-empty completion.
    pub ok: bool,
    /// Model identifier returned by the provider.
    pub model: String,
    /// End-to-end latency in milliseconds.
    pub latency_ms: u64,
    /// Short preview snippet of the provider reply.
    pub reply_preview: String,
}

/// Unified async HTTP client for all supported LLM providers.
///
/// Redacts the API key in [`fmt::Debug`] and in every HTTP/transport error.
#[derive(Clone)]
pub struct AiClient {
    http: reqwest::Client,
    profile: AiProviderProfile,
    api_key: Option<Zeroizing<String>>,
    local_only: bool,
}

impl fmt::Debug for AiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiClient")
            .field("profile", &self.profile)
            .field(
                "api_key",
                &self.api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("local_only", &self.local_only)
            .finish()
    }
}

impl AiClient {
    /// Constructs an [`AiClient`] for a single `profile` and optional `api_key`.
    ///
    /// # Errors
    /// - Returns [`AiError::InvalidConfig`] if `base_url` is invalid or `model` is blank.
    /// - Returns [`AiError::LocalOnlyBlocked`] if `local_only == true` and `base_url` is not loopback.
    /// - Returns [`AiError::MissingApiKey`] when the provider requires an API key and none was given.
    pub fn new(
        mut profile: AiProviderProfile,
        api_key: Option<String>,
        local_only: bool,
    ) -> Result<Self, AiError> {
        profile.sanitize();
        if profile.id.is_empty() {
            return Err(AiError::InvalidConfig(
                "provider profile id must not be empty".to_owned(),
            ));
        }
        validate_endpoint_url(&profile.base_url, local_only)?;

        let normalized_key = api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .map(Zeroizing::new);

        let key_required = match profile.kind {
            AiProviderKind::Ollama => false,
            AiProviderKind::OpenAiCompatible => !is_loopback_endpoint(&profile.base_url),
            AiProviderKind::Anthropic | AiProviderKind::Gemini => true,
        };
        if key_required && normalized_key.is_none() {
            return Err(AiError::MissingApiKey {
                provider: profile.kind,
                profile_id: profile.id.clone(),
            });
        }

        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(profile.timeout_secs));
        if is_loopback_endpoint(&profile.base_url) {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|e| AiError::InvalidConfig(format!("failed to build HTTP client: {e}")))?;

        Ok(Self {
            http,
            profile,
            api_key: normalized_key,
            local_only,
        })
    }

    /// Constructs an [`AiClient`] from persisted [`AiSettings`] and an optional [`VaultStore`].
    ///
    /// # Errors
    /// Returns [`AiError::Disabled`], [`AiError::NoActiveProfile`], [`AiError::LocalOnlyBlocked`],
    /// [`AiError::MissingApiKey`], or [`AiError::Vault`].
    pub fn from_settings(
        settings: &AiSettings,
        vault: Option<&dyn VaultStore>,
    ) -> Result<Self, AiError> {
        if !settings.enabled {
            return Err(AiError::Disabled);
        }
        let profile = settings
            .active_profile()
            .ok_or(AiError::NoActiveProfile)?
            .clone();
        Self::from_profile_with_vault(profile, settings.local_only, vault)
    }

    /// Constructs an [`AiClient`] for a specific `profile`, resolving its API key from `vault`
    /// or environment variables (useful for Settings UI "Test Connection" before enabling).
    ///
    /// # Errors
    /// Returns [`AiError`] if endpoint validation, vault lookup, or API key check fails.
    pub fn from_profile_with_vault(
        profile: AiProviderProfile,
        local_only: bool,
        vault: Option<&dyn VaultStore>,
    ) -> Result<Self, AiError> {
        let key = resolve_api_key(vault, &profile)?.map(|z| z.to_string());
        Self::new(profile, key, local_only)
    }

    /// Returns the sanitized provider profile bound to this client.
    #[must_use]
    pub fn profile(&self) -> &AiProviderProfile {
        &self.profile
    }

    /// Returns whether local-only loopback enforcement is active on this client.
    #[must_use]
    pub const fn local_only(&self) -> bool {
        self.local_only
    }

    fn api_key_str(&self) -> Option<&str> {
        self.api_key.as_deref().map(String::as_str)
    }

    /// Executes a chat completion against the configured provider.
    ///
    /// # Errors
    /// Returns [`AiError::LocalOnlyBlocked`], [`AiError::Http`], or [`AiError::ProviderResponse`].
    pub async fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, AiError> {
        if request.messages.is_empty() {
            return Err(AiError::InvalidInput(
                "chat request must contain at least one message".to_owned(),
            ));
        }
        validate_endpoint_url(&self.profile.base_url, self.local_only)?;

        match self.profile.kind {
            AiProviderKind::OpenAiCompatible => self.send_openai_compatible(request).await,
            AiProviderKind::Ollama => self.send_ollama(request).await,
            AiProviderKind::Anthropic => self.send_anthropic(request).await,
            AiProviderKind::Gemini => self.send_gemini(request).await,
        }
    }

    /// Sends a tiny ping prompt to verify connectivity, credentials, and model availability.
    ///
    /// # Errors
    /// Returns [`AiError`] if connection, authentication, or response parsing fails.
    pub async fn test_connection(&self) -> Result<ConnectionTestResult, AiError> {
        let start = Instant::now();
        let req = ChatRequest {
            messages: vec![
                ChatMessage::system("Respond briefly with OK."),
                ChatMessage::user("Ping"),
            ],
            temperature: Some(0.0),
            max_tokens: Some(16),
            json_mode: false,
        };
        let resp = self.chat(&req).await?;
        let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let reply_preview: String = resp.content.trim().chars().take(80).collect();
        Ok(ConnectionTestResult {
            ok: !resp.content.trim().is_empty(),
            model: resp.model,
            latency_ms,
            reply_preview,
        })
    }

    fn effective_temperature(&self, req: &ChatRequest) -> Option<f32> {
        req.temperature.or(self.profile.temperature)
    }

    fn effective_max_tokens(&self, req: &ChatRequest) -> Option<u32> {
        req.max_tokens.or(self.profile.max_tokens)
    }

    async fn post_json(
        &self,
        url: &str,
        headers: Vec<(&'static str, String)>,
        body: &Value,
    ) -> Result<Value, AiError> {
        tracing::debug!(
            provider = %self.profile.kind,
            profile_id = %self.profile.id,
            model = %self.profile.model,
            "sending AI chat request"
        );
        let mut req_builder = self.http.post(url).json(body);
        for (k, v) in headers {
            req_builder = req_builder.header(k, v);
        }
        let resp = req_builder.send().await.map_err(|e| AiError::Http {
            status: e.status().map(|s| s.as_u16()),
            message: redact_secret(&e.to_string(), self.api_key_str()),
        })?;
        let status = resp.status();
        let raw_text = resp.text().await.map_err(|e| AiError::Http {
            status: Some(status.as_u16()),
            message: redact_secret(&e.to_string(), self.api_key_str()),
        })?;

        if !status.is_success() {
            let truncated: String = raw_text.chars().take(1024).collect();
            return Err(AiError::Http {
                status: Some(status.as_u16()),
                message: redact_secret(&truncated, self.api_key_str()),
            });
        }
        serde_json::from_str::<Value>(&raw_text).map_err(|e| {
            AiError::ProviderResponse(format!(
                "non-JSON response body: {}",
                redact_secret(&e.to_string(), self.api_key_str())
            ))
        })
    }

    async fn send_openai_compatible(&self, req: &ChatRequest) -> Result<ChatResponse, AiError> {
        let base = self.profile.base_url.trim_end_matches('/');
        let url = if base.ends_with("/chat/completions") {
            base.to_owned()
        } else {
            format!("{base}/chat/completions")
        };

        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| json!({ "role": m.role.as_openai_role(), "content": m.content }))
            .collect();
        let mut body = json!({
            "model": self.profile.model,
            "messages": messages,
            "stream": false,
        });
        if let Some(obj) = body.as_object_mut() {
            if let Some(temp) = self.effective_temperature(req) {
                obj.insert("temperature".to_owned(), json!(temp));
            }
            if let Some(max_toks) = self.effective_max_tokens(req) {
                obj.insert("max_tokens".to_owned(), json!(max_toks));
            }
        }

        let mut headers = Vec::new();
        if let Some(key) = self.api_key_str() {
            headers.push(("Authorization", format!("Bearer {key}")));
        }

        let json_val = self.post_json(&url, headers, &body).await?;
        parse_openai_response(&json_val, &self.profile.model)
    }

    async fn send_ollama(&self, req: &ChatRequest) -> Result<ChatResponse, AiError> {
        let base = self.profile.base_url.trim_end_matches('/');
        if base.ends_with("/v1") || base.ends_with("/chat/completions") {
            return self.send_openai_compatible(req).await;
        }
        let url = if base.ends_with("/api/chat") {
            base.to_owned()
        } else {
            format!("{base}/api/chat")
        };

        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| json!({ "role": m.role.as_openai_role(), "content": m.content }))
            .collect();
        let mut body = json!({
            "model": self.profile.model,
            "messages": messages,
            "stream": false,
        });
        let mut options = serde_json::Map::new();
        if let Some(temp) = self.effective_temperature(req) {
            options.insert("temperature".to_owned(), json!(temp));
        }
        if let Some(max_toks) = self.effective_max_tokens(req) {
            options.insert("num_predict".to_owned(), json!(max_toks));
        }
        if !options.is_empty()
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("options".to_owned(), Value::Object(options));
        }

        let mut headers = Vec::new();
        if let Some(key) = self.api_key_str() {
            headers.push(("Authorization", format!("Bearer {key}")));
        }

        let json_val = self.post_json(&url, headers, &body).await?;
        let done_reason = optional_trimmed_str(json_val.get("done_reason"));
        let truncated = done_reason
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("length"));
        let content = json_val
            .pointer("/message/content")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AiError::ProviderResponse("missing 'message.content' in Ollama response".to_owned())
            })?
            .to_owned();
        if content.trim().is_empty() {
            let has_thinking = json_val
                .pointer("/message/thinking")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            return Err(AiError::ProviderResponse(empty_reply_diagnostic(
                "Ollama",
                done_reason.as_deref(),
                has_thinking,
            )));
        }
        let model = json_val
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&self.profile.model)
            .to_owned();
        let prompt_tokens = json_val.get("prompt_eval_count").and_then(Value::as_u64);
        let completion_tokens = json_val.get("eval_count").and_then(Value::as_u64);
        let usage = if prompt_tokens.is_some() || completion_tokens.is_some() {
            Some(ChatUsage {
                prompt_tokens,
                completion_tokens,
                total_tokens: match (prompt_tokens, completion_tokens) {
                    (Some(p), Some(c)) => Some(p.saturating_add(c)),
                    _ => None,
                },
            })
        } else {
            None
        };
        Ok(ChatResponse {
            content,
            model,
            usage,
            finish_reason: done_reason,
            truncated,
        })
    }

    async fn send_anthropic(&self, req: &ChatRequest) -> Result<ChatResponse, AiError> {
        let base = self.profile.base_url.trim_end_matches('/');
        let url = if base.ends_with("/v1/messages") {
            base.to_owned()
        } else if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        };

        let mut system_parts = Vec::new();
        let mut messages = Vec::new();
        for msg in &req.messages {
            match msg.role {
                ChatRole::System => {
                    if !msg.content.trim().is_empty() {
                        system_parts.push(msg.content.as_str());
                    }
                }
                ChatRole::User => {
                    messages.push(json!({ "role": "user", "content": msg.content }));
                }
                ChatRole::Assistant => {
                    messages.push(json!({ "role": "assistant", "content": msg.content }));
                }
            }
        }
        if messages.is_empty() {
            return Err(AiError::InvalidInput(
                "Anthropic request requires at least one user or assistant message".to_owned(),
            ));
        }

        let max_tokens = self.effective_max_tokens(req).unwrap_or(8192);
        let mut body = json!({
            "model": self.profile.model,
            "max_tokens": max_tokens,
            "messages": messages,
        });
        if let Some(obj) = body.as_object_mut() {
            if !system_parts.is_empty() {
                obj.insert("system".to_owned(), json!(system_parts.join("\n\n")));
            }
            if let Some(temp) = self.effective_temperature(req) {
                obj.insert("temperature".to_owned(), json!(temp));
            }
        }

        let api_key = self.api_key_str().ok_or_else(|| AiError::MissingApiKey {
            provider: AiProviderKind::Anthropic,
            profile_id: self.profile.id.clone(),
        })?;
        let headers = vec![
            ("x-api-key", api_key.to_owned()),
            ("anthropic-version", "2023-06-01".to_owned()),
        ];

        let json_val = self.post_json(&url, headers, &body).await?;
        let stop_reason = optional_trimmed_str(json_val.get("stop_reason"));
        let truncated = stop_reason
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("max_tokens"));
        let blocks = json_val
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                AiError::ProviderResponse("missing 'content' array in Anthropic response".to_owned())
            })?;
        let mut text = String::new();
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(part) = block.get("text").and_then(Value::as_str)
            {
                text.push_str(part);
            }
        }
        if text.trim().is_empty() {
            return Err(AiError::ProviderResponse(empty_reply_diagnostic(
                "Anthropic",
                stop_reason.as_deref(),
                false,
            )));
        }
        let model = json_val
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&self.profile.model)
            .to_owned();
        let prompt_tokens = json_val
            .pointer("/usage/input_tokens")
            .and_then(Value::as_u64);
        let completion_tokens = json_val
            .pointer("/usage/output_tokens")
            .and_then(Value::as_u64);
        let usage = if prompt_tokens.is_some() || completion_tokens.is_some() {
            Some(ChatUsage {
                prompt_tokens,
                completion_tokens,
                total_tokens: match (prompt_tokens, completion_tokens) {
                    (Some(p), Some(c)) => Some(p.saturating_add(c)),
                    _ => None,
                },
            })
        } else {
            None
        };
        Ok(ChatResponse {
            content: text,
            model,
            usage,
            finish_reason: stop_reason,
            truncated,
        })
    }

    async fn send_gemini(&self, req: &ChatRequest) -> Result<ChatResponse, AiError> {
        let base = self.profile.base_url.trim_end_matches('/');
        let model_slug = self
            .profile
            .model
            .strip_prefix("models/")
            .unwrap_or(&self.profile.model);
        let url = if base.contains(":generateContent") {
            base.to_owned()
        } else if base.ends_with("/v1beta") || base.ends_with("/v1") {
            format!("{base}/models/{model_slug}:generateContent")
        } else {
            format!("{base}/v1beta/models/{model_slug}:generateContent")
        };

        let mut system_parts = Vec::new();
        let mut contents = Vec::new();
        for msg in &req.messages {
            match msg.role {
                ChatRole::System => {
                    if !msg.content.trim().is_empty() {
                        system_parts.push(msg.content.as_str());
                    }
                }
                ChatRole::User => {
                    contents.push(json!({
                        "role": "user",
                        "parts": [{ "text": msg.content }]
                    }));
                }
                ChatRole::Assistant => {
                    contents.push(json!({
                        "role": "model",
                        "parts": [{ "text": msg.content }]
                    }));
                }
            }
        }
        if contents.is_empty() {
            return Err(AiError::InvalidInput(
                "Gemini request requires at least one user or assistant message".to_owned(),
            ));
        }

        let mut body = json!({ "contents": contents });
        if let Some(obj) = body.as_object_mut() {
            if !system_parts.is_empty() {
                obj.insert(
                    "systemInstruction".to_owned(),
                    json!({ "parts": [{ "text": system_parts.join("\n\n") }] }),
                );
            }
            let mut gen_cfg = serde_json::Map::new();
            if let Some(temp) = self.effective_temperature(req) {
                gen_cfg.insert("temperature".to_owned(), json!(temp));
            }
            if let Some(max_toks) = self.effective_max_tokens(req) {
                gen_cfg.insert("maxOutputTokens".to_owned(), json!(max_toks));
            }
            if !gen_cfg.is_empty() {
                obj.insert("generationConfig".to_owned(), Value::Object(gen_cfg));
            }
        }

        let api_key = self.api_key_str().ok_or_else(|| AiError::MissingApiKey {
            provider: AiProviderKind::Gemini,
            profile_id: self.profile.id.clone(),
        })?;
        let headers = vec![("x-goog-api-key", api_key.to_owned())];

        let json_val = self.post_json(&url, headers, &body).await?;
        let finish_reason = optional_trimmed_str(json_val.pointer("/candidates/0/finishReason"));
        let truncated = finish_reason
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("MAX_TOKENS"));
        let parts = json_val
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                let suffix = finish_reason
                    .as_deref()
                    .map(|r| format!(" (finishReason: {r})"))
                    .unwrap_or_default();
                AiError::ProviderResponse(format!(
                    "missing 'candidates[0].content.parts' in Gemini response{suffix}"
                ))
            })?;
        let mut text = String::new();
        let mut has_thought = false;
        for part in parts {
            if part.get("thought") == Some(&Value::Bool(true)) {
                has_thought = true;
                continue;
            }
            if let Some(t) = part.get("text").and_then(Value::as_str) {
                text.push_str(t);
            }
        }
        if text.trim().is_empty() {
            return Err(AiError::ProviderResponse(empty_reply_diagnostic(
                "Gemini",
                finish_reason.as_deref(),
                has_thought,
            )));
        }
        let model = json_val
            .get("modelVersion")
            .and_then(Value::as_str)
            .unwrap_or(&self.profile.model)
            .to_owned();
        let prompt_tokens = json_val
            .pointer("/usageMetadata/promptTokenCount")
            .and_then(Value::as_u64);
        let completion_tokens = json_val
            .pointer("/usageMetadata/candidatesTokenCount")
            .and_then(Value::as_u64);
        let total_tokens = json_val
            .pointer("/usageMetadata/totalTokenCount")
            .and_then(Value::as_u64);
        let usage = if prompt_tokens.is_some() || completion_tokens.is_some() || total_tokens.is_some() {
            Some(ChatUsage {
                prompt_tokens,
                completion_tokens,
                total_tokens,
            })
        } else {
            None
        };
        Ok(ChatResponse {
            content: text,
            model,
            usage,
            finish_reason,
            truncated,
        })
    }
}

fn optional_trimmed_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn empty_reply_diagnostic(provider: &str, reason: Option<&str>, has_reasoning: bool) -> String {
    let reason_part = reason
        .map(|r| format!(" (finish_reason: {r})"))
        .unwrap_or_default();
    if has_reasoning {
        format!(
            "{provider} returned empty content after reasoning tokens{reason_part}; increase or clear Max Tokens"
        )
    } else {
        format!("{provider} returned empty content{reason_part}")
    }
}

fn parse_openai_response(json_val: &Value, fallback_model: &str) -> Result<ChatResponse, AiError> {
    let finish_reason = optional_trimmed_str(json_val.pointer("/choices/0/finish_reason"));
    let truncated = finish_reason.as_deref().is_some_and(|r| {
        r.eq_ignore_ascii_case("length") || r.eq_ignore_ascii_case("max_tokens")
    });
    let has_reasoning = json_val
        .pointer("/choices/0/message/reasoning_content")
        .or_else(|| json_val.pointer("/choices/0/message/reasoning"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());

    let msg_content = json_val
        .pointer("/choices/0/message/content")
        .ok_or_else(|| {
            let suffix = finish_reason
                .as_deref()
                .map(|r| format!(" (finish_reason: {r})"))
                .unwrap_or_default();
            AiError::ProviderResponse(format!(
                "missing 'choices[0].message.content' in OpenAI-compatible response{suffix}"
            ))
        })?;

    let content = if msg_content.is_null() {
        return Err(AiError::ProviderResponse(empty_reply_diagnostic(
            "OpenAI-compatible",
            finish_reason.as_deref(),
            has_reasoning,
        )));
    } else if let Some(s) = msg_content.as_str() {
        s.to_owned()
    } else if let Some(parts) = msg_content.as_array() {
        let mut joined = String::new();
        for part in parts {
            if let Some(t) = part.get("text").and_then(Value::as_str) {
                joined.push_str(t);
            }
        }
        joined
    } else {
        return Err(AiError::ProviderResponse(
            "unexpected 'choices[0].message.content' type".to_owned(),
        ));
    };

    if content.trim().is_empty() {
        return Err(AiError::ProviderResponse(empty_reply_diagnostic(
            "OpenAI-compatible",
            finish_reason.as_deref(),
            has_reasoning,
        )));
    }

    let model = json_val
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(fallback_model)
        .to_owned();
    let prompt_tokens = json_val
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64);
    let completion_tokens = json_val
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64);
    let total_tokens = json_val
        .pointer("/usage/total_tokens")
        .and_then(Value::as_u64);
    let usage = if prompt_tokens.is_some() || completion_tokens.is_some() || total_tokens.is_some() {
        Some(ChatUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens,
        })
    } else {
        None
    };
    Ok(ChatResponse {
        content,
        model,
        usage,
        finish_reason,
        truncated,
    })
}
