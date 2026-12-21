//! AI workflow UI session state, modal kinds, and the action enum shared by all AI views.

use crate::ai_i18n::{AiText, ai_t};
use crate::text_input::TextInput;
use ds_ai::{
    AiConflictMerge, AiExtractedTodo, AiRewriteResult, AiSmartQueryDraft, AiSynthesizedNote,
    AiTagSuggestion, AiTitleSummary,
};
use ds_core::i18n::Locale;
use ds_types::{AiBgTaskKind, AiOutputLanguage, AiPromptScope, AiProviderKind};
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
    /// Dedicated multilingual translation workflow across 21+ target languages.
    Translate,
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
    /// Batch background queue builder for a notebook, current list, or checked selection.
    BatchProcess(BatchAiScope),
}

/// Target set of notes for batch AI processing modal & actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchAiScope {
    AllNotes,
    Notebook(ObjectId),
    Selected(Vec<ObjectId>),
    CurrentList { label: String, note_ids: Vec<ObjectId> },
}

/// Eligibility filter when queueing background or batch AI jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BatchAiFilter {
    #[default]
    PendingOnly,
    AllEligible,
    FailedOnly,
}

/// Sub-section filter bar for Settings > AI (`All` shows every card vertically).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AiSettingsSection {
    #[default]
    All,
    BgTasks,
    LanguagePrivacy,
    Providers,
    Prompts,
}

/// Quick scope selector in the Settings > AI Inference Tasks card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AiBgScopeChoice {
    #[default]
    AllNotes,
    CurrentNotebook,
    SelectedNotes,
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

/// Mode-specific payload for [`AiRewriteJob`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiRewriteKind {
    Rewrite,
    Translate {
        lang_display: String,
        lang_title: String,
    },
}

impl AiRewriteKind {
    /// Returns `true` when this job originated from the dedicated translation workflow.
    #[must_use]
    pub const fn is_translate(&self) -> bool {
        matches!(self, Self::Translate { .. })
    }

    /// Returns the display label of the target language for translation jobs.
    #[must_use]
    pub fn lang_display(&self) -> Option<&str> {
        match self {
            Self::Rewrite => None,
            Self::Translate { lang_display, .. } => Some(lang_display.as_str()),
        }
    }
}

/// Completed rewrite or translation bound to the note, editor region, and precomputed diff metrics.
#[derive(Debug, Clone)]
pub struct AiRewriteJob {
    pub note_id: ObjectId,
    pub doc_revision: u64,
    pub target: RewriteTarget,
    pub prompt_label: String,
    pub kind: AiRewriteKind,
    pub unchanged: bool,
    pub orig_non_ws_chars: usize,
    pub prop_non_ws_chars: usize,
    pub cross_script_compact: bool,
    pub result: AiRewriteResult,
}

impl AiRewriteJob {
    /// Builds a job and precomputes text metrics once so UI frames avoid rescanning long bodies.
    #[must_use]
    pub fn new(
        note_id: ObjectId,
        doc_revision: u64,
        target: RewriteTarget,
        prompt_label: String,
        kind: AiRewriteKind,
        result: AiRewriteResult,
    ) -> Self {
        let unchanged = result.original.trim() == result.proposed.trim();
        let orig_non_ws_chars = result
            .original
            .chars()
            .filter(|c| !c.is_whitespace())
            .count();
        let prop_non_ws_chars = result
            .proposed
            .chars()
            .filter(|c| !c.is_whitespace())
            .count();
        let orig_script = ds_ai::detect_text_script_family(&result.original);
        let prop_script = ds_ai::detect_text_script_family(&result.proposed);
        let cross_script_compact = !orig_script.is_compact() && prop_script.is_compact();
        Self {
            note_id,
            doc_revision,
            target,
            prompt_label,
            kind,
            unchanged,
            orig_non_ws_chars,
            prop_non_ws_chars,
            cross_script_compact,
            result,
        }
    }
}

/// Pending confirmation for a quick background enqueue action in Settings > AI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBgQuickConfirm {
    pub scope: BatchAiScope,
    pub kind: AiBgTaskKind,
    pub filter: BatchAiFilter,
    pub count: usize,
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
#[derive(Debug, Clone)]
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
    pub prompt_form_scope: AiPromptScope,
    pub translate_target: Locale,
    pub translate_use_custom: bool,
    pub translate_bilingual: bool,
    pub translate_preserve_fmt: bool,
    pub key_status: HashMap<String, bool>,
    pub settings_section: AiSettingsSection,
    pub bg_scope: AiBgScopeChoice,
    pub batch_filter: BatchAiFilter,
    pub batch_kind: AiBgTaskKind,
    pub batch_translate_target: Locale,
    pub batch_translate_use_custom: bool,
    pub batch_translate_overwrite: bool,
    pub batch_rewrite_prompt_id: Option<String>,
    pub batch_rewrite_use_custom: bool,
    pub batch_rewrite_overwrite: bool,
    pub pending_bg_quick: Option<PendingBgQuickConfirm>,
    pub bg_worker_error: Option<String>,
}

