//! Persistent sync baseline snapshots, local-to-remote ID remap log,
//! and advisory cross-process SQLite sync lease helpers.

use crate::migrations::db_err;
use ds_types::{NoteSyncBase, ObjectId, StorageError};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const SYNC_LEASE_META_KEY: &str = "sync_lease";
const MAX_REMAP_HOPS: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SyncLeasePayload {
    owner: String,
    expires_at: i64,
}

pub(crate) fn upsert_note_sync_base_in_tx(
    tx: &Transaction<'_>,
    base: &NoteSyncBase,
) -> Result<(), StorageError> {
    let tags_json =
        serde_json::to_string(&base.tags).map_err(|e| StorageError::Serde(e.to_string()))?;
    tx.prepare_cached(
        "INSERT INTO note_sync_base (
            object_id, ver, title, content, tags_json, parent_id,
            recycle, source_url, location, encrypt, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(object_id) DO UPDATE SET
            ver = excluded.ver,
            title = excluded.title,
            content = excluded.content,
            tags_json = excluded.tags_json,
            parent_id = excluded.parent_id,
            recycle = excluded.recycle,
            source_url = excluded.source_url,
            location = excluded.location,
            encrypt = excluded.encrypt,
            updated_at = excluded.updated_at",
    )
    .map_err(db_err)?
    .execute(params![
        base.object_id.as_str(),
        base.ver,
        base.title,
        base.content,
        tags_json,
        base.parent_id.as_str(),
        i64::from(base.recycle),
        base.source_url,
        base.location,
        i64::from(base.encrypt),
        base.updated_at,
    ])
    .map_err(db_err)?;
    Ok(())
}

pub(crate) fn update_note_sync_base_ver_in_tx(
    tx: &Transaction<'_>,
    object_id: &ObjectId,
    ver: &str,
) -> Result<(), StorageError> {
    tx.prepare_cached("UPDATE note_sync_base SET ver = ?1 WHERE object_id = ?2")
        .map_err(db_err)?
        .execute(params![ver, object_id.as_str()])
        .map_err(db_err)?;
    Ok(())
}

pub(crate) fn get_note_sync_base_ver_in_tx(
    tx: &Transaction<'_>,
    object_id: &ObjectId,
) -> Result<Option<String>, StorageError> {
    tx.prepare_cached("SELECT ver FROM note_sync_base WHERE object_id = ?1")
        .map_err(db_err)?
        .query_row(params![object_id.as_str()], |row| row.get::<_, String>(0))
        .optional()
        .map_err(db_err)
}

pub(crate) fn get_note_sync_base_in_conn(
    conn: &Connection,
    object_id: &ObjectId,
) -> Result<Option<NoteSyncBase>, StorageError> {
    let row = conn
        .prepare_cached(
            "SELECT object_id, ver, title, content, tags_json, parent_id,
                    recycle, source_url, location, encrypt, updated_at
             FROM note_sync_base
             WHERE object_id = ?1",
        )
        .map_err(db_err)?
        .query_row(params![object_id.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)? != 0,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, i64>(9)? != 0,
                r.get::<_, i64>(10)?,
            ))
        })
        .optional()
        .map_err(db_err)?;

    let Some((
        oid,
        ver,
        title,
        content,
        tags_json,
        parent_id,
        recycle,
        source_url,
        location,
        encrypt,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };

    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    Ok(Some(NoteSyncBase {
        object_id: ObjectId::from(oid),
        ver,
        title,
        content,
        tags,
        parent_id: ObjectId::from(parent_id),
        recycle,
        source_url,
        location,
        encrypt,
        updated_at,
    }))
}

pub(crate) fn record_id_remap_in_tx(
    tx: &Transaction<'_>,
    local_id: &ObjectId,
    remote_id: &ObjectId,
    remapped_at: i64,
) -> Result<(), StorageError> {
    if local_id == remote_id {
        return Ok(());
    }
    tx.prepare_cached(
        "INSERT INTO id_remap_log (local_id, remote_id, remapped_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(local_id) DO UPDATE SET
            remote_id = excluded.remote_id,
            remapped_at = excluded.remapped_at",
    )
    .map_err(db_err)?
    .execute(params![local_id.as_str(), remote_id.as_str(), remapped_at])
    .map_err(db_err)?;
    Ok(())
}

