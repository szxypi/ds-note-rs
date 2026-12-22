//! Navigation, list filtering, UI geometry persistence, and image handle caching for [`AppState`].

use crate::note_list_cache::{CardGridSnapshot, CachedNoteListItem, NoteListSnippetPool};
use crate::sidebar_tree::{SidebarRow, SidebarTreeInput};
use crate::state::{AppState, NoteListMode, SidebarNav};
use ds_storage::{NoteListScope, SqliteNoteStore};
use ds_types::id::ObjectId;
use ds_types::models::{Note, NoteSortBy, NoteSummary, SearchQuery, SortDirection};
use gpui::{Image, ImageFormat};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Maximum entries retained in `image_cache` and `image_dims_cache`.
pub(crate) const IMAGE_CACHE_MAX_ENTRIES: usize = 128;
/// Maximum byte budget retained in `image_cache`.
pub(crate) const IMAGE_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;
/// Maximum entries retained in `version_cache` and `share_cache`.
pub(crate) const AUX_CACHE_MAX_ENTRIES: usize = 64;

/// Cached GPUI image handle paired with optional `(width, height)` pixel dimensions.
pub type CachedImageEntry = (Arc<Image>, Option<(u32, u32)>);

/// Zero-alloc ASCII-fast case-insensitive string comparator for note title sorting.
#[must_use]
pub(crate) fn cmp_str_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let min_len = ab.len().min(bb.len());
    let mut i = 0;
    while i < min_len {
        let ca = ab[i];
        let cb = bb[i];
        if ca >= 0x80 || cb >= 0x80 {
            return a[i..]
                .chars()
                .flat_map(char::to_lowercase)
                .cmp(b[i..].chars().flat_map(char::to_lowercase));
        }
        let la = ca.to_ascii_lowercase();
        let lb = cb.to_ascii_lowercase();
        if la != lb {
            return la.cmp(&lb);
        }
        i += 1;
    }
    ab.len().cmp(&bb.len())
}

/// Shared summary ordering matching `ds-storage::sqlite_search::order_clause`.
#[must_use]
pub(crate) fn compare_note_summaries(
    a: &NoteSummary,
    b: &NoteSummary,
    sort_by: NoteSortBy,
    sort_dir: SortDirection,
) -> std::cmp::Ordering {
    let ord = match sort_by {
        NoteSortBy::Title => cmp_str_case_insensitive(&a.title, &b.title),
        NoteSortBy::Ctime => a.ctime.cmp(&b.ctime),
        NoteSortBy::Mtime => a.mtime.cmp(&b.mtime),
    };
    match sort_dir {
        SortDirection::Asc => ord,
        SortDirection::Desc => ord.reverse(),
    }
}

/// Owned snapshot executed on a background thread to load note summaries from SQLite.
#[doc(hidden)]
pub struct AsyncNoteListRequest {
    sqlite: Arc<SqliteNoteStore>,
    nav: SidebarNav,
    sort_by: NoteSortBy,
    sort_dir: SortDirection,
    include_subtags: bool,
    search_query: SearchQuery,
    has_adv_filters: bool,
    owner_name: String,
    notebooks_meta: Vec<(ObjectId, Option<String>, String)>,
    smart_queries: Vec<(ObjectId, String)>,
    fav_note_ids: HashSet<String>,
}

/// Executes [`AsyncNoteListRequest`] against SQLite without touching GPUI state.
#[doc(hidden)]
#[must_use]
pub fn load_note_list_for_sqlite(req: &AsyncNoteListRequest) -> Vec<NoteSummary> {
    let (mut list, already_sorted) = if matches!(req.nav, SidebarNav::SmartNotebook(_)) {
        let mut smart_list = Vec::new();
        if let SidebarNav::SmartNotebook(smart_id) = &req.nav {
            if let Ok(res) = req.sqlite.evaluate_smart_notebook(smart_id) {
                smart_list = res;
            } else if let Some((_, query_json)) =
                req.smart_queries.iter().find(|(id, _)| id == smart_id)
                && let Ok(parsed) = serde_json::from_str::<SearchQuery>(query_json)
            {
                smart_list = ds_types::traits::NoteStore::search_notes(&*req.sqlite, &parsed)
                    .unwrap_or_default();
            }
        }
        if req.has_adv_filters {
            let mut search_hits =
                ds_types::traits::NoteStore::search_notes(&*req.sqlite, &req.search_query)
                    .unwrap_or_default();
            let allowed: HashSet<ObjectId> =
                smart_list.into_iter().map(|n| n.object_id).collect();
            search_hits.retain(|n| allowed.contains(&n.object_id));
            smart_list = search_hits;
        }
        (
            smart_list,
            req.sort_by == NoteSortBy::Mtime && req.sort_dir == SortDirection::Desc,
        )
    } else if req.has_adv_filters {
        let mut eff = req.search_query.clone();
        let store: &dyn ds_types::traits::NoteStore = &*req.sqlite;
        let hits = match &req.nav {
            SidebarNav::AllNotes => store.search_notes(&eff).unwrap_or_default(),
            SidebarNav::RecycleBin => {
                if eff.recycle == Some(false) {
                    Vec::new()
                } else {
                    eff.recycle = Some(true);
                    store.search_notes(&eff).unwrap_or_default()
                }
            }
            SidebarNav::Notebook(nb_id) | SidebarNav::ArchiveNotebook(nb_id) => {
                let conflict = eff
                    .notebook_id
                    .as_ref()
                    .is_some_and(|existing| existing != nb_id)
                    || (!eff.notebook_ids.is_empty()
                        && !eff.notebook_ids.iter().any(|id| id == nb_id));
                if conflict {
                    Vec::new()
                } else {
                    eff.notebook_id = Some(nb_id.clone());
                    eff.notebook_ids.clear();
                    if matches!(req.nav, SidebarNav::ArchiveNotebook(_))
                        && eff.archive_filter != Some(false)
                    {
                        eff.include_archive = true;
                    }
                    store.search_notes(&eff).unwrap_or_default()
                }
            }
            SidebarNav::Stack(stack_name) => {
                let nb_ids: HashSet<ObjectId> = req
                    .notebooks_meta
                    .iter()
                    .filter(|(_, stack, _)| stack.as_deref() == Some(stack_name.as_str()))
                    .map(|(id, _, _)| id.clone())
                    .collect();
                AppState::search_scoped_notebooks(store, &mut eff, &nb_ids)
            }
            SidebarNav::JoinedOwner(owner) => {
                let nb_ids: HashSet<ObjectId> = req
                    .notebooks_meta
                    .iter()
                    .filter(|(_, _, owner_name)| owner_name == owner)
                    .map(|(id, _, _)| id.clone())
                    .collect();
                AppState::search_scoped_notebooks(store, &mut eff, &nb_ids)
            }
            SidebarNav::Tag(tag) => {
                if eff.tags.is_empty() {
                    eff.tags.push(tag.clone());
                    eff.include_subtags = req.include_subtags;
                    eff.intersect_tags = true;
                    store.search_notes(&eff).unwrap_or_default()
                } else {
                    let mut res = store.search_notes(&eff).unwrap_or_default();
                    let prefix = format!("{tag}/");
                    res.retain(|n| {
                        n.tags.iter().any(|t| {
                            t == tag || (req.include_subtags && t.starts_with(&prefix))
                        })
                    });
                    res
                }
            }
            SidebarNav::Favorites => {
                if req.fav_note_ids.is_empty() {
                    Vec::new()
                } else {
                    let mut res = store.search_notes(&eff).unwrap_or_default();
                    res.retain(|n| req.fav_note_ids.contains(n.object_id.as_str()));
                    res
                }
            }
            SidebarNav::SharedNotes => {
                let joined_ids: HashSet<&ObjectId> = req
                    .notebooks_meta
                    .iter()
                    .filter(|(_, _, owner_name)| owner_name != &req.owner_name)
                    .map(|(id, _, _)| id)
                    .collect();
                let shared_ids = store.list_shared_note_ids().unwrap_or_default();
                if joined_ids.is_empty() && shared_ids.is_empty() {
                    Vec::new()
                } else {
                    let mut res = store.search_notes(&eff).unwrap_or_default();
                    res.retain(|n| {
                        joined_ids.contains(&n.parent_id) || shared_ids.contains(&n.object_id)
                    });
                    res
                }
            }
            SidebarNav::SmartNotebook(_) => unreachable!(),
            SidebarNav::TodoAll
            | SidebarNav::TodoStarred
            | SidebarNav::TodoOverdue
            | SidebarNav::TodoToday
            | SidebarNav::TodoNext7Days => store.search_notes(&eff).unwrap_or_default(),
        };
        (
            hits,
            req.sort_by == NoteSortBy::Mtime && req.sort_dir == SortDirection::Desc,
        )
    } else {
        let scope = match &req.nav {
            SidebarNav::AllNotes => NoteListScope::AllActive,
            SidebarNav::RecycleBin => NoteListScope::RecycleBin,
            SidebarNav::Notebook(id) | SidebarNav::ArchiveNotebook(id) => {
                NoteListScope::Notebook(id.clone())
            }
            SidebarNav::Favorites => NoteListScope::Favorites,
            SidebarNav::Stack(stack) => NoteListScope::Stack(stack.clone()),
            SidebarNav::JoinedOwner(owner) => NoteListScope::JoinedOwner(owner.clone()),
            SidebarNav::Tag(tag) => NoteListScope::Tag {
                tag: tag.clone(),
                include_subtags: req.include_subtags,
            },
            SidebarNav::SharedNotes => NoteListScope::SharedNotes {
                owner_name: req.owner_name.clone(),
            },
            SidebarNav::SmartNotebook(_) => unreachable!(),
            SidebarNav::TodoAll
            | SidebarNav::TodoStarred
            | SidebarNav::TodoOverdue
            | SidebarNav::TodoToday
            | SidebarNav::TodoNext7Days => NoteListScope::AllNonRecycled,
        };
        (
            req.sqlite
                .list_notes_in_scope(&scope, req.sort_by, req.sort_dir)
                .unwrap_or_default(),
            true,
        )
    };

    if !already_sorted {
        list.sort_by(|a, b| compare_note_summaries(a, b, req.sort_by, req.sort_dir));
    }
    list
}

