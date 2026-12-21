//! Structured AI note workflows with encrypted-note privacy gates and robust JSON parsing.

use crate::config::{
    ensure_conflict_not_encrypted, ensure_content_not_encrypted, ensure_note_ai_allowed,
};
use crate::diff::{TextDiffLine, TextDiffSummary, diff_text_lines, summarize_diff};
use crate::error::AiError;
use crate::language::{AiLanguageSpec, AiTaskContext, AiTranslateOptions};
use crate::prompts::{PromptVariables, build_translation_prompt, render_user_prompt};
use crate::provider::{AiClient, ChatMessage, ChatRequest};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use ds_core::export::html_to_markdown;
use ds_core::html_plain::html_to_plain_text;
use ds_core::markdown::markdown_to_note_html;
use ds_types::{
    AiPromptScope, AiPromptTemplate, AiSettings, ConflictInfo, DateField, Note, ObjectId,
    SearchQuery, TodoPriority,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// Maximum number of characters sent per note to avoid blowing past model context limits.
const MAX_NOTE_CONTEXT_CHARS: usize = 32_000;
/// Total character budget across all source notes combined during multi-note synthesis.
const MAX_SYNTHESIS_TOTAL_CHARS: usize = 48_000;

fn append_language_directive(base: &str, ctx: &AiTaskContext, fields_label: &str) -> String {
    format!("{base} {}", ctx.language_directive(fields_label))
}

/// Result of an inline/full-note rewrite or custom prompt run (`#8` / `#10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiRewriteResult {
    /// Original input text.
    pub original: String,
    /// Model-proposed replacement text.
    pub proposed: String,
    /// Line-by-line LCS diff from `original` to `proposed`.
    pub diff: Vec<TextDiffLine>,
    /// Summary counts of added, removed, and unchanged lines.
    pub summary: TextDiffSummary,
    /// `true` when the provider stopped due to output token limits (`length` / `max_tokens` / `MAX_TOKENS`).
    #[serde(default)]
    pub truncated: bool,
    /// `true` when the source note input exceeded `MAX_NOTE_CONTEXT_CHARS` and was truncated before sending.
    #[serde(default)]
    pub input_truncated: bool,
    /// Provider finish/stop reason reported for this completion, if any.
    #[serde(default)]
    pub finish_reason: Option<String>,
}

impl AiRewriteResult {
    /// Returns `true` when either the input was truncated before sending or the output hit token limits.
    #[must_use]
    pub const fn is_truncated(&self) -> bool {
        self.truncated || self.input_truncated
    }
}

/// Generated title, TL;DR summary, and key bullet points for a note (`#13`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiTitleSummary {
    /// Suggested concise note title.
    pub title: String,
    /// Concise TL;DR paragraph.
    pub summary: String,
    /// Key takeaways extracted from the note.
    pub key_points: Vec<String>,
}

/// Suggested tags and optional target notebook for a note (`#12`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiTagSuggestion {
    /// Matched tags that already exist in the user's tag catalog (prioritizing nested `a/b/c`).
    pub existing_tags: Vec<String>,
    /// Newly proposed tags not yet in the user's catalog.
    pub new_tags: Vec<String>,
    /// Validated existing notebook ID if a move is recommended.
    pub suggested_notebook_id: Option<ObjectId>,
    /// Canonical title of the suggested notebook.
    pub suggested_notebook_title: Option<String>,
    /// Brief explanation of why these tags / notebook fit.
    pub rationale: String,
}

/// Single action item extracted from a note (`#11`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiExtractedTodo {
    /// Actionable task title.
    pub title: String,
    /// Normalized Note Station task priority.
    pub priority: TodoPriority,
    /// Optional due date Unix epoch seconds (UTC).
    pub due_date: Option<i64>,
    /// Optional checklist subtasks.
    pub subtasks: Vec<String>,
    /// Optional context / notes for the task.
    pub comment: String,
}

/// Synthesized note draft generated from multiple source notes (`#9`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSynthesizedNote {
    /// Suggested title for the new note.
    pub title: String,
    /// Generated Markdown body.
    pub markdown: String,
    /// Suggested tags for the synthesized note.
    pub suggested_tags: Vec<String>,
}

/// AI-assisted conflict merge proposal for a Synology `1064` version conflict (`#14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConflictMerge {
    /// Merged note title.
    pub merged_title: String,
    /// Merged note body in Markdown.
    pub merged_markdown: String,
    /// Merged note body rendered to sanitized Note Station HTML.
    pub merged_html: String,
    /// Short summary explaining how local and server edits were combined.
    pub summary: String,
    /// Line diff comparing local Markdown to `merged_markdown`.
    pub diff_vs_local: Vec<TextDiffLine>,
    /// Line diff comparing server Markdown to `merged_markdown`.
    pub diff_vs_server: Vec<TextDiffLine>,
}

/// Workspace catalog supplied to [`natural_language_to_smart_query`] for strict validation (`#6`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSmartQueryCatalog {
    /// Available `(notebook_id, notebook_title)` pairs.
    pub notebooks: Vec<(ObjectId, String)>,
    /// Available tag titles.
    pub tags: Vec<String>,
    /// Available stack names.
    pub stacks: Vec<String>,
}

/// Generated smart notebook draft with validated [`SearchQuery`] (`#6`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSmartQueryDraft {
    /// Suggested smart notebook title.
    pub title: String,
    /// Validated search predicate ready for `NoteStore::search_notes` and `SmartNotebook`.
    pub query: SearchQuery,
    /// Human-readable explanation of the generated filter criteria.
    pub explanation: String,
}

