//! Single-transaction replay of parallel push outcomes (`SyncBatchWrite` and deferred requests).

use crate::migrations::db_err;
use crate::sqlite_batch::{BatchBlobEffects, sync_note_content_blob};
use crate::sqlite_entity_ops::{
    SaveNoteTxOptions, save_note_in_tx, save_notebook_in_tx, save_smart_notebook_in_tx,
};
use crate::sqlite_remap::{remap_all_tables_in_tx, remap_many_ids_in_tx};
use crate::sqlite_store::SqliteNoteStore;
use crate::sync_queue;
use ds_types::{BlobStore, Note, ObjectId, StorageError, SyncBatchWrite};
use rusqlite::{Transaction, params};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct PendingPushEffects {
    pub(crate) blob_renames: Vec<(ObjectId, ObjectId, bool, bool)>,
    pub(crate) note_upserts: Vec<(Note, crate::sqlite_note_ops::UpsertNoteOutcome)>,
    pub(crate) notebook_upserts: Vec<ds_types::Notebook>,
    pub(crate) removed_file_ids: Vec<ObjectId>,
    pub(crate) invalidate_index: bool,
}

pub(crate) fn apply_sync_batch_writes_conn(
    store: &SqliteNoteStore,
    writes: &[SyncBatchWrite],
) -> Result<PendingPushEffects, StorageError> {
    let mut conn = store.lock_conn()?;
    let capture = store.has_live_search_index();
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(db_err)?;

    let mut effects = PendingPushEffects::default();
    let mut remap_ids = std::collections::HashSet::new();
    let mut distinct_remaps = true;
    let mut remap_pairs: Vec<(ObjectId, ObjectId)> = Vec::new();
    for w in writes {
        if let SyncBatchWrite::RemapId {
            local_id,
            remote_id,
        } = w
        {
            if !remap_ids.insert(local_id.clone()) {
                distinct_remaps = false;
            }
            remap_pairs.push((local_id.clone(), remote_id.clone()));
        }
    }
    if distinct_remaps && remap_pairs.len() > 1 {
        effects
            .blob_renames
            .extend(remap_many_ids_in_tx(&tx, &remap_pairs)?);
        for write in writes {
            if !matches!(write, SyncBatchWrite::RemapId { .. }) {
                apply_batch_write(&tx, write, capture, &mut effects)?;
            }
        }
    } else {
        for write in writes {
            apply_batch_write(&tx, write, capture, &mut effects)?;
        }
    }

    tx.commit().map_err(db_err)?;
    drop(conn);
    Ok(effects)
}

pub(crate) fn finish_push_effects(store: &SqliteNoteStore, mut effects: PendingPushEffects) {
    // Runs after tx.commit(); errors here must not be reported as transaction failures, or
    // callers replaying per item would retry rows whose completions already committed.
    match store.lock_conn() {
        Ok(conn) => {
            if effects.invalidate_index {
                store.invalidate_search_index_under_conn(&conn, false);
            } else {
                if !effects.blob_renames.is_empty() {
                    store.apply_index_after_write(&conn, |idx| {
                        for (local, remote, _, _) in &effects.blob_renames {
                            idx.remap_ids_in_place(local, remote);
                        }
                    });
                }
                for (note, outcome) in &effects.note_upserts {
                    store.apply_note_upsert_to_index(&conn, note, outcome);
                }
                for nb in &effects.notebook_upserts {
                    store.apply_index_after_write(&conn, |idx| idx.upsert_notebook(nb));
                }
                if !effects.removed_file_ids.is_empty() {
                    store.apply_index_after_write(&conn, |idx| {
                        for fid in &effects.removed_file_ids {
                            idx.remove_file_slot(fid);
                        }
                    });
                }
            }
        }
        Err(err) => {
            *store.search_index.write() = None;
            tracing::warn!(error = %err, "failed to lock store for batch index update; invalidated search index");
        }
    }

    if let Some(ref blobs) = store.blobs {
        for (local, remote, note_remapped, file_remapped) in &effects.blob_renames {
            if *note_remapped
                && let Err(err) = blobs.rename_note_blobs(local, remote)
            {
                tracing::warn!(local = local.as_str(), remote = remote.as_str(), error = %err, "batch push note blob rename failed");
            }
            if *file_remapped
                && let Err(err) = blobs.rename_attachment_blob(local, remote)
            {
                tracing::warn!(local = local.as_str(), remote = remote.as_str(), error = %err, "batch push attachment blob rename failed");
            }
        }
        let mut seen_notes = HashSet::new();
        for (note, _) in &effects.note_upserts {
            if seen_notes.insert(note.object_id.clone())
                && let Err(err) = sync_note_content_blob(Some(blobs), note)
            {
                tracing::warn!(note_id = note.object_id.as_str(), error = %err, "batch push note content blob sync failed");
            }
        }
        if !effects.removed_file_ids.is_empty()
            && let Err(err) = crate::sqlite_batch::apply_blob_cleanup(
                Some(blobs),
                &BatchBlobEffects {
                    deleted_file_ids: std::mem::take(&mut effects.removed_file_ids),
                    ..BatchBlobEffects::default()
                },
            )
        {
            tracing::warn!(error = %err, "batch push blob cleanup failed");
        }
    }
}