fn touch_lru_key(order: &mut VecDeque<String>, key: &str) {
    if order.back().map(String::as_str) == Some(key) {
        return;
    }
    if let Some(pos) = order.iter().position(|k| k == key)
        && let Some(removed) = order.remove(pos)
    {
        order.push_back(removed);
    } else {
        order.push_back(key.to_owned());
    }
}

fn insert_bounded_lru<V>(
    map: &mut HashMap<String, V>,
    order: &mut VecDeque<String>,
    key: String,
    val: V,
) {
    if map.is_empty() && !order.is_empty() {
        order.clear();
    }
    if map.contains_key(&key) {
        map.insert(key.clone(), val);
        touch_lru_key(order, &key);
        return;
    }
    while map.len() >= IMAGE_CACHE_MAX_ENTRIES {
        if let Some(oldest) = order.pop_front() {
            map.remove(&oldest);
        } else if let Some(any_key) = map.keys().next().cloned() {
            map.remove(&any_key);
        } else {
            break;
        }
    }
    map.insert(key.clone(), val);
    order.push_back(key);
}

fn remove_lru_key<V>(map: &mut HashMap<String, V>, order: &mut VecDeque<String>, key: &str) {
    if map.remove(key).is_some() {
        order.retain(|k| k != key);
    }
}

pub(crate) fn insert_bounded_aux<K: Eq + std::hash::Hash + Clone, V>(
    map: &mut HashMap<K, V>,
    key: K,
    val: V,
) {
    if !map.contains_key(&key)
        && map.len() >= AUX_CACHE_MAX_ENTRIES
        && let Some(evict) = map.keys().next().cloned()
    {
        map.remove(&evict);
    }
    map.insert(key, val);
}

impl AppState {
    /// Persists UI geometry and list presentation state into `UserSetting`.
    pub fn persist_ui_geometry(&mut self) {
        self.settings.sidebar_width = self.sidebar_width;
        self.settings.sidebar_collapsed = self.sidebar_collapsed;
        self.settings.note_list_width = self.note_list_width;
        self.settings.title_list_width = self.title_list_width;
        self.settings.list_mode = Some(self.list_mode.as_setting_str().to_owned());
        self.settings.list_mode_card = self.list_mode == NoteListMode::Card;
        self.settings.sort_by = self.sort_by;
        self.settings.sort_dir = self.sort_dir;
        self.settings.collapsed_stacks = self.collapsed_stacks.iter().cloned().collect();
        self.settings.collapsed_stacks.sort();
        self.settings.tags_section_collapsed = self.tags_section_collapsed;
        self.settings.collapsed_tags = self.collapsed_tags.iter().cloned().collect();
        self.settings.collapsed_tags.sort();
        self.settings.notebook_order = self.notebook_order.clone();
        self.settings.stack_order = self.stack_order.clone();
        let _ = self.note_store.save_settings(&self.settings);
    }

    fn insert_image_cache_entry(
        &mut self,
        key: String,
        val: Option<Arc<Image>>,
        byte_size: usize,
    ) {
        if self.image_cache.is_empty() {
            self.image_cache_order.clear();
            self.image_cache_sizes.clear();
            self.image_cache_bytes = 0;
        }
        if let Some(old_size) = self.image_cache_sizes.insert(key.clone(), byte_size) {
            self.image_cache_bytes = self.image_cache_bytes.saturating_sub(old_size);
        }
        self.image_cache_bytes = self.image_cache_bytes.saturating_add(byte_size);
        if self.image_cache.contains_key(&key) {
            self.image_cache.insert(key.clone(), val);
            touch_lru_key(&mut self.image_cache_order, &key);
        } else {
            while self.image_cache.len() >= IMAGE_CACHE_MAX_ENTRIES
                || (self.image_cache_bytes > IMAGE_CACHE_MAX_BYTES && !self.image_cache.is_empty())
            {
                let evicted = if let Some(oldest) = self.image_cache_order.pop_front() {
                    Some(oldest)
                } else {
                    self.image_cache.keys().next().cloned()
                };
                if let Some(evict_key) = evicted {
                    self.image_cache.remove(&evict_key);
                    if let Some(sz) = self.image_cache_sizes.remove(&evict_key) {
                        self.image_cache_bytes = self.image_cache_bytes.saturating_sub(sz);
                    }
                } else {
                    break;
                }
            }
            self.image_cache.insert(key.clone(), val);
            self.image_cache_order.push_back(key);
        }
    }

