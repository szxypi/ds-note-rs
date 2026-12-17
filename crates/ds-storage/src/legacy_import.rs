//! Strictly read-only importer for legacy Synology Note Station desktop data.
//!
//! Reads a legacy WebSQL SQLite database (`notestation`) and either Chromium's
//! HTML5 Persistent FileSystem (`File System/000/p/Paths/` LevelDB + numbered
//! backing files) or an unpacked directory layout (`note/<object_id>/content`,
//! `thumb.png`, `attachment/<file_id>`) using `SQLITE_OPEN_READ_ONLY`.

use crate::blob_store::FsBlobStore;
use crate::legacy_import_entities::{
    import_shortcuts, import_smart_notebooks, import_todos, read_legacy_files,
};
use crate::leveldb_paths::load_chromium_fs_map;
use crate::migrations::db_err;
use crate::sqlite_mappers::str_to_perm;
use crate::sqlite_store::SqliteNoteStore;
use chrono::{DateTime, NaiveDateTime};
use ds_types::{
    Attachment, BlobStore, Note, NoteStore, Notebook, ObjectId, OwnerInfo, StorageError,
};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// Input paths pointing to a legacy Note Station SQLite database and optional FS root.
#[derive(Debug, Clone)]
pub struct LegacySourcePaths {
    /// Path to the legacy SQLite database file (`SQLITE_OPEN_READ_ONLY`).
    pub sqlite_db_path: PathBuf,
    /// Optional root directory containing Chromium `File System/` or unpacked `note/` & `attachment/`.
    pub fs_root_dir: Option<PathBuf>,
}

/// Summary statistics returned by [`import_legacy_readonly`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyImportReport {
    /// Number of imported notebooks.
    pub notebooks: usize,
    /// Number of imported notes.
    pub notes: usize,
    /// Number of imported attachment metadata rows.
    pub attachments: usize,
    /// Number of imported to-do tasks.
    pub todos: usize,
    /// Number of imported shortcuts.
    pub shortcuts: usize,
    /// Number of imported smart notebooks.
    pub smart_notebooks: usize,
    /// Number of content, thumbnail, or attachment blobs copied into [`FsBlobStore`].
    pub blobs_copied: usize,
    /// Non-fatal warnings (for example missing optional tables or missing blob files).
    pub warnings: Vec<String>,
}

pub(crate) struct LegacyFsResolver<'a> {
    unpacked_root: Option<&'a Path>,
    leveldb_map: Option<HashMap<String, PathBuf>>,
}

impl<'a> LegacyFsResolver<'a> {
    fn open(fs_root: Option<&'a Path>) -> Self {
        let leveldb_map = fs_root.and_then(load_chromium_fs_map);
        Self {
            unpacked_root: fs_root,
            leveldb_map,
        }
    }

    pub(crate) fn resolve_file(&self, virtual_rel: &str) -> Option<PathBuf> {
        let trimmed = crate::leveldb_paths::sanitize_relative_subpath(virtual_rel, true)?;
        if let Some(ref map) = self.leveldb_map {
            let vkey = format!("/{trimmed}");
            if let Some(path) = map.get(&vkey)
                && fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
            {
                return Some(path.clone());
            }
        }
        if let Some(root) = self.unpacked_root {
            let fallback = root.join(&trimmed);
            if crate::leveldb_paths::is_regular_non_symlink_path_under(root, &fallback) {
                return Some(fallback);
            }
        }
        None
    }
}

/// Imports notebooks, notes, attachments, tags, shortcuts, todos, and smart notebooks
/// from a legacy Note Station SQLite database and optional FS root in strictly read-only mode.
///
/// # Errors
/// Returns [`StorageError`] if opening the legacy database or writing to the target store fails.
///
/// # Examples
///
/// ```
/// use ds_storage::blob_store::FsBlobStore;
/// use ds_storage::legacy_import::{LegacySourcePaths, import_legacy_readonly};
/// use ds_storage::sqlite_store::SqliteNoteStore;
///
/// let tmp = tempfile::tempdir().unwrap();
/// let legacy_db = tmp.path().join("legacy.sqlite");
/// {
///     let conn = rusqlite::Connection::open(&legacy_db).unwrap();
///     conn.execute_batch(
///         "CREATE TABLE notebook (object_id TEXT PRIMARY KEY, remote_object_id TEXT, title TEXT NOT NULL, owner INTEGER, owner_name TEXT, acl TEXT, ver TEXT, mtime INTEGER, ctime INTEGER, preset INTEGER, stack TEXT, archive INTEGER, perm TEXT);
///          INSERT INTO notebook (object_id, title) VALUES ('nb_1', 'Legacy NB');"
///     ).unwrap();
/// }
/// let target_store = SqliteNoteStore::open_in_memory().unwrap();
/// let target_blobs = FsBlobStore::new(tmp.path().join("target_blobs")).unwrap();
/// let report = import_legacy_readonly(
///     &LegacySourcePaths { sqlite_db_path: legacy_db, fs_root_dir: None },
///     &target_store,
///     &target_blobs,
/// ).unwrap();
/// assert_eq!(report.notebooks, 1);
/// ```
pub fn import_legacy_readonly(
    source: &LegacySourcePaths,
    target_store: &SqliteNoteStore,
    target_blobs: &FsBlobStore,
) -> Result<LegacyImportReport, StorageError> {
    let conn = Connection::open_with_flags(
        &source.sqlite_db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(db_err)?;

    let fs_resolver = LegacyFsResolver::open(source.fs_root_dir.as_deref());
    let mut report = LegacyImportReport::default();
    import_notebooks(&conn, target_store, &mut report)?;
    let tags_by_note = read_note_tags_map(&conn)?;
    let files_by_note = read_legacy_files(&conn, &fs_resolver, target_blobs, &mut report)?;
    import_notes(
        &conn,
        &fs_resolver,
        &tags_by_note,
        &files_by_note,
        target_store,
        target_blobs,
        &mut report,
    )?;
    import_shortcuts(&conn, target_store, &mut report)?;
    import_todos(&conn, target_store, &mut report)?;
    import_smart_notebooks(&conn, target_store, &mut report)?;

    Ok(report)
}

pub(crate) fn table_exists(conn: &Connection, table: &str) -> Result<bool, StorageError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )
    .map_err(db_err)
}

