//! Domain models for AI provider configuration, prompt templates, and privacy settings.
//!
//! API keys are intentionally excluded from these serializable structures and MUST be stored
//! exclusively in [`crate::VaultStore`] (or supplied via environment variables).

use crate::id::ObjectId;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Default per-request HTTP timeout in seconds for AI provider calls.
pub const DEFAULT_AI_TIMEOUT_SECS: u64 = 120;

/// Minimum allowed HTTP timeout in seconds.
pub const MIN_AI_TIMEOUT_SECS: u64 = 5;

/// Maximum allowed HTTP timeout in seconds.
pub const MAX_AI_TIMEOUT_SECS: u64 = 600;

const fn default_ai_timeout_secs() -> u64 {
    DEFAULT_AI_TIMEOUT_SECS
}

/// Supported LLM provider wire protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderKind {
    /// OpenAI-compatible Chat Completions API (OpenAI, DeepSeek, OpenRouter, vLLM, LM Studio).
    #[default]
    OpenAiCompatible,
    /// Anthropic Messages API (`POST /v1/messages`).
    Anthropic,
    /// Google Gemini `generateContent` API.
    Gemini,
    /// Local or self-hosted Ollama API (`POST /api/chat` or `/v1/chat/completions`).
    Ollama,
}

impl AiProviderKind {
    /// Returns the canonical lowercase identifier for this provider kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai_compatible",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Ollama => "ollama",
        }
    }

    /// Parses common CLI/config aliases into an [`AiProviderKind`].
    #[must_use]
    pub fn parse_loose(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "openai" | "openai_compatible" | "openai-compatible" | "openai_compat" | "compat" => {
                Some(Self::OpenAiCompatible)
            }
            "anthropic" | "claude" => Some(Self::Anthropic),
            "gemini" | "google" => Some(Self::Gemini),
            "ollama" => Some(Self::Ollama),
            _ => None,
        }
    }

    /// Returns the default base URL for this provider kind.
    #[must_use]
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::Ollama => "http://127.0.0.1:11434",
        }
    }

    /// Returns a sensible default model identifier for this provider kind.
    #[must_use]
    pub const fn default_model(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "gpt-4o-mini",
            Self::Anthropic => "claude-3-5-sonnet-latest",
            Self::Gemini => "gemini-2.5-flash",
            Self::Ollama => "qwen2.5:7b",
        }
    }

    /// Returns the provider-specific environment variable name checked as an API key fallback.
    #[must_use]
    pub const fn env_api_key_var(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "OPENAI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
            Self::Ollama => "OLLAMA_API_KEY",
        }
    }

    /// Returns `true` when this provider protocol can operate without an API key by default.
    #[must_use]
    pub const fn api_key_optional(self) -> bool {
        matches!(self, Self::Ollama)
    }
}

impl fmt::Display for AiProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Returns `true` when `base_url` is an HTTP(S) URL whose host resolves strictly to a loopback
/// address (`localhost`, `127.0.0.0/8`, or `::1`) without embedded credentials.
#[must_use]
pub fn is_loopback_endpoint(base_url: &str) -> bool {
    let trimmed = base_url.trim();
    let rest = if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        &trimmed[7..]
    } else if trimmed
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        &trimmed[8..]
    } else {
        return false;
    };

    let authority_end = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return false;
        };
        let ip_str = &after_open[..close_idx];
        let trailing = &after_open[close_idx + 1..];
        if !trailing.is_empty() {
            let Some(port_str) = trailing.strip_prefix(':') else {
                return false;
            };
            if port_str.is_empty() || port_str.parse::<u16>().is_err() {
                return false;
            }
        }
        return ip_str
            .parse::<Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback());
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        if port_str.is_empty() || port_str.parse::<u16>().is_err() {
            return false;
        }
        h
    } else {
        authority
    };

    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("localhost.") {
        return true;
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return ip.is_loopback();
    }
    false
}

