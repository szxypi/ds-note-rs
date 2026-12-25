//! WAL-mode SQLite persistence implementing [`ds_types::NoteStore`].
//!
//! Uses strictly parameterized `?` SQL everywhere, maintains atomic note + FTS5
//! synchronization, prunes orphan tags automatically, evaluates smart notebooks,
//! and remaps local IDs transactionally across all tables, blobs, and pending sync items.

use crate::blob_store::FsBlobStore;
use crate::fts5;
use crate::migrations::{db_err, run_migrations};
use crate::search_index::NoteSearchIndex;
use crate::sqlite_batch::{BatchBlobEffects, apply_blob_cleanup, sync_note_content_blob};
use crate::sqlite_entity_ops::{SaveNoteTxOptions, SavedNoteMeta, save_note_in_tx};
use crate::sqlite_mappers::{hydrate_note_summaries, row_to_note_summary_base};
use crate::sqlite_note_ops::{
    UpsertNoteOutcome, get_local_version_in_conn, list_local_versions_in_conn,
};
use crate::sqlite_search::{
    execute_search_sql, has_any_files_fts, load_search_attachment_flag, order_clause,
    parse_smart_query,
};
use crate::sync_queue;
use ds_types::{
    BlobStore, LocalNoteVersion, Note, NoteSortBy, NoteStore, NoteSummary, Notebook, ObjectId,
    SearchQuery, Shortcut, SmartNotebook, SortDirection, StorageError, SyncQueueItem,
};
use parking_lot::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params, params_from_iter};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Scoped SQL filter for listing [`NoteSummary`] rows without full-table memory filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteListScope {
    /// Active non-archived notes excluding notes inside archived notebooks.
    AllActive,
    /// All active notes (`recycle = 0`, matching `list_notes(None, false, ...)`).
    AllNonRecycled,
    /// Notes in the Recycle Bin (`recycle = 1`).
    RecycleBin,
    /// Active notes inside a single notebook (`parent_id = id AND recycle = 0`).
    Notebook(ObjectId),
    /// Active notes pinned as `"note"` shortcuts (Favorites).
    Favorites,
    /// Active notes inside notebooks belonging to `stack`.
    Stack(String),
    /// Active notes inside notebooks owned by `owner_name`.
    JoinedOwner(String),
    /// Active notes with tag `tag` (or nested `tag/*` when `include_subtags` is true).
    Tag {
        /// Exact tag title to match.
        tag: String,
        /// Include nested `tag/*` descendant tags.
        include_subtags: bool,
    },
    /// Active notes individually shared/joined OR inside notebooks not owned by `owner_name`.
    SharedNotes {
        /// Current user's display name excluded from joined notebook matches.
        owner_name: String,
    },
}

/// SQLite-backed implementation of [`NoteStore`] with WAL journaling and FTS5 search.
pub struct SqliteNoteStore {
    pub(crate) conn: Mutex<Connection>,
    pub(crate) blobs: Option<Arc<FsBlobStore>>,
    pub(crate) file_backed: bool,
    pub(crate) search_index_enabled: bool,
    pub(crate) search_attachment: AtomicBool,
    pub(crate) files_fts_non_empty: AtomicBool,
    pub(crate) cached_data_version: AtomicI64,
    pub(crate) search_index: RwLock<Option<NoteSearchIndex>>,
}

