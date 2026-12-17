//! Persistent offline FIFO mutation queue with backoff and ID remapping.
//!
//! Fixes two legacy bugs from `webview.js`:
//! 1. Head-of-line deadlock + 500 ms spin loop: failed items get exponential
//!    backoff `next_retry_at` and only block causally dependent mutations (same
//!    `source_id` or referencing a blocked local ID), allowing unrelated mutations
//!    to proceed immediately.
//! 2. Local ID remapping: transactionally rewrites `local_id -> remote_id` across
//!    pending queue entries when an offline entity is created on the server.

use crate::migrations::db_err;
use ds_types::{ObjectId, StorageError, SyncActionKind, SyncQueueItem};
use rusqlite::{Connection, Transaction, params};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Maximum exponential backoff delay in seconds (`5 minutes`).
pub const MAX_BACKOFF_SECS: i64 = 300;

/// Computes exponential backoff in seconds (`1, 2, 4, ..., 300`).
///
/// # Examples
///
/// ```
/// use ds_storage::sync_queue::compute_backoff_secs;
///
/// assert_eq!(compute_backoff_secs(0), 1);
/// assert_eq!(compute_backoff_secs(1), 2);
/// assert_eq!(compute_backoff_secs(5), 32);
/// assert_eq!(compute_backoff_secs(20), 300);
/// ```
#[must_use]
pub fn compute_backoff_secs(retry_count: u32) -> i64 {
    1_i64
        .checked_shl(retry_count.min(9))
        .unwrap_or(MAX_BACKOFF_SECS)
        .min(MAX_BACKOFF_SECS)
}

/// Serializes a [`SyncActionKind`] to its canonical snake_case string.
pub(crate) fn action_to_str(action: SyncActionKind) -> Result<String, StorageError> {
    let val = serde_json::to_value(action).map_err(|e| StorageError::Serde(e.to_string()))?;
    val.as_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| StorageError::Serde("sync action did not serialize to string".to_owned()))
}

/// Deserializes a [`SyncActionKind`] from its stored snake_case string.
pub(crate) fn str_to_action(raw: &str) -> Result<SyncActionKind, StorageError> {
    serde_json::from_value(Value::String(raw.to_owned()))
        .map_err(|e| StorageError::Serde(format!("unknown sync action '{raw}': {e}")))
}

