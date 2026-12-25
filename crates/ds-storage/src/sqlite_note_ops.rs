//! Transactional note upsert, FTS5 indexing, deleted-attachment pruning, and permanent note deletion.

use crate::fts5;
use crate::migrations::db_err;
use crate::search_index::NoteSearchIndex;
use crate::sqlite_mappers::perm_to_str;
use crate::sqlite_mutations::{execute_upsert_attachment_stmt, prepare_upsert_attachment_stmt};
use ds_types::{LocalNoteVersion, Note, ObjectId, StorageError};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::HashSet;

const MAX_LOCAL_VERSIONS_PER_NOTE: usize = 30;
const LOCAL_VERSION_COALESCE_SECS: i64 = 60;

struct ExistingNoteSnapshotRow {
    title: String,
    content: String,
    brief: String,
    owner_name: String,
    commit_msg: Option<String>,
    mtime: i64,
    encrypt: i64,
}

pub(crate) fn snapshot_previous_note_in_tx(
    tx: &Transaction<'_>,
    next_note: &Note,
) -> Result<(), StorageError> {
    let existing: Option<ExistingNoteSnapshotRow> = tx
        .prepare_cached(
            "SELECT title, content, brief, owner_name, commit_msg, mtime, encrypt
             FROM note WHERE object_id = ?1",
        )
        .map_err(db_err)?
        .query_row(params![next_note.object_id.as_str()], |row| {
            Ok(ExistingNoteSnapshotRow {
                title: row.get(0)?,
                content: row.get(1)?,
                brief: row.get(2)?,
                owner_name: row.get(3)?,
                commit_msg: row.get(4)?,
                mtime: row.get(5)?,
                encrypt: row.get(6)?,
            })
        })
        .optional()
        .map_err(db_err)?;

    let Some(old) = existing else {
        return Ok(());
    };

    if old.title == next_note.title && old.content == next_note.content {
        return Ok(());
    }

    let latest: Option<(i64, String, String)> = tx
        .prepare_cached(
            "SELECT mtime, title, content FROM note_local_version
             WHERE note_object_id = ?1
             ORDER BY mtime DESC, id DESC LIMIT 1",
        )
        .map_err(db_err)?
        .query_row(params![next_note.object_id.as_str()], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()
        .map_err(db_err)?;

    if let Some((latest_mtime, latest_title, latest_content)) = latest {
        if latest_title == old.title && latest_content == old.content {
            return Ok(());
        }
        if old.title == next_note.title
            && (old.mtime - latest_mtime).abs() < LOCAL_VERSION_COALESCE_SECS
        {
            return Ok(());
        }
    }

    let device = extract_device_from_commit_msg(old.commit_msg.as_deref());
    tx.prepare_cached(
        "INSERT INTO note_local_version
            (note_object_id, title, content, brief, author, device, mtime, encrypt)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )
    .map_err(db_err)?
    .execute(params![
        next_note.object_id.as_str(),
        old.title,
        old.content,
        old.brief,
        old.owner_name,
        device,
        old.mtime,
        old.encrypt,
    ])
    .map_err(db_err)?;

    tx.prepare_cached(
        "DELETE FROM note_local_version
         WHERE note_object_id = ?1
           AND id NOT IN (
               SELECT id FROM note_local_version
               WHERE note_object_id = ?1
               ORDER BY mtime DESC, id DESC
               LIMIT ?2
           )",
    )
    .map_err(db_err)?
    .execute(params![
        next_note.object_id.as_str(),
        i64::try_from(MAX_LOCAL_VERSIONS_PER_NOTE).unwrap_or(30)
    ])
    .map_err(db_err)?;

    Ok(())
}

pub(crate) fn list_local_versions_in_conn(
    conn: &rusqlite::Connection,
    note_id: &ObjectId,
    limit: usize,
) -> Result<Vec<LocalNoteVersion>, StorageError> {
    let cap = i64::try_from(limit.clamp(1, MAX_LOCAL_VERSIONS_PER_NOTE)).unwrap_or(30);
    let mut stmt = conn
        .prepare_cached(
            "SELECT id, note_object_id, title, content, brief, author, device, mtime, encrypt
             FROM note_local_version
             WHERE note_object_id = ?1
             ORDER BY mtime DESC, id DESC
             LIMIT ?2",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![note_id.as_str(), cap], |row| {
            Ok(LocalNoteVersion {
                id: row.get(0)?,
                note_object_id: ObjectId::from(row.get::<_, String>(1)?),
                title: row.get(2)?,
                content: row.get(3)?,
                brief: row.get(4)?,
                author: row.get(5)?,
                device: row.get(6)?,
                mtime: row.get(7)?,
                encrypt: row.get::<_, i64>(8)? != 0,
            })
        })
        .map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(crate) fn get_local_version_in_conn(
    conn: &rusqlite::Connection,
    version_id: i64,
) -> Result<Option<LocalNoteVersion>, StorageError> {
    conn.prepare_cached(
        "SELECT id, note_object_id, title, content, brief, author, device, mtime, encrypt
         FROM note_local_version
         WHERE id = ?1",
    )
    .map_err(db_err)?
    .query_row(params![version_id], |row| {
        Ok(LocalNoteVersion {
            id: row.get(0)?,
            note_object_id: ObjectId::from(row.get::<_, String>(1)?),
            title: row.get(2)?,
            content: row.get(3)?,
            brief: row.get(4)?,
            author: row.get(5)?,
            device: row.get(6)?,
            mtime: row.get(7)?,
            encrypt: row.get::<_, i64>(8)? != 0,
        })
    })
    .optional()
    .map_err(db_err)
}

fn extract_device_from_commit_msg(raw: Option<&str>) -> String {
    raw.and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .and_then(|v| {
            v.get("device")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| "DS Note RS".to_owned())
}

pub(crate) struct UpsertNoteOutcome {
    pub(crate) existed: bool,
    pub(crate) note_row_id: i64,
    pub(crate) removed_files: Vec<ObjectId>,
    pub(crate) removed_remote_files: Vec<String>,
    pub(crate) att_count: usize,
    pub(crate) sorted_tags: Vec<String>,
    pub(crate) pre_tokenized: Option<[String; 4]>,
}

/// Pre-tokenized FTS fields for a single note (computed off the SQLite write transaction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoteFtsTokens {
    pub(crate) object_id: ObjectId,
    pub(crate) tag: String,
    pub(crate) title: String,
    pub(crate) content: String,
    pub(crate) location: String,
}

pub(crate) fn compute_note_fts_tokens(note: &Note) -> NoteFtsTokens {
    let body_plain = if note.encrypt {
        String::new()
    } else {
        fts5::strip_html_for_index(&note.content)
    };
    NoteFtsTokens {
        object_id: note.object_id.clone(),
        tag: fts5::pre_tokenize(&note.tags.join(" ")),
        title: fts5::pre_tokenize(&note.title),
        content: fts5::pre_tokenize(&body_plain),
        location: fts5::pre_tokenize(note.location.as_deref().unwrap_or("")),
    }
}

pub(crate) fn upsert_note_and_fts_with_tokens_in_tx(
    tx: &Transaction<'_>,
    note: &Note,
    precomputed: Option<&NoteFtsTokens>,
    capture_index_fields: bool,
) -> Result<UpsertNoteOutcome, StorageError> {
    let existed: bool = tx
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM note WHERE object_id = ?1)")
        .map_err(db_err)?
        .query_row(params![note.object_id.as_str()], |row| row.get(0))
        .map_err(db_err)?;

    tx.prepare_cached(
        "INSERT INTO note (
            object_id, remote_object_id, source_url, latitude, longitude, location,
            title, thumb, thumb_path, thumb_url, brief, content, owner, owner_name,
            commit_msg, acl, perm, ver, mtime, ctime, recycle, encrypt, token,
            individual_joined, individual_shared, archive, empty, parent_id
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
            ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28
         )
         ON CONFLICT(object_id) DO UPDATE SET
            remote_object_id = excluded.remote_object_id,
            source_url = excluded.source_url,
            latitude = excluded.latitude,
            longitude = excluded.longitude,
            location = excluded.location,
            title = excluded.title,
            thumb = excluded.thumb,
            thumb_path = excluded.thumb_path,
            thumb_url = excluded.thumb_url,
            brief = excluded.brief,
            content = excluded.content,
            owner = excluded.owner,
            owner_name = excluded.owner_name,
            commit_msg = excluded.commit_msg,
            acl = excluded.acl,
            perm = excluded.perm,
            ver = excluded.ver,
            mtime = excluded.mtime,
            ctime = excluded.ctime,
            recycle = excluded.recycle,
            encrypt = excluded.encrypt,
            token = excluded.token,
            individual_joined = excluded.individual_joined,
            individual_shared = excluded.individual_shared,
            archive = excluded.archive,
            empty = excluded.empty,
            parent_id = excluded.parent_id",
    )
    .map_err(db_err)?
    .execute(params![
        note.object_id.as_str(),
        note.remote_object_id.as_ref().map(ObjectId::as_str),
        note.source_url,
        note.latitude,
        note.longitude,
        note.location,
        note.title,
        note.thumb,
        note.thumb_path,
        note.thumb_url,
        note.brief,
        note.content,
        note.owner.uid,
        note.owner.display_name,
        note.commit_msg,
        note.acl,
        perm_to_str(note.perm),
        note.ver,
        note.mtime,
        note.ctime,
        i64::from(note.recycle),
        i64::from(note.encrypt),
        note.token,
        i64::from(note.individual_joined),
        i64::from(note.individual_shared),
        i64::from(note.archive),
        i64::from(note.empty),
        note.parent_id.as_str(),
    ])
    .map_err(db_err)?;

    let tags_changed: bool = {
        let mut stmt = tx
            .prepare_cached(
                "SELECT t.title FROM mapper_tag_note m
                 INNER JOIN tag t ON t.tag_id = m.tag_id
                 WHERE m.note_object_id = ?1 ORDER BY t.title ASC",
            )
            .map_err(db_err)?;
        let existing: Vec<String> = stmt
            .query_map(params![note.object_id.as_str()], |r| r.get(0))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        existing != NoteSearchIndex::canonical_sorted_tags(&note.tags, note.owner.uid)
    };

    if tags_changed {
        tx.prepare_cached("DELETE FROM mapper_tag_note WHERE note_object_id = ?1")
            .map_err(db_err)?
            .execute(params![note.object_id.as_str()])
            .map_err(db_err)?;
    }

    if tags_changed && !note.tags.is_empty() {
        let mut upsert_tag_stmt = tx
            .prepare_cached(
                "INSERT INTO tag (tag_id, category, title) VALUES (?1, 'tag', ?2)
                 ON CONFLICT(tag_id) DO UPDATE SET title = excluded.title",
            )
            .map_err(db_err)?;
        let mut map_tag_stmt = tx
            .prepare_cached("INSERT INTO mapper_tag_note (tag_id, note_object_id) VALUES (?1, ?2)")
            .map_err(db_err)?;
        for tag_title in &note.tags {
            let trimmed = tag_title.trim();
            if trimmed.is_empty() {
                continue;
            }
            let tag_id = format!("{trimmed}@{}", note.owner.uid);
            upsert_tag_stmt
                .execute(params![tag_id, trimmed])
                .map_err(db_err)?;
            map_tag_stmt
                .execute(params![tag_id, note.object_id.as_str()])
                .map_err(db_err)?;
        }
    }

    let (removed_file_ids, removed_remote_ids) = remove_deleted_attachments_in_tx(tx, note)?;
    if !note.attachments.is_empty() {
        let mut att_stmt = prepare_upsert_attachment_stmt(tx)?;
        for att in note.attachments.values() {
            execute_upsert_attachment_stmt(&mut att_stmt, att)?;
        }
    }

    let note_row_id: i64 = tx
        .prepare_cached("SELECT id FROM note WHERE object_id = ?1")
        .map_err(db_err)?
        .query_row(params![note.object_id.as_str()], |row| row.get(0))
        .map_err(db_err)?;

    // Always refresh notes_fts to reflect any content/title/tag/location change (rowid stable).
    tx.prepare_cached("DELETE FROM notes_fts WHERE rowid = ?1")
        .map_err(db_err)?
        .execute(params![note_row_id])
        .map_err(db_err)?;

    let owned_tokens;
    let toks = match precomputed.filter(|t| t.object_id == note.object_id) {
        Some(t) => t,
        None => {
            owned_tokens = compute_note_fts_tokens(note);
            &owned_tokens
        }
    };
    let tok_tag = toks.tag.as_str();
    let tok_title = toks.title.as_str();
    let tok_content = toks.content.as_str();
    let tok_location = toks.location.as_str();
    tx.prepare_cached(
        "INSERT INTO notes_fts (rowid, ref_object_id, tag, title, content, location)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .map_err(db_err)?
    .execute(params![
        note_row_id,
        note.object_id.as_str(),
        tok_tag,
        tok_title,
        tok_content,
        tok_location,
    ])
    .map_err(db_err)?;

    let (att_count, sorted_tags, pre_tokenized) = if capture_index_fields {
        let cnt: i64 = tx
            .prepare_cached("SELECT COUNT(*) FROM file WHERE parent_id = ?1")
            .map_err(db_err)?
            .query_row(params![note.object_id.as_str()], |row| row.get(0))
            .map_err(db_err)?;
        (
            usize::try_from(cnt.max(0)).unwrap_or(0),
            NoteSearchIndex::canonical_sorted_tags(&note.tags, note.owner.uid),
            Some([
                toks.tag.clone(),
                toks.title.clone(),
                toks.content.clone(),
                toks.location.clone(),
            ]),
        )
    } else {
        (0, Vec::new(), None)
    };

    Ok(UpsertNoteOutcome {
        existed,
        note_row_id,
        removed_files: removed_file_ids,
        removed_remote_files: removed_remote_ids,
        att_count,
        sorted_tags,
        pre_tokenized,
    })
}