/// Extracts and parses a JSON value from LLM output, stripping optional Markdown code fences
/// (` ```json ... ``` `) and surrounding prose.
///
/// # Errors
/// Returns [`AiError::ParseStructuredOutput`] if no valid JSON object or array can be extracted.
pub fn extract_json_value(raw: &str) -> Result<Value, AiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AiError::ParseStructuredOutput(
            "empty model response".to_owned(),
        ));
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return Ok(val);
    }

    // Try fenced code blocks first (` ```json ... ``` ` or ` ``` ... ``` `).
    let mut scan = trimmed;
    while let Some(open_idx) = scan.find("```") {
        let after_open = &scan[open_idx + 3..];
        let body_start = after_open.find('\n').map_or(0, |n| n + 1);
        let body_rest = &after_open[body_start..];
        if let Some(close_idx) = body_rest.find("```") {
            let candidate = body_rest[..close_idx].trim();
            if let Ok(val) = serde_json::from_str::<Value>(candidate) {
                return Ok(val);
            }
            scan = &body_rest[close_idx + 3..];
        } else {
            break;
        }
    }

    // Fallback: locate the first balanced top-level JSON object or array.
    if let Some(slice) = find_balanced_json_slice(trimmed)
        && let Ok(val) = serde_json::from_str::<Value>(slice)
    {
        return Ok(val);
    }

    let preview: String = trimmed.chars().take(180).collect();
    Err(AiError::ParseStructuredOutput(format!(
        "could not extract valid JSON from response: {preview}"
    )))
}

fn find_balanced_json_slice(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let start = bytes.iter().position(|&b| b == b'{' || b == b'[')?;
    let mut stack: Vec<u8> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => stack.push(b'}'),
            b'[' => stack.push(b']'),
            b'}' | b']' => {
                if stack.last() == Some(&b) {
                    stack.pop();
                    if stack.is_empty() {
                        return Some(&s[start..=i]);
                    }
                } else {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_fence_prefix(trimmed: &str) -> Option<(char, usize, &str)> {
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b as char == ch).count();
    if len < 3 {
        return None;
    }
    let rest = &trimmed[len..];
    // Per CommonMark, backtick fence info strings cannot contain backticks.
    if ch == '`' && rest.contains('`') {
        return None;
    }
    Some((ch, len, rest))
}

fn is_closing_fence_line(trimmed: &str, ch: char, min_len: usize) -> bool {
    let len = trimmed.bytes().take_while(|&b| b as char == ch).count();
    len >= min_len && trimmed[len..].trim().is_empty()
}

fn strip_outer_text_fence(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    let lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() < 2 {
        return trimmed.to_owned();
    }
    let Some((fence_ch, fence_len, info_raw)) = parse_fence_prefix(lines[0].trim_start()) else {
        return trimmed.to_owned();
    };
    let lang = info_raw.trim().to_ascii_lowercase();
    if !matches!(lang.as_str(), "" | "markdown" | "md" | "text" | "txt") {
        return trimmed.to_owned();
    }
    if !is_closing_fence_line(lines[lines.len() - 1].trim(), fence_ch, fence_len) {
        return trimmed.to_owned();
    }
    let inner_lines = &lines[1..lines.len() - 1];
    let inner_joined = inner_lines.join("\n");

    let safe_to_unwrap = if fence_len >= 4 {
        !inner_lines
            .iter()
            .any(|line| is_closing_fence_line(line.trim(), fence_ch, fence_len))
    } else if matches!(lang.as_str(), "markdown" | "md" | "text" | "txt") {
        let mut open_fence: Option<(char, usize)> = None;
        let mut premature_close = false;
        for line in inner_lines {
            let t = line.trim();
            if let Some((oc, olen)) = open_fence {
                if is_closing_fence_line(t, oc, olen) {
                    open_fence = None;
                }
            } else if is_closing_fence_line(t, fence_ch, fence_len) {
                premature_close = true;
                break;
            } else if let Some((ch, len, _)) = parse_fence_prefix(t) {
                open_fence = Some((ch, len));
            }
        }
        !premature_close && open_fence.is_none()
    } else {
        !inner_joined.contains("```") && !inner_joined.contains("~~~")
    };

    if safe_to_unwrap {
        inner_joined.trim_matches('\n').to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("\n...[truncated]");
    out
}

fn note_body_as_markdown_checked(note: &Note) -> (String, bool) {
    let md = html_to_markdown(&note.content);
    let effective = if md.trim().is_empty() {
        html_to_plain_text(&note.content)
    } else {
        md
    };
    let trimmed = effective.trim();
    let was_truncated = trimmed.chars().count() > MAX_NOTE_CONTEXT_CHARS;
    (truncate_chars(trimmed, MAX_NOTE_CONTEXT_CHARS), was_truncated)
}

fn note_body_as_markdown(note: &Note) -> String {
    note_body_as_markdown_checked(note).0
}

fn sanitize_single_line_title(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let stripped = collapsed.trim().trim_matches('"').trim_matches('#').trim();
    stripped.chars().take(max_chars).collect()
}

/// Runs a prompt template against `original_text` (or editor selection) and computes a line diff.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`] if `original_text` is salted ciphertext,
/// [`AiError::InvalidInput`] if `original_text` is empty, or provider errors.
pub async fn run_text_prompt(
    client: &AiClient,
    prompt: &AiPromptTemplate,
    original_text: &str,
    note_title: Option<&str>,
) -> Result<AiRewriteResult, AiError> {
    run_text_prompt_with_context(
        client,
        prompt,
        original_text,
        note_title,
        &AiTaskContext::default(),
    )
    .await
}

/// Runs a prompt template against `original_text` with multilingual/timezone [`AiTaskContext`].
///
/// For non-built-in prompts when `ctx.output_language` is set, appends an output-language
/// instruction so generated prose matches user language preference.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::InvalidInput`], or provider errors.
pub async fn run_text_prompt_with_context(
    client: &AiClient,
    prompt: &AiPromptTemplate,
    original_text: &str,
    note_title: Option<&str>,
    ctx: &AiTaskContext,
) -> Result<AiRewriteResult, AiError> {
    run_text_prompt_inner(client, prompt, original_text, note_title, ctx, !prompt.builtin).await
}

async fn run_text_prompt_inner(
    client: &AiClient,
    prompt: &AiPromptTemplate,
    original_text: &str,
    note_title: Option<&str>,
    ctx: &AiTaskContext,
    apply_output_language: bool,
) -> Result<AiRewriteResult, AiError> {
    ensure_content_not_encrypted(original_text)?;
    if original_text.trim().is_empty() {
        return Err(AiError::InvalidInput(
            "input text must not be empty".to_owned(),
        ));
    }

    let language_var = ctx
        .output_language
        .as_ref()
        .map(AiLanguageSpec::prompt_descriptor)
        .or_else(|| ctx.app_locale.map(|loc| loc.ai_language_descriptor()))
        .unwrap_or_else(|| "the same language as the input".to_owned());

    let vars = PromptVariables {
        content: original_text.to_owned(),
        selection: original_text.to_owned(),
        title: note_title.unwrap_or_default().to_owned(),
        notes: String::new(),
        language: language_var,
    };
    let user_msg = render_user_prompt(&prompt.user_template, &vars);
    let mut system_msg = if prompt.system_prompt.trim().is_empty() {
        "You are a precise note writing assistant. Follow the user's instruction carefully and return ONLY the resulting text without preamble."
            .to_owned()
    } else {
        prompt.system_prompt.clone()
    };
    if apply_output_language && ctx.output_language.is_some() {
        system_msg = append_language_directive(&system_msg, ctx, "the resulting text");
    }

    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system_msg), ChatMessage::user(user_msg)],
            temperature: None,
            max_tokens: None,
            json_mode: false,
        })
        .await?;

    let proposed = strip_outer_text_fence(&resp.content);
    if proposed.trim().is_empty() {
        let reason = resp
            .finish_reason
            .as_deref()
            .map(|r| format!(" (finish_reason: {r})"))
            .unwrap_or_default();
        return Err(AiError::ProviderResponse(format!(
            "AI returned empty rewrite text{reason}"
        )));
    }
    let diff = diff_text_lines(original_text, &proposed);
    let summary = summarize_diff(&diff);
    Ok(AiRewriteResult {
        original: original_text.to_owned(),
        proposed,
        diff,
        summary,
        truncated: resp.truncated,
        input_truncated: false,
        finish_reason: resp.finish_reason,
    })
}

