//! Shell orchestration for inline PDF previews, full-screen PDF Reader modal,
//! password unlocking, LRU cache management, and on-demand remote PDF blob fetches.

use crate::i18n_ui::UiLocaleExt;
use crate::pdf_cache::{PdfInlinePreviewState, PdfPageCacheKey};
use crate::pdf_render::{
    PdfRenderError, is_pdf_attachment_meta, quantize_pdf_width, render_pdf_page,
};
use crate::rich_model::RichBlock;
use crate::state::ActiveModal;
use crate::views::pdf_viewer::{PdfViewerAction, reader_target_render_width};
use crate::views::shell::DsNoteShell;
use ds_sync::auth::{AuthOutcome, AuthService};
use ds_sync::endpoints::NoteApi;
use ds_types::ProtocolError;
use ds_types::id::ObjectId;
use ds_types::models::Attachment;
use gpui::{Context, Image, ImageFormat, WeakEntity, Window};
use std::collections::HashSet;
use std::sync::Arc;
use zeroize::Zeroizing;

/// Default inline card raster width target (snapped up to a discrete cache bucket).
const INLINE_PDF_TARGET_WIDTH_PX: u32 = 960;
/// Maximum number of PDF attachments automatically expanded and prefetched per note.
const MAX_AUTO_EXPANDED_PDFS: usize = 3;

/// Returns `true` when `att` corresponds to `ref_or_id` via `file_id`, `pdf_ref`,
/// `remote_file_id`, or `ref_id`.
#[must_use]
pub(crate) fn attachment_matches_pdf_ref(att: &Attachment, ref_or_id: &str) -> bool {
    att.file_id.as_str() == ref_or_id
        || att.pdf_ref.as_deref() == Some(ref_or_id)
        || att.remote_file_id.as_ref().map(ObjectId::as_str) == Some(ref_or_id)
        || att.ref_id.as_deref() == Some(ref_or_id)
}

impl DsNoteShell {
    /// Resolves a PDF attachment on the active note by `file_id`, `pdf_ref`, `remote_file_id`, or `ref_id`.
    #[must_use]
    pub(crate) fn resolve_pdf_attachment(&self, ref_or_id: &str) -> Option<&Attachment> {
        self.state
            .active_note
            .as_ref()?
            .attachments
            .values()
            .find(|a| attachment_matches_pdf_ref(a, ref_or_id))
    }

    /// Builds a live [`PdfInlinePreviewState`] snapshot for either an `InlinePdf` block
    /// or a PDF attachment card inside `render_attachments_section`.
    #[must_use]
    pub(crate) fn pdf_inline_preview_state(&self, ref_or_id: &str) -> Option<PdfInlinePreviewState> {
        // Locked encrypted notes must never surface cached/decrypted PDF previews.
        let active = self.state.active_note.as_ref()?;
        if active.encrypt && !self.state.unlocked_notes.contains_key(&active.object_id) {
            return None;
        }
        let att = self.resolve_pdf_attachment(ref_or_id)?;
        let fid_str = att.file_id.as_str();
        let current_page = self.pdf_cache.page_for_inline(fid_str);
        let width_bucket = quantize_pdf_width(INLINE_PDF_TARGET_WIDTH_PX);
        let cached = self
            .pdf_cache
            .get_any_width_page(fid_str, current_page, width_bucket);
        let page_count = cached
            .as_ref()
            .map(|c| c.page_count)
            .or_else(|| self.pdf_cache.doc_page_counts.get(fid_str).copied());
        let doc_err = self.pdf_cache.doc_errors.get(fid_str);
        let password_required = matches!(
            doc_err,
            Some(PdfRenderError::PasswordRequired | PdfRenderError::InvalidPassword)
        );
        let error = match doc_err {
            Some(PdfRenderError::PasswordRequired | PdfRenderError::InvalidPassword) | None => None,
            Some(err) => Some(localize_pdf_error(err, self.state.locale)),
        };
        let loading = self.pdf_cache.is_page_in_flight(fid_str, current_page)
            || self.pdf_cache.fetching_remote_blobs.contains(&att.file_id)
            || (self.editor_ui.hydrating_images && cached.is_none());

        Some(PdfInlinePreviewState {
            file_id: att.file_id.clone(),
            filename: att.filename.clone(),
            file_size: att.size,
            current_page,
            page_count,
            collapsed: self.pdf_cache.is_inline_collapsed(fid_str),
            loading,
            password_required,
            error,
            page_image: cached.as_ref().map(|c| c.image.clone()),
            pixel_size: cached.as_ref().map(|c| c.pixel_size),
        })
    }

