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

/// Applies a batch of non-chained `(local_id, remote_id)` remappings in one pass per table instead
/// of one full table scan per remapped ID. `local_id` and `remote_id` pairs are deduplicated and
/// self-mappings removed. Semantics match running `remap_all_tables_in_tx` for each pair.
pub(crate) fn remap_many_ids_in_tx(
    tx: &Transaction<'_>,
    pairs: &[(ObjectId, ObjectId)],
) -> Result<Vec<(ObjectId, ObjectId, bool, bool)>, StorageError> {
    let mut cleaned: Vec<(ObjectId, ObjectId)> = Vec::with_capacity(pairs.len());
    let mut seen = std::collections::HashSet::with_capacity(pairs.len());
    for (l, r) in pairs {
        if l != r && seen.insert(l.clone()) {
            cleaned.push((l.clone(), r.clone()));
        }
    }
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if cleaned.len() == 1 {
        let (l, r) = &cleaned[0];
        let out = remap_all_tables_in_tx(tx, l, r)?;
        return Ok(vec![(
            l.clone(),
            r.clone(),
            out.note_remapped,
            out.file_remapped,
        )]);
    }

    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS _ds_remap_batch (
            local_id TEXT PRIMARY KEY,
            remote_id TEXT NOT NULL
         ) WITHOUT ROWID;
         DELETE FROM _ds_remap_batch;",
    )
    .map_err(db_err)?;
    {
        let mut ins = tx
            .prepare_cached("INSERT INTO _ds_remap_batch (local_id, remote_id) VALUES (?1, ?2)")
            .map_err(db_err)?;
        for (l, r) in &cleaned {
            ins.execute(params![l.as_str(), r.as_str()])
                .map_err(db_err)?;
        }
    }

    // Determine which notes / files actually matched before rewriting IDs.
    let collect_existing = |sql: &str| -> Result<std::collections::HashSet<String>, StorageError> {
        let mut stmt = tx.prepare_cached(sql).map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        rows.collect::<Result<std::collections::HashSet<_>, _>>()
            .map_err(db_err)
    };
    let note_remapped_set = collect_existing(
        "SELECT local_id FROM _ds_remap_batch WHERE local_id IN (SELECT object_id FROM note)",
    )?;
    let file_remapped_set = collect_existing(
        "SELECT local_id FROM _ds_remap_batch WHERE local_id IN (SELECT file_id FROM file)",
    )?;

    let updates = [
        "UPDATE notebook SET object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = notebook.object_id), remote_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = notebook.object_id) WHERE object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE note SET object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = note.object_id), remote_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = note.object_id) WHERE object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE note SET parent_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = note.parent_id) WHERE parent_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE file SET file_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = file.file_id), remote_file_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = file.file_id) WHERE file_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE file SET parent_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = file.parent_id) WHERE parent_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE todo SET object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = todo.object_id), remote_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = todo.object_id) WHERE object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE todo SET note_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = todo.note_id) WHERE note_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE smart_notebook SET object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = smart_notebook.object_id), remote_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = smart_notebook.object_id) WHERE object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE shortcut SET ref_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = shortcut.ref_object_id) WHERE ref_object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE notes_fts SET ref_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = notes_fts.ref_object_id) WHERE ref_object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE files_fts SET file_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = files_fts.file_id) WHERE file_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE files_fts SET parent_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = files_fts.parent_id) WHERE parent_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE note_local_version SET note_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = note_local_version.note_object_id) WHERE note_object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE OR IGNORE ai_note_state SET note_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = ai_note_state.note_object_id) WHERE note_object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE OR IGNORE ai_job_queue SET note_object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = ai_job_queue.note_object_id) WHERE note_object_id IN (SELECT local_id FROM _ds_remap_batch)",
    ];
    for sql in updates {
        tx.execute(sql, []).map_err(db_err)?;
    }
    for del_sql in [
        "DELETE FROM ai_note_state WHERE note_object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "DELETE FROM ai_job_queue WHERE note_object_id IN (SELECT local_id FROM _ds_remap_batch)",
    ] {
        tx.execute(del_sql, []).map_err(db_err)?;
    }

    // Handle conflicts where a local baseline collides with an existing remote baseline.
    for (l, r) in &cleaned {
        tx.prepare_cached("DELETE FROM note_sync_base WHERE object_id = ?2 AND EXISTS(SELECT 1 FROM note_sync_base WHERE object_id = ?1)")
            .map_err(db_err)?
            .execute(params![l.as_str(), r.as_str()])
            .map_err(db_err)?;
    }

    for sql in [
        "UPDATE note_sync_base SET object_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = note_sync_base.object_id) WHERE object_id IN (SELECT local_id FROM _ds_remap_batch)",
        "UPDATE note_sync_base SET parent_id = (SELECT remote_id FROM _ds_remap_batch m WHERE m.local_id = note_sync_base.parent_id) WHERE parent_id IN (SELECT local_id FROM _ds_remap_batch)",
    ] {
        tx.execute(sql, []).map_err(db_err)?;
    }

    let now = now_unix_secs();
    for (l, r) in &cleaned {
        crate::sqlite_sync_meta::record_id_remap_in_tx(tx, l, r, now)?;
    }

    // Update blob relative paths in SQLite using bound parameters per pair (only rows whose
    // thumb_path/path still match the local-ID blob path are touched).
    {
        let mut thumb_stmt = tx
            .prepare_cached("UPDATE note SET thumb_path = ?3 WHERE object_id = ?2 AND thumb_path = ?1")
            .map_err(db_err)?;
        let mut path_stmt = tx
            .prepare_cached("UPDATE file SET path = ?3 WHERE file_id = ?2 AND path = ?1")
            .map_err(db_err)?;
        for (l, r) in &cleaned {
            let (l, r) = (l.as_str(), r.as_str());
            thumb_stmt
                .execute(params![
                    format!("blobs/thumbs/{l}.png"),
                    r,
                    format!("blobs/thumbs/{r}.png")
                ])
                .map_err(db_err)?;
            path_stmt
                .execute(params![
                    format!("blobs/attachments/{l}.bin"),
                    r,
                    format!("blobs/attachments/{r}.bin")
                ])
                .map_err(db_err)?;
        }
    }

    // Smart-notebook query strings: scan once in memory across all pairs.
    let smarts: Vec<(String, String)> = {
        let mut stmt = tx
            .prepare_cached("SELECT object_id, query FROM smart_notebook")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };
    for (obj_id, raw_query) in smarts {
        let (cur, changed) = rewrite_matching_pairs(&raw_query, &cleaned)?;
        if changed {
            tx.prepare_cached("UPDATE smart_notebook SET query = ?1 WHERE object_id = ?2")
                .map_err(db_err)?
                .execute(params![cur, obj_id])
                .map_err(db_err)?;
        }
    }

    // Sync queue payloads: scan once in memory across all pairs.
    let sync_rows: Vec<(i64, String, String)> = {
        let mut stmt = tx
            .prepare_cached("SELECT id, source, data FROM sync ORDER BY id ASC")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };
    let mut source_stmt = tx
        .prepare_cached("UPDATE sync SET source = ?1, data = ?2 WHERE id = ?3")
        .map_err(db_err)?;
    for (id, source, data) in sync_rows {
        let mut new_source = source;
        let mut changed = false;
        for (l, r) in &cleaned {
            if new_source == l.as_str() {
                new_source = r.as_str().to_owned();
                changed = true;
            }
        }
        let (new_data, data_changed) = rewrite_matching_pairs(&data, &cleaned)?;
        if changed || data_changed {
            source_stmt
                .execute(params![new_source, new_data, id])
                .map_err(db_err)?;
        }
    }

    tx.execute("DELETE FROM _ds_remap_batch", [])
        .map_err(db_err)?;

    Ok(cleaned
        .into_iter()
        .map(|(l, r)| {
            let note_h = note_remapped_set.contains(l.as_str());
            let file_h = file_remapped_set.contains(l.as_str());
            (l, r, note_h, file_h)
        })
        .collect())
}

fn rewrite_matching_pairs(
    text: &str,
    pairs: &[(ObjectId, ObjectId)],
) -> Result<(String, bool), StorageError> {
    let mut cur = text.to_owned();
    let mut changed = false;
    for (l, r) in pairs {
        if cur.contains(l.as_str()) {
            let (next, ch) = sync_queue::rewrite_payload_json(&cur, l.as_str(), r.as_str())?;
            cur = next;
            changed |= ch;
        }
    }
    Ok((cur, changed))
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
            .prepare_cached(
                "SELECT object_id, query FROM smart_notebook WHERE instr(query, ?1) > 0",
            )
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