impl Default for AiSession {
    fn default() -> Self {
        Self {
            seq: 0,
            selected_prompt_id: None,
            rewrite: AiTask::Idle,
            title_summary: AiTask::Idle,
            todos: AiTask::Idle,
            tags: AiTask::Idle,
            synth: AiTask::Idle,
            smart: AiTask::Idle,
            conflict: AiTask::Idle,
            conflict_note_id: None,
            test_connection: AiTask::Idle,
            profile_form_kind: AiProviderKind::default(),
            editing_profile_id: None,
            editing_prompt_id: None,
            prompt_form_scope: AiPromptScope::Any,
            translate_target: Locale::En,
            translate_use_custom: false,
            translate_bilingual: false,
            translate_preserve_fmt: true,
            key_status: HashMap::new(),
            settings_section: AiSettingsSection::All,
            bg_scope: AiBgScopeChoice::AllNotes,
            batch_filter: BatchAiFilter::PendingOnly,
            batch_kind: AiBgTaskKind::Tag,
            batch_translate_target: Locale::En,
            batch_translate_use_custom: false,
            batch_translate_overwrite: false,
            batch_rewrite_prompt_id: None,
            batch_rewrite_use_custom: false,
            batch_rewrite_overwrite: false,
            pending_bg_quick: None,
            bg_worker_error: None,
        }
    }
}

impl AiSession {
    /// Starts a new request generation; results from older generations are discarded.
    pub fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    /// Clears all per-modal workflow results and advances `seq` so late in-flight responses are dropped.
    pub fn reset_workflows(&mut self) {
        self.next_seq();
        self.rewrite = AiTask::Idle;
        self.title_summary = AiTask::Idle;
        self.todos = AiTask::Idle;
        self.tags = AiTask::Idle;
        self.synth = AiTask::Idle;
        self.smart = AiTask::Idle;
    }

    /// Invalidates any active rewrite/translation request and result when options change.
    pub fn invalidate_rewrite(&mut self) {
        self.next_seq();
        self.rewrite = AiTask::Idle;
    }

    /// Toggles extracted to-do `idx` in the checklist.
    pub fn toggle_todo(&mut self, idx: usize) {
        if let Some(pick) = self.todos.ready_mut().and_then(|v| v.get_mut(idx)) {
            pick.selected = !pick.selected;
        }
    }

