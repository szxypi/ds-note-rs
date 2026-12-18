//! AI workflow UI session state, modal kinds, and the action enum shared by all AI views.

use crate::text_input::TextInput;
use ds_ai::{
    AiConflictMerge, AiExtractedTodo, AiRewriteResult, AiSmartQueryDraft, AiSynthesizedNote,
    AiTagSuggestion, AiTitleSummary,
};
use ds_types::AiProviderKind;
use ds_types::id::ObjectId;
use ds_types::models::NoteSummary;
use ds_types::sync_types::ConflictInfo;
use gpui::{App, AppContext, Entity};
use std::collections::HashMap;
use std::ops::Range;

/// Lifecycle of one asynchronous AI request.
#[derive(Debug, Clone, Default)]
pub enum AiTask<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> AiTask<T> {
    #[must_use]
    pub const fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    #[must_use]
    pub const fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(v) => Some(v),
            _ => None,
        }
    }

    pub fn ready_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Ready(v) => Some(v),
            _ => None,
        }
    }

    #[must_use]
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Failed(msg) => Some(msg.as_str()),
            _ => None,
        }
    }
}

/// AI workflow modal shown through `ActiveModal::Ai`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiModalKind {
    /// `#8` / `#10` inline rewrite with prompt picker and line-diff preview.
    Rewrite,
    /// `#13` title, TL;DR summary, and key points.
    TitleSummary,
    /// `#11` extracted to-do checklist.
    ExtractTodos,
    /// `#12` tag chips and notebook suggestion.
    AutoTag,
    /// `#9` multi-note synthesis of the listed notes.
    Synthesize(Vec<ObjectId>),
    /// `#6` natural-language smart notebook builder.
    SmartQuery,
}

/// Editor region captured when a rewrite request starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteTarget {
    /// Entire RichText document.
    RichWhole,
    /// Byte `range` inside RichText block `block_idx`.
    RichSelection { block_idx: usize, range: Range<usize> },
    /// Markdown source buffer; `None` targets the whole buffer.
    Markdown { range: Option<Range<usize>> },
}

/// How an accepted AI proposal is written back into the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiApplyMode {
    Replace,
    InsertBelow,
}

/// Completed rewrite bound to the note and editor region it was computed for.
#[derive(Debug, Clone)]
pub struct AiRewriteJob {
    pub note_id: ObjectId,
    pub doc_revision: u64,
    pub target: RewriteTarget,
    pub prompt_label: String,
    pub result: AiRewriteResult,
}

/// Extracted to-do row with its checklist toggle.
#[derive(Debug, Clone)]
pub struct AiTodoPick {
    pub item: AiExtractedTodo,
    pub selected: bool,
}

/// Tag suggestion with the subset of tags currently toggled on.
#[derive(Debug, Clone)]
pub struct AiTagPick {
    pub suggestion: AiTagSuggestion,
    pub selected: Vec<String>,
}

/// Generated smart query plus its live matched-note preview.
#[derive(Debug, Clone)]
pub struct AiSmartPick {
    pub draft: AiSmartQueryDraft,
    pub preview: Vec<NoteSummary>,
}

/// Plain (entity-free) AI session data owned by the shell.
#[derive(Debug, Clone, Default)]
pub struct AiSession {
    pub seq: u64,
    pub selected_prompt_id: Option<String>,
    pub rewrite: AiTask<AiRewriteJob>,
    pub title_summary: AiTask<AiTitleSummary>,
    pub todos: AiTask<Vec<AiTodoPick>>,
    pub tags: AiTask<AiTagPick>,
    pub synth: AiTask<AiSynthesizedNote>,
    pub smart: AiTask<AiSmartPick>,
    pub conflict: AiTask<AiConflictMerge>,
    /// Note id the current `conflict` merge belongs to; a merge is never applied to another note.
    pub conflict_note_id: Option<ObjectId>,
    pub test_connection: AiTask<String>,
    pub profile_form_kind: AiProviderKind,
    pub editing_profile_id: Option<String>,
    pub editing_prompt_id: Option<String>,
    pub key_status: HashMap<String, bool>,
}

impl AiSession {
    /// Starts a new request generation; results from older generations are discarded.
    pub fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    /// Clears all per-modal workflow results.
    pub fn reset_workflows(&mut self) {
        self.rewrite = AiTask::Idle;
        self.title_summary = AiTask::Idle;
        self.todos = AiTask::Idle;
        self.tags = AiTask::Idle;
        self.synth = AiTask::Idle;
        self.smart = AiTask::Idle;
    }

    /// Toggles extracted to-do `idx` in the checklist.
    pub fn toggle_todo(&mut self, idx: usize) {
        if let Some(pick) = self.todos.ready_mut().and_then(|v| v.get_mut(idx)) {
            pick.selected = !pick.selected;
        }
    }

    /// Returns the extracted to-dos currently checked.
    #[must_use]
    pub fn selected_todos(&self) -> Vec<AiExtractedTodo> {
        self.todos
            .ready()
            .map(|v| v.iter().filter(|p| p.selected).map(|p| p.item.clone()).collect())
            .unwrap_or_default()
    }

    /// Toggles `tag` in the tag-chip selection.
    pub fn toggle_tag(&mut self, tag: &str) {
        if let Some(pick) = self.tags.ready_mut() {
            if let Some(pos) = pick.selected.iter().position(|t| t == tag) {
                pick.selected.remove(pos);
            } else {
                pick.selected.push(tag.to_owned());
            }
        }
    }
}

