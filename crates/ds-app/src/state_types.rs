//! UI navigation, filter, sort, and modal state enums for `ds-app`.

use crate::ai_state::AiModalKind;
use crate::markdown_edit::{
    MarkdownDocStats, MarkdownStats, OutlineHeading, compute_markdown_cursor_pos,
    compute_markdown_doc_stats, extract_markdown_outline,
};
use crate::rich_input_rules::{
    RichDocStats, RichOutlineItem, compute_rich_doc_stats, extract_rich_outline,
};
use crate::rich_model::RichDocument;
use ds_types::id::ObjectId;
use ds_types::models::DefaultEditorMode;
use ds_types::sync_types::ConflictInfo;
use parking_lot::Mutex;
use std::ops::Range;
use std::sync::Arc;

/// Cached RichText outline heading entry.
pub type RichOutlineHeading = RichOutlineItem;
/// Cached Markdown outline heading entry.
pub type MarkdownOutlineHeading = OutlineHeading;

#[derive(Debug, Default)]
struct EditorChromeCacheInner {
    rich_revision: Option<u64>,
    rich_stats: RichDocStats,
    rich_outline: Arc<Vec<RichOutlineHeading>>,
    md_revision: Option<u64>,
    md_doc_stats: MarkdownDocStats,
    md_outline: Arc<Vec<MarkdownOutlineHeading>>,
}

/// Revision-keyed cache for RichText and Markdown status-bar stats and outline headings.
#[derive(Debug, Default)]
pub struct EditorChromeCache {
    inner: Mutex<EditorChromeCacheInner>,
}

impl EditorChromeCache {
    /// Returns cached `(RichDocStats, Arc<Vec<RichOutlineHeading>>)` for `doc_revision`.
    #[must_use]
    pub fn rich_stats_and_outline(
        &self,
        doc: &RichDocument,
        doc_revision: u64,
    ) -> (RichDocStats, Arc<Vec<RichOutlineHeading>>) {
        let mut inner = self.inner.lock();
        if inner.rich_revision != Some(doc_revision) {
            inner.rich_stats = compute_rich_doc_stats(doc);
            inner.rich_outline = Arc::new(extract_rich_outline(doc));
            inner.rich_revision = Some(doc_revision);
        }
        (inner.rich_stats, Arc::clone(&inner.rich_outline))
    }

    /// Returns cached `(MarkdownStats, Arc<Vec<MarkdownOutlineHeading>>)` for `md_revision` and `cursor_byte`.
    #[must_use]
    pub fn markdown_stats_and_outline(
        &self,
        md: &str,
        md_revision: u64,
        cursor_byte: usize,
    ) -> (MarkdownStats, Arc<Vec<MarkdownOutlineHeading>>) {
        let (doc_stats, outline) = {
            let mut inner = self.inner.lock();
            if inner.md_revision != Some(md_revision) {
                inner.md_doc_stats = compute_markdown_doc_stats(md);
                inner.md_outline = Arc::new(extract_markdown_outline(md));
                inner.md_revision = Some(md_revision);
            }
            (inner.md_doc_stats, Arc::clone(&inner.md_outline))
        };
        let (cursor_line, cursor_col) = compute_markdown_cursor_pos(md, cursor_byte);
        let stats = MarkdownStats {
            words: doc_stats.words,
            chars: doc_stats.chars,
            lines: doc_stats.lines,
            reading_mins: doc_stats.reading_mins,
            cursor_line,
            cursor_col,
        };
        (stats, outline)
    }

    /// Returns cached `Arc<Vec<MarkdownOutlineHeading>>` for `md_revision`.
    #[must_use]
    pub fn markdown_outline(
        &self,
        md: &str,
        md_revision: u64,
    ) -> Arc<Vec<MarkdownOutlineHeading>> {
        let mut inner = self.inner.lock();
        if inner.md_revision != Some(md_revision) {
            inner.md_doc_stats = compute_markdown_doc_stats(md);
            inner.md_outline = Arc::new(extract_markdown_outline(md));
            inner.md_revision = Some(md_revision);
        }
        Arc::clone(&inner.md_outline)
    }

    /// Clears all cached stats and outlines.
    pub fn invalidate(&self) {
        let mut inner = self.inner.lock();
        inner.rich_revision = None;
        inner.md_revision = None;
    }

    /// Returns the currently cached RichText revision, if populated.
    #[must_use]
    pub fn cached_rich_revision(&self) -> Option<u64> {
        self.inner.lock().rich_revision
    }

    /// Returns the currently cached Markdown revision, if populated.
    #[must_use]
    pub fn cached_markdown_revision(&self) -> Option<u64> {
        self.inner.lock().md_revision
    }
}

/// Active left-sidebar navigation target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarNav {
    Favorites,
    TodoAll,
    TodoStarred,
    TodoOverdue,
    TodoToday,
    TodoNext7Days,
    AllNotes,
    SharedNotes,
    Notebook(ObjectId),
    Stack(String),
    SmartNotebook(ObjectId),
    ArchiveNotebook(ObjectId),
    JoinedOwner(String),
    Tag(String),
    RecycleBin,
}

impl SidebarNav {
    /// Returns `true` when the To-Do center should be shown instead of Note List + Editor.
    #[must_use]
    pub const fn is_todo(&self) -> bool {
        matches!(
            self,
            Self::TodoAll
                | Self::TodoStarred
                | Self::TodoOverdue
                | Self::TodoToday
                | Self::TodoNext7Days
        )
    }
}

