//! Entity-level read-only import helpers for legacy Note Station files, shortcuts,
//! todos (with subtask nesting and `-1` sentinel filtering), and smart notebooks.

use crate::blob_store::FsBlobStore;
use crate::legacy_import::{
    LegacyFsResolver, LegacyImportReport, column_exists, parse_legacy_timestamp, table_exists,
};
use crate::migrations::db_err;
use crate::sqlite_mappers::{priority_from_i64, str_to_perm};
use crate::sqlite_store::SqliteNoteStore;
use ds_types::{
    Attachment, BlobStore, NoteStore, ObjectId, OwnerInfo, Shortcut, SmartNotebook, StorageError,
    Subtask, Todo,
};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap};

pub(crate) fn read_legacy_files(
    conn: &Connection,
    fs_resolver: &LegacyFsResolver<'_>,
    target_blobs: &FsBlobStore,
    report: &mut LegacyImportReport,
) -> Result<HashMap<String, BTreeMap<String, Attachment>>, StorageError> {
    let mut by_note: HashMap<String, BTreeMap<String, Attachment>> = HashMap::new();
    if !table_exists(conn, "file")? {
        return Ok(by_note);
    }
    let has_encrypt = column_exists(conn, "file", "encrypt")?;
    let has_extra = column_exists(conn, "file", "extra")?;
    let has_pdf_ref = column_exists(conn, "file", "pdf_ref")?;
    let enc_col = if has_encrypt { "COALESCE(encrypt, 0)" } else { "0" };
    let extra_col = if has_extra { "extra" } else { "NULL" };
    let pdf_ref_col = if has_pdf_ref { "pdf_ref" } else { "NULL" };

    let sql = format!(
        "SELECT file_id, remote_file_id, COALESCE(md5, ''), COALESCE(path, ''), filename,
                COALESCE(size, 0), COALESCE(width, 0), COALESCE(height, 0),
                COALESCE(type, 'application/octet-stream'), ctime, ref, url,
                COALESCE(progress, 0), parent_id, {enc_col}, {extra_col}, {pdf_ref_col}
         FROM file"
    );
    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let file_id_str: String = row.get(0).map_err(db_err)?;
        let remote_str: Option<String> = row.get(1).map_err(db_err)?;
        let legacy_path: String = row.get(3).map_err(db_err)?;
        let parent_str: String = row.get(13).map_err(db_err)?;
        let size_i64: i64 = row.get(5).map_err(db_err)?;
        let width_i64: i64 = row.get(6).map_err(db_err)?;
        let height_i64: i64 = row.get(7).map_err(db_err)?;
        let progress_i64: i64 = row.get(12).map_err(db_err)?;
        let ctime = parse_legacy_timestamp(row.get_ref(9).map_err(db_err)?);
        let extra: Option<String> = row.get(15).map_err(db_err)?;
        let direct_pdf_ref: Option<String> = row.get(16).map_err(db_err)?;
        let pdf_ref = direct_pdf_ref
            .filter(|s| !s.trim().is_empty())
            .or_else(|| extract_pdf_ref(extra.as_deref()));

        let file_id = ObjectId::from(file_id_str.clone());
        let mut stored_path = String::new();
        if let Some(bytes) = read_legacy_attachment_bytes(fs_resolver, &file_id_str, &legacy_path) {
            stored_path = target_blobs.put_attachment(&file_id, &bytes)?;
            report.blobs_copied += 1;
        }

        let att = Attachment {
            file_id,
            remote_file_id: remote_str.map(ObjectId::from),
            parent_id: ObjectId::from(parent_str.clone()),
            md5: row.get(2).map_err(db_err)?,
            path: stored_path,
            filename: row.get(4).map_err(db_err)?,
            size: u64::try_from(size_i64.max(0)).unwrap_or(0),
            width: u32::try_from(width_i64.max(0)).unwrap_or(0),
            height: u32::try_from(height_i64.max(0)).unwrap_or(0),
            mime_type: row.get(8).map_err(db_err)?,
            ctime,
            ref_id: row.get(10).map_err(db_err)?,
            pdf_ref,
            url: row.get(11).map_err(db_err)?,
            progress: u8::try_from(progress_i64.clamp(0, 100)).unwrap_or(0),
            encrypt: row.get::<_, i64>(14).map_err(db_err)? != 0,
            extra,
        };
        by_note.entry(parent_str).or_default().insert(file_id_str, att);
        report.attachments += 1;
    }
    Ok(by_note)
}

