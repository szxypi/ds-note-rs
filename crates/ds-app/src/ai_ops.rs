//! AI privacy guards and editor/state write-back operations on [`AppState`].
//!
//! Every write-back that touches the editor document pushes exactly one undo entry so a
//! single `Ctrl+Z` reverts an accepted AI proposal.

use crate::ai_state::{AiApplyMode, AiBgScopeChoice, BatchAiFilter, BatchAiScope, RewriteTarget};
use crate::i18n_ui::UiLocale;
use crate::rich_input_rules::split_runs_at_byte;
use crate::rich_markdown::{markdown_to_rich_doc, rich_doc_to_markdown};
use crate::rich_model::{BlockAlign, InlineRun, RichBlock, RichDocument, renumber_ordered_lists};
use crate::rich_ops::splice_runs;
use crate::state::{AppState, SidebarNav};
use crate::text_input_utf16::clamp_byte_range;
use ds_ai::{AiConflictMerge, AiError, AiExtractedTodo, AiSmartQueryCatalog, AiSynthesizedNote, AiTitleSummary};
use crate::ai_i18n::{AiText, ai_t};
use ds_types::{
    AiBackgroundJob, AiBackgroundJobDraft, AiBgTaskKind, AiJobQueueCounts, AiNoteTaskState,
    AiNoteTaskStatus, AiPromptScope, AiSettings,
};
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::{
    Attachment, Note, NoteSummary, OwnerInfo, PermissionLevel, SearchQuery, SmartNotebook, Subtask,
    Todo,
};
use ds_types::sync_types::ConflictInfo;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

/// Reason an AI action is refused before any data leaves the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiBlock {
    Disabled,
    NoProfile,
    NoNote,
    Encrypted,
    ReadOnly,
    Excluded(String),
    Stale,
    EmptyOutput,
    TruncatedOutput,
    Storage(String),
}

impl AiBlock {
    /// Returns a localized user-facing notice across all 21 UI locales.
    #[must_use]
    pub fn message(&self, locale: UiLocale) -> String {
        match self {
            Self::Disabled => ai_t(locale, AiText::ErrDisabled).to_owned(),
            Self::NoProfile => ai_t(locale, AiText::ErrNoProfile).to_owned(),
            Self::NoNote => ai_t(locale, AiText::ErrNoNote).to_owned(),
            Self::Encrypted => ai_t(locale, AiText::ErrEncrypted).to_owned(),
            Self::ReadOnly => ai_t(locale, AiText::ErrReadOnly).to_owned(),
            Self::Excluded(why) => format!("{} ({why})", ai_t(locale, AiText::ErrExcluded)),
            Self::Stale => ai_t(locale, AiText::ErrStale).to_owned(),
            Self::EmptyOutput => ai_t(locale, AiText::ErrEmptyOutput).to_owned(),
            Self::TruncatedOutput => ai_t(locale, AiText::ErrTruncatedOutput).to_owned(),
            Self::Storage(err) => err.clone(),
        }
    }
}

/// Converts an [`AiError`] to a localized, credential-free message across all 21 UI locales.
#[must_use]
pub fn ai_error_text(err: &AiError, locale: UiLocale) -> String {
    match err {
        AiError::EncryptedNoteForbidden => AiBlock::Encrypted.message(locale),
        AiError::Disabled => AiBlock::Disabled.message(locale),
        AiError::NoActiveProfile => AiBlock::NoProfile.message(locale),
        AiError::ExcludedByPrivacyPolicy(why) => AiBlock::Excluded(why.clone()).message(locale),
        AiError::LocalOnlyBlocked { .. } => ai_t(locale, AiText::ErrLocalOnly).to_owned(),
        AiError::MissingApiKey { .. } => ai_t(locale, AiText::ErrMissingKey).to_owned(),
        other => format!("{}: {other}", ai_t(locale, AiText::ErrRequestFailed)),
    }
}

/// Splices `proposed` into Markdown `md` and returns `(next_markdown, selection_of_inserted_text)`.
#[must_use]
pub fn apply_rewrite_markdown(
    md: &str,
    range: Option<Range<usize>>,
    proposed: &str,
    mode: AiApplyMode,
) -> (String, Range<usize>) {
    let text = proposed.trim_end_matches(['\n', '\r']);
    if text.trim().is_empty() {
        return (md.to_owned(), 0..0);
    }
    let range = range.map(|r| clamp_byte_range(md, r)).filter(|r| !r.is_empty());
    match (range, mode) {
        (Some(r), AiApplyMode::Replace) => {
            let out = format!("{}{text}{}", &md[..r.start], &md[r.end..]);
            (out, r.start..r.start + text.len())
        }
        (Some(r), AiApplyMode::InsertBelow) => {
            let insert = format!("\n\n{text}");
            let out = format!("{}{insert}{}", &md[..r.end], &md[r.end..]);
            let start = r.end + 2;
            (out, start..start + text.len())
        }
        (None, AiApplyMode::Replace) => (text.to_owned(), 0..text.len()),
        (None, AiApplyMode::InsertBelow) => {
            let head = md.trim_end();
            let sep = if head.is_empty() { "" } else { "\n\n" };
            let start = head.len() + sep.len();
            (format!("{head}{sep}{text}"), start..start + text.len())
        }
    }
}

/// Renders a TL;DR block (summary plus key points) as Markdown using English heading (`TL;DR`).
#[must_use]
pub fn summary_markdown(ts: &AiTitleSummary) -> String {
    summary_markdown_for_locale(ts, ds_core::i18n::Locale::En)
}

/// Renders a summary callout block (summary plus key points) localized to `locale`.
#[must_use]
pub fn summary_markdown_for_locale(ts: &AiTitleSummary, locale: UiLocale) -> String {
    let heading = ds_ai::localized_summary_heading(locale);
    let mut md = format!("> **{} {heading}** {}\n", ds_ai::AI_SUMMARY_MARKER, ts.summary.trim());
    for point in ts.key_points.iter().filter(|p| !p.trim().is_empty()) {
        md.push_str(&format!("\n- {}", point.trim()));
    }
    md.push('\n');
    md
}

/// Returns the number of leading blocks belonging to an AI-generated summary callout
/// (`> **✦ {heading}** ...` + optional bullet points + `HorizontalRule`), or `0` if absent.
#[must_use]
pub fn strip_leading_ai_summary_count(blocks: &[Arc<RichBlock>]) -> usize {
    let Some(first) = blocks.first() else {
        return 0;
    };
    let RichBlock::Blockquote { text } = first.as_ref() else {
        return 0;
    };
    if !ds_ai::is_ai_summary_callout_text(text) {
        return 0;
    }
    let mut idx = 1;
    while matches!(blocks.get(idx).map(Arc::as_ref), Some(RichBlock::BulletItem { .. })) {
        idx += 1;
    }
    if matches!(blocks.get(idx).map(Arc::as_ref), Some(RichBlock::HorizontalRule)) {
        idx + 1
    } else {
        0
    }
}

/// Removes a leading AI-generated summary callout (`> **✦ {heading}**` + optional bullet points +
/// `HorizontalRule`) from `blocks` so background/manual summary regeneration replaces it cleanly
/// without discarding user-authored blockquotes, images, tables, or formatting below it.
#[must_use]
pub fn strip_leading_ai_summary_blocks(blocks: &[Arc<RichBlock>]) -> &[Arc<RichBlock>] {
    &blocks[strip_leading_ai_summary_count(blocks)..]
}

/// Block delta applied to the active RichText document when a background summary runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BgSummaryActiveDelta {
    pub stripped_blocks: usize,
    pub inserted_blocks: usize,
}

