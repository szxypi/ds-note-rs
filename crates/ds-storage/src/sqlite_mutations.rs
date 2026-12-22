//! Transactional SQLite write helpers for notebooks, smart notebooks, tags,
//! shortcuts, todos, attachments, and sync queue items.

use crate::migrations::db_err;
use crate::sqlite_mappers::perm_to_str;
use crate::sync_queue;
use ds_types::{
    Attachment, Note, Notebook, ObjectId, Shortcut, SmartNotebook, StorageError, SyncActionKind,
    SyncQueueItem, Tag, Todo,
};
use rusqlite::{Connection, Transaction, params};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn note_sync_action(note: &Note, existed: bool) -> SyncActionKind {
    if existed || note.remote_object_id.is_some() {
        if note.attachments.values().any(|a| a.remote_file_id.is_none()) {
            SyncActionKind::SetNoteWithFile
        } else {
            SyncActionKind::SetNote
        }
    } else if note.attachments.is_empty() {
        SyncActionKind::CreateNote
    } else {
        SyncActionKind::CreateNoteWithFile
    }
}

pub(crate) fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub(crate) fn enqueue_in_tx(
    tx: &Transaction<'_>,
    action: SyncActionKind,
    source: &ObjectId,
    payload_json: &str,
) -> Result<i64, StorageError> {
    let item = SyncQueueItem {
        id: 0,
        action,
        source_id: source.clone(),
        payload_json: payload_json.to_owned(),
        ctime: now_unix_secs(),
        retry_count: 0,
        next_retry_at: 0,
        last_error: None,
    };
    sync_queue::enqueue_coalesced_in_tx(tx, &item)
}

pub(crate) fn prepare_upsert_attachment_stmt(
    conn: &Connection,
) -> Result<rusqlite::CachedStatement<'_>, StorageError> {
    conn.prepare_cached(
        "INSERT INTO file (
            file_id, remote_file_id, md5, path, filename, size, width, height,
            type, ctime, ref, pdf_ref, url, progress, parent_id, encrypt, extra
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT(file_id) DO UPDATE SET
            remote_file_id = COALESCE(excluded.remote_file_id, file.remote_file_id),
            md5 = excluded.md5,
            path = excluded.path,
            filename = excluded.filename,
            size = excluded.size,
            width = excluded.width,
            height = excluded.height,
            type = excluded.type,
            ctime = excluded.ctime,
            ref = excluded.ref,
            pdf_ref = excluded.pdf_ref,
            url = excluded.url,
            progress = excluded.progress,
            parent_id = excluded.parent_id,
            encrypt = excluded.encrypt,
            extra = excluded.extra",
    )
    .map_err(db_err)
}

pub(crate) fn execute_upsert_attachment_stmt(
    stmt: &mut rusqlite::CachedStatement<'_>,
    att: &Attachment,
) -> Result<(), StorageError> {
    let size_i64 = i64::try_from(att.size).unwrap_or(i64::MAX);
    stmt.execute(params![
        att.file_id.as_str(),
        att.remote_file_id.as_ref().map(ObjectId::as_str),
        att.md5,
        att.path,
        att.filename,
        size_i64,
        i64::from(att.width),
        i64::from(att.height),
        att.mime_type,
        att.ctime,
        att.ref_id,
        att.pdf_ref,
        att.url,
        i64::from(att.progress),
        att.parent_id.as_str(),
        i64::from(att.encrypt),
        att.extra,
    ])
    .map_err(db_err)?;
    Ok(())
}

pub(crate) fn upsert_attachment_stmt(
    conn: &Connection,
    att: &Attachment,
) -> Result<(), StorageError> {
    let mut stmt = prepare_upsert_attachment_stmt(conn)?;
    execute_upsert_attachment_stmt(&mut stmt, att)
}

pub(crate) fn upsert_notebook_in_tx(
    tx: &Transaction<'_>,
    nb: &Notebook,
) -> Result<bool, StorageError> {
    let existed: bool = tx
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM notebook WHERE object_id = ?1)")
        .map_err(db_err)?
        .query_row(params![nb.object_id.as_str()], |row| row.get(0))
        .map_err(db_err)?;

    tx.prepare_cached(
        "INSERT INTO notebook (
            object_id, remote_object_id, title, owner, owner_name, acl, ver,
            mtime, ctime, preset, stack, archive, perm
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(object_id) DO UPDATE SET
            remote_object_id = excluded.remote_object_id,
            title = excluded.title,
            owner = excluded.owner,
            owner_name = excluded.owner_name,
            acl = excluded.acl,
            ver = excluded.ver,
            mtime = excluded.mtime,
            ctime = excluded.ctime,
            preset = excluded.preset,
            stack = excluded.stack,
            archive = excluded.archive,
            perm = excluded.perm",
    )
    .map_err(db_err)?
    .execute(params![
        nb.object_id.as_str(),
        nb.remote_object_id.as_ref().map(ObjectId::as_str),
        nb.title,
        nb.owner.uid,
        nb.owner.display_name,
        nb.acl,
        nb.ver,
        nb.mtime,
        nb.ctime,
        i64::from(nb.preset),
        nb.stack,
        i64::from(nb.archive),
        perm_to_str(nb.perm),
    ])
    .map_err(db_err)?;
    Ok(existed)
}