    /// Opens the full-screen in-app PDF Reader modal for `(file_id, filename)` at `page_index`.
    pub(crate) fn open_pdf_viewer(
        &mut self,
        file_id: ObjectId,
        filename: String,
        page_index: u32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let clamped_page = self
            .pdf_cache
            .doc_page_counts
            .get(file_id.as_str())
            .copied()
            .filter(|&n| n > 0)
            .map_or(page_index, |n| page_index.min(n - 1));
        self.pdf_viewer_ui.current_page = clamped_page;
        self.pdf_viewer_ui.zoom_pct = 0;
        self.pdf_viewer_ui.clear_sensitive_inputs(cx);
        if matches!(
            self.pdf_cache.doc_errors.get(file_id.as_str()),
            Some(PdfRenderError::InvalidPassword)
        ) {
            self.pdf_viewer_ui.password_error = Some(
                self.state
                    .locale
                    .pick("Incorrect password, please try again", "密码错误，请重试")
                    .to_owned(),
            );
        }
        self.state.active_modal = Some(ActiveModal::PdfViewer {
            file_id: file_id.clone(),
            filename,
        });
        if let Some(w) = window {
            self.pdf_viewer_ui.focus_handle.focus(w, cx);
        } else {
            self.pdf_viewer_ui.pending_focus = true;
        }
        let target_w = reader_target_render_width(0, None);
        self.ensure_pdf_page_rendered(&file_id, clamped_page, target_w, true, cx);
        cx.notify();
    }

    /// Handles actions emitted by the full-screen PDF Reader modal.
    pub(crate) fn handle_pdf_viewer_action(
        &mut self,
        action: PdfViewerAction,
        cx: &mut Context<Self>,
    ) {
        let Some(ActiveModal::PdfViewer { file_id, filename }) = self.state.active_modal.clone()
        else {
            return;
        };
        match action {
            PdfViewerAction::Close => {
                self.pdf_viewer_ui.clear_sensitive_inputs(cx);
                self.state.active_modal = None;
                cx.notify();
            }
            PdfViewerAction::GoToPage(page) => {
                let target = self
                    .pdf_cache
                    .doc_page_counts
                    .get(file_id.as_str())
                    .copied()
                    .filter(|&n| n > 0)
                    .map_or(page, |n| page.min(n - 1));
                self.pdf_viewer_ui.current_page = target;
                let page_pts = self
                    .pdf_cache
                    .get_any_width_page(
                        file_id.as_str(),
                        target,
                        quantize_pdf_width(reader_target_render_width(
                            self.pdf_viewer_ui.zoom_pct,
                            None,
                        )),
                    )
                    .map(|c| c.page_pts);
                let target_w = reader_target_render_width(self.pdf_viewer_ui.zoom_pct, page_pts);
                self.ensure_pdf_page_rendered(&file_id, target, target_w, true, cx);
                cx.notify();
            }
            PdfViewerAction::SetZoom(zoom) => {
                self.pdf_viewer_ui.zoom_pct = zoom;
                let cur = self.pdf_viewer_ui.current_page;
                let page_pts = self
                    .pdf_cache
                    .get_any_width_page(file_id.as_str(), cur, quantize_pdf_width(1400))
                    .map(|c| c.page_pts);
                let target_w = reader_target_render_width(zoom, page_pts);
                self.ensure_pdf_page_rendered(&file_id, cur, target_w, false, cx);
                cx.notify();
            }
            PdfViewerAction::SubmitPassword => {
                let pw = self
                    .pdf_viewer_ui
                    .password_input
                    .read(cx)
                    .text
                    .clone();
                if pw.is_empty() {
                    self.pdf_viewer_ui.password_error = Some(
                        self.state
                            .locale
                            .pick("Please enter a password", "请输入密码")
                            .to_owned(),
                    );
                    cx.notify();
                    return;
                }
                self.pdf_cache
                    .passwords
                    .insert(file_id.as_str().to_owned(), Zeroizing::new(pw));
                self.pdf_cache.doc_errors.remove(file_id.as_str());
                self.pdf_viewer_ui.password_error = None;
                let cur = self.pdf_viewer_ui.current_page;
                let target_w = reader_target_render_width(self.pdf_viewer_ui.zoom_pct, None);
                self.ensure_pdf_page_rendered_inner(&file_id, cur, target_w, true, true, cx);
                cx.notify();
            }
            PdfViewerAction::Retry => {
                self.pdf_cache.doc_errors.remove(file_id.as_str());
                let cur = self.pdf_viewer_ui.current_page;
                let target_w = reader_target_render_width(self.pdf_viewer_ui.zoom_pct, None);
                self.ensure_pdf_page_rendered_inner(&file_id, cur, target_w, true, true, cx);
                cx.notify();
            }
            PdfViewerAction::SaveAs => {
                self.save_attachment_as(file_id, filename, cx);
            }
            PdfViewerAction::OpenExternal => {
                self.open_attachment_externally(file_id, filename, cx);
            }
        }
    }