/// Appends a mutation to the persistent `sync` table and returns its queue ID.
///
/// # Errors
/// Returns [`StorageError`] if action serialization or SQLite insertion fails.
pub fn enqueue(conn: &Connection, item: &SyncQueueItem) -> Result<i64, StorageError> {
    let action_str = action_to_str(item.action)?;
    let mut stmt = conn
        .prepare_cached(
            "INSERT INTO sync (action, source, data, ctime, retry_count, next_retry_at, last_error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .map_err(db_err)?;
    stmt.execute(params![
        action_str,
        item.source_id.as_str(),
        item.payload_json,
        item.ctime,
        i64::from(item.retry_count),
        item.next_retry_at,
        item.last_error,
    ])
    .map_err(db_err)?;
    Ok(conn.last_insert_rowid())
}

/// Lists all queued items in strict FIFO (`id ASC`) order.
///
/// # Errors
/// Returns [`StorageError`] if querying or decoding fails.
pub fn list_all(conn: &Connection) -> Result<Vec<SyncQueueItem>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT id, action, source, data, ctime, retry_count, next_retry_at, last_error
             FROM sync
             ORDER BY id ASC",
        )
        .map_err(db_err)?;

    let rows = stmt
        .query_map([], |row| {
            let action_raw: String = row.get(1)?;
            let source_raw: String = row.get(2)?;
            let retry_i64: i64 = row.get(5)?;
            Ok((
                row.get::<_, i64>(0)?,
                action_raw,
                source_raw,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                u32::try_from(retry_i64.max(0)).unwrap_or(u32::MAX),
                row.get::<_, i64>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })
        .map_err(db_err)?;

    let mut items = Vec::new();
    for row in rows {
        let (id, action_raw, source_raw, payload_json, ctime, retry_count, next_retry_at, last_error) =
            row.map_err(db_err)?;
        items.push(SyncQueueItem {
            id,
            action: str_to_action(&action_raw)?,
            source_id: ObjectId::from(source_raw),
            payload_json,
            ctime,
            retry_count,
            next_retry_at,
            last_error,
        });
    }
    Ok(items)
}

/// Returns the oldest eligible sync queue item ready at `now_epoch` without head-of-line deadlock.
///
/// Items in backoff (`next_retry_at > now_epoch`) block only subsequent items targeting
/// the same `source_id` or referencing a blocked local ID in their JSON payload, while
/// independent items later in the queue remain eligible for immediate execution.
///
/// # Errors
/// Returns [`StorageError`] if reading the queue fails.
pub fn peek_eligible_head(
    conn: &Connection,
    now_epoch: i64,
) -> Result<Option<SyncQueueItem>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT id, action, source, data, ctime, retry_count, next_retry_at, last_error
             FROM sync
             ORDER BY id ASC",
        )
        .map_err(db_err)?;

    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut blocked_ids: HashSet<String> = HashSet::new();

    while let Some(row) = rows.next().map_err(db_err)? {
        let id: i64 = row.get(0).map_err(db_err)?;
        let action_raw: String = row.get(1).map_err(db_err)?;
        let source_raw: String = row.get(2).map_err(db_err)?;
        let payload_json: String = row.get(3).map_err(db_err)?;
        let ctime: i64 = row.get(4).map_err(db_err)?;
        let retry_i64: i64 = row.get(5).map_err(db_err)?;
        let next_retry_at: i64 = row.get(6).map_err(db_err)?;
        let last_error: Option<String> = row.get(7).map_err(db_err)?;

        let refs = extract_referenced_local_ids(&payload_json);

        if next_retry_at > now_epoch {
            blocked_ids.insert(source_raw);
            continue;
        }

        let depends_on_blocked =
            blocked_ids.contains(&source_raw) || refs.iter().any(|r| blocked_ids.contains(r));

        if depends_on_blocked {
            blocked_ids.insert(source_raw);
            continue;
        }

        let item = SyncQueueItem {
            id,
            action: str_to_action(&action_raw)?,
            source_id: ObjectId::from(source_raw),
            payload_json,
            ctime,
            retry_count: u32::try_from(retry_i64.max(0)).unwrap_or(u32::MAX),
            next_retry_at,
            last_error,
        };
        return Ok(Some(item));
    }

    Ok(None)
}

/// Increments `retry_count` and sets `next_retry_at` and `last_error` on a failed item.
///
/// # Errors
/// Returns [`StorageError::NotFound`] if `queue_id` does not exist, or [`StorageError::Database`].
pub fn mark_retry(
    conn: &Connection,
    queue_id: i64,
    next_retry_at: i64,
    error_msg: &str,
) -> Result<(), StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "UPDATE sync
             SET retry_count = retry_count + 1,
                 next_retry_at = ?1,
                 last_error = ?2
             WHERE id = ?3",
        )
        .map_err(db_err)?;
    let affected = stmt
        .execute(params![next_retry_at, error_msg, queue_id])
        .map_err(db_err)?;

    if affected == 0 {
        return Err(StorageError::NotFound(format!("sync item {queue_id}")));
    }
    Ok(())
}

/// Deletes a completed sync queue item by `queue_id`.
///
/// # Errors
/// Returns [`StorageError`] if deletion fails.
pub fn complete(conn: &Connection, queue_id: i64) -> Result<(), StorageError> {
    let mut stmt = conn
        .prepare_cached("DELETE FROM sync WHERE id = ?1")
        .map_err(db_err)?;
    stmt.execute(params![queue_id]).map_err(db_err)?;
    Ok(())
}

