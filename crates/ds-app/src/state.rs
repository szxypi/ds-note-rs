//! Central application state (`AppState`) coordinating `ds-storage`, `ds-core`, and `ds-sync`.

use crate::demo_seed::{
    DEMO_NOTEBOOK_IDS, DEMO_NOTE_IDS, DEMO_SMART_IDS, DEMO_TODO_IDS, build_seed_bundle,
};
use crate::demo_store::MemoryDemoStore;
use crate::i18n_ui::UiLocale;
use crate::markdown_edit::MarkdownStats;
use crate::rich_find::FindMatchCache;
use crate::rich_input_rules::RichDocStats;
use crate::rich_model::{InlineStyle, RichDocument};
use crate::rich_undo::UndoStack;
use crate::note_list_cache::NoteListDisplayCache;
use crate::sidebar_tree::SidebarTreeCache;
pub use crate::state_actions::MoveCopyOutcome;
pub use crate::state_nav::CachedImageEntry;
pub use crate::state_sync_actions::{NotebookDragResult, NotebookDropTarget};
pub use crate::state_types::{
    ActiveModal, EditorChromeCache, EditorMode, MarkdownOutlineHeading, NewItemKind, NoteListMode,
    RenameKind, RichOutlineHeading, SettingsTab, SidebarContextTarget, SidebarNav,
    TlsPinMismatchAlert, TodoCompletionFilter, TodoSort, TodoViewMode,
};
use crate::theme::ThemeMode;
use zeroize::Zeroizing;
use ds_storage::{CredentialVault, FsBlobStore, SqliteNoteStore};
use ds_sync::api::SynoClient;
use ds_types::error::StorageError;
use ds_types::id::ObjectId;
use ds_types::models::{
    LocalNoteVersion, Note, NoteSortBy, NoteSummary, NoteVersion, Notebook, SearchQuery,
    ShareSettings, Shortcut, SmartNotebook, SortDirection, Tag, Todo, TodoPriority, UserSetting,
};
use ds_types::sync_types::{LoginState, ServerInfo, SyncStatus, TlsPinRecord};
use ds_types::traits::{BlobStore, NoteStore, VaultStore};
use gpui::Image;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Application state owned by the root GPUI shell.
pub struct AppState {
    pub data_dir: Option<PathBuf>,
    pub note_store: Arc<dyn NoteStore>,
    pub blob_store: Arc<dyn BlobStore>,
    pub vault_store: Arc<dyn VaultStore>,
    pub sqlite_store: Option<Arc<SqliteNoteStore>>,
    pub fs_blobs: Option<Arc<FsBlobStore>>,
    pub demo_store: Option<Arc<MemoryDemoStore>>,
    pub sync_client: Option<SynoClient>,
    pub tokio_rt: Arc<tokio::runtime::Runtime>,
    pub login_state: LoginState,
    pub server_info: Option<ServerInfo>,
    pub offline_demo_mode: bool,
    pub pending_tls_pin: Option<TlsPinRecord>,
    pub pending_tls_mismatch: Option<TlsPinMismatchAlert>,
    pub sync_status: SyncStatus,
    pub pending_sync_count: usize,
    pub conflict_count: usize,
    pub settings: UserSetting,
    pub locale: UiLocale,
    pub theme_mode: ThemeMode,

    // Cached collections
    pub notebooks: Vec<Notebook>,
    pub smart_notebooks: Vec<SmartNotebook>,
    pub tags: Vec<Tag>,
    pub shortcuts: Vec<Shortcut>,
    pub todos: Vec<Todo>,
    pub note_summaries: Arc<Vec<NoteSummary>>,
    pub total_active_notes: usize,
    pub trash_notes: usize,
    pub collapsed_stacks: HashSet<String>,
    pub tags_section_collapsed: bool,
    pub collapsed_tags: HashSet<String>,
    pub notebook_order: Vec<ObjectId>,
    pub stack_order: Vec<String>,
    pub sidebar_data_revision: u64,
    pub sidebar_view_revision: u64,
    pub sidebar_cache: SidebarTreeCache,
    pub note_list_revision: u64,
    pub note_list_cache: NoteListDisplayCache,
    pub ai_bg_revision: u64,
    pub(crate) ai_bg_cache: parking_lot::Mutex<crate::ai_ops::AiBgUiCache>,
    pub image_cache: HashMap<String, Option<Arc<Image>>>,
    pub image_dims_cache: HashMap<String, (u32, u32)>,
    pub(crate) image_cache_order: VecDeque<String>,
    pub(crate) image_dims_cache_order: VecDeque<String>,
    pub(crate) image_cache_sizes: HashMap<String, usize>,
    pub(crate) image_cache_bytes: usize,

