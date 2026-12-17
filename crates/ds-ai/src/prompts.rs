//! Built-in prompt catalog, custom prompt merging, and safe single-pass template rendering.

use ds_types::{AiPromptScope, AiPromptTemplate, AiSettings};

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
}

/// Returns the built-in prompt template catalog shipped with `ds-ai`.
#[must_use]
pub fn builtin_prompts() -> Vec<AiPromptTemplate> {
    vec![
        AiPromptTemplate {
            id: "rewrite_polish".to_owned(),
            name: "Polish & Rewrite".to_owned(),
            description: "Improve clarity, flow, and tone while preserving original meaning."
                .to_owned(),
            system_prompt: "You are a precise technical and prose editor. Preserve the original language, Markdown formatting, facts, and structure. Return ONLY the rewritten text without preamble or explanation."
                .to_owned(),
            user_template: "Polish and rewrite the following text for clarity and flow:\n\n{{selection}}"
                .to_owned(),
            scope: AiPromptScope::Any,
            builtin: true,
        },
        AiPromptTemplate {
            id: "expand".to_owned(),
            name: "Expand with Details".to_owned(),
            description: "Elaborate on key points with clearer explanations and concrete structure."
                .to_owned(),
            system_prompt: "You are a knowledgeable writing assistant. Expand the text thoughtfully in the same language while keeping every original fact intact. Return ONLY the expanded text."
                .to_owned(),
            user_template: "Expand the following text with clear explanations and supporting detail:\n\n{{selection}}"
                .to_owned(),
            scope: AiPromptScope::Any,
            builtin: true,
        },
        AiPromptTemplate {
            id: "shorten".to_owned(),
            name: "Shorten & Condense".to_owned(),
            description: "Make the text tighter and more concise without dropping core facts."
                .to_owned(),
            system_prompt: "You are a concise editor. Remove filler and redundancy while keeping all key facts and the original language. Return ONLY the shortened text."
                .to_owned(),
            user_template: "Shorten and condense the following text:\n\n{{selection}}".to_owned(),
            scope: AiPromptScope::Any,
            builtin: true,
        },
        AiPromptTemplate {
            id: "translate_en".to_owned(),
            name: "Translate to English".to_owned(),
            description: "Translate Chinese or other source text into natural English.".to_owned(),
            system_prompt: "You are a fluent bilingual translator. Preserve Markdown formatting, code blocks, and terminology. Return ONLY the English translation."
                .to_owned(),
            user_template: "Translate the following text into natural, accurate English:\n\n{{selection}}"
                .to_owned(),
            scope: AiPromptScope::Any,
            builtin: true,
        },
        AiPromptTemplate {
            id: "translate_zh".to_owned(),
            name: "Translate to Chinese".to_owned(),
            description: "Translate English or other source text into natural Simplified Chinese."
                .to_owned(),
            system_prompt: "You are a fluent bilingual translator. Preserve Markdown formatting, code blocks, and technical accuracy. Return ONLY the Simplified Chinese translation."
                .to_owned(),
            user_template: "Translate the following text into natural, accurate Simplified Chinese:\n\n{{selection}}"
                .to_owned(),
            scope: AiPromptScope::Any,
            builtin: true,
        },
        AiPromptTemplate {
            id: "fix_grammar".to_owned(),
            name: "Fix Grammar & Spelling".to_owned(),
            description: "Correct grammar, spelling, and punctuation with minimal rephrasing."
                .to_owned(),
            system_prompt: "You are a careful proofreader. Fix grammar, spelling, and punctuation errors in the original language without changing voice or structure. Return ONLY the corrected text."
                .to_owned(),
            user_template: "Fix grammar, spelling, and punctuation in the following text:\n\n{{selection}}"
                .to_owned(),
            scope: AiPromptScope::Any,
            builtin: true,
        },
        AiPromptTemplate {
            id: "structure_table".to_owned(),
            name: "Structure as Markdown Table".to_owned(),
            description: "Convert unstructured items or comparisons into a clean GFM table."
                .to_owned(),
            system_prompt: "You organize information into clean GitHub-Flavored Markdown tables in the same language as the input. Return ONLY the Markdown output."
                .to_owned(),
            user_template: "Convert the following information into a well-structured Markdown table:\n\n{{selection}}"
                .to_owned(),
            scope: AiPromptScope::Any,
            builtin: true,
        },
        AiPromptTemplate {
            id: "structure_checklist".to_owned(),
            name: "Structure as Checklist".to_owned(),
            description: "Turn notes or prose into an actionable Markdown `- [ ]` checklist."
                .to_owned(),
            system_prompt: "You organize action items into concise GitHub-Flavored Markdown checklists (`- [ ] ...`) in the same language as the input. Return ONLY the Markdown checklist."
                .to_owned(),
            user_template: "Turn the following text into an actionable Markdown checklist:\n\n{{selection}}"
                .to_owned(),
            scope: AiPromptScope::Any,
            builtin: true,
        },
        AiPromptTemplate {
            id: "meeting_minutes".to_owned(),
            name: "Meeting Minutes".to_owned(),
            description: "Reformat raw meeting notes into structured summary, decisions, and actions."
                .to_owned(),
            system_prompt: "You are an executive note-taker. Organize raw meeting notes in the original language into clear Markdown sections: Summary, Key Decisions, Action Items (`- [ ]`), and Open Questions. Return ONLY the formatted Markdown."
                .to_owned(),
            user_template: "Title: {{title}}\n\nFormat the following meeting notes into structured meeting minutes:\n\n{{content}}"
                .to_owned(),
            scope: AiPromptScope::Note,
            builtin: true,
        },
        AiPromptTemplate {
            id: "synthesize_brief".to_owned(),
            name: "Synthesize Multi-Note Brief".to_owned(),
            description: "Combine multiple notes into a coherent thematic summary document."
                .to_owned(),
            system_prompt: "You synthesize multiple notes into one structured Markdown document in the notes' primary language, removing duplication while keeping important details and citations to source titles."
                .to_owned(),
            user_template: "Synthesize the following notes into a cohesive brief:\n\n{{notes}}"
                .to_owned(),
            scope: AiPromptScope::MultiNote,
            builtin: true,
        },
    ]
}