/// Non-secret configuration profile for an AI model provider.
///
/// Plaintext API keys are NEVER stored in this struct; they live exclusively in
/// [`crate::VaultStore`] keyed by `ai_api_key:<id>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiProviderProfile {
    /// Stable profile identifier (used as vault account key suffix).
    pub id: String,
    /// Human-readable display name shown in UI and CLI.
    pub name: String,
    /// Wire protocol kind.
    pub kind: AiProviderKind,
    /// Base endpoint URL (e.g., `https://api.openai.com/v1` or `http://127.0.0.1:11434`).
    pub base_url: String,
    /// Target model name.
    pub model: String,
    /// Optional sampling temperature (`0.0..=2.0`).
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Optional response token cap (`1..=1_000_000`).
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// Request timeout in seconds (`5..=600`).
    #[serde(default = "default_ai_timeout_secs")]
    pub timeout_secs: u64,
}

impl AiProviderProfile {
    /// Constructs a profile populated with sensible defaults for `kind`.
    #[must_use]
    pub fn default_for_kind(
        id: impl Into<String>,
        name: impl Into<String>,
        kind: AiProviderKind,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind,
            base_url: kind.default_base_url().to_owned(),
            model: kind.default_model().to_owned(),
            temperature: Some(0.3),
            max_tokens: None,
            timeout_secs: DEFAULT_AI_TIMEOUT_SECS,
        }
    }

    /// Constructs a ready-to-use local Ollama profile pointing to `127.0.0.1:11434`.
    #[must_use]
    pub fn default_ollama() -> Self {
        Self::default_for_kind("ollama-local", "Ollama (Local)", AiProviderKind::Ollama)
    }

    /// Returns `true` when this profile targets a local loopback endpoint allowed under
    /// `AiSettings::local_only`.
    #[must_use]
    pub fn local_only_compatible(&self) -> bool {
        is_loopback_endpoint(&self.base_url)
    }

    /// Normalizes whitespace and clamps numeric bounds in place.
    pub fn sanitize(&mut self) {
        self.id = self.id.trim().to_owned();
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            self.name = self.id.clone();
        }
        self.base_url = self.base_url.trim().trim_end_matches('/').to_owned();
        if self.base_url.is_empty() {
            self.base_url = self.kind.default_base_url().to_owned();
        }
        self.model = self.model.trim().to_owned();
        if self.model.is_empty() {
            self.model = self.kind.default_model().to_owned();
        }
        self.temperature = self
            .temperature
            .filter(|t| t.is_finite())
            .map(|t| t.clamp(0.0, 2.0));
        self.max_tokens = self
            .max_tokens
            .filter(|&n| n > 0)
            .map(|n| n.min(1_000_000));
        self.timeout_secs = if self.timeout_secs == 0 {
            DEFAULT_AI_TIMEOUT_SECS
        } else {
            self.timeout_secs.clamp(MIN_AI_TIMEOUT_SECS, MAX_AI_TIMEOUT_SECS)
        };
    }
}

/// Intended execution context for an [`AiPromptTemplate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AiPromptScope {
    /// Applies to an inline editor text selection.
    Selection,
    /// Applies to a single full note.
    Note,
    /// Applies across multiple selected notes (synthesis/briefing).
    MultiNote,
    /// Usable in any context.
    #[default]
    Any,
}

/// Reusable prompt template supporting `{{content}}`, `{{title}}`, `{{selection}}`, and `{{notes}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiPromptTemplate {
    /// Unique template identifier.
    pub id: String,
    /// Display name shown in menus and lists.
    pub name: String,
    /// Brief description of what the template produces.
    #[serde(default)]
    pub description: String,
    /// System instruction sent to the model.
    #[serde(default)]
    pub system_prompt: String,
    /// User message template with optional `{{...}}` placeholders.
    pub user_template: String,
    /// Target execution scope.
    #[serde(default)]
    pub scope: AiPromptScope,
    /// `true` for read-only built-in templates provided by `ds-ai`.
    #[serde(default)]
    pub builtin: bool,
}

