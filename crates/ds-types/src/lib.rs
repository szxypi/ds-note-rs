//! Shared domain types, error hierarchy, and cross-crate traits for `ds-note-rs`.
//!
//! This crate contains zero unsafe code (`#![forbid(unsafe_code)]`) and acts as the
//! dependency root for `ds-core`, `ds-storage`, `ds-sync`, and `ds-app`.

#![forbid(unsafe_code)]

pub mod ai_models;
pub mod error;
pub mod id;
pub mod models;
mod serde_helpers;
pub mod sync_types;
pub mod todo_models;
pub mod traits;

pub use ai_models::{
    AiBackgroundJob, AiBackgroundJobDraft, AiBgTaskKind, AiJobQueueCounts, AiJobStatus,
    AiNoteTaskState, AiNoteTaskStatus, AiOutputLanguage, AiPromptScope, AiPromptTemplate,
    AiProviderKind, AiProviderProfile, AiSettings, is_loopback_endpoint,
};
pub use error::{AppError, CryptoError, NsxError, ProtocolError, StorageError, SynoErrorCode};
pub use id::{LocalPrefix, ObjectId, StackId, TagId};
pub use models::{
    Attachment, DateField, DefaultEditorMode, LocalNoteVersion, Note, NoteSortBy, NoteSummary,
    NoteVersion, Notebook, OwnerInfo, PermissionLevel, SearchQuery, SharePermissionEntry,
    ShareSettings, Shortcut, SmartNotebook, SortDirection, Subtask, Tag, Todo, TodoPriority,
    UserSetting,
};
pub use sync_types::{
    ApiEndpointInfo, ConflictInfo, ConflictMarkResult, ConflictResolution, LoginState,
    NoteSyncBase, ServerInfo, SyncActionKind, SyncBatchWrite, SyncConflictRecord,
    SyncQueueItem, SyncStatus, TlsPinRecord,
};
pub use traits::{BlobStore, NoteStore, VaultStore};