/// Rewrites `original_text` using an ad-hoc natural-language `instruction` (`#8`).
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::InvalidInput`], or provider errors.
pub async fn rewrite_text(
    client: &AiClient,
    instruction: &str,
    original_text: &str,
    note_title: Option<&str>,
) -> Result<AiRewriteResult, AiError> {
    rewrite_text_with_context(
        client,
        instruction,
        original_text,
        note_title,
        &AiTaskContext::default(),
    )
    .await
}

/// Rewrites `original_text` using an ad-hoc instruction and multilingual [`AiTaskContext`].
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::InvalidInput`], or provider errors.
pub async fn rewrite_text_with_context(
    client: &AiClient,
    instruction: &str,
    original_text: &str,
    note_title: Option<&str>,
    ctx: &AiTaskContext,
) -> Result<AiRewriteResult, AiError> {
    ensure_content_not_encrypted(instruction)?;
    let trimmed_inst = instruction.trim();
    if trimmed_inst.is_empty() {
        return Err(AiError::InvalidInput(
            "rewrite instruction must not be empty".to_owned(),
        ));
    }
    let system_prompt = "You are a precise writing assistant. Preserve the language and Markdown structure unless the user instruction requests another target language. Return ONLY the rewritten text without extra commentary."
        .to_owned();
    let adhoc = AiPromptTemplate {
        id: "adhoc_rewrite".to_owned(),
        name: "Custom Instruction".to_owned(),
        description: String::new(),
        system_prompt,
        user_template: trimmed_inst.to_owned(),
        scope: AiPromptScope::Any,
        builtin: false,
    };
    run_text_prompt_inner(client, &adhoc, original_text, note_title, ctx, false).await
}

/// Translates `original_text` into `target` across any supported or custom language while
/// keeping Markdown formatting, code blocks, URLs, and tags intact.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::InvalidInput`], or provider errors.
pub async fn translate_text(
    client: &AiClient,
    original_text: &str,
    target: &AiLanguageSpec,
    note_title: Option<&str>,
    options: &AiTranslateOptions,
) -> Result<AiRewriteResult, AiError> {
    if let Some(glossary) = &options.glossary_hint {
        ensure_content_not_encrypted(glossary)?;
    }
    if let Some(tone) = &options.tone {
        ensure_content_not_encrypted(tone)?;
    }
    let prompt = build_translation_prompt(target, options);
    let ctx = AiTaskContext::default().with_output_language(Some(target.clone()));
    run_text_prompt_inner(client, &prompt, original_text, note_title, &ctx, false).await
}

/// Translates an entire [`Note`] after enforcing encryption and privacy-policy checks.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::ExcludedByPrivacyPolicy`],
/// [`AiError::InvalidInput`], or provider errors.
pub async fn translate_note(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    target: &AiLanguageSpec,
    options: &AiTranslateOptions,
) -> Result<AiRewriteResult, AiError> {
    ensure_note_ai_allowed(note, settings)?;
    let (markdown, input_truncated) = note_body_as_markdown_checked(note);
    let mut res = translate_text(client, &markdown, target, Some(&note.title), options).await?;
    if input_truncated {
        res.input_truncated = true;
        res.truncated = true;
    }
    Ok(res)
}

/// Runs a prompt template against a full [`Note`] after enforcing privacy and encryption checks.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::ExcludedByPrivacyPolicy`], or provider errors.
pub async fn run_note_prompt(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    prompt: &AiPromptTemplate,
) -> Result<AiRewriteResult, AiError> {
    run_note_prompt_with_context(client, settings, note, prompt, &AiTaskContext::default()).await
}

/// Runs a prompt template against a full [`Note`] with explicit [`AiTaskContext`].
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::ExcludedByPrivacyPolicy`], or provider errors.
pub async fn run_note_prompt_with_context(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    prompt: &AiPromptTemplate,
    ctx: &AiTaskContext,
) -> Result<AiRewriteResult, AiError> {
    ensure_note_ai_allowed(note, settings)?;
    let (markdown, input_truncated) = note_body_as_markdown_checked(note);
    let mut res = run_text_prompt_with_context(client, prompt, &markdown, Some(&note.title), ctx).await?;
    if input_truncated {
        res.input_truncated = true;
        res.truncated = true;
    }
    Ok(res)
}

/// Rewrites an entire [`Note`] using an ad-hoc instruction after enforcing privacy,
/// encryption, and context-length truncation checks.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::ExcludedByPrivacyPolicy`],
/// [`AiError::InvalidInput`], or provider errors.
pub async fn rewrite_note_with_context(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    instruction: &str,
    ctx: &AiTaskContext,
) -> Result<AiRewriteResult, AiError> {
    ensure_note_ai_allowed(note, settings)?;
    let (markdown, input_truncated) = note_body_as_markdown_checked(note);
    let mut res =
        rewrite_text_with_context(client, instruction, &markdown, Some(&note.title), ctx).await?;
    if input_truncated {
        res.input_truncated = true;
        res.truncated = true;
    }
    Ok(res)
}

