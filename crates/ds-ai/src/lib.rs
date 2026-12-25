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
pub mod language;
pub mod prompts;
pub mod prompts_i18n;
pub mod provider;
pub mod tasks;
pub mod web_clip;

pub use config::{
    AiExclusionMatcher, GENERIC_AI_API_KEY_ENV, VAULT_API_KEY_PREFIX,
    check_note_metadata_ai_allowed, clear_api_key, ensure_conflict_not_encrypted,
    ensure_content_not_encrypted, ensure_note_ai_allowed, has_api_key, is_note_encrypted,
    load_api_key, resolve_api_key, resolve_api_key_with_env, save_api_key, validate_endpoint_url,
    vault_api_key_account,
};
pub use diff::{
    TextDiffKind, TextDiffLine, TextDiffSummary, diff_text_lines, format_unified_diff,
    summarize_diff,
};
pub use error::{AiError, redact_secret};
pub use language::{
    AI_SUMMARY_MARKER, AiLanguageSpec, AiScriptFamily, AiTaskContext, AiTranslateOptions,
    detect_text_script_family, is_ai_summary_callout_text, localized_summary_heading,
    strip_leading_ai_summary_markdown,
};
pub use prompts::{
    AiPromptSummary, PromptVariables, all_prompt_summaries_for_locale, all_prompts,
    all_prompts_for_locale, build_translation_prompt, builtin_prompts, builtin_prompts_for_locale,
    find_prompt, localize_prompt_template, prompts_for_scope, prompts_for_scope_for_locale,
    render_prompt_template, render_user_prompt,
};
pub use prompts_i18n::localized_prompt_meta;
pub use provider::{
    AiClient, ChatMessage, ChatRequest, ChatResponse, ChatRole, ChatUsage, ConnectionTestResult,
};
pub use tasks::{
    AiConflictMerge, AiExtractedTodo, AiRewriteResult, AiSmartQueryCatalog, AiSmartQueryDraft,
    AiSynthesizedNote, AiTagSuggestion, AiTitleSummary, extract_json_value, extract_todos,
    extract_todos_with_context, generate_title, generate_title_and_summary,
    generate_title_and_summary_with_context, generate_title_with_context, merge_conflict,
    merge_conflict_with_context, natural_language_to_smart_query,
    natural_language_to_smart_query_with_context, rewrite_note_with_context, rewrite_text,
    rewrite_text_with_context,
    run_note_prompt, run_note_prompt_with_context, run_text_prompt, run_text_prompt_with_context,
    suggest_tags_and_notebook, suggest_tags_and_notebook_with_context, summarize_note,
    summarize_note_with_context, synthesize_notes, synthesize_notes_with_context, translate_note,
    translate_text,
};
pub use web_clip::{
    AiOrganizedWebNote, DEFAULT_WEB_FETCH_TIMEOUT_SECS, DEFAULT_WEB_MAX_REDIRECTS,
    ExtractedWebPage, MAX_WEB_CONTENT_CHARS, MAX_WEB_FETCH_BYTES, ParsedWebUrls, WebFetchConfig,
    WebOrganizeDestination, WebOrganizeOptions, build_fallback_organized_note,
    build_web_http_client, build_web_note_markdown, extract_webpage_content, fetch_webpage,
    fetch_webpage_with_client, filter_ai_candidate_notebooks, organize_webpage_with_context,
    parse_web_urls, sanitize_url_for_display, validate_web_url,
};
