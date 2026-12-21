//! Transactional entity save/delete helpers invoked by [`crate::sqlite_store_trait`].

use crate::migrations::db_err;
use crate::sqlite_mutations::{
    enqueue_in_tx, note_sync_action, upsert_notebook_in_tx, upsert_shortcut_in_tx,
    upsert_smart_notebook_in_tx,
};
use crate::sqlite_note_ops::{
    UpsertNoteOutcome, snapshot_previous_note_in_tx, upsert_note_and_fts_in_tx,
};
use ds_types::{
    Note, Notebook, ObjectId, Shortcut, SmartNotebook, StorageError, SyncActionKind, UserSetting,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

pub(crate) fn save_note_in_tx(
    tx: &Transaction<'_>,
    note: &Note,
    record_snapshot: bool,
    sync_ver: Option<Option<&str>>,
    capture_index_fields: bool,
) -> Result<(UpsertNoteOutcome, Option<i64>), StorageError> {
    if record_snapshot {
        snapshot_previous_note_in_tx(tx, note)?;
    }
    let outcome = upsert_note_and_fts_in_tx(tx, note, capture_index_fields)?;
    let queue_id = if let Some(expected_remote_ver) = sync_ver {
        let action = note_sync_action(note, outcome.existed);
        let mut payload = serde_json::json!({
            "object_id": note.object_id.as_str(),
            "parent_id": note.parent_id.as_str(),
            "title": note.title,
            "ver": expected_remote_ver.unwrap_or(note.ver.as_str()),
            "check_conflict": true,
        });
        if !outcome.removed_remote_files.is_empty()
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert(
                "deleted_attachments".into(),
                serde_json::json!(outcome.removed_remote_files),
            );
        }
        Some(enqueue_in_tx(tx, action, &note.object_id, &payload.to_string())?)
    } else {
        None
    };
    Ok((outcome, queue_id))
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
        return Err(StorageError::NotFound(format!("note '{}'", note_id.as_str())));
    }
    if enqueue_sync {
        let payload = serde_json::json!({ "object_id": note_id.as_str() });
        enqueue_in_tx(tx, SyncActionKind::RestoreNote, note_id, &payload.to_string())?;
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
    if category.is_empty() {
        tx.prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1")
            .map_err(db_err)?
            .execute(params![ref_id])
            .map_err(db_err)?;
    } else {
        tx.prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1 AND category = ?2")
            .map_err(db_err)?
            .execute(params![ref_id, category])
            .map_err(db_err)?;
    }
    if enqueue_sync {
        let payload = if category.is_empty() {
            serde_json::json!({ "ref_object_id": ref_id })
        } else {
            serde_json::json!({ "ref_object_id": ref_id, "category": category })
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
        return Err(StorageError::NotFound(format!("todo '{}'", todo_id.as_str())));
    }
    if enqueue_sync {
        let payload = serde_json::json!({ "object_id": todo_id.as_str() });
        enqueue_in_tx(tx, SyncActionKind::DeleteTodo, todo_id, &payload.to_string())?;
    }
    Ok(())
}