    pub(crate) fn remove_image_cache_key(&mut self, key: &str) {
        self.image_cache.remove(key);
        if let Some(sz) = self.image_cache_sizes.remove(key) {
            self.image_cache_bytes = self.image_cache_bytes.saturating_sub(sz);
        }
        self.image_cache_order.retain(|k| k != key);
    }

    /// Loads and caches an embedded/attachment image as a GPUI [`Image`] handle by `ref_id`.
    pub fn cached_image(&mut self, ref_id: &str) -> Option<Arc<Image>> {
        let active_note = self.active_note.as_ref()?;
        let active_note_id = active_note.object_id.clone();
        let is_encrypted_note = active_note.encrypt;
        if is_encrypted_note && !self.unlocked_notes.contains_key(&active_note_id) {
            return None;
        }
        let file_id = active_note
            .attachments
            .iter()
            .find(|(k, a)| {
                k.as_str() == ref_id
                    || a.ref_id.as_deref() == Some(ref_id)
                    || a.file_id.as_str() == ref_id
                    || a.remote_file_id.as_ref().map(ObjectId::as_str) == Some(ref_id)
            })
            .map(|(_, a)| a.file_id.clone())?;

        if let Some(cached) = self.image_cache.get(ref_id).cloned() {
            touch_lru_key(&mut self.image_cache_order, ref_id);
            return cached;
        }

        if let Ok(prefix) = self.blob_store.read_attachment_prefix(&file_id, 16)
            && ds_core::crypto::is_saltv2_ciphertext(&prefix)
        {
            return None;
        }

        match self.blob_store.get_attachment(&file_id) {
            Ok(bytes) => {
                if ds_core::crypto::is_encrypted_attachment_blob(&bytes) {
                    if !ds_core::crypto::is_saltv2_ciphertext(&bytes)
                        && let Some(pass) = self.unlocked_passphrases.get(&active_note_id)
                        && let Ok(pt) = ds_core::crypto::decrypt_openssl_salted_bytes(&bytes, pass)
                        && let Some(fmt) = detect_gpui_image_format(&pt)
                    {
                        let byte_len = pt.len();
                        if let Some(dims) = detect_image_dimensions(&pt) {
                            insert_bounded_lru(
                                &mut self.image_dims_cache,
                                &mut self.image_dims_cache_order,
                                ref_id.to_owned(),
                                dims,
                            );
                        }
                        let img = Arc::new(Image::from_bytes(fmt, pt));
                        self.insert_image_cache_entry(
                            ref_id.to_owned(),
                            Some(img.clone()),
                            byte_len,
                        );
                        return Some(img);
                    }
                    // Do not cache `None` for encrypted blobs awaiting server-side hydration.
                    return None;
                }
                let byte_len = bytes.len();
                let loaded = detect_gpui_image_format(&bytes).map(|fmt| {
                    if let Some(dims) = detect_image_dimensions(&bytes) {
                        insert_bounded_lru(
                            &mut self.image_dims_cache,
                            &mut self.image_dims_cache_order,
                            ref_id.to_owned(),
                            dims,
                        );
                    }
                    Arc::new(Image::from_bytes(fmt, bytes))
                });
                let cached_size = if loaded.is_some() { byte_len } else { 0 };
                self.insert_image_cache_entry(ref_id.to_owned(), loaded.clone(), cached_size);
                loaded
            }
            Err(_) => {
                if !is_encrypted_note {
                    self.insert_image_cache_entry(ref_id.to_owned(), None, 0);
                }
                None
            }
        }
    }

    /// Returns natural `(width, height)` pixel dimensions for `ref_id` if known.
    pub fn cached_image_dimensions(&mut self, ref_id: &str) -> Option<(u32, u32)> {
        if let Some(&dims) = self.image_dims_cache.get(ref_id) {
            touch_lru_key(&mut self.image_dims_cache_order, ref_id);
            return Some(dims);
        }
        let _ = self.cached_image(ref_id);
        if let Some(&dims) = self.image_dims_cache.get(ref_id) {
            touch_lru_key(&mut self.image_dims_cache_order, ref_id);
            return Some(dims);
        }
        self.active_note.as_ref().and_then(|n| {
            n.attachments
                .values()
                .find(|a| {
                    a.ref_id.as_deref() == Some(ref_id)
                        || a.file_id.as_str() == ref_id
                        || a.remote_file_id.as_ref().map(ObjectId::as_str) == Some(ref_id)
                })
                .filter(|a| a.width > 0 && a.height > 0)
                .map(|a| (a.width, a.height))
        })
    }

    /// Loads both a cached GPUI [`Image`] handle and its natural pixel dimensions.
    pub fn cached_image_with_dims(&mut self, ref_id: &str) -> Option<CachedImageEntry> {
        let img = self.cached_image(ref_id)?;
        let dims = self.cached_image_dimensions(ref_id);
        Some((img, dims))
    }

    /// Evicts all cached image handles belonging to `note` across `file_id`, `remote_file_id`, and `ref_id`.
    pub fn invalidate_note_image_cache(&mut self, note: &ds_types::models::Note) {
        for att in note.attachments.values() {
            self.remove_image_cache_key(att.file_id.as_str());
            remove_lru_key(
                &mut self.image_dims_cache,
                &mut self.image_dims_cache_order,
                att.file_id.as_str(),
            );
            if let Some(rfid) = &att.remote_file_id {
                self.remove_image_cache_key(rfid.as_str());
                remove_lru_key(
                    &mut self.image_dims_cache,
                    &mut self.image_dims_cache_order,
                    rfid.as_str(),
                );
            }
            if let Some(ref_id) = &att.ref_id {
                self.remove_image_cache_key(ref_id);
                remove_lru_key(
                    &mut self.image_dims_cache,
                    &mut self.image_dims_cache_order,
                    ref_id,
                );
            }
        }
    }

    /// Cleans up staged temporary preview files if `FsBlobStore` is active.
    pub fn cleanup_temp_previews(&self) {
        if let Some(blobs) = &self.fs_blobs {
            let _ = blobs.cleanup_temp_previews();
        }
    }

    /// Marks Level 1 sidebar data (notebooks, tags, shortcuts, todos, note counts) dirty.
    pub fn mark_sidebar_data_dirty(&mut self) {
        self.sidebar_data_revision = self.sidebar_data_revision.wrapping_add(1);
    }

    /// Marks Level 2 sidebar view layout (stack collapse/expand) dirty.
    pub fn mark_sidebar_view_dirty(&mut self) {
        self.sidebar_view_revision = self.sidebar_view_revision.wrapping_add(1);
    }