impl AiPromptTemplate {
    /// Trims fields in place.
    pub fn sanitize(&mut self) {
        self.id = self.id.trim().to_owned();
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            self.name = self.id.clone();
        }
        self.description = self.description.trim().to_owned();
        self.system_prompt = self.system_prompt.trim().to_owned();
        self.user_template = self.user_template.trim().to_owned();
    }
}

/// Persisted AI configuration nested inside [`crate::UserSetting`].
///
/// Never contains plaintext API keys.
/// Policy controlling which natural language AI tasks should write their output in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AiOutputLanguage {
    /// Automatically match the dominant language of the source note or selection.
    #[default]
    MatchSource,
    /// Follow the active application UI locale (e.g. `zh-CN`, `ja`, `de`).
    FollowAppLocale,
    /// Always produce generated prose in an explicit language code or name (e.g. `"en"`, `"zh-CN"`, `"ja"`).
    Specific {
        /// Language tag (BCP-47 / locale code) or display language name.
        code: String,
    },
}

impl AiOutputLanguage {
    /// Builds an explicit target output language policy.
    #[must_use]
    pub fn specific(code: impl Into<String>) -> Self {
        Self::Specific { code: code.into() }
    }

    /// Parses user/CLI input (`auto`/`match`, `ui`/`app`, or a language code/name).
    #[must_use]
    pub fn from_user_input(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::MatchSource;
        }
        let lower = trimmed.to_lowercase();
        match lower.as_str() {
            "auto" | "match" | "match_source" | "match-source" | "source" => Self::MatchSource,
            "ui" | "app" | "follow" | "follow_app" | "follow-app" | "follow_app_locale"
            | "follow-app-locale" | "locale" => Self::FollowAppLocale,
            _ => Self::Specific {
                code: trimmed.to_owned(),
            },
        }
    }

    /// Trims custom language codes and falls back to `MatchSource` if blank.
    pub fn sanitize(&mut self) {
        if let Self::Specific { code } = self {
            let trimmed = code.trim().to_owned();
            if trimmed.is_empty() {
                *self = Self::MatchSource;
            } else {
                *code = trimmed;
            }
        }
    }

    /// Returns the explicit language code when configured as `Specific`.
    #[must_use]
    pub fn specific_code(&self) -> Option<&str> {
        match self {
            Self::Specific { code } if !code.trim().is_empty() => Some(code.trim()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AiSettings {
    /// Master switch for AI actions across UI and CLI.
    #[serde(default)]
    pub enabled: bool,
    /// When `true`, refuses all AI requests whose endpoint is not a loopback address.
    #[serde(default)]
    pub local_only: bool,
    /// Identifier of the active [`AiProviderProfile`].
    #[serde(default)]
    pub active_profile_id: Option<String>,
    /// Configured provider profiles (without API keys).
    #[serde(default)]
    pub profiles: Vec<AiProviderProfile>,
    /// User-defined custom prompt templates.
    #[serde(default)]
    pub custom_prompts: Vec<AiPromptTemplate>,
    /// Notebook IDs excluded from all AI processing.
    #[serde(default)]
    pub excluded_notebook_ids: Vec<ObjectId>,
    /// Tag names (or nested prefixes) excluded from all AI processing.
    #[serde(default)]
    pub excluded_tags: Vec<String>,
    /// Preferred output language policy for structured/generative AI tasks.
    #[serde(default)]
    pub output_language: AiOutputLanguage,
    /// When `true`, pauses dequeuing and executing background AI tasks.
    #[serde(default)]
    pub bg_queue_paused: bool,
    /// When `true`, background auto-tagging also moves notes into AI-suggested notebooks.
    #[serde(default)]
    pub bg_tags_auto_move: bool,
}

/// Kind of asynchronous background AI task queued for a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiBgTaskKind {
    Tag,
    Summary,
    Title,
    Todos,
    Translate,
    Rewrite,
}

impl AiBgTaskKind {
    /// Returns the canonical lowercase persistence identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Summary => "summary",
            Self::Title => "title",
            Self::Todos => "todos",
            Self::Translate => "translate",
            Self::Rewrite => "rewrite",
        }
    }

    /// Parses a persistence identifier into an [`AiBgTaskKind`].
    #[must_use]
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tag" | "tags" => Some(Self::Tag),
            "summary" | "summarize" => Some(Self::Summary),
            "title" => Some(Self::Title),
            "todos" | "todo" => Some(Self::Todos),
            "translate" | "translation" => Some(Self::Translate),
            "rewrite" | "polish" => Some(Self::Rewrite),
            _ => None,
        }
    }

    /// Returns `true` when this task kind maintains persistent per-note processed/failed status.
    #[must_use]
    pub const fn tracks_note_state(self) -> bool {
        !matches!(self, Self::Translate | Self::Rewrite)
    }

    /// Returns `true` when executing this task kind requires write access to the target note.
    #[must_use]
    pub const fn requires_writable(self, overwrite_target: bool) -> bool {
        matches!(self, Self::Tag | Self::Summary | Self::Title)
            || (matches!(self, Self::Translate | Self::Rewrite) && overwrite_target)
    }
}