    /// Navigates an inline PDF preview card to `page_index` and schedules rendering.
    pub(crate) fn set_pdf_inline_page(
        &mut self,
        file_id: ObjectId,
        page_index: u32,
        cx: &mut Context<Self>,
    ) {
        let target = self
            .pdf_cache
            .doc_page_counts
            .get(file_id.as_str())
            .copied()
            .filter(|&n| n > 0)
            .map_or(page_index, |n| page_index.min(n - 1));
        self.pdf_cache.set_inline_page(file_id.as_str(), target);
        self.splice_pdf_related_items(&file_id);
        self.ensure_pdf_page_rendered(&file_id, target, INLINE_PDF_TARGET_WIDTH_PX, false, cx);
        cx.notify();
    }

    /// Toggles collapse state on an inline PDF preview card and triggers render on expand.
    pub(crate) fn toggle_pdf_inline_collapsed(
        &mut self,
        file_id: ObjectId,
        cx: &mut Context<Self>,
    ) {
        let collapsed = self.pdf_cache.toggle_inline_collapsed(file_id.as_str());
        self.splice_pdf_related_items(&file_id);
        if !collapsed {
            let cur = self.pdf_cache.page_for_inline(file_id.as_str());
            self.ensure_pdf_page_rendered(&file_id, cur, INLINE_PDF_TARGET_WIDTH_PX, false, cx);
        }
        cx.notify();
    }

    /// Clears cached error state and retries inline preview rendering for `file_id`.
    pub(crate) fn retry_pdf_inline_preview(
        &mut self,
        file_id: ObjectId,
        cx: &mut Context<Self>,
    ) {
        self.pdf_cache.doc_errors.remove(file_id.as_str());
        let cur = self.pdf_cache.page_for_inline(file_id.as_str());
        self.splice_pdf_related_items(&file_id);
        self.ensure_pdf_page_rendered(&file_id, cur, INLINE_PDF_TARGET_WIDTH_PX, false, cx);
        cx.notify();
    }

