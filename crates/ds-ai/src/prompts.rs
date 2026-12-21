//! Built-in prompt catalog, custom prompt merging, and safe single-pass template rendering.

use crate::language::{AiLanguageSpec, AiTranslateOptions};
use crate::prompts_i18n::localized_prompt_meta;
use ds_core::i18n::Locale;
use ds_types::{AiPromptScope, AiPromptTemplate, AiSettings};
use std::borrow::Cow;

/// Lightweight display metadata for a prompt template without allocating prompt bodies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiPromptSummary<'a> {
    pub id: Cow<'a, str>,
    pub name: Cow<'a, str>,
    pub description: Cow<'a, str>,
    pub scope: AiPromptScope,
    pub builtin: bool,
}

#[derive(Clone, Copy)]
struct BuiltinPromptDef {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    system_prompt: &'static str,
    user_template: &'static str,
    scope: AiPromptScope,
}

impl BuiltinPromptDef {
    fn localized_meta(self, locale: Option<Locale>) -> (&'static str, &'static str) {
        locale
            .and_then(|loc| localized_prompt_meta(self.id, loc))
            .unwrap_or((self.name, self.description))
    }

    fn to_template(self, locale: Option<Locale>) -> AiPromptTemplate {
        let (name, description) = self.localized_meta(locale);
        AiPromptTemplate {
            id: self.id.to_owned(),
            name: name.to_owned(),
            description: description.to_owned(),
            system_prompt: self.system_prompt.to_owned(),
            user_template: self.user_template.to_owned(),
            scope: self.scope,
            builtin: true,
        }
    }

    fn to_summary(self, locale: Locale) -> AiPromptSummary<'static> {
        let (name, description) = self.localized_meta(Some(locale));
        AiPromptSummary {
            id: Cow::Borrowed(self.id),
            name: Cow::Borrowed(name),
            description: Cow::Borrowed(description),
            scope: self.scope,
            builtin: true,
        }
    }
}

