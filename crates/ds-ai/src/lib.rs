//! Unified AI provider client, prompt templates, diff engine, and structured note tasks
//! for `ds-note-rs`.
//!
//! This crate enforces `#![forbid(unsafe_code)]`, blocks all encrypted notes from ever leaving
//! the device, keeps API keys exclusively in [`ds_types::VaultStore`] (or environment variables),
//! and enforces `local_only` loopback-only endpoints when enabled.

#![forbid(unsafe_code)]

pub mod config;
pub mod diff;
pub mod error;
pub mod prompts;
pub mod provider;
pub mod tasks;

pub use config::{
    GENERIC_AI_API_KEY_ENV, VAULT_API_KEY_PREFIX, clear_api_key, ensure_conflict_not_encrypted,
    ensure_content_not_encrypted, ensure_note_ai_allowed, has_api_key, is_note_encrypted,
    load_api_key, resolve_api_key, resolve_api_key_with_env, save_api_key, validate_endpoint_url,
    vault_api_key_account,
};
pub use diff::{
    TextDiffKind, TextDiffLine, TextDiffSummary, diff_text_lines, format_unified_diff,
    summarize_diff,
};
pub use error::{AiError, redact_secret};
pub use prompts::{
    PromptVariables, all_prompts, builtin_prompts, find_prompt, prompts_for_scope,
    render_prompt_template, render_user_prompt,
};
pub use provider::{
    AiClient, ChatMessage, ChatRequest, ChatResponse, ChatRole, ChatUsage, ConnectionTestResult,
};
pub use tasks::{
    AiConflictMerge, AiExtractedTodo, AiRewriteResult, AiSmartQueryCatalog, AiSmartQueryDraft,
    AiSynthesizedNote, AiTagSuggestion, AiTitleSummary, extract_json_value, extract_todos,
    generate_title, generate_title_and_summary, merge_conflict, natural_language_to_smart_query,
    rewrite_text, run_note_prompt, run_text_prompt, suggest_tags_and_notebook, summarize_note,
    synthesize_notes,
};