    /// Schedules initial page-0 inline renders for the active note's PDFs.
    /// Auto-collapses attachment PDFs beyond `MAX_AUTO_EXPANDED_PDFS` to keep large notes snappy.
    pub(crate) fn prefetch_active_note_pdf_previews(&mut self, cx: &mut Context<Self>) {
        let Some(note) = self.state.active_note.as_ref() else {
            return;
        };
        if note.encrypt && !self.state.unlocked_notes.contains_key(&note.object_id) {
            return;
        }
        let mut to_render: Vec<(ObjectId, u32)> = Vec::new();
        let mut seen_ids: HashSet<ObjectId> = HashSet::new();
        let mut expanded_count = 0usize;

        for block in &self.state.editor_doc.blocks {
            if let RichBlock::InlinePdf { pdf_ref, .. } = block.as_ref()
                && let Some(att) = note
                    .attachments
                    .values()
                    .find(|a| attachment_matches_pdf_ref(a, pdf_ref))
                && seen_ids.insert(att.file_id.clone())
            {
                let fid_str = att.file_id.as_str();
                if self.pdf_cache.auto_collapsed_initialized.insert(fid_str.to_owned())
                    && expanded_count >= MAX_AUTO_EXPANDED_PDFS
                {
                    self.pdf_cache.inline_collapsed.insert(fid_str.to_owned());
                }
                if !self.pdf_cache.is_inline_collapsed(fid_str) {
                    expanded_count += 1;
                    let p = self.pdf_cache.page_for_inline(fid_str);
                    to_render.push((att.file_id.clone(), p));
                }
            }
        }

        for att in note.attachments.values() {
            if !is_pdf_attachment_meta(&att.mime_type, &att.filename, att.pdf_ref.as_deref()) {
                continue;
            }
            if !seen_ids.insert(att.file_id.clone()) {
                continue;
            }
            let fid_str = att.file_id.as_str();
            if self.pdf_cache.auto_collapsed_initialized.insert(fid_str.to_owned())
                && expanded_count >= MAX_AUTO_EXPANDED_PDFS
            {
                self.pdf_cache.inline_collapsed.insert(fid_str.to_owned());
                continue;
            }
            if !self.pdf_cache.is_inline_collapsed(fid_str) {
                expanded_count += 1;
                let p = self.pdf_cache.page_for_inline(fid_str);
                to_render.push((att.file_id.clone(), p));
            }
        }

        for (fid, page) in to_render {
            self.ensure_pdf_page_rendered(&fid, page, INLINE_PDF_TARGET_WIDTH_PX, false, cx);
        }
    }

    /// Triggers an immediate inline preview render for a newly attached PDF.
    pub(crate) fn request_pdf_inline_preview(
        &mut self,
        file_id: &ObjectId,
        page_index: u32,
        cx: &mut Context<Self>,
    ) {
        self.pdf_cache
            .inline_collapsed
            .remove(file_id.as_str());
        self.ensure_pdf_page_rendered(file_id, page_index, INLINE_PDF_TARGET_WIDTH_PX, false, cx);
    }

    /// Ensures `(file_id, page_index)` is rendered at the quantized bucket for `target_width`.
    pub(crate) fn ensure_pdf_page_rendered(
        &mut self,
        file_id: &ObjectId,
        page_index: u32,
        target_width: u32,
        prefetch_neighbors: bool,
        cx: &mut Context<Self>,
    ) {
        self.ensure_pdf_page_rendered_inner(
            file_id,
            page_index,
            target_width,
            prefetch_neighbors,
            false,
            cx,
        );
    }

