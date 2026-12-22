//! Bounded LRU cache and per-note preview state for rendered PDF pages.

use crate::pdf_render::PdfRenderError;
use ds_types::id::ObjectId;
use ds_types::models::Note;
use gpui::Image;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use zeroize::Zeroizing;

/// Maximum cached page bitmaps across all notes.
pub const MAX_CACHED_PDF_PAGES: usize = 24;
/// Maximum total cached PNG payload bytes (48 MiB).
pub const MAX_CACHED_PDF_BYTES: usize = 48 * 1024 * 1024;
/// Maximum total decoded RGBA bitmap bytes (192 MiB) across all cached pages.
pub const MAX_CACHED_PDF_DECODED_BYTES: usize = 192 * 1024 * 1024;

fn page_decoded_bytes(page: &PdfCachedPage) -> usize {
    (page.pixel_size.0 as usize)
        .saturating_mul(page.pixel_size.1 as usize)
        .saturating_mul(4)
}

/// Cache key identifying a single rendered PDF page at a discrete width bucket.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PdfPageCacheKey {
    pub file_id: String,
    pub page_index: u32,
    pub width_bucket: u32,
}

/// Cached GPUI image handle and page geometry returned from [`PdfPreviewCache`].
#[derive(Debug, Clone)]
pub struct PdfCachedPage {
    pub image: Arc<Image>,
    pub pixel_size: (u32, u32),
    pub page_pts: (f32, f32),
    pub page_count: u32,
    pub byte_len: usize,
}

/// UI snapshot describing an inline PDF card inside the editor or popout window.
#[derive(Debug, Clone)]
pub struct PdfInlinePreviewState {
    pub file_id: ObjectId,
    pub filename: String,
    pub file_size: u64,
    pub current_page: u32,
    pub page_count: Option<u32>,
    pub collapsed: bool,
    pub loading: bool,
    pub password_required: bool,
    pub error: Option<String>,
    pub page_image: Option<Arc<Image>>,
    pub pixel_size: Option<(u32, u32)>,
}

/// Bounded LRU page cache and transient preview UI state owned by the shell.
#[derive(Default)]
pub struct PdfPreviewCache {
    pages: HashMap<PdfPageCacheKey, PdfCachedPage>,
    order: VecDeque<PdfPageCacheKey>,
    total_bytes: usize,
    total_decoded_bytes: usize,
    in_flight: HashMap<PdfPageCacheKey, (u64, u64)>,
    pub doc_page_counts: HashMap<String, u32>,
    pub doc_errors: HashMap<String, PdfRenderError>,
    pub inline_pages: HashMap<String, u32>,
    pub inline_collapsed: HashSet<String>,
    pub auto_collapsed_initialized: HashSet<String>,
    pub passwords: HashMap<String, Zeroizing<String>>,
    pub fetching_remote_blobs: HashSet<ObjectId>,
    active_note_id: Option<ObjectId>,
    max_pages: Option<usize>,
    max_bytes: Option<usize>,
    /// Bumped by [`PdfPreviewCache::clear_all`] so stale in-flight renders are dropped.
    clear_epoch: u64,
    /// Per-file eviction counters so a render started before `evict_file`/`evict_note` cannot
    /// repopulate decrypted pages after a lock or account unlink.
    file_epochs: HashMap<String, u64>,
}

