//! Credential vault helpers, endpoint validation, and privacy guards for `ds-ai`.

use crate::error::AiError;
use ds_core::crypto::is_salted_ciphertext;
use ds_types::{
    AiProviderProfile, AiSettings, ConflictInfo, Note, ObjectId, VaultStore, is_loopback_endpoint,
};
use std::collections::HashSet;
use url::{Host, Url};
use zeroize::Zeroizing;

/// Deterministic vault account prefix used to store AI provider API keys in [`VaultStore`].
pub const VAULT_API_KEY_PREFIX: &str = "ai_api_key:";

/// Generic environment variable fallback checked after provider-specific variables.
pub const GENERIC_AI_API_KEY_ENV: &str = "DS_AI_API_KEY";

/// Returns the deterministic [`VaultStore`] account key for a provider `profile_id`.
#[must_use]
pub fn vault_api_key_account(profile_id: &str) -> String {
    format!("{VAULT_API_KEY_PREFIX}{}", profile_id.trim())
}

fn validated_account(profile_id: &str) -> Result<String, AiError> {
    let trimmed = profile_id.trim();
    if trimmed.is_empty() {
        return Err(AiError::InvalidConfig(
            "provider profile_id must not be empty".to_owned(),
        ));
    }
    Ok(vault_api_key_account(trimmed))
}

/// Saves an API key into `vault` under `ai_api_key:<profile_id>`.
///
/// Passing an empty or whitespace-only `api_key` clears the stored key instead.
///
/// # Errors
/// Returns [`AiError::InvalidConfig`] if `profile_id` is blank, or [`AiError::Vault`] if
/// the underlying vault write fails.
pub fn save_api_key(vault: &dyn VaultStore, profile_id: &str, api_key: &str) -> Result<(), AiError> {
    let account = validated_account(profile_id)?;
    let trimmed = api_key.trim();
    vault.save_secret(&account, trimmed)?;
    Ok(())
}

/// Loads an API key for `profile_id` from `vault`.
///
/// Empty/cleared entries are normalized to `Ok(None)`.
///
/// # Errors
/// Returns [`AiError::InvalidConfig`] if `profile_id` is blank, or [`AiError::Vault`] on vault failure.
pub fn load_api_key(vault: &dyn VaultStore, profile_id: &str) -> Result<Option<String>, AiError> {
    let account = validated_account(profile_id)?;
    let secret = vault.load_secret(&account)?;
    Ok(secret
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty()))
}

/// Clears any saved API key for `profile_id` in `vault`.
///
/// # Errors
/// Returns [`AiError::InvalidConfig`] if `profile_id` is blank, or [`AiError::Vault`] on vault failure.
pub fn clear_api_key(vault: &dyn VaultStore, profile_id: &str) -> Result<(), AiError> {
    let account = validated_account(profile_id)?;
    vault.save_secret(&account, "")?;
    Ok(())
}

/// Returns `true` when `vault` currently holds a non-empty API key for `profile_id`.
///
/// # Errors
/// Returns [`AiError::InvalidConfig`] or [`AiError::Vault`] on failure.
pub fn has_api_key(vault: &dyn VaultStore, profile_id: &str) -> Result<bool, AiError> {
    Ok(load_api_key(vault, profile_id)?.is_some())
}

/// Resolves an API key for `profile`, preferring [`VaultStore`] and falling back to
/// provider-specific environment variables (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`,
/// `GEMINI_API_KEY`, `OLLAMA_API_KEY`) and finally `DS_AI_API_KEY`.
///
/// # Errors
/// Returns [`AiError::InvalidConfig`] or [`AiError::Vault`] if reading the vault fails.
pub fn resolve_api_key(
    vault: Option<&dyn VaultStore>,
    profile: &AiProviderProfile,
) -> Result<Option<Zeroizing<String>>, AiError> {
    resolve_api_key_with_env(vault, profile, |name| std::env::var(name).ok())
}

/// Resolves an API key using a caller-provided environment lookup closure (useful for tests
/// without mutating process environment variables).
///
/// # Errors
/// Returns [`AiError::InvalidConfig`] or [`AiError::Vault`] if reading the vault fails.
pub fn resolve_api_key_with_env<F>(
    vault: Option<&dyn VaultStore>,
    profile: &AiProviderProfile,
    env_get: F,
) -> Result<Option<Zeroizing<String>>, AiError>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(store) = vault
        && let Some(key) = load_api_key(store, &profile.id)?
    {
        return Ok(Some(Zeroizing::new(key)));
    }
    for var_name in [profile.kind.env_api_key_var(), GENERIC_AI_API_KEY_ENV] {
        if let Some(val) = env_get(var_name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok(Some(Zeroizing::new(trimmed.to_owned())));
            }
        }
    }
    Ok(None)
}

/// Returns `true` if `note` is marked encrypted or its body is OpenSSL `Salted__` ciphertext.
#[must_use]
pub fn is_note_encrypted(note: &Note) -> bool {
    note.encrypt || is_salted_ciphertext(&note.content)
}

/// Rejects raw content that appears to be OpenSSL `Salted__` ciphertext.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`] when `content` looks like salted ciphertext.
pub fn ensure_content_not_encrypted(content: &str) -> Result<(), AiError> {
    if is_salted_ciphertext(content) {
        return Err(AiError::EncryptedNoteForbidden);
    }
    Ok(())
}

fn tag_matches_excluded_lower(tag_lower: &str, ex_lower: &str) -> bool {
    tag_lower == ex_lower
        || tag_lower
            .strip_prefix(ex_lower)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Precomputed privacy exclusion matcher for batch scans across many notes.
pub struct AiExclusionMatcher<'a> {
    excluded_notebooks: HashSet<&'a ObjectId>,
    excluded_tags_lower: Vec<String>,
}