/// Generates a concise title, TL;DR summary, and key points for `note` (`#13`).
///
/// # Errors
/// Returns privacy, input validation, HTTP, or JSON parsing errors.
pub async fn generate_title_and_summary(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
) -> Result<AiTitleSummary, AiError> {
    generate_title_and_summary_with_context(client, settings, note, &AiTaskContext::default())
        .await
}

/// Generates a concise title, summary, and key points using multilingual [`AiTaskContext`].
///
/// # Errors
/// Returns privacy, input validation, HTTP, or JSON parsing errors.
pub async fn generate_title_and_summary_with_context(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    ctx: &AiTaskContext,
) -> Result<AiTitleSummary, AiError> {
    ensure_note_ai_allowed(note, settings)?;
    let body = note_body_as_markdown(note);
    if body.is_empty() && note.title.trim().is_empty() {
        return Err(AiError::InvalidInput(
            "note has no title or content to summarize".to_owned(),
        ));
    }

    let system = append_language_directive(
        "You are a note summarization assistant. Respond ONLY with a valid JSON object matching: {\"title\": string, \"summary\": string, \"key_points\": string[]}.",
        ctx,
        "title, summary, and key_points",
    );
    let user = format!(
        "Current title: {}\n\nNote content (Markdown):\n{}\n\nGenerate a concise title, a 1-3 sentence TL;DR summary, and 3-5 key points as strict JSON.",
        note.title.trim(),
        body
    );

    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
            temperature: Some(0.2),
            max_tokens: None,
            json_mode: true,
        })
        .await?;

    let val = extract_json_value(&resp.content)?;
    parse_title_summary(&val, &note.title)
}

/// Generates only a suggested title for `note` (`#13`).
///
/// # Errors
/// Returns privacy, input validation, HTTP, or JSON parsing errors.
pub async fn generate_title(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
) -> Result<String, AiError> {
    generate_title_with_context(client, settings, note, &AiTaskContext::default()).await
}

/// Generates only a suggested title using multilingual [`AiTaskContext`].
///
/// # Errors
/// Returns privacy, input validation, HTTP, or JSON parsing errors.
pub async fn generate_title_with_context(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    ctx: &AiTaskContext,
) -> Result<String, AiError> {
    ensure_note_ai_allowed(note, settings)?;
    let body = note_body_as_markdown(note);
    if body.is_empty() && note.title.trim().is_empty() {
        return Err(AiError::InvalidInput(
            "note has no content to title".to_owned(),
        ));
    }

    let system = append_language_directive(
        "You generate concise, descriptive note titles. Respond ONLY with strict JSON: {\"title\": string}.",
        ctx,
        "the title",
    );
    let user = format!(
        "Current title: {}\n\nNote content:\n{}\n\nSuggest a single concise title (<= 80 characters) as strict JSON.",
        note.title.trim(),
        body
    );
    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
            temperature: Some(0.2),
            max_tokens: Some(128),
            json_mode: true,
        })
        .await?;

    let val = extract_json_value(&resp.content)?;
    let raw_title = val
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| AiError::ParseStructuredOutput("missing string field 'title'".to_owned()))?;
    let clean = sanitize_single_line_title(raw_title, 120);
    if clean.is_empty() {
        return Err(AiError::ParseStructuredOutput(
            "generated title was empty".to_owned(),
        ));
    }
    Ok(clean)
}

/// Summarizes `note` into a TL;DR summary and key points (`#13`).
///
/// # Errors
/// Returns privacy, input validation, HTTP, or JSON parsing errors.
pub async fn summarize_note(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
) -> Result<AiTitleSummary, AiError> {
    summarize_note_with_context(client, settings, note, &AiTaskContext::default()).await
}

/// Summarizes `note` into a TL;DR summary and key points using multilingual [`AiTaskContext`].
///
/// # Errors
/// Returns privacy, input validation, HTTP, or JSON parsing errors.
pub async fn summarize_note_with_context(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    ctx: &AiTaskContext,
) -> Result<AiTitleSummary, AiError> {
    generate_title_and_summary_with_context(client, settings, note, ctx).await
}

fn parse_title_summary(val: &Value, fallback_title: &str) -> Result<AiTitleSummary, AiError> {
    let summary = val
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AiError::ParseStructuredOutput("missing non-empty string field 'summary'".to_owned())
        })?
        .to_owned();

    let title_raw = val
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(fallback_title);
    let title = {
        let cleaned = sanitize_single_line_title(title_raw, 120);
        if cleaned.is_empty() {
            sanitize_single_line_title(fallback_title, 120)
        } else {
            cleaned
        }
    };

    let key_points = val
        .get("key_points")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    Ok(AiTitleSummary {
        title,
        summary,
        key_points,
    })
}

/// Suggests tags (prioritizing existing nested `a/b/c` tags) and an optional destination
/// notebook from `existing_notebooks` (`#12`).
///
/// # Errors
/// Returns privacy, HTTP, or JSON parsing errors.
pub async fn suggest_tags_and_notebook(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    existing_tags: &[String],
    existing_notebooks: &[(ObjectId, String)],
) -> Result<AiTagSuggestion, AiError> {
    suggest_tags_and_notebook_with_context(
        client,
        settings,
        note,
        existing_tags,
        existing_notebooks,
        &AiTaskContext::default(),
    )
    .await
}