/// Processing outcome tracked per `(note_id, task_kind)` for pending/failed/all filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiNoteTaskStatus {
    Pending,
    Succeeded,
    Failed,
}

impl AiNoteTaskStatus {
    /// Returns the canonical lowercase persistence identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }

    /// Parses a persistence string into an [`AiNoteTaskStatus`].
    #[must_use]
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(Self::Pending),
            "succeeded" | "done" | "ok" => Some(Self::Succeeded),
            "failed" | "error" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Persistent per-note AI processing record (`ai_note_state` table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiNoteTaskState {
    pub note_id: ObjectId,
    pub kind: AiBgTaskKind,
    pub status: AiNoteTaskStatus,
    pub note_mtime: i64,
    pub last_error: String,
    pub updated_at: i64,
}

/// Lifecycle state of a queued background AI job (`ai_job_queue` table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiJobStatus {
    Queued,
    Running,
    Completed,
    Failed,
}

impl AiJobStatus {
    /// Returns the canonical lowercase persistence identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    /// Parses a persistence string into an [`AiJobStatus`].
    #[must_use]
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "completed" | "done" => Some(Self::Completed),
            "failed" | "error" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Input specification for enqueueing a persistent background AI job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiBackgroundJobDraft {
    pub note_id: ObjectId,
    pub kind: AiBgTaskKind,
    pub target_lang: Option<String>,
    pub overwrite_target: bool,
    #[serde(default)]
    pub prompt_id: Option<String>,
    #[serde(default)]
    pub custom_instruction: Option<String>,
}

/// Aggregate row counts across the persistent background AI job queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiJobQueueCounts {
    pub queued: usize,
    pub running: usize,
    pub completed: usize,
    pub failed: usize,
}

/// Persisted background AI job row (`ai_job_queue` table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiBackgroundJob {
    pub id: i64,
    pub note_id: ObjectId,
    pub kind: AiBgTaskKind,
    pub target_lang: Option<String>,
    pub overwrite_target: bool,
    #[serde(default)]
    pub prompt_id: Option<String>,
    #[serde(default)]
    pub custom_instruction: Option<String>,
    pub status: AiJobStatus,
    pub error_msg: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl AiSettings {
    /// Looks up a configured profile by `id`.
    #[must_use]
    pub fn find_profile(&self, id: &str) -> Option<&AiProviderProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Returns the active [`AiProviderProfile`], falling back to the first profile when
    /// `active_profile_id` is unset.
    #[must_use]
    pub fn active_profile(&self) -> Option<&AiProviderProfile> {
        if let Some(id) = self.active_profile_id.as_deref() {
            self.find_profile(id)
        } else {
            self.profiles.first()
        }
    }

    /// Inserts or replaces a provider profile by `id`, optionally activating it.
    pub fn upsert_profile(&mut self, mut profile: AiProviderProfile, activate: bool) {
        profile.sanitize();
        if profile.id.is_empty() {
            return;
        }
        let id = profile.id.clone();
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == id) {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
        if activate || self.active_profile_id.is_none() {
            self.active_profile_id = Some(id);
        }
    }

    /// Removes a provider profile by `id`, returning `true` if a profile was removed.
    pub fn remove_profile(&mut self, id: &str) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        let removed = self.profiles.len() < before;
        if removed && self.active_profile_id.as_deref() == Some(id) {
            self.active_profile_id = self.profiles.first().map(|p| p.id.clone());
        }
        removed
    }