    /// Toggles collapse state for `stack` and bumps the Level 2 view revision.
    pub fn toggle_stack_collapsed(&mut self, stack: String) {
        if !self.collapsed_stacks.remove(&stack) {
            self.collapsed_stacks.insert(stack);
        }
        self.mark_sidebar_view_dirty();
    }

    /// Toggles collapse state for the sidebar Tags section and bumps the Level 2 view revision.
    pub fn toggle_tags_section_collapsed(&mut self) {
        self.tags_section_collapsed = !self.tags_section_collapsed;
        self.mark_sidebar_view_dirty();
    }

    /// Toggles collapse state for nested tag prefix `tag_path` and bumps the Level 2 view revision.
    pub fn toggle_tag_collapsed(&mut self, tag_path: String) {
        if !self.collapsed_tags.remove(&tag_path) {
            self.collapsed_tags.insert(tag_path);
        }
        self.mark_sidebar_view_dirty();
    }

    /// Returns the cached virtualized sidebar rows, incrementally updating Level 1/2 as needed.
    pub fn ensure_sidebar_tree(&mut self) -> Arc<Vec<SidebarRow>> {
        let current_user = self
            .server_info
            .as_ref()
            .map(|s| s.username.as_str())
            .unwrap_or("scott");
        self.sidebar_cache.ensure(&SidebarTreeInput {
            data_revision: self.sidebar_data_revision,
            view_revision: self.sidebar_view_revision,
            current_user,
            locale: self.locale,
            todo_show_badge: self.settings.todo_show_badge,
            notebooks: &self.notebooks,
            smart_notebooks: &self.smart_notebooks,
            tags: &self.tags,
            shortcuts_count: self.shortcuts.len(),
            todos: &self.todos,
            total_active_notes: self.total_active_notes,
            trash_notes: self.trash_notes,
            collapsed_stacks: &self.collapsed_stacks,
            tags_section_collapsed: self.tags_section_collapsed,
            collapsed_tags: &self.collapsed_tags,
            notebook_order: &self.notebook_order,
            stack_order: &self.stack_order,
        })
    }

    /// Reloads notebooks, tags, shortcuts, smart notebooks, todos, and filtered note summaries.
    pub fn refresh_all(&mut self) {
        if let Some(sqlite) = &self.sqlite_store {
            if let Ok(snap) = sqlite.load_sidebar_snapshot() {
                self.notebooks = snap.notebooks;
                self.smart_notebooks = snap.smart_notebooks;
                self.tags = snap.tags;
                self.shortcuts = snap.shortcuts;
                self.todos = snap.todos;
                self.total_active_notes = snap.active_note_count;
                self.trash_notes = snap.trash_note_count;
            }
        } else {
            self.notebooks = self.note_store.list_notebooks().unwrap_or_default();
            self.smart_notebooks = self.note_store.list_smart_notebooks().unwrap_or_default();
            self.tags = self.note_store.list_tags().unwrap_or_default();
            self.shortcuts = self.note_store.list_shortcuts().unwrap_or_default();
            self.todos = self.note_store.list_todos().unwrap_or_default();
            if let Some(demo) = &self.demo_store {
                let notes = demo.notes.read();
                self.total_active_notes = notes.values().filter(|n| !n.recycle).count();
                self.trash_notes = notes.values().filter(|n| n.recycle).count();
            } else {
                self.total_active_notes = self
                    .note_store
                    .list_notes(None, false, self.sort_by, self.sort_dir)
                    .map(|v| v.len())
                    .unwrap_or(0);
                self.trash_notes = self
                    .note_store
                    .list_notes(None, true, self.sort_by, self.sort_dir)
                    .map(|v| v.len())
                    .unwrap_or(0);
            }
        }
        self.mark_sidebar_data_dirty();
        self.bump_ai_bg_revision();
        self.refresh_note_list();
    }

    /// Returns `true` when any field of [`SearchQuery`] actively filters the note list.
    #[must_use]
    pub fn has_active_list_filters(&self) -> bool {
        let q = &self.search_query;
        !q.keyword.trim().is_empty()
            || !q.title.as_deref().unwrap_or("").trim().is_empty()
            || !q.tags.is_empty()
            || q.notebook_id.is_some()
            || !q.notebook_ids.is_empty()
            || q.stack.as_deref().is_some_and(|s| !s.trim().is_empty())
            || q.date_from.is_some()
            || q.date_to.is_some()
            || q.mtime_from.is_some()
            || q.mtime_to.is_some()
            || q.ctime_from.is_some()
            || q.ctime_to.is_some()
            || q.archive_filter.is_some()
            || q.include_archive
            || q.encrypt.is_some()
            || q.owner.as_deref().is_some_and(|s| !s.trim().is_empty())
            || q.recycle.is_some()
    }

    /// Recomputes `note_summaries` based on the active [`SidebarNav`] and [`SearchQuery`].
    pub fn refresh_note_list(&mut self) {
        self.refresh_note_list_inner(true);
    }

    /// Recomputes `note_summaries` for interactive search without re-querying sync counts.
    pub fn refresh_note_list_for_search(&mut self) {
        self.refresh_note_list_inner(false);
    }

    /// Returns the active account username used for shared/joined notebook matching.
    #[must_use]
    pub(crate) fn current_owner_name(&self) -> &str {
        self.server_info
            .as_ref()
            .map(|s| s.username.as_str())
            .unwrap_or("scott")
    }

    /// Replaces `note_summaries`, clears the snippet pool, and bumps `note_list_revision`.
    pub fn replace_note_summaries(&mut self, list: Vec<NoteSummary>) {
        self.note_list_cache.clear_snippet_pool();
        self.note_summaries = Arc::new(list);
        self.note_list_revision = self.note_list_revision.wrapping_add(1);
    }

    /// Captures an owned SQLite query request for background execution, or `None` for non-SQLite stores.
    #[doc(hidden)]
    #[must_use]
    pub fn build_async_note_list_request(&self) -> Option<AsyncNoteListRequest> {
        let sqlite = self.sqlite_store.as_ref()?.clone();
        let notebooks_meta = self
            .notebooks
            .iter()
            .map(|n| (n.object_id.clone(), n.stack.clone(), n.owner.display_name.clone()))
            .collect();
        let smart_queries = self
            .smart_notebooks
            .iter()
            .map(|s| (s.object_id.clone(), s.query.clone()))
            .collect();
        let fav_note_ids = self
            .shortcuts
            .iter()
            .filter(|s| s.category == "note")
            .map(|s| s.ref_object_id.clone())
            .collect();
        Some(AsyncNoteListRequest {
            sqlite,
            nav: self.nav.clone(),
            sort_by: self.sort_by,
            sort_dir: self.sort_dir,
            include_subtags: self.include_subtags,
            search_query: self.search_query.clone(),
            has_adv_filters: self.has_active_list_filters(),
            owner_name: self.current_owner_name().to_owned(),
            notebooks_meta,
            smart_queries,
            fav_note_ids,
        })
    }