/// Suggests tags and an optional destination notebook with multilingual [`AiTaskContext`].
///
/// # Errors
/// Returns privacy, HTTP, or JSON parsing errors.
pub async fn suggest_tags_and_notebook_with_context(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    existing_tags: &[String],
    existing_notebooks: &[(ObjectId, String)],
    ctx: &AiTaskContext,
) -> Result<AiTagSuggestion, AiError> {
    ensure_note_ai_allowed(note, settings)?;
    let body = note_body_as_markdown(note);
    if body.is_empty() && note.title.trim().is_empty() {
        return Err(AiError::InvalidInput(
            "note has no content to classify".to_owned(),
        ));
    }

    let nb_catalog: Vec<Value> = existing_notebooks
        .iter()
        .map(|(id, title)| serde_json::json!({ "id": id.as_str(), "title": title }))
        .collect();

    let base_system = "You are a personal knowledge organizer. Strongly prefer reusing existing tags (especially nested hierarchical tags like 'project/backend/rust') before proposing new tags. Only suggest a notebook from the provided notebook list. Respond ONLY with strict JSON: {\"existing_tags\": string[], \"new_tags\": string[], \"suggested_notebook_id\": string|null, \"suggested_notebook_title\": string|null, \"rationale\": string}.";
    let system = append_language_directive(base_system, ctx, "new_tags and rationale");
    let user = format!(
        "Note title: {}\nCurrent notebook id: {}\nCurrent tags: {}\n\nExisting tag catalog:\n{}\n\nExisting notebooks:\n{}\n\nNote content:\n{}\n\nReturn strict JSON.",
        note.title.trim(),
        note.parent_id,
        serde_json::to_string(&note.tags).unwrap_or_else(|_| "[]".to_owned()),
        serde_json::to_string(existing_tags).unwrap_or_else(|_| "[]".to_owned()),
        serde_json::to_string(&nb_catalog).unwrap_or_else(|_| "[]".to_owned()),
        body
    );

    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
            temperature: Some(0.2),
            max_tokens: None,
            json_mode: true,
        })
        .await?;

    let val = extract_json_value(&resp.content)?;
    parse_tag_suggestion(&val, existing_tags, existing_notebooks)
}

fn parse_tag_suggestion(
    val: &Value,
    existing_tags_catalog: &[String],
    existing_notebooks: &[(ObjectId, String)],
) -> Result<AiTagSuggestion, AiError> {
    let Some(obj) = val.as_object() else {
        return Err(AiError::ParseStructuredOutput(
            "expected JSON object for tag suggestion".to_owned(),
        ));
    };

    let existing_lookup: HashMap<String, String> = existing_tags_catalog
        .iter()
        .map(|t| (t.trim().to_lowercase(), t.trim().to_owned()))
        .filter(|(k, _)| !k.is_empty())
        .collect();

    let mut matched_existing = Vec::new();
    let mut proposed_new = Vec::new();
    let mut seen_existing = HashSet::new();
    let mut seen_new = HashSet::new();

    for field in ["existing_tags", "new_tags"] {
        if let Some(arr) = obj.get(field).and_then(Value::as_array) {
            for item in arr {
                let Some(raw) = item.as_str() else {
                    continue;
                };
                let trimmed = raw.trim().trim_start_matches('#').trim();
                if trimmed.is_empty() {
                    continue;
                }
                let key = trimmed.to_lowercase();
                if let Some(canonical) = existing_lookup.get(&key) {
                    if seen_existing.insert(key) {
                        matched_existing.push(canonical.clone());
                    }
                } else if seen_new.insert(key) {
                    proposed_new.push(trimmed.to_owned());
                }
            }
        }
    }

    let raw_nb_id = obj
        .get("suggested_notebook_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_nb_title = obj
        .get("suggested_notebook_title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let resolved_nb = raw_nb_id
        .and_then(|id| {
            existing_notebooks
                .iter()
                .find(|(nb_id, _)| nb_id.as_str() == id)
        })
        .or_else(|| {
            raw_nb_title.and_then(|title| {
                existing_notebooks
                    .iter()
                    .find(|(_, nb_title)| nb_title.eq_ignore_ascii_case(title))
            })
        });

    let (suggested_notebook_id, suggested_notebook_title) = match resolved_nb {
        Some((id, title)) => (Some(id.clone()), Some(title.clone())),
        None => (None, None),
    };

    let rationale = obj
        .get("rationale")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();

    Ok(AiTagSuggestion {
        existing_tags: matched_existing,
        new_tags: proposed_new,
        suggested_notebook_id,
        suggested_notebook_title,
        rationale,
    })
}

/// Extracts structured actionable to-do items from `note` using `current_utc_date` (e.g. `"2026-12-17"`)
/// as the reference date for relative deadlines (`#11`).
///
/// # Errors
/// Returns privacy, input validation, HTTP, or JSON parsing errors.
pub async fn extract_todos(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    current_utc_date: &str,
) -> Result<Vec<AiExtractedTodo>, AiError> {
    let mut ctx = AiTaskContext::from_settings(settings, None);
    let trimmed = current_utc_date.trim();
    if !trimmed.is_empty() {
        ctx.local_date = Some(trimmed.to_owned());
    }
    extract_todos_with_context(client, settings, note, &ctx).await
}

/// Extracts structured actionable to-do items using local-date, timezone, and language context.
///
/// # Errors
/// Returns privacy, input validation, HTTP, or JSON parsing errors.
pub async fn extract_todos_with_context(
    client: &AiClient,
    settings: &AiSettings,
    note: &Note,
    ctx: &AiTaskContext,
) -> Result<Vec<AiExtractedTodo>, AiError> {
    ensure_note_ai_allowed(note, settings)?;
    let body = note_body_as_markdown(note);
    if body.is_empty() && note.title.trim().is_empty() {
        return Err(AiError::InvalidInput(
            "note has no content to extract todos from".to_owned(),
        ));
    }

    let (ref_date, tz_label, _) = ctx.effective_clock();
    let base_system = "You extract concrete action items from notes. Respond ONLY with strict JSON: {\"todos\": [{\"title\": string, \"priority\": \"none\"|\"low\"|\"medium\"|\"high\", \"due_date\": \"YYYY-MM-DD\"|unix_seconds|null, \"subtasks\": string[], \"comment\": string}]}. Return {\"todos\": []} if there are no actionable items.";
    let system = append_language_directive(base_system, ctx, "title, subtasks, and comment");
    let user = format!(
        "Reference local date: {} (timezone: {})\nNote title: {}\n\nNote content:\n{}\n\nExtract actionable to-dos as strict JSON.",
        ref_date,
        tz_label,
        note.title.trim(),
        body
    );

    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
            temperature: Some(0.1),
            max_tokens: None,
            json_mode: true,
        })
        .await?;

    let val = extract_json_value(&resp.content)?;
    parse_extracted_todos(&val)
}

