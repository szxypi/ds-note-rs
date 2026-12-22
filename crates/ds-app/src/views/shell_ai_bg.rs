//! Persistent background AI job queue runner and batch enqueue coordinator for [`DsNoteShell`].

use crate::ai_i18n::{AiText, ai_t};
use crate::ai_ops::{
    AiBgDraftOptions, AiBlock, BgNoteClaimSnapshot, BgSummaryActiveDelta, ai_error_text,
    hash_note_content,
};
use crate::ai_state::{
    AiAction, AiModalKind, BatchAiFilter, BatchAiScope, PendingBgQuickConfirm,
};
use crate::state::{ActiveModal, EditorMode};
use crate::views::shell::DsNoteShell;
use ds_ai::{
    AiError, AiExtractedTodo, AiLanguageSpec, AiRewriteResult, AiTagSuggestion, AiTaskContext,
    AiTitleSummary, AiTranslateOptions,
};
use ds_core::i18n::Locale;
use ds_types::models::PermissionLevel;
use ds_types::{AiBackgroundJob, AiBgTaskKind, AiPromptScope};
use gpui::{Context, WeakEntity};

enum ActiveBgSync {
    None,
    MetadataOnly,
    TitleOnly,
    SummaryPrepended(BgSummaryActiveDelta),
    BodyReplaced,
}

/// Parameters describing one background batch enqueue request.
pub(crate) struct AiBgEnqueueRequest {
    pub scope: BatchAiScope,
    pub kind: AiBgTaskKind,
    pub filter: BatchAiFilter,
    pub target_lang: Option<String>,
    pub prompt_id: Option<String>,
    pub custom_instruction: Option<String>,
    pub overwrite_target: bool,
    pub unpause_and_start: bool,
}

enum BgJobOutcome {
    Tag(AiTagSuggestion),
    Summary(AiTitleSummary),
    Title(AiTitleSummary),
    Todos(Vec<AiExtractedTodo>),
    Translate {
        target_label: String,
        result: AiRewriteResult,
    },
    Rewrite {
        label: String,
        result: AiRewriteResult,
    },
}

impl DsNoteShell {
    /// Recovers any jobs interrupted by an unexpected close and starts the background worker
    /// if the queue is active and AI is configured.
    pub(crate) fn ai_bg_reset_and_resume_on_startup(&mut self, cx: &mut Context<Self>) {
        if self.state.note_store.reset_running_ai_jobs().unwrap_or(0) > 0 {
            self.state.bump_ai_bg_revision();
        }
        if !self.state.settings.ai.bg_queue_paused && self.state.ai_readiness().is_ok() {
            self.ensure_ai_bg_worker_running(cx);
        }
    }

    /// Starts the background queue worker if AI is now ready, unpaused, and queued jobs exist.
    pub(crate) fn maybe_resume_ai_bg_worker(&mut self, cx: &mut Context<Self>) {
        if self.state.settings.ai.bg_queue_paused || self.ai_bg_running {
            return;
        }
        let counts = self.state.ai_bg_queue_counts_cached();
        if counts.queued > 0 && self.state.ai_readiness().is_ok() {
            self.ensure_ai_bg_worker_running(cx);
        }
    }