const BUILTIN_PROMPT_DEFS: [BuiltinPromptDef; 10] = [
    BuiltinPromptDef {
        id: "rewrite_polish",
        name: "Polish & Rewrite",
        description: "Improve clarity, flow, and tone while preserving original meaning.",
        system_prompt: "You are a precise technical and prose editor. Preserve the original language, Markdown formatting, facts, and structure. Return ONLY the rewritten text without preamble or explanation.",
        user_template: "Polish and rewrite the following text for clarity and flow:\n\n{{selection}}",
        scope: AiPromptScope::Any,
    },
    BuiltinPromptDef {
        id: "expand",
        name: "Expand with Details",
        description: "Elaborate on key points with clearer explanations and concrete structure.",
        system_prompt: "You are a knowledgeable writing assistant. Expand the text thoughtfully in the same language while keeping every original fact intact. Return ONLY the expanded text.",
        user_template: "Expand the following text with clear explanations and supporting detail:\n\n{{selection}}",
        scope: AiPromptScope::Any,
    },
    BuiltinPromptDef {
        id: "shorten",
        name: "Shorten & Condense",
        description: "Make the text tighter and more concise without dropping core facts.",
        system_prompt: "You are a concise editor. Remove filler and redundancy while keeping all key facts and the original language. Return ONLY the shortened text.",
        user_template: "Shorten and condense the following text:\n\n{{selection}}",
        scope: AiPromptScope::Any,
    },
    BuiltinPromptDef {
        id: "translate_en",
        name: "Translate to English",
        description: "Translate Chinese or other source text into natural English.",
        system_prompt: "You are a fluent bilingual translator. Preserve Markdown formatting, code blocks, and terminology. Return ONLY the English translation.",
        user_template: "Translate the following text into natural, accurate English:\n\n{{selection}}",
        scope: AiPromptScope::Any,
    },
    BuiltinPromptDef {
        id: "translate_zh",
        name: "Translate to Chinese",
        description: "Translate English or other source text into natural Simplified Chinese.",
        system_prompt: "You are a fluent bilingual translator. Preserve Markdown formatting, code blocks, and technical accuracy. Return ONLY the Simplified Chinese translation.",
        user_template: "Translate the following text into natural, accurate Simplified Chinese:\n\n{{selection}}",
        scope: AiPromptScope::Any,
    },
    BuiltinPromptDef {
        id: "fix_grammar",
        name: "Fix Grammar & Spelling",
        description: "Correct grammar, spelling, and punctuation with minimal rephrasing.",
        system_prompt: "You are a careful proofreader. Fix grammar, spelling, and punctuation errors in the original language without changing voice or structure. Return ONLY the corrected text.",
        user_template: "Fix grammar, spelling, and punctuation in the following text:\n\n{{selection}}",
        scope: AiPromptScope::Any,
    },
    BuiltinPromptDef {
        id: "structure_table",
        name: "Structure as Markdown Table",
        description: "Convert unstructured items or comparisons into a clean GFM table.",
        system_prompt: "You organize information into clean GitHub-Flavored Markdown tables in the same language as the input. Return ONLY the Markdown output.",
        user_template: "Convert the following information into a well-structured Markdown table:\n\n{{selection}}",
        scope: AiPromptScope::Any,
    },
    BuiltinPromptDef {
        id: "structure_checklist",
        name: "Structure as Checklist",
        description: "Turn notes or prose into an actionable Markdown `- [ ]` checklist.",
        system_prompt: "You organize action items into concise GitHub-Flavored Markdown checklists (`- [ ] ...`) in the same language as the input. Return ONLY the Markdown checklist.",
        user_template: "Turn the following text into an actionable Markdown checklist:\n\n{{selection}}",
        scope: AiPromptScope::Any,
    },
    BuiltinPromptDef {
        id: "meeting_minutes",
        name: "Meeting Minutes",
        description: "Reformat raw meeting notes into structured summary, decisions, and actions.",
        system_prompt: "You are an executive note-taker. Organize raw meeting notes in the original language into clear Markdown sections: Summary, Key Decisions, Action Items (`- [ ]`), and Open Questions. Return ONLY the formatted Markdown.",
        user_template: "Title: {{title}}\n\nFormat the following meeting notes into structured meeting minutes:\n\n{{content}}",
        scope: AiPromptScope::Note,
    },
    BuiltinPromptDef {
        id: "synthesize_brief",
        name: "Synthesize Multi-Note Brief",
        description: "Combine multiple notes into a coherent thematic summary document.",
        system_prompt: "You synthesize multiple notes into one structured Markdown document in the notes' primary language, removing duplication while keeping important details and citations to source titles.",
        user_template: "Synthesize the following notes into a cohesive brief:\n\n{{notes}}",
        scope: AiPromptScope::MultiNote,
    },
];

/// Variable bindings injected into [`AiPromptTemplate::user_template`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptVariables {
    /// Full note content (typically Markdown).
    pub content: String,
    /// Note title.
    pub title: String,
    /// Currently selected editor text.
    pub selection: String,
    /// Concatenated multi-note context for synthesis templates.
    pub notes: String,
    /// Target language descriptor injected for `{{language}}` / `{{target_language}}`.
    pub language: String,
}

/// Returns the built-in prompt template catalog shipped with `ds-ai`.
#[must_use]
pub fn builtin_prompts() -> Vec<AiPromptTemplate> {
    BUILTIN_PROMPT_DEFS
        .into_iter()
        .map(|def| def.to_template(None))
        .collect()
}

fn collect_all_prompts(settings: &AiSettings, locale: Option<Locale>) -> Vec<AiPromptTemplate> {
    let mut out = Vec::with_capacity(BUILTIN_PROMPT_DEFS.len() + settings.custom_prompts.len());
    for def in BUILTIN_PROMPT_DEFS {
        if !settings.custom_prompts.iter().any(|c| c.id == def.id) {
            out.push(def.to_template(locale));
        }
    }
    for custom in &settings.custom_prompts {
        let mut copy = custom.clone();
        copy.builtin = false;
        out.push(copy);
    }
    out
}

/// Returns built-in prompts merged with `settings.custom_prompts`.
///
/// If a user defines a custom prompt with the same `id` as a built-in prompt, the user's
/// custom definition takes precedence so dropdowns and lists never contain duplicate IDs.
#[must_use]
pub fn all_prompts(settings: &AiSettings) -> Vec<AiPromptTemplate> {
    collect_all_prompts(settings, None)
}

