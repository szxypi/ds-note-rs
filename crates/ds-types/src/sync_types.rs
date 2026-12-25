//! Synchronization, authentication, and TLS trust state types.

use crate::id::ObjectId;
use serde::{Deserialize, Serialize};

/// Authentication lifecycle state mirroring legacy `LOGINSTATE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum LoginState {
    /// Signed out / unlinked.
    #[default]
    Logout,
    /// Initial sync downloading server metadata & note bodies.
    Initializing,
    /// Authenticated and syncing normally.
    Login,
    /// Session expired or password changed (`ReLoginDialog` required).
    PwdChange,
    /// Waiting for 6/8-digit 2FA OTP code.
    OtpRequired,
    /// Server blocked account due to max failed attempts (`407`).
    AutoBlock,
}

impl LoginState {
    /// Returns `true` when background sync must pause pending user intervention.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_types::sync_types::LoginState;
    ///
    /// assert!(LoginState::OtpRequired.is_auth_blocked());
    /// assert!(!LoginState::Login.is_auth_blocked());
    /// ```
    #[must_use]
    pub const fn is_auth_blocked(self) -> bool {
        matches!(self, Self::PwdChange | Self::OtpRequired | Self::AutoBlock)
    }
}

/// Active server connection metadata (never includes plaintext password).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// Resolved base URL (e.g. `https://192.168.1.10:5001`).
    pub host: String,
    /// User-entered hostname or QuickConnect ID.
    pub server_input: String,
    /// DSM account username.
    pub username: String,
    /// Current session ID (`_sid`).
    pub sid: String,
    /// Optional trusted 2FA device token (`did`).
    pub did: Option<String>,
    /// Optional DSM 7 CSRF token (`synotoken`) sent via `X-SYNO-TOKEN` header.
    #[serde(default)]
    pub syno_token: Option<String>,
    /// Whether connection uses QuickConnect resolution.
    pub quickconnect: bool,
    /// QuickConnect ID when `quickconnect == true`.
    pub quick_id: Option<String>,
    /// Numeric DSM user ID.
    pub uid: i64,
    /// Whether user holds DSM administrator privileges.
    pub is_admin: bool,
    /// Server Note Station package build number (must be >= 207).
    pub build_version: u32,
}

impl std::fmt::Debug for ServerInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerInfo")
            .field("host", &self.host)
            .field("server_input", &self.server_input)
            .field("username", &self.username)
            .field(
                "sid",
                &if self.sid.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("did", &self.did.as_ref().map(|_| "[REDACTED]"))
            .field(
                "syno_token",
                &self.syno_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("quickconnect", &self.quickconnect)
            .field("quick_id", &self.quick_id)
            .field("uid", &self.uid)
            .field("is_admin", &self.is_admin)
            .field("build_version", &self.build_version)
            .finish()
    }
}

/// Discovered `SYNO.API.Info` entry for a specific API namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiEndpointInfo {
    /// Relative CGI path under `/webapi/` (e.g. `entry.cgi` or `auth.cgi`).
    pub path: String,
    /// Minimum supported version.
    pub min_version: u32,
    /// Maximum supported version.
    pub max_version: u32,
}

/// All 27 offline-to-server synchronization action variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncActionKind {
    CreateNotebook,
    SetNotebook,
    DeleteNotebook,
    ArchiveNotebook,
    SetAsPreset,
    CreateSmart,
    SetSmart,
    DeleteSmart,
    CreateNote,
    CreateNoteWithFile,
    SetNote,
    SetNoteWithFile,
    CopyNote,
    RestoreNote,
    DeleteNote,
    SetShortcut,
    DeleteShortcut,
    SetTag,
    DeleteTag,
    CreateTodo,
    SetTodo,
    DeleteTodo,
    SetStack,
    DeleteStack,
    DeletePermission,
    SetPresentationSetting,
}

