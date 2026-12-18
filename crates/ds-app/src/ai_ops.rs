//! AI privacy guards and editor/state write-back operations on [`AppState`].
//!
//! Every write-back that touches the editor document pushes exactly one undo entry so a
//! single `Ctrl+Z` reverts an accepted AI proposal.

use crate::ai_state::{AiApplyMode, RewriteTarget};
use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::rich_input_rules::split_runs_at_byte;
use crate::rich_markdown::{markdown_to_rich_doc, rich_doc_to_markdown};
use crate::rich_model::{BlockAlign, InlineRun, RichBlock, RichDocument, renumber_ordered_lists};
use crate::rich_ops::splice_runs;
use crate::state::{AppState, SidebarNav};
use crate::text_input_utf16::clamp_byte_range;
use ds_ai::{AiConflictMerge, AiError, AiExtractedTodo, AiSmartQueryCatalog, AiSynthesizedNote, AiTitleSummary};
use ds_types::AiSettings;
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::{
    Note, NoteSummary, OwnerInfo, PermissionLevel, SearchQuery, SmartNotebook, Subtask, Todo,
};
use ds_types::sync_types::ConflictInfo;
use std::collections::BTreeSet;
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
}

impl AiBlock {
    /// Returns a bilingual user-facing notice.
    #[must_use]
    pub fn message(&self, locale: UiLocale) -> String {
        match self {
            Self::Disabled => locale.pick("AI is disabled. Enable it in Settings > AI.", "AI 功能未启用，请在 设置 > AI 中开启。").to_owned(),
            Self::NoProfile => locale.pick("No AI provider configured. Add one in Settings > AI.", "尚未配置 AI 服务，请在 设置 > AI 中添加。").to_owned(),
            Self::NoNote => locale.pick("Open a note first.", "请先打开一篇笔记。").to_owned(),
            Self::Encrypted => locale.pick("AI is blocked for encrypted notes. Their content never leaves this device.", "加密笔记禁止使用 AI，其内容不会离开本机。").to_owned(),
            Self::ReadOnly => locale.pick("This note is read-only or locked.", "此笔记为只读或已锁定。").to_owned(),
            Self::Excluded(why) => format!("{} ({why})", locale.pick("Excluded from AI by privacy settings", "已按隐私设置排除 AI 处理")),
            Self::Stale => locale.pick("The note changed since the AI request. Run it again.", "笔记已在 AI 请求后变更，请重新生成。").to_owned(),
            Self::EmptyOutput => locale.pick("AI returned empty content; original note was kept.", "AI 返回内容为空，已保留原笔记内容。").to_owned(),
        }
    }
}

/// Converts an [`AiError`] to a bilingual, credential-free message.
#[must_use]
pub fn ai_error_text(err: &AiError, locale: UiLocale) -> String {
    match err {
        AiError::EncryptedNoteForbidden => AiBlock::Encrypted.message(locale),
        AiError::Disabled => AiBlock::Disabled.message(locale),
        AiError::NoActiveProfile => AiBlock::NoProfile.message(locale),
        AiError::ExcludedByPrivacyPolicy(why) => AiBlock::Excluded(why.clone()).message(locale),
        AiError::LocalOnlyBlocked { .. } => locale.pick("Local-only mode blocks this non-loopback endpoint.", "仅本地模式已阻止访问非本机地址。").to_owned(),
        AiError::MissingApiKey { .. } => locale.pick("API key missing for the active provider.", "当前 AI 服务缺少 API Key。").to_owned(),
        other => format!("{}: {other}", locale.pick("AI request failed", "AI 请求失败")),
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

/// Renders a TL;DR block (summary plus key points) as Markdown.
#[must_use]
pub fn summary_markdown(ts: &AiTitleSummary) -> String {
    let mut md = format!("> **TL;DR** {}\n", ts.summary.trim());
    for point in ts.key_points.iter().filter(|p| !p.trim().is_empty()) {
        md.push_str(&format!("\n- {}", point.trim()));
    }
    md.push('\n');
    md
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
        RichBlock::HorizontalRule | RichBlock::InlineImage { .. } => true,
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

    /// Prepends the TL;DR summary to the RichText document as one undo step.
    pub fn ai_insert_summary_rich(&mut self, ts: &AiTitleSummary) -> bool {
        if self.ai_note_guard(true).is_err() || ts.summary.trim().is_empty() {
            return false;
        }
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();
        let mut next = markdown_to_rich_doc(&summary_markdown(ts)).blocks;
        next.push(Arc::new(RichBlock::HorizontalRule));
        next.extend(old_blocks.iter().cloned());
        self.editor_doc = RichDocument { blocks: next };
        renumber_ordered_lists(&mut self.editor_doc.blocks);
        let new_blocks = self.editor_doc.blocks.clone();
        self.editor_undo.push_replace_all(old_title.clone(), old_blocks, old_title, new_blocks);
        self.mark_editor_dirty();
        self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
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

    /// Creates and opens a new note from a synthesized draft.
    pub fn ai_create_synth_note(&mut self, synth: &AiSynthesizedNote) -> ObjectId {
        let id = self.create_new_note(false);
        self.editor_title = synth.title.trim().to_owned();
        self.editor_doc = markdown_to_rich_doc(&synth.markdown);
        self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
        self.editor_markdown_ahead = false;
        self.editor_undo.clear();
        self.mark_editor_dirty();
        let _ = self.save_active_note();
        for tag in &synth.suggested_tags {
            self.add_tag_to_active_note(tag);
        }
        id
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
        if self.active_note.as_ref().is_some_and(|a| a.object_id == info.note_id) {
            self.editor_dirty = false;
        }
        let title = merge.merged_title.trim();
        note.title = if title.is_empty() { info.local_title.clone() } else { title.to_owned() };
        note.content = merge.merged_html.clone();
        note.brief = merged_doc.plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);
        note.ver = info.server_ver.clone();
        note.mtime = chrono::Utc::now().timestamp();
        note.commit_msg = Some(crate::state_ops::DEFAULT_EDIT_COMMIT_MSG.to_owned());
        let _ = self.blob_store.put_note_content(&note.object_id, note.content.as_bytes());
        self.clear_pending_sync_for_note(&info.note_id);
        let _ = self.note_store.save_note(&note, true);
        self.active_modal = None;
        self.refresh_all();
        self.open_note(&info.note_id);
        Ok(())
    }

    /// Mutates `settings.ai`, sanitizes it, and persists `UserSetting` (API keys are never stored here).
    pub fn ai_update_settings(&mut self, f: impl FnOnce(&mut AiSettings)) {
        f(&mut self.settings.ai);
        self.settings.ai.sanitize();
        let _ = self.note_store.save_settings(&self.settings);
    }
}

#[cfg(test)]
#[path = "ai_ops_tests.rs"]
mod tests;