/// Clears transient retry counters and backoff timestamps so recovery can retry immediately.
///
/// # Errors
/// Returns [`StorageError::Database`] if updating the queue fails.
pub fn reset_backoff(conn: &Connection) -> Result<usize, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "UPDATE sync
             SET retry_count = 0,
                 next_retry_at = 0
             WHERE retry_count > 0 OR next_retry_at > 0",
        )
        .map_err(db_err)?;
    stmt.execute([]).map_err(db_err)
}

/// Returns all distinct `source` IDs currently referenced by pending rows in `sync`.
pub(crate) fn pending_source_ids_in_tx(
    tx: &Transaction<'_>,
) -> Result<HashSet<String>, StorageError> {
    let mut stmt = tx
        .prepare_cached("SELECT DISTINCT source FROM sync")
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_err)?;
    rows.collect::<Result<HashSet<String>, _>>().map_err(db_err)
}

/// Deletes all pending `sync` rows targeting `source_id`.
pub(crate) fn delete_for_source_in_tx(
    tx: &Transaction<'_>,
    source_id: &ObjectId,
) -> Result<usize, StorageError> {
    tx.prepare_cached("DELETE FROM sync WHERE source = ?1")
        .map_err(db_err)?
        .execute(params![source_id.as_str()])
        .map_err(db_err)
}

/// Returns `true` if `source_id` has any pending row matching `actions`.
pub(crate) fn has_pending_action_in_tx(
    tx: &Transaction<'_>,
    source_id: &ObjectId,
    actions: &[SyncActionKind],
) -> Result<bool, StorageError> {
    let rows = list_for_source_in_tx(tx, source_id)?;
    Ok(rows.iter().any(|(_, act, _)| actions.contains(act)))
}

