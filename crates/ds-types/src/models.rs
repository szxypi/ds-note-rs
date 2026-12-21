//! Core domain models for Synology Note Station entities.

use crate::id::{ObjectId, TagId};
pub use crate::todo_models::{
    DateField, DefaultEditorMode, LocalNoteVersion, NoteSortBy, NoteVersion, SearchQuery,
    SortDirection, Subtask, Todo, TodoPriority, UserSetting,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Access permission level for notebooks, notes, and public links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PermissionLevel {
    /// Read-only access (`ro`).
    #[default]
    Ro,
    /// Read-write access (`rw`).
    Rw,
}

/// Owner identity metadata attached to notebooks, notes, and smart notebooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OwnerInfo {
    /// Numeric DSM user ID.
    #[serde(default)]
    pub uid: i64,
    /// Display username.
    #[serde(default)]
    pub display_name: String,
}

/// Notebook entity mirroring `SYNO.NoteStation.Notebook` and SQLite `notebook` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notebook {
    /// Local or remote primary identifier.
    pub object_id: ObjectId,
    /// Server-assigned remote identifier once synced.
    pub remote_object_id: Option<ObjectId>,
    /// Notebook title.
    pub title: String,
    /// Owner metadata.
    pub owner: OwnerInfo,
    /// Serialized ACL JSON metadata if shared.
    pub acl: Option<String>,
    /// Monotonic server version token.
    pub ver: String,
    /// Last modified Unix epoch seconds.
    pub mtime: i64,
    /// Creation Unix epoch seconds.
    pub ctime: i64,
    /// Whether this is the user's default preset notebook.
    pub preset: bool,
    /// Optional parent shelf/stack name.
    pub stack: Option<String>,
    /// Whether the notebook is archived (read-only).
    pub archive: bool,
    /// Effective permission level.
    pub perm: PermissionLevel,
    /// Cached note count in UI views.
    pub items: usize,
}

/// Attachment file metadata attached to a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Local or remote file identifier.
    pub file_id: ObjectId,
    /// Server-assigned remote file identifier.
    pub remote_file_id: Option<ObjectId>,
    /// Parent note identifier.
    pub parent_id: ObjectId,
    /// Hex MD5 digest of the raw file payload.
    pub md5: String,
    /// Relative path inside the local blob store (empty if not yet downloaded).
    pub path: String,
    /// Original filename.
    pub filename: String,
    /// File byte size.
    pub size: u64,
    /// Pixel width if image.
    pub width: u32,
    /// Pixel height if image.
    pub height: u32,
    /// MIME type string (e.g. `image/png`, `application/pdf`).
    pub mime_type: String,
    /// Creation timestamp (Unix seconds).
    pub ctime: i64,
    /// Inline image reference key (`<img ref="...">`).
    pub ref_id: Option<String>,
    /// Inline PDF embed reference key (`<embed pdf_ref="...">`).
    pub pdf_ref: Option<String>,
    /// Optional remote download URL cache.
    pub url: Option<String>,
    /// Transfer progress `0..=100`.
    pub progress: u8,
    /// Whether attachment content is encrypted.
    pub encrypt: bool,
    /// Extra JSON metadata blob.
    pub extra: Option<String>,
}