/// Persistent offline mutation queue item (`sync` table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncQueueItem {
    /// Auto-increment queue sequence ID.
    pub id: i64,
    /// Action type.
    pub action: SyncActionKind,
    /// Local or remote entity identifier affected by this mutation.
    pub source_id: ObjectId,
    /// JSON-serialized action payload.
    pub payload_json: String,
    /// Queue insertion timestamp (Unix seconds).
    pub ctime: i64,
    /// Consecutive failed delivery attempts (for exponential backoff).
    pub retry_count: u32,
    /// Earliest Unix epoch seconds when this item should be retried.
    pub next_retry_at: i64,
    /// Diagnostic description of last failure, if any.
    pub last_error: Option<String>,
}

/// Live UI sync indicator state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SyncStatus {
    /// Idle / offline ready.
    #[default]
    Idle,
    /// Synchronization in progress.
    Syncing {
        /// Percentage `0..=100`.
        progress_pct: u8,
        /// Human-readable activity label.
        message: String,
    },
    /// Last sync completed successfully.
    Synced {
        /// Unix epoch seconds.
        timestamp: i64,
    },
    /// Synology NAS is currently unreachable; local mutations remain queued for automatic sync.
    Offline {
        /// Pending offline mutations waiting in the queue.
        pending_count: usize,
        /// Diagnostic reason / summary.
        message: String,
    },
    /// Synchronization failed.
    Error {
        /// Optional Synology error code.
        code: Option<i32>,
        /// Localized or diagnostic error message.
        message: String,
        /// True if user must re-authenticate.
        auth_required: bool,
    },
}

/// Server vs. local version conflict metadata triggered by error `1064`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictInfo {
    /// Conflicting note identifier.
    pub note_id: ObjectId,
    /// Local title.
    pub local_title: String,
    /// Server title.
    pub server_title: String,
    /// Local HTML body.
    pub local_content: String,
    /// Server HTML body.
    pub server_content: String,
    /// Local modified timestamp.
    pub local_mtime: i64,
    /// Server modified timestamp.
    pub server_mtime: i64,
    /// Server version token at conflict time.
    pub server_ver: String,
}

/// Last-synced note baseline used for 3-way conflict auto-merge and authoritative `ver` tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSyncBase {
    /// Note identifier matching the local `note.object_id`.
    pub object_id: ObjectId,
    /// Last confirmed server version token.
    pub ver: String,
    /// Last synced note title.
    pub title: String,
    /// Last synced HTML body (or ciphertext when `encrypt` is `true`).
    pub content: String,
    /// Last synced tag titles.
    pub tags: Vec<String>,
    /// Last synced parent notebook ID.
    pub parent_id: ObjectId,
    /// Last synced recycle flag.
    pub recycle: bool,
    /// Last synced source URL.
    pub source_url: Option<String>,
    /// Last synced location label.
    pub location: Option<String>,
    /// Whether the synced revision is encrypted.
    pub encrypt: bool,
    /// Unix epoch seconds when this baseline was recorded.
    pub updated_at: i64,
}

impl NoteSyncBase {
    /// Captures a baseline snapshot from `note` at `updated_at`.
    #[must_use]
    pub fn from_note(note: &crate::models::Note, updated_at: i64) -> Self {
        Self {
            object_id: note.object_id.clone(),
            ver: note.ver.clone(),
            title: note.title.clone(),
            content: note.content.clone(),
            tags: note.tags.clone(),
            parent_id: note.parent_id.clone(),
            recycle: note.recycle,
            source_url: note.source_url.clone(),
            location: note.location.clone(),
            encrypt: note.encrypt,
            updated_at,
        }
    }
}

/// Persistent quarantined `1064` conflict payload stored alongside its `sync` queue row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncConflictRecord {
    /// Backing `sync.id` row quarantined in `status = 'conflict'`.
    pub queue_id: i64,
    /// UI-facing conflict comparison summary.
    pub info: ConflictInfo,
    /// Full server note snapshot fetched at conflict time for lossless `KeepServer`/`DuplicateBoth`.
    #[serde(default)]
    pub server_note: Option<crate::models::Note>,
    /// Remote attachment IDs scheduled for deletion on the conflicted mutation.
    #[serde(default)]
    pub deleted_attachments: Vec<String>,
}