    /// Selects or deselects every extracted to-do item in the checklist.
    pub fn set_all_todos(&mut self, selected: bool) {
        if let Some(picks) = self.todos.ready_mut() {
            for pick in picks {
                pick.selected = selected;
            }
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
    pub profile_temp_input: Entity<TextInput>,
    pub profile_max_tokens_input: Entity<TextInput>,
    pub profile_timeout_input: Entity<TextInput>,
    /// Masked API key field; the value is written only to `CredentialVault`.
    pub api_key_input: Entity<TextInput>,
    pub prompt_name_input: Entity<TextInput>,
    pub prompt_desc_input: Entity<TextInput>,
    pub prompt_system_input: Entity<TextInput>,
    pub prompt_template_input: Entity<TextInput>,
    pub excluded_tag_input: Entity<TextInput>,
    pub output_lang_input: Entity<TextInput>,
    pub translate_custom_lang_input: Entity<TextInput>,
    pub translate_glossary_input: Entity<TextInput>,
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
        let loc = Locale::default();
        Self {
            session: AiSession::default(),
            instruction_input: multi(cx, ai_t(loc, AiText::PhInstruction)),
            nl_query_input: multi(cx, ai_t(loc, AiText::PhNlQuery)),
            smart_title_input: line(cx, ai_t(loc, AiText::PhSmartTitle)),
            profile_name_input: line(cx, ai_t(loc, AiText::PhProfileName)),
            profile_url_input: line(cx, ai_t(loc, AiText::PhProfileUrl)),
            profile_model_input: line(cx, ai_t(loc, AiText::PhProfileModel)),
            profile_temp_input: line(cx, ai_t(loc, AiText::PhProfileTemp)),
            profile_max_tokens_input: line(cx, ai_t(loc, AiText::PhProfileMaxTokens)),
            profile_timeout_input: line(cx, ai_t(loc, AiText::PhProfileTimeout)),
            api_key_input: cx.new(|cx| {
                TextInput::new(cx)
                    .with_placeholder(ai_t(loc, AiText::PhApiKey))
                    .with_masked(true)
                    .with_min_height(30.0)
            }),
            prompt_name_input: line(cx, ai_t(loc, AiText::PhPromptName)),
            prompt_desc_input: line(cx, ai_t(loc, AiText::PhPromptDesc)),
            prompt_system_input: multi(cx, ai_t(loc, AiText::PhPromptSystem)),
            prompt_template_input: multi(cx, ai_t(loc, AiText::PhPromptTemplate)),
            excluded_tag_input: line(cx, ai_t(loc, AiText::PhExcludedTag)),
            output_lang_input: line(cx, ai_t(loc, AiText::PhCustomOutputLang)),
            translate_custom_lang_input: line(cx, ai_t(loc, AiText::PhCustomOutputLang)),
            translate_glossary_input: line(cx, ai_t(loc, AiText::PhGlossary)),
        }
    }

    /// Clears sensitive masked inputs (API key) when settings or modals close.
    pub fn clear_sensitive_inputs(&self, cx: &mut App) {
        self.api_key_input.update(cx, |inp, cx| inp.clear(cx));
    }

    /// Updates localized placeholders for all AI text inputs across all 21 UI locales.
    pub fn sync_placeholders(&self, loc: crate::i18n_ui::UiLocale, cx: &mut App) {
        let set = |ent: &Entity<TextInput>, key: AiText, cx: &mut App| {
            let ph = ai_t(loc, key);
            ent.update(cx, |inp, cx| inp.set_placeholder(ph, cx));
        };
        set(&self.instruction_input, AiText::PhInstruction, cx);
        set(&self.nl_query_input, AiText::PhNlQuery, cx);
        set(&self.smart_title_input, AiText::PhSmartTitle, cx);
        set(&self.profile_name_input, AiText::PhProfileName, cx);
        set(&self.profile_url_input, AiText::PhProfileUrl, cx);
        set(&self.profile_model_input, AiText::PhProfileModel, cx);
        set(&self.profile_temp_input, AiText::PhProfileTemp, cx);
        set(&self.profile_max_tokens_input, AiText::PhProfileMaxTokens, cx);
        set(&self.profile_timeout_input, AiText::PhProfileTimeout, cx);
        set(&self.api_key_input, AiText::PhApiKey, cx);
        set(&self.prompt_name_input, AiText::PhPromptName, cx);
        set(&self.prompt_desc_input, AiText::PhPromptDesc, cx);
        set(&self.prompt_system_input, AiText::PhPromptSystem, cx);
        set(&self.prompt_template_input, AiText::PhPromptTemplate, cx);
        set(&self.excluded_tag_input, AiText::PhExcludedTag, cx);
        set(&self.output_lang_input, AiText::PhCustomOutputLang, cx);
        set(&self.translate_custom_lang_input, AiText::PhCustomOutputLang, cx);
        set(&self.translate_glossary_input, AiText::PhGlossary, cx);
    }
}

/// Every user intent emitted by AI views (settings tab, editor menu, modals, conflict card).
#[derive(Debug, Clone)]
pub enum AiAction {
    // Settings (`#1`, `#10`)
    ToggleEnabled,
    ToggleLocalOnly,
    SetOutputLanguage(AiOutputLanguage),
    ApplyCustomOutputLanguage,
    ToggleExcludedNotebook(ObjectId),
    AddExcludedTag,
    RemoveExcludedTag(String),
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
    DuplicatePrompt(String),
    SetPromptFormScope(AiPromptScope),
    SavePrompt,
    CancelPromptEdit,
    DeletePrompt(String),
    // Editor (`#8`, `#10`, `#11`, `#12`, `#13`)
    OpenRewrite,
    OpenTranslate,
    SetTranslateTarget(Locale),
    SetTranslateCustom(bool),
    ToggleTranslateBilingual,
    ToggleTranslatePreserveFmt,
    RunTranslate,
    CopyRewrite,
    SaveTranslationAsNote,
    SelectPrompt(Option<String>),
    RunRewrite,
    ApplyRewrite(AiApplyMode),
    OpenTitleSummary,
    ApplyTitle,
    InsertSummary,
    CopySummary,
    OpenExtractTodos,
    ToggleTodo(usize),
    SelectAllTodos(bool),
    CreateTodos,
    OpenAutoTag,
    ToggleTag(String),
    ApplyTags,
    MoveToSuggestedNotebook,
    ApplyTagsAndMove,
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
    // Background inference queue & batch workflows
    SetSettingsSection(AiSettingsSection),
    SetBgScope(AiBgScopeChoice),
    ToggleBgQueuePaused,
    ToggleBgTagsAutoMove,
    EnqueueBgQuick {
        kind: AiBgTaskKind,
        filter: BatchAiFilter,
    },
    ConfirmEnqueueBgQuick,
    CancelEnqueueBgQuick,
    RetryFailedBgJobs(Option<AiBgTaskKind>),
    ClearFinishedBgJobs,
    CancelQueuedBgJobs,
    OpenBatch(BatchAiScope),
    SetBatchFilter(BatchAiFilter),
    SetBatchKind(AiBgTaskKind),
    SetBatchTranslateTarget(Locale),
    SetBatchTranslateCustom(bool),
    SetBatchTranslateOverwrite(bool),
    SetBatchRewritePrompt(Option<String>),
    SetBatchRewriteOverwrite(bool),
    SubmitBatchModal,
    /// Re-runs the request behind the current modal.
    Retry,
    Close,
}
