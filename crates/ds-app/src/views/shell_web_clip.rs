//! Web Clip & Organize modal actions and concurrent background runner for [`DsNoteShell`].

use crate::ai_ops::ai_error_text;
use crate::i18n_ui::UiLocaleExt;
use crate::state::{ActiveModal, SettingsTab, SidebarNav};
use crate::views::shell::DsNoteShell;
use crate::views::web_clip_modal::WebClipAction;
use crate::web_clip_state::{WebClipDestination, WebClipItemStatus};
use ds_ai::{
    AiOrganizedWebNote, AiTaskContext, WebFetchConfig, WebOrganizeDestination, WebOrganizeOptions,
    build_web_http_client, fetch_webpage_with_client, organize_webpage_with_context,
    parse_web_urls,
};
use ds_types::id::ObjectId;
use gpui::{Context, WeakEntity, Window};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Maximum concurrent webpage fetches/LLM calls in a batch clip run.
const MAX_CONCURRENT_WEB_CLIPS: usize = 2;

enum WebClipWorkerEvent {
    Status {
        idx: usize,
        status: WebClipItemStatus,
    },
    ReadyToSave {
        idx: usize,
        organized: Box<AiOrganizedWebNote>,
    },
    Finished,
}

impl DsNoteShell {
    /// Opens the Web Clip & Organize modal, optionally pre-selecting a destination notebook.
    pub(crate) fn open_web_clip_modal(
        &mut self,
        initial_dest: Option<WebClipDestination>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dest) = initial_dest {
            self.web_clip_ui.session.destination = dest;
        }
        if !self.web_clip_ui.session.running && self.web_clip_ui.session.items.is_empty() {
            // If user opened modal without pre-selecting, default to AutoAssign.
            if self.web_clip_ui.session.destination != WebClipDestination::AutoAssign {
                let valid = match &self.web_clip_ui.session.destination {
                    WebClipDestination::AutoAssign => true,
                    WebClipDestination::Notebook(id) => self
                        .state
                        .ai_notebook_catalog()
                        .iter()
                        .any(|(nb_id, _)| nb_id == id),
                };
                if !valid {
                    self.web_clip_ui.session.destination = WebClipDestination::AutoAssign;
                }
            }
        }
        self.web_clip_ui.sync_placeholders(self.state.locale, cx);
        self.state.active_modal = Some(ActiveModal::WebClip);
        self.web_clip_ui.urls_input.read(cx).focus_handle.clone().focus(window, cx);
        cx.notify();
    }

    pub(crate) fn handle_web_clip_action(
        &mut self,
        action: WebClipAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            WebClipAction::Close => {
                if matches!(self.state.active_modal, Some(ActiveModal::WebClip)) {
                    self.state.active_modal = None;
                }
            }
            WebClipAction::OpenSettingsAi => {
                self.ai_refresh_key_status();
                self.state.active_modal = Some(ActiveModal::Settings(SettingsTab::Ai));
            }
            WebClipAction::PasteClipboard => {
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        self.web_clip_ui.urls_input.update(cx, |inp, cx| {
                            let next = if inp.text.trim().is_empty() {
                                trimmed.to_owned()
                            } else {
                                format!("{}\n{}", inp.text.trim_end(), trimmed)
                            };
                            inp.set_text(next, cx);
                        });
                    }
                }
            }
            WebClipAction::ClearUrls => {
                self.web_clip_ui.urls_input.update(cx, |inp, cx| inp.clear(cx));
            }
            WebClipAction::SetDestination(dest) => {
                self.web_clip_ui.session.destination = dest;
            }
            WebClipAction::ToggleUseAi => {
                self.web_clip_ui.session.use_ai = !self.web_clip_ui.session.use_ai;
            }
            WebClipAction::ToggleIncludeSummary => {
                self.web_clip_ui.session.include_summary =
                    !self.web_clip_ui.session.include_summary;
            }
            WebClipAction::ToggleAutoTag => {
                self.web_clip_ui.session.auto_tag = !self.web_clip_ui.session.auto_tag;
            }
            WebClipAction::Stop => {
                self.web_clip_ui.session.request_cancel();
            }
            WebClipAction::ClearResults => {
                if !self.web_clip_ui.session.running {
                    self.web_clip_ui.session.items.clear();
                    self.web_clip_ui.session.last_created_note_id = None;
                }
            }
            WebClipAction::OpenNote(note_id) => {
                self.open_web_clipped_note(&note_id, cx);
            }
            WebClipAction::Run => {
                self.run_web_clip_batch(cx);
            }
        }
        cx.notify();
    }

    fn open_web_clipped_note(&mut self, note_id: &ObjectId, cx: &mut Context<Self>) {
        self.cancel_async_note_list_load();
        if let Ok(note) = self.state.note_store.get_note(note_id) {
            self.state.select_nav(SidebarNav::Notebook(note.parent_id));
        }
        self.state.open_note(note_id);
        self.sync_editor_inputs_to_active_note(cx);
        self.state.active_modal = None;
    }

    fn run_web_clip_batch(&mut self, cx: &mut Context<Self>) {
        if self.web_clip_ui.session.running {
            return;
        }
        let loc = self.state.locale;
        let is_zh = loc.is_cjk_zh();
        let raw_urls = self.web_clip_ui.urls_input.read(cx).text.clone();
        let parsed = parse_web_urls(&raw_urls);
        if parsed.urls.is_empty() {
            self.show_toast(
                if is_zh {
                    "请输入至少一个有效的 http/https 网址"
                } else {
                    "Enter at least one valid http/https URL"
                },
                true,
                cx,
            );
            return;
        }

        let ai_client = if self.web_clip_ui.session.use_ai && self.state.ai_readiness().is_ok() {
            match self.ai_client() {
                Ok(c) => Some(c),
                Err(err) => {
                    self.show_toast(ai_error_text(&err, loc), true, cx);
                    None
                }
            }
        } else {
            None
        };
        let use_ai = ai_client.is_some();
        let destination = self.web_clip_ui.session.destination.clone();
        let include_summary = self.web_clip_ui.session.include_summary;
        let auto_tag = self.web_clip_ui.session.auto_tag;
        let custom_instruction = {
            let raw = self.web_clip_ui.instruction_input.read(cx).text.trim().to_owned();
            (!raw.is_empty()).then_some(raw)
        };

        let ai_settings = self.state.settings.ai.clone();
        let task_ctx = AiTaskContext::from_settings(&ai_settings, Some(loc));
        let existing_tags = self.state.ai_tag_catalog();
        let existing_notebooks = self.state.ai_notebook_catalog();
        let org_dest = match &destination {
            WebClipDestination::AutoAssign => WebOrganizeDestination::AutoAssign,
            WebClipDestination::Notebook(id) => WebOrganizeDestination::Fixed(id.clone()),
        };
        let org_opts = WebOrganizeOptions {
            destination: org_dest,
            include_summary,
            auto_tag,
            custom_instruction,
            use_ai,
        };

        let (run_seq, cancel_flag) = self.web_clip_ui.session.begin_run(&parsed.urls);
        let (tx, rx) = flume::unbounded::<WebClipWorkerEvent>();
        let rt = self.state.tokio_rt.clone();
        let urls = parsed.urls;

        std::thread::spawn(move || {
            let fetch_cfg = WebFetchConfig::default();
            let http_client = match build_web_http_client(&fetch_cfg) {
                Ok(c) => c,
                Err(err) => {
                    let msg = err.to_string();
                    for idx in 0..urls.len() {
                        let _ = tx.send(WebClipWorkerEvent::Status {
                            idx,
                            status: WebClipItemStatus::Failed(msg.clone()),
                        });
                    }
                    let _ = tx.send(WebClipWorkerEvent::Finished);
                    return;
                }
            };

            rt.block_on(async move {
                let sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_WEB_CLIPS));
                let mut handles = Vec::with_capacity(urls.len());
                let ai_client_shared = Arc::new(ai_client);
                let ai_settings_shared = Arc::new(ai_settings);
                let tags_shared = Arc::new(existing_tags);
                let notebooks_shared = Arc::new(existing_notebooks);
                let opts_shared = Arc::new(org_opts);
                let ctx_shared = Arc::new(task_ctx);
                for (idx, url) in urls.into_iter().enumerate() {
                    let sem = Arc::clone(&sem);
                    let tx = tx.clone();
                    let cancel = Arc::clone(&cancel_flag);
                    let http = http_client.clone();
                    let fetch_cfg = fetch_cfg.clone();
                    let ai_client_shared = Arc::clone(&ai_client_shared);
                    let ai_settings_shared = Arc::clone(&ai_settings_shared);
                    let tags_shared = Arc::clone(&tags_shared);
                    let notebooks_shared = Arc::clone(&notebooks_shared);
                    let opts_shared = Arc::clone(&opts_shared);
                    let ctx_shared = Arc::clone(&ctx_shared);

                    handles.push(tokio::spawn(async move {
                        let Ok(_permit) = sem.acquire_owned().await else {
                            return;
                        };
                        if cancel.load(Ordering::SeqCst) {
                            let _ = tx.send(WebClipWorkerEvent::Status {
                                idx,
                                status: WebClipItemStatus::Cancelled,
                            });
                            return;
                        }
                        let _ = tx.send(WebClipWorkerEvent::Status {
                            idx,
                            status: WebClipItemStatus::Fetching,
                        });
                        let page = match fetch_webpage_with_client(&http, &url, &fetch_cfg).await {
                            Ok(p) => p,
                            Err(err) => {
                                let _ = tx.send(WebClipWorkerEvent::Status {
                                    idx,
                                    status: WebClipItemStatus::Failed(err.to_string()),
                                });
                                return;
                            }
                        };
                        if cancel.load(Ordering::SeqCst) {
                            let _ = tx.send(WebClipWorkerEvent::Status {
                                idx,
                                status: WebClipItemStatus::Cancelled,
                            });
                            return;
                        }
                        if opts_shared.use_ai {
                            let _ = tx.send(WebClipWorkerEvent::Status {
                                idx,
                                status: WebClipItemStatus::Organizing,
                            });
                        }
                        let client_opt = ai_client_shared.as_ref().as_ref();
                        let organized = match organize_webpage_with_context(
                            client_opt,
                            ai_settings_shared.as_ref(),
                            &page,
                            tags_shared.as_slice(),
                            notebooks_shared.as_slice(),
                            opts_shared.as_ref(),
                            ctx_shared.as_ref(),
                        )
                        .await
                        {
                            Ok(o) => o,
                            Err(err) => {
                                let _ = tx.send(WebClipWorkerEvent::Status {
                                    idx,
                                    status: WebClipItemStatus::Failed(err.to_string()),
                                });
                                return;
                            }
                        };
                        if cancel.load(Ordering::SeqCst) {
                            let _ = tx.send(WebClipWorkerEvent::Status {
                                idx,
                                status: WebClipItemStatus::Cancelled,
                            });
                            return;
                        }
                        let _ = tx.send(WebClipWorkerEvent::Status {
                            idx,
                            status: WebClipItemStatus::Saving,
                        });
                        let _ = tx.send(WebClipWorkerEvent::ReadyToSave {
                            idx,
                            organized: Box::new(organized),
                        });
                    }));
                }
                for h in handles {
                    let _ = h.await;
                }
                let _ = tx.send(WebClipWorkerEvent::Finished);
            });
        });

        let dest_for_save = destination;
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let mut saved_any = false;
            let mut pending_sidebar_refresh = false;
            let mut last_sidebar_refresh =
                std::time::Instant::now() - std::time::Duration::from_secs(10);
            let mut fallback_notified = false;
            while let Ok(ev) = rx.recv_async().await {
                let mut finished = false;
                let ok = this.update(cx, |shell, cx| {
                    if shell.web_clip_ui.session.run_seq != run_seq {
                        return;
                    }
                    match ev {
                        WebClipWorkerEvent::Status { idx, status } => {
                            if let Some(item) = shell.web_clip_ui.session.items.get_mut(idx) {
                                item.status = status;
                            }
                        }
                        WebClipWorkerEvent::ReadyToSave { idx, organized } => {
                            let rationale = organized.rationale.clone();
                            let truncated = organized.truncated;
                            match shell.state.save_organized_web_note_deferred(
                                &organized,
                                &dest_for_save,
                                auto_tag,
                                include_summary,
                            ) {
                                Ok(saved) => {
                                    saved_any = true;
                                    pending_sidebar_refresh = true;
                                    let used_fallback = saved.used_fallback_notebook;
                                    let fallback_title = saved.notebook_title.clone();
                                    shell.web_clip_ui.session.last_created_note_id =
                                        Some(saved.note_id.clone());
                                    if let Some(item) = shell.web_clip_ui.session.items.get_mut(idx)
                                    {
                                        item.status = WebClipItemStatus::Done {
                                            note_id: saved.note_id,
                                            note_title: saved.note_title,
                                            notebook_id: saved.notebook_id,
                                            notebook_title: saved.notebook_title,
                                            tags_count: saved.tags_count,
                                            ai_used: saved.ai_used,
                                            rationale,
                                            truncated,
                                        };
                                    }
                                    if used_fallback && !fallback_notified {
                                        fallback_notified = true;
                                        let is_zh = shell.state.locale.is_cjk_zh();
                                        let msg = if is_zh {
                                            format!("部分网页已回退保存到可用笔记本「{fallback_title}」")
                                        } else {
                                            format!("Some clips were saved to fallback notebook \"{fallback_title}\"")
                                        };
                                        shell.show_toast(msg, false, cx);
                                    }
                                }
                                Err(err) => {
                                    if let Some(item) = shell.web_clip_ui.session.items.get_mut(idx)
                                    {
                                        item.status = WebClipItemStatus::Failed(err);
                                    }
                                }
                            }
                        }
                        WebClipWorkerEvent::Finished => {
                            finished = true;
                            shell.web_clip_ui.session.running = false;
                            shell.web_clip_ui.session.cancel_flag = None;
                            if pending_sidebar_refresh {
                                shell.state.refresh_all();
                                shell.state.refresh_pending_sync_count();
                                pending_sidebar_refresh = false;
                            }
                            let (done, failed, _, total) = shell.web_clip_ui.session.counts();
                            let is_zh = shell.state.locale.is_cjk_zh();
                            let msg = if is_zh {
                                format!("网页整理完成：{done}/{total} 篇已保存，{failed} 失败")
                            } else {
                                format!("Web clip finished: {done}/{total} saved, {failed} failed")
                            };
                            shell.show_toast(msg, failed > 0 && done == 0, cx);
                            if saved_any {
                                shell.schedule_auto_sync(cx);
                            }
                        }
                    }
                    if pending_sidebar_refresh
                        && last_sidebar_refresh.elapsed() >= std::time::Duration::from_secs(2)
                    {
                        shell.state.refresh_all();
                        shell.state.refresh_pending_sync_count();
                        pending_sidebar_refresh = false;
                        last_sidebar_refresh = std::time::Instant::now();
                    }
                    cx.notify();
                });
                if ok.is_err() || finished {
                    break;
                }
            }
            let _ = this.update(cx, |shell, _cx| {
                if pending_sidebar_refresh {
                    shell.state.refresh_all();
                    shell.state.refresh_pending_sync_count();
                }
            });
        })
        .detach();
    }
}