fn parse_priority(val: Option<&Value>) -> TodoPriority {
    match val {
        Some(Value::Number(n)) => match n.as_i64() {
            Some(1) => TodoPriority::Low,
            Some(2) => TodoPriority::Medium,
            Some(3) => TodoPriority::High,
            _ => TodoPriority::None,
        },
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "low" | "1" | "p3" => TodoPriority::Low,
            "medium" | "med" | "normal" | "2" | "p2" => TodoPriority::Medium,
            "high" | "urgent" | "critical" | "3" | "p1" => TodoPriority::High,
            _ => TodoPriority::None,
        },
        _ => TodoPriority::None,
    }
}

fn parse_flexible_timestamp(val: Option<&Value>) -> Option<i64> {
    match val {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(ts) = trimmed.parse::<i64>() {
                return Some(ts);
            }
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return Some(dt.timestamp());
            }
            for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"] {
                if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
                    return Some(ndt.and_utc().timestamp());
                }
            }
            for fmt in ["%Y-%m-%d", "%Y/%m/%d"] {
                if let Ok(date) = NaiveDate::parse_from_str(trimmed, fmt) {
                    return date.and_hms_opt(0, 0, 0).map(|ndt| ndt.and_utc().timestamp());
                }
            }
            None
        }
        _ => None,
    }
}

fn parse_extracted_todos(val: &Value) -> Result<Vec<AiExtractedTodo>, AiError> {
    let items = if let Some(arr) = val.as_array() {
        arr
    } else if let Some(arr) = val.get("todos").and_then(Value::as_array) {
        arr
    } else {
        return Err(AiError::ParseStructuredOutput(
            "expected JSON array or object with 'todos' array".to_owned(),
        ));
    };

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(title) = obj
            .get("title")
            .and_then(Value::as_str)
            .map(|t| sanitize_single_line_title(t, 200))
            .filter(|t| !t.is_empty())
        else {
            continue;
        };
        let priority = parse_priority(obj.get("priority"));
        let due_date = parse_flexible_timestamp(obj.get("due_date"));
        let subtasks = obj
            .get("subtasks")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let comment = obj
            .get("comment")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();

        out.push(AiExtractedTodo {
            title,
            priority,
            due_date,
            subtasks,
            comment,
        });
    }
    Ok(out)
}

/// Synthesizes multiple notes into a single coherent Markdown draft (`#9`).
///
/// Rejects the entire request if `notes` is empty or if ANY note is encrypted, excluded by
/// privacy policy, or empty.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::ExcludedByPrivacyPolicy`],
/// [`AiError::InvalidInput`], HTTP, or JSON parsing errors.
pub async fn synthesize_notes(
    client: &AiClient,
    settings: &AiSettings,
    notes: &[Note],
    custom_instruction: Option<&str>,
) -> Result<AiSynthesizedNote, AiError> {
    synthesize_notes_with_context(
        client,
        settings,
        notes,
        custom_instruction,
        &AiTaskContext::default(),
    )
    .await
}

/// Synthesizes multiple notes into a single coherent Markdown draft using bounded fair context
/// allocation across notes and multilingual [`AiTaskContext`].
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::ExcludedByPrivacyPolicy`],
/// [`AiError::InvalidInput`], HTTP, or JSON parsing errors.
pub async fn synthesize_notes_with_context(
    client: &AiClient,
    settings: &AiSettings,
    notes: &[Note],
    custom_instruction: Option<&str>,
    ctx: &AiTaskContext,
) -> Result<AiSynthesizedNote, AiError> {
    if notes.is_empty() {
        return Err(AiError::InvalidInput(
            "at least one note is required for synthesis".to_owned(),
        ));
    }
    if let Some(inst) = custom_instruction {
        ensure_content_not_encrypted(inst)?;
    }

    let mut bodies = Vec::with_capacity(notes.len());
    let mut total_body_chars = 0usize;
    for note in notes {
        ensure_note_ai_allowed(note, settings)?;
        let md = note_body_as_markdown(note);
        if note.empty || md.trim().is_empty() {
            return Err(AiError::InvalidInput(format!(
                "note '{}' ({}) is empty and cannot be synthesized",
                note.title, note.object_id
            )));
        }
        total_body_chars += md.chars().count();
        bodies.push(md);
    }

    let per_note_budget = if total_body_chars > MAX_SYNTHESIS_TOTAL_CHARS {
        (MAX_SYNTHESIS_TOTAL_CHARS / notes.len()).clamp(2_000, MAX_NOTE_CONTEXT_CHARS)
    } else {
        MAX_NOTE_CONTEXT_CHARS
    };

    let mut combined = String::new();
    for (idx, (note, md)) in notes.iter().zip(bodies.iter()).enumerate() {
        if idx > 0 {
            combined.push_str("\n\n---\n\n");
        }
        let _ = writeln!(combined, "## Source {}: {}", idx + 1, note.title.trim());
        if !note.tags.is_empty() {
            let _ = writeln!(combined, "Tags: {}", note.tags.join(", "));
        }
        combined.push('\n');
        let char_len = md.chars().count();
        if char_len > per_note_budget {
            combined.push_str(&truncate_chars(md, per_note_budget));
            let omitted = char_len.saturating_sub(per_note_budget);
            let _ = write!(
                combined,
                "\n\n[... truncated {omitted} chars to fit multi-note synthesis budget ...]"
            );
        } else {
            combined.push_str(md);
        }
    }

    let base_system = "You synthesize multiple personal notes into one clean, well-structured Markdown note. Respond ONLY with strict JSON: {\"title\": string, \"markdown\": string, \"suggested_tags\": string[]}.";
    let system = append_language_directive(base_system, ctx, "title and markdown");
    let mut user = String::new();
    if let Some(inst) = custom_instruction.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = writeln!(user, "Additional user instruction:\n{inst}\n");
    }
    let _ = write!(
        user,
        "Synthesize these {} notes into a single structured Markdown document as strict JSON:\n\n{}",
        notes.len(),
        combined
    );

    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
            temperature: Some(0.3),
            max_tokens: None,
            json_mode: true,
        })
        .await?;

    let val = extract_json_value(&resp.content)?;
    parse_synthesized_note(&val)
}

fn parse_synthesized_note(val: &Value) -> Result<AiSynthesizedNote, AiError> {
    let title = val
        .get("title")
        .and_then(Value::as_str)
        .map(|s| sanitize_single_line_title(s, 120))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AiError::ParseStructuredOutput("missing non-empty string field 'title'".to_owned())
        })?;
    let markdown = val
        .get("markdown")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AiError::ParseStructuredOutput("missing non-empty string field 'markdown'".to_owned())
        })?
        .to_owned();

    let mut seen = HashSet::new();
    let suggested_tags = val
        .get("suggested_tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().trim_start_matches('#').trim())
                .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    Ok(AiSynthesizedNote {
        title,
        markdown,
        suggested_tags,
    })
}

/// Performs an AI-assisted lossless 3-way style merge for a Synology `1064` [`ConflictInfo`] (`#14`).
///
/// Rejects encrypted ciphertext on either side, converts both HTML sides to Markdown, asks the
/// LLM to preserve all valid edits from both versions, converts the merged Markdown back to
/// sanitized Note Station HTML, and computes line diffs against both local and server versions.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], HTTP, or JSON parsing errors.
pub async fn merge_conflict(
    client: &AiClient,
    conflict: &ConflictInfo,
) -> Result<AiConflictMerge, AiError> {
    merge_conflict_with_context(client, conflict, &AiTaskContext::default()).await
}