    fn ensure_pdf_page_rendered_inner(
        &mut self,
        file_id: &ObjectId,
        page_index: u32,
        target_width: u32,
        prefetch_neighbors: bool,
        refocus_on_success: bool,
        cx: &mut Context<Self>,
    ) {
        let width_bucket = quantize_pdf_width(target_width);
        let key = PdfPageCacheKey {
            file_id: file_id.as_str().to_owned(),
            page_index,
            width_bucket,
        };
        if let Some(cached) = self.pdf_cache.get_page(&key) {
            if prefetch_neighbors {
                self.schedule_neighbor_prefetch(file_id, page_index, cached.page_count, width_bucket, cx);
            }
            return;
        }
        if self.pdf_cache.is_key_in_flight(&key) {
            return;
        }
        if matches!(
            self.pdf_cache.doc_errors.get(file_id.as_str()),
            Some(PdfRenderError::PasswordRequired | PdfRenderError::InvalidPassword)
        ) {
            return;
        }

        let Some(active_note) = self.state.active_note.as_ref() else {
            return;
        };
        let note_id = active_note.object_id.clone();
        let is_encrypted_note = active_note.encrypt;
        if is_encrypted_note && !self.state.unlocked_notes.contains_key(&note_id) {
            return;
        }
        let Some(att) = active_note
            .attachments
            .values()
            .find(|a| &a.file_id == file_id)
        else {
            return;
        };
        let att_meta = (att.remote_file_id.clone(), active_note.remote_object_id.clone());

        let Some(generation) = self.pdf_cache.begin_render(key.clone()) else {
            return;
        };
        let blobs = self.state.blob_store.clone();
        let note_pass = self.state.unlocked_passphrases.get(&note_id).cloned();
        let password = self.pdf_cache.passwords.get(file_id.as_str()).cloned();
        let fid_owned = file_id.clone();
        let fid_bg = file_id.clone();

        enum PdfBgOutcome {
            Rendered(Result<crate::pdf_render::PdfRenderedPage, PdfRenderError>),
            NeedsEncryptedHydration,
            MissingPlainBlob,
        }

        let bg = cx.background_executor().spawn(async move {
            let bytes = match blobs.get_attachment(&fid_bg) {
                Ok(raw) => {
                    if ds_core::crypto::is_encrypted_attachment_blob(&raw) {
                        if !ds_core::crypto::is_saltv2_ciphertext(&raw)
                            && let Some(pass) = note_pass.as_ref()
                            && let Ok(pt) = ds_core::crypto::decrypt_openssl_salted_bytes(&raw, pass)
                        {
                            pt
                        } else {
                            return PdfBgOutcome::NeedsEncryptedHydration;
                        }
                    } else {
                        raw
                    }
                }
                Err(_) => {
                    return if is_encrypted_note {
                        PdfBgOutcome::NeedsEncryptedHydration
                    } else {
                        PdfBgOutcome::MissingPlainBlob
                    };
                }
            };
            let pw_ref = password.as_deref().map(String::as_str);
            PdfBgOutcome::Rendered(render_pdf_page(&bytes, page_index, width_bucket, pw_ref))
        });

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let outcome = bg.await;
            let _ = this.update(cx, |shell, cx| {
                // Only remove the matching generation's in-flight marker and drop results that
                // outlived a lock/unlink eviction so decrypted pages never repopulate the cache.
                if !shell.pdf_cache.finish_render(&key, generation) {
                    shell.splice_pdf_related_items(&fid_owned);
                    cx.notify();
                    return;
                }
                let same_active_note = shell
                    .state
                    .active_note
                    .as_ref()
                    .is_some_and(|n| n.object_id == note_id);
                match outcome {
                    PdfBgOutcome::NeedsEncryptedHydration => {
                        if same_active_note {
                            shell.maybe_hydrate_active_encrypted_attachments(cx);
                        }
                        if !same_active_note || !shell.editor_ui.hydrating_images {
                            shell.pdf_cache.doc_errors.insert(
                                fid_owned.as_str().to_owned(),
                                PdfRenderError::RenderFailed(
                                    "encrypted attachment unavailable offline".to_owned(),
                                ),
                            );
                        }
                    }
                    PdfBgOutcome::MissingPlainBlob => {
                        let started_fetch = if same_active_note {
                            let (remote_fid_opt, remote_nid_opt) = att_meta;
                            let remote_note_id = remote_nid_opt
                                .or_else(|| (!note_id.is_local()).then(|| note_id.clone()));
                            let remote_file_id = remote_fid_opt
                                .or_else(|| (!fid_owned.is_local()).then(|| fid_owned.clone()));
                            if let (Some(rnid), Some(rfid)) = (remote_note_id, remote_file_id) {
                                shell.fetch_missing_remote_pdf_blob(
                                    note_id,
                                    fid_owned.clone(),
                                    rnid,
                                    rfid,
                                    page_index,
                                    target_width,
                                    prefetch_neighbors,
                                    cx,
                                )
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !started_fetch {
                            shell.pdf_cache.doc_errors.insert(
                                fid_owned.as_str().to_owned(),
                                PdfRenderError::InvalidPdf(
                                    "attachment blob missing locally".to_owned(),
                                ),
                            );
                        }
                    }
                    PdfBgOutcome::Rendered(Ok(rendered)) => {
                        let byte_len = rendered.png_bytes.len();
                        let image = Arc::new(Image::from_bytes(ImageFormat::Png, rendered.png_bytes));
                        let cached_page = crate::pdf_cache::PdfCachedPage {
                            image,
                            pixel_size: rendered.pixel_size,
                            page_pts: rendered.page_pts,
                            page_count: rendered.page_count,
                            byte_len,
                        };
                        shell.pdf_cache.insert_page(key, cached_page);
                        if matches!(
                            &shell.state.active_modal,
                            Some(ActiveModal::PdfViewer { file_id: open_id, .. })
                                if open_id == &fid_owned
                        ) {
                            shell.pdf_viewer_ui.password_error = None;
                            shell.pdf_viewer_ui.clear_sensitive_inputs(cx);
                            if refocus_on_success {
                                shell.pdf_viewer_ui.pending_focus = true;
                            }
                        }
                        if prefetch_neighbors && same_active_note {
                            shell.schedule_neighbor_prefetch(
                                &fid_owned,
                                page_index,
                                rendered.page_count,
                                width_bucket,
                                cx,
                            );
                        }
                    }
                    PdfBgOutcome::Rendered(Err(err)) => {
                        let is_pw_err = matches!(
                            err,
                            PdfRenderError::PasswordRequired | PdfRenderError::InvalidPassword
                        );
                        if is_pw_err {
                            // Clear failed passwords immediately so Retry does not re-send them
                            // or re-expose them via subprocess arguments on Linux.
                            shell.pdf_cache.passwords.remove(fid_owned.as_str());
                            if matches!(err, PdfRenderError::InvalidPassword)
                                && matches!(
                                    &shell.state.active_modal,
                                    Some(ActiveModal::PdfViewer { file_id: open_id, .. })
                                        if open_id == &fid_owned
                                )
                            {
                                shell.pdf_viewer_ui.password_error = Some(
                                    shell
                                        .state
                                        .locale
                                        .pick("Incorrect password, please try again", "密码错误，请重试")
                                        .to_owned(),
                                );
                            }
                        }
                        shell
                            .pdf_cache
                            .doc_errors
                            .insert(fid_owned.as_str().to_owned(), err);
                    }
                }
                shell.splice_pdf_related_items(&fid_owned);
                cx.notify();
            });
        })
        .detach();
    }