/// Snapshot captured when a background translation job is claimed, used to reject stale overwrites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgNoteClaimSnapshot {
    pub claimed_mtime: i64,
    pub claimed_active_revision: Option<u64>,
    pub claimed_content_hash: [u8; 32],
}

/// Computes a SHA-256 digest of a note's HTML body for stale-overwrite detection.
#[must_use]
pub fn hash_note_content(html: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(html.as_bytes());
    hasher.finalize().into()
}

type BgOverviewCacheEntry = (u64, BatchAiScope, AiBgOverview, Vec<(AiBackgroundJob, String)>);

type BatchPreviewCacheEntry = (
    u64,
    BatchAiScope,
    AiBgTaskKind,
    BatchAiFilter,
    bool,
    AiBgOverview,
    usize,
    usize,
);

/// Memoized UI summaries for the topbar badge, Settings > AI card, and Batch AI modal.
#[derive(Debug, Default)]
pub(crate) struct AiBgUiCache {
    counts: Option<(u64, AiJobQueueCounts)>,
    overview: Option<BgOverviewCacheEntry>,
    batch_preview: Option<BatchPreviewCacheEntry>,
}

/// Per-kind eligibility counts across a note scope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiKindScopeCounts {
    pub eligible: usize,
    pub pending: usize,
    pub failed: usize,
}

/// Live background inference queue counters and per-kind state counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiBgOverview {
    pub queued: usize,
    pub running: usize,
    pub completed: usize,
    pub failed: usize,
    pub eligible_total: usize,
    pub skipped_excluded_or_encrypted: usize,
    /// Eligible notes in scope where either Tag or Summary has not succeeded at current `mtime`.
    pub unprocessed_primary: usize,
    pub tag: AiKindScopeCounts,
    pub summary: AiKindScopeCounts,
    pub title: AiKindScopeCounts,
    pub todos: AiKindScopeCounts,
    pub translate_failed: usize,
    pub rewrite_failed: usize,
}

/// Optional parameters for collecting background AI job drafts in [`AppState::ai_collect_bg_drafts`].
#[derive(Debug, Clone, Default)]
pub struct AiBgDraftOptions<'a> {
    pub target_lang: Option<&'a str>,
    pub prompt_id: Option<&'a str>,
    pub custom_instruction: Option<&'a str>,
    pub overwrite_target: bool,
}

/// Returns `true` when `summary` is encrypted, recycled, archived, or excluded by AI privacy policy.
#[must_use]
pub fn ai_note_summary_is_excluded(summary: &NoteSummary, settings: &AiSettings) -> bool {
    summary.encrypt
        || summary.recycle
        || summary.archive
        || ds_ai::check_note_metadata_ai_allowed(&summary.parent_id, &summary.tags, settings)
            .is_err()
}

fn empty_paragraph() -> Arc<RichBlock> {
    Arc::new(RichBlock::Paragraph { runs: vec![InlineRun::plain("")], align: BlockAlign::Left, indent: 0 })
}

fn runs_have_text(runs: &[InlineRun]) -> bool {
    runs.iter().any(|r| !r.text.trim().is_empty())
}

/// Returns `true` when at least one block contains meaningful (non-whitespace) content.
#[must_use]
pub(crate) fn rich_blocks_have_content(blocks: &[Arc<RichBlock>]) -> bool {
    blocks.iter().any(|block| match block.as_ref() {
        RichBlock::Paragraph { runs, .. }
        | RichBlock::Heading { runs, .. }
        | RichBlock::BulletItem { runs, .. }
        | RichBlock::OrderedItem { runs, .. } => runs_have_text(runs),
        RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
            !text.trim().is_empty()
        }
        RichBlock::CodeBlock { code, .. } => !code.trim().is_empty(),
        RichBlock::Table { rows, .. } => {
            rows.iter().any(|row| row.iter().any(|cell| !cell.trim().is_empty()))
        }
        RichBlock::HorizontalRule
        | RichBlock::InlineImage { .. }
        | RichBlock::InlinePdf { .. } => true,
    })
}

impl AppState {
    /// Checks that AI is enabled and a provider profile is active.
    pub fn ai_readiness(&self) -> Result<(), AiBlock> {
        let ai = &self.settings.ai;
        if !ai.enabled {
            return Err(AiBlock::Disabled);
        }
        ai.active_profile().map(|_| ()).ok_or(AiBlock::NoProfile)
    }

    /// Returns the active note when AI may read it (never for encrypted notes, even unlocked).
    pub fn ai_note_guard(&self, require_editable: bool) -> Result<&Note, AiBlock> {
        let note = self.active_note.as_ref().ok_or(AiBlock::NoNote)?;
        if ds_ai::is_note_encrypted(note) {
            return Err(AiBlock::Encrypted);
        }
        ds_ai::ensure_note_ai_allowed(note, &self.settings.ai).map_err(|e| match e {
            AiError::ExcludedByPrivacyPolicy(why) => AiBlock::Excluded(why),
            _ => AiBlock::Encrypted,
        })?;
        if require_editable && !self.is_active_note_editable() {
            return Err(AiBlock::ReadOnly);
        }
        Ok(note)
    }

    /// Returns a privacy-checked snapshot of the active note with live editor title and body.
    pub fn ai_active_note_snapshot(&mut self) -> Result<Note, AiBlock> {
        self.ai_note_guard(false)?;
        self.flush_markdown_to_doc();
        let mut note = self.active_note.clone().ok_or(AiBlock::NoNote)?;
        note.title = self.editor_title.clone();
        note.content = self.editor_doc.to_html();
        Ok(note)
    }

    /// Loads note `id` with its plaintext body for AI, refusing encrypted or excluded notes.
    pub fn ai_load_note(&self, id: &ObjectId, settings: &AiSettings) -> Result<Note, AiBlock> {
        let mut note = self.note_store.get_note(id).map_err(|_| AiBlock::NoNote)?;
        if ds_ai::is_note_encrypted(&note) {
            return Err(AiBlock::Encrypted);
        }
        if let Ok(raw) = self.blob_store.get_note_content(id)
            && let Ok(html) = String::from_utf8(raw)
            && !html.is_empty()
        {
            note.content = html;
        }
        ds_ai::ensure_note_ai_allowed(&note, settings).map_err(|e| match e {
            AiError::ExcludedByPrivacyPolicy(why) => AiBlock::Excluded(why),
            _ => AiBlock::Encrypted,
        })?;
        Ok(note)
    }

    /// Writes an accepted rewrite into the RichText document as one undo step; returns the focus block.
    pub fn ai_apply_rewrite_rich(&mut self, target: &RewriteTarget, proposed: &str, mode: AiApplyMode) -> Option<usize> {
        if self.ai_note_guard(true).is_err() || proposed.trim().is_empty() {
            return None;
        }
        let parsed = markdown_to_rich_doc(proposed.trim_end()).blocks;
        if parsed.is_empty() || !rich_blocks_have_content(&parsed) {
            return None;
        }
        let (old_title, old_blocks) = (self.editor_title.clone(), self.editor_doc.blocks.clone());
        let len = old_blocks.len();
        let focus = match (target, mode) {
            (RewriteTarget::RichSelection { block_idx, range }, _) if *block_idx < len => {
                let idx = *block_idx;
                if mode == AiApplyMode::InsertBelow {
                    self.editor_doc.blocks.splice(idx + 1..idx + 1, parsed);
                    idx + 1
                } else {
                    self.replace_selection_in_block(idx, range.clone(), proposed, parsed);
                    idx
                }
            }
            (_, AiApplyMode::Replace) => { self.editor_doc.blocks = parsed; 0 }
            (_, AiApplyMode::InsertBelow) => { self.editor_doc.blocks.extend(parsed); len }
        };
        if self.editor_doc.blocks.is_empty() { self.editor_doc.blocks.push(empty_paragraph()); }
        renumber_ordered_lists(&mut self.editor_doc.blocks);
        if self.editor_doc.blocks == old_blocks { return None; }
        let new_blocks = self.editor_doc.blocks.clone();
        self.editor_undo.push_replace_all(old_title.clone(), old_blocks, old_title, new_blocks);
        self.mark_editor_dirty();
        self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
        self.editor_markdown_ahead = false;
        Some(focus.min(self.editor_doc.blocks.len() - 1))
    }