    /// Handles Settings > AI subtabs, queue controls, quick actions, and Batch AI modal actions.
    pub(crate) fn handle_ai_bg_action(&mut self, action: AiAction, cx: &mut Context<Self>) -> bool {
        match action {
            AiAction::SetSettingsSection(section) => {
                self.ai_ui.session.settings_section = section;
                self.ai_ui.session.pending_bg_quick = None;
            }
            AiAction::SetBgScope(scope) => {
                self.ai_ui.session.bg_scope = scope;
                self.ai_ui.session.pending_bg_quick = None;
            }
            AiAction::ToggleBgQueuePaused => {
                let paused = !self.state.settings.ai.bg_queue_paused;
                self.state.ai_update_settings(|ai| ai.bg_queue_paused = paused);
                let loc = self.state.locale;
                if paused {
                    if self.ai_bg_completed_since_sync > 0 {
                        self.ai_bg_completed_since_sync = 0;
                        self.schedule_auto_sync(cx);
                    }
                    self.show_toast(ai_t(loc, AiText::BgQueuePausedToast), false, cx);
                } else {
                    self.ai_ui.session.bg_worker_error = None;
                    self.show_toast(ai_t(loc, AiText::BgQueueResumedToast), false, cx);
                    self.ensure_ai_bg_worker_running(cx);
                }
            }
            AiAction::ToggleBgTagsAutoMove => {
                self.state
                    .ai_update_settings(|ai| ai.bg_tags_auto_move = !ai.bg_tags_auto_move);
            }
            AiAction::EnqueueBgQuick { kind, filter } => {
                let scope = self.state.resolve_bg_scope(self.ai_ui.session.bg_scope);
                let (_, count, _) = self
                    .state
                    .ai_batch_preview_cached(&scope, kind, filter, false);
                if count == 0 {
                    self.ai_ui.session.pending_bg_quick = None;
                    self.show_toast(ai_t(self.state.locale, AiText::BgNothingToQueueToast), false, cx);
                } else {
                    self.ai_ui.session.pending_bg_quick = Some(PendingBgQuickConfirm {
                        scope,
                        kind,
                        filter,
                        count,
                    });
                }
            }
            AiAction::ConfirmEnqueueBgQuick => {
                if let Some(pending) = self.ai_ui.session.pending_bg_quick.take() {
                    let _ = self.ai_bg_enqueue(
                        AiBgEnqueueRequest {
                            scope: pending.scope,
                            kind: pending.kind,
                            filter: pending.filter,
                            target_lang: None,
                            prompt_id: None,
                            custom_instruction: None,
                            overwrite_target: false,
                            unpause_and_start: false,
                        },
                        cx,
                    );
                }
            }
            AiAction::CancelEnqueueBgQuick => {
                self.ai_ui.session.pending_bg_quick = None;
            }
            AiAction::RetryFailedBgJobs(kind) => {
                let retried = self.state.note_store.retry_failed_ai_jobs(kind).unwrap_or(0);
                self.state.bump_ai_bg_revision();
                if retried == 0 {
                    self.show_toast(ai_t(self.state.locale, AiText::BgNothingToQueueToast), false, cx);
                } else {
                    self.ai_ui.session.bg_worker_error = None;
                    let msg = format!(
                        "{} ({retried})",
                        ai_t(self.state.locale, AiText::BgEnqueuedToast)
                    );
                    self.show_toast(msg, false, cx);
                    if !self.state.settings.ai.bg_queue_paused {
                        self.ensure_ai_bg_worker_running(cx);
                    }
                }
            }
            AiAction::ClearFinishedBgJobs => {
                let _ = self.state.note_store.clear_finished_ai_jobs();
                self.state.bump_ai_bg_revision();
            }
            AiAction::CancelQueuedBgJobs => {
                let _ = self.state.note_store.cancel_queued_ai_jobs(None);
                self.ai_ui.session.bg_worker_error = None;
                self.state.bump_ai_bg_revision();
                if self.ai_bg_completed_since_sync > 0 {
                    self.ai_bg_completed_since_sync = 0;
                    self.schedule_auto_sync(cx);
                }
            }
            AiAction::OpenBatch(scope) => {
                if let Err(block) = self.state.ai_readiness() {
                    self.show_toast(block.message(self.state.locale), true, cx);
                    return true;
                }
                self.ai_ui.session.batch_filter = BatchAiFilter::PendingOnly;
                self.ai_ui.session.batch_translate_overwrite = false;
                self.ai_ui.session.batch_rewrite_overwrite = false;
                self.ai_ui.session.batch_rewrite_use_custom = false;
                self.ai_ui.session.batch_rewrite_prompt_id = self
                    .state
                    .resolve_batch_rewrite_prompt_id(
                        self.ai_ui.session.batch_rewrite_prompt_id.as_deref(),
                    );
                if self.ai_ui.session.batch_translate_target == self.state.locale {
                    self.ai_ui.session.batch_translate_target =
                        if self.state.locale == Locale::En {
                            Locale::ZhCn
                        } else {
                            Locale::En
                        };
                }
                self.ai_open_modal(AiModalKind::BatchProcess(scope), cx);
            }
            AiAction::SetBatchFilter(filter) => {
                self.ai_ui.session.batch_filter = filter;
            }
            AiAction::SetBatchKind(kind) => {
                self.ai_ui.session.batch_kind = kind;
                if kind == AiBgTaskKind::Rewrite && !self.ai_ui.session.batch_rewrite_use_custom {
                    self.ai_ui.session.batch_rewrite_prompt_id = self
                        .state
                        .resolve_batch_rewrite_prompt_id(
                            self.ai_ui.session.batch_rewrite_prompt_id.as_deref(),
                        );
                }
            }
            AiAction::SetBatchTranslateTarget(loc) => {
                self.ai_ui.session.batch_translate_target = loc;
                self.ai_ui.session.batch_translate_use_custom = false;
            }
            AiAction::SetBatchTranslateCustom(flag) => {
                self.ai_ui.session.batch_translate_use_custom = flag;
            }
            AiAction::SetBatchTranslateOverwrite(flag) => {
                self.ai_ui.session.batch_translate_overwrite = flag;
            }
            AiAction::SetBatchRewritePrompt(id_opt) => match id_opt {
                Some(id) => {
                    self.ai_ui.session.batch_rewrite_prompt_id = Some(id);
                    self.ai_ui.session.batch_rewrite_use_custom = false;
                }
                None => {
                    self.ai_ui.session.batch_rewrite_prompt_id = None;
                    self.ai_ui.session.batch_rewrite_use_custom = true;
                }
            },
            AiAction::SetBatchRewriteOverwrite(flag) => {
                self.ai_ui.session.batch_rewrite_overwrite = flag;
            }
            AiAction::SubmitBatchModal => {
                self.ai_submit_batch_modal(cx);
            }
            _ => return false,
        }
        true
    }

