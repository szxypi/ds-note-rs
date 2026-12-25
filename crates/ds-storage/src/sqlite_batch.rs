//! Transactional batch operations and cascading notebook/snapshot helpers for SQLite storage.

use crate::blob_store::FsBlobStore;
use crate::migrations::db_err;
use crate::sqlite_mutations::{
    enqueue_in_tx, now_unix_secs, upsert_notebook_in_tx, upsert_shortcut_in_tx,
    upsert_smart_notebook_in_tx, upsert_tag_in_tx, upsert_todo_in_tx,
};
use crate::sqlite_note_ops::{
    NoteFtsTokens, compute_note_fts_tokens, delete_note_permanent_in_tx,
    upsert_note_and_fts_with_tokens_in_tx,
};
use crate::sqlite_sync_meta::upsert_note_sync_base_in_tx;
use crate::sync_queue;
use ds_types::{
    BlobStore, Note, NoteSyncBase, Notebook, ObjectId, Shortcut, SmartNotebook, StorageError,
    SyncActionKind, Tag, Todo,
};
use rusqlite::{Transaction, params};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct BatchBlobEffects {
    pub(crate) deleted_note_ids: Vec<ObjectId>,
    pub(crate) deleted_file_ids: Vec<ObjectId>,
    pub(crate) skipped_note_ids: HashSet<ObjectId>,
    /// Indices into the batch's `notes` slice with their `UpsertNoteOutcome` for in-place search index updates.
    pub(crate) upserted_notes: Vec<(usize, crate::sqlite_note_ops::UpsertNoteOutcome)>,
    /// True when non-note collections (notebooks, shortcuts, smart notebooks, todos) changed.
    pub(crate) touched_collections: bool,
}