    /// Incrementally updates, removes, or inserts `saved` inside `note_summaries` without
    /// re-querying SQLite. Returns `false` when the caller should fall back to `refresh_note_list`.
    pub fn upsert_note_summary_in_place(
        &mut self,
        saved: &Note,
        previous_id: Option<&ObjectId>,
    ) -> bool {
        if self.has_active_list_filters()
            || matches!(self.nav, SidebarNav::SmartNotebook(_))
            || self.nav.is_todo()
        {
            return false;
        }
        let owner_name = self.current_owner_name();
        let belongs = match &self.nav {
            SidebarNav::AllNotes => {
                !saved.recycle
                    && !saved.archive
                    && !self
                        .notebooks
                        .iter()
                        .any(|n| n.object_id == saved.parent_id && n.archive)
            }
            SidebarNav::RecycleBin => saved.recycle,
            SidebarNav::Notebook(id) | SidebarNav::ArchiveNotebook(id) => {
                !saved.recycle && &saved.parent_id == id
            }
            SidebarNav::Favorites => !saved.recycle && self.is_note_favorite(&saved.object_id),
            SidebarNav::Stack(st) => {
                !saved.recycle
                    && self.notebooks.iter().any(|n| {
                        n.object_id == saved.parent_id && n.stack.as_deref() == Some(st.as_str())
                    })
            }
            SidebarNav::JoinedOwner(owner) => {
                !saved.recycle
                    && self
                        .notebooks
                        .iter()
                        .any(|n| n.object_id == saved.parent_id && n.owner.display_name == *owner)
            }
            SidebarNav::Tag(tag) => {
                if saved.recycle {
                    false
                } else {
                    let prefix = format!("{tag}/");
                    saved.tags.iter().any(|t| {
                        t == tag || (self.include_subtags && t.starts_with(&prefix))
                    })
                }
            }
            SidebarNav::SharedNotes => {
                !saved.recycle
                    && (saved.individual_shared
                        || saved.individual_joined
                        || self.notebooks.iter().any(|n| {
                            n.object_id == saved.parent_id && n.owner.display_name != owner_name
                        }))
            }
            SidebarNav::SmartNotebook(_)
            | SidebarNav::TodoAll
            | SidebarNav::TodoStarred
            | SidebarNav::TodoOverdue
            | SidebarNav::TodoToday
            | SidebarNav::TodoNext7Days => return false,
        };

        // Drop the cache's Arc reference before Arc::make_mut so strong_count == 1 avoids cloning.
        self.note_list_cache.clear_snippet_pool();
        let sort_by = self.sort_by;
        let sort_dir = self.sort_dir;
        let list = Arc::make_mut(&mut self.note_summaries);
        let existing_idx = list
            .iter()
            .position(|s| s.object_id == saved.object_id)
            .or_else(|| {
                previous_id.and_then(|prev| list.iter().position(|s| &s.object_id == prev))
            });

        if !belongs {
            if let Some(idx) = existing_idx {
                list.remove(idx);
                self.note_list_revision = self.note_list_revision.wrapping_add(1);
            }
            return true;
        }

        let mut updated = saved.to_summary();
        updated.tags.sort();
        updated.tags.dedup();
        let cmp = |a: &NoteSummary, b: &NoteSummary| compare_note_summaries(a, b, sort_by, sort_dir);

        if let Some(idx) = existing_idx {
            list[idx] = updated;
            if idx > 0 && cmp(&list[idx - 1], &list[idx]) == std::cmp::Ordering::Greater {
                let target = {
                    let (left, right) = list.split_at(idx);
                    let moved = &right[0];
                    left.partition_point(|x| cmp(x, moved) != std::cmp::Ordering::Greater)
                };
                list[target..=idx].rotate_right(1);
            } else if idx + 1 < list.len()
                && cmp(&list[idx], &list[idx + 1]) == std::cmp::Ordering::Greater
            {
                let rel = {
                    let (left, right) = list.split_at(idx + 1);
                    let moved = &left[idx];
                    right.partition_point(|x| cmp(moved, x) == std::cmp::Ordering::Greater)
                };
                list[idx..=idx + rel].rotate_left(1);
            }
        } else {
            let pos = list.partition_point(|x| cmp(x, &updated) != std::cmp::Ordering::Greater);
            list.insert(pos, updated);
        }
        self.note_list_revision = self.note_list_revision.wrapping_add(1);
        true
    }

