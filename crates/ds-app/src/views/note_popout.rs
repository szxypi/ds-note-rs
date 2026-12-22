//! Standalone pop-out window view for reading a single note (`UI-17` Open-in-Window).

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::pdf_cache::{PdfCachedPage, PdfInlinePreviewState, PdfPageCacheKey, PdfPreviewCache};
use crate::pdf_render::{PdfRenderError, is_pdf_attachment_meta, quantize_pdf_width, render_pdf_page};
use crate::state::{AppState, CachedImageEntry};
use crate::plain_text::strip_formatting_to_plain_text;
use crate::rich_model::{RichBlock, RichDocument};
use crate::text_input::TextInput;
use crate::theme::{DsTheme, resolve_editor_font, ui_font};
use crate::views::editor_blocks::{RichBlockStyle, load_block_input, render_rich_block};
use crate::views::editor_body::{EditorCtxTarget, centered_editor_row};
use crate::views::pdf_viewer::{PdfInlineCallbacks, render_inline_pdf_card};
use crate::views::shell_pdf::{attachment_matches_pdf_ref, localize_pdf_error};
use crate::views::widgets::format_epoch;
use ds_types::id::ObjectId;
use ds_types::models::Note;
use gpui::{
    AnyWindowHandle, App, AppContext, ClipboardItem, Context, FontWeight, Global, Image,
    ImageFormat, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, TaskExt, WeakEntity, Window, WindowBackgroundAppearance,
    WindowBounds, WindowOptions, div, px, size,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(test)]
pub(crate) fn is_popout_external_url_allowed(url: &str) -> bool {
    crate::rich_html_write::normalize_external_url(url).is_some()
}

pub(crate) fn collect_popout_image_keys(note: &Note, doc: &RichDocument) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push_key = |key: &str| {
        if !key.is_empty() && seen.insert(key.to_owned()) {
            out.push(key.to_owned());
        }
    };
    for block in &doc.blocks {
        if let RichBlock::InlineImage { ref_id, .. } = block.as_ref() {
            push_key(ref_id);
        }
    }
    for att in note.attachments.values() {
        let key = att
            .ref_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                att.remote_file_id
                    .as_ref()
                    .map(ObjectId::as_str)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(att.file_id.as_str());
        push_key(key);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PopoutEntry<H> {
    note_id: String,
    is_encrypted: bool,
    handle: H,
}

#[derive(Debug)]
struct PopoutTracker<H> {
    entries: Vec<PopoutEntry<H>>,
}

impl<H> Default for PopoutTracker<H> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<H> PopoutTracker<H> {
    fn register(&mut self, note_id: String, is_encrypted: bool, handle: H) {
        self.entries.push(PopoutEntry {
            note_id,
            is_encrypted,
            handle,
        });
    }

    fn retain_handles(&mut self, mut keep: impl FnMut(&H) -> bool) {
        self.entries.retain(|entry| keep(&entry.handle));
    }

    fn take_matching(&mut self, mut pred: impl FnMut(&PopoutEntry<H>) -> bool) -> Vec<H> {
        let mut taken = Vec::new();
        let mut kept = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if pred(&entry) {
                taken.push(entry.handle);
            } else {
                kept.push(entry);
            }
        }
        self.entries = kept;
        taken
    }

    fn take_for_note(&mut self, note_id: &str) -> Vec<H> {
        self.take_matching(|e| e.note_id == note_id)
    }

    fn take_encrypted(&mut self) -> Vec<H> {
        self.take_matching(|e| e.is_encrypted)
    }

    fn take_all(&mut self) -> Vec<H> {
        self.take_matching(|_| true)
    }
}

/// Global registry tracking open [`NotePopoutWindow`] handles for lock/delete/unlink cleanup.
#[derive(Default)]
pub struct PopoutWindowRegistry {
    tracker: PopoutTracker<AnyWindowHandle>,
}

impl Global for PopoutWindowRegistry {}

fn close_popout_handles(
    cx: &mut App,
    take: impl FnOnce(&mut PopoutTracker<AnyWindowHandle>) -> Vec<AnyWindowHandle>,
) {
    if cx.try_global::<PopoutWindowRegistry>().is_none() {
        return;
    }
    let handles = take(&mut cx.global_mut::<PopoutWindowRegistry>().tracker);
    for handle in handles {
        let _ = handle.update(cx, |_, window, _| {
            window.remove_window();
        });
    }
}

