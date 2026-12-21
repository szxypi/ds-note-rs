//! Multilingual language targeting, script classification, and execution context for `ds-ai`.

use chrono::Local;
use ds_core::i18n::Locale;
use ds_types::{AiOutputLanguage, AiSettings};
use std::fmt;

/// Broad writing-script grouping used for length-ratio heuristics across scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiScriptFamily {
    /// Chinese / Japanese CJK ideographs and kana (no inter-word spaces, high information density).
    Cjk,
    /// Korean Hangul syllabic blocks.
    Hangul,
    /// Thai abugida without spaces between words.
    Thai,
    /// Alphabetic scripts (Latin, Cyrillic, etc.) using whitespace-separated words.
    Alphabetic,
}

impl AiScriptFamily {
    /// Returns `true` for compact logographic/syllabic/unspaced scripts where character counts
    /// are typically 2x–4x smaller than English for equivalent meaning.
    #[must_use]
    pub const fn is_compact(self) -> bool {
        matches!(self, Self::Cjk | Self::Hangul | Self::Thai)
    }
}

/// Target natural language for translation or structured AI output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiLanguageSpec {
    /// One of the 21 canonical application locales.
    Locale(Locale),
    /// Any additional language name or BCP-47 code (e.g. `"Arabic"`, `"vi"`, `"uk"`).
    Custom(String),
}

impl AiLanguageSpec {
    /// Wraps a canonical application [`Locale`].
    #[must_use]
    pub const fn from_locale(locale: Locale) -> Self {
        Self::Locale(locale)
    }

    /// Parses a locale code, BCP-47 tag, or natural-language name.
    ///
    /// Built-in 21 locales are canonicalized via [`Locale::parse_exact`]; other non-empty
    /// inputs without control characters are preserved as [`Self::Custom`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return None;
        }
        if let Some(locale) = Locale::parse_exact(trimmed) {
            return Some(Self::Locale(locale));
        }
        Some(Self::Custom(trimmed.to_owned()))
    }

    /// Resolves a persisted [`AiOutputLanguage`] policy against the active UI locale.
    ///
    /// Returns `None` when the policy is [`AiOutputLanguage::MatchSource`], indicating that
    /// tasks should preserve the dominant language of the source text.
    #[must_use]
    pub fn resolve_output(
        policy: &AiOutputLanguage,
        app_locale: Option<Locale>,
    ) -> Option<Self> {
        match policy {
            AiOutputLanguage::MatchSource => None,
            AiOutputLanguage::FollowAppLocale => {
                Some(Self::Locale(app_locale.unwrap_or_default()))
            }
            AiOutputLanguage::Specific { code } => Self::parse(code),
        }
    }

    /// Returns the canonical [`Locale`] when this spec maps to one of the 21 built-in locales.
    #[must_use]
    pub const fn locale(&self) -> Option<Locale> {
        match self {
            Self::Locale(loc) => Some(*loc),
            Self::Custom(_) => None,
        }
    }

    /// Returns a compact BCP-47 / identifier string.
    #[must_use]
    pub fn short_code(&self) -> &str {
        match self {
            Self::Locale(loc) => loc.bcp47(),
            Self::Custom(custom) => custom.as_str(),
        }
    }

    /// Returns the human-friendly native display name for UI labels.
    #[must_use]
    pub fn display_name(&self) -> &str {
        match self {
            Self::Locale(loc) => loc.native_name(),
            Self::Custom(custom) => custom.as_str(),
        }
    }

    /// Returns the unambiguous descriptor sent inside LLM system/user prompts.
    #[must_use]
    pub fn prompt_descriptor(&self) -> String {
        match self {
            Self::Locale(loc) => loc.ai_language_descriptor(),
            Self::Custom(custom) => custom.clone(),
        }
    }
}