    fn refresh_note_list_inner(&mut self, update_sync_count: bool) {
        if let Some(req) = self.build_async_note_list_request() {
            let list = load_note_list_for_sqlite(&req);
            self.replace_note_summaries(list);
            if update_sync_count {
                self.refresh_pending_sync_count();
            }
            return;
        }

        let has_adv_filters = self.has_active_list_filters();

        let (mut list, already_sorted) = if matches!(self.nav, SidebarNav::SmartNotebook(_)) {
            let mut smart_list = Vec::new();
            if let SidebarNav::SmartNotebook(smart_id) = &self.nav {
                if let Some(sqlite) = &self.sqlite_store
                    && let Ok(res) = sqlite.evaluate_smart_notebook(smart_id)
                {
                    smart_list = res;
                } else if let Some(smart) = self.smart_notebooks.iter().find(|s| &s.object_id == smart_id)
                    && let Ok(parsed) = serde_json::from_str::<SearchQuery>(&smart.query)
                {
                    smart_list = self.note_store.search_notes(&parsed).unwrap_or_default();
                }
            }
            if has_adv_filters {
                let mut search_hits = self.note_store.search_notes(&self.search_query).unwrap_or_default();
                let allowed: HashSet<ObjectId> = smart_list.into_iter().map(|n| n.object_id).collect();
                search_hits.retain(|n| allowed.contains(&n.object_id));
                smart_list = search_hits;
            }
            (
                smart_list,
                self.sort_by == NoteSortBy::Mtime && self.sort_dir == SortDirection::Desc,
            )
        } else if has_adv_filters {
            let mut eff = self.search_query.clone();
            let hits = match &self.nav {
                SidebarNav::AllNotes => self.note_store.search_notes(&eff).unwrap_or_default(),
                SidebarNav::RecycleBin => {
                    if eff.recycle == Some(false) {
                        Vec::new()
                    } else {
                        eff.recycle = Some(true);
                        self.note_store.search_notes(&eff).unwrap_or_default()
                    }
                }
                SidebarNav::Notebook(nb_id) | SidebarNav::ArchiveNotebook(nb_id) => {
                    let conflict = eff.notebook_id.as_ref().is_some_and(|existing| existing != nb_id)
                        || (!eff.notebook_ids.is_empty()
                            && !eff.notebook_ids.iter().any(|id| id == nb_id));
                    if conflict {
                        Vec::new()
                    } else {
                        eff.notebook_id = Some(nb_id.clone());
                        eff.notebook_ids.clear();
                        if matches!(self.nav, SidebarNav::ArchiveNotebook(_))
                            && eff.archive_filter != Some(false)
                        {
                            eff.include_archive = true;
                        }
                        self.note_store.search_notes(&eff).unwrap_or_default()
                    }
                }
                SidebarNav::Stack(stack_name) => {
                    let nb_ids: HashSet<ObjectId> = self
                        .notebooks
                        .iter()
                        .filter(|n| n.stack.as_deref() == Some(stack_name.as_str()))
                        .map(|n| n.object_id.clone())
                        .collect();
                    Self::search_scoped_notebooks(&*self.note_store, &mut eff, &nb_ids)
                }
                SidebarNav::JoinedOwner(owner) => {
                    let nb_ids: HashSet<ObjectId> = self
                        .notebooks
                        .iter()
                        .filter(|n| n.owner.display_name == *owner)
                        .map(|n| n.object_id.clone())
                        .collect();
                    Self::search_scoped_notebooks(&*self.note_store, &mut eff, &nb_ids)
                }
                SidebarNav::Tag(tag) => {
                    if eff.tags.is_empty() {
                        eff.tags.push(tag.clone());
                        eff.include_subtags = self.include_subtags;
                        eff.intersect_tags = true;
                        self.note_store.search_notes(&eff).unwrap_or_default()
                    } else {
                        let mut res = self.note_store.search_notes(&eff).unwrap_or_default();
                        let prefix = format!("{tag}/");
                        res.retain(|n| {
                            n.tags.iter().any(|t| {
                                t == tag || (self.include_subtags && t.starts_with(&prefix))
                            })
                        });
                        res
                    }
                }
                SidebarNav::Favorites => {
                    let fav_ids: HashSet<&str> = self
                        .shortcuts
                        .iter()
                        .filter(|s| s.category == "note")
                        .map(|s| s.ref_object_id.as_str())
                        .collect();
                    if fav_ids.is_empty() {
                        Vec::new()
                    } else {
                        let mut res = self.note_store.search_notes(&eff).unwrap_or_default();
                        res.retain(|n| fav_ids.contains(n.object_id.as_str()));
                        res
                    }
                }
                SidebarNav::SharedNotes => {
                    let owner_name = self
                        .server_info
                        .as_ref()
                        .map(|s| s.username.as_str())
                        .unwrap_or("scott");
                    let joined_ids: HashSet<&ObjectId> = self
                        .notebooks
                        .iter()
                        .filter(|n| n.owner.display_name != owner_name)
                        .map(|n| &n.object_id)
                        .collect();
                    let shared_ids = self.note_store.list_shared_note_ids().unwrap_or_default();
                    if joined_ids.is_empty() && shared_ids.is_empty() {
                        Vec::new()
                    } else {
                        let mut res = self.note_store.search_notes(&eff).unwrap_or_default();
                        res.retain(|n| {
                            joined_ids.contains(&n.parent_id) || shared_ids.contains(&n.object_id)
                        });
                        res
                    }
                }
                SidebarNav::SmartNotebook(_) => unreachable!(),
                SidebarNav::TodoAll
                | SidebarNav::TodoStarred
                | SidebarNav::TodoOverdue
                | SidebarNav::TodoToday
                | SidebarNav::TodoNext7Days => {
                    self.note_store.search_notes(&eff).unwrap_or_default()
                }
            };
            (
                hits,
                self.sort_by == NoteSortBy::Mtime && self.sort_dir == SortDirection::Desc,
            )
        } else {
            let mut loaded = match &self.nav {
                SidebarNav::RecycleBin => self
                    .note_store
                    .list_notes(None, true, self.sort_by, self.sort_dir)
                    .unwrap_or_default(),
                SidebarNav::Notebook(nb_id) | SidebarNav::ArchiveNotebook(nb_id) => self
                    .note_store
                    .list_notes(Some(nb_id), false, self.sort_by, self.sort_dir)
                    .unwrap_or_default(),
                _ => self
                    .note_store
                    .list_notes(None, false, self.sort_by, self.sort_dir)
                    .unwrap_or_default(),
            };

            match &self.nav {
                SidebarNav::AllNotes => {
                    let archive_ids: HashSet<&ObjectId> = self
                        .notebooks
                        .iter()
                        .filter(|n| n.archive)
                        .map(|n| &n.object_id)
                        .collect();
                    loaded.retain(|n| !n.archive && !archive_ids.contains(&n.parent_id));
                }
                SidebarNav::Favorites => {
                    let fav_ids: HashSet<&str> = self
                        .shortcuts
                        .iter()
                        .filter(|s| s.category == "note")
                        .map(|s| s.ref_object_id.as_str())
                        .collect();
                    loaded.retain(|n| fav_ids.contains(n.object_id.as_str()));
                }
                SidebarNav::SharedNotes => {
                    let owner_name = self
                        .server_info
                        .as_ref()
                        .map(|s| s.username.as_str())
                        .unwrap_or("scott");
                    let joined_ids: HashSet<&ObjectId> = self
                        .notebooks
                        .iter()
                        .filter(|n| n.owner.display_name != owner_name)
                        .map(|n| &n.object_id)
                        .collect();
                    let shared_ids = self.note_store.list_shared_note_ids().unwrap_or_default();
                    loaded.retain(|n| {
                        joined_ids.contains(&n.parent_id) || shared_ids.contains(&n.object_id)
                    });
                }
                SidebarNav::Stack(stack_name) => {
                    let nb_ids: HashSet<&ObjectId> = self
                        .notebooks
                        .iter()
                        .filter(|n| n.stack.as_deref() == Some(stack_name.as_str()))
                        .map(|n| &n.object_id)
                        .collect();
                    loaded.retain(|n| nb_ids.contains(&n.parent_id));
                }
                SidebarNav::JoinedOwner(owner) => {
                    let nb_ids: HashSet<&ObjectId> = self
                        .notebooks
                        .iter()
                        .filter(|n| n.owner.display_name == *owner)
                        .map(|n| &n.object_id)
                        .collect();
                    loaded.retain(|n| nb_ids.contains(&n.parent_id));
                }
                SidebarNav::Tag(tag) => {
                    let prefix = format!("{tag}/");
                    loaded.retain(|n| {
                        n.tags.iter().any(|t| {
                            t == tag || (self.include_subtags && t.starts_with(&prefix))
                        })
                    });
                }
                SidebarNav::RecycleBin
                | SidebarNav::Notebook(_)
                | SidebarNav::ArchiveNotebook(_)
                | SidebarNav::SmartNotebook(_)
                | SidebarNav::TodoAll
                | SidebarNav::TodoStarred
                | SidebarNav::TodoOverdue
                | SidebarNav::TodoToday
                | SidebarNav::TodoNext7Days => {}
            }
            (loaded, true)
        };

        if !already_sorted {
            list.sort_by(|a, b| compare_note_summaries(a, b, self.sort_by, self.sort_dir));
        }
        self.replace_note_summaries(list);
        if update_sync_count {
            self.refresh_pending_sync_count();
        }
    }

    fn search_scoped_notebooks(
        store: &dyn ds_types::traits::NoteStore,
        eff: &mut SearchQuery,
        nb_ids: &HashSet<ObjectId>,
    ) -> Vec<ds_types::models::NoteSummary> {
        if nb_ids.is_empty() {
            return Vec::new();
        }
        if let Some(ref single) = eff.notebook_id {
            if !nb_ids.contains(single)
                || (!eff.notebook_ids.is_empty() && !eff.notebook_ids.iter().any(|id| id == single))
            {
                return Vec::new();
            }
            eff.notebook_ids.clear();
        } else if !eff.notebook_ids.is_empty() {
            eff.notebook_ids.retain(|id| nb_ids.contains(id));
            if eff.notebook_ids.is_empty() {
                return Vec::new();
            }
        } else {
            eff.notebook_ids = nb_ids.iter().cloned().collect();
        }
        store.search_notes(eff).unwrap_or_default()
    }