/// Performs an AI-assisted lossless conflict merge with multilingual [`AiTaskContext`] for the
/// merge `summary`.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], HTTP, or JSON parsing errors.
pub async fn merge_conflict_with_context(
    client: &AiClient,
    conflict: &ConflictInfo,
    ctx: &AiTaskContext,
) -> Result<AiConflictMerge, AiError> {
    ensure_conflict_not_encrypted(conflict)?;

    let local_md = truncate_chars(html_to_markdown(&conflict.local_content).trim(), MAX_NOTE_CONTEXT_CHARS);
    let server_md = truncate_chars(html_to_markdown(&conflict.server_content).trim(), MAX_NOTE_CONTEXT_CHARS);

    let system_base = "You resolve note sync conflicts without data loss. Merge BOTH local and server versions, preserving every valid edit, language script, and bilingual passage from both sides while avoiding duplicate paragraphs. Respond ONLY with strict JSON: {\"merged_title\": string, \"merged_markdown\": string, \"summary\": string}.";
    let system = append_language_directive(system_base, ctx, "the conflict `summary` (keeping merged note content in the note's original language(s))");
    let user = format!(
        "=== LOCAL VERSION (mtime: {}) ===\nTitle: {}\n\n{}\n\n=== SERVER VERSION (mtime: {}, ver: {}) ===\nTitle: {}\n\n{}\n\nProduce a lossless merged note as strict JSON.",
        conflict.local_mtime,
        conflict.local_title.trim(),
        local_md,
        conflict.server_mtime,
        conflict.server_ver,
        conflict.server_title.trim(),
        server_md
    );

    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
            temperature: Some(0.1),
            max_tokens: None,
            json_mode: true,
        })
        .await?;

    let val = extract_json_value(&resp.content)?;
    let merged_title = val
        .get("merged_title")
        .and_then(Value::as_str)
        .map(|s| sanitize_single_line_title(s, 160))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sanitize_single_line_title(&conflict.local_title, 160));
    let merged_markdown = val
        .get("merged_markdown")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AiError::ParseStructuredOutput(
                "missing non-empty string field 'merged_markdown'".to_owned(),
            )
        })?
        .to_owned();
    let summary = val
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();

    let merged_html = markdown_to_note_html(&merged_markdown);
    if merged_html.trim().is_empty() {
        return Err(AiError::ParseStructuredOutput(
            "merged_markdown rendered to empty HTML".to_owned(),
        ));
    }
    let diff_vs_local = diff_text_lines(&local_md, &merged_markdown);
    let diff_vs_server = diff_text_lines(&server_md, &merged_markdown);

    Ok(AiConflictMerge {
        merged_title,
        merged_markdown,
        merged_html,
        summary,
        diff_vs_local,
        diff_vs_server,
    })
}

/// Translates a natural-language query into a validated [`AiSmartQueryDraft`] (`#6`).
///
/// Validates all generated `notebook_id`, `notebook_ids`, and `stack` references strictly against
/// `catalog` so invalid or hallucinated IDs never pollute saved smart notebooks.
///
/// # Errors
/// Returns [`AiError::InvalidInput`], [`AiError::EncryptedNoteForbidden`], HTTP, or parsing errors.
pub async fn natural_language_to_smart_query(
    client: &AiClient,
    natural_language: &str,
    current_utc_timestamp: i64,
    catalog: &AiSmartQueryCatalog,
) -> Result<AiSmartQueryDraft, AiError> {
    let ctx = AiTaskContext {
        now_epoch_secs: Some(current_utc_timestamp),
        local_date: DateTime::<Utc>::from_timestamp(current_utc_timestamp, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string()),
        timezone_label: Some("+00:00".to_owned()),
        ..AiTaskContext::default()
    };
    natural_language_to_smart_query_with_context(client, natural_language, catalog, &ctx).await
}