/// Editor presentation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditorMode {
    #[default]
    RichText,
    MarkdownEdit,
    MarkdownPreview,
    MarkdownSplit,
}

impl EditorMode {
    /// Converts a persisted [`DefaultEditorMode`] setting to [`EditorMode`].
    #[must_use]
    pub const fn from_default(mode: DefaultEditorMode) -> Self {
        match mode {
            DefaultEditorMode::RichText => Self::RichText,
            DefaultEditorMode::MarkdownEdit => Self::MarkdownEdit,
            DefaultEditorMode::MarkdownPreview => Self::MarkdownPreview,
            DefaultEditorMode::MarkdownSplit => Self::MarkdownSplit,
        }
    }

    /// Converts this [`EditorMode`] into a persisted [`DefaultEditorMode`] setting.
    #[must_use]
    pub const fn to_default(self) -> DefaultEditorMode {
        match self {
            Self::RichText => DefaultEditorMode::RichText,
            Self::MarkdownEdit => DefaultEditorMode::MarkdownEdit,
            Self::MarkdownPreview => DefaultEditorMode::MarkdownPreview,
            Self::MarkdownSplit => DefaultEditorMode::MarkdownSplit,
        }
    }
}

/// Note list presentation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoteListMode {
    #[default]
    Snippet,
    Title,
    Card,
}

impl NoteListMode {
    /// Returns the persisted settings key for this presentation mode.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::Snippet => "snippet",
            Self::Title => "title",
            Self::Card => "card",
        }
    }

    /// Resolves persisted `list_mode` with fallback to legacy `list_mode_card`.
    #[must_use]
    pub fn from_setting(raw: Option<&str>, legacy_card: bool) -> Self {
        match raw {
            Some("title") => Self::Title,
            Some("card") => Self::Card,
            Some("snippet") => Self::Snippet,
            _ if legacy_card => Self::Card,
            _ => Self::Snippet,
        }
    }
}

/// To-Do center presentation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TodoViewMode {
    #[default]
    Day,
    List,
    Note,
}

/// To-Do center completion filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TodoCompletionFilter {
    #[default]
    All,
    Active,
    Completed,
}

/// To-Do center sort criterion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TodoSort {
    #[default]
    DueDate,
    Priority,
    Title,
    Star,
}

/// Settings modal tab selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    DesktopTray,
    TodoSettings,
    ImportExport,
    Account,
    Admin,
    Ai,
}

/// Creation target for quick modal prompts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewItemKind {
    Notebook,
    Stack,
    NotebookInStack(String),
    StackWithNotebook(ObjectId),
    Tag,
    SmartNotebook,
    AiSmartNotebook,
}

/// Rename target for sidebar context menu rename modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameKind {
    Notebook(ObjectId),
    Stack(String),
    Tag(String),
}

/// Right-click target in the sidebar navigation tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarContextTarget {
    Notebook(ObjectId),
    Stack(String),
    Tag(String),
    SmartNotebook(ObjectId),
}

/// Active overlay modal dialog.
#[derive(Debug, Clone)]
pub enum ActiveModal {
    Login {
        is_relogin: bool,
    },
    Settings(SettingsTab),
    Conflict(ConflictInfo),
    Encrypt(ObjectId),
    Decrypt(ObjectId),
    NewEncryptedNote,
    CopyMove {
        note_ids: Vec<ObjectId>,
        is_move: bool,
    },
    Share(ObjectId),
    NoteInfo(ObjectId),
    VersionHistory(ObjectId),
    NsxTransfer {
        is_export: bool,
    },
    NewItem(NewItemKind),
    RenameItem {
        kind: RenameKind,
        current: String,
    },
    InsertLink {
        block_idx: usize,
        range: Range<usize>,
    },
    ImageViewer {
        title: String,
        ref_id: String,
        dimensions: String,
    },
    PdfViewer {
        file_id: ObjectId,
        filename: String,
    },
    SyncError {
        title: String,
        hint: String,
        detail: String,
        auth_required: bool,
    },
    Ai(AiModalKind),
    WebClip,
}

/// TLS certificate fingerprint mismatch warning awaiting explicit user review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsPinMismatchAlert {
    pub host_port: String,
    pub expected_fingerprint: String,
    pub actual_fingerprint: String,
}

#[cfg(test)]
mod tests {
    use super::NoteListMode;

    #[test]
    fn note_list_mode_round_trips_and_falls_back_to_legacy_card_flag() {
        assert_eq!(
            NoteListMode::from_setting(Some(NoteListMode::Snippet.as_setting_str()), true),
            NoteListMode::Snippet
        );
        assert_eq!(
            NoteListMode::from_setting(Some(NoteListMode::Title.as_setting_str()), false),
            NoteListMode::Title
        );
        assert_eq!(
            NoteListMode::from_setting(Some(NoteListMode::Card.as_setting_str()), false),
            NoteListMode::Card
        );
        assert_eq!(NoteListMode::from_setting(None, true), NoteListMode::Card);
        assert_eq!(NoteListMode::from_setting(None, false), NoteListMode::Snippet);
        assert_eq!(NoteListMode::from_setting(Some("invalid"), true), NoteListMode::Card);
    }
}