/// Looks up a prompt template by `id`, checking `settings.custom_prompts` first and then
/// built-in prompts.
#[must_use]
pub fn find_prompt(settings: &AiSettings, id: &str) -> Option<AiPromptTemplate> {
    let needle = id.trim();
    if needle.is_empty() {
        return None;
    }
    if let Some(custom) = settings.custom_prompts.iter().find(|p| p.id == needle) {
        let mut copy = custom.clone();
        copy.builtin = false;
        return Some(copy);
    }
    BUILTIN_PROMPT_DEFS
        .into_iter()
        .find(|def| def.id == needle)
        .map(|def| def.to_template(None))
}

/// Returns all prompts applicable to `scope` (matching `scope` or [`AiPromptScope::Any`]).
#[must_use]
pub fn prompts_for_scope(settings: &AiSettings, scope: AiPromptScope) -> Vec<AiPromptTemplate> {
    all_prompts(settings)
        .into_iter()
        .filter(|p| p.scope == AiPromptScope::Any || p.scope == scope)
        .collect()
}

/// Applies localized `name` and `description` for built-in prompt IDs according to `locale`.
#[must_use]
pub fn localize_prompt_template(mut tpl: AiPromptTemplate, locale: Locale) -> AiPromptTemplate {
    if tpl.builtin
        && let Some((name, desc)) = localized_prompt_meta(&tpl.id, locale)
    {
        tpl.name = name.to_owned();
        tpl.description = desc.to_owned();
    }
    tpl
}

/// Returns [`builtin_prompts`] with names and descriptions localized to `locale`.
#[must_use]
pub fn builtin_prompts_for_locale(locale: Locale) -> Vec<AiPromptTemplate> {
    BUILTIN_PROMPT_DEFS
        .into_iter()
        .map(|def| def.to_template(Some(locale)))
        .collect()
}

/// Returns [`all_prompts`] with built-in names and descriptions localized to `locale`.
#[must_use]
pub fn all_prompts_for_locale(settings: &AiSettings, locale: Locale) -> Vec<AiPromptTemplate> {
    collect_all_prompts(settings, Some(locale))
}

/// Returns borrowed display metadata for all built-in and custom prompts localized to `locale`.
#[must_use]
pub fn all_prompt_summaries_for_locale<'a>(
    settings: &'a AiSettings,
    locale: Locale,
) -> Vec<AiPromptSummary<'a>> {
    let mut out = Vec::with_capacity(BUILTIN_PROMPT_DEFS.len() + settings.custom_prompts.len());
    for def in BUILTIN_PROMPT_DEFS {
        if !settings.custom_prompts.iter().any(|c| c.id == def.id) {
            out.push(def.to_summary(locale));
        }
    }
    for custom in &settings.custom_prompts {
        out.push(AiPromptSummary {
            id: Cow::Borrowed(custom.id.as_str()),
            name: Cow::Borrowed(custom.name.as_str()),
            description: Cow::Borrowed(custom.description.as_str()),
            scope: custom.scope,
            builtin: false,
        });
    }
    out
}

/// Returns localized prompts matching `scope` (plus [`AiPromptScope::Any`]).
#[must_use]
pub fn prompts_for_scope_for_locale(
    settings: &AiSettings,
    scope: AiPromptScope,
    locale: Locale,
) -> Vec<AiPromptTemplate> {
    all_prompts_for_locale(settings, locale)
        .into_iter()
        .filter(|p| p.scope == AiPromptScope::Any || p.scope == scope)
        .collect()
}

/// Builds a specialized prompt template translating source content into any target language.
#[must_use]
pub fn build_translation_prompt(
    target: &AiLanguageSpec,
    options: &AiTranslateOptions,
) -> AiPromptTemplate {
    let target_desc = target.prompt_descriptor();
    let mut system = format!(
        "You are an expert technical and editorial translator. Translate accurately into natural, idiomatic {target_desc}."
    );
    if options.preserve_formatting {
        system.push_str(
            " Preserve all Markdown structure, headings, lists, blockquotes, links, URLs, inline code (`...`), fenced code blocks, math delimiters, and existing #tags.",
        );
    } else {
        system.push_str(" Output clean plain text without adding Markdown syntax.");
    }
    if options.bilingual {
        system.push_str(
            " Produce bilingual output: for each paragraph or logical section, emit the original source text followed immediately by its translation separated cleanly so side-by-side review is effortless. Return ONLY the bilingual text with no preamble, translator notes, or outer markdown code fence wrapping the entire response.",
        );
    } else {
        system.push_str(" Return ONLY the translated text with no preamble, translator notes, or outer markdown code fence wrapping the entire response.");
    }
    if let Some(tone) = options.tone.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        system.push_str(&format!(" Register / tone: {tone}."));
    }
    if let Some(glossary) = options
        .glossary_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        system.push_str(&format!(" Terminology guidance: {glossary}."));
    }

    AiPromptTemplate {
        id: format!("translate_{}", target.short_code().to_lowercase()),
        name: format!("Translate to {}", target.display_name()),
        description: format!("Translate into {}", target.prompt_descriptor()),
        system_prompt: system,
        user_template: "Note title (context): {{title}}\nTarget language: {{language}}\n\nSource text:\n{{selection}}".to_owned(),
        scope: AiPromptScope::Any,
        builtin: false,
    }
}