pub(crate) fn upsert_smart_notebook_in_tx(
    tx: &Transaction<'_>,
    smart: &SmartNotebook,
) -> Result<bool, StorageError> {
    let existed: bool = tx
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM smart_notebook WHERE object_id = ?1)")
        .map_err(db_err)?
        .query_row(params![smart.object_id.as_str()], |row| row.get(0))
        .map_err(db_err)?;

    tx.prepare_cached(
        "INSERT INTO smart_notebook (
            object_id, remote_object_id, title, owner, owner_name, acl,
            mtime, ctime, link_id, query, category, perm
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(object_id) DO UPDATE SET
            remote_object_id = excluded.remote_object_id,
            title = excluded.title,
            owner = excluded.owner,
            owner_name = excluded.owner_name,
            acl = excluded.acl,
            mtime = excluded.mtime,
            ctime = excluded.ctime,
            link_id = excluded.link_id,
            query = excluded.query,
            category = excluded.category,
            perm = excluded.perm",
    )
    .map_err(db_err)?
    .execute(params![
        smart.object_id.as_str(),
        smart.remote_object_id.as_ref().map(ObjectId::as_str),
        smart.title,
        smart.owner.uid,
        smart.owner.display_name,
        smart.acl,
        smart.mtime,
        smart.ctime,
        smart.link_id,
        smart.query,
        smart.category,
        perm_to_str(smart.perm),
    ])
    .map_err(db_err)?;
    Ok(existed)
}

pub(crate) fn upsert_todo_in_tx(tx: &Transaction<'_>, todo: &Todo) -> Result<bool, StorageError> {
    let existed: bool = tx
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM todo WHERE object_id = ?1)")
        .map_err(db_err)?
        .query_row(params![todo.object_id.as_str()], |row| row.get(0))
        .map_err(db_err)?;

    let subtasks_json =
        serde_json::to_string(&todo.subtasks).map_err(|e| StorageError::Serde(e.to_string()))?;

    tx.prepare_cached(
        "INSERT INTO todo (
            object_id, remote_object_id, title, done, due_date, priority,
            reminder_offset, note_id, new_add, star, parent_id, comment, subtasks_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(object_id) DO UPDATE SET
            remote_object_id = excluded.remote_object_id,
            title = excluded.title,
            done = excluded.done,
            due_date = excluded.due_date,
            priority = excluded.priority,
            reminder_offset = excluded.reminder_offset,
            note_id = excluded.note_id,
            new_add = excluded.new_add,
            star = excluded.star,
            parent_id = excluded.parent_id,
            comment = excluded.comment,
            subtasks_json = excluded.subtasks_json",
    )
    .map_err(db_err)?
    .execute(params![
        todo.object_id.as_str(),
        todo.remote_object_id.as_ref().map(ObjectId::as_str),
        todo.title,
        i64::from(todo.done),
        todo.due_date,
        todo.priority as i64,
        todo.reminder_offset,
        todo.note_id.as_ref().map(ObjectId::as_str),
        i64::from(todo.new_add),
        i64::from(todo.star),
        todo.parent_id,
        todo.comment,
        subtasks_json,
    ])
    .map_err(db_err)?;
    Ok(existed)
}

pub(crate) fn upsert_tag_in_tx(tx: &Transaction<'_>, tag: &Tag) -> Result<(), StorageError> {
    tx.prepare_cached(
        "INSERT INTO tag (tag_id, category, title) VALUES (?1, ?2, ?3)
         ON CONFLICT(tag_id) DO UPDATE SET
            category = excluded.category,
            title = excluded.title",
    )
    .map_err(db_err)?
    .execute(params![tag.tag_id.0, tag.category, tag.title])
    .map_err(db_err)?;
    Ok(())
}

pub(crate) fn upsert_shortcut_in_tx(
    tx: &Transaction<'_>,
    shortcut: &Shortcut,
) -> Result<(), StorageError> {
    tx.prepare_cached(
        "INSERT INTO shortcut (ref_object_id, owner, owner_name, category, title)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(ref_object_id) DO UPDATE SET
            owner = excluded.owner,
            owner_name = excluded.owner_name,
            category = excluded.category,
            title = excluded.title",
    )
    .map_err(db_err)?
    .execute(params![
        shortcut.ref_object_id,
        shortcut.owner,
        shortcut.owner_name,
        shortcut.category,
        shortcut.title,
    ])
    .map_err(db_err)?;
    Ok(())
}