pub(crate) fn column_exists(
    conn: &Connection,
    table: &str,
    col: &str,
) -> Result<bool, StorageError> {
    let pragma = format!("PRAGMA table_info(\"{}\")", table.replace('"', "\"\""));
    let mut stmt = conn.prepare(&pragma).map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let name: String = row.get(1).map_err(db_err)?;
        if name == col {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn parse_legacy_timestamp(val: ValueRef<'_>) -> i64 {
    match val {
        ValueRef::Integer(i) => i,
        ValueRef::Real(f) => f as i64,
        ValueRef::Text(bytes) => {
            let Ok(s) = std::str::from_utf8(bytes) else {
                return 0;
            };
            let trimmed = s.trim();
            if let Ok(num) = trimmed.parse::<i64>() {
                return num;
            }
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return dt.timestamp();
            }
            if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
                return ndt.and_utc().timestamp();
            }
            0
        }
        _ => 0,
    }
}

fn import_notebooks(
    conn: &Connection,
    target_store: &SqliteNoteStore,
    report: &mut LegacyImportReport,
) -> Result<(), StorageError> {
    if !table_exists(conn, "notebook")? {
        report.warnings.push("legacy table 'notebook' missing".to_owned());
        return Ok(());
    }
    let has_perm = column_exists(conn, "notebook", "perm")?;
    let perm_col = if has_perm { "COALESCE(perm, 'rw')" } else { "'rw'" };
    let sql = format!(
        "SELECT object_id, remote_object_id, title, COALESCE(owner, -1), COALESCE(owner_name, ''),
                acl, COALESCE(ver, ''), mtime, ctime, COALESCE(preset, 0), stack,
                COALESCE(archive, 0), {perm_col}
         FROM notebook"
    );
    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let object_id: String = row.get(0).map_err(db_err)?;
        let remote: Option<String> = row.get(1).map_err(db_err)?;
        let mtime = parse_legacy_timestamp(row.get_ref(7).map_err(db_err)?);
        let ctime = parse_legacy_timestamp(row.get_ref(8).map_err(db_err)?);
        let perm_raw: String = row.get(12).map_err(db_err)?;
        let nb = Notebook {
            object_id: ObjectId::from(object_id),
            remote_object_id: remote.map(ObjectId::from),
            title: row.get(2).map_err(db_err)?,
            owner: OwnerInfo {
                uid: row.get(3).map_err(db_err)?,
                display_name: row.get(4).map_err(db_err)?,
            },
            acl: row.get(5).map_err(db_err)?,
            ver: row.get(6).map_err(db_err)?,
            mtime,
            ctime,
            preset: row.get::<_, i64>(9).map_err(db_err)? != 0,
            stack: row.get(10).map_err(db_err)?,
            archive: row.get::<_, i64>(11).map_err(db_err)? != 0,
            perm: str_to_perm(&perm_raw),
            items: 0,
        };
        target_store.save_notebook(&nb, false)?;
        report.notebooks += 1;
    }
    Ok(())
}

fn read_note_tags_map(conn: &Connection) -> Result<HashMap<String, Vec<String>>, StorageError> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    if !table_exists(conn, "tag")? || !table_exists(conn, "mapper_tag_note")? {
        return Ok(map);
    }
    let mut stmt = conn
        .prepare(
            "SELECT m.note_object_id, t.title
             FROM mapper_tag_note m
             INNER JOIN tag t ON t.tag_id = m.tag_id",
        )
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let note_id: String = row.get(0).map_err(db_err)?;
        let title: String = row.get(1).map_err(db_err)?;
        map.entry(note_id).or_default().push(title);
    }
    Ok(map)
}