fn extract_pdf_ref(extra: Option<&str>) -> Option<String> {
    let raw = extra?.trim();
    if raw.is_empty() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    val.get("pdf_ref")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn read_legacy_attachment_bytes(
    fs_resolver: &LegacyFsResolver<'_>,
    file_id: &str,
    legacy_path: &str,
) -> Option<Vec<u8>> {
    if let Some(path) = fs_resolver.resolve_file(&format!("attachment/{file_id}")) {
        return crate::leveldb_paths::read_regular_file_capped(
            &path,
            crate::leveldb_paths::MAX_LEGACY_BLOB_BYTES,
        );
    }
    if !legacy_path.trim().is_empty()
        && let Some(path) = fs_resolver.resolve_file(legacy_path)
    {
        return crate::leveldb_paths::read_regular_file_capped(
            &path,
            crate::leveldb_paths::MAX_LEGACY_BLOB_BYTES,
        );
    }
    None
}

pub(crate) fn import_shortcuts(
    conn: &Connection,
    target_store: &SqliteNoteStore,
    report: &mut LegacyImportReport,
) -> Result<(), StorageError> {
    if !table_exists(conn, "shortcut")? {
        return Ok(());
    }
    let mut stmt = conn
        .prepare(
            "SELECT ref_object_id, COALESCE(owner, -1), COALESCE(owner_name, ''),
                    category, COALESCE(title, '')
             FROM shortcut",
        )
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let sc = Shortcut {
            ref_object_id: row.get(0).map_err(db_err)?,
            owner: row.get(1).map_err(db_err)?,
            owner_name: row.get(2).map_err(db_err)?,
            category: row.get(3).map_err(db_err)?,
            title: row.get(4).map_err(db_err)?,
        };
        target_store.save_shortcut(&sc, false)?;
        report.shortcuts += 1;
    }
    Ok(())
}