    fn replace_selection_in_block(&mut self, idx: usize, range: Range<usize>, proposed: &str, parsed: Vec<Arc<RichBlock>>) {
        let block = Arc::clone(&self.editor_doc.blocks[idx]);
        let single_line = !proposed.trim().contains('\n');
        if let Some(runs) = block.runs() {
            if single_line {
                let mut next = (*block).clone();
                if let Some(r) = next.runs_mut() { splice_runs(r, range, proposed.trim(), None); }
                self.editor_doc.blocks[idx] = Arc::new(next);
                return;
            }
            let ((left, _), (_, right)) = (split_runs_at_byte(runs, range.start), split_runs_at_byte(runs, range.end));
            let mut replacement = Vec::with_capacity(parsed.len() + 2);
            if runs_have_text(&left) {
                let mut head = (*block).clone();
                if let Some(r) = head.runs_mut() { *r = left; }
                replacement.push(Arc::new(head));
            }
            replacement.extend(parsed);
            if runs_have_text(&right) {
                replacement.push(Arc::new(RichBlock::Paragraph { runs: right, align: BlockAlign::Left, indent: 0 }));
            }
            self.editor_doc.blocks.splice(idx..=idx, replacement);
            return;
        }
        let mut next = (*block).clone();
        let text_slot = match &mut next {
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => Some(text),
            RichBlock::CodeBlock { code, .. } => Some(code),
            _ => None,
        };
        match text_slot {
            Some(text) if single_line => {
                let r = clamp_byte_range(text, range);
                text.replace_range(r, proposed.trim());
                self.editor_doc.blocks[idx] = Arc::new(next);
            }
            _ => { self.editor_doc.blocks.splice(idx..=idx, parsed); }
        }
    }

    fn prepend_summary_blocks_to_active_editor(
        &mut self,
        mut head: Vec<Arc<RichBlock>>,
    ) -> BgSummaryActiveDelta {
        self.flush_markdown_to_doc();
        let inserted_blocks = head.len();
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();
        let stripped_blocks = strip_leading_ai_summary_count(&old_blocks);
        head.extend(old_blocks[stripped_blocks..].iter().cloned());
        self.editor_doc = RichDocument { blocks: head };
        renumber_ordered_lists(&mut self.editor_doc.blocks);
        let new_blocks = self.editor_doc.blocks.clone();
        self.editor_undo
            .push_replace_all(old_title.clone(), old_blocks, old_title, new_blocks);
        self.mark_editor_dirty();
        self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
        BgSummaryActiveDelta {
            stripped_blocks,
            inserted_blocks,
        }
    }

    /// Prepends the AI summary callout to the RichText document as one undo step, replacing any
    /// prior AI-generated summary callout without touching user-authored blockquotes.
    pub fn ai_insert_summary_rich(&mut self, ts: &AiTitleSummary) -> bool {
        if self.ai_note_guard(true).is_err() || ts.summary.trim().is_empty() {
            return false;
        }
        let mut head = markdown_to_rich_doc(&summary_markdown_for_locale(ts, self.locale)).blocks;
        head.push(Arc::new(RichBlock::HorizontalRule));
        self.prepend_summary_blocks_to_active_editor(head);
        true
    }

    /// Creates linked To-Dos for the checked extracted items; returns how many were saved.
    pub fn ai_create_todos(&mut self, items: &[AiExtractedTodo], note_id: Option<ObjectId>) -> usize {
        let mut created = 0usize;
        for item in items {
            let title = item.title.trim();
            if title.is_empty() {
                continue;
            }
            let todo = Todo {
                object_id: ObjectId::mint_local(LocalPrefix::Todo),
                remote_object_id: None,
                title: title.to_owned(),
                done: false,
                due_date: item.due_date.filter(|&d| d > 0),
                priority: item.priority,
                reminder_offset: self.settings.todo_reminder_offset,
                note_id: note_id.clone(),
                new_add: true,
                star: false,
                parent_id: None,
                comment: item.comment.trim().to_owned(),
                subtasks: item
                    .subtasks
                    .iter()
                    .filter(|s| !s.trim().is_empty())
                    .enumerate()
                    .map(|(i, s)| Subtask { id: format!("sub_{}", i + 1), title: s.trim().to_owned(), done: false })
                    .collect(),
            };
            if self.note_store.save_todo(&todo, true).is_ok() {
                created += 1;
            }
        }
        if created > 0 {
            self.todos = self.note_store.list_todos().unwrap_or_default();
            self.mark_sidebar_data_dirty();
            self.refresh_pending_sync_count();
        }
        created
    }

    /// Adds `tags` to the active note; returns how many were newly attached.
    pub fn ai_apply_tags(&mut self, tags: &[String]) -> usize {
        if self.ai_note_guard(true).is_err() {
            return 0;
        }
        let before = self.active_note.as_ref().map_or(0, |n| n.tags.len());
        for tag in tags {
            self.add_tag_to_active_note(tag);
        }
        self.active_note.as_ref().map_or(0, |n| n.tags.len()).saturating_sub(before)
    }

    /// Creates, populates, saves, and opens a new note from AI-generated title, markdown, and tags.
    pub fn ai_create_note_with_body(&mut self, title: &str, markdown: &str, tags: &[String]) -> ObjectId {
        self.ai_create_note_with_body_and_attachments(title, markdown, tags, &BTreeMap::new())
    }

    /// Creates, populates, clones attachments onto, saves, and opens a new note.
    pub fn ai_create_note_with_body_and_attachments(
        &mut self,
        title: &str,
        markdown: &str,
        tags: &[String],
        source_attachments: &BTreeMap<String, Attachment>,
    ) -> ObjectId {
        let id = self.create_new_note(false);
        self.editor_title = title.trim().to_owned();
        self.editor_doc = markdown_to_rich_doc(markdown);
        self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
        self.editor_markdown_ahead = false;
        self.editor_undo.clear();
        if !source_attachments.is_empty() {
            let cloned = self.clone_note_attachments_for_copy(source_attachments, &id);
            if let Some(active) = &mut self.active_note {
                active.attachments = cloned;
            }
        }
        self.mark_editor_dirty();
        let _ = self.save_active_note();
        for tag in tags {
            self.add_tag_to_active_note(tag);
        }
        id
    }

    /// Creates and opens a new note from a synthesized draft.
    pub fn ai_create_synth_note(&mut self, synth: &AiSynthesizedNote) -> ObjectId {
        self.ai_create_note_with_body(&synth.title, &synth.markdown, &synth.suggested_tags)
    }