fn import_notes(
    conn: &Connection,
    fs_resolver: &LegacyFsResolver<'_>,
    tags_by_note: &HashMap<String, Vec<String>>,
    files_by_note: &HashMap<String, BTreeMap<String, Attachment>>,
    target_store: &SqliteNoteStore,
    target_blobs: &FsBlobStore,
    report: &mut LegacyImportReport,
) -> Result<(), StorageError> {
    if !table_exists(conn, "note")? {
        report.warnings.push("legacy table 'note' missing".to_owned());
        return Ok(());
    }
    let mut stmt = conn
        .prepare(
            "SELECT object_id, remote_object_id, source_url, latitude, longitude, location,
                    title, thumb, thumb_path, thumb_url, COALESCE(brief, ''),
                    COALESCE(owner, -1), COALESCE(owner_name, ''), commit_msg, acl,
                    COALESCE(perm, 'rw'), COALESCE(ver, ''), mtime, ctime,
                    COALESCE(recycle, 0), COALESCE(encrypt, 0), token,
                    COALESCE(individual_joined, 0), COALESCE(individual_shared, 0),
                    COALESCE(archive, 0), COALESCE(empty, 0), parent_id
             FROM note",
        )
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let obj_str: String = row.get(0).map_err(db_err)?;
        let remote_str: Option<String> = row.get(1).map_err(db_err)?;
        let perm_str: String = row.get(15).map_err(db_err)?;
        let mtime = parse_legacy_timestamp(row.get_ref(17).map_err(db_err)?);
        let ctime = parse_legacy_timestamp(row.get_ref(18).map_err(db_err)?);
        let parent_str: String = row.get(26).map_err(db_err)?;
        let note_id = ObjectId::from(obj_str.clone());

        let mut content = String::new();
        let mut thumb_path: Option<String> = row.get(8).map_err(db_err)?;
        if let Some(content_file) = fs_resolver.resolve_file(&format!("note/{obj_str}/content")) {
            if let Some(bytes) = crate::leveldb_paths::read_regular_file_capped(
                &content_file,
                crate::leveldb_paths::MAX_LEGACY_BLOB_BYTES,
            ) && let Ok(html) = String::from_utf8(bytes)
            {
                target_blobs.put_note_content(&note_id, html.as_bytes())?;
                content = html;
                report.blobs_copied += 1;
            } else {
                report.warnings.push(format!("unreadable content for '{obj_str}'"));
            }
        }
        if let Some(thumb_file) = fs_resolver.resolve_file(&format!("note/{obj_str}/thumb.png"))
            && let Some(bytes) = crate::leveldb_paths::read_regular_file_capped(
                &thumb_file,
                crate::leveldb_paths::MAX_LEGACY_BLOB_BYTES,
            )
        {
            thumb_path = Some(target_blobs.put_thumb(&note_id, &bytes)?);
            report.blobs_copied += 1;
        }

        let note = Note {
            object_id: note_id,
            remote_object_id: remote_str.map(ObjectId::from),
            parent_id: ObjectId::from(parent_str),
            title: row.get(6).map_err(db_err)?,
            brief: row.get(10).map_err(db_err)?,
            content,
            thumb: row.get(7).map_err(db_err)?,
            thumb_path,
            thumb_url: row.get(9).map_err(db_err)?,
            source_url: row.get(2).map_err(db_err)?,
            latitude: row.get(3).map_err(db_err)?,
            longitude: row.get(4).map_err(db_err)?,
            location: row.get(5).map_err(db_err)?,
            owner: OwnerInfo {
                uid: row.get(11).map_err(db_err)?,
                display_name: row.get(12).map_err(db_err)?,
            },
            commit_msg: row.get(13).map_err(db_err)?,
            acl: row.get(14).map_err(db_err)?,
            perm: str_to_perm(&perm_str),
            ver: row.get(16).map_err(db_err)?,
            mtime,
            ctime,
            recycle: row.get::<_, i64>(19).map_err(db_err)? != 0,
            encrypt: row.get::<_, i64>(20).map_err(db_err)? != 0,
            token: row.get(21).map_err(db_err)?,
            individual_joined: row.get::<_, i64>(22).map_err(db_err)? != 0,
            individual_shared: row.get::<_, i64>(23).map_err(db_err)? != 0,
            archive: row.get::<_, i64>(24).map_err(db_err)? != 0,
            empty: row.get::<_, i64>(25).map_err(db_err)? != 0,
            tags: tags_by_note.get(&obj_str).cloned().unwrap_or_default(),
            attachments: files_by_note.get(&obj_str).cloned().unwrap_or_default(),
        };
        target_store.save_note(&note, false)?;
        report.notes += 1;
    }
    Ok(())
}