impl<'a> AiExclusionMatcher<'a> {
    /// Builds a matcher by indexing excluded notebook IDs and lowercasing excluded tags once.
    #[must_use]
    pub fn from_settings(settings: &'a AiSettings) -> Self {
        let excluded_notebooks = settings.excluded_notebook_ids.iter().collect();
        let excluded_tags_lower = settings
            .excluded_tags
            .iter()
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        Self {
            excluded_notebooks,
            excluded_tags_lower,
        }
    }

    /// Returns `true` when `parent_id` or any tag matches the exclusion policy.
    #[must_use]
    pub fn is_metadata_excluded(&self, parent_id: &ObjectId, tags: &[String]) -> bool {
        if self.excluded_notebooks.contains(parent_id) {
            return true;
        }
        if self.excluded_tags_lower.is_empty() {
            return false;
        }
        for note_tag in tags {
            let tag_lower = note_tag.trim().to_lowercase();
            if self
                .excluded_tags_lower
                .iter()
                .any(|ex| tag_matches_excluded_lower(&tag_lower, ex))
            {
                return true;
            }
        }
        false
    }
}

/// Verifies that note metadata (`parent_id` and `tags`) complies with configured notebook/tag exclusions.
///
/// # Errors
/// Returns [`AiError::ExcludedByPrivacyPolicy`] if `parent_id` is in
/// `settings.excluded_notebook_ids` or any tag matches `settings.excluded_tags` (exact or nested
/// `prefix/...` match, case-insensitive).
pub fn check_note_metadata_ai_allowed(
    parent_id: &ObjectId,
    tags: &[String],
    settings: &AiSettings,
) -> Result<(), AiError> {
    if settings
        .excluded_notebook_ids
        .iter()
        .any(|excluded| excluded == parent_id)
    {
        return Err(AiError::ExcludedByPrivacyPolicy(format!(
            "notebook '{parent_id}' is excluded"
        )));
    }
    if settings.excluded_tags.is_empty() {
        return Ok(());
    }
    let excluded_lower: Vec<(&str, String)> = settings
        .excluded_tags
        .iter()
        .filter_map(|excluded| {
            let ex_lower = excluded.trim().to_lowercase();
            (!ex_lower.is_empty()).then_some((excluded.as_str(), ex_lower))
        })
        .collect();
    if excluded_lower.is_empty() {
        return Ok(());
    }
    for note_tag in tags {
        let tag_lower = note_tag.trim().to_lowercase();
        for &(excluded, ref ex_lower) in &excluded_lower {
            if tag_matches_excluded_lower(&tag_lower, ex_lower) {
                return Err(AiError::ExcludedByPrivacyPolicy(format!(
                    "tag '{note_tag}' matches excluded tag '{excluded}'"
                )));
            }
        }
    }
    Ok(())
}

/// Verifies that `note` is allowed to be processed by AI under both the unconditional
/// encrypted-note prohibition and user-configured notebook/tag exclusions.
///
/// # Errors
/// - Returns [`AiError::EncryptedNoteForbidden`] if `note.encrypt` is `true` or `note.content`
///   is salted ciphertext.
/// - Returns [`AiError::ExcludedByPrivacyPolicy`] if `note.parent_id` is in
///   `settings.excluded_notebook_ids` or any tag matches `settings.excluded_tags` (exact or nested
///   `prefix/...` match, case-insensitive).
pub fn ensure_note_ai_allowed(note: &Note, settings: &AiSettings) -> Result<(), AiError> {
    if is_note_encrypted(note) {
        return Err(AiError::EncryptedNoteForbidden);
    }
    check_note_metadata_ai_allowed(&note.parent_id, &note.tags, settings)
}

/// Rejects a [`ConflictInfo`] if either the local or server body is encrypted ciphertext.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`] if either side contains salted ciphertext.
pub fn ensure_conflict_not_encrypted(conflict: &ConflictInfo) -> Result<(), AiError> {
    ensure_content_not_encrypted(&conflict.local_content)?;
    ensure_content_not_encrypted(&conflict.server_content)?;
    Ok(())
}

/// Validates an AI provider endpoint URL and enforces `local_only` loopback restriction.
///
/// # Errors
/// - Returns [`AiError::InvalidConfig`] for malformed URLs, non-HTTP(S) schemes, or embedded
///   URL credentials (`user:pass@host`).
/// - Returns [`AiError::LocalOnlyBlocked`] when `local_only == true` and the host is not loopback.
pub fn validate_endpoint_url(base_url: &str, local_only: bool) -> Result<Url, AiError> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return Err(AiError::InvalidConfig(
            "provider base_url must not be empty".to_owned(),
        ));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| AiError::InvalidConfig(format!("invalid base_url '{trimmed}': {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AiError::InvalidConfig(format!(
            "unsupported base_url scheme '{}': expected http or https",
            parsed.scheme()
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AiError::InvalidConfig(
            "base_url must not embed credentials".to_owned(),
        ));
    }
    let Some(host) = parsed.host() else {
        return Err(AiError::InvalidConfig(
            "base_url must include a host".to_owned(),
        ));
    };

    if local_only {
        let host_is_loopback = match host {
            Host::Domain(domain) => {
                domain.eq_ignore_ascii_case("localhost")
                    || domain.eq_ignore_ascii_case("localhost.")
            }
            Host::Ipv4(ip) => ip.is_loopback(),
            Host::Ipv6(ip) => ip.is_loopback(),
        };
        if !host_is_loopback || !is_loopback_endpoint(trimmed) {
            return Err(AiError::LocalOnlyBlocked {
                base_url: trimmed.to_owned(),
            });
        }
    }
    Ok(parsed)
}
