//! SQLite row-to-domain mappers for `ds-storage`.

use crate::migrations::db_err;
use ds_types::{
    Attachment, Note, NoteSummary, Notebook, ObjectId, OwnerInfo, PermissionLevel, Shortcut,
    SmartNotebook, StorageError, Subtask, Tag, TagId, Todo, TodoPriority,
};
use rusqlite::{Connection, Row, params, params_from_iter};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

pub(crate) fn perm_to_str(perm: PermissionLevel) -> &'static str {
    match perm {
        PermissionLevel::Ro => "ro",
        PermissionLevel::Rw => "rw",
    }
}

pub(crate) fn str_to_perm(raw: &str) -> PermissionLevel {
    if raw.eq_ignore_ascii_case("rw") {
        PermissionLevel::Rw
    } else {
        PermissionLevel::Ro
    }
}

pub(crate) fn priority_from_i64(raw: i64) -> TodoPriority {
    match raw {
        1 => TodoPriority::Low,
        2 => TodoPriority::Medium,
        3 => TodoPriority::High,
        _ => TodoPriority::None,
    }
}

pub(crate) fn row_to_notebook(row: &Row<'_>) -> rusqlite::Result<Notebook> {
    let object_id: String = row.get(0)?;
    let remote_id: Option<String> = row.get(1)?;
    let perm_raw: String = row.get(12)?;
    let item_count: i64 = row.get(13)?;
    Ok(Notebook {
        object_id: ObjectId::from(object_id),
        remote_object_id: remote_id.map(ObjectId::from),
        title: row.get(2)?,
        owner: OwnerInfo {
            uid: row.get(3)?,
            display_name: row.get(4)?,
        },
        acl: row.get(5)?,
        ver: row.get(6)?,
        mtime: row.get(7)?,
        ctime: row.get(8)?,
        preset: row.get::<_, i64>(9)? != 0,
        stack: row.get(10)?,
        archive: row.get::<_, i64>(11)? != 0,
        perm: str_to_perm(&perm_raw),
        items: usize::try_from(item_count.max(0)).unwrap_or(0),
    })
}

pub(crate) fn row_to_note_summary_base(row: &Row<'_>) -> Result<NoteSummary, StorageError> {
    let id_str: String = row.get(0).map_err(db_err)?;
    let parent_str: String = row.get(1).map_err(db_err)?;
    let title: String = row.get(2).map_err(db_err)?;
    let brief: String = row.get(3).map_err(db_err)?;
    let thumb_path: Option<String> = row.get(4).map_err(db_err)?;
    let mtime: i64 = row.get(5).map_err(db_err)?;
    let ctime: i64 = row.get(6).map_err(db_err)?;
    let recycle: i64 = row.get(7).map_err(db_err)?;
    let encrypt: i64 = row.get(8).map_err(db_err)?;
    let archive: i64 = row.get(9).map_err(db_err)?;

    Ok(NoteSummary {
        object_id: ObjectId::from(id_str),
        parent_id: ObjectId::from(parent_str),
        title,
        brief,
        thumb_path,
        mtime,
        ctime,
        recycle: recycle != 0,
        encrypt: encrypt != 0,
        archive: archive != 0,
        tags: Vec::new(),
        attachment_count: 0,
    })
}

pub(crate) fn fetch_attachment_counts_all(
    conn: &Connection,
) -> Result<HashMap<String, usize>, StorageError> {
    let mut stmt = conn
        .prepare_cached("SELECT parent_id, COUNT(*) FROM file GROUP BY parent_id")
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut map = HashMap::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        let parent_id: String = row.get(0).map_err(db_err)?;
        let count: i64 = row.get(1).map_err(db_err)?;
        map.insert(parent_id, usize::try_from(count.max(0)).unwrap_or(0));
    }
    Ok(map)
}

