//! AI workflow runners and editor/state write-back for [`DsNoteShell`] (`#6`, `#8`, `#9`, `#11`-`#14`).

use crate::ai_ops::{AiBlock, apply_rewrite_markdown, summary_markdown};
use crate::ai_state::{AiAction, AiApplyMode, AiModalKind, AiRewriteJob, AiSmartPick, AiTagPick, AiTask, AiTodoPick, RewriteTarget};
use crate::i18n_ui::UiLocaleExt;
use crate::rich_markdown::rich_doc_to_markdown;
use crate::state::{ActiveModal, EditorMode};
use crate::views::shell::DsNoteShell;
use crate::views::shell_ai::to_task;
use ds_types::id::ObjectId;
use ds_types::sync_types::ConflictInfo;
use gpui::{ClipboardItem, Context};
use std::collections::HashSet;

impl DsNoteShell {
    pub(crate) fn handle_ai_flow_action(&mut self, action: AiAction, cx: &mut Context<Self>) {
        match action {
            AiAction::OpenRewrite => if self.ai_gate(true, true, cx) { self.ai_open_modal(AiModalKind::Rewrite, cx); }
            AiAction::RunRewrite => self.ai_run_rewrite(cx),
            AiAction::ApplyRewrite(mode) => self.ai_apply_rewrite(mode, cx),
            AiAction::OpenTitleSummary => self.ai_open_and_run(AiModalKind::TitleSummary, cx),
            AiAction::OpenExtractTodos => self.ai_open_and_run(AiModalKind::ExtractTodos, cx),
            AiAction::OpenAutoTag => self.ai_open_and_run(AiModalKind::AutoTag, cx),
            AiAction::ApplyTitle => self.ai_apply_title(cx),
            AiAction::InsertSummary => self.ai_insert_summary(cx),
            AiAction::CopySummary => if let Some(ts) = self.ai_ui.session.title_summary.ready() {
                cx.write_to_clipboard(ClipboardItem::new_string(format!("{}\n\n{}", ts.title, summary_markdown(ts))));
                self.show_toast(self.state.locale.pick("Copied to clipboard", "已复制到剪贴板"), false, cx);
            }
            AiAction::CreateTodos => self.ai_create_todos(cx),
            AiAction::ApplyTags => self.ai_apply_tags(cx),
            AiAction::MoveToSuggestedNotebook => self.ai_move_to_suggested(cx),
            AiAction::OpenSynthesize(ids) => self.ai_open_synthesize(ids, cx),
            AiAction::RunSynthesize => self.ai_run_synthesize(cx),
            AiAction::CreateSynthNote => self.ai_create_synth_note(cx),
            AiAction::OpenSmartQuery => if self.ai_gate(false, false, cx) {
                self.ai_ui.nl_query_input.update(cx, |inp, cx| inp.clear(cx));
                self.ai_ui.smart_title_input.update(cx, |inp, cx| inp.clear(cx));
                self.ai_open_modal(AiModalKind::SmartQuery, cx);
            }
            AiAction::RunSmartQuery => self.ai_run_smart_query(cx),
            AiAction::SaveSmartQuery => self.ai_save_smart_query(cx),
            AiAction::ConflictMerge(info) => self.ai_run_conflict_merge(info, cx),
            AiAction::ApplyConflictMerge(info) => self.ai_apply_conflict_merge(&info, cx),
            AiAction::Retry => match self.state.active_modal.clone() {
                Some(ActiveModal::Ai(AiModalKind::Rewrite)) => self.ai_run_rewrite(cx),
                Some(ActiveModal::Ai(AiModalKind::Synthesize(_))) => self.ai_run_synthesize(cx),
                Some(ActiveModal::Ai(AiModalKind::SmartQuery)) => self.ai_run_smart_query(cx),
                Some(ActiveModal::Ai(kind)) => self.ai_run_note_task(&kind, cx),
                _ => {}
            },
            _ => {}
        }
    }

    fn ai_open_and_run(&mut self, kind: AiModalKind, cx: &mut Context<Self>) {
        if self.ai_gate(true, true, cx) {
            self.ai_open_modal(kind.clone(), cx);
            self.ai_run_note_task(&kind, cx);
        }
    }

    fn ai_note_snapshot_or_fail(&mut self, cx: &mut Context<Self>) -> Option<ds_types::models::Note> {
        match self.state.ai_active_note_snapshot() {
            Ok(note) => Some(note),
            Err(block) => {
                self.show_toast(block.message(self.state.locale), true, cx);
                None
            }
        }
    }

