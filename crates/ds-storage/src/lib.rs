//! Persistent SQLite WAL + FTS5 storage, atomic blob store, sync queue,
//! OS credential vault, and read-only legacy `.note_data` importer.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod blob_store;
pub mod fts5;
mod fts5_text;
pub mod legacy_import;
mod legacy_import_entities;
mod leveldb_codec;
mod leveldb_paths;
pub mod migrations;
mod search_index;
mod search_index_query;
mod sqlite_ai_jobs;
mod sqlite_batch;
mod sqlite_entity_ops;
mod sqlite_mappers;
mod sqlite_mutations;
mod sqlite_note_ops;
mod sqlite_push_batch;
mod sqlite_remap;
mod sqlite_search;
pub mod sqlite_sidebar;
pub mod sqlite_store;
mod sqlite_store_meta;
mod sqlite_store_trait;
mod sqlite_sync_meta;
pub mod sync_queue;
pub mod vault;
mod vault_crypto;

pub use blob_store::FsBlobStore;
pub use ds_types;
pub use legacy_import::{LegacyImportReport, LegacySourcePaths, import_legacy_readonly};
pub use migrations::{CURRENT_SCHEMA_VERSION, current_schema_version, run_migrations};
pub use sqlite_entity_ops::SavedNoteMeta;
pub use sqlite_sidebar::SidebarSnapshot;
pub use sqlite_store::{NoteListScope, SqliteNoteStore};
pub use vault::CredentialVault;