pub(crate) fn fetch_attachment_counts_for_note_ids(
    conn: &Connection,
    note_ids: &[&str],
) -> Result<HashMap<String, usize>, StorageError> {
    const CHUNK_SIZE: usize = 900;
    let mut map = HashMap::new();
    if note_ids.is_empty() {
        return Ok(map);
    }
    for chunk in note_ids.chunks(CHUNK_SIZE) {
        let mut placeholders = String::with_capacity(chunk.len() * 4);
        for idx in 1..=chunk.len() {
            if idx > 1 {
                placeholders.push_str(", ");
            }
            let _ = write!(placeholders, "?{idx}");
        }
        let sql = format!(
            "SELECT parent_id, COUNT(*) FROM file WHERE parent_id IN ({placeholders}) GROUP BY parent_id"
        );
        let mut collect_chunk = |stmt: &mut rusqlite::Statement<'_>| -> Result<(), StorageError> {
            let mut rows = stmt
                .query(params_from_iter(chunk.iter().copied()))
                .map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let parent_id: String = row.get(0).map_err(db_err)?;
                let count: i64 = row.get(1).map_err(db_err)?;
                map.insert(parent_id, usize::try_from(count.max(0)).unwrap_or(0));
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
    Ok(map)
}

pub(crate) fn hydrate_note_summaries(
    conn: &Connection,
    summaries: &mut [NoteSummary],
    bulk_parent_filter: Option<&str>,
    bulk_recycle: Option<bool>,
) -> Result<(), StorageError> {
    const SMALL_HYDRATE_LIMIT: usize = 512;
    if summaries.is_empty() {
        return Ok(());
    }
    let (mut tags_map, att_map) = match bulk_recycle {
        Some(recycle) if summaries.len() > SMALL_HYDRATE_LIMIT => (
            fetch_tags_map_for_notes(conn, bulk_parent_filter, recycle)?,
            fetch_attachment_counts_all(conn)?,
        ),
        _ => {
            let id_refs: Vec<&str> = summaries.iter().map(|s| s.object_id.as_str()).collect();
            (
                fetch_tags_map_for_note_ids(conn, &id_refs)?,
                fetch_attachment_counts_for_note_ids(conn, &id_refs)?,
            )
        }
    };
    for summary in summaries {
        let key = summary.object_id.as_str();
        summary.tags = tags_map.remove(key).unwrap_or_default();
        summary.attachment_count = att_map.get(key).copied().unwrap_or(0);
    }
    Ok(())
}

pub(crate) fn row_to_note_summary_with_tags(
    row: &Row<'_>,
    tags_map: &mut HashMap<String, Vec<String>>,
) -> Result<NoteSummary, StorageError> {
    let id_str: String = row.get(0).map_err(db_err)?;
    let parent_str: String = row.get(1).map_err(db_err)?;
    let title: String = row.get(2).map_err(db_err)?;
    let brief: String = row.get(3).map_err(db_err)?;
    let thumb_path: Option<String> = row.get(4).map_err(db_err)?;
    let mtime: i64 = row.get(5).map_err(db_err)?;
    let ctime: i64 = row.get(6).map_err(db_err)?;
    let recycle: i64 = row.get(7).map_err(db_err)?;
    let encrypt: i64 = row.get(8).map_err(db_err)?;
    let archive: i64 = row.get(9).map_err(db_err)?;
    let att_count: i64 = row.get(10).map_err(db_err)?;

    let tags = tags_map.remove(&id_str).unwrap_or_default();
    Ok(NoteSummary {
        object_id: ObjectId::from(id_str),
        parent_id: ObjectId::from(parent_str),
        title,
        brief,
        thumb_path,
        mtime,
        ctime,
        recycle: recycle != 0,
        encrypt: encrypt != 0,
        archive: archive != 0,
        tags,
        attachment_count: usize::try_from(att_count.max(0)).unwrap_or(0),
    })
}

pub(crate) fn fetch_tags_map_for_note_ids(
    conn: &Connection,
    note_ids: &[&str],
) -> Result<HashMap<String, Vec<String>>, StorageError> {
    const CHUNK_SIZE: usize = 900;
    let mut map: HashMap<String, Vec<String>> = HashMap::with_capacity(note_ids.len());
    if note_ids.is_empty() {
        return Ok(map);
    }
    for chunk in note_ids.chunks(CHUNK_SIZE) {
        let mut placeholders = String::with_capacity(chunk.len() * 4);
        for idx in 1..=chunk.len() {
            if idx > 1 {
                placeholders.push_str(", ");
            }
            let _ = write!(placeholders, "?{idx}");
        }
        let sql = format!(
            "SELECT m.note_object_id, t.title
             FROM mapper_tag_note m
             INNER JOIN tag t ON t.tag_id = m.tag_id
             WHERE m.note_object_id IN ({placeholders})
             ORDER BY t.title ASC"
        );
        let mut collect_chunk = |stmt: &mut rusqlite::Statement<'_>| -> Result<(), StorageError> {
            let mut rows = stmt
                .query(params_from_iter(chunk.iter().copied()))
                .map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let note_id: String = row.get(0).map_err(db_err)?;
                let tag_title: String = row.get(1).map_err(db_err)?;
                map.entry(note_id).or_default().push(tag_title);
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
    Ok(map)
}

pub(crate) fn fetch_tags_map_for_notes(
    conn: &Connection,
    parent_id: Option<&str>,
    recycle: bool,
) -> Result<HashMap<String, Vec<String>>, StorageError> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let recycle_val = i64::from(recycle);
    if let Some(nb_id) = parent_id {
        let mut stmt = conn
            .prepare_cached(
                "SELECT m.note_object_id, t.title
                 FROM mapper_tag_note m
                 INNER JOIN tag t ON t.tag_id = m.tag_id
                 INNER JOIN note n ON n.object_id = m.note_object_id
                 WHERE n.parent_id = ?1 AND n.recycle = ?2
                 ORDER BY t.title ASC",
            )
            .map_err(db_err)?;
        let mut rows = stmt.query(params![nb_id, recycle_val]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let note_id: String = row.get(0).map_err(db_err)?;
            let tag_title: String = row.get(1).map_err(db_err)?;
            map.entry(note_id).or_default().push(tag_title);
        }
    } else {
        let mut stmt = conn
            .prepare_cached(
                "SELECT m.note_object_id, t.title
                 FROM mapper_tag_note m
                 INNER JOIN tag t ON t.tag_id = m.tag_id
                 INNER JOIN note n ON n.object_id = m.note_object_id
                 WHERE n.recycle = ?1
                 ORDER BY t.title ASC",
            )
            .map_err(db_err)?;
        let mut rows = stmt.query(params![recycle_val]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let note_id: String = row.get(0).map_err(db_err)?;
            let tag_title: String = row.get(1).map_err(db_err)?;
            map.entry(note_id).or_default().push(tag_title);
        }
    }
    Ok(map)
}

pub(crate) fn fetch_note_tags(conn: &Connection, note_id: &str) -> Result<Vec<String>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT t.title
             FROM tag t
             INNER JOIN mapper_tag_note m ON m.tag_id = t.tag_id
             WHERE m.note_object_id = ?1
             ORDER BY t.title ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![note_id], |row| row.get::<_, String>(0))
        .map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(crate) fn fetch_note_attachments(
    conn: &Connection,
    note_id: &str,
) -> Result<BTreeMap<String, Attachment>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT file_id, remote_file_id, parent_id, md5, path, filename, size,
                    width, height, type, ctime, ref, pdf_ref, url, progress, encrypt, extra
             FROM file
             WHERE parent_id = ?1
             ORDER BY ctime ASC, id ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![note_id], |row| {
            let file_id_str: String = row.get(0)?;
            let remote_str: Option<String> = row.get(1)?;
            let parent_str: String = row.get(2)?;
            let size_i64: i64 = row.get(6)?;
            let width_i64: i64 = row.get(7)?;
            let height_i64: i64 = row.get(8)?;
            let progress_i64: i64 = row.get(14)?;
            Ok(Attachment {
                file_id: ObjectId::from(file_id_str),
                remote_file_id: remote_str.map(ObjectId::from),
                parent_id: ObjectId::from(parent_str),
                md5: row.get(3)?,
                path: row.get(4)?,
                filename: row.get(5)?,
                size: u64::try_from(size_i64.max(0)).unwrap_or(0),
                width: u32::try_from(width_i64.max(0)).unwrap_or(0),
                height: u32::try_from(height_i64.max(0)).unwrap_or(0),
                mime_type: row.get(9)?,
                ctime: row.get(10)?,
                ref_id: row.get(11)?,
                pdf_ref: row.get(12)?,
                url: row.get(13)?,
                progress: u8::try_from(progress_i64.clamp(0, 100)).unwrap_or(100),
                encrypt: row.get::<_, i64>(15)? != 0,
                extra: row.get(16)?,
            })
        })
        .map_err(db_err)?;

    let mut map = BTreeMap::new();
    for att in rows {
        let att = att.map_err(db_err)?;
        map.insert(att.file_id.as_str().to_owned(), att);
    }
    Ok(map)
}