impl fmt::Display for AiLanguageSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// Options governing dedicated note/selection translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiTranslateOptions {
    /// Preserve Markdown formatting, links, code spans, and structure (`true` by default).
    pub preserve_formatting: bool,
    /// Output alternating or paired source + target text for review and study (`false` by default).
    pub bilingual: bool,
    /// Optional domain terminology / do-not-translate hint supplied by the caller.
    pub glossary_hint: Option<String>,
    /// Optional register/style hint (e.g. `"formal"`, `"concise"`, `"natural"`).
    pub tone: Option<String>,
}

impl Default for AiTranslateOptions {
    fn default() -> Self {
        Self {
            preserve_formatting: true,
            bilingual: false,
            glossary_hint: None,
            tone: None,
        }
    }
}

/// Multilingual and temporal execution context passed to AI tasks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AiTaskContext {
    /// Explicit target language for generated prose; `None` matches source text language.
    pub output_language: Option<AiLanguageSpec>,
    /// Active UI locale used when resolving fallbacks or locale-aware formatting.
    pub app_locale: Option<Locale>,
    /// Local calendar date (`YYYY-MM-DD`) in the user's timezone for deadline/query grounding.
    pub local_date: Option<String>,
    /// Local timezone offset or label (e.g. `"+08:00"`).
    pub timezone_label: Option<String>,
    /// Reference UTC epoch seconds; defaults to current system clock when `None`.
    pub now_epoch_secs: Option<i64>,
}

impl AiTaskContext {
    /// Builds a context populated from persisted [`AiSettings`], UI locale, and the local clock.
    #[must_use]
    pub fn from_settings(settings: &AiSettings, app_locale: Option<Locale>) -> Self {
        let now_local = Local::now();
        Self {
            output_language: AiLanguageSpec::resolve_output(&settings.output_language, app_locale),
            app_locale,
            local_date: Some(now_local.format("%Y-%m-%d").to_string()),
            timezone_label: Some(now_local.format("%:z").to_string()),
            now_epoch_secs: Some(now_local.timestamp()),
        }
    }

    /// Sets an explicit target output language on this context.
    #[must_use]
    pub fn with_output_language(mut self, language: Option<AiLanguageSpec>) -> Self {
        self.output_language = language;
        self
    }

    /// Sets deterministic date/timestamp/timezone values (useful for tests and CLI overrides).
    #[must_use]
    pub fn with_clock(
        mut self,
        local_date: impl Into<String>,
        now_epoch_secs: i64,
        timezone_label: Option<String>,
    ) -> Self {
        let trimmed = local_date.into().trim().to_owned();
        if !trimmed.is_empty() {
            self.local_date = Some(trimmed);
        }
        self.now_epoch_secs = Some(now_epoch_secs);
        self.timezone_label = timezone_label;
        self
    }

    /// Returns `(local_date_yyyy_mm_dd, timezone_label, now_epoch_secs)` with system-clock fallback.
    #[must_use]
    pub fn effective_clock(&self) -> (String, String, i64) {
        let now_local = Local::now();
        let date = self
            .local_date
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| now_local.format("%Y-%m-%d").to_string());
        let tz = self
            .timezone_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| now_local.format("%:z").to_string());
        let epoch = self.now_epoch_secs.unwrap_or_else(|| now_local.timestamp());
        (date, tz, epoch)
    }

    /// Builds a natural-language directive telling the model which language to write in.
    #[must_use]
    pub fn language_directive(&self, fields_label: &str) -> String {
        match &self.output_language {
            Some(spec) => format!(
                "Write {fields_label} in {}. Keep technical identifiers, code tokens, URLs, and tag slugs exact.",
                spec.prompt_descriptor()
            ),
            None => format!(
                "Write {fields_label} in the same natural language and script as the user's input (distinguishing Simplified vs Traditional Chinese, Japanese, Korean, and European languages accurately)."
            ),
        }
    }
}