    fn ai_run_note_task(&mut self, kind: &AiModalKind, cx: &mut Context<Self>) {
        let Some(note) = self.ai_note_snapshot_or_fail(cx) else {
            return;
        };
        let settings = self.state.settings.ai.clone();
        match kind {
            AiModalKind::TitleSummary => {
                self.ai_ui.session.title_summary = AiTask::Loading;
                self.spawn_ai(cx, move |c| async move { ds_ai::generate_title_and_summary(&c, &settings, &note).await }, |s, r, _| {
                    s.ai_ui.session.title_summary = to_task(r);
                });
            }
            AiModalKind::ExtractTodos => {
                let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
                self.ai_ui.session.todos = AiTask::Loading;
                self.spawn_ai(cx, move |c| async move { ds_ai::extract_todos(&c, &settings, &note, &today).await }, |s, r, _| {
                    s.ai_ui.session.todos =
                        to_task(r.map(|v| v.into_iter().map(|item| AiTodoPick { item, selected: true }).collect()));
                });
            }
            AiModalKind::AutoTag => {
                let tags = self.state.ai_tag_catalog();
                let nbs = self.state.ai_notebook_catalog();
                let current: HashSet<String> = note.tags.iter().map(|t| t.to_lowercase()).collect();
                self.ai_ui.session.tags = AiTask::Loading;
                self.spawn_ai(cx, move |c| async move { ds_ai::suggest_tags_and_notebook(&c, &settings, &note, &tags, &nbs).await }, move |s, r, _| {
                    s.ai_ui.session.tags = to_task(r.map(|suggestion| {
                        let selected = suggestion
                            .existing_tags
                            .iter()
                            .chain(&suggestion.new_tags)
                            .filter(|t| !current.contains(&t.to_lowercase()))
                            .cloned()
                            .collect();
                        AiTagPick { suggestion, selected }
                    }));
                });
            }
            _ => {}
        }
    }

    fn ai_capture_rewrite_target(&mut self, cx: &mut Context<Self>) -> (RewriteTarget, String) {
        match self.state.editor_mode {
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit => {
                let inp = self.editor_ui.md_input.read(cx);
                let sel = inp.clamped_selected_range();
                if sel.is_empty() {
                    (RewriteTarget::Markdown { range: None }, inp.text.clone())
                } else {
                    (RewriteTarget::Markdown { range: Some(sel) }, inp.selected_text().to_owned())
                }
            }
            _ => {
                self.state.flush_markdown_to_doc();
                let multi = self.editor_ui.rich_selection.as_ref().is_some_and(|s| s.is_multi_block());
                let inp = self.editor_ui.block_input.read(cx);
                let sel = inp.clamped_selected_range();
                if self.state.editor_mode == EditorMode::RichText
                    && !multi
                    && self.editor_ui.active_table_cell.is_none()
                    && !sel.is_empty()
                {
                    let text = inp.selected_text().to_owned();
                    (RewriteTarget::RichSelection { block_idx: self.editor_ui.active_block_idx, range: sel }, text)
                } else {
                    (RewriteTarget::RichWhole, rich_doc_to_markdown(&self.state.editor_doc))
                }
            }
        }
    }