pub(crate) fn row_to_note(conn: &Connection, row: &Row<'_>) -> Result<Note, StorageError> {
    let id_str: String = row.get(0).map_err(db_err)?;
    let remote_str: Option<String> = row.get(1).map_err(db_err)?;
    let parent_str: String = row.get(2).map_err(db_err)?;
    let perm_str: String = row.get(16).map_err(db_err)?;
    let tags = fetch_note_tags(conn, &id_str)?;
    let attachments = fetch_note_attachments(conn, &id_str)?;

    Ok(Note {
        object_id: ObjectId::from(id_str),
        remote_object_id: remote_str.map(ObjectId::from),
        parent_id: ObjectId::from(parent_str),
        title: row.get(3).map_err(db_err)?,
        brief: row.get(4).map_err(db_err)?,
        content: row.get(5).map_err(db_err)?,
        thumb: row.get(6).map_err(db_err)?,
        thumb_path: row.get(7).map_err(db_err)?,
        thumb_url: row.get(8).map_err(db_err)?,
        source_url: row.get(9).map_err(db_err)?,
        latitude: row.get(10).map_err(db_err)?,
        longitude: row.get(11).map_err(db_err)?,
        location: row.get(12).map_err(db_err)?,
        owner: OwnerInfo {
            uid: row.get(13).map_err(db_err)?,
            display_name: row.get(14).map_err(db_err)?,
        },
        commit_msg: row.get(15).map_err(db_err)?,
        acl: row.get(17).map_err(db_err)?,
        perm: str_to_perm(&perm_str),
        ver: row.get(18).map_err(db_err)?,
        mtime: row.get(19).map_err(db_err)?,
        ctime: row.get(20).map_err(db_err)?,
        recycle: row.get::<_, i64>(21).map_err(db_err)? != 0,
        encrypt: row.get::<_, i64>(22).map_err(db_err)? != 0,
        token: row.get(23).map_err(db_err)?,
        individual_joined: row.get::<_, i64>(24).map_err(db_err)? != 0,
        individual_shared: row.get::<_, i64>(25).map_err(db_err)? != 0,
        archive: row.get::<_, i64>(26).map_err(db_err)? != 0,
        empty: row.get::<_, i64>(27).map_err(db_err)? != 0,
        tags,
        attachments,
    })
}

