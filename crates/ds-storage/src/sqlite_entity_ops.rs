//! Transactional entity save/delete helpers invoked by [`crate::sqlite_store_trait`].

use crate::migrations::db_err;
use crate::sqlite_mutations::{
    enqueue_in_tx, note_sync_action, now_unix_secs, upsert_notebook_in_tx, upsert_shortcut_in_tx,
    upsert_smart_notebook_in_tx,
};
use crate::sqlite_note_ops::{
    UpsertNoteOutcome, snapshot_previous_note_in_tx, upsert_note_and_fts_with_tokens_in_tx,
};
use crate::sqlite_sync_meta::{
    get_note_sync_base_ver_in_tx, resolve_remapped_id_in_conn, update_note_sync_base_ver_in_tx,
    upsert_note_sync_base_in_tx,
};
use ds_types::{
    Note, NoteSyncBase, Notebook, ObjectId, Shortcut, SmartNotebook, StorageError, SyncActionKind,
    UserSetting,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::collections::{HashMap, HashSet};

/// Authoritative identifiers and sync version committed for a saved note revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedNoteMeta {
    /// Sync queue row ID created or updated for this mutation (`0` when not queued).
    pub queue_id: i64,
    /// Effective local/remote note ID after any remap redirection.
    pub object_id: ObjectId,
    /// Effective parent notebook ID after any remap redirection.
    pub parent_id: ObjectId,
    /// Authoritative remote object ID if linked.
    pub remote_object_id: Option<ObjectId>,
    /// Authoritative server version token preserved or forced by the write transaction.
    pub ver: String,
}

/// Options controlling transactional note writes, baseline updates, and conflict resolution.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SaveNoteTxOptions<'a> {
    pub(crate) record_snapshot: bool,
    pub(crate) sync_ver: Option<Option<&'a str>>,
    pub(crate) force_ver: bool,
    pub(crate) update_sync_base: bool,
    pub(crate) update_sync_base_ver: bool,
    pub(crate) extra_deleted_attachments: &'a [String],
    pub(crate) capture_index_fields: bool,
}