    /// Inserts or replaces a user custom prompt template by `id`.
    pub fn upsert_custom_prompt(&mut self, mut prompt: AiPromptTemplate) {
        prompt.sanitize();
        prompt.builtin = false;
        if prompt.id.is_empty() || prompt.user_template.is_empty() {
            return;
        }
        if let Some(existing) = self.custom_prompts.iter_mut().find(|p| p.id == prompt.id) {
            *existing = prompt;
        } else {
            self.custom_prompts.push(prompt);
        }
    }

    /// Removes a user custom prompt template by `id`, returning `true` if found.
    pub fn remove_custom_prompt(&mut self, id: &str) -> bool {
        let before = self.custom_prompts.len();
        self.custom_prompts.retain(|p| p.id != id);
        self.custom_prompts.len() < before
    }

    /// Cleans, deduplicates, and clamps all fields after deserialization or editing.
    pub fn sanitize(&mut self) {
        let mut seen_profiles = HashSet::with_capacity(self.profiles.len());
        self.profiles.retain_mut(|profile| {
            profile.sanitize();
            !profile.id.is_empty() && seen_profiles.insert(profile.id.clone())
        });

        self.active_profile_id = self
            .active_profile_id
            .take()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty() && self.profiles.iter().any(|p| p.id == *id));

        let mut seen_prompts = HashSet::with_capacity(self.custom_prompts.len());
        self.custom_prompts.retain_mut(|prompt| {
            prompt.sanitize();
            prompt.builtin = false;
            !prompt.id.is_empty()
                && !prompt.user_template.is_empty()
                && seen_prompts.insert(prompt.id.clone())
        });

        let mut seen_notebooks = HashSet::with_capacity(self.excluded_notebook_ids.len());
        self.excluded_notebook_ids
            .retain(|id| !id.as_str().trim().is_empty() && seen_notebooks.insert(id.clone()));

        self.output_language.sanitize();