impl PdfPreviewCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_limits(max_pages: usize, max_bytes: usize) -> Self {
        Self {
            max_pages: Some(max_pages),
            max_bytes: Some(max_bytes),
            ..Self::default()
        }
    }

    fn cap_pages(&self) -> usize {
        self.max_pages.unwrap_or(MAX_CACHED_PDF_PAGES)
    }

    fn cap_bytes(&self) -> usize {
        self.max_bytes.unwrap_or(MAX_CACHED_PDF_BYTES)
    }

    fn touch(&mut self, key: &PdfPageCacheKey) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.clone());
    }

    /// Returns an exact width-bucket cached page if present and updates LRU recency.
    pub fn get_page(&mut self, key: &PdfPageCacheKey) -> Option<PdfCachedPage> {
        let entry = self.pages.get(key).cloned()?;
        self.touch(key);
        Some(entry)
    }

    /// Returns the best available cached page at any width bucket without mutating LRU order.
    /// Avoids flashing blank while a sharper zoom render is still in flight.
    #[must_use]
    pub fn get_any_width_page(
        &self,
        file_id: &str,
        page_index: u32,
        preferred_width: u32,
    ) -> Option<PdfCachedPage> {
        let exact = PdfPageCacheKey {
            file_id: file_id.to_owned(),
            page_index,
            width_bucket: preferred_width,
        };
        if let Some(hit) = self.pages.get(&exact) {
            return Some(hit.clone());
        }
        self.pages
            .iter()
            .filter(|(k, _)| k.file_id == file_id && k.page_index == page_index)
            .max_by_key(|(k, _)| k.width_bucket)
            .map(|(_, v)| v.clone())
    }

    /// Inserts a rendered page into the LRU cache and evicts oldest entries beyond limits.
    pub fn insert_page(&mut self, key: PdfPageCacheKey, page: PdfCachedPage) {
        self.doc_page_counts
            .insert(key.file_id.clone(), page.page_count);
        self.doc_errors.remove(&key.file_id);
        let new_decoded = page_decoded_bytes(&page);
        if let Some(old) = self.pages.insert(key.clone(), page.clone()) {
            self.total_bytes = self.total_bytes.saturating_sub(old.byte_len);
            self.total_decoded_bytes = self
                .total_decoded_bytes
                .saturating_sub(page_decoded_bytes(&old));
        }
        self.total_bytes = self.total_bytes.saturating_add(page.byte_len);
        self.total_decoded_bytes = self.total_decoded_bytes.saturating_add(new_decoded);
        self.touch(&key);
        let max_p = self.cap_pages().max(1);
        let max_b = self.cap_bytes();
        let max_decoded = if self.max_bytes.is_some() {
            usize::MAX
        } else {
            MAX_CACHED_PDF_DECODED_BYTES
        };
        while self.pages.len() > max_p
            || ((self.total_bytes > max_b || self.total_decoded_bytes > max_decoded)
                && self.pages.len() > 1)
        {
            let Some(evict_key) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.pages.remove(&evict_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.byte_len);
                self.total_decoded_bytes = self
                    .total_decoded_bytes
                    .saturating_sub(page_decoded_bytes(&removed));
            }
        }
    }

    /// Captures the generation token for `file_id`; pass it back to
    /// [`PdfPreviewCache::is_generation_current`] when an async render completes.
    #[must_use]
    pub fn render_generation(&self, file_id: &str) -> (u64, u64) {
        (
            self.clear_epoch,
            self.file_epochs.get(file_id).copied().unwrap_or(0),
        )
    }

    /// Returns `true` when no `evict_file`/`evict_note`/`clear_all` happened since `generation`
    /// was captured for `file_id`.
    #[must_use]
    pub fn is_generation_current(&self, file_id: &str, generation: (u64, u64)) -> bool {
        self.render_generation(file_id) == generation
    }

    /// Returns `true` if `key` currently has an in-flight render task.
    #[must_use]
    pub fn is_key_in_flight(&self, key: &PdfPageCacheKey) -> bool {
        self.in_flight.contains_key(key)
    }

    /// Marks `key` as in flight at its current generation and returns that generation,
    /// or `None` if an identical key render is already active.
    pub fn begin_render(&mut self, key: PdfPageCacheKey) -> Option<(u64, u64)> {
        if self.in_flight.contains_key(&key) {
            return None;
        }
        let generation = self.render_generation(&key.file_id);
        self.in_flight.insert(key, generation);
        Some(generation)
    }

    /// Marks a render finished for `(key, generation)`.
    ///
    /// Removes the `in_flight` entry only if it still belongs to `generation`, and returns `true`
    /// only when the file generation has not been invalidated by eviction or `clear_all`.
    pub fn finish_render(&mut self, key: &PdfPageCacheKey, generation: (u64, u64)) -> bool {
        if self.in_flight.get(key).copied() == Some(generation) {
            self.in_flight.remove(key);
        }
        self.is_generation_current(&key.file_id, generation)
    }

    /// Returns `true` if any render job for `file_id` and `page_index` is currently running.
    #[must_use]
    pub fn is_page_in_flight(&self, file_id: &str, page_index: u32) -> bool {
        self.in_flight
            .keys()
            .any(|k| k.file_id == file_id && k.page_index == page_index)
    }

    /// Removes all cached pages, errors, page counts, and passwords for `file_id`.
    pub fn evict_file(&mut self, file_id: &str) {
        let next = self
            .file_epochs
            .get(file_id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.file_epochs.insert(file_id.to_owned(), next);
        let keys: Vec<PdfPageCacheKey> = self
            .pages
            .keys()
            .filter(|k| k.file_id == file_id)
            .cloned()
            .collect();
        for k in keys {
            if let Some(removed) = self.pages.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.byte_len);
                self.total_decoded_bytes = self
                    .total_decoded_bytes
                    .saturating_sub(page_decoded_bytes(&removed));
            }
        }
        self.order.retain(|k| k.file_id != file_id);
        self.in_flight.retain(|k, _| k.file_id != file_id);
        self.doc_page_counts.remove(file_id);
        self.doc_errors.remove(file_id);
        self.inline_pages.remove(file_id);
        self.inline_collapsed.remove(file_id);
        self.auto_collapsed_initialized.remove(file_id);
        self.passwords.remove(file_id);
    }

    /// Evicts cached pages and passwords for every attachment belonging to `note`.
    pub fn evict_note(&mut self, note: &Note) {
        for att in note.attachments.values() {
            self.evict_file(att.file_id.as_str());
            self.fetching_remote_blobs.remove(&att.file_id);
        }
    }

    /// Clears note-local UI state (pages, collapsed flags, errors, passwords) only when switching notes.
    pub fn sync_active_note(&mut self, note_id: Option<&ObjectId>) {
        if self.active_note_id.as_ref() == note_id {
            return;
        }
        self.active_note_id = note_id.cloned();
        self.reset_note_ui_state();
    }

    /// Clears note-local UI state (pages, collapsed flags, errors, passwords) when switching notes,
    /// and evicts cached pages for any password-protected PDF so switching back requires unlocking.
    pub fn reset_note_ui_state(&mut self) {
        let protected_ids: Vec<String> = self.passwords.keys().cloned().collect();
        for fid in protected_ids {
            self.evict_file(&fid);
        }
        self.inline_pages.clear();
        self.inline_collapsed.clear();
        self.auto_collapsed_initialized.clear();
        self.passwords.clear();
        self.doc_errors.clear();
    }

    /// Purges all cached PDF pages, passwords, errors, and UI state from memory.
    pub fn clear_all(&mut self) {
        self.clear_epoch = self.clear_epoch.wrapping_add(1);
        self.file_epochs.clear();
        self.pages.clear();
        self.order.clear();
        self.total_bytes = 0;
        self.total_decoded_bytes = 0;
        self.in_flight.clear();
        self.doc_page_counts.clear();
        self.doc_errors.clear();
        self.inline_pages.clear();
        self.inline_collapsed.clear();
        self.auto_collapsed_initialized.clear();
        self.passwords.clear();
        self.fetching_remote_blobs.clear();
        self.active_note_id = None;
    }

    /// Returns the active 0-based page displayed inline for `file_id`.
    #[must_use]
    pub fn page_for_inline(&self, file_id: &str) -> u32 {
        self.inline_pages.get(file_id).copied().unwrap_or(0)
    }

    /// Sets the active 0-based page displayed inline for `file_id`.
    pub fn set_inline_page(&mut self, file_id: &str, page_index: u32) {
        self.inline_pages.insert(file_id.to_owned(), page_index);
    }

    /// Toggles collapse state for an inline PDF preview card and returns the new collapsed flag.
    pub fn toggle_inline_collapsed(&mut self, file_id: &str) -> bool {
        if self.inline_collapsed.remove(file_id) {
            false
        } else {
            self.inline_collapsed.insert(file_id.to_owned());
            true
        }
    }

    /// Returns `true` when the inline preview card for `file_id` is collapsed.
    #[must_use]
    pub fn is_inline_collapsed(&self, file_id: &str) -> bool {
        self.inline_collapsed.contains(file_id)
    }

    /// Returns cached total bytes across stored PNG payloads.
    #[cfg(test)]
    #[must_use]
    pub fn cached_bytes(&self) -> usize {
        self.total_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::ImageFormat;

    fn dummy_page(page_count: u32, byte_len: usize) -> PdfCachedPage {
        let img = Arc::new(Image::from_bytes(ImageFormat::Png, vec![0u8; 8]));
        PdfCachedPage {
            image: img,
            pixel_size: (640, 480),
            page_pts: (612.0, 792.0),
            page_count,
            byte_len,
        }
    }

    #[test]
    fn evicts_lru_by_count_and_byte_budget() {
        let mut cache = PdfPreviewCache::with_limits(2, 100);
        let k1 = PdfPageCacheKey {
            file_id: "f1".into(),
            page_index: 0,
            width_bucket: 640,
        };
        let k2 = PdfPageCacheKey {
            file_id: "f1".into(),
            page_index: 1,
            width_bucket: 640,
        };
        let k3 = PdfPageCacheKey {
            file_id: "f1".into(),
            page_index: 2,
            width_bucket: 640,
        };

        cache.insert_page(k1.clone(), dummy_page(3, 40));
        cache.insert_page(k2.clone(), dummy_page(3, 40));
        assert!(cache.get_page(&k1).is_some()); // k1 becomes most recent
        cache.insert_page(k3.clone(), dummy_page(3, 40));
        assert!(cache.get_page(&k1).is_some());
        assert!(cache.get_page(&k2).is_none());
        assert!(cache.get_page(&k3).is_some());
        assert_eq!(cache.cached_bytes(), 80);

        let k4 = PdfPageCacheKey {
            file_id: "f2".into(),
            page_index: 0,
            width_bucket: 1280,
        };
        cache.insert_page(k4.clone(), dummy_page(1, 90));
        assert_eq!(cache.cached_bytes(), 90);
        assert!(cache.get_page(&k4).is_some());
    }

    #[test]
    fn get_any_width_page_and_evict_file_work() {
        let mut cache = PdfPreviewCache::new();
        let k_lo = PdfPageCacheKey {
            file_id: "doc1".into(),
            page_index: 0,
            width_bucket: 640,
        };
        let k_hi = PdfPageCacheKey {
            file_id: "doc1".into(),
            page_index: 0,
            width_bucket: 1600,
        };
        cache.insert_page(k_lo.clone(), dummy_page(4, 100));
        cache.insert_page(k_hi.clone(), dummy_page(4, 200));

        let fallback = cache.get_any_width_page("doc1", 0, 1280).expect("fallback hit");
        assert_eq!(fallback.byte_len, 200);
        let exact = cache.get_any_width_page("doc1", 0, 640).expect("exact hit");
        assert_eq!(exact.byte_len, 100);

        cache.passwords.insert("doc1".into(), Zeroizing::new("pw".into()));
        cache.set_inline_page("doc1", 2);
        cache.toggle_inline_collapsed("doc1");
        cache.evict_file("doc1");

        assert!(cache.get_any_width_page("doc1", 0, 640).is_none());
        assert!(!cache.doc_page_counts.contains_key("doc1"));
        assert!(!cache.passwords.contains_key("doc1"));
        assert_eq!(cache.page_for_inline("doc1"), 0);
        assert!(!cache.is_inline_collapsed("doc1"));
        assert_eq!(cache.cached_bytes(), 0);
    }

    #[test]
    fn eviction_invalidates_inflight_render_generations() {
        let mut cache = PdfPreviewCache::new();
        let gen_a = cache.render_generation("doc_a");
        let gen_b = cache.render_generation("doc_b");
        assert!(cache.is_generation_current("doc_a", gen_a));

        // Evicting doc_a invalidates its in-flight render but leaves doc_b untouched.
        cache.evict_file("doc_a");
        assert!(!cache.is_generation_current("doc_a", gen_a));
        assert!(cache.is_generation_current("doc_b", gen_b));

        // A render started after eviction is valid until the next eviction.
        let gen_a2 = cache.render_generation("doc_a");
        assert_ne!(gen_a, gen_a2);
        assert!(cache.is_generation_current("doc_a", gen_a2));

        // `clear_all` (account unlink) invalidates every outstanding render.
        let gen_b2 = cache.render_generation("doc_b");
        cache.clear_all();
        assert!(!cache.is_generation_current("doc_a", gen_a2));
        assert!(!cache.is_generation_current("doc_b", gen_b2));
    }

    #[test]
    fn stale_finish_render_preserves_newer_inflight_and_reset_evicts_protected_docs() {
        let mut cache = PdfPreviewCache::new();
        let key = PdfPageCacheKey {
            file_id: "pw_doc".into(),
            page_index: 0,
            width_bucket: 960,
        };
        let gen1 = cache.begin_render(key.clone()).expect("first begin");
        assert!(cache.begin_render(key.clone()).is_none());

        cache.insert_page(key.clone(), dummy_page(2, 64));
        cache.passwords.insert("pw_doc".into(), Zeroizing::new("secret".into()));
        let plain_key = PdfPageCacheKey {
            file_id: "plain_doc".into(),
            page_index: 0,
            width_bucket: 960,
        };
        cache.insert_page(plain_key.clone(), dummy_page(1, 32));

        // Resetting note UI state evicts password-protected pages and bumps generation while
        // keeping unprotected pages cached.
        cache.reset_note_ui_state();
        assert!(cache.get_page(&key).is_none());
        assert!(cache.get_page(&plain_key).is_some());

        // Start a newer render after reset; stale gen1 completion must not remove gen2 in_flight.
        let gen2 = cache.begin_render(key.clone()).expect("second begin");
        assert_ne!(gen1, gen2);
        assert!(!cache.finish_render(&key, gen1));
        assert!(cache.is_key_in_flight(&key));
        assert!(cache.finish_render(&key, gen2));
        assert!(!cache.is_key_in_flight(&key));
    }
}