/// Computes FTS tokens for a batch of notes in parallel worker threads (outside SQLite lock).
pub(crate) fn precompute_note_fts_batch(notes: &[Note]) -> Vec<NoteFtsTokens> {
    if notes.len() < 16 {
        return notes.iter().map(compute_note_fts_tokens).collect();
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4)
        .max(1);
    let chunk_size = notes.len().div_ceil(workers);
    std::thread::scope(|s| {
        let handles: Vec<_> = notes
            .chunks(chunk_size)
            .map(|chunk| {
                s.spawn(|| {
                    chunk
                        .iter()
                        .map(compute_note_fts_tokens)
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

pub(crate) fn delete_notebook_in_tx(
    tx: &Transaction<'_>,
    notebook_id: &ObjectId,
    enqueue_sync: bool,
) -> Result<BatchBlobEffects, StorageError> {
    let nb_is_local_only = if enqueue_sync {
        sync_queue::has_pending_action_in_tx(tx, notebook_id, &[SyncActionKind::CreateNotebook])?
    } else {
        false
    };
    let note_ids = query_note_ids_for_notebook(tx, notebook_id)?;
    let mut file_ids = Vec::new();
    let mut remote_note_ids_to_delete = Vec::new();
    for note_id in &note_ids {
        let note_is_local_only = if enqueue_sync {
            sync_queue::has_pending_action_in_tx(
                tx,
                note_id,
                &[
                    SyncActionKind::CreateNote,
                    SyncActionKind::CreateNoteWithFile,
                ],
            )?
        } else {
            false
        };
        file_ids.extend(query_file_ids_for_note(tx, note_id)?);
        delete_note_permanent_in_tx(tx, note_id)?;
        if enqueue_sync {
            if !nb_is_local_only || note_is_local_only {
                sync_queue::delete_for_source_in_tx(tx, note_id)?;
            } else {
                remote_note_ids_to_delete.push(note_id.clone());
            }
        }
    }

    let affected = tx
        .prepare_cached("DELETE FROM notebook WHERE object_id = ?1")
        .map_err(db_err)?
        .execute(params![notebook_id.as_str()])
        .map_err(db_err)?;
    if affected == 0 {
        return Err(StorageError::NotFound(format!(
            "notebook '{}'",
            notebook_id.as_str()
        )));
    }

    tx.prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1")
        .map_err(db_err)?
        .execute(params![notebook_id.as_str()])
        .map_err(db_err)?;

    if enqueue_sync {
        for note_id in &remote_note_ids_to_delete {
            let note_payload = serde_json::json!({
                "object_id": note_id.as_str(),
                "recycle": false,
            });
            enqueue_in_tx(
                tx,
                SyncActionKind::DeleteNote,
                note_id,
                &note_payload.to_string(),
            )?;
        }
        let payload = serde_json::json!({
            "object_id": notebook_id.as_str(),
            "recursive": true,
        });
        enqueue_in_tx(
            tx,
            SyncActionKind::DeleteNotebook,
            notebook_id,
            &payload.to_string(),
        )?;
    }

    Ok(BatchBlobEffects {
        deleted_note_ids: note_ids,
        deleted_file_ids: file_ids,
        ..BatchBlobEffects::default()
    })
}

pub(crate) fn delete_note_in_tx(
    tx: &Transaction<'_>,
    note_id: &ObjectId,
    permanent: bool,
    enqueue_sync: bool,
) -> Result<BatchBlobEffects, StorageError> {
    if !permanent {
        let affected = tx
            .prepare_cached("UPDATE note SET recycle = 1 WHERE object_id = ?1")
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
            let payload = serde_json::json!({ "object_id": note_id.as_str(), "recycle": true });
            enqueue_in_tx(
                tx,
                SyncActionKind::DeleteNote,
                note_id,
                &payload.to_string(),
            )?;
        }
        return Ok(BatchBlobEffects::default());
    }

    let file_ids = query_file_ids_for_note(tx, note_id)?;
    delete_note_permanent_in_tx(tx, note_id)?;
    if enqueue_sync {
        let payload = serde_json::json!({ "object_id": note_id.as_str(), "recycle": false });
        enqueue_in_tx(
            tx,
            SyncActionKind::DeleteNote,
            note_id,
            &payload.to_string(),
        )?;
    }
    Ok(BatchBlobEffects {
        deleted_note_ids: vec![note_id.clone()],
        deleted_file_ids: file_ids,
        ..BatchBlobEffects::default()
    })
}

/// Upserts a pull batch. With `prune_stale` the slices are the full server snapshot, so
/// `pruned_note_ids` and synced collection rows missing from the slices are deleted as well.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_pull_snapshot_batch_with_tokens_in_tx(
    tx: &Transaction<'_>,
    notebooks: &[Notebook],
    notes: &[Note],
    precomputed_fts: &[NoteFtsTokens],
    tags: &[Tag],
    shortcuts: &[Shortcut],
    smarts: &[SmartNotebook],
    todos: &[Todo],
    pruned_note_ids: &[ObjectId],
    preserve_pending: bool,
    prune_stale: bool,
    capture_index_fields: bool,
) -> Result<BatchBlobEffects, StorageError> {
    let protected = if preserve_pending {
        sync_queue::pending_source_ids(tx)?
    } else {
        HashSet::new()
    };

    let mut effects = BatchBlobEffects::default();
    for nb in notebooks {
        if !protected.contains(nb.object_id.as_str()) {
            upsert_notebook_in_tx(tx, nb)?;
            effects.touched_collections = true;
        }
    }
    for tag in tags {
        if !protected.contains(tag.tag_id.0.as_str()) {
            upsert_tag_in_tx(tx, tag)?;
            effects.touched_collections = true;
        }
    }

    let now = now_unix_secs();
    for (idx, note) in notes.iter().enumerate() {
        if protected.contains(note.object_id.as_str()) {
            effects.skipped_note_ids.insert(note.object_id.clone());
            continue;
        }
        let outcome = upsert_note_and_fts_with_tokens_in_tx(
            tx,
            note,
            precomputed_fts.get(idx),
            capture_index_fields,
        )?;
        if !note.ver.is_empty() && !note.object_id.is_local() {
            upsert_note_sync_base_in_tx(tx, &NoteSyncBase::from_note(note, now))?;
        }
        effects
            .deleted_file_ids
            .extend(outcome.removed_files.iter().cloned());
        effects.upserted_notes.push((idx, outcome));
    }
    for sc in shortcuts {
        if !protected.contains(sc.ref_object_id.as_str()) {
            upsert_shortcut_in_tx(tx, sc)?;
            effects.touched_collections = true;
        }
    }
    for sm in smarts {
        if !protected.contains(sm.object_id.as_str()) {
            upsert_smart_notebook_in_tx(tx, sm)?;
            effects.touched_collections = true;
        }
    }
    for td in todos {
        if !protected.contains(td.object_id.as_str()) {
            upsert_todo_in_tx(tx, td)?;
            effects.touched_collections = true;
        }
    }

    if !prune_stale {
        return Ok(effects);
    }

    for note_id in pruned_note_ids {
        if protected.contains(note_id.as_str()) {
            continue;
        }
        let files = query_file_ids_for_note(tx, note_id)?;
        match delete_note_permanent_in_tx(tx, note_id) {
            Ok(()) => {
                effects.deleted_note_ids.push(note_id.clone());
                effects.deleted_file_ids.extend(files);
            }
            Err(StorageError::NotFound(_)) => {}
            Err(err) => return Err(err),
        }
    }

    let changes_before_prune = tx.total_changes();
    prune_stale_synced_collections_in_tx(
        tx, notebooks, tags, shortcuts, smarts, todos, &protected,
    )?;
    if tx.total_changes() != changes_before_prune || !pruned_note_ids.is_empty() {
        effects.touched_collections = true;
    }

    Ok(effects)
}

fn prune_stale_synced_collections_in_tx(
    tx: &Transaction<'_>,
    notebooks: &[Notebook],
    tags: &[Tag],
    shortcuts: &[Shortcut],
    smarts: &[SmartNotebook],
    todos: &[Todo],
    protected: &HashSet<String>,
) -> Result<(), StorageError> {
    let remote_nb_ids: HashSet<&str> = notebooks.iter().map(|n| n.object_id.as_str()).collect();
    let nb_rows: Vec<(String, Option<String>)> = tx
        .prepare_cached("SELECT object_id, remote_object_id FROM notebook")
        .map_err(db_err)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    for (id, remote) in nb_rows {
        let is_synced = remote.is_some() || !ObjectId::from(id.as_str()).is_local();
        if is_synced && !remote_nb_ids.contains(id.as_str()) && !protected.contains(id.as_str()) {
            tx.prepare_cached("DELETE FROM notebook WHERE object_id = ?1")
                .map_err(db_err)?
                .execute(params![id])
                .map_err(db_err)?;
            tx.prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1")
                .map_err(db_err)?
                .execute(params![id])
                .map_err(db_err)?;
        }
    }

    let remote_smart_ids: HashSet<&str> = smarts.iter().map(|s| s.object_id.as_str()).collect();
    let smart_rows: Vec<(String, Option<String>)> = tx
        .prepare_cached("SELECT object_id, remote_object_id FROM smart_notebook")
        .map_err(db_err)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    for (id, remote) in smart_rows {
        let is_synced = remote.is_some() || !ObjectId::from(id.as_str()).is_local();
        if is_synced && !remote_smart_ids.contains(id.as_str()) && !protected.contains(id.as_str())
        {
            tx.prepare_cached("DELETE FROM smart_notebook WHERE object_id = ?1")
                .map_err(db_err)?
                .execute(params![id])
                .map_err(db_err)?;
        }
    }

    let remote_todo_ids: HashSet<&str> = todos.iter().map(|t| t.object_id.as_str()).collect();
    let todo_rows: Vec<(String, Option<String>)> = tx
        .prepare_cached("SELECT object_id, remote_object_id FROM todo")
        .map_err(db_err)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    for (id, remote) in todo_rows {
        let is_synced = remote.is_some() || !ObjectId::from(id.as_str()).is_local();
        if is_synced && !remote_todo_ids.contains(id.as_str()) && !protected.contains(id.as_str()) {
            tx.prepare_cached("DELETE FROM todo WHERE object_id = ?1")
                .map_err(db_err)?
                .execute(params![id])
                .map_err(db_err)?;
        }
    }

    let remote_sc_keys: HashSet<(&str, &str)> = shortcuts
        .iter()
        .map(|s| (s.ref_object_id.as_str(), s.category.as_str()))
        .collect();
    let sc_rows: Vec<(String, String)> = tx
        .prepare_cached("SELECT ref_object_id, category FROM shortcut")
        .map_err(db_err)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    for (ref_id, cat) in sc_rows {
        if !ObjectId::from(ref_id.as_str()).is_local()
            && !remote_sc_keys.contains(&(ref_id.as_str(), cat.as_str()))
            && !protected.contains(ref_id.as_str())
        {
            tx.prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1 AND category = ?2")
                .map_err(db_err)?
                .execute(params![ref_id, cat])
                .map_err(db_err)?;
        }
    }

    let remote_tag_ids: HashSet<&str> = tags.iter().map(|t| t.tag_id.0.as_str()).collect();
    let tag_rows: Vec<String> = tx
        .prepare_cached(
            "SELECT tag_id FROM tag
             WHERE tag_id NOT IN (SELECT DISTINCT tag_id FROM mapper_tag_note)",
        )
        .map_err(db_err)?
        .query_map([], |row| row.get(0))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    for tid in tag_rows {
        if !remote_tag_ids.contains(tid.as_str()) {
            tx.prepare_cached("DELETE FROM tag WHERE tag_id = ?1")
                .map_err(db_err)?
                .execute(params![tid])
                .map_err(db_err)?;
        }
    }
    Ok(())
}

pub(crate) fn purge_demo_seed_data_in_tx(
    tx: &Transaction<'_>,
    nb_ids: &[&str],
    note_ids: &[&str],
    smart_ids: &[&str],
    todo_ids: &[&str],
) -> Result<(bool, BatchBlobEffects), StorageError> {
    use std::collections::HashSet;

    let mut target_notes: HashSet<String> = note_ids.iter().map(|s| (*s).to_owned()).collect();
    let all_note_rows: Vec<(String, String)> = tx
        .prepare_cached("SELECT object_id, parent_id FROM note")
        .map_err(db_err)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    let existing_note_ids: HashSet<String> = all_note_rows
        .iter()
        .filter(|(oid, pid)| target_notes.contains(oid.as_str()) || nb_ids.contains(&pid.as_str()))
        .map(|(oid, _)| oid.clone())
        .collect();
    target_notes.extend(existing_note_ids.iter().cloned());

    let mut deleted_file_ids = Vec::new();
    let mut deleted_note_ids = Vec::new();
    let mut any_changed = false;

    for nid_str in &existing_note_ids {
        let oid = ObjectId::from(nid_str.as_str());
        deleted_file_ids.extend(query_file_ids_for_note(tx, &oid)?);
        if delete_note_permanent_in_tx(tx, &oid).is_ok() {
            deleted_note_ids.push(oid);
            any_changed = true;
        }
    }
    for &id in nb_ids {
        let n = tx
            .prepare_cached("DELETE FROM notebook WHERE object_id = ?1")
            .map_err(db_err)?
            .execute(params![id])
            .map_err(db_err)?;
        any_changed |= n > 0;
        let s = tx
            .prepare_cached("DELETE FROM shortcut WHERE ref_object_id = ?1")
            .map_err(db_err)?
            .execute(params![id])
            .map_err(db_err)?;
        any_changed |= s > 0;
    }
    for &id in smart_ids {
        let n = tx
            .prepare_cached("DELETE FROM smart_notebook WHERE object_id = ?1")
            .map_err(db_err)?
            .execute(params![id])
            .map_err(db_err)?;
        any_changed |= n > 0;
    }
    for &id in todo_ids {
        let n = tx
            .prepare_cached("DELETE FROM todo WHERE object_id = ?1")
            .map_err(db_err)?
            .execute(params![id])
            .map_err(db_err)?;
        any_changed |= n > 0;
    }

    let sync_rows: Vec<(i64, String, String)> = tx
        .prepare_cached("SELECT id, source, data FROM sync")
        .map_err(db_err)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    for (row_id, source, data) in sync_rows {
        let matches_source = target_notes.contains(&source)
            || nb_ids.contains(&source.as_str())
            || smart_ids.contains(&source.as_str())
            || todo_ids.contains(&source.as_str());
        let matches_data =
            nb_ids.iter().any(|d| data.contains(d)) || note_ids.iter().any(|d| data.contains(d));
        if matches_source || matches_data {
            tx.prepare_cached("DELETE FROM sync WHERE id = ?1")
                .map_err(db_err)?
                .execute(params![row_id])
                .map_err(db_err)?;
            any_changed = true;
        }
    }

    for &id in note_ids {
        tx.prepare_cached("DELETE FROM note_sync_base WHERE object_id = ?1")
            .map_err(db_err)?
            .execute(params![id])
            .map_err(db_err)?;
    }
    if any_changed {
        tx.prepare_cached(
            "DELETE FROM tag
             WHERE tag_id NOT IN (SELECT DISTINCT tag_id FROM mapper_tag_note)",
        )
        .map_err(db_err)?
        .execute([])
        .map_err(db_err)?;
    }

    Ok((
        any_changed,
        BatchBlobEffects {
            deleted_note_ids,
            deleted_file_ids,
            ..BatchBlobEffects::default()
        },
    ))
}

pub(crate) fn clear_account_data_in_tx(
    tx: &Transaction<'_>,
) -> Result<BatchBlobEffects, StorageError> {
    let deleted_note_ids: Vec<ObjectId> = tx
        .prepare_cached("SELECT object_id FROM note")
        .map_err(db_err)?
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?
        .into_iter()
        .map(ObjectId::from)
        .collect();
    let deleted_file_ids: Vec<ObjectId> = tx
        .prepare_cached("SELECT file_id FROM file")
        .map_err(db_err)?
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?
        .into_iter()
        .map(ObjectId::from)
        .collect();

    for sql in [
        "DELETE FROM sync",
        "DELETE FROM note_sync_base",
        "DELETE FROM id_remap_log",
        "DELETE FROM meta WHERE key = 'sync_lease'",
        "DELETE FROM ai_job_queue",
        "DELETE FROM ai_note_state",
        "DELETE FROM note_local_version",
        "DELETE FROM notes_fts",
        "DELETE FROM files_fts",
        "DELETE FROM mapper_tag_note",
        "DELETE FROM file",
        "DELETE FROM note",
        "DELETE FROM notebook",
        "DELETE FROM tag",
        "DELETE FROM shortcut",
        "DELETE FROM smart_notebook",
        "DELETE FROM todo",
    ] {
        tx.prepare_cached(sql)
            .map_err(db_err)?
            .execute([])
            .map_err(db_err)?;
    }

    Ok(BatchBlobEffects {
        deleted_note_ids,
        deleted_file_ids,
        ..BatchBlobEffects::default()
    })
}

pub(crate) fn sync_note_content_blob(
    blobs: Option<&Arc<FsBlobStore>>,
    note: &Note,
) -> Result<(), StorageError> {
    let Some(blobs) = blobs else {
        return Ok(());
    };
    if note.content.is_empty() {
        blobs.delete_note_content(&note.object_id)
    } else {
        blobs.put_note_content_cached(&note.object_id, note.content.as_bytes())?;
        Ok(())
    }
}

pub(crate) fn sync_note_content_blobs_parallel(
    blobs: &Option<Arc<FsBlobStore>>,
    notes: &[Note],
    skipped: &HashSet<ObjectId>,
) -> Result<(), StorageError> {
    let Some(blobs) = blobs else {
        return Ok(());
    };
    if notes.is_empty() {
        return Ok(());
    }
    let apply_one = |note: &Note| sync_note_content_blob(Some(blobs), note);
    if notes.len() < 16 {
        for note in notes {
            if !skipped.contains(&note.object_id) {
                apply_one(note)?;
            }
        }
        return Ok(());
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4)
        .max(1);
    let chunk_size = notes.len().div_ceil(workers);
    std::thread::scope(|s| {
        let handles: Vec<_> = notes
            .chunks(chunk_size)
            .map(|chunk| {
                let apply_one = &apply_one;
                s.spawn(move || -> Result<(), StorageError> {
                    for note in chunk {
                        if !skipped.contains(&note.object_id) {
                            apply_one(note)?;
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        for handle in handles {
            match handle.join() {
                Ok(res) => res?,
                Err(_) => {
                    return Err(StorageError::Io(std::io::Error::other(
                        "blob sync worker thread panicked",
                    )));
                }
            }
        }
        Ok(())
    })
}

pub(crate) fn apply_blob_cleanup(
    blobs: Option<&Arc<FsBlobStore>>,
    effects: &BatchBlobEffects,
) -> Result<(), StorageError> {
    let Some(blobs) = blobs else {
        return Ok(());
    };
    for note_id in &effects.deleted_note_ids {
        blobs.delete_note_blobs(note_id)?;
    }
    for file_id in &effects.deleted_file_ids {
        blobs.delete_attachment(file_id)?;
    }
    Ok(())
}

pub(crate) fn query_file_ids_for_note(
    tx: &rusqlite::Connection,
    note_id: &ObjectId,
) -> Result<Vec<ObjectId>, StorageError> {
    let mut stmt = tx
        .prepare_cached("SELECT file_id FROM file WHERE parent_id = ?1")
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![note_id.as_str()], |row| row.get::<_, String>(0))
        .map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(db_err)
        .map(|ids| ids.into_iter().map(ObjectId::from).collect())
}

fn query_note_ids_for_notebook(
    tx: &Transaction<'_>,
    notebook_id: &ObjectId,
) -> Result<Vec<ObjectId>, StorageError> {
    let mut stmt = tx
        .prepare_cached("SELECT object_id FROM note WHERE parent_id = ?1")
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![notebook_id.as_str()], |row| row.get::<_, String>(0))
        .map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(db_err)
        .map(|ids| ids.into_iter().map(ObjectId::from).collect())
}