    // Navigation & list view
    pub nav: SidebarNav,
    pub sidebar_width: f32,
    pub sidebar_collapsed: bool,
    pub note_list_width: f32,
    pub title_list_width: f32,
    pub list_mode: NoteListMode,
    pub sort_by: NoteSortBy,
    pub sort_dir: SortDirection,
    pub include_subtags: bool,
    pub search_query: SearchQuery,
    pub advanced_search_open: bool,

    // Selection & editor
    pub selected_note_ids: Vec<ObjectId>,
    pub active_note: Option<Note>,
    pub active_diverged_from_server: bool,
    pub editor_title: String,
    pub editor_doc: RichDocument,
    pub editor_mode: EditorMode,
    /// Editor mode to restore on leaving Zen mode; `Some` while Zen mode is on.
    pub zen_return_mode: Option<EditorMode>,
    pub editor_markdown: String,
    pub editor_dirty: bool,
    pub editor_revision: u64,
    pub editor_doc_revision: u64,
    pub editor_markdown_revision: u64,
    pub editor_markdown_ahead: bool,
    /// Last Markdown source parsed into `editor_doc`, kept to parse the next edit incrementally.
    pub md_parse: crate::rich_markdown::ParsedMarkdown,
    pub editor_chrome_cache: EditorChromeCache,
    pub editor_undo: UndoStack,
    pub unlocked_notes: HashMap<ObjectId, String>,
    pub unlocked_passphrases: HashMap<ObjectId, Zeroizing<String>>,
    pub unlocked_at: HashMap<ObjectId, i64>,
    pub format_painter: Option<InlineStyle>,
    pub find_in_note_open: bool,
    pub find_in_note_query: String,
    pub find_replace_query: String,
    pub find_match_index: usize,
    pub find_cache: FindMatchCache,
    pub metadata_expanded: bool,
    pub note_todo_drawer_open: bool,
    pub version_cache: HashMap<ObjectId, Vec<NoteVersion>>,
    pub local_version_cache: HashMap<ObjectId, Vec<LocalNoteVersion>>,
    pub version_content_cache: HashMap<(ObjectId, String), Note>,
    pub share_cache: HashMap<ObjectId, ShareSettings>,

    // To-Do center
    pub todo_view_mode: TodoViewMode,
    pub selected_todo_id: Option<ObjectId>,
    pub todo_drawer_open: bool,
    pub todo_completion_filter: TodoCompletionFilter,
    pub todo_priority_filter: Option<TodoPriority>,
    pub todo_sort: TodoSort,

    // Modal & UI flags
    pub active_modal: Option<ActiveModal>,
}