fn apply_batch_write(
    tx: &Transaction<'_>,
    write: &SyncBatchWrite,
    capture: bool,
    effects: &mut PendingPushEffects,
) -> Result<(), StorageError> {
    match write {
        SyncBatchWrite::RemapId {
            local_id,
            remote_id,
        } => {
            let outcome = remap_all_tables_in_tx(tx, local_id, remote_id)?;
            if local_id != remote_id {
                effects.blob_renames.push((
                    local_id.clone(),
                    remote_id.clone(),
                    outcome.note_remapped,
                    outcome.file_remapped,
                ));
            }
        }
        SyncBatchWrite::UpdateNoteVer { note_id, ver } => {
            let target_id = crate::sqlite_sync_meta::resolve_remapped_id_in_conn(tx, note_id)?
                .unwrap_or_else(|| note_id.clone());
            tx.prepare_cached("UPDATE note SET ver = ?1 WHERE object_id = ?2")
                .map_err(db_err)?
                .execute(params![ver, target_id.as_str()])
                .map_err(db_err)?;
            crate::sqlite_sync_meta::update_note_sync_base_ver_in_tx(tx, &target_id, ver)?;
        }
        SyncBatchWrite::SaveNoteSyncBase(base) => {
            crate::sqlite_sync_meta::upsert_note_sync_base_in_tx(tx, base)?;
        }
        SyncBatchWrite::SaveNote { note, enqueue_sync } => {
            let (outcome, _, effective) = save_note_in_tx(
                tx,
                note,
                SaveNoteTxOptions {
                    record_snapshot: *enqueue_sync,
                    sync_ver: enqueue_sync.then_some(None),
                    force_ver: false,
                    update_sync_base: false,
                    update_sync_base_ver: false,
                    extra_deleted_attachments: &[],
                    capture_index_fields: capture,
                },
            )?;
            effects
                .removed_file_ids
                .extend(outcome.removed_files.iter().cloned());
            effects.note_upserts.push((effective, outcome));
        }
        SyncBatchWrite::SaveNotebook {
            notebook,
            enqueue_sync,
        } => {
            save_notebook_in_tx(tx, notebook, *enqueue_sync)?;
            effects.notebook_upserts.push((**notebook).clone());
        }
        SyncBatchWrite::SaveSmart {
            smart,
            enqueue_sync,
        } => {
            save_smart_notebook_in_tx(tx, smart, *enqueue_sync)?;
        }
        SyncBatchWrite::UpdateAttachmentMeta {
            note_id,
            file_id,
            remote_file_id,
            md5,
        } => {
            let target_note = crate::sqlite_sync_meta::resolve_remapped_id_in_conn(tx, note_id)?
                .unwrap_or_else(|| note_id.clone());
            let target_file = crate::sqlite_sync_meta::resolve_remapped_id_in_conn(tx, file_id)?
                .unwrap_or_else(|| file_id.clone());
            tx.prepare_cached(
                "UPDATE file
                 SET remote_file_id = ?1, md5 = COALESCE(?2, md5), progress = 100
                 WHERE file_id = ?3 AND parent_id = ?4",
            )
            .map_err(db_err)?
            .execute(params![
                remote_file_id.as_str(),
                md5.as_deref().filter(|s| !s.is_empty()),
                target_file.as_str(),
                target_note.as_str(),
            ])
            .map_err(db_err)?;
        }
        SyncBatchWrite::CompleteChecked {
            queue_id,
            expected_revision,
            sent_deleted_attachments,
            remapped_from_create,
        } => {
            sync_queue::complete_checked_in_tx(
                tx,
                *queue_id,
                *expected_revision,
                sent_deleted_attachments,
                *remapped_from_create,
            )?;
        }
        SyncBatchWrite::Complete { queue_id } => {
            sync_queue::complete(tx, *queue_id)?;
        }
        SyncBatchWrite::MarkRetry {
            queue_id,
            next_retry_at,
            error,
        } => {
            sync_queue::mark_retry(tx, *queue_id, *next_retry_at, error)?;
        }
    }
    Ok(())
}