impl SqliteNoteStore {
    /// Opens (or creates) a WAL-mode SQLite database at `db_path` and runs migrations.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] or [`StorageError::Io`] if opening or migration fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_storage::sqlite_store::SqliteNoteStore;
    /// use ds_types::NoteStore;
    ///
    /// let store = SqliteNoteStore::open_in_memory().unwrap();
    /// assert!(store.list_notebooks().unwrap().is_empty());
    /// ```
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = db_path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path).map_err(db_err)?;
        configure_connection(&conn, true)?;
        run_migrations(&mut conn)?;
        Self::from_configured_conn(conn, true)
    }

    /// Opens an in-memory SQLite database with migrations applied (for tests and previews).
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if SQLite initialization or migration fails.
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let mut conn = Connection::open_in_memory().map_err(db_err)?;
        configure_connection(&conn, false)?;
        run_migrations(&mut conn)?;
        Self::from_configured_conn(conn, false)
    }

    fn from_configured_conn(conn: Connection, file_backed: bool) -> Result<Self, StorageError> {
        let search_att = load_search_attachment_flag(&conn)?;
        let files_fts = has_any_files_fts(&conn)?;
        let dv = if file_backed {
            query_data_version(&conn)?
        } else {
            0
        };
        Ok(Self {
            conn: Mutex::new(conn),
            blobs: None,
            file_backed,
            search_index_enabled: true,
            search_attachment: AtomicBool::new(search_att),
            files_fts_non_empty: AtomicBool::new(files_fts),
            cached_data_version: AtomicI64::new(dv),
            search_index: RwLock::new(None),
        })
    }

    /// Attaches an [`FsBlobStore`] so note saves and permanent deletes sync local blob files.
    #[must_use]
    pub fn with_blob_store(mut self, blobs: Arc<FsBlobStore>) -> Self {
        self.blobs = Some(blobs);
        self
    }

    /// Enables or disables the in-memory inverted search index (useful for one-shot CLI invocations).
    #[must_use]
    pub fn with_search_index_enabled(mut self, enabled: bool) -> Self {
        self.search_index_enabled = enabled;
        if !enabled {
            *self.search_index.write() = None;
        }
        self
    }

    pub(crate) fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        self.conn
            .lock()
            .map_err(|e| StorageError::Database(format!("sqlite connection lock poisoned: {e}")))
    }

    pub(crate) fn has_live_search_index(&self) -> bool {
        self.search_index_enabled && self.search_index.read().is_some()
    }

    pub(crate) fn ensure_search_index_guard<'a>(
        &'a self,
        conn: &Connection,
    ) -> Result<Option<RwLockReadGuard<'a, Option<NoteSearchIndex>>>, StorageError> {
        if !self.search_index_enabled {
            return Ok(None);
        }
        {
            let guard = self.search_index.read();
            if let Some(ref idx) = *guard {
                if !self.file_backed {
                    return Ok(Some(guard));
                }
                let dv = query_data_version(conn)?;
                if idx.synced_data_version == dv {
                    return Ok(Some(guard));
                }
            }
        }
        let mut wguard = self.search_index.write();
        let dv = if self.file_backed {
            query_data_version(conn)?
        } else {
            0
        };
        let needs_rebuild = match wguard.as_ref() {
            Some(idx) => self.file_backed && idx.synced_data_version != dv,
            None => true,
        };
        if needs_rebuild {
            let search_att = load_search_attachment_flag(conn)?;
            let has_files = has_any_files_fts(conn)?;
            self.search_attachment
                .store(search_att, AtomicOrdering::Release);
            self.files_fts_non_empty
                .store(has_files, AtomicOrdering::Release);
            self.cached_data_version.store(dv, AtomicOrdering::Release);
            *wguard = Some(NoteSearchIndex::build_from_conn(conn, dv)?);
        }
        Ok(Some(RwLockWriteGuard::downgrade(wguard)))
    }

    pub(crate) fn apply_index_after_write(
        &self,
        conn: &Connection,
        op: impl FnOnce(&mut NoteSearchIndex),
    ) {
        if !self.search_index_enabled {
            return;
        }
        let mut guard = self.search_index.write();
        if let Some(ref mut idx) = *guard {
            if self.file_backed {
                let dv = query_data_version(conn).unwrap_or(idx.synced_data_version);
                if dv != idx.synced_data_version {
                    *guard = None;
                    return;
                }
            }
            op(idx);
        }
    }

    pub(crate) fn invalidate_search_index_under_conn(
        &self,
        conn: &Connection,
        refresh_files_fts: bool,
    ) {
        if self.search_index_enabled {
            *self.search_index.write() = None;
        }
        if refresh_files_fts && let Ok(has) = has_any_files_fts(conn) {
            self.files_fts_non_empty.store(has, AtomicOrdering::Release);
        }
    }

    pub(crate) fn apply_note_upsert_to_index(
        &self,
        conn: &Connection,
        note: &Note,
        outcome: &UpsertNoteOutcome,
    ) {
        if let Some(ref toks) = outcome.pre_tokenized {
            let tok_refs = [
                toks[0].as_str(),
                toks[1].as_str(),
                toks[2].as_str(),
                toks[3].as_str(),
            ];
            let mut files_non_empty_after = None;
            self.apply_index_after_write(conn, |idx| {
                idx.upsert_note(
                    outcome.note_row_id,
                    note,
                    outcome.sorted_tags.clone(),
                    outcome.att_count,
                    tok_refs,
                    &outcome.removed_files,
                );
                if !outcome.removed_files.is_empty() {
                    files_non_empty_after = Some(idx.has_files_fts_entries());
                }
            });
            if let Some(flag) = files_non_empty_after {
                self.files_fts_non_empty
                    .store(flag, AtomicOrdering::Release);
            } else if !outcome.removed_files.is_empty()
                && let Ok(has) = has_any_files_fts(conn)
            {
                self.files_fts_non_empty.store(has, AtomicOrdering::Release);
            }
        } else if !outcome.removed_files.is_empty()
            && let Ok(has) = has_any_files_fts(conn)
        {
            self.files_fts_non_empty.store(has, AtomicOrdering::Release);
        }
    }

    /// Pre-warms the in-memory inverted search index if enabled.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if reading SQLite fails.
    pub fn warm_search_index(&self) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        drop(self.ensure_search_index_guard(&conn)?);
        Ok(())
    }

    /// Searches notes and returns shared `Arc<NoteSummary>` handles without cloning note metadata.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite or the search index fails.
    pub fn search_notes_shared(
        &self,
        query: &SearchQuery,
    ) -> Result<Vec<Arc<NoteSummary>>, StorageError> {
        let conn = self.lock_conn()?;
        if let Some(guard) = self.ensure_search_index_guard(&conn)? {
            let idx = guard.as_ref().expect("index initialized");
            let search_att = self.search_attachment.load(AtomicOrdering::Acquire);
            return idx.search_summaries_shared(&conn, query, search_att);
        }
        let res = self.execute_direct_sql_under_conn(&conn, query, None)?;
        Ok(res.into_iter().map(Arc::new).collect())
    }

    /// Searches notes directly via SQLite FTS5 bypassing the in-memory index, with optional `LIMIT`.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    pub fn search_notes_direct_sql(
        &self,
        query: &SearchQuery,
        limit: Option<usize>,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let conn = self.lock_conn()?;
        self.execute_direct_sql_under_conn(&conn, query, limit)
    }

    /// Pre-optimization legacy SQLite search path exposed strictly for before/after benchmarks.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    #[doc(hidden)]
    pub fn search_notes_legacy_baseline(
        &self,
        query: &SearchQuery,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let conn = self.lock_conn()?;
        crate::sqlite_search::execute_legacy_search_sql_for_bench(&conn, query)
    }

    pub(crate) fn execute_direct_sql_under_conn(
        &self,
        conn: &Connection,
        query: &SearchQuery,
        limit: Option<usize>,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        if self.file_backed {
            let dv = query_data_version(conn)?;
            if dv != self.cached_data_version.load(AtomicOrdering::Acquire) {
                let search_att = load_search_attachment_flag(conn)?;
                let has_files = has_any_files_fts(conn)?;
                self.search_attachment
                    .store(search_att, AtomicOrdering::Release);
                self.files_fts_non_empty
                    .store(has_files, AtomicOrdering::Release);
                self.cached_data_version.store(dv, AtomicOrdering::Release);
            }
        }
        execute_search_sql(
            conn,
            query,
            self.search_attachment.load(AtomicOrdering::Acquire),
            self.files_fts_non_empty.load(AtomicOrdering::Acquire),
            limit,
        )
    }

    /// Returns the object IDs of all archived notebooks without running note count aggregations.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    pub fn archived_notebook_ids(&self) -> Result<HashSet<ObjectId>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare_cached("SELECT object_id FROM notebook WHERE archive != 0")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        let mut out = HashSet::new();
        for row in rows {
            out.insert(ObjectId::from(row.map_err(db_err)?));
        }
        Ok(out)
    }

    /// Returns the subset of `note_ids` that are encrypted by flag, ciphertext prefix, or blob content.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    pub fn encrypted_note_ids_among(
        &self,
        note_ids: &[&str],
    ) -> Result<HashSet<ObjectId>, StorageError> {
        const CHUNK_SIZE: usize = 900;
        let mut out = HashSet::new();
        if note_ids.is_empty() {
            return Ok(out);
        }
        let mut blob_candidates = Vec::new();
        {
            let conn = self.lock_conn()?;
            for chunk in note_ids.chunks(CHUNK_SIZE) {
                let mut placeholders = String::with_capacity(chunk.len() * 4);
                for idx in 1..=chunk.len() {
                    if idx > 1 {
                        placeholders.push_str(", ");
                    }
                    let _ = write!(placeholders, "?{idx}");
                }
                let sql = format!(
                    "SELECT object_id,
                            (encrypt != 0
                             OR substr(ltrim(content, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1'
                             OR substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1') AS is_enc,
                            (encrypt = 0 AND content = '' AND empty = 0) AS needs_blob
                     FROM note
                     WHERE object_id IN ({placeholders})
                       AND (
                           encrypt != 0
                           OR substr(ltrim(content, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1'
                           OR substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1'
                           OR (encrypt = 0 AND content = '' AND empty = 0)
                       )"
                );
                let has_blobs = self.blobs.is_some();
                let mut collect_chunk =
                    |stmt: &mut rusqlite::Statement<'_>| -> Result<(), StorageError> {
                        let mut rows = stmt
                            .query(params_from_iter(chunk.iter().copied()))
                            .map_err(db_err)?;
                        while let Some(row) = rows.next().map_err(db_err)? {
                            let oid_str: String = row.get(0).map_err(db_err)?;
                            let is_enc: bool = row.get::<_, i64>(1).map_err(db_err)? != 0;
                            let needs_blob: bool = row.get::<_, i64>(2).map_err(db_err)? != 0;
                            let oid = ObjectId::from(oid_str);
                            if is_enc {
                                out.insert(oid);
                            } else if needs_blob && has_blobs {
                                blob_candidates.push(oid);
                            }
                        }
                        Ok(())
                    };
                if chunk.len() <= 32 {
                    let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                    collect_chunk(&mut stmt)?;
                } else {
                    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
                    collect_chunk(&mut stmt)?;
                }
            }
        }
        if let Some(ref blobs) = self.blobs {
            for id in blob_candidates {
                if let Ok(bytes) = blobs.get_note_content(&id)
                    && let Ok(html) = std::str::from_utf8(&bytes)
                    && is_salted_ciphertext_str(html)
                {
                    out.insert(id);
                }
            }
        }
        Ok(out)
    }

    /// Creates or updates a notebook record and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    pub fn save_notebook(&self, nb: &Notebook, enqueue_sync: bool) -> Result<(), StorageError> {
        <Self as NoteStore>::save_notebook(self, nb, enqueue_sync)
    }

    /// Deletes a notebook record (and child notes/blobs) and optionally enqueues a sync action.
    ///
    /// # Errors
    /// Returns [`StorageError::NotFound`] if the notebook does not exist, or [`StorageError::Database`].
    pub fn delete_notebook(
        &self,
        notebook_id: &ObjectId,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        <Self as NoteStore>::delete_notebook(self, notebook_id, enqueue_sync)
    }

    /// Saves a note with orthogonal local-snapshot, baseline, and conflict-resolution controls.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence or optional queue insertion fails.
    pub(crate) fn save_note_inner(
        &self,
        note: &Note,
        record_snapshot: bool,
        sync_ver: Option<Option<&str>>,
        force_ver: bool,
        update_sync_base: bool,
        extra_deleted_attachments: &[String],
    ) -> Result<SavedNoteMeta, StorageError> {
        let mut conn = self.lock_conn()?;
        let capture = self.has_live_search_index();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let (outcome, queue_id, effective) = save_note_in_tx(
            &tx,
            note,
            SaveNoteTxOptions {
                record_snapshot,
                sync_ver,
                force_ver,
                update_sync_base,
                update_sync_base_ver: false,
                extra_deleted_attachments,
                capture_index_fields: capture,
            },
        )?;
        tx.commit().map_err(db_err)?;
        self.apply_note_upsert_to_index(&conn, &effective, &outcome);
        drop(conn);
        sync_note_content_blob(self.blobs.as_ref(), &effective)?;
        apply_blob_cleanup(
            self.blobs.as_ref(),
            &BatchBlobEffects {
                deleted_file_ids: outcome.removed_files,
                ..BatchBlobEffects::default()
            },
        )?;
        Ok(SavedNoteMeta {
            queue_id: queue_id.unwrap_or(0),
            object_id: effective.object_id,
            parent_id: effective.parent_id,
            remote_object_id: effective.remote_object_id,
            ver: effective.ver,
        })
    }

    /// Saves a note update locally (without enqueueing sync) after recording a local version snapshot.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    pub fn save_note_with_local_snapshot(&self, note: &Note) -> Result<(), StorageError> {
        self.save_note_inner(note, true, None, false, false, &[])
            .map(|_| ())
    }

    /// Saves a note revision with explicit conflict-check metadata and returns the sync queue ID.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence or queue insertion fails.
    pub fn save_note_revision(
        &self,
        note: &Note,
        expected_remote_ver: Option<&str>,
    ) -> Result<i64, StorageError> {
        self.save_note_revision_meta(note, expected_remote_ver)
            .map(|meta| meta.queue_id)
    }

    /// Saves a note revision and returns authoritative post-remap identifiers and `ver`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence or queue insertion fails.
    pub fn save_note_revision_meta(
        &self,
        note: &Note,
        expected_remote_ver: Option<&str>,
    ) -> Result<SavedNoteMeta, StorageError> {
        self.save_note_inner(note, true, Some(expected_remote_ver), false, false, &[])
    }

    /// Saves a note revision while forcing `note.ver` as the optimistic concurrency token
    /// without advancing `note_sync_base` (used when an active dirty edit diverged from a pull).
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence or queue insertion fails.
    pub fn save_note_revision_forcing_ver(
        &self,
        note: &Note,
    ) -> Result<SavedNoteMeta, StorageError> {
        let expected = (!note.ver.is_empty()).then_some(note.ver.as_str());
        self.save_note_inner(note, true, Some(expected), true, false, &[])
    }

    /// Lists notes matching a scoped SQL filter with batch tag and attachment-count hydration.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    pub fn list_notes_in_scope(
        &self,
        scope: &NoteListScope,
        sort_by: NoteSortBy,
        direction: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        const SUMMARY_COLS: &str = "n.object_id, n.parent_id, n.title, n.brief, n.thumb_path, n.mtime, n.ctime, n.recycle, n.encrypt, n.archive";
        let conn = self.lock_conn()?;
        let order = order_clause(sort_by, direction);
        let mut out = Vec::new();
        let (bulk_parent, bulk_recycle) = match scope {
            NoteListScope::AllActive => {
                let sql = format!(
                    "SELECT {SUMMARY_COLS}
                     FROM note n
                     LEFT JOIN notebook nb ON nb.object_id = n.parent_id
                     WHERE n.recycle = 0 AND n.archive = 0 AND COALESCE(nb.archive, 0) = 0 {order}"
                );
                let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                let mut rows = stmt.query([]).map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    out.push(row_to_note_summary_base(row)?);
                }
                (None, Some(false))
            }
            NoteListScope::AllNonRecycled => {
                let sql = format!("SELECT {SUMMARY_COLS} FROM note n WHERE n.recycle = 0 {order}");
                let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                let mut rows = stmt.query([]).map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    out.push(row_to_note_summary_base(row)?);
                }
                (None, Some(false))
            }
            NoteListScope::RecycleBin => {
                let sql = format!("SELECT {SUMMARY_COLS} FROM note n WHERE n.recycle = 1 {order}");
                let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                let mut rows = stmt.query([]).map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    out.push(row_to_note_summary_base(row)?);
                }
                (None, Some(true))
            }
            NoteListScope::Notebook(nb_id) => {
                let sql = format!(
                    "SELECT {SUMMARY_COLS}
                     FROM note n
                     WHERE n.parent_id = ?1 AND n.recycle = 0 {order}"
                );
                let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                let mut rows = stmt.query(params![nb_id.as_str()]).map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    out.push(row_to_note_summary_base(row)?);
                }
                (Some(nb_id.as_str()), Some(false))
            }
            NoteListScope::Favorites => {
                let sql = format!(
                    "SELECT {SUMMARY_COLS}
                     FROM shortcut s
                     CROSS JOIN note n ON n.object_id = s.ref_object_id
                     WHERE s.category = 'note' AND n.recycle = 0 {order}"
                );
                let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                let mut rows = stmt.query([]).map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    out.push(row_to_note_summary_base(row)?);
                }
                (None, None)
            }
            NoteListScope::Stack(stack) => {
                let sql = format!(
                    "SELECT {SUMMARY_COLS}
                     FROM notebook nb
                     CROSS JOIN note n ON n.parent_id = nb.object_id
                     WHERE nb.stack = ?1 AND n.recycle = 0 {order}"
                );
                let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                let mut rows = stmt.query(params![stack.as_str()]).map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    out.push(row_to_note_summary_base(row)?);
                }
                (None, None)
            }
            NoteListScope::JoinedOwner(owner) => {
                let sql = format!(
                    "SELECT {SUMMARY_COLS}
                     FROM notebook nb
                     CROSS JOIN note n ON n.parent_id = nb.object_id
                     WHERE nb.owner_name = ?1 AND n.recycle = 0 {order}"
                );
                let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                let mut rows = stmt.query(params![owner.as_str()]).map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    out.push(row_to_note_summary_base(row)?);
                }
                (None, None)
            }
            NoteListScope::Tag {
                tag,
                include_subtags,
            } => {
                if *include_subtags {
                    // '/' is 0x2F and '0' is 0x30 in UTF-8/ASCII, so [tag/, tag0) matches
                    // exact `tag/*` descendants without LIKE wildcard escaping bugs.
                    let lower = format!("{tag}/");
                    let upper = format!("{tag}0");
                    let sql = format!(
                        "WITH tagged(oid) AS (
                             SELECT DISTINCT m.note_object_id
                             FROM tag t
                             INNER JOIN mapper_tag_note m ON m.tag_id = t.tag_id
                             WHERE t.title = ?1 OR (t.title >= ?2 AND t.title < ?3)
                         )
                         SELECT {SUMMARY_COLS}
                         FROM tagged
                         CROSS JOIN note n ON n.object_id = tagged.oid
                         WHERE n.recycle = 0 {order}"
                    );
                    let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                    let mut rows = stmt
                        .query(params![tag.as_str(), lower.as_str(), upper.as_str()])
                        .map_err(db_err)?;
                    while let Some(row) = rows.next().map_err(db_err)? {
                        out.push(row_to_note_summary_base(row)?);
                    }
                } else {
                    let sql = format!(
                        "WITH tagged(oid) AS (
                             SELECT DISTINCT m.note_object_id
                             FROM tag t
                             INNER JOIN mapper_tag_note m ON m.tag_id = t.tag_id
                             WHERE t.title = ?1
                         )
                         SELECT {SUMMARY_COLS}
                         FROM tagged
                         CROSS JOIN note n ON n.object_id = tagged.oid
                         WHERE n.recycle = 0 {order}"
                    );
                    let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                    let mut rows = stmt.query(params![tag.as_str()]).map_err(db_err)?;
                    while let Some(row) = rows.next().map_err(db_err)? {
                        out.push(row_to_note_summary_base(row)?);
                    }
                }
                (None, None)
            }
            NoteListScope::SharedNotes { owner_name } => {
                let sql = format!(
                    "SELECT {SUMMARY_COLS}
                     FROM note n
                     LEFT JOIN notebook nb ON nb.object_id = n.parent_id
                     WHERE n.recycle = 0
                       AND (n.individual_shared = 1
                            OR n.individual_joined = 1
                            OR (nb.object_id IS NOT NULL AND nb.owner_name != ?1)) {order}"
                );
                let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
                let mut rows = stmt.query(params![owner_name.as_str()]).map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    out.push(row_to_note_summary_base(row)?);
                }
                (None, None)
            }
        };
        hydrate_note_summaries(&conn, &mut out, bulk_parent, bulk_recycle)?;
        Ok(out)
    }

    /// Lists notes across all notebooks (optionally including archived notebooks).
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if the query fails.
    pub fn list_all_notes(
        &self,
        include_archive: bool,
        recycle: bool,
        sort_by: NoteSortBy,
        direction: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let conn = self.lock_conn()?;
        let order = order_clause(sort_by, direction);
        let archive_clause = if include_archive {
            ""
        } else {
            " AND n.archive = 0"
        };
        let sql = format!(
            "SELECT n.object_id, n.parent_id, n.title, n.brief, n.thumb_path,
                    n.mtime, n.ctime, n.recycle, n.encrypt, n.archive
             FROM note n
             WHERE n.recycle = ?1 {archive_clause} {order}"
        );
        let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
        let mut rows = stmt.query(params![i64::from(recycle)]).map_err(db_err)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            out.push(row_to_note_summary_base(row)?);
        }
        hydrate_note_summaries(&conn, &mut out, None, Some(recycle))?;
        Ok(out)
    }

    /// Lists active notes matching a tag title (optionally including nested `tag/*` sub-tags).
    ///
    /// # Errors
    /// Returns [`StorageError`] if querying fails.
    pub fn list_notes_by_tag(
        &self,
        tag_title: &str,
        include_subtags: bool,
        sort_by: NoteSortBy,
        direction: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let mut summaries = self.search_notes(&SearchQuery {
            tags: vec![tag_title.to_owned()],
            include_subtags,
            include_archive: true,
            ..SearchQuery::default()
        })?;
        sort_summaries(&mut summaries, sort_by, direction);
        Ok(summaries)
    }

    /// Creates or updates a smart notebook definition.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    pub fn save_smart_notebook(
        &self,
        smart: &SmartNotebook,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        <Self as NoteStore>::save_smart_notebook(self, smart, enqueue_sync)
    }

    /// Deletes a smart notebook definition by `smart_id`.
    ///
    /// # Errors
    /// Returns [`StorageError::NotFound`] if missing, or [`StorageError::Database`].
    pub fn delete_smart_notebook(
        &self,
        smart_id: &ObjectId,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        <Self as NoteStore>::delete_smart_notebook(self, smart_id, enqueue_sync)
    }

    /// Evaluates a saved [`SmartNotebook`] query against local SQLite + FTS5.
    ///
    /// # Errors
    /// Returns [`StorageError::NotFound`] if the smart notebook does not exist, or [`StorageError`].
    pub fn evaluate_smart_notebook(
        &self,
        smart_id: &ObjectId,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let parsed = {
            let conn = self.lock_conn()?;
            let raw: Option<String> = conn
                .prepare_cached("SELECT query FROM smart_notebook WHERE object_id = ?1")
                .map_err(db_err)?
                .query_row(params![smart_id.as_str()], |row| row.get(0))
                .optional()
                .map_err(db_err)?;

            let query_json = raw.ok_or_else(|| {
                StorageError::NotFound(format!("smart notebook '{}'", smart_id.as_str()))
            })?;
            parse_smart_query(&query_json)?
        };
        self.search_notes(&parsed)
    }

    /// Saves or updates a pinned sidebar shortcut.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    pub fn save_shortcut(
        &self,
        shortcut: &Shortcut,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        <Self as NoteStore>::save_shortcut(self, shortcut, enqueue_sync)
    }

    /// Removes a shortcut by referenced object ID.
    ///
    /// # Errors
    /// Returns [`StorageError`] if deletion fails.
    pub fn delete_shortcut(
        &self,
        ref_object_id: &str,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        <Self as NoteStore>::delete_shortcut(self, ref_object_id, "", enqueue_sync)
    }

    /// Deletes a to-do task by `todo_id`.
    ///
    /// # Errors
    /// Returns [`StorageError::NotFound`] if the task does not exist, or [`StorageError::Database`].
    pub fn delete_todo(&self, todo_id: &ObjectId, enqueue_sync: bool) -> Result<(), StorageError> {
        <Self as NoteStore>::delete_todo(self, todo_id, enqueue_sync)
    }

    /// Lists up to `limit` locally captured pre-edit snapshots for `note_id`, newest first.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying fails.
    pub fn list_local_note_versions(
        &self,
        note_id: &ObjectId,
        limit: usize,
    ) -> Result<Vec<LocalNoteVersion>, StorageError> {
        let conn = self.lock_conn()?;
        list_local_versions_in_conn(&conn, note_id, limit)
    }

    /// Loads a single locally captured pre-edit snapshot by row ID.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying fails.
    pub fn get_local_note_version(
        &self,
        version_id: i64,
    ) -> Result<Option<LocalNoteVersion>, StorageError> {
        let conn = self.lock_conn()?;
        get_local_version_in_conn(&conn, version_id)
    }

    /// Indexes extracted attachment text into `files_fts` for full-text attachment search.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if updating `files_fts` fails.
    pub fn index_attachment_text(
        &self,
        file_id: &ObjectId,
        parent_id: &ObjectId,
        md5: &str,
        text: &str,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let file_row_id: Option<i64> = tx
            .prepare_cached("SELECT id FROM file WHERE file_id = ?1")
            .map_err(db_err)?
            .query_row(params![file_id.as_str()], |row| row.get(0))
            .optional()
            .map_err(db_err)?;
        if let Some(row_id) = file_row_id {
            tx.prepare_cached("DELETE FROM files_fts WHERE rowid = ?1")
                .map_err(db_err)?
                .execute(params![row_id])
                .map_err(db_err)?;
        } else {
            tx.prepare_cached("DELETE FROM files_fts WHERE file_id = ?1")
                .map_err(db_err)?
                .execute(params![file_id.as_str()])
                .map_err(db_err)?;
        }
        let tokenized = fts5::pre_tokenize(text);
        let inserted_row_id = if !tokenized.is_empty() {
            if let Some(row_id) = file_row_id {
                tx.prepare_cached(
                    "INSERT INTO files_fts (rowid, file_id, parent_id, md5, text) VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(db_err)?
                .execute(params![row_id, file_id.as_str(), parent_id.as_str(), md5, tokenized])
                .map_err(db_err)?;
                Some(row_id)
            } else {
                tx.prepare_cached(
                    "INSERT INTO files_fts (file_id, parent_id, md5, text) VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(db_err)?
                .execute(params![
                    file_id.as_str(),
                    parent_id.as_str(),
                    md5,
                    tokenized
                ])
                .map_err(db_err)?;
                Some(tx.last_insert_rowid())
            }
        } else {
            None
        };
        tx.commit().map_err(db_err)?;
        if let Some(fts_row_id) = inserted_row_id {
            self.files_fts_non_empty
                .store(true, AtomicOrdering::Release);
            self.apply_index_after_write(&conn, |idx| {
                idx.upsert_file_fts(fts_row_id, file_id, parent_id, &tokenized);
            });
        } else {
            let mut has_after = None;
            self.apply_index_after_write(&conn, |idx| {
                idx.upsert_file_fts(0, file_id, parent_id, "");
                has_after = Some(idx.has_files_fts_entries());
            });
            if let Some(flag) = has_after {
                self.files_fts_non_empty
                    .store(flag, AtomicOrdering::Release);
            } else if let Ok(has) = has_any_files_fts(&conn) {
                self.files_fts_non_empty.store(has, AtomicOrdering::Release);
            }
        }
        Ok(())
    }

    /// Lists all pending items in the offline sync queue in FIFO order.
    ///
    /// # Errors
    /// Returns [`StorageError`] if reading fails.
    pub fn list_pending_sync(&self) -> Result<Vec<SyncQueueItem>, StorageError> {
        let conn = self.lock_conn()?;
        sync_queue::list_all(&conn)
    }

    /// Returns the number of pending mutations in the sync queue.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if reading fails.
    pub fn sync_queue_len(&self) -> Result<usize, StorageError> {
        let conn = self.lock_conn()?;
        sync_queue::queue_len(&conn)
    }

    /// Removes first-run demo seed records and any sync queue rows referencing them.
    ///
    /// # Errors
    /// Returns [`StorageError`] if database or blob cleanup fails.
    pub fn purge_demo_seed_data(
        &self,
        nb_ids: &[&str],
        note_ids: &[&str],
        smart_ids: &[&str],
        todo_ids: &[&str],
    ) -> Result<bool, StorageError> {
        let (changed, effects) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            let res = crate::sqlite_batch::purge_demo_seed_data_in_tx(
                &tx, nb_ids, note_ids, smart_ids, todo_ids,
            )?;
            tx.commit().map_err(db_err)?;
            if res.0 {
                self.invalidate_search_index_under_conn(&conn, true);
            }
            res
        };
        crate::sqlite_batch::apply_blob_cleanup(self.blobs.as_ref(), &effects)?;
        Ok(changed)
    }

    /// Clears all cached notes, notebooks, tags, todos, and pending sync rows while preserving `meta` and `settings`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if database or blob cleanup fails.
    pub fn clear_account_data(&self) -> Result<(), StorageError> {
        let effects = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            let eff = crate::sqlite_batch::clear_account_data_in_tx(&tx)?;
            tx.commit().map_err(db_err)?;
            let dv = if self.file_backed {
                query_data_version(&conn).unwrap_or(0)
            } else {
                0
            };
            self.files_fts_non_empty
                .store(false, AtomicOrdering::Release);
            self.apply_index_after_write(&conn, |idx| idx.clear_to_empty(dv));
            eff
        };
        crate::sqlite_batch::apply_blob_cleanup(self.blobs.as_ref(), &effects)
    }

    /// Normalizes sentinel todo dates (`<= 0`) and restores `rw` perm for owned notes/notebooks.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] on SQLite error.
    pub fn repair_synced_metadata(&self, owner_uid: Option<i64>) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.prepare_cached(
            "UPDATE todo SET due_date = NULL WHERE due_date IS NOT NULL AND due_date <= 0",
        )
        .map_err(db_err)?
        .execute([])
        .map_err(db_err)?;
        tx.prepare_cached("UPDATE todo SET reminder_offset = NULL WHERE reminder_offset IS NOT NULL AND reminder_offset < 0")
            .map_err(db_err)?
            .execute([])
            .map_err(db_err)?;
        tx.prepare_cached("UPDATE todo SET parent_id = NULL WHERE parent_id = ''")
            .map_err(db_err)?
            .execute([])
            .map_err(db_err)?;
        if let Some(uid) = owner_uid.filter(|&u| u > 0) {
            tx.prepare_cached("UPDATE note SET perm = 'rw' WHERE owner = ?1 AND individual_joined = 0 AND perm = 'ro'")
                .map_err(db_err)?
                .execute(params![uid])
                .map_err(db_err)?;
            tx.prepare_cached("UPDATE notebook SET perm = 'rw' WHERE owner = ?1 AND perm = 'ro'")
                .map_err(db_err)?
                .execute(params![uid])
                .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }

    /// Returns whether `note_id` is encrypted by flag or `U2FsdGVkX1` ciphertext prefix.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    pub fn is_note_encrypted(&self, note_id: &ObjectId) -> Result<bool, StorageError> {
        let row: Option<(i64, String, String, i64)> = {
            let conn = self.lock_conn()?;
            conn.prepare_cached(
                "SELECT encrypt, content, brief, empty FROM note WHERE object_id = ?1",
            )
            .map_err(db_err)?
            .query_row(params![note_id.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .map_err(db_err)?
        };
        let Some((enc, content, brief, empty)) = row else {
            return Ok(false);
        };
        if enc != 0 || is_salted_ciphertext_str(&content) || is_salted_ciphertext_str(&brief) {
            return Ok(true);
        }
        if content.is_empty()
            && empty == 0
            && let Some(ref blobs) = self.blobs
            && let Ok(bytes) = blobs.get_note_content(note_id)
            && let Ok(html) = std::str::from_utf8(&bytes)
        {
            return Ok(is_salted_ciphertext_str(html));
        }
        Ok(false)
    }

    /// Returns the set of all encrypted note IDs (by flag or `U2FsdGVkX1` ciphertext prefix).
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    pub fn encrypted_note_ids(&self) -> Result<HashSet<ObjectId>, StorageError> {
        let (mut out, blob_candidates) = {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare_cached(
                    "SELECT object_id FROM note
                     WHERE encrypt != 0
                        OR substr(ltrim(content, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1'
                        OR substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1'",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(db_err)?;
            let mut out = HashSet::new();
            for r in rows {
                out.insert(ObjectId::from(r.map_err(db_err)?));
            }
            let blob_candidates = if self.blobs.is_some() {
                let mut cstmt = conn
                    .prepare_cached(
                        "SELECT object_id FROM note
                         WHERE encrypt = 0 AND content = '' AND empty = 0
                           AND substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) != 'U2FsdGVkX1'",
                    )
                    .map_err(db_err)?;
                let crows = cstmt
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(db_err)?;
                crows
                    .map(|r| r.map(ObjectId::from))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(db_err)?
            } else {
                Vec::new()
            };
            (out, blob_candidates)
        };
        if let Some(ref blobs) = self.blobs {
            for id in blob_candidates {
                if let Ok(bytes) = blobs.get_note_content(&id)
                    && let Ok(html) = std::str::from_utf8(&bytes)
                    && is_salted_ciphertext_str(html)
                {
                    out.insert(id);
                }
            }
        }
        Ok(out)
    }

    /// Returns IDs of notes that are read-only, recycled, archived, or encrypted.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    pub(crate) fn list_non_writable_or_encrypted_note_ids_inner(
        &self,
    ) -> Result<HashSet<ObjectId>, StorageError> {
        let (mut out, blob_candidates) = {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare_cached(
                    "SELECT object_id FROM note
                     WHERE perm != 'rw' OR recycle != 0 OR archive != 0 OR encrypt != 0
                        OR substr(ltrim(content, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1'
                        OR substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1'",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(db_err)?;
            let mut out = HashSet::new();
            for r in rows {
                out.insert(ObjectId::from(r.map_err(db_err)?));
            }
            let blob_candidates = if self.blobs.is_some() {
                let mut cstmt = conn
                    .prepare_cached(
                        "SELECT object_id FROM note
                         WHERE perm = 'rw' AND recycle = 0 AND archive = 0
                           AND encrypt = 0 AND content = '' AND empty = 0
                           AND substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) != 'U2FsdGVkX1'",
                    )
                    .map_err(db_err)?;
                let crows = cstmt
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(db_err)?;
                crows
                    .map(|r| r.map(ObjectId::from))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(db_err)?
            } else {
                Vec::new()
            };
            (out, blob_candidates)
        };
        if let Some(ref blobs) = self.blobs {
            for id in blob_candidates {
                if let Ok(bytes) = blobs.get_note_content(&id)
                    && let Ok(html) = std::str::from_utf8(&bytes)
                    && is_salted_ciphertext_str(html)
                {
                    out.insert(id);
                }
            }
        }
        Ok(out)
    }

    /// Returns `(active_plain, trash_plain, encrypted_hidden)` note counts in a single SQL query.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if querying SQLite fails.
    pub fn note_status_counts(&self) -> Result<(usize, usize, usize), StorageError> {
        let ((active, trash, encrypted), blob_candidates) = {
            let conn = self.lock_conn()?;
            let counts: (i64, i64, i64) = conn
                .prepare_cached(
                    "SELECT
                        COALESCE(SUM(CASE WHEN recycle = 0 AND encrypt = 0
                            AND substr(ltrim(content, ' ' || char(9) || char(10) || char(13)), 1, 10) != 'U2FsdGVkX1'
                            AND substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) != 'U2FsdGVkX1' THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN recycle != 0 AND encrypt = 0
                            AND substr(ltrim(content, ' ' || char(9) || char(10) || char(13)), 1, 10) != 'U2FsdGVkX1'
                            AND substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) != 'U2FsdGVkX1' THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN encrypt != 0
                            OR substr(ltrim(content, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1'
                            OR substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) = 'U2FsdGVkX1' THEN 1 ELSE 0 END), 0)
                     FROM note",
                )
                .map_err(db_err)?
                .query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(db_err)?;
            let blob_candidates = if self.blobs.is_some() {
                let mut cstmt = conn
                    .prepare_cached(
                        "SELECT object_id, recycle FROM note
                         WHERE encrypt = 0 AND content = '' AND empty = 0
                           AND substr(ltrim(brief, ' ' || char(9) || char(10) || char(13)), 1, 10) != 'U2FsdGVkX1'",
                    )
                    .map_err(db_err)?;
                let crows = cstmt
                    .query_map([], |row| {
                        Ok((
                            ObjectId::from(row.get::<_, String>(0)?),
                            row.get::<_, i64>(1)? != 0,
                        ))
                    })
                    .map_err(db_err)?;
                crows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
            } else {
                Vec::new()
            };
            (counts, blob_candidates)
        };
        let mut active = usize::try_from(active.max(0)).unwrap_or(0);
        let mut trash = usize::try_from(trash.max(0)).unwrap_or(0);
        let mut encrypted = usize::try_from(encrypted.max(0)).unwrap_or(0);
        if let Some(ref blobs) = self.blobs {
            for (id, is_trash) in blob_candidates {
                if let Ok(bytes) = blobs.get_note_content(&id)
                    && let Ok(html) = std::str::from_utf8(&bytes)
                    && is_salted_ciphertext_str(html)
                {
                    if is_trash {
                        trash = trash.saturating_sub(1);
                    } else {
                        active = active.saturating_sub(1);
                    }
                    encrypted += 1;
                }
            }
        }
        Ok((active, trash, encrypted))
    }
}

fn is_salted_ciphertext_str(s: &str) -> bool {
    s.trim_start().starts_with("U2FsdGVkX1")
}

fn query_data_version(conn: &Connection) -> Result<i64, StorageError> {
    conn.prepare_cached("PRAGMA data_version")
        .map_err(db_err)?
        .query_row([], |row| row.get::<_, i64>(0))
        .map_err(db_err)
}

fn configure_connection(conn: &Connection, file_backed: bool) -> Result<(), StorageError> {
    if file_backed {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(db_err)?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(db_err)?;
        conn.pragma_update(None, "mmap_size", 67_108_864_i64)
            .map_err(db_err)?;
    }
    conn.pragma_update(None, "cache_size", -16_000_i64)
        .map_err(db_err)?;
    conn.pragma_update(None, "temp_store", "MEMORY")
        .map_err(db_err)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(db_err)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))
        .map_err(db_err)?;
    conn.set_prepared_statement_cache_capacity(128);
    Ok(())
}