pub(crate) fn save_note_in_tx(
    tx: &Transaction<'_>,
    note: &Note,
    opts: SaveNoteTxOptions<'_>,
) -> Result<(UpsertNoteOutcome, Option<i64>, Note), StorageError> {
    let mut effective = note.clone();
    let mut cleared_ver_sentinel = false;

    let note_exists: bool = tx
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM note WHERE object_id = ?1)")
        .map_err(db_err)?
        .query_row(params![effective.object_id.as_str()], |row| row.get(0))
        .map_err(db_err)?;
    if !note_exists && let Some(remapped) = resolve_remapped_id_in_conn(tx, &effective.object_id)? {
        let target_exists: bool = tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM note WHERE object_id = ?1)")
            .map_err(db_err)?
            .query_row(params![remapped.as_str()], |row| row.get(0))
            .map_err(db_err)?;
        if target_exists {
            let old_thumb = format!("blobs/thumbs/{}.png", effective.object_id.as_str());
            if effective.thumb_path.as_deref() == Some(old_thumb.as_str()) {
                effective.thumb_path = Some(format!("blobs/thumbs/{}.png", remapped.as_str()));
            }
            effective.object_id = remapped.clone();
            effective.remote_object_id = Some(remapped.clone());
            for att in effective.attachments.values_mut() {
                att.parent_id = remapped.clone();
            }
        }
    }

    if let Some(remapped_nb) = resolve_remapped_id_in_conn(tx, &effective.parent_id)? {
        let nb_exists: bool = tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM notebook WHERE object_id = ?1)")
            .map_err(db_err)?
            .query_row(params![remapped_nb.as_str()], |row| row.get(0))
            .map_err(db_err)?;
        if nb_exists {
            effective.parent_id = remapped_nb;
        }
    }

    if opts.sync_ver.is_some() {
        let existing_meta: Option<(String, Option<String>)> = tx
            .prepare_cached("SELECT ver, remote_object_id FROM note WHERE object_id = ?1")
            .map_err(db_err)?
            .query_row(params![effective.object_id.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(db_err)?;

        if let Some((db_ver, db_remote_id)) = existing_meta {
            if !opts.force_ver {
                if effective.remote_object_id.is_none() {
                    effective.remote_object_id = db_remote_id.map(ObjectId::from);
                }
                let base_ver = get_note_sync_base_ver_in_tx(tx, &effective.object_id)?;
                if base_ver.as_deref() == Some("") && db_ver.is_empty() {
                    // Explicitly cleared baseline sentinel (e.g. KeepServer clearing ver to hydrate
                    // attachments): prevent stale callers from resurrecting an older remote ver.
                    effective.ver.clear();
                    cleared_ver_sentinel = true;
                } else {
                    let auth_ver = (!db_ver.is_empty())
                        .then_some(db_ver)
                        .or_else(|| base_ver.filter(|v| !v.is_empty()));
                    if let Some(v) = auth_ver {
                        effective.ver = v;
                    }
                }
            }

            if !effective.attachments.is_empty() {
                let mut stmt = tx
                    .prepare_cached("SELECT file_id, remote_file_id FROM file WHERE parent_id = ?1")
                    .map_err(db_err)?;
                let existing_fids: HashMap<String, String> = stmt
                    .query_map(params![effective.object_id.as_str()], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                    })
                    .map_err(db_err)?
                    .filter_map(|r| match r {
                        Ok((fid, Some(rf))) if !rf.is_empty() => Some((fid, rf)),
                        _ => None,
                    })
                    .collect();
                for att in effective.attachments.values_mut() {
                    if att.remote_file_id.is_none()
                        && let Some(rf) = existing_fids.get(att.file_id.as_str())
                    {
                        att.remote_file_id = Some(ObjectId::from(rf.as_str()));
                    }
                }
            }
        }
    }

    if opts.record_snapshot {
        snapshot_previous_note_in_tx(tx, &effective)?;
    }
    let outcome = upsert_note_and_fts_with_tokens_in_tx(
        tx,
        &effective,
        None,
        opts.capture_index_fields,
    )?;

    if opts.update_sync_base && !effective.object_id.is_local() {
        // The baseline must always describe a server-confirmed revision. If the note still has a
        // pending/conflicted sync row its content has not reached the NAS yet, so overwriting the
        // baseline content here would let a later 3-way merge treat unpushed local edits as
        // already synced and silently pick the server body.
        let has_pending_sync =
            crate::sync_queue::has_note_sync_for_source_in_tx(tx, &effective.object_id, None)?;
        if has_pending_sync {
            if !effective.ver.is_empty() {
                update_note_sync_base_ver_in_tx(tx, &effective.object_id, &effective.ver)?;
            }
        } else {
            // An empty `ver` is meaningful here (e.g. KeepServer cleared it so the next pull can
            // hydrate server attachments); record the confirmed server body with that empty ver so
            // a stale baseline ver can never be resurrected by a later local edit.
            upsert_note_sync_base_in_tx(tx, &NoteSyncBase::from_note(&effective, now_unix_secs()))?;
        }
    } else if opts.update_sync_base_ver {
        update_note_sync_base_ver_in_tx(tx, &effective.object_id, &effective.ver)?;
    }

    let queue_id = if let Some(expected_remote_ver) = opts.sync_ver {
        let action = note_sync_action(&effective, outcome.existed);
        let payload_ver = if opts.force_ver
            || cleared_ver_sentinel
            || (outcome.existed && !effective.ver.is_empty())
        {
            effective.ver.as_str()
        } else {
            expected_remote_ver.unwrap_or(effective.ver.as_str())
        };
        let mut payload = serde_json::json!({
            "object_id": effective.object_id.as_str(),
            "parent_id": effective.parent_id.as_str(),
            "title": effective.title,
            "ver": payload_ver,
            "check_conflict": true,
        });
        let mut deleted_atts: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for src in [
            outcome.removed_remote_files.as_slice(),
            opts.extra_deleted_attachments,
        ] {
            for id in src {
                if !id.is_empty() && seen.insert(id.clone()) {
                    deleted_atts.push(id.clone());
                }
            }
        }
        if !deleted_atts.is_empty()
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert(
                "deleted_attachments".into(),
                serde_json::json!(deleted_atts),
            );
        }
        Some(enqueue_in_tx(
            tx,
            action,
            &effective.object_id,
            &payload.to_string(),
        )?)
    } else {
        None
    };
    Ok((outcome, queue_id, effective))
}