pub(crate) fn resolve_remapped_id_in_conn(
    conn: &Connection,
    id: &ObjectId,
) -> Result<Option<ObjectId>, StorageError> {
    let mut current = id.as_str().to_owned();
    let mut seen = HashSet::with_capacity(MAX_REMAP_HOPS);
    seen.insert(current.clone());
    let mut remapped = false;

    for _ in 0..MAX_REMAP_HOPS {
        let next: Option<String> = conn
            .prepare_cached("SELECT remote_id FROM id_remap_log WHERE local_id = ?1")
            .map_err(db_err)?
            .query_row(params![current], |row| row.get(0))
            .optional()
            .map_err(db_err)?;
        let Some(next_id) = next else {
            break;
        };
        if !seen.insert(next_id.clone()) {
            break;
        }
        current = next_id;
        remapped = true;
    }

    Ok(remapped.then(|| ObjectId::from(current)))
}

pub(crate) fn try_acquire_sync_lease(
    conn: &mut Connection,
    owner: &str,
    now_epoch: i64,
    ttl_secs: i64,
) -> Result<bool, StorageError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let raw: Option<String> = tx
        .prepare_cached("SELECT value FROM meta WHERE key = ?1")
        .map_err(db_err)?
        .query_row(params![SYNC_LEASE_META_KEY], |row| row.get(0))
        .optional()
        .map_err(db_err)?;

    let can_acquire = match raw.and_then(|s| serde_json::from_str::<SyncLeasePayload>(&s).ok()) {
        None => true,
        Some(existing) => existing.owner == owner || existing.expires_at <= now_epoch,
    };
    if !can_acquire {
        return Ok(false);
    }

    let expires_at = now_epoch.saturating_add(ttl_secs.max(1));
    let payload = serde_json::to_string(&SyncLeasePayload {
        owner: owner.to_owned(),
        expires_at,
    })
    .map_err(|e| StorageError::Serde(e.to_string()))?;
    tx.prepare_cached(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .map_err(db_err)?
    .execute(params![SYNC_LEASE_META_KEY, payload])
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    Ok(true)
}

pub(crate) fn renew_sync_lease(
    conn: &mut Connection,
    owner: &str,
    now_epoch: i64,
    ttl_secs: i64,
) -> Result<bool, StorageError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let raw: Option<String> = tx
        .prepare_cached("SELECT value FROM meta WHERE key = ?1")
        .map_err(db_err)?
        .query_row(params![SYNC_LEASE_META_KEY], |row| row.get(0))
        .optional()
        .map_err(db_err)?;

    let still_owned = raw
        .and_then(|s| serde_json::from_str::<SyncLeasePayload>(&s).ok())
        .is_some_and(|existing| existing.owner == owner);
    if !still_owned {
        return Ok(false);
    }

    let expires_at = now_epoch.saturating_add(ttl_secs.max(1));
    let payload = serde_json::to_string(&SyncLeasePayload {
        owner: owner.to_owned(),
        expires_at,
    })
    .map_err(|e| StorageError::Serde(e.to_string()))?;
    tx.prepare_cached(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .map_err(db_err)?
    .execute(params![SYNC_LEASE_META_KEY, payload])
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    Ok(true)
}

pub(crate) fn release_sync_lease(conn: &mut Connection, owner: &str) -> Result<(), StorageError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let raw: Option<String> = tx
        .prepare_cached("SELECT value FROM meta WHERE key = ?1")
        .map_err(db_err)?
        .query_row(params![SYNC_LEASE_META_KEY], |row| row.get(0))
        .optional()
        .map_err(db_err)?;
    let owned_by_caller = raw
        .and_then(|s| serde_json::from_str::<SyncLeasePayload>(&s).ok())
        .is_some_and(|existing| existing.owner == owner);
    if owned_by_caller {
        tx.prepare_cached("DELETE FROM meta WHERE key = ?1")
            .map_err(db_err)?
            .execute(params![SYNC_LEASE_META_KEY])
            .map_err(db_err)?;
    }
    tx.commit().map_err(db_err)?;
    Ok(())
}