    fn schedule_neighbor_prefetch(
        &mut self,
        file_id: &ObjectId,
        page_index: u32,
        page_count: u32,
        width_bucket: u32,
        cx: &mut Context<Self>,
    ) {
        if page_index + 1 < page_count {
            self.ensure_pdf_page_rendered(file_id, page_index + 1, width_bucket, false, cx);
        }
        if page_index > 0 {
            self.ensure_pdf_page_rendered(file_id, page_index - 1, width_bucket, false, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fetch_missing_remote_pdf_blob(
        &mut self,
        note_id: ObjectId,
        local_file_id: ObjectId,
        remote_note_id: ObjectId,
        remote_file_id: ObjectId,
        page_index: u32,
        target_width: u32,
        prefetch_neighbors: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pdf_cache.fetching_remote_blobs.contains(&local_file_id) {
            return true;
        }
        let Some(client) = self.ensure_sync_client() else {
            return false;
        };
        self.pdf_cache
            .fetching_remote_blobs
            .insert(local_file_id.clone());
        let generation = self.pdf_cache.render_generation(local_file_id.as_str());
        let rt = self.state.tokio_rt.clone();
        let vault = self.state.vault_store.clone();
        let server_info = self.state.server_info.clone();

        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                let mut refreshed_info = None;
                let mut dl_res = NoteApi
                    .download(&client, remote_note_id.as_str(), remote_file_id.as_str())
                    .await;
                if let Err(ProtocolError::Api { code, .. }) = &dl_res
                    && code.requires_reauth()
                    && let Some(mut info) = server_info
                    && let Ok(Some(pwd)) = vault.load_secret(&info.username)
                    && let Ok(AuthOutcome::Authenticated(tokens)) = AuthService
                        .silent_reauth(&client, &info.username, &pwd, info.did.clone())
                        .await
                {
                    info.sid = tokens.sid;
                    if tokens.did.is_some() {
                        info.did = tokens.did;
                    }
                    if tokens.syno_token.is_some() {
                        info.syno_token = tokens.syno_token;
                    }
                    refreshed_info = Some(info);
                    dl_res = NoteApi
                        .download(&client, remote_note_id.as_str(), remote_file_id.as_str())
                        .await;
                }
                (dl_res.map_err(|e| e.to_string()), refreshed_info)
            })
        });

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let (res, refreshed_info) = bg.await;
            let _ = this.update(cx, |shell, cx| {
                shell.pdf_cache.fetching_remote_blobs.remove(&local_file_id);
                let session_valid = shell.state.server_info.is_some()
                    && shell
                        .pdf_cache
                        .is_generation_current(local_file_id.as_str(), generation);
                if !session_valid {
                    return;
                }
                if let Some(info) = refreshed_info {
                    let _ = shell.state.vault_store.save_server_info(&info);
                    shell.state.server_info = Some(info);
                }
                let still_active = shell
                    .state
                    .active_note
                    .as_ref()
                    .is_some_and(|n| n.object_id == note_id);
                match res {
                    Ok(bytes) => {
                        if let Err(err) = shell
                            .state
                            .blob_store
                            .put_attachment(&local_file_id, &bytes)
                        {
                            if still_active {
                                shell.pdf_cache.doc_errors.insert(
                                    local_file_id.as_str().to_owned(),
                                    PdfRenderError::RenderFailed(err.to_string()),
                                );
                            }
                        } else if still_active {
                            shell.pdf_cache.doc_errors.remove(local_file_id.as_str());
                            let inline_page = shell.pdf_cache.page_for_inline(local_file_id.as_str());
                            if !shell.pdf_cache.is_inline_collapsed(local_file_id.as_str()) {
                                shell.ensure_pdf_page_rendered(
                                    &local_file_id,
                                    inline_page,
                                    INLINE_PDF_TARGET_WIDTH_PX,
                                    false,
                                    cx,
                                );
                            }
                            let reader_open_here = matches!(
                                &shell.state.active_modal,
                                Some(ActiveModal::PdfViewer { file_id, .. })
                                    if file_id == &local_file_id
                            );
                            if reader_open_here {
                                let cur = shell.pdf_viewer_ui.current_page;
                                let page_pts = shell
                                    .pdf_cache
                                    .get_any_width_page(local_file_id.as_str(), cur, 0)
                                    .map(|c| c.page_pts);
                                let tw = reader_target_render_width(
                                    shell.pdf_viewer_ui.zoom_pct,
                                    page_pts,
                                );
                                shell.ensure_pdf_page_rendered(
                                    &local_file_id,
                                    cur,
                                    tw,
                                    true,
                                    cx,
                                );
                            } else if page_index != inline_page
                                || target_width != INLINE_PDF_TARGET_WIDTH_PX
                            {
                                shell.ensure_pdf_page_rendered(
                                    &local_file_id,
                                    page_index,
                                    target_width,
                                    prefetch_neighbors,
                                    cx,
                                );
                            }
                        }
                    }
                    Err(err) if still_active => {
                        shell.pdf_cache.doc_errors.insert(
                            local_file_id.as_str().to_owned(),
                            PdfRenderError::RenderFailed(err),
                        );
                    }
                    Err(_) => {}
                }
                if still_active {
                    shell.splice_pdf_related_items(&local_file_id);
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Evicts cached PDF pages, passwords, and errors for every attachment on `note_ids`,
    /// closing the full-screen PDF Reader modal if it is displaying an evicted attachment.
    pub(crate) fn evict_pdf_for_notes(&mut self, note_ids: &[ObjectId], cx: &mut Context<Self>) {
        let mut evicted_files: HashSet<ObjectId> = HashSet::new();
        for id in note_ids {
            if let Ok(note) = self.state.note_store.get_note(id) {
                for att in note.attachments.values() {
                    evicted_files.insert(att.file_id.clone());
                }
                self.pdf_cache.evict_note(&note);
            } else if let Some(active) = self
                .state
                .active_note
                .as_ref()
                .filter(|n| &n.object_id == id)
                .cloned()
            {
                for att in active.attachments.values() {
                    evicted_files.insert(att.file_id.clone());
                }
                self.pdf_cache.evict_note(&active);
            }
        }
        if matches!(
            &self.state.active_modal,
            Some(ActiveModal::PdfViewer { file_id, .. }) if evicted_files.contains(file_id)
        ) {
            self.pdf_viewer_ui.clear_sensitive_inputs(cx);
            self.state.active_modal = None;
        }
    }

    pub(crate) fn splice_pdf_related_items(&self, file_id: &ObjectId) {
        if self.state.editor_mode != crate::state::EditorMode::RichText {
            return;
        }
        self.splice_attachments_list_item();
        let Some(att) = self
            .state
            .active_note
            .as_ref()
            .and_then(|n| n.attachments.values().find(|a| &a.file_id == file_id))
        else {
            return;
        };
        for (idx, block) in self.state.editor_doc.blocks.iter().enumerate() {
            if let RichBlock::InlinePdf { pdf_ref, .. } = block.as_ref()
                && attachment_matches_pdf_ref(att, pdf_ref)
            {
                self.splice_block_list_item(idx);
            }
        }
    }
}

pub(crate) fn localize_pdf_error(err: &PdfRenderError, locale: crate::i18n_ui::UiLocale) -> String {
    match err {
        PdfRenderError::PasswordRequired => locale
            .pick("Password-protected PDF", "此 PDF 需要输入密码")
            .to_owned(),
        PdfRenderError::InvalidPassword => locale
            .pick("Incorrect PDF password", "PDF 密码不正确")
            .to_owned(),
        PdfRenderError::PageOutOfRange {
            page_index,
            page_count,
        } => {
            if locale.is_cjk_zh() {
                format!("页码 {} 超出范围（共 {page_count} 页）", page_index + 1)
            } else {
                format!("Page {} out of range ({page_count} total)", page_index + 1)
            }
        }
        PdfRenderError::RendererUnavailable(detail) => {
            if locale.is_cjk_zh() {
                format!("系统 PDF 渲染组件不可用：{detail}")
            } else {
                format!("PDF renderer unavailable: {detail}")
            }
        }
        PdfRenderError::InvalidPdf(detail) => {
            if locale.is_cjk_zh() {
                format!("无效或损坏的 PDF 文件：{detail}")
            } else {
                format!("Invalid or corrupted PDF: {detail}")
            }
        }
        PdfRenderError::RenderFailed(detail) => {
            if locale.is_cjk_zh() {
                format!("PDF 渲染失败：{detail}")
            } else {
                format!("Failed to render PDF: {detail}")
            }
        }
    }
}