/// Full Note entity including rich HTML content, tags, and attachments.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Local or remote note identifier.
    pub object_id: ObjectId,
    /// Server-assigned remote identifier once synced.
    pub remote_object_id: Option<ObjectId>,
    /// Parent notebook identifier.
    pub parent_id: ObjectId,
    /// Note title (max 256 chars in UI).
    pub title: String,
    /// Plain-text preview snippet (up to 120 chars, empty when encrypted).
    pub brief: String,
    /// Raw Note Station HTML body (or CryptoJS `U2FsdGVkX1...` ciphertext if `encrypt == true`).
    pub content: String,
    /// Thumbnail file ID or token.
    pub thumb: Option<String>,
    /// Local cached thumbnail blob relative path.
    pub thumb_path: Option<String>,
    /// Optional remote thumbnail URL.
    pub thumb_url: Option<String>,
    /// Optional captured source URL.
    pub source_url: Option<String>,
    /// Optional GPS latitude.
    pub latitude: Option<f64>,
    /// Optional GPS longitude.
    pub longitude: Option<f64>,
    /// Optional human-readable location label.
    pub location: Option<String>,
    /// Owner metadata.
    pub owner: OwnerInfo,
    /// Commit/lock metadata JSON if present.
    pub commit_msg: Option<String>,
    /// ACL JSON metadata if shared.
    pub acl: Option<String>,
    /// Effective permission.
    pub perm: PermissionLevel,
    /// Server version token used for optimistic conflict checks (`1064`).
    pub ver: String,
    /// Modified timestamp (Unix seconds).
    pub mtime: i64,
    /// Created timestamp (Unix seconds).
    pub ctime: i64,
    /// Soft-deleted in Recycle Bin.
    pub recycle: bool,
    /// Encrypted note flag (`NoTeStAtIoNMaGic` AES-256-CBC).
    pub encrypt: bool,
    /// Temporary unlock token on server.
    pub token: Option<String>,
    /// Joined via individual share.
    pub individual_joined: bool,
    /// Shared individually by owner.
    pub individual_shared: bool,
    /// Belongs to an archived notebook.
    pub archive: bool,
    /// Empty body placeholder flag.
    pub empty: bool,
    /// Attached tag titles.
    pub tags: Vec<String>,
    /// Map of attachment IDs to metadata.
    pub attachments: BTreeMap<String, Attachment>,
}

impl std::fmt::Debug for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let content_summary = format!("<{} bytes>", self.content.len());
        f.debug_struct("Note")
            .field("object_id", &self.object_id)
            .field("remote_object_id", &self.remote_object_id)
            .field("parent_id", &self.parent_id)
            .field("title", &self.title)
            .field("brief", &self.brief)
            .field("content", &content_summary)
            .field("thumb", &self.thumb)
            .field("thumb_path", &self.thumb_path)
            .field("thumb_url", &self.thumb_url)
            .field("source_url", &self.source_url)
            .field("latitude", &self.latitude)
            .field("longitude", &self.longitude)
            .field("location", &self.location)
            .field("owner", &self.owner)
            .field("commit_msg", &self.commit_msg)
            .field("acl", &self.acl)
            .field("perm", &self.perm)
            .field("ver", &self.ver)
            .field("mtime", &self.mtime)
            .field("ctime", &self.ctime)
            .field("recycle", &self.recycle)
            .field("encrypt", &self.encrypt)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("individual_joined", &self.individual_joined)
            .field("individual_shared", &self.individual_shared)
            .field("archive", &self.archive)
            .field("empty", &self.empty)
            .field("tags", &self.tags)
            .field("attachments", &self.attachments)
            .finish()
    }
}

impl Note {
    /// Projects this full note into a lightweight [`NoteSummary`] row.
    #[must_use]
    pub fn to_summary(&self) -> NoteSummary {
        NoteSummary {
            object_id: self.object_id.clone(),
            parent_id: self.parent_id.clone(),
            title: self.title.clone(),
            brief: self.brief.clone(),
            thumb_path: self.thumb_path.clone(),
            mtime: self.mtime,
            ctime: self.ctime,
            recycle: self.recycle,
            encrypt: self.encrypt,
            archive: self.archive,
            tags: self.tags.clone(),
            attachment_count: self.attachments.len(),
        }
    }
}

/// Lightweight note list row used by Snippet and Card views.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteSummary {
    /// Note identifier.
    pub object_id: ObjectId,
    /// Parent notebook ID.
    pub parent_id: ObjectId,
    /// Note title.
    pub title: String,
    /// Plain-text snippet.
    pub brief: String,
    /// Local thumbnail path if available.
    pub thumb_path: Option<String>,
    /// Modified timestamp (Unix seconds).
    pub mtime: i64,
    /// Created timestamp (Unix seconds).
    pub ctime: i64,
    /// Recycle Bin flag.
    pub recycle: bool,
    /// Encrypted flag.
    pub encrypt: bool,
    /// Archived flag.
    pub archive: bool,
    /// Tag names.
    pub tags: Vec<String>,
    /// Attachment count.
    pub attachment_count: usize,
}

