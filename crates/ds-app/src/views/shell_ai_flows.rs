//! AI workflow runners and editor/state write-back for [`DsNoteShell`] (`#6`, `#8`, `#9`, `#11`-`#14`).

use crate::ai_i18n::{AiText, ai_t, ai_t_created_n_todos_toast};
use crate::ai_ops::{AiBlock, apply_rewrite_markdown, summary_markdown_for_locale};
use crate::ai_state::{
    AiAction, AiApplyMode, AiModalKind, AiRewriteJob, AiRewriteKind, AiSmartPick, AiTagPick,
    AiTask, AiTodoPick, RewriteTarget,
};
use crate::i18n_ui::UiLocaleExt;
use crate::rich_markdown::rich_doc_to_markdown;
use crate::state::{ActiveModal, EditorMode};
use crate::views::shell::DsNoteShell;
use crate::views::shell_ai::{AiGateMode, to_task};
use ds_ai::{AiLanguageSpec, AiTaskContext, AiTranslateOptions, localize_prompt_template};
use ds_core::i18n::Locale;
use ds_types::AiBgTaskKind;
use ds_types::id::ObjectId;
use ds_types::sync_types::ConflictInfo;
use gpui::{ClipboardItem, Context};
use std::collections::HashSet;

impl DsNoteShell {
    pub(crate) fn handle_ai_flow_action(&mut self, action: AiAction, cx: &mut Context<Self>) {
        match action {
            AiAction::OpenRewrite => if self.ai_gate(AiGateMode::ActiveNoteEditable, cx) { self.ai_open_modal(AiModalKind::Rewrite, cx); }
            AiAction::OpenTranslate => {
                if self.ai_gate(AiGateMode::ActiveNoteReadOnly, cx) {
                    if self.ai_ui.session.translate_target == self.state.locale {
                        self.ai_ui.session.translate_target = if self.state.locale == Locale::En {
                            Locale::ZhCn
                        } else {
                            Locale::En
                        };
                    }
                    self.ai_open_modal(AiModalKind::Translate, cx);
                }
            }
            AiAction::SetTranslateTarget(loc) => {
                self.ai_ui.session.translate_target = loc;
                self.ai_ui.session.translate_use_custom = false;
                self.ai_ui.session.invalidate_rewrite();
            }
            AiAction::SetTranslateCustom(flag) => {
                self.ai_ui.session.translate_use_custom = flag;
                self.ai_ui.session.invalidate_rewrite();
            }
            AiAction::ToggleTranslateBilingual => {
                self.ai_ui.session.translate_bilingual = !self.ai_ui.session.translate_bilingual;
                self.ai_ui.session.invalidate_rewrite();
            }
            AiAction::ToggleTranslatePreserveFmt => {
                self.ai_ui.session.translate_preserve_fmt = !self.ai_ui.session.translate_preserve_fmt;
                self.ai_ui.session.invalidate_rewrite();
            }
            AiAction::RunTranslate => self.ai_run_translate(cx),
            AiAction::CopyRewrite => {
                let want_translate = matches!(
                    self.state.active_modal,
                    Some(ActiveModal::Ai(AiModalKind::Translate))
                );
                if let Some(job) = self
                    .ai_ui
                    .session
                    .rewrite
                    .ready()
                    .filter(|j| j.kind.is_translate() == want_translate)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(job.result.proposed.clone()));
                    self.show_toast(ai_t(self.state.locale, AiText::CopiedToClipboard), false, cx);
                }
            }
            AiAction::SaveTranslationAsNote => self.ai_save_translation_as_note(cx),
            AiAction::RunRewrite => self.ai_run_rewrite(cx),
            AiAction::ApplyRewrite(mode) => self.ai_apply_rewrite(mode, cx),
            AiAction::OpenTitleSummary => self.ai_open_and_run(AiModalKind::TitleSummary, cx),
            AiAction::OpenExtractTodos => self.ai_open_and_run(AiModalKind::ExtractTodos, cx),
            AiAction::OpenAutoTag => self.ai_open_and_run(AiModalKind::AutoTag, cx),
            AiAction::ApplyTitle => self.ai_apply_title(cx),
            AiAction::InsertSummary => self.ai_insert_summary(cx),
            AiAction::CopySummary => if let Some(ts) = self.ai_ui.session.title_summary.ready() {
                let loc = self.state.locale;
                cx.write_to_clipboard(ClipboardItem::new_string(format!(
                    "{}\n\n{}",
                    ts.title,
                    summary_markdown_for_locale(ts, loc)
                )));
                self.show_toast(ai_t(loc, AiText::CopiedToClipboard), false, cx);
            }
            AiAction::CreateTodos => self.ai_create_todos(cx),
            AiAction::ApplyTags => self.ai_apply_tags(cx),
            AiAction::MoveToSuggestedNotebook => self.ai_move_to_suggested(cx),
            AiAction::ApplyTagsAndMove => self.ai_apply_tags_and_move(cx),
            AiAction::OpenSynthesize(ids) => self.ai_open_synthesize(ids, cx),
            AiAction::RunSynthesize => self.ai_run_synthesize(cx),
            AiAction::CreateSynthNote => self.ai_create_synth_note(cx),
            AiAction::OpenSmartQuery => if self.ai_gate(AiGateMode::GlobalOnly, cx) {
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
                Some(ActiveModal::Ai(AiModalKind::Translate)) => self.ai_run_translate(cx),
                Some(ActiveModal::Ai(AiModalKind::Synthesize(_))) => self.ai_run_synthesize(cx),
                Some(ActiveModal::Ai(AiModalKind::SmartQuery)) => self.ai_run_smart_query(cx),
                Some(ActiveModal::Ai(kind)) => self.ai_run_note_task(&kind, cx),
                _ => {}
            },
            _ => {}
        }
    }

    fn ai_open_and_run(&mut self, kind: AiModalKind, cx: &mut Context<Self>) {
        if self.ai_gate(AiGateMode::ActiveNoteEditable, cx) {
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
        let locale = self.state.locale;
        let task_ctx = AiTaskContext::from_settings(&settings, Some(locale));
        match kind {
            AiModalKind::TitleSummary => {
                self.ai_ui.session.title_summary = AiTask::Loading;
                self.spawn_ai(
                    cx,
                    move |c| async move {
                        ds_ai::generate_title_and_summary_with_context(&c, &settings, &note, &task_ctx).await
                    },
                    |s, r, _| s.ai_ui.session.title_summary = to_task(r),
                );
            }
            AiModalKind::ExtractTodos => {
                self.ai_ui.session.todos = AiTask::Loading;
                self.spawn_ai(
                    cx,
                    move |c| async move {
                        ds_ai::extract_todos_with_context(&c, &settings, &note, &task_ctx).await
                    },
                    |s, r, _| {
                        s.ai_ui.session.todos = to_task(
                            r.map(|v| v.into_iter().map(|item| AiTodoPick { item, selected: true }).collect()),
                        );
                    },
                );
            }
            AiModalKind::AutoTag => {
                let tags = self.state.ai_tag_catalog();
                let nbs = self.state.ai_notebook_catalog();
                let current: HashSet<String> = note.tags.iter().map(|t| t.to_lowercase()).collect();
                self.ai_ui.session.tags = AiTask::Loading;
                self.spawn_ai(
                    cx,
                    move |c| async move {
                        ds_ai::suggest_tags_and_notebook_with_context(&c, &settings, &note, &tags, &nbs, &task_ctx).await
                    },
                    move |s, r, _| {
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
                    },
                );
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
        if !self.ai_gate(AiGateMode::ActiveNoteEditable, cx) { return; }
        let loc = self.state.locale;
        let (target, original) = self.ai_capture_rewrite_target(cx);
        let settings = self.state.settings.ai.clone();
        let prompt = self
            .ai_ui
            .session
            .selected_prompt_id
            .as_deref()
            .and_then(|id| ds_ai::find_prompt(&settings, id))
            .map(|p| localize_prompt_template(p, loc));
        let instruction = self.ai_ui.instruction_input.read(cx).text.trim().to_owned();
        if original.trim().is_empty() || (prompt.is_none() && instruction.is_empty()) {
            self.ai_ui.session.rewrite = AiTask::Failed(
                ai_t(loc, AiText::ErrPromptFieldsEmpty).to_owned(),
            );
            return;
        }
        let label = prompt.as_ref().map_or_else(|| instruction.chars().take(40).collect(), |p| p.name.clone());
        let Some(note_id) = self.state.active_note.as_ref().map(|n| n.object_id.clone()) else { return; };
        let (doc_revision, title) = (self.state.editor_revision, self.state.editor_title.clone());
        let task_ctx = AiTaskContext::from_settings(&settings, Some(loc));
        self.ai_ui.session.rewrite = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move {
                match prompt {
                    Some(p) => ds_ai::run_text_prompt_with_context(&c, &p, &original, Some(&title), &task_ctx).await,
                    None => ds_ai::rewrite_text_with_context(&c, &instruction, &original, Some(&title), &task_ctx).await,
                }
            },
            move |s, r, _| {
                if !matches!(s.state.active_modal, Some(ActiveModal::Ai(AiModalKind::Rewrite))) {
                    return;
                }
                s.ai_ui.session.rewrite = to_task(r.map(|result| {
                    AiRewriteJob::new(
                        note_id,
                        doc_revision,
                        target,
                        label,
                        AiRewriteKind::Rewrite,
                        result,
                    )
                }));
            },
        );
    }

    fn ai_run_translate(&mut self, cx: &mut Context<Self>) {
        if !self.ai_gate(AiGateMode::ActiveNoteReadOnly, cx) {
            return;
        }
        let loc = self.state.locale;
        let (target, original) = self.ai_capture_rewrite_target(cx);
        if original.trim().is_empty() {
            self.ai_ui.session.rewrite = AiTask::Failed(ai_t(loc, AiText::ErrEmptyOutput).to_owned());
            return;
        }
        let target_spec = if self.ai_ui.session.translate_use_custom {
            let raw = self.ai_ui.translate_custom_lang_input.read(cx).text.trim().to_owned();
            match AiLanguageSpec::parse(&raw) {
                Some(spec) => spec,
                None => {
                    self.ai_ui.session.rewrite = AiTask::Failed(ai_t(loc, AiText::PhCustomOutputLang).to_owned());
                    return;
                }
            }
        } else {
            AiLanguageSpec::from_locale(self.ai_ui.session.translate_target)
        };
        let target_lang_display = target_spec.display_name().to_owned();
        let target_lang_title = target_spec.short_code().to_owned();
        let glossary_raw = self.ai_ui.translate_glossary_input.read(cx).text.trim().to_owned();
        let options = AiTranslateOptions {
            preserve_formatting: self.ai_ui.session.translate_preserve_fmt,
            bilingual: self.ai_ui.session.translate_bilingual,
            glossary_hint: (!glossary_raw.is_empty()).then_some(glossary_raw),
            tone: None,
        };
        let Some(note_id) = self.state.active_note.as_ref().map(|n| n.object_id.clone()) else {
            return;
        };
        let (doc_revision, title) = (self.state.editor_revision, self.state.editor_title.clone());
        let label = format!("{} -> {}", ai_t(loc, AiText::TranslateRun), target_lang_display);
        self.ai_ui.session.rewrite = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move {
                ds_ai::translate_text(&c, &original, &target_spec, Some(&title), &options).await
            },
            move |s, r, _| {
                if !matches!(s.state.active_modal, Some(ActiveModal::Ai(AiModalKind::Translate))) {
                    return;
                }
                s.ai_ui.session.rewrite = to_task(r.map(|result| {
                    AiRewriteJob::new(
                        note_id,
                        doc_revision,
                        target,
                        label,
                        AiRewriteKind::Translate {
                            lang_display: target_lang_display,
                            lang_title: target_lang_title,
                        },
                        result,
                    )
                }));
            },
        );
    }

    fn ai_save_translation_as_note(&mut self, cx: &mut Context<Self>) {
        let Some((proposed, target_label)) = self.ai_ui.session.rewrite.ready().and_then(|j| {
            match &j.kind {
                AiRewriteKind::Translate {
                    lang_title,
                    lang_display,
                } => Some((
                    j.result.proposed.clone(),
                    if !lang_title.is_empty() {
                        lang_title.clone()
                    } else {
                        lang_display.clone()
                    },
                )),
                AiRewriteKind::Rewrite => None,
            }
        }) else {
            return;
        };
        let loc = self.state.locale;
        if proposed.trim().is_empty() {
            self.show_toast(AiBlock::EmptyOutput.message(loc), true, cx);
            return;
        }
        let base_title = self.state.editor_title.trim().to_owned();
        let new_title = if base_title.is_empty() {
            format!("Translated ({target_label})")
        } else {
            format!("{base_title} ({target_label})")
        };
        let (tags, source_attachments) = self
            .state
            .active_note
            .as_ref()
            .map(|n| (n.tags.clone(), n.attachments.clone()))
            .unwrap_or_default();
        self.flush_pending_todo_saves();
        self.state.ai_create_note_with_body_and_attachments(
            &new_title,
            &proposed,
            &tags,
            &source_attachments,
        );
        self.sync_editor_inputs_to_active_note(cx);
        self.ai_ui.session.rewrite = AiTask::Idle;
        self.state.active_modal = None;
        self.schedule_auto_sync(cx);
        self.show_toast(ai_t(loc, AiText::TranslationSavedAsNewNote), false, cx);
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
        if mode == AiApplyMode::Replace && job.result.is_truncated() {
            self.show_toast(AiBlock::TruncatedOutput.message(loc), true, cx);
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
        let prev_mtime = self.state.active_note.as_ref().map_or(0, |n| n.mtime);
        let had_user_dirty = self.state.editor_dirty;
        self.state.set_editor_title(title.clone());
        self.editor_ui.title_input.update(cx, |inp, cx| inp.set_text(title, cx));
        if self.editor_ui.block_list_state.item_count() > 0 { self.editor_ui.block_list_state.splice(0..1, 1); }
        let _ = self.state.save_active_note();
        self.state
            .record_active_note_ai_writeback(AiBgTaskKind::Title, prev_mtime, had_user_dirty);
        self.schedule_auto_sync(cx);
        self.show_toast(ai_t(self.state.locale, AiText::TitleUpdatedToast), false, cx);
    }

    fn ai_insert_summary(&mut self, cx: &mut Context<Self>) {
        let Some(ts) = self.ai_ui.session.title_summary.ready().cloned() else { return; };
        if self.state.ai_note_guard(true).is_err() { return; }
        let loc = self.state.locale;
        let prev_mtime = self.state.active_note.as_ref().map_or(0, |n| n.mtime);
        let had_user_dirty = self.state.editor_dirty;
        if matches!(self.state.editor_mode, EditorMode::MarkdownEdit | EditorMode::MarkdownSplit) {
            let current = self.editor_ui.md_input.read(cx).text.clone();
            let body = ds_ai::strip_leading_ai_summary_markdown(&current);
            let head = summary_markdown_for_locale(&ts, loc);
            self.ai_write_markdown(format!("{head}\n---\n\n{body}"), 0..head.len(), cx);
        } else if self.state.ai_insert_summary_rich(&ts) {
            self.ai_after_rich_write(0, cx);
        }
        let _ = self.state.save_active_note();
        self.state
            .record_active_note_ai_writeback(AiBgTaskKind::Summary, prev_mtime, had_user_dirty);
        self.state.active_modal = None;
        self.show_toast(ai_t(loc, AiText::SummaryInsertedToast), false, cx);
    }

    fn ai_create_todos(&mut self, cx: &mut Context<Self>) {
        let items = self.ai_ui.session.selected_todos();
        if items.is_empty() { return; }
        let active_meta = self.state.active_note.as_ref().map(|n| (n.object_id.clone(), n.mtime));
        let created = self.state.ai_create_todos(&items, active_meta.as_ref().map(|(id, _)| id.clone()));
        if let Some((note_id, mtime)) = active_meta {
            self.state
                .record_ai_writeback_state(&note_id, AiBgTaskKind::Todos, mtime, mtime, false, true);
        }
        self.state.note_todo_drawer_open = true;
        self.state.active_modal = None;
        self.schedule_auto_sync(cx);
        let msg = ai_t_created_n_todos_toast(self.state.locale, created);
        self.show_toast(msg, false, cx);
    }

    fn ai_apply_tags(&mut self, cx: &mut Context<Self>) {
        let Some(tags) = self.ai_ui.session.tags.ready().map(|p| p.selected.clone()) else { return; };
        let prev_mtime = self.state.active_note.as_ref().map_or(0, |n| n.mtime);
        let had_user_dirty = self.state.editor_dirty;
        let added = self.state.ai_apply_tags(&tags);
        self.state
            .record_active_note_ai_writeback(AiBgTaskKind::Tag, prev_mtime, had_user_dirty);
        if self.editor_ui.block_list_state.item_count() > 0 { self.editor_ui.block_list_state.splice(0..1, 1); }
        self.schedule_auto_sync(cx);
        let msg = format!("{} ({added})", ai_t(self.state.locale, AiText::TagsAppliedToast));
        self.show_toast(msg, false, cx);
    }

    fn ai_move_to_suggested(&mut self, cx: &mut Context<Self>) {
        let target = self.ai_ui.session.tags.ready().and_then(|p| p.suggestion.suggested_notebook_id.clone());
        let Some((target, note_id)) = target.zip(self.state.active_note.as_ref().map(|n| n.object_id.clone())) else {
            return;
        };
        self.cancel_async_note_list_load();
        let outcome = self.state.copy_or_move_notes(std::slice::from_ref(&note_id), &target, true);
        if outcome.moved_or_copied > 0 {
            if self.editor_ui.block_list_state.item_count() > 0 {
                self.editor_ui.block_list_state.splice(0..1, 1);
            }
            self.schedule_auto_sync(cx);
            let msg = format!("{}: {}", ai_t(self.state.locale, AiText::MovedToNotebookToast), outcome.target_title);
            self.show_toast(msg, false, cx);
        }
    }

    fn ai_apply_tags_and_move(&mut self, cx: &mut Context<Self>) {
        let prev_mtime = self.state.active_note.as_ref().map_or(0, |n| n.mtime);
        let had_user_dirty = self.state.editor_dirty;
        if let Some(tags) = self.ai_ui.session.tags.ready().map(|p| p.selected.clone()) {
            let _ = self.state.ai_apply_tags(&tags);
        }
        let target = self.ai_ui.session.tags.ready().and_then(|p| p.suggestion.suggested_notebook_id.clone());
        if let Some((target, note_id)) = target.zip(self.state.active_note.as_ref().map(|n| n.object_id.clone())) {
            self.cancel_async_note_list_load();
            let _ = self.state.copy_or_move_notes(std::slice::from_ref(&note_id), &target, true);
        }
        self.state
            .record_active_note_ai_writeback(AiBgTaskKind::Tag, prev_mtime, had_user_dirty);
        if self.editor_ui.block_list_state.item_count() > 0 {
            self.editor_ui.block_list_state.splice(0..1, 1);
        }
        self.state.active_modal = None;
        self.schedule_auto_sync(cx);
        self.show_toast(ai_t(self.state.locale, AiText::TagsAndMoveAppliedToast), false, cx);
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
        if !self.ai_gate(AiGateMode::GlobalOnly, cx) {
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
        let locale = self.state.locale;
        let task_ctx = AiTaskContext::from_settings(&settings, Some(locale));
        let inst = self.ai_ui.instruction_input.read(cx).text.trim().to_owned();
        self.ai_ui.session.synth = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move {
                let inst_opt = (!inst.is_empty()).then_some(inst.as_str());
                ds_ai::synthesize_notes_with_context(&c, &settings, &notes, inst_opt, &task_ctx).await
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
        if nl.is_empty() || !self.ai_gate(AiGateMode::GlobalOnly, cx) {
            return;
        }
        let catalog = self.state.ai_smart_catalog();
        let task_ctx = AiTaskContext::from_settings(&self.state.settings.ai, Some(self.state.locale));
        self.ai_ui.session.smart = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move { ds_ai::natural_language_to_smart_query_with_context(&c, &nl, &catalog, &task_ctx).await },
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
            self.show_toast(ai_t(self.state.locale, AiText::SmartNotebookCreatedToast), false, cx);
        }
    }

    fn ai_run_conflict_merge(&mut self, info: ConflictInfo, cx: &mut Context<Self>) {
        if !self.ai_gate(AiGateMode::GlobalOnly, cx) {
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
        let task_ctx = AiTaskContext::from_settings(&self.state.settings.ai, Some(self.state.locale));
        self.ai_ui.session.conflict = AiTask::Loading;
        self.spawn_ai(
            cx,
            move |c| async move { ds_ai::merge_conflict_with_context(&c, &info, &task_ctx).await },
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
                if self.state.active_modal.is_none() {
                    self.trigger_sync_manual(cx);
                } else {
                    self.schedule_auto_sync(cx);
                }
            }
            Err(block) => self.show_toast(block.message(self.state.locale), true, cx),
        }
    }
}