    /// Returns workspace notebooks, tags, and stacks offered to the smart query generator.
    #[must_use]
    pub fn ai_smart_catalog(&self) -> AiSmartQueryCatalog {
        let mut stacks = BTreeSet::new();
        let notebooks = self
            .notebooks
            .iter()
            .inspect(|nb| {
                if let Some(s) = nb.stack.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    stacks.insert(s.to_owned());
                }
            })
            .map(|nb| (nb.object_id.clone(), self.notebook_display_title(nb)))
            .collect();
        AiSmartQueryCatalog {
            notebooks,
            tags: self.ai_tag_catalog(),
            stacks: stacks.into_iter().collect(),
        }
    }

    /// Returns sorted unique tag titles.
    #[must_use]
    pub fn ai_tag_catalog(&self) -> Vec<String> {
        let set: BTreeSet<String> = self.tags.iter().map(|t| t.title.clone()).collect();
        set.into_iter().collect()
    }

    /// Returns writable non-archived notebooks as `(id, title)` for notebook suggestions.
    #[must_use]
    pub fn ai_notebook_catalog(&self) -> Vec<(ObjectId, String)> {
        let (stacks, unstacked) = self.writable_notebooks_grouped();
        stacks
            .into_iter()
            .flat_map(|(_, nbs)| nbs)
            .chain(unstacked)
            .map(|nb| (nb.object_id.clone(), self.notebook_display_title(nb)))
            .collect()
    }

    /// Evaluates `query` locally for the smart notebook live preview (max 50 rows).
    #[must_use]
    pub fn ai_smart_preview(&self, query: &SearchQuery) -> Vec<NoteSummary> {
        self.note_store.search_notes(query).unwrap_or_default().into_iter().take(50).collect()
    }

    /// Saves `query` as a new smart notebook and navigates to it.
    pub fn ai_save_smart_notebook(&mut self, title: &str, query: &SearchQuery) -> Option<ObjectId> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return None;
        }
        let now = chrono::Utc::now().timestamp();
        let smart = SmartNotebook {
            object_id: ObjectId::mint_local(LocalPrefix::SmartNotebook),
            remote_object_id: None,
            title: trimmed.to_owned(),
            owner: OwnerInfo {
                uid: self.server_info.as_ref().map_or(1024, |s| s.uid),
                display_name: self.server_info.as_ref().map_or_else(|| "scott".to_owned(), |s| s.username.clone()),
            },
            acl: None,
            mtime: now,
            ctime: now,
            link_id: None,
            query: serde_json::to_string(query).unwrap_or_else(|_| "{}".to_owned()),
            category: "smart".to_owned(),
            perm: PermissionLevel::Rw,
        };
        let id = smart.object_id.clone();
        self.note_store.save_smart_notebook(&smart, true).ok()?;
        self.refresh_all();
        self.select_nav(SidebarNav::SmartNotebook(id.clone()));
        Some(id)
    }

    /// Resolves a `1064` conflict with an AI-merged body, keeping the server `ver` so the push succeeds.
    pub fn ai_apply_conflict_merge(&mut self, info: &ConflictInfo, merge: &AiConflictMerge) -> Result<(), AiBlock> {
        let mut note = self.note_store.get_note(&info.note_id).map_err(|_| AiBlock::NoNote)?;
        ds_ai::ensure_note_ai_allowed(&note, &self.settings.ai).map_err(|e| match e {
            AiError::ExcludedByPrivacyPolicy(why) => AiBlock::Excluded(why),
            _ => AiBlock::Encrypted,
        })?;
        if ds_ai::ensure_conflict_not_encrypted(info).is_err() {
            return Err(AiBlock::Encrypted);
        }
        if merge.merged_markdown.trim().is_empty() || merge.merged_html.trim().is_empty() {
            return Err(AiBlock::EmptyOutput);
        }
        let merged_doc = RichDocument::from_html(&merge.merged_html);
        if !rich_blocks_have_content(&merged_doc.blocks) {
            return Err(AiBlock::EmptyOutput);
        }
        let is_active = self.active_note.as_ref().is_some_and(|a| a.object_id == info.note_id);
        let title = merge.merged_title.trim();
        note.title = if title.is_empty() { info.local_title.clone() } else { title.to_owned() };
        note.content = merge.merged_html.clone();
        note.brief = merged_doc.plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);
        note.ver = info.server_ver.clone();
        note.mtime = chrono::Utc::now().timestamp();
        note.commit_msg = Some(crate::state_ops::DEFAULT_EDIT_COMMIT_MSG.to_owned());
        let deleted_atts = self
            .note_store
            .get_sync_conflict_for_note(&info.note_id)
            .ok()
            .flatten()
            .map(|r| r.deleted_attachments)
            .unwrap_or_default();
        if self.sqlite_store.is_none() {
            self.blob_store
                .put_note_content(&note.object_id, note.content.as_bytes())
                .map_err(|e| AiBlock::Storage(e.to_string()))?;
            self.clear_pending_sync_for_note(&info.note_id);
        }
        self.note_store
            .save_note_resolving_conflict(&note, true, &deleted_atts)
            .map_err(|e| AiBlock::Storage(e.to_string()))?;
        if is_active {
            self.editor_dirty = false;
        }
        self.refresh_all();
        self.refresh_pending_sync_count();
        self.active_modal = self
            .next_sync_conflict()
            .map(|r| crate::state_types::ActiveModal::Conflict(r.info));
        if is_active || !self.editor_dirty {
            self.open_note(&info.note_id);
        }
        Ok(())
    }

    /// Mutates `settings.ai`, sanitizes it, and persists `UserSetting` (API keys are never stored here).
    pub fn ai_update_settings(&mut self, f: impl FnOnce(&mut AiSettings)) {
        f(&mut self.settings.ai);
        self.settings.ai.sanitize();
        self.bump_ai_bg_revision();
        let _ = self.note_store.save_settings(&self.settings);
    }

    /// Returns the currently selected notebook when `nav` points directly at a notebook.
    #[must_use]
    pub fn current_scope_notebook(&self) -> Option<&ds_types::models::Notebook> {
        let SidebarNav::Notebook(id) = &self.nav else {
            return None;
        };
        self.notebooks.iter().find(|nb| &nb.object_id == id)
    }

    /// Maps the Settings > AI scope selector into a concrete [`BatchAiScope`].
    #[must_use]
    pub fn resolve_bg_scope(&self, choice: AiBgScopeChoice) -> BatchAiScope {
        match choice {
            AiBgScopeChoice::AllNotes => BatchAiScope::AllNotes,
            AiBgScopeChoice::CurrentNotebook => match &self.nav {
                SidebarNav::Notebook(id) => BatchAiScope::Notebook(id.clone()),
                _ => BatchAiScope::Selected(Vec::new()),
            },
            AiBgScopeChoice::SelectedNotes => BatchAiScope::Selected(self.selected_note_ids.clone()),
        }
    }

    /// Collects deduplicated candidate note summaries for `scope`.
    #[must_use]
    pub fn ai_scope_candidate_summaries(&self, scope: &BatchAiScope) -> Vec<NoteSummary> {
        match scope {
            BatchAiScope::AllNotes => self
                .note_store
                .list_notes(None, false, self.sort_by, self.sort_dir)
                .unwrap_or_default(),
            BatchAiScope::Notebook(nb_id) => self
                .note_store
                .list_notes(Some(nb_id), false, self.sort_by, self.sort_dir)
                .unwrap_or_default(),
            BatchAiScope::Selected(ids) | BatchAiScope::CurrentList { note_ids: ids, .. } => {
                let by_id: HashMap<&ObjectId, &NoteSummary> = self
                    .note_summaries
                    .iter()
                    .map(|s| (&s.object_id, s))
                    .collect();
                let mut seen = HashSet::with_capacity(ids.len());
                let mut out = Vec::with_capacity(ids.len());
                for id in ids {
                    if !seen.insert(id) {
                        continue;
                    }
                    if let Some(summary) = by_id.get(id) {
                        out.push((*summary).clone());
                    } else if let Ok(note) = self.note_store.get_note(id) {
                        out.push(note.to_summary());
                    }
                }
                out
            }
        }
    }

    /// Returns cached global queue status counts keyed by `ai_bg_revision`.
    #[must_use]
    pub fn ai_bg_queue_counts_cached(&self) -> AiJobQueueCounts {
        let mut cache = self.ai_bg_cache.lock();
        if let Some((rev, counts)) = cache.counts
            && rev == self.ai_bg_revision
        {
            return counts;
        }
        let counts = self.note_store.ai_job_queue_counts().unwrap_or_default();
        cache.counts = Some((self.ai_bg_revision, counts));
        counts
    }

    /// Returns cached `(overview, recent_jobs_with_titles)` keyed by `(ai_bg_revision, scope)`.
    #[must_use]
    pub fn ai_bg_overview_cached(
        &self,
        scope: &BatchAiScope,
    ) -> (AiBgOverview, Vec<(AiBackgroundJob, String)>) {
        {
            let cache = self.ai_bg_cache.lock();
            if let Some((rev, cached_scope, overview, recent)) = &cache.overview
                && *rev == self.ai_bg_revision
                && cached_scope == scope
            {
                return (overview.clone(), recent.clone());
            }
        }
        let overview = self.ai_bg_overview(scope);
        let titles_by_id: HashMap<&ObjectId, &str> = self
            .note_summaries
            .iter()
            .map(|s| (&s.object_id, s.title.as_str()))
            .collect();
        let recent = self
            .note_store
            .list_ai_jobs(8)
            .unwrap_or_default()
            .into_iter()
            .map(|job| {
                let title = titles_by_id
                    .get(&job.note_id)
                    .map(|t| (*t).to_owned())
                    .or_else(|| self.note_store.get_note(&job.note_id).ok().map(|n| n.title))
                    .unwrap_or_else(|| job.note_id.to_string());
                (job, title)
            })
            .collect::<Vec<_>>();
        self.ai_bg_cache.lock().overview = Some((
            self.ai_bg_revision,
            scope.clone(),
            overview.clone(),
            recent.clone(),
        ));
        (overview, recent)
    }

    /// Returns cached `(overview, queueable_count, skipped_count)` for the Batch AI modal.
    #[must_use]
    pub fn ai_batch_preview_cached(
        &self,
        scope: &BatchAiScope,
        kind: AiBgTaskKind,
        filter: BatchAiFilter,
        overwrite_target: bool,
    ) -> (AiBgOverview, usize, usize) {
        {
            let cache = self.ai_bg_cache.lock();
            if let Some((rev, sc, k, f, ow, overview, q_len, skipped)) = &cache.batch_preview
                && *rev == self.ai_bg_revision
                && sc == scope
                && *k == kind
                && *f == filter
                && *ow == overwrite_target
            {
                return (overview.clone(), *q_len, *skipped);
            }
        }
        let (overview, q_len, skipped) =
            self.ai_bg_overview_and_count(scope, Some((kind, filter, overwrite_target)));
        self.ai_bg_cache.lock().batch_preview = Some((
            self.ai_bg_revision,
            scope.clone(),
            kind,
            filter,
            overwrite_target,
            overview.clone(),
            q_len,
            skipped,
        ));
        (overview, q_len, skipped)
    }

    fn ai_bg_overview_and_count(
        &self,
        scope: &BatchAiScope,
        preview_req: Option<(AiBgTaskKind, BatchAiFilter, bool)>,
    ) -> (AiBgOverview, usize, usize) {
        let counts = self.note_store.ai_job_queue_counts().unwrap_or_default();
        let mut out = AiBgOverview {
            queued: counts.queued,
            running: counts.running,
            completed: counts.completed,
            failed: counts.failed,
            ..AiBgOverview::default()
        };
        let states: Vec<AiNoteTaskState> = self
            .note_store
            .list_ai_note_states()
            .unwrap_or_default();
        let state_map: HashMap<(&str, AiBgTaskKind), &AiNoteTaskState> = states
            .iter()
            .map(|st| ((st.note_id.as_str(), st.kind), st))
            .collect();
        let failed_translate_ids: HashSet<ObjectId> = self
            .note_store
            .list_failed_ai_job_note_ids(AiBgTaskKind::Translate)
            .unwrap_or_default();
        let failed_rewrite_ids: HashSet<ObjectId> = self
            .note_store
            .list_failed_ai_job_note_ids(AiBgTaskKind::Rewrite)
            .unwrap_or_default();

        let preview_requires_writable =
            preview_req.is_some_and(|(kind, _, overwrite)| kind.requires_writable(overwrite));
        let non_writable_ids: HashSet<ObjectId> = if preview_requires_writable {
            self.note_store
                .list_non_writable_or_encrypted_note_ids()
                .unwrap_or_default()
        } else {
            HashSet::new()
        };
        let matcher = ds_ai::AiExclusionMatcher::from_settings(&self.settings.ai);
        let mut queueable = 0usize;
        let mut skipped = 0usize;

        for s in self.ai_scope_candidate_summaries(scope) {
            if s.encrypt
                || s.recycle
                || s.archive
                || matcher.is_metadata_excluded(&s.parent_id, &s.tags)
            {
                out.skipped_excluded_or_encrypted += 1;
                skipped += 1;
                continue;
            }
            out.eligible_total += 1;
            let note_key = s.object_id.as_str();
            let update_kind = |kind: AiBgTaskKind, counts: &mut AiKindScopeCounts| -> bool {
                counts.eligible += 1;
                let st = state_map.get(&(note_key, kind)).copied();
                let ok_fresh = st.is_some_and(|st| {
                    st.status == AiNoteTaskStatus::Succeeded && st.note_mtime >= s.mtime
                });
                if !ok_fresh {
                    counts.pending += 1;
                }
                if st.is_some_and(|st| st.status == AiNoteTaskStatus::Failed) {
                    counts.failed += 1;
                }
                ok_fresh
            };
            let tag_ok = update_kind(AiBgTaskKind::Tag, &mut out.tag);
            let sum_ok = update_kind(AiBgTaskKind::Summary, &mut out.summary);
            let title_ok = update_kind(AiBgTaskKind::Title, &mut out.title);
            let todos_ok = update_kind(AiBgTaskKind::Todos, &mut out.todos);
            let translate_failed = failed_translate_ids.contains(&s.object_id);
            if translate_failed {
                out.translate_failed += 1;
            }
            let rewrite_failed = failed_rewrite_ids.contains(&s.object_id);
            if rewrite_failed {
                out.rewrite_failed += 1;
            }
            if !tag_ok || !sum_ok {
                out.unprocessed_primary += 1;
            }

            if let Some((kind, filter, overwrite)) = preview_req {
                if kind.requires_writable(overwrite) && non_writable_ids.contains(&s.object_id) {
                    skipped += 1;
                    continue;
                }
                let include = match filter {
                    BatchAiFilter::AllEligible => true,
                    BatchAiFilter::PendingOnly => match kind {
                        AiBgTaskKind::Tag => !tag_ok,
                        AiBgTaskKind::Summary => !sum_ok,
                        AiBgTaskKind::Title => !title_ok,
                        AiBgTaskKind::Todos => !todos_ok,
                        AiBgTaskKind::Translate | AiBgTaskKind::Rewrite => true,
                    },
                    BatchAiFilter::FailedOnly => match kind {
                        AiBgTaskKind::Translate => translate_failed,
                        AiBgTaskKind::Rewrite => rewrite_failed,
                        _ => state_map
                            .get(&(note_key, kind))
                            .is_some_and(|st| st.status == AiNoteTaskStatus::Failed),
                    },
                };
                if include {
                    queueable += 1;
                }
            }
        }
        (out, queueable, skipped)
    }

    /// Computes live background queue metrics and per-kind state breakdown for `scope`.
    #[must_use]
    pub fn ai_bg_overview(&self, scope: &BatchAiScope) -> AiBgOverview {
        self.ai_bg_overview_and_count(scope, None).0
    }

    /// Resolves the active template ID for batch rewrite, automatically preferring a valid
    /// current selection, then `"rewrite_polish"`, and finally the first non-`MultiNote` template.
    #[must_use]
    pub fn resolve_batch_rewrite_prompt_id(&self, current: Option<&str>) -> Option<String> {
        if let Some(id) = current
            && ds_ai::find_prompt(&self.settings.ai, id)
                .is_some_and(|p| p.scope != AiPromptScope::MultiNote)
        {
            return Some(id.to_owned());
        }
        if ds_ai::find_prompt(&self.settings.ai, "rewrite_polish")
            .is_some_and(|p| p.scope != AiPromptScope::MultiNote)
        {
            return Some("rewrite_polish".to_owned());
        }
        ds_ai::all_prompts(&self.settings.ai)
            .into_iter()
            .find(|p| p.scope != AiPromptScope::MultiNote)
            .map(|p| p.id)
    }

    /// Collects queueable [`AiBackgroundJobDraft`] items in `scope` for `(kind, filter)` along with
    /// the count of notes skipped due to encryption, archive/trash, read-only, or exclusion rules.
    #[must_use]
    pub fn ai_collect_bg_drafts(
        &self,
        scope: &BatchAiScope,
        kind: AiBgTaskKind,
        filter: BatchAiFilter,
        opts: &AiBgDraftOptions<'_>,
    ) -> (Vec<AiBackgroundJobDraft>, usize) {
        let mut skipped = 0usize;
        let states: Vec<AiNoteTaskState> = if kind.tracks_note_state()
            && filter != BatchAiFilter::AllEligible
        {
            self.note_store.list_ai_note_states().unwrap_or_default()
        } else {
            Vec::new()
        };
        let state_map: HashMap<&str, &AiNoteTaskState> = states
            .iter()
            .filter(|st| st.kind == kind)
            .map(|st| (st.note_id.as_str(), st))
            .collect();
        let failed_adhoc_ids: HashSet<ObjectId> = if !kind.tracks_note_state()
            && filter == BatchAiFilter::FailedOnly
        {
            self.note_store
                .list_failed_ai_job_note_ids(kind)
                .unwrap_or_default()
        } else {
            HashSet::new()
        };

        let requires_writable = kind.requires_writable(opts.overwrite_target);
        let non_writable_ids: HashSet<ObjectId> = if requires_writable {
            self.note_store
                .list_non_writable_or_encrypted_note_ids()
                .unwrap_or_default()
        } else {
            HashSet::new()
        };
        let matcher = ds_ai::AiExclusionMatcher::from_settings(&self.settings.ai);
        let target_lang_owned = opts.target_lang.map(str::to_owned);
        let prompt_id_owned = opts.prompt_id.map(str::to_owned);
        let custom_instruction_owned = opts.custom_instruction.map(str::to_owned);
        let mut drafts = Vec::new();

        for s in self.ai_scope_candidate_summaries(scope) {
            if s.encrypt
                || s.recycle
                || s.archive
                || matcher.is_metadata_excluded(&s.parent_id, &s.tags)
            {
                skipped += 1;
                continue;
            }
            if requires_writable && non_writable_ids.contains(&s.object_id) {
                skipped += 1;
                continue;
            }
            let include = match filter {
                BatchAiFilter::AllEligible => true,
                BatchAiFilter::PendingOnly => {
                    if kind.tracks_note_state() {
                        !state_map.get(s.object_id.as_str()).is_some_and(|st| {
                            st.status == AiNoteTaskStatus::Succeeded && st.note_mtime >= s.mtime
                        })
                    } else {
                        true
                    }
                }
                BatchAiFilter::FailedOnly => {
                    if kind.tracks_note_state() {
                        state_map
                            .get(s.object_id.as_str())
                            .is_some_and(|st| st.status == AiNoteTaskStatus::Failed)
                    } else {
                        failed_adhoc_ids.contains(&s.object_id)
                    }
                }
            };
            if include {
                drafts.push(AiBackgroundJobDraft {
                    note_id: s.object_id,
                    kind,
                    target_lang: target_lang_owned.clone(),
                    overwrite_target: opts.overwrite_target,
                    prompt_id: prompt_id_owned.clone(),
                    custom_instruction: custom_instruction_owned.clone(),
                });
            }
        }
        (drafts, skipped)
    }

    fn bg_load_writable_note(&self, note_id: &ObjectId) -> Result<(Note, String), AiBlock> {
        let note = self.ai_load_note(note_id, &self.settings.ai)?;
        if note.recycle || note.archive || note.perm != PermissionLevel::Rw {
            return Err(AiBlock::ReadOnly);
        }
        let html = note.content.clone();
        Ok((note, html))
    }

    fn persist_bg_note_update(&mut self, mut note: Note, html: Option<String>) -> Result<Note, String> {
        if let Some(next_html) = html {
            let doc = RichDocument::from_html(&next_html);
            note.content = next_html.clone();
            note.brief = doc.plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);
            let _ = self
                .blob_store
                .put_note_content(&note.object_id, next_html.as_bytes());
        }
        note.mtime = chrono::Utc::now().timestamp();
        note.commit_msg = Some(crate::state_ops::DEFAULT_EDIT_COMMIT_MSG.to_owned());
        self.note_store
            .save_note(&note, true)
            .map_err(|e| e.to_string())?;
        Ok(note)
    }

    fn apply_bg_note_in_place(&mut self, saved: &Note, tags_changed: bool, moved_or_created: bool) {
        if tags_changed || moved_or_created {
            self.refresh_all();
            return;
        }
        if !self.upsert_note_summary_in_place(saved, None) {
            self.refresh_note_list();
        }
        self.bump_ai_bg_revision();
        self.refresh_pending_sync_count();
    }

    fn sync_active_note_metadata_if_open(&mut self, saved: &Note) {
        if let Some(active) = &mut self.active_note
            && active.object_id == saved.object_id
        {
            active.tags = saved.tags.clone();
            active.parent_id = saved.parent_id.clone();
            active.title = saved.title.clone();
            active.mtime = saved.mtime;
            if !saved.ver.is_empty() {
                active.ver = saved.ver.clone();
            }
            if saved.remote_object_id.is_some() {
                active.remote_object_id = saved.remote_object_id.clone();
            }
        }
    }

    /// Atomically advances fresh sibling AI states (when requested), optionally records `kind`
    /// as succeeded at `new_mtime`, and bumps the cached AI overview revision.
    pub fn record_ai_writeback_state(
        &mut self,
        note_id: &ObjectId,
        kind: AiBgTaskKind,
        prev_mtime: i64,
        new_mtime: i64,
        preserve_siblings: bool,
        write_note_state: bool,
    ) {
        if preserve_siblings && new_mtime > prev_mtime {
            let _ = self
                .note_store
                .advance_fresh_ai_note_states(note_id, prev_mtime, new_mtime);
        }
        if write_note_state {
            let _ = self
                .note_store
                .set_ai_note_state(note_id, kind, new_mtime, None);
        }
        self.bump_ai_bg_revision();
    }

    /// Records a successful interactive AI write-back on the currently active note.
    pub fn record_active_note_ai_writeback(
        &mut self,
        kind: AiBgTaskKind,
        prev_mtime: i64,
        had_user_dirty: bool,
    ) {
        let Some((note_id, new_mtime)) = self
            .active_note
            .as_ref()
            .map(|n| (n.object_id.clone(), n.mtime))
        else {
            return;
        };
        self.record_ai_writeback_state(
            &note_id,
            kind,
            prev_mtime,
            new_mtime,
            !had_user_dirty,
            true,
        );
    }

    /// Non-disruptively attaches suggested tags (and optionally moves to suggested notebook) in the
    /// background, then records `AiBgTaskKind::Tag` state at the updated `note.mtime`.
    pub fn ai_bg_apply_tags(
        &mut self,
        note_id: &ObjectId,
        suggested_tags: &[String],
        suggested_notebook_id: Option<&ObjectId>,
        auto_move: bool,
    ) -> Result<(usize, bool), AiBlock> {
        let (added, moved, _) = self.ai_bg_apply_tags_inner(
            note_id,
            suggested_tags,
            suggested_notebook_id,
            auto_move,
            true,
        )?;
        Ok((added, moved))
    }

    pub(crate) fn ai_bg_apply_tags_inner(
        &mut self,
        note_id: &ObjectId,
        suggested_tags: &[String],
        suggested_notebook_id: Option<&ObjectId>,
        auto_move: bool,
        write_note_state: bool,
    ) -> Result<(usize, bool, i64), AiBlock> {
        let (mut note, _) = self.bg_load_writable_note(note_id)?;
        let prev_mtime = note.mtime;
        let had_active_dirty = self
            .active_note
            .as_ref()
            .is_some_and(|n| &n.object_id == note_id)
            && self.editor_dirty;
        let mut seen: BTreeSet<String> = note.tags.iter().map(|t| t.trim().to_lowercase()).collect();
        let mut added = 0usize;
        for raw in suggested_tags {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_lowercase()) {
                note.tags.push(trimmed.to_owned());
                added += 1;
            }
        }
        let mut moved = false;
        if auto_move
            && let Some(dst_id) = suggested_notebook_id
            && dst_id != &note.parent_id
            && self
                .notebooks
                .iter()
                .any(|nb| &nb.object_id == dst_id && !nb.archive && nb.perm == PermissionLevel::Rw)
        {
            note.parent_id = dst_id.clone();
            moved = true;
        }
        let (final_mtime, preserve_siblings) = if added > 0 || moved {
            let saved = self
                .persist_bg_note_update(note, None)
                .map_err(AiBlock::Storage)?;
            self.sync_active_note_metadata_if_open(&saved);
            self.apply_bg_note_in_place(&saved, added > 0, moved);
            (saved.mtime, !had_active_dirty)
        } else {
            (note.mtime, false)
        };
        self.record_ai_writeback_state(
            note_id,
            AiBgTaskKind::Tag,
            prev_mtime,
            final_mtime,
            preserve_siblings,
            write_note_state,
        );
        Ok((added, moved, final_mtime))
    }

    /// Non-disruptively updates the note's title from background inference. Returns `true` if the
    /// active editor title buffer was actually modified.
    pub fn ai_bg_apply_title(&mut self, note_id: &ObjectId, raw_title: &str) -> Result<bool, AiBlock> {
        let (touched, _) = self.ai_bg_apply_title_inner(note_id, raw_title, true)?;
        Ok(touched)
    }

    pub(crate) fn ai_bg_apply_title_inner(
        &mut self,
        note_id: &ObjectId,
        raw_title: &str,
        write_note_state: bool,
    ) -> Result<(bool, i64), AiBlock> {
        let title: String = raw_title.trim().chars().take(256).collect();
        if title.is_empty() {
            return Err(AiBlock::EmptyOutput);
        }
        let is_active = self
            .active_note
            .as_ref()
            .is_some_and(|n| &n.object_id == note_id);
        if is_active {
            if self.ai_note_guard(true).is_err() {
                return Err(AiBlock::ReadOnly);
            }
            let prev_mtime = self.active_note.as_ref().map_or(0, |n| n.mtime);
            if self.editor_title.trim() == title {
                self.record_ai_writeback_state(
                    note_id,
                    AiBgTaskKind::Title,
                    prev_mtime,
                    prev_mtime,
                    false,
                    write_note_state,
                );
                return Ok((false, prev_mtime));
            }
            let had_user_dirty = self.editor_dirty;
            self.set_editor_title(title);
            self.save_active_note().map_err(AiBlock::Storage)?;
            let mtime = self.active_note.as_ref().map_or(0, |n| n.mtime);
            self.record_ai_writeback_state(
                note_id,
                AiBgTaskKind::Title,
                prev_mtime,
                mtime,
                !had_user_dirty,
                write_note_state,
            );
            return Ok((true, mtime));
        }
        let (mut note, _) = self.bg_load_writable_note(note_id)?;
        let prev_mtime = note.mtime;
        if note.title.trim() == title {
            self.record_ai_writeback_state(
                note_id,
                AiBgTaskKind::Title,
                prev_mtime,
                prev_mtime,
                false,
                write_note_state,
            );
            return Ok((false, prev_mtime));
        }
        note.title = title;
        let saved = self
            .persist_bg_note_update(note, None)
            .map_err(AiBlock::Storage)?;
        self.apply_bg_note_in_place(&saved, false, false);
        self.record_ai_writeback_state(
            note_id,
            AiBgTaskKind::Title,
            prev_mtime,
            saved.mtime,
            true,
            write_note_state,
        );
        Ok((false, saved.mtime))
    }

    /// Prepend-replaces an AI summary callout on `note_id` losslessly across blocks. Returns
    /// `Some(delta)` when the active editor document was modified so the shell can splice its list.
    pub fn ai_bg_apply_summary(
        &mut self,
        note_id: &ObjectId,
        ts: &AiTitleSummary,
    ) -> Result<Option<BgSummaryActiveDelta>, AiBlock> {
        let (delta, _) = self.ai_bg_apply_summary_inner(note_id, ts, true)?;
        Ok(delta)
    }

    pub(crate) fn ai_bg_apply_summary_inner(
        &mut self,
        note_id: &ObjectId,
        ts: &AiTitleSummary,
        write_note_state: bool,
    ) -> Result<(Option<BgSummaryActiveDelta>, i64), AiBlock> {
        if ts.summary.trim().is_empty() {
            return Err(AiBlock::EmptyOutput);
        }
        let mut head = markdown_to_rich_doc(&summary_markdown_for_locale(ts, self.locale)).blocks;
        head.push(Arc::new(RichBlock::HorizontalRule));

        let is_active = self
            .active_note
            .as_ref()
            .is_some_and(|n| &n.object_id == note_id);
        if is_active {
            if self.ai_note_guard(true).is_err() {
                return Err(AiBlock::ReadOnly);
            }
            let prev_mtime = self.active_note.as_ref().map_or(0, |n| n.mtime);
            let had_user_dirty = self.editor_dirty;
            let delta = self.prepend_summary_blocks_to_active_editor(head);
            self.save_active_note().map_err(AiBlock::Storage)?;
            let mtime = self.active_note.as_ref().map_or(0, |n| n.mtime);
            self.record_ai_writeback_state(
                note_id,
                AiBgTaskKind::Summary,
                prev_mtime,
                mtime,
                !had_user_dirty,
                write_note_state,
            );
            return Ok((Some(delta), mtime));
        }

        let (note, html) = self.bg_load_writable_note(note_id)?;
        let prev_mtime = note.mtime;
        let existing_doc = RichDocument::from_html(&html);
        let stripped_blocks = strip_leading_ai_summary_count(&existing_doc.blocks);
        let mut next = head;
        next.extend(existing_doc.blocks[stripped_blocks..].iter().cloned());
        renumber_ordered_lists(&mut next);
        let next_html = RichDocument { blocks: next }.to_html();
        let saved = self
            .persist_bg_note_update(note, Some(next_html))
            .map_err(AiBlock::Storage)?;
        self.apply_bg_note_in_place(&saved, false, false);
        self.record_ai_writeback_state(
            note_id,
            AiBgTaskKind::Summary,
            prev_mtime,
            saved.mtime,
            true,
            write_note_state,
        );
        Ok((None, saved.mtime))
    }

    /// Saves deduplicated linked To-Dos extracted in the background for `note_id`.
    pub fn ai_bg_apply_todos(
        &mut self,
        note_id: &ObjectId,
        items: &[AiExtractedTodo],
    ) -> Result<usize, AiBlock> {
        let (created, _) = self.ai_bg_apply_todos_inner(note_id, items, true)?;
        Ok(created)
    }

    pub(crate) fn ai_bg_apply_todos_inner(
        &mut self,
        note_id: &ObjectId,
        items: &[AiExtractedTodo],
        write_note_state: bool,
    ) -> Result<(usize, i64), AiBlock> {
        let note = self.ai_load_note(note_id, &self.settings.ai)?;
        let existing: BTreeSet<String> = self
            .todos
            .iter()
            .filter(|t| t.note_id.as_ref() == Some(note_id))
            .map(|t| t.title.trim().to_lowercase())
            .collect();
        let fresh: Vec<AiExtractedTodo> = items
            .iter()
            .filter(|item| {
                let t = item.title.trim();
                !t.is_empty() && !existing.contains(&t.to_lowercase())
            })
            .cloned()
            .collect();
        let created = if fresh.is_empty() {
            0
        } else {
            self.ai_create_todos(&fresh, Some(note_id.clone()))
        };
        self.record_ai_writeback_state(
            note_id,
            AiBgTaskKind::Todos,
            note.mtime,
            note.mtime,
            false,
            write_note_state,
        );
        Ok((created, note.mtime))
    }

    /// Persists a background note translation either as a new copy (`"<Title> (<Lang>)"`) without
    /// changing active editor selection, or overwriting the source note if `overwrite_target` is set.
    /// Rejects truncated output unconditionally and verifies `claim` before overwriting.
    /// Returns `(target_note_id, touched_active_editor)`.
    pub fn ai_bg_apply_translation(
        &mut self,
        source_note_id: &ObjectId,
        target_label: &str,
        proposed_markdown: &str,
        overwrite_target: bool,
        truncated: bool,
        claim: Option<&BgNoteClaimSnapshot>,
    ) -> Result<(ObjectId, bool), AiBlock> {
        self.ai_bg_apply_body_transform(
            source_note_id,
            target_label,
            "Translated",
            proposed_markdown,
            overwrite_target,
            truncated,
            claim,
        )
    }

    /// Persists a background note rewrite/polish either as a new copy (`"<Title> (<Template>)"`)
    /// without changing active editor selection, or overwriting the source note if
    /// `overwrite_target` is set. Rejects truncated output unconditionally and verifies `claim`
    /// before overwriting. Returns `(target_note_id, touched_active_editor)`.
    pub fn ai_bg_apply_rewrite(
        &mut self,
        source_note_id: &ObjectId,
        rewrite_label: &str,
        proposed_markdown: &str,
        overwrite_target: bool,
        truncated: bool,
        claim: Option<&BgNoteClaimSnapshot>,
    ) -> Result<(ObjectId, bool), AiBlock> {
        self.ai_bg_apply_body_transform(
            source_note_id,
            rewrite_label,
            "Rewritten",
            proposed_markdown,
            overwrite_target,
            truncated,
            claim,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn ai_bg_apply_body_transform(
        &mut self,
        source_note_id: &ObjectId,
        copy_suffix_label: &str,
        untitled_prefix: &str,
        proposed_markdown: &str,
        overwrite_target: bool,
        truncated: bool,
        claim: Option<&BgNoteClaimSnapshot>,
    ) -> Result<(ObjectId, bool), AiBlock> {
        if truncated {
            return Err(AiBlock::TruncatedOutput);
        }
        if proposed_markdown.trim().is_empty() {
            return Err(AiBlock::EmptyOutput);
        }
        let source = self.ai_load_note(source_note_id, &self.settings.ai)?;
        let doc = markdown_to_rich_doc(proposed_markdown);
        if doc.blocks.is_empty() || !rich_blocks_have_content(&doc.blocks) {
            return Err(AiBlock::EmptyOutput);
        }
        let html = doc.to_html();
        let brief = doc.plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);

        if overwrite_target {
            if source.recycle || source.archive || source.perm != PermissionLevel::Rw {
                return Err(AiBlock::ReadOnly);
            }
            let is_active = self
                .active_note
                .as_ref()
                .is_some_and(|n| &n.object_id == source_note_id);
            if let Some(snap) = claim {
                if source.mtime != snap.claimed_mtime {
                    return Err(AiBlock::Stale);
                }
                let is_stale = match (is_active, snap.claimed_active_revision) {
                    (true, Some(claimed_rev)) => self.editor_revision != claimed_rev,
                    (true, None) if self.editor_dirty => true,
                    _ => hash_note_content(&source.content) != snap.claimed_content_hash,
                };
                if is_stale {
                    return Err(AiBlock::Stale);
                }
            }
            if is_active {
                self.flush_markdown_to_doc();
                let old_title = self.editor_title.clone();
                let old_blocks = self.editor_doc.blocks.clone();
                self.editor_doc = doc;
                let new_blocks = self.editor_doc.blocks.clone();
                self.editor_undo
                    .push_replace_all(old_title.clone(), old_blocks, old_title, new_blocks);
                self.mark_editor_dirty();
                self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
                self.save_active_note().map_err(AiBlock::Storage)?;
                self.bump_ai_bg_revision();
                return Ok((source_note_id.clone(), true));
            }
            let saved = self
                .persist_bg_note_update(source, Some(html))
                .map_err(AiBlock::Storage)?;
            self.apply_bg_note_in_place(&saved, false, false);
            return Ok((saved.object_id, false));
        }

        let parent_id = if self.notebooks.iter().any(|nb| {
            nb.object_id == source.parent_id && !nb.archive && nb.perm == PermissionLevel::Rw
        }) {
            source.parent_id.clone()
        } else {
            self.default_notebook_id()
        };
        let now = chrono::Utc::now().timestamp();
        let base_title = source.title.trim();
        let title: String = if base_title.is_empty() {
            format!("{untitled_prefix} ({copy_suffix_label})")
        } else {
            format!("{base_title} ({copy_suffix_label})")
        }
        .chars()
        .take(256)
        .collect();
        let copy_id = ObjectId::mint_local(LocalPrefix::Note);
        let attachments = self.clone_note_attachments_for_copy(&source.attachments, &copy_id);
        let copy = Note {
            object_id: copy_id.clone(),
            remote_object_id: None,
            parent_id,
            title,
            brief,
            content: html.clone(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo {
                uid: self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024),
                display_name: self
                    .server_info
                    .as_ref()
                    .map(|s| s.username.clone())
                    .unwrap_or_else(|| "scott".to_owned()),
            },
            commit_msg: Some(crate::state_ops::DEFAULT_EDIT_COMMIT_MSG.to_owned()),
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".to_owned(),
            mtime: now,
            ctime: now,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: source.tags.clone(),
            attachments,
        };
        self.blob_store
            .put_note_content(&copy_id, html.as_bytes())
            .map_err(|e| AiBlock::Storage(e.to_string()))?;
        self.note_store
            .save_note(&copy, true)
            .map_err(|e| AiBlock::Storage(e.to_string()))?;
        self.apply_bg_note_in_place(&copy, false, true);
        Ok((copy_id, false))
    }
}

#[cfg(test)]
#[path = "ai_ops_tests.rs"]
mod tests;