/// Returns the localized callout heading inserted into Markdown notes for summaries across all 21 locales.
#[must_use]
pub const fn localized_summary_heading(locale: Locale) -> &'static str {
    match locale {
        Locale::En => "TL;DR",
        Locale::ZhCn => "摘要",
        Locale::ZhTw => "摘要",
        Locale::Ja => "要約",
        Locale::Ko => "요약",
        Locale::De => "Zusammenfassung",
        Locale::Fr => "Résumé",
        Locale::Es => "Resumen",
        Locale::It => "Riepilogo",
        Locale::Nl => "Samenvatting",
        Locale::PtBr => "Resumo",
        Locale::PtPt => "Resumo",
        Locale::Ru => "Краткое содержание",
        Locale::Pl => "Podsumowanie",
        Locale::Cs => "Shrnutí",
        Locale::Da => "Resumé",
        Locale::Hu => "Összefoglaló",
        Locale::No => "Sammendrag",
        Locale::Sv => "Sammanfattning",
        Locale::Th => "สรุปย่อ",
        Locale::Tr => "Özet",
    }
}

/// Unique marker prefixed inside AI-generated summary callouts (`> **✦ <Heading>** ...`).
pub const AI_SUMMARY_MARKER: &str = "✦";

/// Returns `true` when `text` starts with an AI-generated summary heading (`**✦ <Heading>**`)
/// for any supported locale.
#[must_use]
pub fn is_ai_summary_callout_text(text: &str) -> bool {
    let Some(after_marker) = text
        .trim_start()
        .strip_prefix("**")
        .and_then(|s| s.strip_prefix(AI_SUMMARY_MARKER))
        .map(str::trim_start)
    else {
        return false;
    };
    Locale::all().iter().any(|loc| {
        let heading = localized_summary_heading(*loc);
        after_marker
            .strip_prefix(heading)
            .and_then(|s| s.strip_prefix("**"))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

/// Removes a leading AI-generated summary callout (`> **✦ Heading** ... ---`) if present so
/// regenerating a summary replaces the prior callout without removing user-authored blockquotes.
#[must_use]
pub fn strip_leading_ai_summary_markdown(md: &str) -> &str {
    let trimmed = md.trim_start();
    let trimmed_offset = md.len() - trimmed.len();
    let Some(first_line) = trimmed.lines().next() else {
        return md;
    };
    let line_body = first_line.trim_start();
    let Some(after_gt) = line_body.strip_prefix('>') else {
        return md;
    };
    let clean_first = after_gt.trim_start();
    if !is_ai_summary_callout_text(clean_first) {
        return md;
    }

    let mut byte_pos = 0usize;
    let mut hr_end: Option<usize> = None;
    for (idx, segment) in trimmed.split_inclusive('\n').enumerate() {
        byte_pos += segment.len();
        if idx > 28 {
            break;
        }
        let line = segment.trim();
        if idx > 0 && matches!(line, "---" | "***" | "___") {
            hr_end = Some(byte_pos);
            break;
        }
    }
    let Some(after_hr) = hr_end else {
        return md;
    };
    let rest = trimmed[after_hr..].trim_start_matches(['\r', '\n']);
    let rest_offset = trimmed.len() - rest.len();
    &md[trimmed_offset + rest_offset..]
}

/// Detects the dominant script family of a text snippet using Unicode character distribution.
#[must_use]
pub fn detect_text_script_family(text: &str) -> AiScriptFamily {
    let mut cjk = 0usize;
    let mut hangul = 0usize;
    let mut thai = 0usize;
    let mut alpha = 0usize;
    for ch in text.chars().take(4096) {
        let code = ch as u32;
        if (0x4E00..=0x9FFF).contains(&code)
            || (0x3400..=0x4DBF).contains(&code)
            || (0x3040..=0x30FF).contains(&code)
        {
            cjk += 1;
        } else if (0xAC00..=0xD7AF).contains(&code) || (0x1100..=0x11FF).contains(&code) {
            hangul += 1;
        } else if (0x0E00..=0x0E7F).contains(&code) {
            thai += 1;
        } else if ch.is_alphabetic() {
            alpha += 1;
        }
    }
    let compact_total = cjk + hangul + thai;
    if compact_total > 0 && compact_total.saturating_mul(2) >= alpha {
        if hangul >= cjk && hangul >= thai {
            AiScriptFamily::Hangul
        } else if thai >= cjk {
            AiScriptFamily::Thai
        } else {
            AiScriptFamily::Cjk
        }
    } else {
        AiScriptFamily::Alphabetic
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_recognizes_all_21_locales_and_custom_languages() {
        for loc in Locale::all() {
            assert_eq!(
                AiLanguageSpec::parse(loc.code()),
                Some(AiLanguageSpec::Locale(*loc))
            );
            assert_eq!(
                AiLanguageSpec::parse(loc.bcp47()),
                Some(AiLanguageSpec::Locale(*loc))
            );
            assert_eq!(
                AiLanguageSpec::parse(loc.native_name()),
                Some(AiLanguageSpec::Locale(*loc))
            );
        }
        assert_eq!(
            AiLanguageSpec::parse("Vietnamese"),
            Some(AiLanguageSpec::Custom("Vietnamese".to_owned()))
        );
        assert_eq!(AiLanguageSpec::parse("   "), None);
    }

    #[test]
    fn resolve_output_policy_respects_mode() {
        assert_eq!(
            AiLanguageSpec::resolve_output(&AiOutputLanguage::MatchSource, Some(Locale::Ja)),
            None
        );
        assert_eq!(
            AiLanguageSpec::resolve_output(&AiOutputLanguage::FollowAppLocale, Some(Locale::Ja)),
            Some(AiLanguageSpec::Locale(Locale::Ja))
        );
        assert_eq!(
            AiLanguageSpec::resolve_output(&AiOutputLanguage::specific("zh-TW"), Some(Locale::En)),
            Some(AiLanguageSpec::Locale(Locale::ZhTw))
        );
    }

    #[test]
    fn detect_script_family_distinguishes_cjk_and_latin() {
        assert_eq!(detect_text_script_family("这是一段中文技术笔记。"), AiScriptFamily::Cjk);
        assert_eq!(detect_text_script_family("これは日本語のメモです"), AiScriptFamily::Cjk);
        assert_eq!(detect_text_script_family("한국어 회의록"), AiScriptFamily::Hangul);
        assert_eq!(detect_text_script_family("สรุปรายงานประจำสัปดาห์"), AiScriptFamily::Thai);
        assert_eq!(detect_text_script_family("Weekly engineering notes"), AiScriptFamily::Alphabetic);
    }

    #[test]
    fn strip_leading_ai_summary_replaces_existing_callout_only() {
        let with_zh = "> **✦ 摘要** 简述。\n\n- 要点一\n\n---\n\n# 原文\n\n正文内容";
        assert_eq!(strip_leading_ai_summary_markdown(with_zh), "# 原文\n\n正文内容");

        let with_en = "> **✦ TL;DR** Short summary\n\n---\n\nBody paragraph";
        assert_eq!(strip_leading_ai_summary_markdown(with_en), "Body paragraph");

        let user_zh_plain = "> 摘要：这是用户手写的内容。\n\n- 条目\n\n---\n\n正文";
        assert_eq!(strip_leading_ai_summary_markdown(user_zh_plain), user_zh_plain);

        let user_zh_bold = "> **摘要** 用户加粗标题\n\n---\n\n正文";
        assert_eq!(strip_leading_ai_summary_markdown(user_zh_bold), user_zh_bold);

        let user_en_plain = "> TL;DR User note\n\n---\n\nBody paragraph";
        assert_eq!(strip_leading_ai_summary_markdown(user_en_plain), user_en_plain);

        let plain_quote = "> Regular blockquote\n\n---\n\nKeep me";
        assert_eq!(strip_leading_ai_summary_markdown(plain_quote), plain_quote);
    }
}