/// Outcome of attempting to quarantine a `sync` row after a `1064` conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictMarkResult {
    /// Row was quarantined at the expected queue revision.
    Quarantined,
    /// Row advanced or disappeared concurrently; caller should re-process instead of quarantining.
    StaleRevision,
    /// Store implementation does not support persistent conflict quarantine.
    Unsupported,
}

/// User choice resolving a [`ConflictInfo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConflictResolution {
    /// Overwrite server copy with local edits (`check_conflict = false`).
    KeepMine,
    /// Discard local edits and reload server revision.
    KeepServer,
    /// Keep server note and duplicate local edits as a new note.
    DuplicateBoth,
}

/// Persisted self-signed TLS Trust-On-First-Use (TOFU) pin record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsPinRecord {
    /// Host and port key (e.g. `192.168.1.10:5001`).
    pub host_port: String,
    /// Lowercase SHA-256 hex fingerprint of the leaf DER certificate.
    pub sha256_fingerprint: String,
    /// Certificate subject / SAN summary displayed to user.
    pub subject: String,
    /// Unix epoch seconds when trusted by user.
    pub trusted_at: i64,
}

/// Local storage mutation produced during a push step, applied inside one batch transaction.
#[derive(Debug, Clone)]
pub enum SyncBatchWrite {
    /// Remap a local entity ID to its server-assigned ID across tables and queue payloads.
    RemapId {
        local_id: ObjectId,
        remote_id: ObjectId,
    },
    /// Update `note.ver` and the corresponding `note_sync_base.ver`.
    UpdateNoteVer { note_id: ObjectId, ver: String },
    /// Upsert a 3-way merge baseline snapshot.
    SaveNoteSyncBase(NoteSyncBase),
    /// Save a note locally without enqueueing (e.g. 1048 fallback notebook move).
    SaveNote {
        note: Box<crate::models::Note>,
        enqueue_sync: bool,
    },
    /// Save a notebook (e.g. updating `ver` after CreateNotebook).
    SaveNotebook {
        notebook: Box<crate::models::Notebook>,
        enqueue_sync: bool,
    },
    /// Save a smart notebook (e.g. persisting `link_id` after CreateSmart).
    SaveSmart {
        smart: Box<crate::models::SmartNotebook>,
        enqueue_sync: bool,
    },
    /// Update remote attachment metadata after a successful upload.
    UpdateAttachmentMeta {
        note_id: ObjectId,
        file_id: ObjectId,
        remote_file_id: ObjectId,
        md5: Option<String>,
    },
    /// Complete a queue row if its revision matches `expected_revision`.
    CompleteChecked {
        queue_id: i64,
        expected_revision: i64,
        sent_deleted_attachments: Vec<String>,
        remapped_from_create: bool,
    },
    /// Unconditionally complete a queue row.
    Complete { queue_id: i64 },
    /// Reschedule a failed queue row with backoff.
    MarkRetry {
        queue_id: i64,
        next_retry_at: i64,
        error: String,
    },
}

#[cfg(test)]
mod tests {
    use super::ServerInfo;

    #[test]
    fn server_info_debug_redacts_session_secrets() {
        let info = ServerInfo {
            host: "https://nas.local:5001".to_owned(),
            server_input: "nas.local".to_owned(),
            username: "alice".to_owned(),
            sid: "SECRET_SID_VALUE".to_owned(),
            did: Some("SECRET_DID_VALUE".to_owned()),
            syno_token: Some("SECRET_SYNO_TOKEN".to_owned()),
            quickconnect: false,
            quick_id: None,
            uid: 1026,
            is_admin: false,
            build_version: 210,
        };
        let dbg = format!("{info:?}");
        assert!(!dbg.contains("SECRET_SID_VALUE"));
        assert!(!dbg.contains("SECRET_DID_VALUE"));
        assert!(!dbg.contains("SECRET_SYNO_TOKEN"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("alice"));
    }
}