/// Returns built-in prompts merged with `settings.custom_prompts`.
///
/// If a user defines a custom prompt with the same `id` as a built-in prompt, the user's
/// custom definition takes precedence so dropdowns and lists never contain duplicate IDs.
#[must_use]
pub fn all_prompts(settings: &AiSettings) -> Vec<AiPromptTemplate> {
    let builtins = builtin_prompts();
    let mut out = Vec::with_capacity(builtins.len() + settings.custom_prompts.len());
    for tpl in builtins {
        if !settings.custom_prompts.iter().any(|c| c.id == tpl.id) {
            out.push(tpl);
        }
    }
    for custom in &settings.custom_prompts {
        let mut copy = custom.clone();
        copy.builtin = false;
        out.push(copy);
    }
    out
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
    builtin_prompts().into_iter().find(|p| p.id == needle)
}

/// Returns all prompts applicable to `scope` (matching `scope` or [`AiPromptScope::Any`]).
#[must_use]
pub fn prompts_for_scope(settings: &AiSettings, scope: AiPromptScope) -> Vec<AiPromptTemplate> {
    all_prompts(settings)
        .into_iter()
        .filter(|p| p.scope == AiPromptScope::Any || p.scope == scope)
        .collect()
}

/// Renders `{{content}}`, `{{title}}`, `{{selection}}`, and `{{notes}}` placeholders in a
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
        let replacement = match key {
            "content" => Some(vars.content.as_str()),
            "title" => Some(vars.title.as_str()),
            "selection" => Some(if vars.selection.is_empty() {
                vars.content.as_str()
            } else {
                vars.selection.as_str()
            }),
            "notes" => Some(vars.notes.as_str()),
            _ => None,
        };
        if let Some(val) = replacement {
            out.push_str(val);
            substituted = true;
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