/// Closes any open popout windows displaying `note_id`.
#[allow(dead_code)]
pub fn close_popouts_for_note(note_id: &str, cx: &mut App) {
    close_popout_handles(cx, |tracker| tracker.take_for_note(note_id));
}

/// Closes all open popout windows that display encrypted notes.
#[allow(dead_code)]
pub fn close_encrypted_popouts(cx: &mut App) {
    close_popout_handles(cx, PopoutTracker::take_encrypted);
}

/// Closes all open popout windows.
#[allow(dead_code)]
pub fn close_all_popouts(cx: &mut App) {
    close_popout_handles(cx, PopoutTracker::take_all);
}

#[derive(Clone)]
struct PopoutPdfDoc {
    file_id: ObjectId,
    filename: String,
    file_size: u64,
    pdf_ref: Option<String>,
    ref_id: Option<String>,
    remote_file_id: Option<ObjectId>,
}

impl PopoutPdfDoc {
    fn matches_ref(&self, ref_or_id: &str) -> bool {
        self.file_id.as_str() == ref_or_id
            || self.pdf_ref.as_deref() == Some(ref_or_id)
            || self.remote_file_id.as_ref().map(ObjectId::as_str) == Some(ref_or_id)
            || self.ref_id.as_deref() == Some(ref_or_id)
    }
}

/// Maps a PDF render error to inline-card flags for the read-only popout window.
///
/// The popout has no PDF password prompt, so password-protected documents surface an
/// explanatory error directing the user to the main window reader or external opener.
fn popout_pdf_error_state(
    doc_err: Option<&PdfRenderError>,
    locale: UiLocale,
) -> (bool, Option<String>) {
    match doc_err {
        None => (false, None),
        Some(PdfRenderError::PasswordRequired | PdfRenderError::InvalidPassword) => (
            false,
            Some(
                locale
                    .pick(
                        "Password-protected PDF — open it in the main window reader or externally",
                        "此 PDF 已加密，请在主窗口全屏阅读器或系统程序中打开",
                    )
                    .to_owned(),
            ),
        ),
        Some(err) => (false, Some(localize_pdf_error(err, locale))),
    }
}

/// Standalone read-only window showing a single note.
pub struct NotePopoutWindow {
    #[allow(dead_code)]
    note_id: String,
    is_encrypted: bool,
    title: String,
    modified: i64,
    doc: RichDocument,
    images: HashMap<String, Option<CachedImageEntry>>,
    pdfs: Vec<PopoutPdfDoc>,
    pdf_cache: PdfPreviewCache,
    blob_store: Arc<dyn ds_types::BlobStore>,
    fs_blobs: Option<Arc<ds_storage::FsBlobStore>>,
    passphrase: Option<zeroize::Zeroizing<String>>,
    wrote_temp_preview: bool,
    closed: Arc<AtomicBool>,
    fallback_temp_paths: Arc<Mutex<Vec<std::path::PathBuf>>>,
    dummy_input: gpui::Entity<TextInput>,
    active_block_idx: Option<usize>,
    active_table_cell: Option<(usize, usize)>,
    font_size: u8,
    font_family: Option<String>,
    locale: UiLocale,
    _subscriptions: Vec<gpui::Subscription>,
}

impl Drop for NotePopoutWindow {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        if self.is_encrypted
            && self.wrote_temp_preview
            && let Some(fs_blobs) = &self.fs_blobs
        {
            let _ = fs_blobs.cleanup_temp_previews();
        }
        if let Ok(mut paths) = self.fallback_temp_paths.lock() {
            for p in paths.drain(..) {
                let _ = std::fs::remove_file(&p);
                if let Some(dir) = p.parent() {
                    let _ = std::fs::remove_dir(dir);
                }
            }
        }
    }
}

fn read_popout_pdf_plain_bytes(
    blobs: &dyn ds_types::BlobStore,
    file_id: &ObjectId,
    passphrase: Option<&str>,
) -> Option<Vec<u8>> {
    let raw = blobs.get_attachment(file_id).ok()?;
    if ds_core::crypto::is_encrypted_attachment_blob(&raw) {
        if !ds_core::crypto::is_saltv2_ciphertext(&raw)
            && let Some(pass) = passphrase
            && let Ok(pt) = ds_core::crypto::decrypt_openssl_salted_bytes(&raw, pass)
        {
            Some(pt)
        } else {
            None
        }
    } else {
        Some(raw)
    }
}