/// AI session data plus IME-enabled text inputs used by AI settings and workflow modals.
pub struct AiUiState {
    pub session: AiSession,
    /// Free-form instruction for Rewrite and Synthesize.
    pub instruction_input: Entity<TextInput>,
    /// Natural-language smart notebook request.
    pub nl_query_input: Entity<TextInput>,
    /// Editable smart notebook title.
    pub smart_title_input: Entity<TextInput>,
    pub profile_name_input: Entity<TextInput>,
    pub profile_url_input: Entity<TextInput>,
    pub profile_model_input: Entity<TextInput>,
    pub profile_max_tokens_input: Entity<TextInput>,
    /// Masked API key field; the value is written only to `CredentialVault`.
    pub api_key_input: Entity<TextInput>,
    pub prompt_name_input: Entity<TextInput>,
    pub prompt_system_input: Entity<TextInput>,
    pub prompt_template_input: Entity<TextInput>,
}

impl AiUiState {
    /// Allocates all AI text inputs.
    pub fn new(cx: &mut App) -> Self {
        let line = |cx: &mut App, ph: &'static str| {
            cx.new(|cx| TextInput::new(cx).with_placeholder(ph).with_min_height(30.0))
        };
        let multi = |cx: &mut App, ph: &'static str| {
            cx.new(|cx| {
                TextInput::new(cx)
                    .with_placeholder(ph)
                    .with_multiline(true)
                    .with_min_height(72.0)
            })
        };
        Self {
            session: AiSession::default(),
            instruction_input: multi(cx, "Custom instruction (optional)..."),
            nl_query_input: multi(cx, "e.g. notes tagged work edited in the last 7 days"),
            smart_title_input: line(cx, "Smart notebook title..."),
            profile_name_input: line(cx, "Profile name"),
            profile_url_input: line(cx, "Base URL"),
            profile_model_input: line(cx, "Model"),
            profile_max_tokens_input: line(cx, "Max tokens (blank = model default)"),
            api_key_input: cx.new(|cx| {
                TextInput::new(cx)
                    .with_placeholder("API key (stored in credential vault)")
                    .with_masked(true)
                    .with_min_height(30.0)
            }),
            prompt_name_input: line(cx, "Prompt name"),
            prompt_system_input: multi(cx, "System prompt (optional)"),
            prompt_template_input: multi(cx, "User template, e.g. Summarize: {{selection}}"),
        }
    }

    /// Clears sensitive masked inputs (API key) when settings or modals close.
    pub fn clear_sensitive_inputs(&self, cx: &mut App) {
        self.api_key_input.update(cx, |inp, cx| inp.clear(cx));
    }

    /// Updates localized placeholders for all AI text inputs.
    pub fn sync_placeholders(&self, loc: crate::i18n_ui::UiLocale, cx: &mut App) {
        use crate::i18n_ui::UiLocaleExt;
        let set = |ent: &Entity<TextInput>, en: &'static str, zh: &'static str, cx: &mut App| {
            ent.update(cx, |inp, cx| inp.set_placeholder(loc.pick(en, zh), cx));
        };
        set(&self.instruction_input, "Custom instruction (optional)...", "自定义指令（可选）...", cx);
        set(&self.nl_query_input, "e.g. notes tagged work edited in the last 7 days", "例如：最近 7 天修改的 #工作 笔记", cx);
        set(&self.smart_title_input, "Smart notebook title...", "智能笔记本名称...", cx);
        set(&self.profile_name_input, "Profile name", "配置名称", cx);
        set(&self.profile_url_input, "Base URL", "服务地址", cx);
        set(&self.profile_model_input, "Model", "模型名称", cx);
        set(
            &self.profile_max_tokens_input,
            "Max tokens (blank = model default)",
            "最大输出 Token（留空为模型默认）",
            cx,
        );
        set(&self.api_key_input, "API key (stored in credential vault)", "API Key（保存在系统凭据库）", cx);
        set(&self.prompt_name_input, "Prompt name", "提示词名称", cx);
        set(&self.prompt_system_input, "System prompt (optional)", "系统提示词（可选）", cx);
        set(&self.prompt_template_input, "User template, e.g. Summarize: {{selection}}", "用户模板，例如：总结：{{selection}}", cx);
    }
}

/// Every user intent emitted by AI views (settings tab, editor menu, modals, conflict card).
#[derive(Debug, Clone)]
pub enum AiAction {
    // Settings (`#1`, `#10`)
    ToggleEnabled,
    ToggleLocalOnly,
    SelectProfile(String),
    NewProfile(AiProviderKind),
    EditProfile(String),
    SetFormKind(AiProviderKind),
    SaveProfile,
    CancelProfileEdit,
    DeleteProfile(String),
    ClearApiKey(String),
    TestConnection,
    NewPrompt,
    EditPrompt(String),
    SavePrompt,
    CancelPromptEdit,
    DeletePrompt(String),
    // Editor (`#8`, `#10`, `#11`, `#12`, `#13`)
    OpenRewrite,
    SelectPrompt(Option<String>),
    RunRewrite,
    ApplyRewrite(AiApplyMode),
    OpenTitleSummary,
    ApplyTitle,
    InsertSummary,
    CopySummary,
    OpenExtractTodos,
    ToggleTodo(usize),
    CreateTodos,
    OpenAutoTag,
    ToggleTag(String),
    ApplyTags,
    MoveToSuggestedNotebook,
    // Note list (`#9`)
    OpenSynthesize(Vec<ObjectId>),
    RunSynthesize,
    CreateSynthNote,
    // Smart notebooks (`#6`)
    OpenSmartQuery,
    RunSmartQuery,
    SaveSmartQuery,
    // Sync conflict (`#14`)
    ConflictMerge(ConflictInfo),
    ApplyConflictMerge(ConflictInfo),
    DismissConflictMerge,
    /// Re-runs the request behind the current modal.
    Retry,
    Close,
}