fn remove_deleted_attachments_in_tx(
    tx: &Transaction<'_>,
    note: &Note,
) -> Result<(Vec<ObjectId>, Vec<String>), StorageError> {
    let existing_rows: Vec<(i64, String, Option<String>)> = {
        let mut stmt = tx
            .prepare_cached("SELECT id, file_id, remote_file_id FROM file WHERE parent_id = ?1")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![note.object_id.as_str()], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };
    if existing_rows.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let current_ids: HashSet<&str> = note
        .attachments
        .values()
        .map(|a| a.file_id.as_str())
        .collect();
    let mut removed_local = Vec::new();
    let mut removed_remote = Vec::new();
    let mut del_files_fts_stmt = None;
    let mut del_file_stmt = None;
    for (row_id, fid, remote_fid) in existing_rows {
        if !current_ids.contains(fid.as_str()) {
            if del_files_fts_stmt.is_none() {
                del_files_fts_stmt = Some(
                    tx.prepare_cached("DELETE FROM files_fts WHERE rowid = ?1")
                        .map_err(db_err)?,
                );
                del_file_stmt = Some(
                    tx.prepare_cached("DELETE FROM file WHERE id = ?1")
                        .map_err(db_err)?,
                );
            }
            if let Some(stmt) = del_files_fts_stmt.as_mut() {
                stmt.execute(params![row_id]).map_err(db_err)?;
            }
            if let Some(stmt) = del_file_stmt.as_mut() {
                stmt.execute(params![row_id]).map_err(db_err)?;
            }
            if let Some(rid) = remote_fid.filter(|s| !s.is_empty()) {
                removed_remote.push(rid);
            } else if !ObjectId::from(fid.as_str()).is_local() {
                removed_remote.push(fid.clone());
            }
            removed_local.push(ObjectId::from(fid));
        }
    }
    Ok((removed_local, removed_remote))
}