fn cmp_ignore_case(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (&ba, &bb) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
            let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
        return a.len().cmp(&b.len());
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

fn sort_summaries(items: &mut [NoteSummary], sort_by: NoteSortBy, direction: SortDirection) {
    items.sort_by(|a, b| {
        let ord = match sort_by {
            NoteSortBy::Title => cmp_ignore_case(&a.title, &b.title),
            NoteSortBy::Ctime => a.ctime.cmp(&b.ctime),
            NoteSortBy::Mtime => a.mtime.cmp(&b.mtime),
        };
        match direction {
            SortDirection::Asc => ord,
            SortDirection::Desc => ord.reverse(),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::SqliteNoteStore;

    #[test]
    fn open_applies_wal_performance_pragmas() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SqliteNoteStore::open(tmp.path().join("perf.db")).unwrap();
        let conn = store.lock_conn().unwrap();
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        let sync: i64 = conn
            .pragma_query_value(None, "synchronous", |r| r.get(0))
            .unwrap();
        let cache: i64 = conn
            .pragma_query_value(None, "cache_size", |r| r.get(0))
            .unwrap();
        let temp: i64 = conn
            .pragma_query_value(None, "temp_store", |r| r.get(0))
            .unwrap();
        let mmap: i64 = conn
            .pragma_query_value(None, "mmap_size", |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
        assert_eq!(sync, 1);
        assert_eq!(cache, -16_000);
        assert_eq!(temp, 2);
        assert_eq!(mmap, 67_108_864);
    }
}