impl AppState {
    /// Opens persistent SQLite WAL + FsBlobStore + CredentialVault under `data_dir`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if database, blob directory, or vault initialization fails.
    pub fn open_local(data_dir: impl AsRef<Path>) -> Result<Self, StorageError> {
        let dir = data_dir.as_ref().to_path_buf();
        let blobs = Arc::new(FsBlobStore::new(&dir)?);
        let _ = blobs.cleanup_temp_previews();
        let sqlite = Arc::new(
            SqliteNoteStore::open(dir.join("notestation.db"))?.with_blob_store(blobs.clone()),
        );
        let vault = Arc::new(CredentialVault::open(&dir)?);

        let persisted_info = vault.load_server_info().ok().flatten();
        let linked_or_imported = sqlite
            .get_meta("account_linked")
            .ok()
            .flatten()
            .is_some()
            || sqlite
                .get_meta("legacy_imported")
                .ok()
                .flatten()
                .is_some()
            || persisted_info.is_some();

        if linked_or_imported {
            let _ = sqlite.purge_demo_seed_data(
                DEMO_NOTEBOOK_IDS,
                DEMO_NOTE_IDS,
                DEMO_SMART_IDS,
                DEMO_TODO_IDS,
            );
            let _ = sqlite.repair_synced_metadata(persisted_info.as_ref().map(|s| s.uid));
        } else if sqlite.list_notebooks()?.is_empty() && !sqlite.has_any_notes()? {
            let seed = build_seed_bundle();
            for nb in &seed.notebooks {
                let _ = sqlite.save_notebook(nb, false);
            }
            for note in &seed.notes {
                let _ = sqlite.save_note(note, false);
                if !note.encrypt {
                    let _ = blobs.put_note_content(&note.object_id, note.content.as_bytes());
                }
            }
            for sc in &seed.shortcuts {
                let _ = sqlite.save_shortcut(sc, false);
            }
            for sm in &seed.smart_notebooks {
                let _ = sqlite.save_smart_notebook(sm, false);
            }
            for td in &seed.todos {
                let _ = sqlite.save_todo(td, false);
            }
        }

        if cfg!(not(target_os = "windows"))
            && sqlite.get_meta("settings_init").ok().flatten().is_none()
        {
            let mut s = sqlite.load_settings().unwrap_or_default();
            s.close_to_tray = false;
            let _ = sqlite.save_settings(&s);
            let _ = sqlite.set_meta("settings_init", "1");
        }
        if sqlite.get_meta("editor_font_v2").ok().flatten().is_none() {
            let mut s = sqlite.load_settings().unwrap_or_default();
            if s.font_size < 16 {
                s.font_size = 16;
                let _ = sqlite.save_settings(&s);
            }
            let _ = sqlite.set_meta("editor_font_v2", "1");
        }
        if sqlite.get_meta("ai_defaults_v2").ok().flatten().is_none() {
            let mut s = sqlite.load_settings().unwrap_or_default();
            let mut changed = false;
            for p in &mut s.ai.profiles {
                if p.max_tokens == Some(2048) {
                    p.max_tokens = None;
                    changed = true;
                }
                if p.timeout_secs == 60 {
                    p.timeout_secs = ds_types::ai_models::DEFAULT_AI_TIMEOUT_SECS;
                    changed = true;
                }
            }
            if changed {
                s.sanitize();
                let _ = sqlite.save_settings(&s);
            }
            let _ = sqlite.set_meta("ai_defaults_v2", "1");
        }

        let mut state = Self::from_stores(
            sqlite.clone(),
            blobs.clone(),
            vault,
            Some(sqlite),
            Some(blobs),
            None,
        );
        state.data_dir = Some(dir);
        Ok(state)
    }

    /// Initializes [`AppState`] with an in-memory seeded demo store (for tests and fallback).
    #[must_use]
    pub fn with_demo_store() -> Self {
        let demo = Arc::new(MemoryDemoStore::seeded());
        Self::from_stores(demo.clone(), demo.clone(), demo.clone(), None, None, Some(demo))
    }

    /// Initializes [`AppState`] against concrete [`NoteStore`], [`BlobStore`], and [`VaultStore`] instances.
    #[must_use]
    pub fn from_stores(
        note_store: Arc<dyn NoteStore>,
        blob_store: Arc<dyn BlobStore>,
        vault_store: Arc<dyn VaultStore>,
        sqlite_store: Option<Arc<SqliteNoteStore>>,
        fs_blobs: Option<Arc<FsBlobStore>>,
        demo_store: Option<Arc<MemoryDemoStore>>,
    ) -> Self {
        let mut settings = note_store.load_settings().unwrap_or_default();
        if cfg!(not(target_os = "windows")) && sqlite_store.is_none() {
            settings.close_to_tray = false;
        }
        let locale = if settings.locale.trim().is_empty() {
            UiLocale::ZhCn
        } else {
            UiLocale::from_code(&settings.locale)
        };
        let theme_mode =
            ThemeMode::from_setting(settings.theme_id.as_deref(), settings.dark_mode);
        let server_info = vault_store.load_server_info().ok().flatten();
        let login_state = if server_info.is_some() {
            LoginState::Login
        } else {
            LoginState::Logout
        };
        let offline_demo_mode = server_info.is_none();
        let tokio_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime"),
        );