pub(crate) fn restore_note_in_tx(
    tx: &Transaction<'_>,
    note_id: &ObjectId,
    enqueue_sync: bool,
) -> Result<(), StorageError> {
    let affected = tx
        .prepare_cached("UPDATE note SET recycle = 0 WHERE object_id = ?1")
        .map_err(db_err)?
        .execute(params![note_id.as_str()])
        .map_err(db_err)?;
    if affected == 0 {
        return Err(StorageError::NotFound(format!(
            "note '{}'",
            note_id.as_str()
        )));
    }
    if enqueue_sync {
        let payload = serde_json::json!({ "object_id": note_id.as_str() });
        enqueue_in_tx(
            tx,
            SyncActionKind::RestoreNote,
            note_id,
            &payload.to_string(),
        )?;
    }
    Ok(())
}

pub(crate) fn load_settings_from_conn(conn: &Connection) -> Result<UserSetting, StorageError> {
    let raw: Option<String> = conn
        .prepare_cached("SELECT value_json FROM settings WHERE key = 'user_setting'")
        .map_err(db_err)?
        .query_row([], |row| row.get(0))
        .optional()
        .map_err(db_err)?;
    match raw {
        Some(json) => serde_json::from_str(&json).map_err(|e| StorageError::Serde(e.to_string())),
        None => Ok(UserSetting::default()),
    }
}

pub(crate) fn save_settings_to_conn(
    conn: &Connection,
    settings: &UserSetting,
) -> Result<(), StorageError> {
    let json = serde_json::to_string(settings).map_err(|e| StorageError::Serde(e.to_string()))?;
    conn.prepare_cached(
        "INSERT INTO settings (key, value_json) VALUES ('user_setting', ?1)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
    )
    .map_err(db_err)?
    .execute(params![json])
    .map_err(db_err)?;
    Ok(())
}

pub(crate) fn save_notebook_in_tx(
    tx: &Transaction<'_>,
    notebook: &Notebook,
    enqueue_sync: bool,
) -> Result<(), StorageError> {
    let existed = upsert_notebook_in_tx(tx, notebook)?;
    if enqueue_sync {
        let action = if existed || notebook.remote_object_id.is_some() {
            SyncActionKind::SetNotebook
        } else {
            SyncActionKind::CreateNotebook
        };
        let payload = serde_json::json!({
            "object_id": notebook.object_id.as_str(),
            "title": notebook.title,
            "stack": notebook.stack,
            "ver": notebook.ver,
        });
        enqueue_in_tx(tx, action, &notebook.object_id, &payload.to_string())?;
    }
    Ok(())
}

pub(crate) fn save_smart_notebook_in_tx(
    tx: &Transaction<'_>,
    smart: &SmartNotebook,
    enqueue_sync: bool,
) -> Result<(), StorageError> {
    let existed = upsert_smart_notebook_in_tx(tx, smart)?;
    if enqueue_sync {
        let action = if existed || smart.remote_object_id.is_some() {
            SyncActionKind::SetSmart
        } else {
            SyncActionKind::CreateSmart
        };
        let query_val = serde_json::from_str::<serde_json::Value>(&smart.query)
            .unwrap_or_else(|_| serde_json::Value::String(smart.query.clone()));
        let payload = serde_json::json!({
            "object_id": smart.object_id.as_str(),
            "title": smart.title,
            "query": query_val,
        });
        enqueue_in_tx(tx, action, &smart.object_id, &payload.to_string())?;
    }
    Ok(())
}