    fn ai_submit_batch_modal(&mut self, cx: &mut Context<Self>) {
        let Some(ActiveModal::Ai(AiModalKind::BatchProcess(scope))) = self.state.active_modal.clone()
        else {
            return;
        };
        let loc = self.state.locale;
        let kind = self.ai_ui.session.batch_kind;
        let filter = self.ai_ui.session.batch_filter;
        let (target_lang, prompt_id, custom_instruction, overwrite_target) = match kind {
            AiBgTaskKind::Translate => {
                let lang = if self.ai_ui.session.batch_translate_use_custom {
                    let raw = self
                        .ai_ui
                        .translate_custom_lang_input
                        .read(cx)
                        .text
                        .trim()
                        .to_owned();
                    if AiLanguageSpec::parse(&raw).is_none() {
                        self.show_toast(ai_t(loc, AiText::PhCustomOutputLang), true, cx);
                        return;
                    }
                    raw
                } else {
                    self.ai_ui.session.batch_translate_target.bcp47().to_owned()
                };
                (
                    Some(lang),
                    None,
                    None,
                    self.ai_ui.session.batch_translate_overwrite,
                )
            }
            AiBgTaskKind::Rewrite => {
                if self.ai_ui.session.batch_rewrite_use_custom {
                    let raw = self
                        .ai_ui
                        .instruction_input
                        .read(cx)
                        .text
                        .trim()
                        .to_owned();
                    if raw.is_empty() {
                        self.show_toast(ai_t(loc, AiText::ErrPromptFieldsEmpty), true, cx);
                        return;
                    }
                    if let Err(err) = ds_ai::ensure_content_not_encrypted(&raw) {
                        self.show_toast(ai_error_text(&err, loc), true, cx);
                        return;
                    }
                    (
                        None,
                        None,
                        Some(raw),
                        self.ai_ui.session.batch_rewrite_overwrite,
                    )
                } else {
                    let Some(id) = self.state.resolve_batch_rewrite_prompt_id(
                        self.ai_ui.session.batch_rewrite_prompt_id.as_deref(),
                    ) else {
                        self.show_toast(ai_t(loc, AiText::ErrPromptFieldsEmpty), true, cx);
                        return;
                    };
                    (
                        None,
                        Some(id),
                        None,
                        self.ai_ui.session.batch_rewrite_overwrite,
                    )
                }
            }
            _ => (None, None, None, false),
        };

        let inserted = self.ai_bg_enqueue(
            AiBgEnqueueRequest {
                scope,
                kind,
                filter,
                target_lang,
                prompt_id,
                custom_instruction,
                overwrite_target,
                unpause_and_start: true,
            },
            cx,
        );
        if inserted > 0 {
            self.state.active_modal = None;
        }
    }