        let mut seen_tags = HashSet::with_capacity(self.excluded_tags.len());
        self.excluded_tags.retain_mut(|tag| {
            *tag = tag.trim().to_owned();
            !tag.is_empty() && seen_tags.insert(tag.to_lowercase())
        });
    }

    /// Adds or removes a notebook ID from [`Self::excluded_notebook_ids`].
    pub fn set_notebook_excluded(&mut self, notebook_id: &ObjectId, excluded: bool) {
        if excluded {
            if !self.excluded_notebook_ids.iter().any(|id| id == notebook_id) {
                self.excluded_notebook_ids.push(notebook_id.clone());
            }
        } else {
            self.excluded_notebook_ids.retain(|id| id != notebook_id);
        }
    }

    /// Adds a tag (or nested prefix) to [`Self::excluded_tags`] using Unicode case-insensitive dedup.
    ///
    /// Returns `true` if inserted.
    pub fn add_excluded_tag(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        let lower = trimmed.to_lowercase();
        if self.excluded_tags.iter().any(|t| t.trim().to_lowercase() == lower) {
            return false;
        }
        self.excluded_tags.push(trimmed.to_owned());
        true
    }

    /// Removes a tag from [`Self::excluded_tags`] using Unicode case-insensitive matching.
    ///
    /// Returns `true` if any entry was removed.
    pub fn remove_excluded_tag(&mut self, raw: &str) -> bool {
        let target = raw.trim().to_lowercase();
        let before = self.excluded_tags.len();
        self.excluded_tags
            .retain(|t| t.trim().to_lowercase() != target);
        self.excluded_tags.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_endpoint_detection_blocks_remote_and_userinfo_bypass() {
        assert!(is_loopback_endpoint("http://127.0.0.1:11434"));
        assert!(is_loopback_endpoint("http://127.0.0.1:11434/v1"));
        assert!(is_loopback_endpoint("http://localhost:11434"));
        assert!(is_loopback_endpoint("https://LOCALHOST:8443/v1"));
        assert!(is_loopback_endpoint("http://[::1]:11434/api/chat"));
        assert!(is_loopback_endpoint("http://127.1.2.3:8080"));

        assert!(!is_loopback_endpoint("https://api.openai.com/v1"));
        assert!(!is_loopback_endpoint("http://192.168.1.10:11434"));
        assert!(!is_loopback_endpoint("http://localhost.evil.com:11434"));
        assert!(!is_loopback_endpoint("http://localhost@evil.com:11434"));
        assert!(!is_loopback_endpoint("ftp://127.0.0.1:11434"));
        assert!(!is_loopback_endpoint("not-a-url"));
        assert!(!is_loopback_endpoint("日本語abc"));
        assert!(!is_loopback_endpoint("中文地址123456"));
        assert!(is_loopback_endpoint("HTTP://127.0.0.1:11434"));
        assert!(is_loopback_endpoint("HTTPS://LOCALHOST:8443/v1"));
    }

    #[test]
    fn ai_settings_sanitize_deduplicates_and_clamps_bounds() {
        let mut settings = AiSettings {
            enabled: true,
            local_only: true,
            active_profile_id: Some("missing".to_owned()),
            profiles: vec![
                AiProviderProfile {
                    id: "  ollama-local ".to_owned(),
                    name: "  ".to_owned(),
                    kind: AiProviderKind::Ollama,
                    base_url: " http://127.0.0.1:11434/ ".to_owned(),
                    model: " ".to_owned(),
                    temperature: Some(9.5),
                    max_tokens: Some(0),
                    timeout_secs: 1,
                },
                AiProviderProfile {
                    id: "ollama-local".to_owned(),
                    name: "Duplicate".to_owned(),
                    kind: AiProviderKind::Ollama,
                    base_url: "http://127.0.0.1:11434".to_owned(),
                    model: "llama3".to_owned(),
                    temperature: Some(f32::NAN),
                    max_tokens: Some(500),
                    timeout_secs: 30,
                },
                AiProviderProfile {
                    id: "   ".to_owned(),
                    name: "Blank".to_owned(),
                    kind: AiProviderKind::OpenAiCompatible,
                    base_url: "https://api.openai.com/v1".to_owned(),
                    model: "gpt-4o".to_owned(),
                    temperature: None,
                    max_tokens: None,
                    timeout_secs: 60,
                },
            ],
            custom_prompts: vec![AiPromptTemplate {
                id: " p1 ".to_owned(),
                name: "".to_owned(),
                description: " desc ".to_owned(),
                system_prompt: " sys ".to_owned(),
                user_template: " {{content}} ".to_owned(),
                scope: AiPromptScope::Note,
                builtin: true,
            }],
            excluded_notebook_ids: vec![
                ObjectId::from("nb1"),
                ObjectId::from(" "),
                ObjectId::from("nb1"),
            ],
            excluded_tags: vec![
                " Secret ".to_owned(),
                "secret".to_owned(),
                "  ".to_owned(),
            ],
            ..AiSettings::default()
        };

        settings.sanitize();
        assert_eq!(settings.active_profile_id, None);
        assert_eq!(settings.profiles.len(), 1);
        let p = &settings.profiles[0];
        assert_eq!(p.id, "ollama-local");
        assert_eq!(p.name, "ollama-local");
        assert_eq!(p.base_url, "http://127.0.0.1:11434");
        assert_eq!(p.model, AiProviderKind::Ollama.default_model());
        assert_eq!(p.temperature, Some(2.0));
        assert_eq!(p.max_tokens, None);
        assert_eq!(p.timeout_secs, MIN_AI_TIMEOUT_SECS);
        assert!(p.local_only_compatible());

        assert_eq!(settings.custom_prompts.len(), 1);
        assert!(!settings.custom_prompts[0].builtin);
        assert_eq!(settings.custom_prompts[0].id, "p1");
        assert_eq!(settings.custom_prompts[0].name, "p1");
        assert_eq!(settings.excluded_notebook_ids, vec![ObjectId::from("nb1")]);
        assert_eq!(settings.excluded_tags, vec!["Secret".to_owned()]);
    }

    #[test]
    fn ai_output_language_and_unicode_exclusions_behave_cleanly() {
        assert_eq!(AiOutputLanguage::from_user_input("auto"), AiOutputLanguage::MatchSource);
        assert_eq!(
            AiOutputLanguage::from_user_input("follow"),
            AiOutputLanguage::FollowAppLocale
        );
        assert_eq!(
            AiOutputLanguage::from_user_input("follow-app"),
            AiOutputLanguage::FollowAppLocale
        );
        assert_eq!(
            AiOutputLanguage::from_user_input(" zh-TW "),
            AiOutputLanguage::specific("zh-TW")
        );

        let mut settings = AiSettings {
            output_language: AiOutputLanguage::Specific {
                code: "  ja  ".to_owned(),
            },
            ..AiSettings::default()
        };
        settings.sanitize();
        assert_eq!(settings.output_language.specific_code(), Some("ja"));

        assert!(settings.add_excluded_tag("Übung"));
        assert!(!settings.add_excluded_tag("übung"));
        assert!(settings.remove_excluded_tag("ÜBUNG"));
        assert!(settings.excluded_tags.is_empty());

        let nb = ObjectId::from("nb-priv");
        settings.set_notebook_excluded(&nb, true);
        settings.set_notebook_excluded(&nb, true);
        assert_eq!(settings.excluded_notebook_ids.len(), 1);
        settings.set_notebook_excluded(&nb, false);
        assert!(settings.excluded_notebook_ids.is_empty());
    }

    #[test]
    fn ai_background_task_enums_parse_and_round_trip() {
        for kind in [
            AiBgTaskKind::Tag,
            AiBgTaskKind::Summary,
            AiBgTaskKind::Title,
            AiBgTaskKind::Todos,
            AiBgTaskKind::Translate,
            AiBgTaskKind::Rewrite,
        ] {
            assert_eq!(AiBgTaskKind::parse_str(kind.as_str()), Some(kind));
        }
        assert_eq!(AiBgTaskKind::parse_str("polish"), Some(AiBgTaskKind::Rewrite));
        assert!(!AiBgTaskKind::Translate.tracks_note_state());
        assert!(!AiBgTaskKind::Rewrite.tracks_note_state());
        assert!(AiBgTaskKind::Tag.tracks_note_state());
        assert!(!AiBgTaskKind::Rewrite.requires_writable(false));
        assert!(AiBgTaskKind::Rewrite.requires_writable(true));
        assert!(!AiBgTaskKind::Translate.requires_writable(false));
        assert!(AiBgTaskKind::Translate.requires_writable(true));

        for st in [
            AiNoteTaskStatus::Pending,
            AiNoteTaskStatus::Succeeded,
            AiNoteTaskStatus::Failed,
        ] {
            assert_eq!(AiNoteTaskStatus::parse_str(st.as_str()), Some(st));
        }
        for jst in [
            AiJobStatus::Queued,
            AiJobStatus::Running,
            AiJobStatus::Completed,
            AiJobStatus::Failed,
        ] {
            assert_eq!(AiJobStatus::parse_str(jst.as_str()), Some(jst));
        }
    }
}