pub(crate) fn import_todos(
    conn: &Connection,
    target_store: &SqliteNoteStore,
    report: &mut LegacyImportReport,
) -> Result<(), StorageError> {
    if !table_exists(conn, "todo")? {
        return Ok(());
    }
    let has_star = column_exists(conn, "todo", "star")?;
    let has_parent = column_exists(conn, "todo", "parent_id")?;
    let has_comment = column_exists(conn, "todo", "comment")?;
    let star_col = if has_star { "COALESCE(star, 0)" } else { "0" };
    let parent_col = if has_parent { "parent_id" } else { "NULL" };
    let comment_col = if has_comment { "COALESCE(comment, '')" } else { "''" };

    let sql = format!(
        "SELECT object_id, remote_object_id, title, COALESCE(done, 0), due_date,
                COALESCE(priority, 0), reminder_offset, note_id, COALESCE(new_add, 0),
                {star_col}, {parent_col}, {comment_col}
         FROM todo"
    );
    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;

    let mut all_todos: Vec<Todo> = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        let obj: String = row.get(0).map_err(db_err)?;
        let remote: Option<String> = row.get(1).map_err(db_err)?;
        let due_date: Option<i64> = row.get(4).map_err(db_err)?;
        let priority_raw: i64 = row.get(5).map_err(db_err)?;
        let rem: Option<i64> = row.get(6).map_err(db_err)?;
        let note_id_raw: Option<String> = row.get(7).map_err(db_err)?;
        let parent_raw: Option<String> = row.get(10).map_err(db_err)?;

        let todo = Todo {
            object_id: ObjectId::from(obj),
            remote_object_id: remote.as_deref().and_then(ObjectId::new),
            title: row.get(2).map_err(db_err)?,
            done: row.get::<_, i64>(3).map_err(db_err)? != 0,
            due_date: due_date.filter(|&v| v >= 0),
            priority: priority_from_i64(priority_raw),
            reminder_offset: rem.filter(|&v| v >= 0),
            note_id: note_id_raw.as_deref().and_then(ObjectId::new),
            new_add: row.get::<_, i64>(8).map_err(db_err)? != 0,
            star: row.get::<_, i64>(9).map_err(db_err)? != 0,
            parent_id: parent_raw
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty() && s != "-1" && s != "0"),
            comment: row.get(11).map_err(db_err)?,
            subtasks: Vec::new(),
        };
        all_todos.push(todo);
    }

    let order_index: HashMap<String, usize> = all_todos
        .iter()
        .enumerate()
        .map(|(idx, t)| (t.object_id.as_str().to_owned(), idx))
        .collect();
    let parent_of: HashMap<String, String> = all_todos
        .iter()
        .filter_map(|t| {
            let pid = t.parent_id.as_ref()?;
            let id = t.object_id.as_str();
            if pid != id && order_index.contains_key(pid.as_str()) {
                Some((id.to_owned(), pid.clone()))
            } else {
                None
            }
        })
        .collect();

    let mut root_of: HashMap<String, String> = HashMap::with_capacity(all_todos.len());
    for t in &all_todos {
        let start = t.object_id.as_str();
        let mut path: Vec<&str> = Vec::new();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        let mut cur = start;
        let root = loop {
            if let Some(&cycle_start) = seen.get(cur) {
                let cycle_slice = &path[cycle_start..];
                let min_node = cycle_slice
                    .iter()
                    .copied()
                    .min_by_key(|id| order_index.get(*id).copied().unwrap_or(usize::MAX))
                    .unwrap_or(cur);
                break min_node.to_owned();
            }
            seen.insert(cur, path.len());
            path.push(cur);
            match parent_of.get(cur) {
                Some(next) => cur = next.as_str(),
                None => break cur.to_owned(),
            }
        };
        root_of.insert(start.to_owned(), root);
    }

    let mut children_by_root: HashMap<String, Vec<Subtask>> = HashMap::new();
    let mut top_level: Vec<Todo> = Vec::new();
    for todo in all_todos {
        let id = todo.object_id.as_str();
        match root_of.get(id) {
            Some(root_id) if root_id != id => {
                children_by_root
                    .entry(root_id.clone())
                    .or_default()
                    .push(Subtask {
                        id: id.to_owned(),
                        title: todo.title,
                        done: todo.done,
                    });
            }
            _ => top_level.push(todo),
        }
    }

    for mut todo in top_level {
        if let Some(subs) = children_by_root.remove(todo.object_id.as_str()) {
            todo.subtasks.extend(subs);
        }
        target_store.save_todo(&todo, false)?;
        report.todos += 1;
    }
    Ok(())
}

pub(crate) fn import_smart_notebooks(
    conn: &Connection,
    target_store: &SqliteNoteStore,
    report: &mut LegacyImportReport,
) -> Result<(), StorageError> {
    if !table_exists(conn, "smart_notebook")? {
        return Ok(());
    }
    let mut stmt = conn
        .prepare(
            "SELECT object_id, remote_object_id, title, COALESCE(owner, -1),
                    COALESCE(owner_name, ''), acl, mtime, ctime, link_id, query,
                    COALESCE(category, ''), COALESCE(perm, 'rw')
             FROM smart_notebook",
        )
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let obj: String = row.get(0).map_err(db_err)?;
        let remote: Option<String> = row.get(1).map_err(db_err)?;
        let perm_raw: String = row.get(11).map_err(db_err)?;
        let smart = SmartNotebook {
            object_id: ObjectId::from(obj),
            remote_object_id: remote.map(ObjectId::from),
            title: row.get(2).map_err(db_err)?,
            owner: OwnerInfo {
                uid: row.get(3).map_err(db_err)?,
                display_name: row.get(4).map_err(db_err)?,
            },
            acl: row.get(5).map_err(db_err)?,
            mtime: parse_legacy_timestamp(row.get_ref(6).map_err(db_err)?),
            ctime: parse_legacy_timestamp(row.get_ref(7).map_err(db_err)?),
            link_id: row.get(8).map_err(db_err)?,
            query: row.get(9).map_err(db_err)?,
            category: row.get(10).map_err(db_err)?,
            perm: str_to_perm(&perm_raw),
        };
        target_store.save_smart_notebook(&smart, false)?;
        report.smart_notebooks += 1;
    }
    Ok(())
}
