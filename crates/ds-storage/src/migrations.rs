//! Versioned SQLite schema migrations for `ds-storage`.
//!
//! Creates and evolves the local persistence schema (`meta`, `notebook`, `note`,
//! `file`, `shortcut`, `tag`, `mapper_tag_note`, `todo`, `smart_notebook`,
//! `sync`, `tls_pins`, `settings`) along with FTS5 virtual tables (`notes_fts`,
//! `files_fts`) and orphan-tag cleanup triggers.

use ds_types::StorageError;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

/// Latest SQLite schema version applied by [`run_migrations`].
pub const CURRENT_SCHEMA_VERSION: u32 = 11;

const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS notebook (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    object_id TEXT UNIQUE NOT NULL,
    remote_object_id TEXT UNIQUE,
    title TEXT NOT NULL,
    owner INTEGER NOT NULL DEFAULT -1,
    owner_name TEXT NOT NULL DEFAULT '',
    acl TEXT,
    ver TEXT NOT NULL DEFAULT '',
    mtime INTEGER NOT NULL DEFAULT 0,
    ctime INTEGER NOT NULL DEFAULT 0,
    preset INTEGER NOT NULL DEFAULT 0,
    stack TEXT,
    archive INTEGER NOT NULL DEFAULT 0,
    perm TEXT NOT NULL DEFAULT 'rw'
);