        let sidebar_width = settings.sidebar_width.clamp(60.0, 420.0);
        let sidebar_collapsed = settings.sidebar_collapsed;
        let note_list_width = settings.note_list_width.clamp(250.0, 480.0);
        let title_list_width = settings.title_list_width.clamp(160.0, 360.0);
        let list_mode = NoteListMode::from_setting(settings.list_mode.as_deref(), settings.list_mode_card);
        let sort_by = settings.sort_by;
        let sort_dir = settings.sort_dir;
        let editor_mode = EditorMode::from_default(settings.default_editor_mode);
        let collapsed_stacks: HashSet<String> = settings.collapsed_stacks.iter().cloned().collect();
        let tags_section_collapsed = settings.tags_section_collapsed;
        let collapsed_tags: HashSet<String> = settings.collapsed_tags.iter().cloned().collect();
        let notebook_order = settings.notebook_order.clone();
        let stack_order = settings.stack_order.clone();

        let mut state = Self {
            data_dir: None,
            note_store,
            blob_store,
            vault_store,
            sqlite_store,
            fs_blobs,
            demo_store,
            sync_client: None,
            tokio_rt,
            login_state,
            server_info,
            offline_demo_mode,
            pending_tls_pin: None,
            pending_tls_mismatch: None,
            sync_status: SyncStatus::Idle,
            pending_sync_count: 0,
            conflict_count: 0,
            settings,
            locale,
            theme_mode,
            notebooks: Vec::new(),
            smart_notebooks: Vec::new(),
            tags: Vec::new(),
            shortcuts: Vec::new(),
            todos: Vec::new(),
            note_summaries: Arc::new(Vec::new()),
            total_active_notes: 0,
            trash_notes: 0,
            collapsed_stacks,
            tags_section_collapsed,
            collapsed_tags,
            notebook_order,
            stack_order,
            sidebar_data_revision: 0,
            sidebar_view_revision: 0,
            sidebar_cache: SidebarTreeCache::default(),
            note_list_revision: 0,
            note_list_cache: NoteListDisplayCache::default(),
            ai_bg_revision: 0,
            ai_bg_cache: parking_lot::Mutex::new(crate::ai_ops::AiBgUiCache::default()),
            image_cache: HashMap::new(),
            image_dims_cache: HashMap::new(),
            image_cache_order: VecDeque::new(),
            image_dims_cache_order: VecDeque::new(),
            image_cache_sizes: HashMap::new(),
            image_cache_bytes: 0,
            nav: SidebarNav::AllNotes,
            sidebar_width,
            sidebar_collapsed,
            note_list_width,
            title_list_width,
            list_mode,
            sort_by,
            sort_dir,
            include_subtags: true,
            search_query: SearchQuery::default(),
            advanced_search_open: false,
            selected_note_ids: Vec::new(),
            active_note: None,
            active_diverged_from_server: false,
            editor_title: String::new(),
            editor_doc: RichDocument::empty(),
            editor_mode,
            zen_return_mode: None,
            editor_markdown: String::new(),
            editor_dirty: false,
            editor_revision: 0,
            editor_doc_revision: 0,
            editor_markdown_revision: 0,
            editor_markdown_ahead: false,
            md_parse: crate::rich_markdown::ParsedMarkdown::default(),
            editor_chrome_cache: EditorChromeCache::default(),
            editor_undo: UndoStack::default(),
            unlocked_notes: HashMap::new(),
            unlocked_passphrases: HashMap::new(),
            unlocked_at: HashMap::new(),
            format_painter: None,
            find_in_note_open: false,
            find_in_note_query: String::new(),
            find_replace_query: String::new(),
            find_match_index: 0,
            find_cache: FindMatchCache::default(),
            metadata_expanded: true,
            note_todo_drawer_open: false,
            version_cache: HashMap::new(),
            local_version_cache: HashMap::new(),
            version_content_cache: HashMap::new(),
            share_cache: HashMap::new(),
            todo_view_mode: TodoViewMode::Day,
            selected_todo_id: None,
            todo_drawer_open: true,
            todo_completion_filter: TodoCompletionFilter::All,
            todo_priority_filter: None,
            todo_sort: TodoSort::DueDate,
            active_modal: None,
        };
        state.refresh_all();
        if let Some(first) = state.note_summaries.first().map(|s| s.object_id.clone()) {
            state.open_note(&first);
        }
        if let Some(first_todo) = state.todos.first().map(|t| t.object_id.clone()) {
            state.selected_todo_id = Some(first_todo);
        }
        state
    }

    /// Returns a shared `Arc` snapshot of the current filtered and sorted note summaries.
    #[must_use]
    pub fn note_summaries_shared(&self) -> Arc<Vec<NoteSummary>> {
        Arc::clone(&self.note_summaries)
    }

    /// Bumps the revision counter used to invalidate cached background AI UI summaries.
    pub fn bump_ai_bg_revision(&mut self) {
        self.ai_bg_revision = self.ai_bg_revision.wrapping_add(1);
    }

    /// Recomputes `pending_sync_count` and `conflict_count` from the backing `NoteStore`.
    pub fn refresh_pending_sync_count(&mut self) {
        if self.offline_demo_mode || self.server_info.is_none() {
            self.pending_sync_count = 0;
            self.conflict_count = 0;
        } else {
            self.pending_sync_count = self.note_store.pending_non_conflict_sync_len().unwrap_or(0);
            self.conflict_count = self.note_store.sync_conflict_count().unwrap_or(0);
        }
    }

    /// Returns the oldest quarantined sync conflict waiting for user resolution, if any.
    #[must_use]
    pub fn next_sync_conflict(&self) -> Option<ds_types::SyncConflictRecord> {
        self.note_store
            .list_sync_conflicts()
            .ok()
            .and_then(|mut list| (!list.is_empty()).then(|| list.remove(0)))
    }

    /// Returns cached `(RichDocStats, Arc<Vec<RichOutlineHeading>>)` keyed on `editor_doc_revision`.
    #[must_use]
    pub fn cached_rich_chrome(&self) -> (RichDocStats, Arc<Vec<RichOutlineHeading>>) {
        self.editor_chrome_cache
            .rich_stats_and_outline(&self.editor_doc, self.editor_doc_revision)
    }

    /// Returns cached `RichDocStats` keyed on `editor_doc_revision`.
    #[must_use]
    pub fn cached_rich_stats(&self) -> RichDocStats {
        self.cached_rich_chrome().0
    }

    /// Returns cached `Arc<Vec<RichOutlineHeading>>` keyed on `editor_doc_revision`.
    #[must_use]
    pub fn cached_rich_outline(&self) -> Arc<Vec<RichOutlineHeading>> {
        self.cached_rich_chrome().1
    }

    /// Returns cached `(MarkdownStats, Arc<Vec<MarkdownOutlineHeading>>)` keyed on `editor_markdown_revision`.
    #[must_use]
    pub fn cached_markdown_chrome(
        &self,
        cursor_byte: usize,
    ) -> (MarkdownStats, Arc<Vec<MarkdownOutlineHeading>>) {
        self.editor_chrome_cache.markdown_stats_and_outline(
            &self.editor_markdown,
            self.editor_markdown_revision,
            cursor_byte,
        )
    }

    /// Returns cached `MarkdownStats` keyed on `editor_markdown_revision` with fast cursor calculation.
    #[must_use]
    pub fn cached_markdown_stats(&self, cursor_byte: usize) -> MarkdownStats {
        self.cached_markdown_chrome(cursor_byte).0
    }

    /// Returns cached `Arc<Vec<MarkdownOutlineHeading>>` keyed on `editor_markdown_revision`.
    #[must_use]
    pub fn cached_markdown_outline(&self) -> Arc<Vec<MarkdownOutlineHeading>> {
        self.editor_chrome_cache
            .markdown_outline(&self.editor_markdown, self.editor_markdown_revision)
    }
}