pub(crate) fn delete_note_permanent_in_tx(
    tx: &Transaction<'_>,
    note_id: &ObjectId,
) -> Result<(), StorageError> {
    let note_row_id: Option<i64> = {
        let mut stmt = tx
            .prepare_cached("SELECT id FROM note WHERE object_id = ?1")
            .map_err(db_err)?;
        let mut rows = stmt.query(params![note_id.as_str()]).map_err(db_err)?;
        rows.next()
            .map_err(db_err)?
            .map(|r| r.get::<_, i64>(0))
            .transpose()
            .map_err(db_err)?
    };
    let Some(note_row_id) = note_row_id else {
        return Err(StorageError::NotFound(format!(
            "note '{}'",
            note_id.as_str()
        )));
    };
    let file_row_ids: Vec<i64> = {
        let mut stmt = tx
            .prepare_cached("SELECT id FROM file WHERE parent_id = ?1")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![note_id.as_str()], |row| row.get::<_, i64>(0))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };
    tx.prepare_cached("DELETE FROM notes_fts WHERE rowid = ?1")
        .map_err(db_err)?
        .execute(params![note_row_id])
        .map_err(db_err)?;
    if !file_row_ids.is_empty() {
        let mut del_fts = tx
            .prepare_cached("DELETE FROM files_fts WHERE rowid = ?1")
            .map_err(db_err)?;
        for f_row_id in file_row_ids {
            del_fts.execute(params![f_row_id]).map_err(db_err)?;
        }
    }
    tx.prepare_cached("DELETE FROM file WHERE parent_id = ?1")
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)?;
    tx.prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1")
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)?;
    tx.prepare_cached("DELETE FROM note_local_version WHERE note_object_id = ?1")
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)?;
    tx.prepare_cached("DELETE FROM ai_note_state WHERE note_object_id = ?1")
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)?;
    tx.prepare_cached("DELETE FROM ai_job_queue WHERE note_object_id = ?1")
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)?;
    tx.prepare_cached("DELETE FROM note_sync_base WHERE object_id = ?1")
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)?;
    tx.prepare_cached("DELETE FROM note WHERE id = ?1")
        .map_err(db_err)?
        .execute(params![note_row_id])
        .map_err(db_err)?;
    Ok(())
}