CREATE TABLE IF NOT EXISTS note (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    object_id TEXT UNIQUE NOT NULL,
    remote_object_id TEXT UNIQUE,
    source_url TEXT,
    latitude REAL,
    longitude REAL,
    location TEXT,
    title TEXT NOT NULL,
    thumb TEXT,
    thumb_path TEXT,
    thumb_url TEXT,
    brief TEXT NOT NULL DEFAULT '',
    content TEXT NOT NULL DEFAULT '',
    owner INTEGER NOT NULL DEFAULT -1,
    owner_name TEXT NOT NULL DEFAULT '',
    commit_msg TEXT,
    acl TEXT,
    perm TEXT NOT NULL DEFAULT 'rw',
    ver TEXT NOT NULL DEFAULT '',
    mtime INTEGER NOT NULL DEFAULT 0,
    ctime INTEGER NOT NULL DEFAULT 0,
    recycle INTEGER NOT NULL DEFAULT 0,
    encrypt INTEGER NOT NULL DEFAULT 0,
    token TEXT,
    individual_joined INTEGER NOT NULL DEFAULT 0,
    individual_shared INTEGER NOT NULL DEFAULT 0,
    archive INTEGER NOT NULL DEFAULT 0,
    empty INTEGER NOT NULL DEFAULT 0,
    parent_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS file (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file_id TEXT UNIQUE NOT NULL,
    remote_file_id TEXT,
    md5 TEXT NOT NULL DEFAULT '',
    path TEXT NOT NULL DEFAULT '',
    filename TEXT NOT NULL,
    size INTEGER NOT NULL DEFAULT 0,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    type TEXT NOT NULL DEFAULT 'application/octet-stream',
    ctime INTEGER NOT NULL DEFAULT 0,
    ref TEXT,
    pdf_ref TEXT,
    url TEXT,
    progress INTEGER NOT NULL DEFAULT 0,
    parent_id TEXT NOT NULL,
    encrypt INTEGER NOT NULL DEFAULT 0,
    extra TEXT
);

CREATE TABLE IF NOT EXISTS shortcut (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ref_object_id TEXT UNIQUE NOT NULL,
    owner INTEGER NOT NULL DEFAULT -1,
    owner_name TEXT NOT NULL DEFAULT '',
    category TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS tag (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tag_id TEXT UNIQUE NOT NULL,
    category TEXT NOT NULL DEFAULT 'tag',
    title TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS mapper_tag_note (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tag_id TEXT NOT NULL,
    note_object_id TEXT NOT NULL,
    UNIQUE (tag_id, note_object_id) ON CONFLICT REPLACE,
    FOREIGN KEY(tag_id) REFERENCES tag(tag_id) ON DELETE CASCADE ON UPDATE CASCADE,
    FOREIGN KEY(note_object_id) REFERENCES note(object_id) ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE TABLE IF NOT EXISTS todo (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    object_id TEXT UNIQUE NOT NULL,
    remote_object_id TEXT UNIQUE,
    title TEXT NOT NULL,
    done INTEGER NOT NULL DEFAULT 0,
    due_date INTEGER,
    priority INTEGER NOT NULL DEFAULT 0,
    reminder_offset INTEGER,
    note_id TEXT,
    new_add INTEGER NOT NULL DEFAULT 0,
    star INTEGER NOT NULL DEFAULT 0,
    parent_id TEXT,
    comment TEXT NOT NULL DEFAULT '',
    subtasks_json TEXT NOT NULL DEFAULT '[]'
);

CREATE TABLE IF NOT EXISTS smart_notebook (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    object_id TEXT UNIQUE NOT NULL,
    remote_object_id TEXT UNIQUE,
    title TEXT NOT NULL,
    owner INTEGER NOT NULL DEFAULT -1,
    owner_name TEXT NOT NULL DEFAULT '',
    acl TEXT,
    mtime INTEGER NOT NULL DEFAULT 0,
    ctime INTEGER NOT NULL DEFAULT 0,
    link_id TEXT UNIQUE,
    query TEXT NOT NULL,
    category TEXT NOT NULL DEFAULT '',
    perm TEXT NOT NULL DEFAULT 'rw'
);

CREATE TABLE IF NOT EXISTS sync (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    action TEXT NOT NULL,
    source TEXT NOT NULL,
    data TEXT NOT NULL,
    ctime INTEGER NOT NULL DEFAULT 0,
    retry_count INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);

CREATE TABLE IF NOT EXISTS tls_pins (
    host_port TEXT PRIMARY KEY,
    sha256_fingerprint TEXT NOT NULL,
    subject TEXT NOT NULL,
    trusted_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL
);
"#;

const MIGRATION_V2: &str = r#"
CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
    ref_object_id UNINDEXED,
    tag,
    title,
    content,
    location,
    tokenize = 'unicode61'
);

CREATE VIRTUAL TABLE IF NOT EXISTS files_fts USING fts5(
    file_id UNINDEXED,
    parent_id UNINDEXED,
    md5 UNINDEXED,
    text,
    tokenize = 'unicode61'
);

CREATE TRIGGER IF NOT EXISTS delete_tag
AFTER DELETE ON mapper_tag_note
BEGIN
    DELETE FROM tag
    WHERE tag_id NOT IN (SELECT DISTINCT tag_id FROM mapper_tag_note);
END;
"#;

const MIGRATION_V3: &str = r#"
CREATE INDEX IF NOT EXISTS idx_note_parent_recycle ON note(parent_id, recycle);
CREATE INDEX IF NOT EXISTS idx_note_remote_id ON note(remote_object_id);
CREATE INDEX IF NOT EXISTS idx_notebook_remote_id ON notebook(remote_object_id);
CREATE INDEX IF NOT EXISTS idx_file_parent ON file(parent_id);
CREATE INDEX IF NOT EXISTS idx_mapper_note ON mapper_tag_note(note_object_id);
CREATE INDEX IF NOT EXISTS idx_mapper_tag ON mapper_tag_note(tag_id);
CREATE INDEX IF NOT EXISTS idx_todo_note_id ON todo(note_id);
CREATE INDEX IF NOT EXISTS idx_sync_retry ON sync(next_retry_at, id);
"#;

const MIGRATION_V4: &str = r#"
CREATE INDEX IF NOT EXISTS idx_note_recycle_parent ON note(recycle, parent_id);
CREATE INDEX IF NOT EXISTS idx_note_recycle_object ON note(recycle, object_id);
CREATE INDEX IF NOT EXISTS idx_mapper_tag_note_cover ON mapper_tag_note(tag_id, note_object_id);
CREATE INDEX IF NOT EXISTS idx_notebook_stack_title ON notebook(stack, title COLLATE NOCASE);
"#;

const MIGRATION_V5: &str = r#"
DROP TRIGGER IF EXISTS delete_tag;
CREATE TRIGGER delete_tag
AFTER DELETE ON mapper_tag_note
BEGIN
    DELETE FROM tag
    WHERE tag_id = OLD.tag_id
      AND NOT EXISTS (SELECT 1 FROM mapper_tag_note WHERE tag_id = OLD.tag_id);
END;

DROP INDEX IF EXISTS idx_note_remote_id;
DROP INDEX IF EXISTS idx_notebook_remote_id;
DROP INDEX IF EXISTS idx_mapper_tag;

CREATE INDEX IF NOT EXISTS idx_tag_title ON tag(title);
CREATE INDEX IF NOT EXISTS idx_note_recycle_mtime ON note(recycle, mtime DESC);
CREATE INDEX IF NOT EXISTS idx_note_parent_recycle_mtime ON note(parent_id, recycle, mtime DESC);

CREATE TEMP TABLE _tmp_notes_fts AS
SELECT rowid AS old_rowid, ref_object_id, tag, title, content, location
FROM notes_fts;
DELETE FROM notes_fts;
INSERT INTO notes_fts(rowid, ref_object_id, tag, title, content, location)
SELECT n.id, t.ref_object_id, t.tag, t.title, t.content, t.location
FROM _tmp_notes_fts t
INNER JOIN note n ON n.object_id = t.ref_object_id
WHERE t.old_rowid = (
    SELECT MAX(t2.old_rowid) FROM _tmp_notes_fts t2 WHERE t2.ref_object_id = t.ref_object_id
);
DROP TABLE _tmp_notes_fts;

CREATE TEMP TABLE _tmp_files_fts AS
SELECT rowid AS old_rowid, file_id, parent_id, md5, text
FROM files_fts;
DELETE FROM files_fts;
INSERT INTO files_fts(rowid, file_id, parent_id, md5, text)
SELECT f.id, t.file_id, t.parent_id, t.md5, t.text
FROM _tmp_files_fts t
INNER JOIN file f ON f.file_id = t.file_id
WHERE t.old_rowid = (
    SELECT MAX(t2.old_rowid) FROM _tmp_files_fts t2 WHERE t2.file_id = t.file_id
);
INSERT INTO files_fts(file_id, parent_id, md5, text)
SELECT t.file_id, t.parent_id, t.md5, t.text
FROM _tmp_files_fts t
WHERE NOT EXISTS (SELECT 1 FROM file f WHERE f.file_id = t.file_id);
DROP TABLE _tmp_files_fts;
"#;

const MIGRATION_V6: &str = r#"
CREATE TABLE IF NOT EXISTS note_local_version (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    note_object_id TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    brief TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT '',
    device TEXT NOT NULL DEFAULT 'DS Note RS',
    mtime INTEGER NOT NULL DEFAULT 0,
    encrypt INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_note_local_version_note_mtime
    ON note_local_version(note_object_id, mtime DESC, id DESC);
"#;

const MIGRATION_V7: &str = r#"
CREATE TABLE IF NOT EXISTS ai_note_state (
    note_object_id TEXT NOT NULL,
    task_kind TEXT NOT NULL,
    status TEXT NOT NULL,
    note_mtime INTEGER NOT NULL DEFAULT 0,
    last_error TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (note_object_id, task_kind)
);
CREATE TABLE IF NOT EXISTS ai_job_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    note_object_id TEXT NOT NULL,
    task_kind TEXT NOT NULL,
    target_lang TEXT NOT NULL DEFAULT '',
    overwrite_target INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'queued',
    error_msg TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ai_job_active_unique
    ON ai_job_queue(note_object_id, task_kind, target_lang)
    WHERE status IN ('queued', 'running');
CREATE INDEX IF NOT EXISTS idx_ai_job_status_created
    ON ai_job_queue(status, created_at ASC, id ASC);
CREATE INDEX IF NOT EXISTS idx_ai_job_status_updated
    ON ai_job_queue(status, updated_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_ai_job_note_id
    ON ai_job_queue(note_object_id);
"#;

const MIGRATION_V8: &str = r#"
DROP INDEX IF EXISTS idx_ai_job_active_unique;
CREATE UNIQUE INDEX IF NOT EXISTS idx_ai_job_active_unique
    ON ai_job_queue(note_object_id, task_kind, target_lang, prompt_id, custom_instruction, overwrite_target)
    WHERE status IN ('queued', 'running');
"#;

const MIGRATION_V9: &str = r#"
CREATE TABLE IF NOT EXISTS note_sync_base (
    object_id TEXT PRIMARY KEY,
    ver TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    content TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    parent_id TEXT NOT NULL DEFAULT '',
    recycle INTEGER NOT NULL DEFAULT 0,
    source_url TEXT,
    location TEXT,
    encrypt INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS id_remap_log (
    local_id TEXT PRIMARY KEY,
    remote_id TEXT NOT NULL,
    remapped_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_sync_status_retry ON sync(status, next_retry_at, id);
"#;

const MIGRATION_V10: &str = r#"
CREATE INDEX IF NOT EXISTS idx_note_recycle_ctime ON note(recycle, ctime DESC);
CREATE INDEX IF NOT EXISTS idx_note_recycle_title ON note(recycle, title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_note_parent_recycle_ctime ON note(parent_id, recycle, ctime DESC);
CREATE INDEX IF NOT EXISTS idx_note_recycle_archive_mtime ON note(recycle, archive, mtime DESC);
CREATE INDEX IF NOT EXISTS idx_shortcut_category_ref ON shortcut(category, ref_object_id);
"#;

const MIGRATION_V11: &str = r#"
DROP INDEX IF EXISTS idx_note_recycle_ctime;
DROP INDEX IF EXISTS idx_note_parent_recycle_ctime;
DROP INDEX IF EXISTS idx_note_recycle_archive_mtime;
CREATE INDEX IF NOT EXISTS idx_note_recycle_ctime ON note(recycle, ctime);
CREATE INDEX IF NOT EXISTS idx_note_parent_recycle_ctime ON note(parent_id, recycle, ctime);
CREATE INDEX IF NOT EXISTS idx_note_parent_recycle_title ON note(parent_id, recycle, title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_note_recycle_archive_mtime ON note(recycle, archive, mtime);
CREATE INDEX IF NOT EXISTS idx_sync_source ON sync(source, id);
"#;

const MIGRATIONS: [(u32, &str); 11] = [
    (1, MIGRATION_V1),
    (2, MIGRATION_V2),
    (3, MIGRATION_V3),
    (4, MIGRATION_V4),
    (5, MIGRATION_V5),
    (6, MIGRATION_V6),
    (7, MIGRATION_V7),
    (8, MIGRATION_V8),
    (9, MIGRATION_V9),
    (10, MIGRATION_V10),
    (11, MIGRATION_V11),
];

/// Maps a `rusqlite::Error` into [`StorageError::Database`].
pub(crate) fn db_err(err: rusqlite::Error) -> StorageError {
    StorageError::Database(err.to_string())
}

/// Reads the current applied schema version from `meta` (or `0` on a fresh database).
///
/// # Errors
/// Returns [`StorageError::Database`] if SQLite rejects the metadata query.
pub fn current_schema_version(conn: &Connection) -> Result<u32, StorageError> {
    let meta_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='meta')",
            [],
            |row| row.get(0),
        )
        .map_err(db_err)?;

    if !meta_exists {
        return Ok(0);
    }

    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;

    match raw {
        Some(v) => v
            .parse::<u32>()
            .map_err(|e| StorageError::Database(format!("invalid schema_version '{v}': {e}"))),
        None => Ok(0),
    }
}

/// Applies all pending schema migrations up to [`CURRENT_SCHEMA_VERSION`] transactionally.
///
/// Safe to invoke repeatedly on already-migrated databases.
///
/// # Errors
/// Returns [`StorageError::Database`] if any migration statement or transaction commit fails.
///
/// # Examples
///
/// ```
/// use ds_storage::migrations::{CURRENT_SCHEMA_VERSION, current_schema_version, run_migrations};
/// use rusqlite::Connection;
///
/// let mut conn = Connection::open_in_memory().unwrap();
/// let applied = run_migrations(&mut conn).unwrap();
/// assert_eq!(applied, CURRENT_SCHEMA_VERSION);
/// assert_eq!(current_schema_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);
/// ```
pub fn run_migrations(conn: &mut Connection) -> Result<u32, StorageError> {
    let mut version = current_schema_version(conn)?;
    if version >= CURRENT_SCHEMA_VERSION {
        return Ok(version);
    }
    for (target_ver, sql) in MIGRATIONS {
        if version < target_ver {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            let current_in_tx = current_schema_version(&tx)?;
            if current_in_tx >= target_ver {
                version = current_in_tx;
                continue;
            }
            if target_ver == 8 {
                ensure_table_column(&tx, "ai_job_queue", "prompt_id", "TEXT NOT NULL DEFAULT ''")?;
                ensure_table_column(
                    &tx,
                    "ai_job_queue",
                    "custom_instruction",
                    "TEXT NOT NULL DEFAULT ''",
                )?;
            } else if target_ver == 9 {
                ensure_table_column(&tx, "sync", "revision", "INTEGER NOT NULL DEFAULT 1")?;
                ensure_table_column(&tx, "sync", "status", "TEXT NOT NULL DEFAULT 'pending'")?;
                ensure_table_column(&tx, "sync", "conflict_json", "TEXT")?;
            }
            tx.execute_batch(sql).map_err(db_err)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![target_ver.to_string()],
            )
            .map_err(db_err)?;
            tx.execute(&format!("PRAGMA user_version = {target_ver}"), [])
                .ok();
            tx.commit().map_err(db_err)?;
            version = target_ver;
        }
    }
    Ok(version)
}

fn ensure_table_column(
    tx: &rusqlite::Transaction<'_>,
    table_name: &str,
    column_name: &str,
    column_def: &str,
) -> Result<(), StorageError> {
    if !matches!(table_name, "ai_job_queue" | "sync") {
        return Err(StorageError::Database(format!(
            "unsupported migration table '{table_name}'"
        )));
    }
    let exists: bool = tx
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table_name}') WHERE name = ?1)"),
            params![column_name],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    if !exists {
        tx.execute_batch(&format!(
            "ALTER TABLE {table_name} ADD COLUMN {column_name} {column_def};"
        ))
        .map_err(db_err)?;
    }
    Ok(())
}