    pub(crate) fn ai_bg_enqueue(
        &mut self,
        req: AiBgEnqueueRequest,
        cx: &mut Context<Self>,
    ) -> usize {
        let loc = self.state.locale;
        if let Err(block) = self.state.ai_readiness() {
            self.show_toast(block.message(loc), true, cx);
            return 0;
        }
        let mut unpaused_now = false;
        if req.unpause_and_start && self.state.settings.ai.bg_queue_paused {
            self.state
                .ai_update_settings(|ai| ai.bg_queue_paused = false);
            self.ai_ui.session.bg_worker_error = None;
            unpaused_now = true;
        }
        let (drafts, skipped) = self.state.ai_collect_bg_drafts(
            &req.scope,
            req.kind,
            req.filter,
            &AiBgDraftOptions {
                target_lang: req.target_lang.as_deref(),
                prompt_id: req.prompt_id.as_deref(),
                custom_instruction: req.custom_instruction.as_deref(),
                overwrite_target: req.overwrite_target,
            },
        );
        if drafts.is_empty() {
            let mut msg = ai_t(loc, AiText::BgNothingToQueueToast).to_owned();
            if skipped > 0 {
                msg = format!("{msg} ({skipped})");
            }
            self.show_toast(msg, false, cx);
            if unpaused_now {
                self.ensure_ai_bg_worker_running(cx);
            }
            return 0;
        }
        let inserted = self.state.note_store.enqueue_ai_jobs(&drafts).unwrap_or(0);
        self.state.bump_ai_bg_revision();
        if inserted == 0 {
            self.show_toast(ai_t(loc, AiText::BgNothingToQueueToast), false, cx);
            if unpaused_now {
                self.ensure_ai_bg_worker_running(cx);
            }
            return 0;
        }
        let msg = format!("{} ({inserted})", ai_t(loc, AiText::BgEnqueuedToast));
        self.show_toast(msg, false, cx);
        if !self.state.settings.ai.bg_queue_paused {
            self.ensure_ai_bg_worker_running(cx);
        }
        inserted
    }

    fn flush_ai_bg_completed_sync(&mut self, cx: &mut Context<Self>) {
        if self.ai_bg_completed_since_sync > 0 {
            self.ai_bg_completed_since_sync = 0;
            self.schedule_auto_sync(cx);
        }
    }

