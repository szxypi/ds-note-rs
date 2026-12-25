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
use ds_types::{
    ConflictMarkResult, ObjectId, StorageError, SyncActionKind, SyncConflictRecord, SyncQueueItem,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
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
        let (
            id,
            action_raw,
            source_raw,
            payload_json,
            ctime,
            retry_count,
            next_retry_at,
            last_error,
        ) = row.map_err(db_err)?;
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
/// Items in backoff (`next_retry_at > now_epoch`) or quarantined in `status = 'conflict'`
/// block only subsequent items targeting the same `source_id` or referencing a blocked local ID
/// in their JSON payload, while independent items later in the queue remain eligible for execution.
///
/// # Errors
/// Returns [`StorageError`] if reading the queue fails.
pub fn peek_eligible_head(
    conn: &Connection,
    now_epoch: i64,
) -> Result<Option<SyncQueueItem>, StorageError> {
    Ok(peek_eligible_head_with_revision(conn, now_epoch)?.map(|(item, _)| item))
}

/// Returns the oldest eligible sync queue item alongside its monotonic `revision`.
///
/// # Errors
/// Returns [`StorageError`] if reading the queue fails.
pub fn peek_eligible_head_with_revision(
    conn: &Connection,
    now_epoch: i64,
) -> Result<Option<(SyncQueueItem, i64)>, StorageError> {
    Ok(list_eligible_batch(conn, now_epoch, 1)?.into_iter().next())
}

/// Lists up to `limit` causally independent eligible queue items in FIFO order alongside their
/// `revision` values, preserving the same backoff/conflict blocking semantics as
/// [`peek_eligible_head_with_revision`] while skipping items that depend on earlier batch entries.
pub fn list_eligible_batch(
    conn: &Connection,
    now_epoch: i64,
    limit: usize,
) -> Result<Vec<(SyncQueueItem, i64)>, StorageError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare_cached(
            "SELECT id, action, source, data, ctime, retry_count, next_retry_at,
                    last_error, revision, status
             FROM sync
             ORDER BY id ASC",
        )
        .map_err(db_err)?;

    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut blocked_ids: HashSet<String> = HashSet::new();
    let mut batch_sources: HashSet<String> = HashSet::with_capacity(limit);
    let mut out: Vec<(SyncQueueItem, i64)> = Vec::with_capacity(limit.min(256));

    while out.len() < limit {
        let Some(row) = rows.next().map_err(db_err)? else {
            break;
        };
        let id: i64 = row.get(0).map_err(db_err)?;
        let action_raw: String = row.get(1).map_err(db_err)?;
        let source_raw: String = row.get(2).map_err(db_err)?;
        let payload_json: String = row.get(3).map_err(db_err)?;
        let ctime: i64 = row.get(4).map_err(db_err)?;
        let retry_i64: i64 = row.get(5).map_err(db_err)?;
        let next_retry_at: i64 = row.get(6).map_err(db_err)?;
        let last_error: Option<String> = row.get(7).map_err(db_err)?;
        let revision: i64 = row.get(8).map_err(db_err)?;
        let status: String = row.get(9).map_err(db_err)?;

        let refs = extract_referenced_local_ids(&payload_json);

        if status == "conflict" || next_retry_at > now_epoch {
            blocked_ids.insert(source_raw);
            continue;
        }

        let depends_on_blocked =
            blocked_ids.contains(&source_raw) || refs.iter().any(|r| blocked_ids.contains(r));
        if depends_on_blocked {
            blocked_ids.insert(source_raw);
            continue;
        }

        // Causal dependencies within the batch:
        // 1. Same entity touched twice (`source` matches an earlier selected `source`).
        // 2. This item references the ID of an earlier selected entity (`parent_id` pointing at
        //    a notebook being created/remapped in this batch, etc.). Shared remote parents like
        //    `nb_1` are NOT in `batch_sources`, so sibling notes under the same notebook remain
        //    independent and run concurrently.
        let conflicts_with_batch =
            batch_sources.contains(&source_raw) || refs.iter().any(|r| batch_sources.contains(r));
        if conflicts_with_batch {
            continue;
        }

        batch_sources.insert(source_raw.clone());
        out.push((
            SyncQueueItem {
                id,
                action: str_to_action(&action_raw)?,
                source_id: ObjectId::from(source_raw),
                payload_json,
                ctime,
                retry_count: u32::try_from(retry_i64.max(0)).unwrap_or(u32::MAX),
                next_retry_at,
                last_error,
            },
            revision,
        ));
    }

    Ok(out)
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
             WHERE id = ?3 AND status != 'conflict'",
        )
        .map_err(db_err)?;
    let affected = stmt
        .execute(params![next_retry_at, error_msg, queue_id])
        .map_err(db_err)?;

    if affected == 0 {
        let status: Option<String> = conn
            .prepare_cached("SELECT status FROM sync WHERE id = ?1")
            .map_err(db_err)?
            .query_row(params![queue_id], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        if status.as_deref() == Some("conflict") {
            return Ok(());
        }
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

/// Completes `queue_id` only if its `revision` still equals `expected_revision`;
/// otherwise leaves the row pending with already-pushed state stripped.
pub(crate) fn complete_checked_in_tx(
    tx: &Transaction<'_>,
    queue_id: i64,
    expected_revision: i64,
    sent_deleted_attachments: &[String],
    remapped_from_create: bool,
) -> Result<bool, StorageError> {
    let row: Option<(String, String, String, i64, String)> = tx
        .prepare_cached("SELECT action, source, data, revision, status FROM sync WHERE id = ?1")
        .map_err(db_err)?
        .query_row(params![queue_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()
        .map_err(db_err)?;

    let Some((action_raw, source, payload_json, current_revision, status)) = row else {
        return Ok(true);
    };
    // A row quarantined by another runner (possible after a lease handover) must not be
    // completed or silently rewritten back to pending by a stale in-flight push.
    if status == "conflict" {
        return Ok(false);
    }
    if current_revision == expected_revision {
        complete(tx, queue_id)?;
        return Ok(true);
    }

    let mut action = str_to_action(&action_raw)?;
    if remapped_from_create {
        action = match action {
            SyncActionKind::CreateNote => SyncActionKind::SetNote,
            SyncActionKind::CreateNoteWithFile => SyncActionKind::SetNoteWithFile,
            SyncActionKind::CreateNotebook => SyncActionKind::SetNotebook,
            SyncActionKind::CreateSmart => SyncActionKind::SetSmart,
            SyncActionKind::CreateTodo => SyncActionKind::SetTodo,
            other => other,
        };
    }

    let sent_set: HashSet<&str> = sent_deleted_attachments
        .iter()
        .map(String::as_str)
        .collect();
    let latest_ver: Option<String> = tx
        .prepare_cached("SELECT ver FROM note WHERE object_id = ?1")
        .map_err(db_err)?
        .query_row(params![source], |r| r.get::<_, String>(0))
        .optional()
        .map_err(db_err)?
        .filter(|v| !v.is_empty());

    let next_payload = match serde_json::from_str::<Value>(&payload_json) {
        Ok(Value::Object(mut map)) => {
            if !sent_set.is_empty()
                && let Some(Value::Array(arr)) = map.get_mut("deleted_attachments")
            {
                arr.retain(|v| v.as_str().is_none_or(|s| !sent_set.contains(s)));
                if arr.is_empty() {
                    map.remove("deleted_attachments");
                }
            }
            if let Some(ver) = latest_ver {
                map.insert("ver".into(), Value::String(ver));
            }
            Value::Object(map).to_string()
        }
        _ => payload_json,
    };

    let next_action_str = action_to_str(action)?;
    tx.prepare_cached(
        "UPDATE sync
         SET action = ?1,
             data = ?2,
             retry_count = 0,
             next_retry_at = 0,
             status = 'pending',
             conflict_json = NULL,
             last_error = NULL
         WHERE id = ?3",
    )
    .map_err(db_err)?
    .execute(params![next_action_str, next_payload, queue_id])
    .map_err(db_err)?;
    Ok(false)
}

/// Quarantines `queue_id` as `status = 'conflict'` when `revision == expected_revision`
/// and the row is still `'pending'`.
pub(crate) fn mark_conflict(
    conn: &mut Connection,
    queue_id: i64,
    expected_revision: i64,
    record: &SyncConflictRecord,
) -> Result<ConflictMarkResult, StorageError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let row: Option<(i64, String)> = tx
        .prepare_cached("SELECT revision, status FROM sync WHERE id = ?1")
        .map_err(db_err)?
        .query_row(params![queue_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(db_err)?;
    if row
        .as_ref()
        .is_none_or(|(rev, status)| *rev != expected_revision || status != "pending")
    {
        return Ok(ConflictMarkResult::StaleRevision);
    }
    let json = serde_json::to_string(record).map_err(|e| StorageError::Serde(e.to_string()))?;
    let affected = tx
        .prepare_cached(
            "UPDATE sync
             SET status = 'conflict',
                 conflict_json = ?1,
                 last_error = '1064 NoteConflict',
                 retry_count = 0,
                 next_retry_at = 0
             WHERE id = ?2 AND revision = ?3 AND status != 'conflict'",
        )
        .map_err(db_err)?
        .execute(params![json, queue_id, expected_revision])
        .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    if affected == 0 {
        Ok(ConflictMarkResult::StaleRevision)
    } else {
        Ok(ConflictMarkResult::Quarantined)
    }
}

/// Lists all quarantined conflict records in FIFO (`id ASC`) order.
pub(crate) fn list_conflicts(conn: &Connection) -> Result<Vec<SyncConflictRecord>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT id, conflict_json FROM sync
             WHERE status = 'conflict' AND conflict_json IS NOT NULL
             ORDER BY id ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        let (qid, raw) = row.map_err(db_err)?;
        if let Ok(mut rec) = serde_json::from_str::<SyncConflictRecord>(&raw) {
            rec.queue_id = qid;
            out.push(rec);
        }
    }
    Ok(out)
}

/// Loads the quarantined conflict record for `note_id`, if any.
pub(crate) fn get_conflict_for_note(
    conn: &Connection,
    note_id: &ObjectId,
) -> Result<Option<SyncConflictRecord>, StorageError> {
    let row: Option<(i64, String)> = conn
        .prepare_cached(
            "SELECT id, conflict_json FROM sync
             WHERE source = ?1 AND status = 'conflict' AND conflict_json IS NOT NULL
             ORDER BY id ASC
             LIMIT 1",
        )
        .map_err(db_err)?
        .query_row(params![note_id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(db_err)?;
    Ok(row.and_then(|(qid, raw)| {
        let mut rec = serde_json::from_str::<SyncConflictRecord>(&raw).ok()?;
        rec.queue_id = qid;
        Some(rec)
    }))
}

/// Removes any quarantined conflict rows targeting `note_id`.
pub(crate) fn clear_conflict_for_note(
    conn: &Connection,
    note_id: &ObjectId,
) -> Result<usize, StorageError> {
    conn.prepare_cached("DELETE FROM sync WHERE source = ?1 AND status = 'conflict'")
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)
}

/// Returns the number of queued mutations excluding quarantined conflict rows.
pub(crate) fn pending_non_conflict_len(conn: &Connection) -> Result<usize, StorageError> {
    let count: i64 = conn
        .prepare_cached("SELECT COUNT(*) FROM sync WHERE status != 'conflict'")
        .map_err(db_err)?
        .query_row([], |row| row.get(0))
        .map_err(db_err)?;
    Ok(usize::try_from(count.max(0)).unwrap_or(0))
}

/// Returns the number of quarantined conflict rows currently in `sync`.
pub(crate) fn conflict_count(conn: &Connection) -> Result<usize, StorageError> {
    let count: i64 = conn
        .prepare_cached(
            "SELECT COUNT(*) FROM sync WHERE status = 'conflict' AND conflict_json IS NOT NULL",
        )
        .map_err(db_err)?
        .query_row([], |row| row.get(0))
        .map_err(db_err)?;
    Ok(usize::try_from(count.max(0)).unwrap_or(0))
}

/// Clears transient retry counters and backoff timestamps so recovery can retry immediately.
///
/// Quarantined conflict rows remain paused until explicitly resolved or superseded by a local edit.
///
/// # Errors
/// Returns [`StorageError::Database`] if updating the queue fails.
pub fn reset_backoff(conn: &Connection) -> Result<usize, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "UPDATE sync
             SET retry_count = 0,
                 next_retry_at = 0
             WHERE status != 'conflict' AND (retry_count > 0 OR next_retry_at > 0)",
        )
        .map_err(db_err)?;
    stmt.execute([]).map_err(db_err)
}

/// Returns all distinct `source` IDs currently referenced by pending rows in `sync`.
pub(crate) fn pending_source_ids(conn: &Connection) -> Result<HashSet<String>, StorageError> {
    let mut stmt = conn
        .prepare_cached("SELECT DISTINCT source FROM sync")
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_err)?;
    rows.collect::<Result<HashSet<String>, _>>().map_err(db_err)
}

/// Returns the `source` IDs of all queued `delete_notebook` rows.
pub(crate) fn pending_notebook_deletions(
    conn: &Connection,
) -> Result<HashSet<ObjectId>, StorageError> {
    let action = action_to_str(SyncActionKind::DeleteNotebook)?;
    let mut stmt = conn
        .prepare_cached("SELECT DISTINCT source FROM sync WHERE action = ?1")
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![action], |row| row.get::<_, String>(0))
        .map_err(db_err)?;
    rows.map(|row| row.map(ObjectId::from).map_err(db_err))
        .collect()
}