/// Renders `{{content}}`, `{{title}}`, `{{selection}}`, `{{notes}}`, and `{{language}}` in a
/// single non-recursive pass so placeholder-like tokens inside user content are never expanded.
#[must_use]
pub fn render_prompt_template(template: &str, vars: &PromptVariables) -> String {
    render_prompt_template_inner(template, vars).0
}

/// Renders `template` using [`render_prompt_template`]; if `template` contains none of the known
/// placeholders and primary text exists in `vars`, appends that text cleanly after a blank line.
#[must_use]
pub fn render_user_prompt(template: &str, vars: &PromptVariables) -> String {
    let (mut rendered, substituted) = render_prompt_template_inner(template, vars);
    if !substituted {
        let fallback = if !vars.selection.is_empty() {
            vars.selection.as_str()
        } else if !vars.content.is_empty() {
            vars.content.as_str()
        } else {
            vars.notes.as_str()
        };
        if !fallback.is_empty() {
            if !rendered.is_empty() {
                rendered.push_str("\n\n");
            }
            rendered.push_str(fallback);
        }
    }
    rendered
}

fn render_prompt_template_inner(template: &str, vars: &PromptVariables) -> (String, bool) {
    let mut out = String::with_capacity(template.len() + 64);
    let mut cursor = 0usize;
    let mut substituted = false;

    while let Some(rel) = template[cursor..].find("{{") {
        let start = cursor + rel;
        out.push_str(&template[cursor..start]);

        let rest = &template[start + 2..];
        let Some(end_rel) = rest.find("}}") else {
            out.push_str(&template[start..]);
            return (out, substituted);
        };
        let key = rest[..end_rel].trim();
        let (replacement, counts_as_body) = match key {
            "content" => (Some(vars.content.as_str()), true),
            "title" => (Some(vars.title.as_str()), true),
            "selection" => (
                Some(if vars.selection.is_empty() {
                    vars.content.as_str()
                } else {
                    vars.selection.as_str()
                }),
                true,
            ),
            "notes" => (Some(vars.notes.as_str()), true),
            "language" | "target_language" => (Some(vars.language.as_str()), false),
            _ => (None, false),
        };
        if let Some(val) = replacement {
            out.push_str(val);
            if counts_as_body {
                substituted = true;
            }
            cursor = start + 2 + end_rel + 2;
        } else {
            // Preserve unknown `{{...}}` verbatim and keep scanning past `{{`.
            out.push_str("{{");
            cursor = start + 2;
        }
    }
    out.push_str(&template[cursor..]);
    (out, substituted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_pass_renderer_prevents_double_substitution() {
        let vars = PromptVariables {
            title: "Secret Title".to_owned(),
            content: "Literal {{title}} token inside note".to_owned(),
            selection: "Literal {{title}} token inside note".to_owned(),
            notes: String::new(),
            language: "Japanese (ja)".to_owned(),
        };
        let rendered = render_prompt_template("Title={{title}}\nBody={{content}}", &vars);
        assert_eq!(
            rendered,
            "Title=Secret Title\nBody=Literal {{title}} token inside note"
        );
    }

    #[test]
    fn user_prompt_appends_content_when_no_placeholders_present() {
        let vars = PromptVariables {
            selection: "Hello world".to_owned(),
            ..PromptVariables::default()
        };
        assert_eq!(
            render_user_prompt("Make this formal", &vars),
            "Make this formal\n\nHello world"
        );
    }
}