fn write_popout_temp_preview_safe(
    fs_blobs: Option<&ds_storage::FsBlobStore>,
    is_encrypted: bool,
    file_id: &ObjectId,
    filename: &str,
    bytes: &[u8],
) -> Option<(std::path::PathBuf, bool)> {
    if let Some(store) = fs_blobs {
        return store
            .write_temp_preview(file_id, filename, bytes)
            .ok()
            .map(|p| (p, false));
    }
    // Never write decrypted attachments from encrypted notes into shared `/tmp`.
    if is_encrypted {
        return None;
    }
    use std::io::Write as _;
    let unique = ObjectId::mint_local(ds_types::id::LocalPrefix::File);
    let private_root = std::env::temp_dir().join(format!("ds-note-rs-popout-{}", unique.as_str()));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(&private_root).ok()?;
    let path = crate::views::shell_handlers::sanitize_temp_preview_paths(
        &private_root,
        file_id,
        filename,
    );
    let parent = path.parent()?;
    if parent != private_root {
        let mut sub_builder = std::fs::DirBuilder::new();
        sub_builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            sub_builder.mode(0o700);
        }
        sub_builder.create(parent).ok()?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path).ok()?;
    if file.write_all(bytes).is_err() {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some((path, true))
}

impl NotePopoutWindow {
    /// Open a read-only snapshot of the active note, including unsaved edits.
    pub fn open(id: &ObjectId, state: &mut AppState, cx: &mut App) {
        state.flush_markdown_to_doc();
        let Some(note) = state.active_note.as_ref().filter(|note| &note.object_id == id) else {
            return;
        };
        if note.encrypt && !state.unlocked_notes.contains_key(id) {
            return;
        }
        let note_id = id.as_str().to_owned();
        let is_encrypted = note.encrypt;
        let title = state.editor_title.clone();
        let modified = note.mtime;
        let doc = state.editor_doc.clone();
        let refs = collect_popout_image_keys(note, &doc);
        let note_attachments: Vec<_> = note.attachments.values().cloned().collect();
        let images = refs
            .into_iter()
            .map(|id| {
                let image = state.cached_image_with_dims(&id);
                (id, image)
            })
            .collect();
        let blob_store = state.blob_store.clone();
        let fs_blobs = state.fs_blobs.clone();
        let passphrase = state.unlocked_passphrases.get(id).cloned();
        let mut pdfs = Vec::new();
        let mut pdf_cache = PdfPreviewCache::new();
        let mut auto_idx = 0usize;
        for att in &note_attachments {
            let in_doc = doc.blocks.iter().any(|b| match b.as_ref() {
                RichBlock::InlinePdf { pdf_ref, .. } => attachment_matches_pdf_ref(att, pdf_ref),
                _ => false,
            });
            if !in_doc
                && !is_pdf_attachment_meta(&att.mime_type, &att.filename, att.pdf_ref.as_deref())
            {
                continue;
            }
            if auto_idx >= 3 {
                pdf_cache
                    .inline_collapsed
                    .insert(att.file_id.as_str().to_owned());
            }
            auto_idx += 1;
            pdfs.push(PopoutPdfDoc {
                file_id: att.file_id.clone(),
                filename: att.filename.clone(),
                file_size: att.size,
                pdf_ref: att.pdf_ref.clone(),
                ref_id: att.ref_id.clone(),
                remote_file_id: att.remote_file_id.clone(),
            });
        }
        let font_size = state.settings.font_size.clamp(12, 32);
        let font_family = state.settings.editor_font_family.clone();
        let locale = state.locale;
        let bounds = gpui::Bounds::centered(None, size(px(760.0), px(620.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Opaque,
                focus: true,
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(title.clone().into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let handle = window.window_handle();
                let live_ids: HashSet<_> = cx.windows().into_iter().map(|w| w.window_id()).collect();
                if cx.try_global::<PopoutWindowRegistry>().is_none() {
                    cx.set_global(PopoutWindowRegistry::default());
                }
                let reg = cx.global_mut::<PopoutWindowRegistry>();
                reg.tracker.retain_handles(|h| live_ids.contains(&h.window_id()));
                reg.tracker.register(note_id.clone(), is_encrypted, handle);
                cx.new(|cx| {
                    let dummy_input = cx.new(|cx| {
                        let mut inp = TextInput::new(cx).with_borderless(true).with_soft_wrap(true);
                        inp.read_only = true;
                        inp
                    });
                    let dummy_fh = dummy_input.read(cx).focus_handle.clone();
                    let subscriptions = vec![
                        cx.observe_global::<DsTheme>(|_: &mut Self, cx| cx.notify()),
                        cx.observe_window_activation(window, |this: &mut Self, win, cx| {
                            if !win.is_window_active() {
                                this.clear_active_block(win, cx);
                            }
                            cx.notify();
                        }),
                        cx.on_blur(&dummy_fh, window, |this: &mut Self, _win, cx| {
                            this.clear_active_block_state(cx);
                        }),
                    ];
                    let mut view = Self {
                        note_id,
                        is_encrypted,
                        title,
                        modified,
                        doc,
                        images,
                        pdfs,
                        pdf_cache,
                        blob_store,
                        fs_blobs,
                        passphrase,
                        wrote_temp_preview: false,
                        closed: Arc::new(AtomicBool::new(false)),
                        fallback_temp_paths: Arc::new(Mutex::new(Vec::new())),
                        dummy_input,
                        active_block_idx: None,
                        active_table_cell: None,
                        font_size,
                        font_family,
                        locale,
                        _subscriptions: subscriptions,
                    };
                    let initial_pdfs: Vec<ObjectId> = view
                        .pdfs
                        .iter()
                        .filter(|p| !view.pdf_cache.is_inline_collapsed(p.file_id.as_str()))
                        .map(|p| p.file_id.clone())
                        .collect();
                    for fid in initial_pdfs {
                        view.ensure_pdf_page(&fid, 0, cx);
                    }
                    view
                })
            },
        )
        .detach_and_log_err(cx);
    }

    fn clear_active_block_state(&mut self, cx: &mut Context<Self>) -> bool {
        let had_active =
            self.active_block_idx.take().is_some() || self.active_table_cell.take().is_some();
        let input_changed = self.dummy_input.update(cx, |inp, cx| {
            inp.stop_selecting();
            inp.pending_click_pos = None;
            inp.last_bounds = None;
            let sel_changed = !inp.selected_range.is_empty() || inp.selection_reversed;
            if sel_changed {
                let cur = inp.cursor_offset();
                inp.selected_range = cur..cur;
                inp.selection_reversed = false;
                cx.notify();
            }
            sel_changed
        });
        if had_active || input_changed {
            cx.notify();
            true
        } else {
            false
        }
    }

    fn ensure_pdf_page(&mut self, file_id: &ObjectId, page_index: u32, cx: &mut Context<Self>) {
        let width_bucket = quantize_pdf_width(960);
        let key = PdfPageCacheKey {
            file_id: file_id.as_str().to_owned(),
            page_index,
            width_bucket,
        };
        if self.pdf_cache.get_page(&key).is_some() || self.pdf_cache.is_key_in_flight(&key) {
            return;
        }
        if !self.pdfs.iter().any(|p| &p.file_id == file_id) {
            return;
        }
        let Some(generation) = self.pdf_cache.begin_render(key.clone()) else {
            return;
        };
        let blobs = self.blob_store.clone();
        let passphrase = self.passphrase.clone();
        let fid_owned = file_id.clone();
        let fid_bg = file_id.clone();
        let bg = cx.background_executor().spawn(async move {
            let Some(bytes) = read_popout_pdf_plain_bytes(
                blobs.as_ref(),
                &fid_bg,
                passphrase.as_deref().map(String::as_str),
            ) else {
                return Err(PdfRenderError::InvalidPdf(
                    "attachment blob missing or unavailable offline".to_owned(),
                ));
            };
            render_pdf_page(&bytes, page_index, width_bucket, None)
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |win, cx| {
                if !win.pdf_cache.finish_render(&key, generation) {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(rendered) => {
                        let byte_len = rendered.png_bytes.len();
                        let image = Arc::new(Image::from_bytes(ImageFormat::Png, rendered.png_bytes));
                        win.pdf_cache.insert_page(
                            key,
                            PdfCachedPage {
                                image,
                                pixel_size: rendered.pixel_size,
                                page_pts: rendered.page_pts,
                                page_count: rendered.page_count,
                                byte_len,
                            },
                        );
                    }
                    Err(err) => {
                        win.pdf_cache
                            .doc_errors
                            .insert(fid_owned.as_str().to_owned(), err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pdf_preview_state(&self, pdf: &PopoutPdfDoc) -> PdfInlinePreviewState {
        let fid = pdf.file_id.as_str();
        let current_page = self.pdf_cache.page_for_inline(fid);
        let cached = self
            .pdf_cache
            .get_any_width_page(fid, current_page, quantize_pdf_width(960));
        let page_count = cached
            .as_ref()
            .map(|c| c.page_count)
            .or_else(|| self.pdf_cache.doc_page_counts.get(fid).copied());
        let doc_err = self.pdf_cache.doc_errors.get(fid);
        let (password_required, error) = popout_pdf_error_state(doc_err, self.locale);
        PdfInlinePreviewState {
            file_id: pdf.file_id.clone(),
            filename: pdf.filename.clone(),
            file_size: pdf.file_size,
            current_page,
            page_count,
            collapsed: self.pdf_cache.is_inline_collapsed(fid),
            loading: self.pdf_cache.is_page_in_flight(fid, current_page),
            password_required,
            error,
            page_image: cached.as_ref().map(|c| c.image.clone()),
            pixel_size: cached.as_ref().map(|c| c.pixel_size),
        }
    }

    fn clear_active_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.dummy_input.read(cx).focus_handle.is_focused(window);
        if had_focus {
            window.blur(cx);
        }
        if !self.clear_active_block_state(cx) && had_focus {
            cx.notify();
        }
    }
}

impl Render for NotePopoutWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = DsTheme::shared(cx.global::<DsTheme>().mode);
        let theme = palette.as_ref();
        let locale = self.locale;
        let focused =
            window.is_window_active() && self.dummy_input.read(cx).focus_handle.is_focused(window);
        let mut col = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px_2()
                    .font(resolve_editor_font(theme.reading_family(None)))
                    .text_size(px(28.0))
                    .line_height(gpui::relative(1.4))
                    .font_weight(FontWeight::BOLD)
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .px_2()
                    .mb_2()
                    .pb_3()
                    .border_b_1()
                    .border_color(theme.divider)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child(format!("{} {}", locale.pick("Modified", "修改于"), format_epoch(self.modified))),
                    )
                    .child(
                        div()
                            .id("popout-copy-plain")
                            .px_2p5()
                            .py_1()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(theme.control_bg)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .hover(|s| s.bg(theme.control_hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let clean = strip_formatting_to_plain_text(&this.doc.plain_text());
                                if !clean.is_empty() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(clean));
                                }
                            }))
                            .child(locale.pick("Copy plain text", "复制纯文本")),
                    ),
            );

        let pdf_cb = PdfInlineCallbacks::<Self> {
            on_open_pdf: Rc::new(|this, (fid, fname, _), cx| {
                if !this.pdfs.iter().any(|p| p.file_id == fid) {
                    return;
                }
                if this.pdf_cache.is_inline_collapsed(fid.as_str()) {
                    this.pdf_cache.toggle_inline_collapsed(fid.as_str());
                    let p = this.pdf_cache.page_for_inline(fid.as_str());
                    this.ensure_pdf_page(&fid, p, cx);
                    cx.notify();
                } else {
                    if crate::views::shell_handlers::is_blocked_executable_filename(&fname) {
                        return;
                    }
                    if this.is_encrypted && this.fs_blobs.is_none() {
                        return;
                    }
                    let blobs = this.blob_store.clone();
                    let fs_blobs = this.fs_blobs.clone();
                    let passphrase = this.passphrase.clone();
                    let closed = this.closed.clone();
                    let fallback_paths = this.fallback_temp_paths.clone();
                    let is_encrypted = this.is_encrypted;
                    this.wrote_temp_preview = true;
                    cx.background_executor()
                        .spawn(async move {
                            if closed.load(Ordering::Acquire) {
                                return;
                            }
                            if let Some(bytes) = read_popout_pdf_plain_bytes(
                                blobs.as_ref(),
                                &fid,
                                passphrase.as_deref().map(String::as_str),
                            ) && !closed.load(Ordering::Acquire)
                                && let Some((path, is_fallback)) = write_popout_temp_preview_safe(
                                    fs_blobs.as_deref(),
                                    is_encrypted,
                                    &fid,
                                    &fname,
                                    &bytes,
                                )
                            {
                                if closed.load(Ordering::Acquire) {
                                    if is_fallback {
                                        let _ = std::fs::remove_file(&path);
                                    } else if let Some(store) = fs_blobs.as_deref() {
                                        let _ = store.cleanup_temp_previews();
                                    }
                                    return;
                                }
                                if is_fallback && let Ok(mut list) = fallback_paths.lock() {
                                    list.push(path.clone());
                                }
                                let _ = open::that(&path);
                            }
                        })
                        .detach();
                }
            }),
            on_inline_page: Rc::new(|this, (fid, page), cx| {
                let target = this
                    .pdf_cache
                    .doc_page_counts
                    .get(fid.as_str())
                    .copied()
                    .filter(|&n| n > 0)
                    .map_or(page, |n| page.min(n - 1));
                this.pdf_cache.set_inline_page(fid.as_str(), target);
                this.ensure_pdf_page(&fid, target, cx);
                cx.notify();
            }),
            on_inline_toggle: Rc::new(|this, fid, cx| {
                let collapsed = this.pdf_cache.toggle_inline_collapsed(fid.as_str());
                if !collapsed {
                    let p = this.pdf_cache.page_for_inline(fid.as_str());
                    this.ensure_pdf_page(&fid, p, cx);
                }
                cx.notify();
            }),
            on_inline_retry: Rc::new(|this, fid, cx| {
                this.pdf_cache.doc_errors.remove(fid.as_str());
                let p = this.pdf_cache.page_for_inline(fid.as_str());
                this.ensure_pdf_page(&fid, p, cx);
                cx.notify();
            }),
            on_save_attachment: Rc::new(|this, fid, fname, cx| {
                if !this.pdfs.iter().any(|p| p.file_id == fid) {
                    return;
                }
                let blobs = this.blob_store.clone();
                let passphrase = this.passphrase.clone();
                let rx = cx.prompt_for_new_path(&std::env::temp_dir(), Some(&fname));
                cx.spawn(async move |_, cx| {
                    if let Ok(Ok(Some(dest))) = rx.await {
                        cx.background_executor()
                            .spawn(async move {
                                let Some(bytes) = read_popout_pdf_plain_bytes(
                                    blobs.as_ref(),
                                    &fid,
                                    passphrase.as_deref().map(String::as_str),
                                ) else {
                                    tracing::warn!(file_id = %fid, "popout save attachment: blob unavailable");
                                    return;
                                };
                                if let Err(err) = std::fs::write(&dest, bytes.as_slice()) {
                                    tracing::warn!(path = %dest.display(), error = %err, "popout save attachment failed");
                                }
                            })
                            .await;
                    }
                })
                .detach();
            }),
            on_open_external: Rc::new(|this, fid, fname, cx| {
                if crate::views::shell_handlers::is_blocked_executable_filename(&fname) {
                    return;
                }
                if !this.pdfs.iter().any(|p| p.file_id == fid) {
                    return;
                }
                if this.is_encrypted && this.fs_blobs.is_none() {
                    return;
                }
                let blobs = this.blob_store.clone();
                let fs_blobs = this.fs_blobs.clone();
                let passphrase = this.passphrase.clone();
                let closed = this.closed.clone();
                let fallback_paths = this.fallback_temp_paths.clone();
                let is_encrypted = this.is_encrypted;
                this.wrote_temp_preview = true;
                cx.background_executor()
                    .spawn(async move {
                        if closed.load(Ordering::Acquire) {
                            return;
                        }
                        if let Some(bytes) = read_popout_pdf_plain_bytes(
                            blobs.as_ref(),
                            &fid,
                            passphrase.as_deref().map(String::as_str),
                        ) && !closed.load(Ordering::Acquire)
                            && let Some((path, is_fallback)) = write_popout_temp_preview_safe(
                                fs_blobs.as_deref(),
                                is_encrypted,
                                &fid,
                                &fname,
                                &bytes,
                            )
                        {
                            if closed.load(Ordering::Acquire) {
                                if is_fallback {
                                    let _ = std::fs::remove_file(&path);
                                } else if let Some(store) = fs_blobs.as_deref() {
                                    let _ = store.cleanup_temp_previews();
                                }
                                return;
                            }
                            if is_fallback && let Ok(mut list) = fallback_paths.lock() {
                                list.push(path.clone());
                            }
                            let _ = open::that(&path);
                        }
                    })
                    .detach();
                cx.notify();
            }),
        };

        for (idx, block) in self.doc.blocks.iter().enumerate() {
            let img = match block.as_ref() {
                RichBlock::InlineImage { ref_id, .. } => {
                    self.images.get(ref_id).cloned().flatten()
                }
                _ => None,
            };
            let pdf_preview = match block.as_ref() {
                RichBlock::InlinePdf { pdf_ref, .. } => self
                    .pdfs
                    .iter()
                    .find(|p| p.matches_ref(pdf_ref))
                    .map(|p| self.pdf_preview_state(p)),
                _ => None,
            };
            col = col.child(render_rich_block(
                idx,
                block.as_ref(),
                focused && self.active_block_idx == Some(idx),
                RichBlockStyle {
                    base_font_size: f32::from(self.font_size),
                    base_font_family: self.font_family.as_deref(),
                    highlight_match: false,
                    editable: false,
                    locale,
                    image_loading: false,
                    max_image_width: 720.0,
                    find_query: None,
                    is_active_find_block: false,
                    active_find_cell: None,
                    multi_selected: false,
                    focus_dimmed: false,
                    show_gutter: false,
                },
                self.active_table_cell.filter(|_| self.active_block_idx == Some(idx)),
                &self.dummy_input,
                img,
                pdf_preview.as_ref(),
                theme,
                cx,
                |this, i, cell, ev, w, cx| {
                    let Some(blk) = this.doc.block(i) else {
                        return;
                    };
                    this.active_block_idx = Some(i);
                    this.active_table_cell = cell;
                    this.dummy_input.update(cx, |inp, cx| {
                        load_block_input(inp, blk, cell, f32::from(this.font_size), this.font_family.clone(), cx);
                        inp.set_pending_click(ev.position);
                    });
                    let fh = this.dummy_input.read(cx).focus_handle.clone();
                    fh.focus(w, cx);
                    cx.notify();
                },
                |_, _, _, _| {},
                |_, _, _, _, _| {},
                |_, _, _| {},
                |_, _, _, _| {},
                Some(&pdf_cb),
                |_, url, _| {
                    if let Some(safe) = crate::rich_html_write::normalize_external_url(&url) {
                        let _ = open::that(&safe);
                    }
                },
                |this, target, lnk, _, _, cx| {
                    let out = lnk.unwrap_or_else(|| match target {
                        EditorCtxTarget::Block(i) => {
                            this.doc.block(i).map(RichBlock::plain_text).unwrap_or_default()
                        }
                        EditorCtxTarget::TableCell(i, r, c) => this
                            .doc
                            .block(i)
                            .and_then(|b| match b {
                                RichBlock::Table { rows, .. } => {
                                    rows.get(r).and_then(|row| row.get(c)).cloned()
                                }
                                _ => None,
                            })
                            .unwrap_or_default(),
                        EditorCtxTarget::Text(t) => t,
                    });
                    if !out.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(out));
                    }
                },
                |_, txt, cx| {
                    if !txt.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(txt));
                    }
                },
                |_, _, _, _| {},
            ));
        }
        for (pi, pdf) in self.pdfs.iter().enumerate() {
            let already_inline = self.doc.blocks.iter().any(|b| match b.as_ref() {
                RichBlock::InlinePdf { pdf_ref, .. } => pdf.matches_ref(pdf_ref),
                _ => false,
            });
            if !already_inline {
                let preview = self.pdf_preview_state(pdf);
                col = col.child(render_inline_pdf_card(
                    20_000 + pi,
                    &preview,
                    720.0,
                    locale,
                    theme,
                    cx,
                    &pdf_cb,
                ));
            }
        }
        div()
            .id("popout-scroll")
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .font(ui_font())
            .bg(theme.editor_bg)
            .text_color(theme.text)
            .p_6()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, w, cx| this.clear_active_block(w, cx)),
            )
            .child(centered_editor_row(theme.reading_width(self.font_size), col))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PopoutTracker, collect_popout_image_keys, is_popout_external_url_allowed,
        popout_pdf_error_state,
    };
    use crate::rich_model::{RichBlock, RichDocument};
    use ds_types::id::ObjectId;
    use ds_types::models::{Attachment, Note, OwnerInfo, PermissionLevel};
    use std::collections::BTreeMap;

    fn sample_note(attachments: BTreeMap<String, Attachment>) -> Note {
        Note {
            object_id: ObjectId::from("n1"),
            remote_object_id: None,
            parent_id: ObjectId::from("nb1"),
            title: "Test".into(),
            brief: String::new(),
            content: String::new(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo { uid: 1, display_name: "u".into() },
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".into(),
            mtime: 1,
            ctime: 1,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec![],
            attachments,
        }
    }

    #[test]
    fn allows_safe_external_urls_and_collects_explicit_ref_ids() {
        assert!(is_popout_external_url_allowed("https://example.com"));
        assert!(is_popout_external_url_allowed("http://192.168.1.10:5000"));
        assert!(is_popout_external_url_allowed("mailto:user@example.com"));

        let mut atts = BTreeMap::new();
        atts.insert(
            "f1".into(),
            Attachment {
                file_id: ObjectId::from("f1"),
                remote_file_id: None,
                parent_id: ObjectId::from("n1"),
                md5: String::new(),
                path: String::new(),
                filename: "a.png".into(),
                size: 10,
                width: 10,
                height: 10,
                mime_type: "image/png".into(),
                ctime: 1,
                ref_id: Some("ref_a".into()),
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
        let note = sample_note(atts);
        let doc = RichDocument {
            blocks: vec![std::sync::Arc::new(RichBlock::InlineImage {
                ref_id: "ref_a".into(),
                alt: "a".into(),
                width_px: None,
            })],
        };
        assert_eq!(collect_popout_image_keys(&note, &doc), vec!["ref_a".to_owned()]);
    }

    #[test]
    fn rejects_unsafe_and_internal_urls_for_popout_external_open() {
        assert!(!is_popout_external_url_allowed("file:///etc/passwd"));
        assert!(!is_popout_external_url_allowed("javascript:alert(1)"));
        assert!(!is_popout_external_url_allowed("notestation://local/self/n1"));
        assert!(!is_popout_external_url_allowed(r"\\evil\share\payload.exe"));
        assert!(!is_popout_external_url_allowed("ms-msdt:/id"));
    }

    #[test]
    fn popout_maps_password_pdf_to_actionable_error_instead_of_dead_unlock_card() {
        // The popout has no password input: it must not advertise a clickable unlock card.
        let (password_required, err) = popout_pdf_error_state(
            Some(&crate::pdf_render::PdfRenderError::PasswordRequired),
            crate::i18n_ui::UiLocale::ZhCn,
        );
        assert!(!password_required);
        let msg = err.expect("password PDF must surface an explanatory error");
        assert!(msg.contains("主窗口"), "unexpected message: {msg}");
        assert!(msg.contains("全屏阅读器"), "unexpected message: {msg}");

        let (password_required, err) = popout_pdf_error_state(
            Some(&crate::pdf_render::PdfRenderError::InvalidPassword),
            crate::i18n_ui::UiLocale::En,
        );
        assert!(!password_required);
        let en = err.unwrap();
        assert!(en.contains("main window reader"));
        assert!(en.contains("externally"));

        let (password_required, err) = popout_pdf_error_state(None, crate::i18n_ui::UiLocale::ZhCn);
        assert!(!password_required);
        assert!(err.is_none());
    }

    #[test]
    fn collects_inline_image_keys_and_attachment_id_fallbacks() {
        let mut atts = BTreeMap::new();
        atts.insert(
            "f1".into(),
            Attachment {
                file_id: ObjectId::from("f1"),
                remote_file_id: Some(ObjectId::from("rf1")),
                parent_id: ObjectId::from("n1"),
                md5: String::new(),
                path: String::new(),
                filename: "a.png".into(),
                size: 10,
                width: 10,
                height: 10,
                mime_type: "image/png".into(),
                ctime: 1,
                ref_id: None,
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
        atts.insert(
            "f2".into(),
            Attachment {
                file_id: ObjectId::from("f2"),
                remote_file_id: None,
                parent_id: ObjectId::from("n1"),
                md5: String::new(),
                path: String::new(),
                filename: "b.png".into(),
                size: 10,
                width: 10,
                height: 10,
                mime_type: "image/png".into(),
                ctime: 1,
                ref_id: None,
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
        let note = sample_note(atts);
        let doc = RichDocument {
            blocks: vec![std::sync::Arc::new(RichBlock::InlineImage {
                ref_id: "doc_img_1".into(),
                alt: "a".into(),
                width_px: None,
            })],
        };
        let keys = collect_popout_image_keys(&note, &doc);
        assert!(keys.contains(&"doc_img_1".to_owned()));
        assert!(keys.contains(&"rf1".to_owned()));
        assert!(keys.contains(&"f2".to_owned()));
        assert!(!keys.contains(&"f1".to_owned()));
    }

    #[test]
    fn popout_tracker_closes_matching_note_encrypted_only_and_all() {
        let mut tracker = PopoutTracker::default();
        tracker.register("n_enc_1".into(), true, 1usize);
        tracker.register("n_enc_2".into(), true, 2usize);
        tracker.register("n_plain".into(), false, 3usize);
        tracker.register("n_enc_1".into(), true, 4usize);

        assert_eq!(tracker.take_for_note("n_enc_1"), vec![1, 4]);
        assert_eq!(tracker.take_for_note("missing"), Vec::<usize>::new());
        assert_eq!(tracker.take_encrypted(), vec![2]);
        assert_eq!(tracker.take_all(), vec![3]);
        assert!(tracker.take_all().is_empty());
    }
}