/// Tag descriptor (`SYNO.NoteStation.Tag`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    /// Tag ID (`<title>@<uid>`).
    pub tag_id: TagId,
    /// Tag category (`tag`).
    pub category: String,
    /// Display title (supports nested `/` paths).
    pub title: String,
    /// Number of associated active notes.
    pub item_count: usize,
}

/// Sidebar favorite / shortcut entry (`SYNO.NoteStation.Shortcut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    /// Referenced target ID (`object_id`, `tag_id`, or `stack_id`).
    pub ref_object_id: String,
    /// Owner UID.
    pub owner: i64,
    /// Owner display name.
    pub owner_name: String,
    /// Category (`note`, `notebook`, `tag`, `stack`, `smart`).
    pub category: String,
    /// Display title.
    pub title: String,
}

/// Saved smart notebook search definition (`SYNO.NoteStation.Smart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartNotebook {
    /// Smart notebook identifier.
    pub object_id: ObjectId,
    /// Remote identifier.
    pub remote_object_id: Option<ObjectId>,
    /// Display title.
    pub title: String,
    /// Owner metadata.
    pub owner: OwnerInfo,
    /// ACL JSON if shared.
    pub acl: Option<String>,
    /// Modified timestamp.
    pub mtime: i64,
    /// Created timestamp.
    pub ctime: i64,
    /// Public share link ID.
    pub link_id: Option<String>,
    /// Serialized search query JSON.
    pub query: String,
    /// Category string.
    pub category: String,
    /// Effective permission.
    pub perm: PermissionLevel,
}

/// Individual user or group permission entry in a share ACL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharePermissionEntry {
    /// Target DSM user ID or group ID/name.
    pub target_id: String,
    /// Display name for the user or group.
    pub name: String,
    /// `true` if this entry targets a DSM group rather than an individual user.
    pub is_group: bool,
    /// Assigned access permission level.
    pub perm: PermissionLevel,
}

/// Sharing configuration for a notebook or note (public link and ACL entries).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ShareSettings {
    /// Active public share link URL or token if enabled.
    #[serde(default)]
    pub public_link: Option<String>,
    /// Permission level granted to public link visitors.
    #[serde(default)]
    pub public_perm: PermissionLevel,
    /// Per-user and per-group ACL entries.
    #[serde(default)]
    pub entries: Vec<SharePermissionEntry>,
}

impl std::fmt::Debug for ShareSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShareSettings")
            .field("public_link", &self.public_link.as_ref().map(|_| "[REDACTED]"))
            .field("public_perm", &self.public_perm)
            .field("entries", &self.entries)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_and_share_settings_debug_redact_sensitive_fields() {
        let note = Note {
            object_id: ObjectId::from("n1"),
            remote_object_id: None,
            parent_id: ObjectId::from("nb1"),
            title: "My Note".to_owned(),
            brief: "brief".to_owned(),
            content: "TOP_SECRET_NOTE_BODY".to_owned(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo::default(),
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".to_owned(),
            mtime: 0,
            ctime: 0,
            recycle: false,
            encrypt: true,
            token: Some("SECRET_NOTE_TOKEN".to_owned()),
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: Vec::new(),
            attachments: BTreeMap::new(),
        };
        let note_dbg = format!("{note:?}");
        assert!(!note_dbg.contains("TOP_SECRET_NOTE_BODY"));
        assert!(!note_dbg.contains("SECRET_NOTE_TOKEN"));
        assert!(note_dbg.contains("[REDACTED]"));
        assert!(note_dbg.contains("<20 bytes>"));

        let share = ShareSettings {
            public_link: Some("https://nas.local/sharing/SECRET123".to_owned()),
            public_perm: PermissionLevel::Ro,
            entries: Vec::new(),
        };
        let share_dbg = format!("{share:?}");
        assert!(!share_dbg.contains("SECRET123"));
        assert!(share_dbg.contains("[REDACTED]"));
    }
}