fn list_for_source_in_tx(
    tx: &Transaction<'_>,
    source_id: &ObjectId,
) -> Result<Vec<(i64, SyncActionKind, String)>, StorageError> {
    let mut stmt = tx
        .prepare_cached(
            "SELECT id, action, data FROM sync WHERE source = ?1 ORDER BY id ASC",
        )
        .map_err(db_err)?;
    let mapped = stmt
        .query_map(params![source_id.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(db_err)?;
    let mut out = Vec::new();
    for row in mapped {
        let (id, action_raw, data) = row.map_err(db_err)?;
        out.push((id, str_to_action(&action_raw)?, data));
    }
    Ok(out)
}

fn update_queued_row_in_tx(
    tx: &Transaction<'_>,
    queue_id: i64,
    action: SyncActionKind,
    payload_json: &str,
    ctime: i64,
) -> Result<(), StorageError> {
    let action_str = action_to_str(action)?;
    tx.prepare_cached(
        "UPDATE sync
         SET action = ?1,
             data = ?2,
             ctime = ?3,
             retry_count = 0,
             next_retry_at = 0
         WHERE id = ?4",
    )
    .map_err(db_err)?
    .execute(params![action_str, payload_json, ctime, queue_id])
    .map_err(db_err)?;
    Ok(())
}

fn delete_rows_by_id_in_tx(tx: &Transaction<'_>, ids: &[i64]) -> Result<(), StorageError> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut stmt = tx
        .prepare_cached("DELETE FROM sync WHERE id = ?1")
        .map_err(db_err)?;
    for id in ids {
        stmt.execute(params![id]).map_err(db_err)?;
    }
    Ok(())
}

fn payload_recycle_flag(payload_json: &str) -> bool {
    serde_json::from_str::<Value>(payload_json)
        .ok()
        .and_then(|v| v.get("recycle").and_then(Value::as_bool))
        .unwrap_or(true)
}

fn payload_category(payload_json: &str) -> String {
    serde_json::from_str::<Value>(payload_json)
        .ok()
        .and_then(|v| {
            v.get("category")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_default()
}

fn merge_set_note_payload(existing_json: &str, incoming_json: &str) -> String {
    let existing_val = serde_json::from_str::<Value>(existing_json).ok();
    let incoming_val = serde_json::from_str::<Value>(incoming_json).ok();

    let mut base: Map<String, Value> = match incoming_val {
        Some(Value::Object(map)) => map,
        _ => match existing_val {
            Some(Value::Object(ref map)) => map.clone(),
            _ => return incoming_json.to_owned(),
        },
    };

    let existing_ver = existing_val
        .as_ref()
        .and_then(|v| v.get("ver"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if base
        .get("ver")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
        && let Some(ver) = existing_ver
    {
        base.insert("ver".into(), Value::String(ver));
    }

    let mut deleted: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for src in [existing_val.as_ref(), None] {
        if let Some(arr) = src
            .and_then(|v| v.get("deleted_attachments"))
            .and_then(Value::as_array)
        {
            for item in arr {
                if let Some(s) = item.as_str()
                    && !s.is_empty()
                    && seen.insert(s.to_owned())
                {
                    deleted.push(s.to_owned());
                }
            }
        }
    }
    if let Some(arr) = base.get("deleted_attachments").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && !s.is_empty()
                && seen.insert(s.to_owned())
            {
                deleted.push(s.to_owned());
            }
        }
    }
    if !deleted.is_empty() {
        base.insert("deleted_attachments".into(), serde_json::json!(deleted));
    }

    Value::Object(base).to_string()
}

/// Inserts a sync queue mutation transactionally while coalescing redundant offline edits
/// and cancelling local-only create+delete cycles that would otherwise deadlock sync.
pub(crate) fn enqueue_coalesced_in_tx(
    tx: &Transaction<'_>,
    item: &SyncQueueItem,
) -> Result<i64, StorageError> {
    let existing = list_for_source_in_tx(tx, &item.source_id)?;

    match item.action {
        SyncActionKind::CreateNote
        | SyncActionKind::CreateNoteWithFile
        | SyncActionKind::SetNote
        | SyncActionKind::SetNoteWithFile => {
            let has_trailing_delete = existing
                .last()
                .is_some_and(|(_, a, _)| *a == SyncActionKind::DeleteNote);
            if !has_trailing_delete
                && let Some((id, act, _)) = existing.iter().find(|(_, a, _)| {
                    matches!(
                        a,
                        SyncActionKind::CreateNote | SyncActionKind::CreateNoteWithFile
                    )
                })
            {
                let next_act = if *act == SyncActionKind::CreateNoteWithFile
                    || matches!(
                        item.action,
                        SyncActionKind::CreateNoteWithFile | SyncActionKind::SetNoteWithFile
                    ) {
                    SyncActionKind::CreateNoteWithFile
                } else {
                    SyncActionKind::CreateNote
                };
                update_queued_row_in_tx(tx, *id, next_act, &item.payload_json, item.ctime)?;
                return Ok(*id);
            }
            if let Some((last_id, last_act, last_data)) = existing.last()
                && matches!(
                    last_act,
                    SyncActionKind::SetNote | SyncActionKind::SetNoteWithFile
                )
            {
                let next_act = if *last_act == SyncActionKind::SetNoteWithFile
                    || item.action == SyncActionKind::SetNoteWithFile
                {
                    SyncActionKind::SetNoteWithFile
                } else {
                    SyncActionKind::SetNote
                };
                let merged_payload = merge_set_note_payload(last_data, &item.payload_json);
                update_queued_row_in_tx(tx, *last_id, next_act, &merged_payload, item.ctime)?;
                return Ok(*last_id);
            }
            enqueue(tx, item)
        }
        SyncActionKind::DeleteNote => {
            let recycle = payload_recycle_flag(&item.payload_json);
            if !recycle {
                let is_local_only = existing.iter().any(|(_, a, _)| {
                    matches!(
                        a,
                        SyncActionKind::CreateNote | SyncActionKind::CreateNoteWithFile
                    )
                });
                if is_local_only {
                    delete_for_source_in_tx(tx, &item.source_id)?;
                    return Ok(0);
                }
                let superseded: Vec<i64> = existing
                    .iter()
                    .filter(|(_, a, _)| {
                        matches!(
                            a,
                            SyncActionKind::SetNote
                                | SyncActionKind::SetNoteWithFile
                                | SyncActionKind::SetShortcut
                        )
                    })
                    .map(|(id, _, _)| *id)
                    .collect();
                delete_rows_by_id_in_tx(tx, &superseded)?;
                return enqueue(tx, item);
            }
            if let Some((last_id, SyncActionKind::DeleteNote, last_data)) = existing.last()
                && payload_recycle_flag(last_data)
            {
                return Ok(*last_id);
            }
            enqueue(tx, item)
        }
        SyncActionKind::RestoreNote => {
            if let Some((last_id, SyncActionKind::RestoreNote, _)) = existing.last() {
                return Ok(*last_id);
            }
            enqueue(tx, item)
        }
        SyncActionKind::CreateNotebook | SyncActionKind::SetNotebook => {
            if let Some((id, SyncActionKind::CreateNotebook, _)) = existing
                .iter()
                .find(|(_, a, _)| *a == SyncActionKind::CreateNotebook)
            {
                update_queued_row_in_tx(
                    tx,
                    *id,
                    SyncActionKind::CreateNotebook,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*id);
            }
            if let Some((last_id, SyncActionKind::SetNotebook, _)) = existing.last() {
                update_queued_row_in_tx(
                    tx,
                    *last_id,
                    SyncActionKind::SetNotebook,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*last_id);
            }
            enqueue(tx, item)
        }
        SyncActionKind::DeleteNotebook => {
            let is_local_only = existing
                .iter()
                .any(|(_, a, _)| *a == SyncActionKind::CreateNotebook);
            if is_local_only {
                delete_for_source_in_tx(tx, &item.source_id)?;
                return Ok(0);
            }
            let superseded: Vec<i64> = existing
                .iter()
                .filter(|(_, a, _)| {
                    matches!(
                        a,
                        SyncActionKind::SetNotebook
                            | SyncActionKind::ArchiveNotebook
                            | SyncActionKind::SetAsPreset
                            | SyncActionKind::SetShortcut
                    )
                })
                .map(|(id, _, _)| *id)
                .collect();
            delete_rows_by_id_in_tx(tx, &superseded)?;
            enqueue(tx, item)
        }
        SyncActionKind::CreateSmart | SyncActionKind::SetSmart => {
            if let Some((id, SyncActionKind::CreateSmart, _)) = existing
                .iter()
                .find(|(_, a, _)| *a == SyncActionKind::CreateSmart)
            {
                update_queued_row_in_tx(
                    tx,
                    *id,
                    SyncActionKind::CreateSmart,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*id);
            }
            if let Some((last_id, SyncActionKind::SetSmart, _)) = existing.last() {
                update_queued_row_in_tx(
                    tx,
                    *last_id,
                    SyncActionKind::SetSmart,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*last_id);
            }
            enqueue(tx, item)
        }
        SyncActionKind::DeleteSmart => {
            let is_local_only = existing
                .iter()
                .any(|(_, a, _)| *a == SyncActionKind::CreateSmart);
            if is_local_only {
                delete_for_source_in_tx(tx, &item.source_id)?;
                return Ok(0);
            }
            let superseded: Vec<i64> = existing
                .iter()
                .filter(|(_, a, _)| *a == SyncActionKind::SetSmart)
                .map(|(id, _, _)| *id)
                .collect();
            delete_rows_by_id_in_tx(tx, &superseded)?;
            enqueue(tx, item)
        }
        SyncActionKind::CreateTodo | SyncActionKind::SetTodo => {
            if let Some((id, SyncActionKind::CreateTodo, _)) = existing
                .iter()
                .find(|(_, a, _)| *a == SyncActionKind::CreateTodo)
            {
                update_queued_row_in_tx(
                    tx,
                    *id,
                    SyncActionKind::CreateTodo,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*id);
            }
            if let Some((last_id, SyncActionKind::SetTodo, _)) = existing.last() {
                update_queued_row_in_tx(
                    tx,
                    *last_id,
                    SyncActionKind::SetTodo,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*last_id);
            }
            enqueue(tx, item)
        }
        SyncActionKind::DeleteTodo => {
            let is_local_only = existing
                .iter()
                .any(|(_, a, _)| *a == SyncActionKind::CreateTodo);
            if is_local_only {
                delete_for_source_in_tx(tx, &item.source_id)?;
                return Ok(0);
            }
            let superseded: Vec<i64> = existing
                .iter()
                .filter(|(_, a, _)| *a == SyncActionKind::SetTodo)
                .map(|(id, _, _)| *id)
                .collect();
            delete_rows_by_id_in_tx(tx, &superseded)?;
            enqueue(tx, item)
        }
        SyncActionKind::SetShortcut => {
            let cat = payload_category(&item.payload_json);
            if let Some((last_id, SyncActionKind::SetShortcut, last_data)) = existing.last()
                && payload_category(last_data) == cat
            {
                update_queued_row_in_tx(
                    tx,
                    *last_id,
                    SyncActionKind::SetShortcut,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*last_id);
            }
            enqueue(tx, item)
        }
        SyncActionKind::DeleteShortcut => {
            let cat = payload_category(&item.payload_json);
            if let Some((last_id, SyncActionKind::SetShortcut, last_data)) = existing.last()
                && (cat.is_empty() || payload_category(last_data) == cat)
            {
                complete(tx, *last_id)?;
                return Ok(0);
            }
            if existing.iter().any(|(_, a, _)| {
                matches!(
                    a,
                    SyncActionKind::CreateNote
                        | SyncActionKind::CreateNoteWithFile
                        | SyncActionKind::CreateNotebook
                        | SyncActionKind::CreateSmart
                )
            }) {
                return Ok(0);
            }
            enqueue(tx, item)
        }
        _ => enqueue(tx, item),
    }
}

/// Returns the current number of pending items in the sync queue.
///
/// # Errors
/// Returns [`StorageError::Database`] if the count query fails.
pub fn queue_len(conn: &Connection) -> Result<usize, StorageError> {
    let mut stmt = conn
        .prepare_cached("SELECT COUNT(*) FROM sync")
        .map_err(db_err)?;
    let count: i64 = stmt.query_row([], |row| row.get(0)).map_err(db_err)?;
    Ok(usize::try_from(count.max(0)).unwrap_or(0))
}

/// Transactionally rewrites all references from `local_id` to `remote_id` inside `sync` rows.
///
/// Updates both `sync.source` and ID-bearing JSON payload fields (`object_id`,
/// `remote_object_id`, `parent_id`, `note_id`, `smart_id`, `file_id`, `ref_object_id`,
/// `source_id`, `id`, `ids`) without corrupting unrelated text fields.
///
/// # Errors
/// Returns [`StorageError`] if reading, JSON rewriting, or updating rows fails.
pub fn remap_local_id_in_tx(
    tx: &Transaction<'_>,
    local_id: &ObjectId,
    remote_id: &ObjectId,
) -> Result<usize, StorageError> {
    let local_str = local_id.as_str();
    let remote_str = remote_id.as_str();
    if local_str == remote_str {
        return Ok(0);
    }

    let mut updated_rows = 0usize;
    let rows: Vec<(i64, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT id, source, data FROM sync
                 WHERE source = ?1 OR instr(data, ?1) > 0
                 ORDER BY id ASC",
            )
            .map_err(db_err)?;
        let mapped = stmt
            .query_map(params![local_str], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(db_err)?;
        mapped.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };

    for (id, source, data) in rows {
        let new_source = if source == local_str {
            remote_str.to_owned()
        } else {
            source.clone()
        };
        let source_changed = new_source != source;

        let (new_data, data_changed) = rewrite_payload_json(&data, local_str, remote_str)?;
        if source_changed || data_changed {
            tx.execute(
                "UPDATE sync SET source = ?1, data = ?2 WHERE id = ?3",
                params![new_source, new_data, id],
            )
            .map_err(db_err)?;
            updated_rows += 1;
        }
    }

    Ok(updated_rows)
}

const ID_KEYS: &[&str] = &[
    "object_id",
    "remote_object_id",
    "parent_id",
    "notebook_id",
    "notebook_ids",
    "note_id",
    "smart_id",
    "file_id",
    "ref_object_id",
    "source_id",
    "id",
    "ids",
];

fn extract_referenced_local_ids(payload_json: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<Value>(payload_json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_local_refs(&val, false, &mut out);
    out
}

fn collect_local_refs(val: &Value, in_id_key: bool, out: &mut Vec<String>) {
    match val {
        Value::String(s) if in_id_key && ObjectId::from(s.as_str()).is_local() => {
            out.push(s.clone());
        }
        Value::Array(items) => {
            for item in items {
                collect_local_refs(item, in_id_key, out);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if k == "query"
                    && let Value::String(raw_q) = v
                    && let Ok(inner) = serde_json::from_str::<Value>(raw_q)
                {
                    collect_local_refs(&inner, false, out);
                    continue;
                }
                let child_is_id = in_id_key || ID_KEYS.contains(&k.as_str());
                collect_local_refs(v, child_is_id, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn rewrite_payload_json(
    raw: &str,
    local_id: &str,
    remote_id: &str,
) -> Result<(String, bool), StorageError> {
    if raw.trim().is_empty() {
        return Ok((raw.to_owned(), false));
    }
    let Ok(mut val) = serde_json::from_str::<Value>(raw) else {
        return Ok((raw.to_owned(), false));
    };
    let changed = rewrite_json_value(&mut val, false, local_id, remote_id);
    if !changed {
        return Ok((raw.to_owned(), false));
    }
    let encoded = serde_json::to_string(&val).map_err(|e| StorageError::Serde(e.to_string()))?;
    Ok((encoded, true))
}

fn rewrite_json_value(
    val: &mut Value,
    in_id_key: bool,
    local_id: &str,
    remote_id: &str,
) -> bool {
    match val {
        Value::String(s) => {
            if in_id_key && s == local_id {
                *s = remote_id.to_owned();
                return true;
            }
            if s.starts_with("notestation://local/") && s.ends_with(local_id) {
                let prefix_len = s.len() - local_id.len();
                if s[..prefix_len].ends_with('/') {
                    let updated = format!(
                        "{}{}",
                        s[..prefix_len].replacen("notestation://local/", "notestation://remote/", 1),
                        remote_id
                    );
                    *s = updated;
                    return true;
                }
            }
            false
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= rewrite_json_value(item, in_id_key, local_id, remote_id);
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for (k, v) in map.iter_mut() {
                if k == "query"
                    && let Value::String(raw_q) = v
                    && let Ok(mut inner) = serde_json::from_str::<Value>(raw_q)
                    && rewrite_json_value(&mut inner, false, local_id, remote_id)
                    && let Ok(encoded) = serde_json::to_string(&inner)
                {
                    *raw_q = encoded;
                    changed = true;
                    continue;
                }
                let child_is_id = in_id_key || ID_KEYS.contains(&k.as_str());
                changed |= rewrite_json_value(v, child_is_id, local_id, remote_id);
            }
            changed
        }
        _ => false,
    }
}