    /// Claims at most one queued job and runs it sequentially on the shared tokio runtime.
    pub(crate) fn ensure_ai_bg_worker_running(&mut self, cx: &mut Context<Self>) {
        if self.ai_bg_running || self.state.settings.ai.bg_queue_paused {
            return;
        }
        if self.state.ai_bg_queue_counts_cached().queued == 0 {
            self.flush_ai_bg_completed_sync(cx);
            return;
        }
        let client = match self.ai_client() {
            Ok(client) => {
                self.ai_ui.session.bg_worker_error = None;
                client
            }
            Err(err) => {
                let msg = ai_error_text(&err, self.state.locale);
                self.ai_ui.session.bg_worker_error = Some(msg.clone());
                self.flush_ai_bg_completed_sync(cx);
                self.show_toast(msg, true, cx);
                return;
            }
        };

        let mut claimed: Option<(AiBackgroundJob, ds_types::models::Note, BgNoteClaimSnapshot)> =
            None;
        while let Ok(Some(job)) = self.state.note_store.claim_next_ai_job() {
            match self.state.ai_load_note(&job.note_id, &self.state.settings.ai) {
                Ok(mut note) => {
                    if job.kind.requires_writable(job.overwrite_target)
                        && (note.recycle || note.archive || note.perm != PermissionLevel::Rw)
                    {
                        let msg = AiBlock::ReadOnly.message(self.state.locale);
                        let _ = self.state.note_store.complete_ai_job(
                            job.id,
                            &job.note_id,
                            job.kind,
                            note.mtime,
                            Some(&msg),
                        );
                        self.state.bump_ai_bg_revision();
                        continue;
                    }
                    // If the queued note is currently open in the editor, record revision and read live buffers if dirty.
                    let is_active = self
                        .state
                        .active_note
                        .as_ref()
                        .is_some_and(|a| a.object_id == note.object_id);
                    let claimed_active_revision = is_active.then_some(self.state.editor_revision);
                    if is_active && self.state.editor_dirty {
                        self.state.flush_markdown_to_doc();
                        note.title = self.state.editor_title.clone();
                        note.content = self.state.editor_doc.to_html();
                    }
                    let claim = BgNoteClaimSnapshot {
                        claimed_mtime: note.mtime,
                        claimed_active_revision,
                        claimed_content_hash: hash_note_content(&note.content),
                    };
                    claimed = Some((job, note, claim));
                    break;
                }
                Err(block) => {
                    let msg = block.message(self.state.locale);
                    let raw_mtime = self
                        .state
                        .note_store
                        .get_note(&job.note_id)
                        .map_or(0, |n| n.mtime);
                    let _ = self.state.note_store.complete_ai_job(
                        job.id,
                        &job.note_id,
                        job.kind,
                        raw_mtime,
                        Some(&msg),
                    );
                    self.state.bump_ai_bg_revision();
                }
            }
        }

        let Some((job, note, claim)) = claimed else {
            self.ai_bg_running = false;
            self.state.bump_ai_bg_revision();
            self.flush_ai_bg_completed_sync(cx);
            cx.notify();
            return;
        };

        self.ai_bg_running = true;
        self.state.bump_ai_bg_revision();
        cx.notify();

        let settings = self.state.settings.ai.clone();
        let locale = self.state.locale;
        let task_ctx = AiTaskContext::from_settings(&settings, Some(locale));
        let (tags, nbs) = if job.kind == AiBgTaskKind::Tag {
            (self.state.ai_tag_catalog(), self.state.ai_notebook_catalog())
        } else {
            (Vec::new(), Vec::new())
        };
        let note_mtime = note.mtime;
        let job_for_bg = job.clone();

        let rt = self.state.tokio_rt.clone();
        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                match job_for_bg.kind {
                    AiBgTaskKind::Tag => ds_ai::suggest_tags_and_notebook_with_context(
                        &client, &settings, &note, &tags, &nbs, &task_ctx,
                    )
                    .await
                    .map(BgJobOutcome::Tag),
                    AiBgTaskKind::Summary => ds_ai::generate_title_and_summary_with_context(
                        &client, &settings, &note, &task_ctx,
                    )
                    .await
                    .map(BgJobOutcome::Summary),
                    AiBgTaskKind::Title => ds_ai::generate_title_and_summary_with_context(
                        &client, &settings, &note, &task_ctx,
                    )
                    .await
                    .map(BgJobOutcome::Title),
                    AiBgTaskKind::Todos => {
                        ds_ai::extract_todos_with_context(&client, &settings, &note, &task_ctx)
                            .await
                            .map(BgJobOutcome::Todos)
                    }
                    AiBgTaskKind::Translate => {
                        let target_spec = job_for_bg
                            .target_lang
                            .as_deref()
                            .and_then(AiLanguageSpec::parse)
                            .unwrap_or_else(|| AiLanguageSpec::from_locale(locale));
                        let target_label = target_spec.display_name().to_owned();
                        let options = AiTranslateOptions {
                            preserve_formatting: true,
                            bilingual: false,
                            glossary_hint: None,
                            tone: None,
                        };
                        ds_ai::translate_note(&client, &settings, &note, &target_spec, &options)
                        .await
                        .map(|result| BgJobOutcome::Translate {
                            target_label,
                            result,
                        })
                    }
                    AiBgTaskKind::Rewrite => {
                        if let Some(prompt_id) = job_for_bg.prompt_id.as_deref() {
                            let Some(prompt) = ds_ai::find_prompt(&settings, prompt_id)
                                .filter(|p| p.scope != AiPromptScope::MultiNote)
                                .map(|p| ds_ai::localize_prompt_template(p, locale))
                            else {
                                return Err(AiError::InvalidInput(
                                    "rewrite prompt template not found or unsupported scope"
                                        .to_owned(),
                                ));
                            };
                            let label = prompt.name.clone();
                            ds_ai::run_note_prompt_with_context(
                                &client, &settings, &note, &prompt, &task_ctx,
                            )
                            .await
                            .map(|result| BgJobOutcome::Rewrite { label, result })
                        } else if let Some(instruction) = job_for_bg.custom_instruction.as_deref() {
                            let label: String = instruction
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ")
                                .chars()
                                .take(32)
                                .collect();
                            ds_ai::rewrite_note_with_context(
                                &client,
                                &settings,
                                &note,
                                instruction,
                                &task_ctx,
                            )
                            .await
                            .map(|result| BgJobOutcome::Rewrite { label, result })
                        } else {
                            Err(AiError::InvalidInput(
                                "missing rewrite template or instruction".to_owned(),
                            ))
                        }
                    }
                }
            })
        });

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res: Result<BgJobOutcome, AiError> = bg.await;
            let _ = this.update(cx, |shell, cx| {
                shell.ai_bg_running = false;
                shell.apply_bg_job_result(&job, note_mtime, &claim, res, cx);
                shell.ensure_ai_bg_worker_running(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_active_bg_sync(&mut self, sync: ActiveBgSync, cx: &mut Context<Self>) {
        match sync {
            ActiveBgSync::None => {}
            ActiveBgSync::MetadataOnly => {
                if self.editor_ui.block_list_state.item_count() > 0 {
                    self.editor_ui.block_list_state.splice(0..1, 1);
                }
            }
            ActiveBgSync::TitleOnly => {
                let title = self.state.editor_title.clone();
                self.editor_ui
                    .title_input
                    .update(cx, |inp, cx| inp.set_text(title, cx));
                if self.editor_ui.block_list_state.item_count() > 0 {
                    self.editor_ui.block_list_state.splice(0..1, 1);
                }
            }
            ActiveBgSync::SummaryPrepended(delta) => {
                let stripped = delta.stripped_blocks;
                let inserted = delta.inserted_blocks;
                let shift = |idx: usize| -> Option<usize> {
                    if idx < stripped {
                        None
                    } else {
                        Some(idx + inserted - stripped)
                    }
                };
                match shift(self.editor_ui.active_block_idx) {
                    Some(next_idx) => self.editor_ui.active_block_idx = next_idx,
                    None => {
                        self.editor_ui.active_block_idx = 0;
                        self.editor_ui.active_table_cell = None;
                        self.sync_block_input_to_active(cx);
                    }
                }
                if let Some(sel) = self.editor_ui.rich_selection.as_mut() {
                    if let (Some(a), Some(h)) = (shift(sel.anchor_block), shift(sel.head_block)) {
                        sel.anchor_block = a;
                        sel.head_block = h;
                    } else {
                        self.editor_ui.rich_selection = None;
                    }
                    self.sync_multi_selection_flag(cx);
                }
                self.editor_ui.rich_drag_anchor =
                    self.editor_ui.rich_drag_anchor.and_then(shift);
                fn shift_menu<T>(
                    slot: &mut Option<T>,
                    idx_mut: impl FnOnce(&mut T) -> &mut usize,
                    shift: impl FnOnce(usize) -> Option<usize>,
                ) {
                    if let Some(menu) = slot.as_mut() {
                        let idx = idx_mut(menu);
                        if let Some(next_idx) = shift(*idx) {
                            *idx = next_idx;
                        } else {
                            *slot = None;
                        }
                    }
                }
                shift_menu(&mut self.editor_ui.block_menu, |m| &mut m.block_idx, shift);
                shift_menu(&mut self.editor_ui.slash_menu, |m| &mut m.block_idx, shift);
                shift_menu(&mut self.editor_ui.tag_suggest, |m| &mut m.block_idx, shift);
                self.sync_popup_active_flag(cx);
                if self.editor_ui.block_list_state.item_count() > stripped {
                    self.editor_ui
                        .block_list_state
                        .splice(1..(1 + stripped), inserted);
                } else {
                    self.editor_ui
                        .block_list_state
                        .reset(self.editor_total_items());
                }
                if self.state.editor_mode != EditorMode::RichText {
                    let md = self.state.editor_markdown.clone();
                    self.editor_ui
                        .md_input
                        .update(cx, |inp, cx| inp.set_text(md, cx));
                }
            }
            ActiveBgSync::BodyReplaced => {
                self.md_preview_debounce_task = None;
                let md = self.state.editor_markdown.clone();
                self.editor_ui
                    .md_input
                    .update(cx, |inp, cx| inp.set_text(md, cx));
                self.editor_ui.active_block_idx = 0;
                self.editor_ui.active_table_cell = None;
                self.editor_ui.rich_selection = None;
                self.editor_ui.rich_drag_anchor = None;
                self.editor_ui.slash_menu = None;
                self.editor_ui.tag_suggest = None;
                self.editor_ui.block_menu = None;
                self.sync_popup_active_flag(cx);
                self.sync_multi_selection_flag(cx);
                self.editor_ui
                    .block_list_state
                    .reset(self.editor_total_items());
                self.sync_block_input_to_active(cx);
            }
        }
    }

    fn apply_bg_job_result(
        &mut self,
        job: &AiBackgroundJob,
        note_mtime: i64,
        claim: &BgNoteClaimSnapshot,
        res: Result<BgJobOutcome, AiError>,
        cx: &mut Context<Self>,
    ) {
        let loc = self.state.locale;
        let outcome = match res {
            Ok(ok) => ok,
            Err(err) => {
                let msg = ai_error_text(&err, loc);
                let _ = self.state.note_store.complete_ai_job(
                    job.id,
                    &job.note_id,
                    job.kind,
                    note_mtime,
                    Some(&msg),
                );
                self.state.bump_ai_bg_revision();
                return;
            }
        };

        let auto_move = self.state.settings.ai.bg_tags_auto_move;
        let mut active_sync = ActiveBgSync::None;
        let mut truncated_reason: Option<String> = None;
        let write_res: Result<i64, AiBlock> = match outcome {
            BgJobOutcome::Tag(suggestion) => {
                let mut merged = suggestion.existing_tags;
                merged.extend(suggestion.new_tags);
                self.state
                    .ai_bg_apply_tags_inner(
                        &job.note_id,
                        &merged,
                        suggestion.suggested_notebook_id.as_ref(),
                        auto_move,
                        false,
                    )
                    .map(|(added, moved, mtime)| {
                        if (added > 0 || moved)
                            && self
                                .state
                                .active_note
                                .as_ref()
                                .is_some_and(|n| n.object_id == job.note_id)
                        {
                            active_sync = ActiveBgSync::MetadataOnly;
                        }
                        mtime
                    })
            }
            BgJobOutcome::Summary(ts) => self
                .state
                .ai_bg_apply_summary_inner(&job.note_id, &ts, false)
                .map(|(delta, mtime)| {
                    if let Some(d) = delta {
                        active_sync = ActiveBgSync::SummaryPrepended(d);
                    }
                    mtime
                }),
            BgJobOutcome::Title(ts) => self
                .state
                .ai_bg_apply_title_inner(&job.note_id, &ts.title, false)
                .map(|(touched, mtime)| {
                    if touched {
                        active_sync = ActiveBgSync::TitleOnly;
                    }
                    mtime
                }),
            BgJobOutcome::Todos(items) => self
                .state
                .ai_bg_apply_todos_inner(&job.note_id, &items, false)
                .map(|(_, mtime)| mtime),
            BgJobOutcome::Translate {
                target_label,
                result,
            } => {
                let is_truncated = result.is_truncated();
                if is_truncated {
                    let detail = if result.input_truncated {
                        "input_limit"
                    } else {
                        result.finish_reason.as_deref().unwrap_or("length")
                    };
                    truncated_reason = Some(format!(
                        "{} ({detail})",
                        AiBlock::TruncatedOutput.message(loc)
                    ));
                }
                self.state
                    .ai_bg_apply_translation(
                        &job.note_id,
                        &target_label,
                        &result.proposed,
                        job.overwrite_target,
                        is_truncated,
                        Some(claim),
                    )
                    .map(|(_, touched)| {
                        if touched {
                            active_sync = ActiveBgSync::BodyReplaced;
                        }
                        note_mtime
                    })
            }
            BgJobOutcome::Rewrite { label, result } => {
                let is_truncated = result.is_truncated();
                if is_truncated {
                    let detail = if result.input_truncated {
                        "input_limit"
                    } else {
                        result.finish_reason.as_deref().unwrap_or("length")
                    };
                    truncated_reason = Some(format!(
                        "{} ({detail})",
                        AiBlock::TruncatedOutput.message(loc)
                    ));
                }
                self.state
                    .ai_bg_apply_rewrite(
                        &job.note_id,
                        &label,
                        &result.proposed,
                        job.overwrite_target,
                        is_truncated,
                        Some(claim),
                    )
                    .map(|(_, touched)| {
                        if touched {
                            active_sync = ActiveBgSync::BodyReplaced;
                        }
                        note_mtime
                    })
            }
        };

        match write_res {
            Ok(latest_mtime) => {
                self.apply_active_bg_sync(active_sync, cx);
                let _ = self.state.note_store.complete_ai_job(
                    job.id,
                    &job.note_id,
                    job.kind,
                    latest_mtime,
                    None,
                );
                self.state.bump_ai_bg_revision();
                let counts = self.state.ai_bg_queue_counts_cached();
                if counts.queued > 0 && !self.state.settings.ai.bg_queue_paused {
                    self.ai_bg_completed_since_sync += 1;
                    self.state.refresh_pending_sync_count();
                    if self.ai_bg_completed_since_sync >= 10 {
                        self.ai_bg_completed_since_sync = 0;
                        self.schedule_auto_sync_with_delay(5000, cx);
                    }
                } else {
                    self.ai_bg_completed_since_sync = 0;
                    self.schedule_auto_sync(cx);
                }
            }
            Err(block) => {
                let msg = if matches!(block, AiBlock::TruncatedOutput) {
                    truncated_reason.unwrap_or_else(|| block.message(loc))
                } else {
                    block.message(loc)
                };
                let _ = self.state.note_store.complete_ai_job(
                    job.id,
                    &job.note_id,
                    job.kind,
                    note_mtime,
                    Some(&msg),
                );
                self.state.bump_ai_bg_revision();
            }
        }
    }
}