/// Converts a multilingual natural-language query into a validated [`AiSmartQueryDraft`]
/// anchored to local date/timezone and catalog names via Unicode case folding.
///
/// # Errors
/// Returns [`AiError::InvalidInput`], [`AiError::EncryptedNoteForbidden`], HTTP, or parsing errors.
pub async fn natural_language_to_smart_query_with_context(
    client: &AiClient,
    natural_language: &str,
    catalog: &AiSmartQueryCatalog,
    ctx: &AiTaskContext,
) -> Result<AiSmartQueryDraft, AiError> {
    ensure_content_not_encrypted(natural_language)?;
    let nl = natural_language.trim();
    if nl.is_empty() {
        return Err(AiError::InvalidInput(
            "natural-language query must not be empty".to_owned(),
        ));
    }

    let (local_date, tz_label, current_utc_timestamp) = ctx.effective_clock();
    let utc_iso = DateTime::<Utc>::from_timestamp(current_utc_timestamp, 0)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| current_utc_timestamp.to_string());
    let nb_catalog: Vec<Value> = catalog
        .notebooks
        .iter()
        .map(|(id, title)| serde_json::json!({ "id": id.as_str(), "title": title }))
        .collect();

    let system_base = "You convert natural-language note search requests (in any language) into a structured Note Station SearchQuery JSON object. Only use notebook IDs and stack names from the supplied catalog. Respond ONLY with strict JSON: {\"title\": string, \"explanation\": string, \"query\": {\"keyword\": string, \"title\": string|null, \"tags\": string[], \"intersect_tags\": bool, \"notebook_id\": string|null, \"notebook_ids\": string[], \"stack\": string|null, \"include_archive\": bool, \"archive_filter\": bool|null, \"include_subtags\": bool, \"date_field\": \"mtime\"|\"ctime\"|null, \"date_from\": unix_seconds|null, \"date_to\": unix_seconds|null, \"mtime_from\": unix_seconds|null, \"mtime_to\": unix_seconds|null, \"ctime_from\": unix_seconds|null, \"ctime_to\": unix_seconds|null, \"encrypt\": bool|null, \"owner\": string|null, \"recycle\": bool|null}}.";
    let system = append_language_directive(system_base, ctx, "title and explanation");
    let user = format!(
        "Current local date: {} (timezone: {})\nCurrent UTC timestamp: {} ({})\nAvailable notebooks: {}\nAvailable tags: {}\nAvailable stacks: {}\n\nUser request: {}\n\nReturn strict JSON.",
        local_date,
        tz_label,
        current_utc_timestamp,
        utc_iso,
        serde_json::to_string(&nb_catalog).unwrap_or_else(|_| "[]".to_owned()),
        serde_json::to_string(&catalog.tags).unwrap_or_else(|_| "[]".to_owned()),
        serde_json::to_string(&catalog.stacks).unwrap_or_else(|_| "[]".to_owned()),
        nl
    );

    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
            temperature: Some(0.1),
            max_tokens: None,
            json_mode: true,
        })
        .await?;

    let val = extract_json_value(&resp.content)?;
    parse_smart_query_draft(&val, nl, catalog)
}

fn parse_smart_query_draft(
    val: &Value,
    fallback_nl: &str,
    catalog: &AiSmartQueryCatalog,
) -> Result<AiSmartQueryDraft, AiError> {
    let Some(root) = val.as_object() else {
        return Err(AiError::ParseStructuredOutput(
            "expected JSON object for smart query draft".to_owned(),
        ));
    };
    let Some(q) = root.get("query").and_then(Value::as_object) else {
        return Err(AiError::ParseStructuredOutput(
            "missing 'query' object in smart query draft".to_owned(),
        ));
    };

    let nb_by_id: HashMap<&str, &ObjectId> = catalog
        .notebooks
        .iter()
        .map(|(id, _)| (id.as_str(), id))
        .collect();
    let nb_by_title: HashMap<String, &ObjectId> = catalog
        .notebooks
        .iter()
        .map(|(id, title)| (title.trim().to_lowercase(), id))
        .collect();
    let stack_lookup: HashMap<String, &String> = catalog
        .stacks
        .iter()
        .map(|s| (s.trim().to_lowercase(), s))
        .collect();
    let tag_lookup: HashMap<String, &String> = catalog
        .tags
        .iter()
        .map(|t| (t.trim().to_lowercase(), t))
        .collect();

    let resolve_nb = |raw: &str| -> Option<ObjectId> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        nb_by_id
            .get(trimmed)
            .copied()
            .or_else(|| nb_by_title.get(&trimmed.to_lowercase()).copied())
            .cloned()
    };

    let keyword = q
        .get("keyword")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let title_filter = q
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut seen_tags = HashSet::new();
    let tags = q
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().trim_start_matches('#').trim())
                .filter(|s| !s.is_empty())
                .filter_map(|s| {
                    let key = s.to_lowercase();
                    if !seen_tags.insert(key.clone()) {
                        return None;
                    }
                    Some(
                        tag_lookup
                            .get(&key)
                            .map_or_else(|| s.to_owned(), |&canon| canon.clone()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    let intersect_tags = q
        .get("intersect_tags")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let notebook_id = q
        .get("notebook_id")
        .and_then(Value::as_str)
        .and_then(resolve_nb);

    let mut seen_nbs = HashSet::new();
    let notebook_ids = q
        .get("notebook_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(resolve_nb)
                .filter(|id| seen_nbs.insert(id.clone()))
                .collect()
        })
        .unwrap_or_default();

    let stack = q
        .get("stack")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| stack_lookup.get(&s.to_lowercase()).copied())
        .cloned();

    let include_archive = q
        .get("include_archive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let archive_filter = q.get("archive_filter").and_then(Value::as_bool);
    let include_subtags = q
        .get("include_subtags")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let date_field = q
        .get("date_field")
        .and_then(Value::as_str)
        .and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
            "mtime" => Some(DateField::Mtime),
            "ctime" => Some(DateField::Ctime),
            _ => None,
        });

    let (date_from, date_to) = normalize_range(
        parse_flexible_timestamp(q.get("date_from")),
        parse_flexible_timestamp(q.get("date_to")),
    );
    let (mtime_from, mtime_to) = normalize_range(
        parse_flexible_timestamp(q.get("mtime_from")),
        parse_flexible_timestamp(q.get("mtime_to")),
    );
    let (ctime_from, ctime_to) = normalize_range(
        parse_flexible_timestamp(q.get("ctime_from")),
        parse_flexible_timestamp(q.get("ctime_to")),
    );

    let encrypt = q.get("encrypt").and_then(Value::as_bool);
    let owner = q
        .get("owner")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let recycle = q.get("recycle").and_then(Value::as_bool);

    let query = SearchQuery {
        keyword,
        title: title_filter,
        tags,
        intersect_tags,
        notebook_id,
        include_archive,
        include_subtags,
        date_field,
        date_from,
        date_to,
        mtime_from,
        mtime_to,
        ctime_from,
        ctime_to,
        archive_filter,
        notebook_ids,
        stack,
        encrypt,
        owner,
        recycle,
    };

    let title = root
        .get("title")
        .and_then(Value::as_str)
        .map(|s| sanitize_single_line_title(s, 80))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sanitize_single_line_title(fallback_nl, 60));
    let explanation = root
        .get("explanation")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();

    Ok(AiSmartQueryDraft {
        title,
        query,
        explanation,
    })
}

fn normalize_range(from: Option<i64>, to: Option<i64>) -> (Option<i64>, Option<i64>) {
    match (from, to) {
        (Some(a), Some(b)) if a > b => (Some(b), Some(a)),
        other => other,
    }
}