    /// Returns cached Level 1 formatted note list items for the active note list.
    pub fn ensure_note_list_items(&mut self) -> Arc<Vec<CachedNoteListItem>> {
        self.note_list_cache.ensure_items(
            self.note_list_revision,
            &self.note_summaries,
            self.sort_by,
            self.locale,
        )
    }

    /// Returns a lazy Level 1 item pool that formats only rows rendered in the viewport.
    pub fn ensure_note_list_snippet_pool(&mut self) -> Arc<NoteListSnippetPool> {
        let shared = self.note_summaries_shared();
        self.note_list_cache.ensure_snippet_pool(
            self.note_list_revision,
            shared,
            self.sort_by,
            self.locale,
        )
    }

    /// Returns a lazy snippet pool, Card grid rows, prefix Y offsets, and L2 rebuild counter.
    pub(crate) fn ensure_card_grid_rows(
        &mut self,
        list_width: f32,
    ) -> CardGridSnapshot {
        let shared = self.note_summaries_shared();
        self.note_list_cache.ensure_card_grid(
            self.note_list_revision,
            shared,
            self.sort_by,
            self.sort_dir,
            self.locale,
            list_width,
        )
    }

    pub fn select_nav(&mut self, nav: SidebarNav) {
        self.nav = nav;
        self.refresh_note_list();
    }

    #[must_use]
    pub fn default_notebook_id(&self) -> ObjectId {
        self.notebooks
            .iter()
            .find(|n| n.preset && !n.archive)
            .or_else(|| self.notebooks.iter().find(|n| !n.archive))
            .map(|n| n.object_id.clone())
            .unwrap_or_else(|| ObjectId::from("nb_default_my"))
    }
}

fn detect_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