const NOTE_ENTITY_ACTIONS_SQL: &str = "('create_note','create_note_with_file','set_note','set_note_with_file','delete_note','restore_note','copy_note')";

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

/// Deletes note-entity mutations (and any quarantined conflict row) targeting `note_id`,
/// preserving orthogonal shortcut and permission rows sharing the same `source`.
pub(crate) fn delete_note_actions_for_source_in_tx(
    tx: &Transaction<'_>,
    note_id: &ObjectId,
) -> Result<usize, StorageError> {
    let sql = format!(
        "DELETE FROM sync WHERE source = ?1 AND (status = 'conflict' OR action IN {NOTE_ENTITY_ACTIONS_SQL})"
    );
    tx.prepare_cached(&sql)
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)
}

/// Returns `true` if `note_id` has a note-entity mutation (or quarantined conflict row),
/// ignoring orthogonal shortcut and permission rows and optionally excluding `exclude_queue_id`.
pub(crate) fn has_note_sync_for_source_in_tx(
    tx: &Transaction<'_>,
    note_id: &ObjectId,
    exclude_queue_id: Option<i64>,
) -> Result<bool, StorageError> {
    let exists: bool = if let Some(excluded) = exclude_queue_id {
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM sync WHERE source = ?1 AND id != ?2 AND (status = 'conflict' OR action IN {NOTE_ENTITY_ACTIONS_SQL}))"
        );
        tx.prepare_cached(&sql)
            .map_err(db_err)?
            .query_row(params![note_id.as_str(), excluded], |row| row.get(0))
            .map_err(db_err)?
    } else {
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM sync WHERE source = ?1 AND (status = 'conflict' OR action IN {NOTE_ENTITY_ACTIONS_SQL}))"
        );
        tx.prepare_cached(&sql)
            .map_err(db_err)?
            .query_row(params![note_id.as_str()], |row| row.get(0))
            .map_err(db_err)?
    };
    Ok(exists)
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
        .prepare_cached("SELECT id, action, data FROM sync WHERE source = ?1 ORDER BY id ASC")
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
             next_retry_at = 0,
             revision = revision + 1,
             status = 'pending',
             conflict_json = NULL,
             last_error = NULL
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
    if let Some(arr) = existing_val
        .as_ref()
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
pub(crate) fn find_coalescable_row(
    existing: &[(i64, SyncActionKind, String)],
    matches_target: impl Fn(SyncActionKind) -> bool,
    is_barrier: impl Fn(SyncActionKind) -> bool,
) -> Option<&(i64, SyncActionKind, String)> {
    for row in existing.iter().rev() {
        if matches_target(row.1) {
            return Some(row);
        }
        if is_barrier(row.1) {
            return None;
        }
    }
    None
}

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
            if let Some((prev_id, prev_act, prev_data)) = find_coalescable_row(
                &existing,
                |a| matches!(a, SyncActionKind::SetNote | SyncActionKind::SetNoteWithFile),
                |a| matches!(a, SyncActionKind::DeleteNote | SyncActionKind::RestoreNote),
            ) {
                let next_act = if *prev_act == SyncActionKind::SetNoteWithFile
                    || item.action == SyncActionKind::SetNoteWithFile
                {
                    SyncActionKind::SetNoteWithFile
                } else {
                    SyncActionKind::SetNote
                };
                let merged_payload = merge_set_note_payload(prev_data, &item.payload_json);
                update_queued_row_in_tx(tx, *prev_id, next_act, &merged_payload, item.ctime)?;
                return Ok(*prev_id);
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
                                | SyncActionKind::DeleteNote
                                | SyncActionKind::RestoreNote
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
            if let Some((prev_id, SyncActionKind::SetNotebook, _)) = find_coalescable_row(
                &existing,
                |a| a == SyncActionKind::SetNotebook,
                |a| a == SyncActionKind::DeleteNotebook,
            ) {
                update_queued_row_in_tx(
                    tx,
                    *prev_id,
                    SyncActionKind::SetNotebook,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*prev_id);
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
            if let Some((prev_id, SyncActionKind::SetSmart, _)) = find_coalescable_row(
                &existing,
                |a| a == SyncActionKind::SetSmart,
                |a| a == SyncActionKind::DeleteSmart,
            ) {
                update_queued_row_in_tx(
                    tx,
                    *prev_id,
                    SyncActionKind::SetSmart,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*prev_id);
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
            if let Some((prev_id, SyncActionKind::SetTodo, _)) = find_coalescable_row(
                &existing,
                |a| a == SyncActionKind::SetTodo,
                |a| a == SyncActionKind::DeleteTodo,
            ) {
                update_queued_row_in_tx(
                    tx,
                    *prev_id,
                    SyncActionKind::SetTodo,
                    &item.payload_json,
                    item.ctime,
                )?;
                return Ok(*prev_id);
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
            let mut matched_set = None;
            for row in existing.iter().rev() {
                if row.1 == SyncActionKind::SetShortcut
                    && (cat.is_empty() || payload_category(&row.2) == cat)
                {
                    matched_set = Some(row.0);
                    break;
                }
                if row.1 == SyncActionKind::DeleteShortcut
                    && (cat.is_empty() || payload_category(&row.2) == cat)
                {
                    break;
                }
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
                let to_remove: Vec<i64> = existing
                    .iter()
                    .filter(|(_, a, d)| {
                        *a == SyncActionKind::SetShortcut
                            && (cat.is_empty() || payload_category(d) == cat)
                    })
                    .map(|(id, _, _)| *id)
                    .collect();
                delete_rows_by_id_in_tx(tx, &to_remove)?;
                return Ok(0);
            }
            if let Some(set_id) = matched_set {
                complete(tx, set_id)?;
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
    // Fast pre-filter: local IDs always carry one of these prefixes. Payloads containing only
    // remote IDs (the common case) skip JSON parsing entirely.
    if !["note_", "nb_", "todo_", "smart_", "file_"]
        .iter()
        .any(|prefix| payload_json.contains(prefix))
    {
        return Vec::new();
    }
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

fn rewrite_json_value(val: &mut Value, in_id_key: bool, local_id: &str, remote_id: &str) -> bool {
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
                        s[..prefix_len].replacen(
                            "notestation://local/",
                            "notestation://remote/",
                            1
                        ),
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