pub(crate) fn row_to_tag(row: &Row<'_>) -> rusqlite::Result<Tag> {
    let tag_id: String = row.get(0)?;
    let count: i64 = row.get(3)?;
    Ok(Tag {
        tag_id: TagId(tag_id),
        category: row.get(1)?,
        title: row.get(2)?,
        item_count: usize::try_from(count.max(0)).unwrap_or(0),
    })
}

pub(crate) fn row_to_shortcut(row: &Row<'_>) -> rusqlite::Result<Shortcut> {
    Ok(Shortcut {
        ref_object_id: row.get(0)?,
        owner: row.get(1)?,
        owner_name: row.get(2)?,
        category: row.get(3)?,
        title: row.get(4)?,
    })
}

pub(crate) fn row_to_smart_notebook(row: &Row<'_>) -> rusqlite::Result<SmartNotebook> {
    let obj: String = row.get(0)?;
    let remote: Option<String> = row.get(1)?;
    let perm_raw: String = row.get(11)?;
    Ok(SmartNotebook {
        object_id: ObjectId::from(obj),
        remote_object_id: remote.map(ObjectId::from),
        title: row.get(2)?,
        owner: OwnerInfo {
            uid: row.get(3)?,
            display_name: row.get(4)?,
        },
        acl: row.get(5)?,
        mtime: row.get(6)?,
        ctime: row.get(7)?,
        link_id: row.get(8)?,
        query: row.get(9)?,
        category: row.get(10)?,
        perm: str_to_perm(&perm_raw),
    })
}

pub(crate) fn row_to_todo(row: &Row<'_>) -> rusqlite::Result<Todo> {
    let obj: String = row.get(0)?;
    let remote: Option<String> = row.get(1)?;
    let note_id: Option<String> = row.get(7)?;
    let subtasks_raw: String = row.get(12)?;
    let subtasks: Vec<Subtask> = serde_json::from_str(&subtasks_raw).unwrap_or_default();

    Ok(Todo {
        object_id: ObjectId::from(obj),
        remote_object_id: remote.map(ObjectId::from),
        title: row.get(2)?,
        done: row.get::<_, i64>(3)? != 0,
        due_date: row.get(4)?,
        priority: priority_from_i64(row.get(5)?),
        reminder_offset: row.get(6)?,
        note_id: note_id.map(ObjectId::from),
        new_add: row.get::<_, i64>(8)? != 0,
        star: row.get::<_, i64>(9)? != 0,
        parent_id: row.get(10)?,
        comment: row.get(11)?,
        subtasks,
    })
}