fn detect_gpui_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => Some(ImageFormat::Png),
        image::ImageFormat::Jpeg => Some(ImageFormat::Jpeg),
        image::ImageFormat::WebP => Some(ImageFormat::Webp),
        image::ImageFormat::Gif => Some(ImageFormat::Gif),
        image::ImageFormat::Bmp => Some(ImageFormat::Bmp),
        image::ImageFormat::Tiff => Some(ImageFormat::Tiff),
        image::ImageFormat::Ico => Some(ImageFormat::Ico),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_store::MemoryDemoStore;
    use ds_types::error::StorageError;
    use ds_types::models::{
        Attachment, Note, NoteSummary, Notebook, OwnerInfo, PermissionLevel, Shortcut,
        SmartNotebook, Tag, Todo, UserSetting,
    };
    use ds_types::sync_types::SyncQueueItem;
    use ds_types::traits::NoteStore;
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingNoteStore {
        inner: Arc<MemoryDemoStore>,
        list_notes_calls: AtomicUsize,
        get_note_calls: AtomicUsize,
        list_shared_calls: AtomicUsize,
    }

    impl CountingNoteStore {
        fn new(inner: Arc<MemoryDemoStore>) -> Self {
            Self {
                inner,
                list_notes_calls: AtomicUsize::new(0),
                get_note_calls: AtomicUsize::new(0),
                list_shared_calls: AtomicUsize::new(0),
            }
        }

        fn reset_counts(&self) {
            self.list_notes_calls.store(0, Ordering::SeqCst);
            self.get_note_calls.store(0, Ordering::SeqCst);
            self.list_shared_calls.store(0, Ordering::SeqCst);
        }
    }

    impl NoteStore for CountingNoteStore {
        fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
            self.inner.list_notebooks()
        }
        fn list_notes(
            &self,
            notebook_id: Option<&ObjectId>,
            recycle: bool,
            sort_by: NoteSortBy,
            direction: SortDirection,
        ) -> Result<Vec<NoteSummary>, StorageError> {
            self.list_notes_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.list_notes(notebook_id, recycle, sort_by, direction)
        }
        fn get_note(&self, note_id: &ObjectId) -> Result<Note, StorageError> {
            self.get_note_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.get_note(note_id)
        }
        fn save_note(&self, note: &Note, enqueue_sync: bool) -> Result<(), StorageError> {
            self.inner.save_note(note, enqueue_sync)
        }
        fn delete_note(
            &self,
            note_id: &ObjectId,
            permanent: bool,
            enqueue_sync: bool,
        ) -> Result<(), StorageError> {
            self.inner.delete_note(note_id, permanent, enqueue_sync)
        }
        fn restore_note(&self, note_id: &ObjectId, enqueue_sync: bool) -> Result<(), StorageError> {
            self.inner.restore_note(note_id, enqueue_sync)
        }
        fn search_notes(&self, query: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError> {
            self.inner.search_notes(query)
        }
        fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
            self.inner.list_tags()
        }
        fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
            self.inner.list_shortcuts()
        }
        fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
            self.inner.list_smart_notebooks()
        }
        fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
            self.inner.list_todos()
        }
        fn save_todo(&self, todo: &Todo, enqueue_sync: bool) -> Result<(), StorageError> {
            self.inner.save_todo(todo, enqueue_sync)
        }
        fn save_attachment(&self, attachment: &Attachment) -> Result<(), StorageError> {
            self.inner.save_attachment(attachment)
        }
        fn peek_sync_head(&self, now_epoch: i64) -> Result<Option<SyncQueueItem>, StorageError> {
            self.inner.peek_sync_head(now_epoch)
        }
        fn enqueue_sync(&self, item: &SyncQueueItem) -> Result<i64, StorageError> {
            self.inner.enqueue_sync(item)
        }
        fn mark_sync_retry(
            &self,
            queue_id: i64,
            next_retry_at: i64,
            error_msg: &str,
        ) -> Result<(), StorageError> {
            self.inner.mark_sync_retry(queue_id, next_retry_at, error_msg)
        }
        fn complete_sync_item(&self, queue_id: i64) -> Result<(), StorageError> {
            self.inner.complete_sync_item(queue_id)
        }
        fn remap_local_id(
            &self,
            local_id: &ObjectId,
            remote_id: &ObjectId,
        ) -> Result<usize, StorageError> {
            self.inner.remap_local_id(local_id, remote_id)
        }
        fn load_settings(&self) -> Result<UserSetting, StorageError> {
            self.inner.load_settings()
        }
        fn save_settings(&self, settings: &UserSetting) -> Result<(), StorageError> {
            self.inner.save_settings(settings)
        }
        fn list_note_sync_meta(
            &self,
        ) -> Result<HashMap<ObjectId, (String, Option<String>)>, StorageError> {
            self.inner.list_note_sync_meta()
        }
        fn list_shared_note_ids(&self) -> Result<HashSet<ObjectId>, StorageError> {
            self.list_shared_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.list_shared_note_ids()
        }
    }

    #[test]
    fn zero_alloc_title_comparator_matches_lowercase_order() {
        let samples = [
            "",
            "a",
            "A",
            "ab",
            "Ab",
            "aB",
            "Alpha",
            "alpha",
            "beta",
            "Beta 10",
            "笔记",
            "Note 笔记",
            "note 日记",
            "Zebra",
        ];
        for a in samples {
            for b in samples {
                assert_eq!(
                    cmp_str_case_insensitive(a, b),
                    a.to_lowercase().cmp(&b.to_lowercase()),
                    "mismatch for {a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn bounded_image_cache_and_dims_evict_at_128_entries_lru() {
        use image::{ImageFormat as ImgFmt, Rgba, RgbaImage};
        use std::io::Cursor;

        let mut img = RgbaImage::new(2, 2);
        img.put_pixel(0, 0, Rgba([10, 20, 30, 255]));
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), ImgFmt::Png)
            .expect("encode png");

        let mut state = AppState::with_demo_store();
        let mut active = state.active_note.clone().expect("active note");
        for i in 0..140usize {
            let key = format!("img_{i:03}");
            let fid = ObjectId::from(key.as_str());
            state.blob_store.put_attachment(&fid, &png).unwrap();
            active.attachments.insert(
                key.clone(),
                ds_types::models::Attachment {
                    file_id: fid,
                    remote_file_id: None,
                    parent_id: active.object_id.clone(),
                    md5: String::new(),
                    path: String::new(),
                    filename: format!("{key}.png"),
                    size: png.len() as u64,
                    width: 2,
                    height: 2,
                    mime_type: "image/png".into(),
                    ctime: 0,
                    ref_id: Some(key),
                    pdf_ref: None,
                    url: None,
                    progress: 100,
                    encrypt: false,
                    extra: None,
                },
            );
        }
        state.active_note = Some(active.clone());
        for i in 0..140usize {
            let key = format!("img_{i:03}");
            if i == 128 {
                // Touch img_000 before inserting #128 so img_001 becomes the LRU victim.
                assert!(state.cached_image("img_000").is_some());
                assert_eq!(state.cached_image_dimensions("img_000"), Some((2, 2)));
            }
            assert!(state.cached_image(&key).is_some());
            assert_eq!(state.cached_image_dimensions(&key), Some((2, 2)));
            assert!(state.image_cache.len() <= IMAGE_CACHE_MAX_ENTRIES);
            assert!(state.image_dims_cache.len() <= IMAGE_CACHE_MAX_ENTRIES);
        }
        assert_eq!(state.image_cache.len(), IMAGE_CACHE_MAX_ENTRIES);
        assert_eq!(state.image_dims_cache.len(), IMAGE_CACHE_MAX_ENTRIES);
        assert!(state.image_cache.contains_key("img_000"));
        assert!(!state.image_cache.contains_key("img_001"));
    }

    #[test]
    fn cached_image_blocks_cross_note_idor_and_locked_note_reads() {
        use image::{ImageFormat as ImgFmt, Rgba, RgbaImage};
        use std::io::Cursor;

        let mut img = RgbaImage::new(2, 2);
        img.put_pixel(0, 0, Rgba([1, 2, 3, 255]));
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), ImgFmt::Png)
            .expect("encode png");

        let mut state = AppState::with_demo_store();
        let other_fid = ObjectId::from("foreign_file_999");
        state.blob_store.put_attachment(&other_fid, &png).unwrap();
        assert!(state.cached_image("foreign_file_999").is_none());

        let enc_id = state.create_encrypted_note("secret").unwrap();
        state.attach_file_to_active_note("pic.png", &png).unwrap();
        let att_ref = state
            .active_note
            .as_ref()
            .unwrap()
            .attachments
            .values()
            .next()
            .unwrap()
            .ref_id
            .clone()
            .unwrap();
        assert!(state.lock_note(&enc_id));
        assert!(state.cached_image(&att_ref).is_none());
    }

    #[test]
    fn shared_notes_uses_single_query_and_skips_redundant_list_notes() {
        let demo = Arc::new(MemoryDemoStore::seeded());
        let shared_note = Note {
            object_id: ObjectId::from("note_indiv_shared"),
            remote_object_id: None,
            parent_id: ObjectId::from("nb_my_01"),
            title: "Shared Directly".into(),
            brief: "shared".into(),
            content: "<div>shared</div>".into(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo {
                uid: 1024,
                display_name: "scott".into(),
            },
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".into(),
            mtime: 100,
            ctime: 100,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: true,
            archive: false,
            empty: false,
            tags: Vec::new(),
            attachments: Default::default(),
        };
        demo.save_note(&shared_note, false).unwrap();

        let counting = Arc::new(CountingNoteStore::new(demo.clone()));
        let mut state = AppState::from_stores(
            counting.clone(),
            demo.clone(),
            demo.clone(),
            None,
            None,
            Some(demo),
        );

        counting.reset_counts();
        state.select_nav(SidebarNav::SharedNotes);
        assert_eq!(counting.list_shared_calls.load(Ordering::SeqCst), 1);
        assert_eq!(counting.get_note_calls.load(Ordering::SeqCst), 0);
        assert!(
            state
                .note_summaries
                .iter()
                .any(|n| n.object_id == shared_note.object_id)
        );

        // Advanced filter on AllNotes skips base list_notes completely.
        counting.reset_counts();
        state.nav = SidebarNav::AllNotes;
        state.search_query.keyword = "Shared".to_owned();
        state.refresh_note_list();
        assert_eq!(counting.list_notes_calls.load(Ordering::SeqCst), 0);

        // Searching under every SidebarNav scope skips base list_notes completely.
        let scoped_navs = [
            SidebarNav::Notebook(state.notebooks[0].object_id.clone()),
            SidebarNav::Stack(
                state
                    .notebooks
                    .iter()
                    .find_map(|n| n.stack.clone())
                    .unwrap_or_else(|| "Work".to_owned()),
            ),
            SidebarNav::Tag("work".to_owned()),
            SidebarNav::Favorites,
            SidebarNav::SharedNotes,
            SidebarNav::JoinedOwner(state.notebooks[0].owner.display_name.clone()),
            SidebarNav::RecycleBin,
        ];
        for nav in scoped_navs {
            counting.reset_counts();
            state.nav = nav.clone();
            state.search_query.keyword = "Shared".to_owned();
            state.refresh_note_list_for_search();
            assert_eq!(
                counting.list_notes_calls.load(Ordering::SeqCst),
                0,
                "search under {nav:?} must not trigger full list_notes scan"
            );
            let expected = state.note_summaries.clone();
            state.refresh_note_list();
            assert_eq!(state.note_summaries, expected);
        }

        // SmartNotebook skips base list_notes completely.
        counting.reset_counts();
        state.search_query.keyword.clear();
        if let Some(smart_id) = state.smart_notebooks.first().map(|s| s.object_id.clone()) {
            state.select_nav(SidebarNav::SmartNotebook(smart_id));
            assert_eq!(counting.list_notes_calls.load(Ordering::SeqCst), 0);
        }
    }
}
