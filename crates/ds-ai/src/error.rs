//! Error hierarchy and secret-redaction utilities for `ds-ai`.

use ds_types::{AiProviderKind, StorageError};
use thiserror::Error;

/// Errors returned by AI configuration, privacy gates, provider transport, and structured tasks.
#[derive(Debug, Error)]
pub enum AiError {
    /// AI features are disabled in `UserSetting::ai`.
    #[error("AI features are disabled in settings")]
    Disabled,
    /// No active provider profile is configured.
    #[error("no active AI provider profile configured")]
    NoActiveProfile,
    /// Note or content is encrypted and must never be sent to any AI model.
    #[error("AI operations are forbidden on encrypted notes")]
    EncryptedNoteForbidden,
    /// Note belongs to an excluded notebook or carries an excluded tag.
    #[error("note is excluded from AI processing: {0}")]
    ExcludedByPrivacyPolicy(String),
    /// Local-only privacy mode rejected a non-loopback endpoint URL.
    #[error("local-only mode blocks non-loopback endpoint: {base_url}")]
    LocalOnlyBlocked {
        /// Sanitized endpoint base URL that was rejected.
        base_url: String,
    },
    /// Required API key was not found in the credential vault or environment.
    #[error("API key not configured for provider {provider} (profile '{profile_id}')")]
    MissingApiKey {
        /// Provider wire protocol kind.
        provider: AiProviderKind,
        /// Profile identifier.
        profile_id: String,
    },
    /// Invalid provider configuration or endpoint URL.
    #[error("invalid AI configuration: {0}")]
    InvalidConfig(String),
    /// Requested prompt template identifier does not exist.
    #[error("prompt template not found: {0}")]
    PromptNotFound(String),
    /// Caller supplied empty or invalid input data.
    #[error("invalid AI input: {0}")]
    InvalidInput(String),
    /// Credential vault error while saving or loading API keys.
    #[error("credential vault error: {0}")]
    Vault(#[from] StorageError),
    /// HTTP transport or non-2xx API error (always redacted of API keys).
    #[error("AI HTTP request failed (status {status:?}): {message}")]
    Http {
        /// HTTP status code if a response was received.
        status: Option<u16>,
        /// Redacted error detail.
        message: String,
    },
    /// Provider returned a malformed or empty response payload.
    #[error("invalid AI provider response: {0}")]
    ProviderResponse(String),
    /// LLM output could not be parsed into the required structured JSON schema.
    #[error("failed to parse structured AI output: {0}")]
    ParseStructuredOutput(String),
}

impl AiError {
    /// Returns `true` when this error was raised by a privacy or local-only guard.
    #[must_use]
    pub const fn is_privacy_block(&self) -> bool {
        matches!(
            self,
            Self::EncryptedNoteForbidden
                | Self::ExcludedByPrivacyPolicy(_)
                | Self::LocalOnlyBlocked { .. }
        )
    }
}

/// Redacts an optional explicit `secret` as well as common API key/bearer token patterns from
/// diagnostic or provider error text so credentials never appear in errors or logs.
#[must_use]
pub fn redact_secret(text: &str, secret: Option<&str>) -> String {
    let mut out = text.to_owned();
    if let Some(raw) = secret {
        let trimmed = raw.trim();
        if trimmed.len() >= 3 {
            out = out.replace(trimmed, "[REDACTED]");
        }
    }
    out = redact_after_prefix_ci(&out, "bearer ");
    out = redact_after_prefix_ci(&out, "x-api-key:");
    out = redact_after_prefix_ci(&out, "x-goog-api-key:");
    out = redact_after_prefix_ci(&out, "api_key=");
    out = redact_after_prefix_ci(&out, "key=");
    out = redact_prefixed_token(&out, "sk-");
    out = redact_prefixed_token(&out, "AIza");
    out
}

fn is_token_delimiter(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}' | b'&' | b'<' | b'>'
        )
}

fn redact_after_prefix_ci(input: &str, prefix_lower: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find(prefix_lower) {
        let match_start = cursor + rel;
        let after_prefix = match_start + prefix_lower.len();
        result.push_str(&input[cursor..after_prefix]);

        let mut val_start = after_prefix;
        while val_start < bytes.len() && bytes[val_start].is_ascii_whitespace() {
            val_start += 1;
        }
        result.push_str(&input[after_prefix..val_start]);

        let mut val_end = val_start;
        while val_end < bytes.len() && !is_token_delimiter(bytes[val_end]) {
            val_end += 1;
        }
        if val_end > val_start {
            let token = &input[val_start..val_end];
            if token == "[REDACTED]" {
                result.push_str(token);
            } else {
                result.push_str("[REDACTED]");
            }
        }
        cursor = val_end;
    }
    result.push_str(&input[cursor..]);
    result
}

fn redact_prefixed_token(input: &str, token_prefix: &str) -> String {
    let bytes = input.as_bytes();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(rel) = input[cursor..].find(token_prefix) {
        let start = cursor + rel;
        // Require a non-alphanumeric boundary before the token prefix to avoid false positives.
        let at_boundary = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        if !at_boundary {
            let next = start + token_prefix.len();
            result.push_str(&input[cursor..next]);
            cursor = next;
            continue;
        }
        let mut end = start + token_prefix.len();
        while end < bytes.len() && !is_token_delimiter(bytes[end]) {
            end += 1;
        }
        if end - start >= token_prefix.len() + 6 {
            result.push_str(&input[cursor..start]);
            result.push_str("[REDACTED]");
        } else {
            result.push_str(&input[cursor..end]);
        }
        cursor = end;
    }
    result.push_str(&input[cursor..]);
    result
}

#[cfg(test)]
mod tests {
    use super::redact_secret;

    #[test]
    fn redacts_explicit_secret_and_common_key_patterns() {
        let msg = "failed auth with Bearer my-live-token-999 and key=abc123456&x=1 and sk-proj1234567890";
        let out = redact_secret(msg, Some("custom-secret-xyz"));
        assert!(!out.contains("my-live-token-999"));
        assert!(!out.contains("abc123456"));
        assert!(!out.contains("sk-proj1234567890"));
        assert!(out.contains("[REDACTED]"));

        let out2 = redact_secret("echo custom-secret-xyz failed", Some("custom-secret-xyz"));
        assert_eq!(out2, "echo [REDACTED] failed");
    }
}
