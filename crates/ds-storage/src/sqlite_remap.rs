//! Transactional local-to-remote ID remapping across SQLite tables, blob paths,
//! smart-notebook queries, and queued sync payloads.

use crate::migrations::db_err;
use crate::sqlite_mutations::now_unix_secs;
use crate::sqlite_sync_meta::record_id_remap_in_tx;
use crate::sync_queue;
use ds_types::{ObjectId, StorageError};
use rusqlite::{Transaction, params};

pub(crate) struct RemapOutcome {
    pub(crate) changed: usize,
    pub(crate) note_remapped: bool,
    pub(crate) file_remapped: bool,
}

pub(crate) fn remap_all_tables_in_tx(
    tx: &Transaction<'_>,
    local_id: &ObjectId,
    remote_id: &ObjectId,
) -> Result<RemapOutcome, StorageError> {
    let local = local_id.as_str();
    let remote = remote_id.as_str();
    let mut changed = 0usize;
    let mut note_remapped = false;
    let mut file_remapped = false;

    let updates = [
        "UPDATE notebook SET object_id = ?2, remote_object_id = ?2 WHERE object_id = ?1",
        "UPDATE note SET object_id = ?2, remote_object_id = ?2 WHERE object_id = ?1",
        "UPDATE note SET parent_id = ?2 WHERE parent_id = ?1",
        "UPDATE file SET file_id = ?2, remote_file_id = ?2 WHERE file_id = ?1",
        "UPDATE file SET parent_id = ?2 WHERE parent_id = ?1",
        "UPDATE todo SET object_id = ?2, remote_object_id = ?2 WHERE object_id = ?1",
        "UPDATE todo SET note_id = ?2 WHERE note_id = ?1",
        "UPDATE smart_notebook SET object_id = ?2, remote_object_id = ?2 WHERE object_id = ?1",
        "UPDATE shortcut SET ref_object_id = ?2 WHERE ref_object_id = ?1",
        "UPDATE notes_fts SET ref_object_id = ?2
         WHERE rowid = (SELECT id FROM note WHERE object_id = ?2)",
        "UPDATE files_fts SET file_id = ?2
         WHERE rowid = (SELECT id FROM file WHERE file_id = ?2)",
        "UPDATE files_fts SET parent_id = ?2
         WHERE rowid IN (SELECT id FROM file WHERE parent_id = ?2)",
        "UPDATE note_local_version SET note_object_id = ?2 WHERE note_object_id = ?1",
        "UPDATE OR IGNORE ai_note_state SET note_object_id = ?2 WHERE note_object_id = ?1",
        "UPDATE OR IGNORE ai_job_queue SET note_object_id = ?2 WHERE note_object_id = ?1",
    ];
    for (idx, sql) in updates.iter().enumerate() {
        let count = tx
            .prepare_cached(sql)
            .map_err(db_err)?
            .execute(params![local, remote])
            .map_err(db_err)?;
        if idx == 1 && count > 0 {
            note_remapped = true;
        }
        if idx == 3 && count > 0 {
            file_remapped = true;
        }
        changed += count;
    }
    for del_sql in [
        "DELETE FROM ai_note_state WHERE note_object_id = ?1",
        "DELETE FROM ai_job_queue WHERE note_object_id = ?1",
    ] {
        changed += tx
            .prepare_cached(del_sql)
            .map_err(db_err)?
            .execute(params![local])
            .map_err(db_err)?;
    }
    changed += tx
        .prepare_cached(
            "DELETE FROM note_sync_base WHERE object_id = ?2 AND EXISTS(SELECT 1 FROM note_sync_base WHERE object_id = ?1)",
        )
        .map_err(db_err)?
        .execute(params![local, remote])
        .map_err(db_err)?;
    for base_sql in [
        "UPDATE note_sync_base SET object_id = ?2 WHERE object_id = ?1",
        "UPDATE note_sync_base SET parent_id = ?2 WHERE parent_id = ?1",
    ] {
        changed += tx
            .prepare_cached(base_sql)
            .map_err(db_err)?
            .execute(params![local, remote])
            .map_err(db_err)?;
    }
    record_id_remap_in_tx(tx, local_id, remote_id, now_unix_secs())?;

    let old_thumb = format!("blobs/thumbs/{local}.png");
    let new_thumb = format!("blobs/thumbs/{remote}.png");
    changed += tx
        .prepare_cached("UPDATE note SET thumb_path = ?3 WHERE object_id = ?2 AND thumb_path = ?1")
        .map_err(db_err)?
        .execute(params![old_thumb, remote, new_thumb])
        .map_err(db_err)?;

    let old_att = format!("blobs/attachments/{local}.bin");
    let new_att = format!("blobs/attachments/{remote}.bin");
    changed += tx
        .prepare_cached("UPDATE file SET path = ?3 WHERE file_id = ?2 AND path = ?1")
        .map_err(db_err)?
        .execute(params![old_att, remote, new_att])
        .map_err(db_err)?;

    let smarts: Vec<(String, String)> = {
        let mut stmt = tx
            .prepare_cached("SELECT object_id, query FROM smart_notebook WHERE instr(query, ?1) > 0")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![local], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };
    for (obj_id, raw_query) in smarts {
        let (updated_query, query_changed) =
            sync_queue::rewrite_payload_json(&raw_query, local, remote)?;
        if query_changed {
            changed += tx
                .prepare_cached("UPDATE smart_notebook SET query = ?1 WHERE object_id = ?2")
                .map_err(db_err)?
                .execute(params![updated_query, obj_id])
                .map_err(db_err)?;
        }
    }

    changed += sync_queue::remap_local_id_in_tx(tx, local_id, remote_id)?;
    Ok(RemapOutcome {
        changed,
        note_remapped,
        file_remapped,
    })
}