    fn ai_run_rewrite(&mut self, cx: &mut Context<Self>) {
        if !self.ai_gate(true, true, cx) { return; }
        let loc = self.state.locale;
        let (target, original) = self.ai_capture_rewrite_target(cx);
        let settings = self.state.settings.ai.clone();
        let prompt = self.ai_ui.session.selected_prompt_id.as_deref().and_then(|id| ds_ai::find_prompt(&settings, id));
        let instruction = self.ai_ui.instruction_input.read(cx).text.trim().to_owned();
        if original.trim().is_empty() || (prompt.is_none() && instruction.is_empty()) {
            self.ai_ui.session.rewrite = AiTask::Failed(
                loc.pick("Select a prompt or type an instruction, and make sure the note has text.", "请选择提示词或输入指令，并确保笔记有内容。").to_owned(),
            );
            return;
        }
        let label = prompt.as_ref().map_or_else(|| instruction.chars().take(40).collect(), |p| p.name.clone());
        let Some(note_id) = self.state.active_note.as_ref().map(|n| n.object_id.clone()) else { return; };
        let (doc_revision, title) = (self.state.editor_revision, self.state.editor_title.clone());
        self.ai_ui.session.rewrite = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move {
                match prompt {
                    Some(p) => ds_ai::run_text_prompt(&c, &p, &original, Some(&title)).await,
                    None => ds_ai::rewrite_text(&c, &instruction, &original, Some(&title)).await,
                }
            },
            move |s, r, _| s.ai_ui.session.rewrite = to_task(r.map(|result| AiRewriteJob { note_id, doc_revision, target, prompt_label: label, result })),
        );
    }

    fn ai_stale(&self, note_id: &ObjectId, revision: u64) -> bool {
        self.state.active_note.as_ref().is_none_or(|n| &n.object_id != note_id) || self.state.editor_revision != revision
    }

    /// Writes Markdown `next` into the source editor as one Markdown undo step.
    fn ai_write_markdown(&mut self, next: String, sel: std::ops::Range<usize>, cx: &mut Context<Self>) {
        self.md_preview_debounce_task = None;
        self.editor_ui.md_input.update(cx, |inp, cx| inp.set_text_and_selection(next.clone(), sel, true, cx));
        if self.state.editor_mode == EditorMode::MarkdownEdit {
            self.state.set_editor_markdown_lazy(next);
        } else {
            self.state.set_editor_markdown(next);
        }
        self.schedule_autosave(cx);
    }

    /// Re-syncs RichText list, block input, and Markdown buffer after a document-level write-back.
    fn ai_after_rich_write(&mut self, focus: usize, cx: &mut Context<Self>) {
        self.editor_ui.active_block_idx = focus;
        self.editor_ui.active_table_cell = None;
        self.editor_ui.rich_selection = None;
        self.editor_ui.block_list_state.reset(self.editor_total_items());
        self.editor_ui.block_list_state.scroll_to_reveal_item(focus + 1);
        self.sync_block_input_to_active(cx);
        let md = self.state.editor_markdown.clone();
        self.editor_ui.md_input.update(cx, |inp, cx| inp.set_text(md, cx));
        self.schedule_autosave(cx);
    }

    fn ai_apply_rewrite(&mut self, mode: AiApplyMode, cx: &mut Context<Self>) {
        let Some(job) = self.ai_ui.session.rewrite.ready().cloned() else {
            return;
        };
        let loc = self.state.locale;
        if self.ai_stale(&job.note_id, job.doc_revision) || self.state.ai_note_guard(true).is_err() {
            self.show_toast(AiBlock::Stale.message(loc), true, cx);
            return;
        }
        if job.result.proposed.trim().is_empty() {
            self.show_toast(AiBlock::EmptyOutput.message(loc), true, cx);
            return;
        }
        match &job.target {
            RewriteTarget::Markdown { range } => {
                let current = self.editor_ui.md_input.read(cx).text.clone();
                let (next, sel) = apply_rewrite_markdown(&current, range.clone(), &job.result.proposed, mode);
                self.ai_write_markdown(next, sel, cx);
            }
            target => match self.state.ai_apply_rewrite_rich(target, &job.result.proposed, mode) {
                Some(focus) => self.ai_after_rich_write(focus, cx),
                None => {
                    self.show_toast(loc.pick("Nothing to apply", "没有可应用的改动"), false, cx);
                    return;
                }
            },
        }
        self.ai_ui.session.rewrite = AiTask::Idle;
        self.state.active_modal = None;
        self.show_toast(loc.pick("AI edit applied · Ctrl+Z to undo", "已应用 AI 修改 · Ctrl+Z 可撤销"), false, cx);
    }

    fn ai_apply_title(&mut self, cx: &mut Context<Self>) {
        let Some(title) = self.ai_ui.session.title_summary.ready().map(|t| t.title.clone()) else { return; };
        if self.state.ai_note_guard(true).is_err() || title.trim().is_empty() { return; }
        self.state.set_editor_title(title.clone());
        self.editor_ui.title_input.update(cx, |inp, cx| inp.set_text(title, cx));
        if self.editor_ui.block_list_state.item_count() > 0 { self.editor_ui.block_list_state.splice(0..1, 1); }
        self.schedule_autosave(cx);
        self.show_toast(self.state.locale.pick("Title applied", "已应用标题"), false, cx);
    }

    fn ai_insert_summary(&mut self, cx: &mut Context<Self>) {
        let Some(ts) = self.ai_ui.session.title_summary.ready().cloned() else { return; };
        if self.state.ai_note_guard(true).is_err() { return; }
        if matches!(self.state.editor_mode, EditorMode::MarkdownEdit | EditorMode::MarkdownSplit) {
            let current = self.editor_ui.md_input.read(cx).text.clone();
            let head = summary_markdown(&ts);
            self.ai_write_markdown(format!("{head}\n---\n\n{current}"), 0..head.len(), cx);
        } else if self.state.ai_insert_summary_rich(&ts) {
            self.ai_after_rich_write(0, cx);
        }
        self.state.active_modal = None;
        self.show_toast(self.state.locale.pick("Summary inserted · Ctrl+Z to undo", "已插入摘要 · Ctrl+Z 可撤销"), false, cx);
    }

    fn ai_create_todos(&mut self, cx: &mut Context<Self>) {
        let items = self.ai_ui.session.selected_todos();
        if items.is_empty() { return; }
        let note_id = self.state.active_note.as_ref().map(|n| n.object_id.clone());
        let created = self.state.ai_create_todos(&items, note_id);
        self.state.note_todo_drawer_open = true;
        self.state.active_modal = None;
        self.schedule_auto_sync(cx);
        let msg = if self.state.locale.is_cjk_zh() { format!("已创建 {created} 个关联待办") } else { format!("Created {created} linked task(s)") };
        self.show_toast(msg, false, cx);
    }

    fn ai_apply_tags(&mut self, cx: &mut Context<Self>) {
        let Some(tags) = self.ai_ui.session.tags.ready().map(|p| p.selected.clone()) else { return; };
        let added = self.state.ai_apply_tags(&tags);
        if self.editor_ui.block_list_state.item_count() > 0 { self.editor_ui.block_list_state.splice(0..1, 1); }
        self.schedule_auto_sync(cx);
        let msg = if self.state.locale.is_cjk_zh() { format!("已添加 {added} 个标签") } else { format!("Added {added} tag(s)") };
        self.show_toast(msg, false, cx);
    }

    fn ai_move_to_suggested(&mut self, cx: &mut Context<Self>) {
        let target = self.ai_ui.session.tags.ready().and_then(|p| p.suggestion.suggested_notebook_id.clone());
        let Some((target, note_id)) = target.zip(self.state.active_note.as_ref().map(|n| n.object_id.clone())) else {
            return;
        };
        let outcome = self.state.copy_or_move_notes(std::slice::from_ref(&note_id), &target, true);
        if outcome.moved_or_copied > 0 {
            if self.editor_ui.block_list_state.item_count() > 0 {
                self.editor_ui.block_list_state.splice(0..1, 1);
            }
            self.schedule_auto_sync(cx);
            let msg = if self.state.locale.is_cjk_zh() { format!("已移动到「{}」", outcome.target_title) } else { format!("Moved to \"{}\"", outcome.target_title) };
            self.show_toast(msg, false, cx);
        }
    }

    fn ai_load_synth_notes(&mut self, ids: &[ObjectId], cx: &mut Context<Self>) -> Option<Vec<ds_types::models::Note>> {
        let settings = self.state.settings.ai.clone();
        let mut notes = Vec::with_capacity(ids.len());
        for id in ids {
            match self.state.ai_load_note(id, &settings) {
                Ok(n) => notes.push(n),
                Err(block) => {
                    self.show_toast(block.message(self.state.locale), true, cx);
                    return None;
                }
            }
        }
        Some(notes)
    }

    fn ai_open_synthesize(&mut self, ids: Vec<ObjectId>, cx: &mut Context<Self>) {
        let mut seen = HashSet::new();
        let ids: Vec<ObjectId> = ids.into_iter().filter(|id| seen.insert(id.clone())).collect();
        if !self.ai_gate(false, false, cx) {
            return;
        }
        if ids.len() < 2 {
            self.show_toast(self.state.locale.pick("Select at least 2 notes", "请至少选择 2 篇笔记"), true, cx);
            return;
        }
        if self.ai_load_synth_notes(&ids, cx).is_some() {
            self.context_menu = None;
            self.ai_open_modal(AiModalKind::Synthesize(ids), cx);
        }
    }

    fn ai_run_synthesize(&mut self, cx: &mut Context<Self>) {
        let Some(ActiveModal::Ai(AiModalKind::Synthesize(ids))) = self.state.active_modal.clone() else {
            return;
        };
        let Some(notes) = self.ai_load_synth_notes(&ids, cx) else {
            return;
        };
        let settings = self.state.settings.ai.clone();
        let inst = self.ai_ui.instruction_input.read(cx).text.trim().to_owned();
        self.ai_ui.session.synth = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move {
                let inst_opt = (!inst.is_empty()).then_some(inst.as_str());
                ds_ai::synthesize_notes(&c, &settings, &notes, inst_opt).await
            },
            |s, r, _| s.ai_ui.session.synth = to_task(r),
        );
    }

    fn ai_create_synth_note(&mut self, cx: &mut Context<Self>) {
        let Some(synth) = self.ai_ui.session.synth.ready().cloned() else {
            return;
        };
        self.flush_pending_todo_saves();
        self.state.ai_create_synth_note(&synth);
        self.sync_editor_inputs_to_active_note(cx);
        self.state.active_modal = None;
        self.schedule_auto_sync(cx);
        self.show_toast(self.state.locale.pick("Synthesized note created", "已创建 AI 汇总笔记"), false, cx);
    }

    fn ai_run_smart_query(&mut self, cx: &mut Context<Self>) {
        let nl = self.ai_ui.nl_query_input.read(cx).text.trim().to_owned();
        if nl.is_empty() || !self.ai_gate(false, false, cx) {
            return;
        }
        let catalog = self.state.ai_smart_catalog();
        let now = chrono::Utc::now().timestamp();
        self.ai_ui.session.smart = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move { ds_ai::natural_language_to_smart_query(&c, &nl, now, &catalog).await },
            |s, r, cx| {
                s.ai_ui.session.smart = to_task(r.map(|draft| {
                    let title = draft.title.clone();
                    s.ai_ui.smart_title_input.update(cx, |inp, cx| inp.set_text(title, cx));
                    let preview = s.state.ai_smart_preview(&draft.query);
                    AiSmartPick { draft, preview }
                }));
            },
        );
    }

    fn ai_save_smart_query(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.ai_ui.session.smart.ready().cloned() else {
            return;
        };
        let typed = self.ai_ui.smart_title_input.read(cx).text.trim().to_owned();
        let title = if typed.is_empty() { pick.draft.title.clone() } else { typed };
        if self.state.ai_save_smart_notebook(&title, &pick.draft.query).is_some() {
            self.list_ui.reset_scroll();
            self.state.active_modal = None;
            self.schedule_auto_sync(cx);
            self.show_toast(self.state.locale.pick("Smart notebook saved", "智能记事本已保存"), false, cx);
        }
    }

    fn ai_run_conflict_merge(&mut self, info: ConflictInfo, cx: &mut Context<Self>) {
        if !self.ai_gate(false, false, cx) {
            return;
        }
        let expected_id = info.note_id.clone();
        self.ai_ui.session.conflict_note_id = Some(expected_id.clone());
        let note_err = self
            .state
            .active_note
            .as_ref()
            .filter(|n| n.object_id == info.note_id)
            .cloned()
            .or_else(|| self.state.note_store.get_note(&info.note_id).ok())
            .and_then(|n| ds_ai::ensure_note_ai_allowed(&n, &self.state.settings.ai).err());
        if let Some(err) = note_err.or_else(|| ds_ai::ensure_conflict_not_encrypted(&info).err()) {
            self.ai_ui.session.conflict = AiTask::Failed(crate::ai_ops::ai_error_text(&err, self.state.locale));
            return;
        }
        self.ai_ui.session.conflict = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move { ds_ai::merge_conflict(&c, &info).await },
            move |s, r, _| {
                if s.ai_ui.session.conflict_note_id.as_ref() == Some(&expected_id) {
                    s.ai_ui.session.conflict = to_task(r);
                }
            },
        );
    }

    fn ai_apply_conflict_merge(&mut self, info: &ConflictInfo, cx: &mut Context<Self>) {
        if self.ai_ui.session.conflict_note_id.as_ref() != Some(&info.note_id) {
            return;
        }
        let Some(merge) = self.ai_ui.session.conflict.ready().cloned() else {
            return;
        };
        match self.state.ai_apply_conflict_merge(info, &merge) {
            Ok(()) => {
                self.ai_ui.session.conflict = AiTask::Idle;
                self.ai_ui.session.conflict_note_id = None;
                self.sync_editor_inputs_to_active_note(cx);
                self.show_toast(self.state.locale.pick("Merged version applied", "已应用合并版本"), false, cx);
                self.trigger_sync_manual(cx);
            }
            Err(block) => self.show_toast(block.message(self.state.locale), true, cx),
        }
    }
}