pub(crate) fn delete_smart_notebook_in_tx(
    tx: &Transaction<'_>,
    id: &ObjectId,
    enqueue_sync: bool,
) -> Result<(), StorageError> {
    let affected = tx
        .prepare_cached("DELETE FROM smart_notebook WHERE object_id = ?1")
        .map_err(db_err)?
        .execute(params![id.as_str()])
        .map_err(db_err)?;
    if affected == 0 {
        return Err(StorageError::NotFound(format!(
            "smart notebook '{}'",
            id.as_str()
        )));
    }
    if enqueue_sync {
        let payload = serde_json::json!({ "object_id": id.as_str() });
        enqueue_in_tx(tx, SyncActionKind::DeleteSmart, id, &payload.to_string())?;
    }
    Ok(())
}

pub(crate) fn save_shortcut_in_tx(
    tx: &Transaction<'_>,
    shortcut: &Shortcut,
    enqueue_sync: bool,
) -> Result<(), StorageError> {
    upsert_shortcut_in_tx(tx, shortcut)?;
    if enqueue_sync {
        let payload =
            serde_json::to_string(shortcut).map_err(|e| StorageError::Serde(e.to_string()))?;
        enqueue_in_tx(
            tx,
            SyncActionKind::SetShortcut,
            &ObjectId::from(shortcut.ref_object_id.as_str()),
            &payload,
        )?;
    }
    Ok(())
}

pub(crate) fn delete_shortcut_in_tx(
    tx: &Transaction<'_>,
    ref_id: &str,
    category: &str,
    enqueue_sync: bool,
) -> Result<(), StorageError> {
    let effective_category = if category.is_empty() {
        let existing: Option<String> = tx
            .prepare_cached("SELECT category FROM shortcut WHERE ref_object_id = ?1 LIMIT 1")
            .map_err(db_err)?
            .query_row(params![ref_id], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        tx.prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1")
            .map_err(db_err)?
            .execute(params![ref_id])
            .map_err(db_err)?;
        existing.unwrap_or_default()
    } else {
        tx.prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1 AND category = ?2")
            .map_err(db_err)?
            .execute(params![ref_id, category])
            .map_err(db_err)?;
        category.to_owned()
    };
    if enqueue_sync {
        let payload = if effective_category.is_empty() {
            serde_json::json!({ "ref_object_id": ref_id })
        } else {
            serde_json::json!({ "ref_object_id": ref_id, "category": effective_category })
        };
        enqueue_in_tx(
            tx,
            SyncActionKind::DeleteShortcut,
            &ObjectId::from(ref_id),
            &payload.to_string(),
        )?;
    }
    Ok(())
}

pub(crate) fn delete_todo_in_tx(
    tx: &Transaction<'_>,
    todo_id: &ObjectId,
    enqueue_sync: bool,
) -> Result<(), StorageError> {
    let affected = tx
        .prepare_cached("DELETE FROM todo WHERE object_id = ?1")
        .map_err(db_err)?
        .execute(params![todo_id.as_str()])
        .map_err(db_err)?;
    if affected == 0 {
        return Err(StorageError::NotFound(format!(
            "todo '{}'",
            todo_id.as_str()
        )));
    }
    if enqueue_sync {
        let payload = serde_json::json!({ "object_id": todo_id.as_str() });
        enqueue_in_tx(
            tx,
            SyncActionKind::DeleteTodo,
            todo_id,
            &payload.to_string(),
        )?;
    }
    Ok(())
}
