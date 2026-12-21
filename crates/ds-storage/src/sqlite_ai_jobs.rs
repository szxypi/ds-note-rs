//! Transactional persistence for the background AI job queue and per-note AI state.

use crate::migrations::db_err;
use chrono::Utc;
use ds_types::{
    AiBackgroundJob, AiBackgroundJobDraft, AiBgTaskKind, AiJobQueueCounts, AiJobStatus,
    AiNoteTaskState, AiNoteTaskStatus, ObjectId, StorageError,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::HashSet;

pub(crate) const MAX_RETAINED_COMPLETED_AI_JOBS: usize = 2_000;
pub(crate) const MAX_RETAINED_COMPLETED_AGE_SECS: i64 = 7 * 24 * 3600;

fn row_to_ai_job(row: &Row<'_>) -> rusqlite::Result<AiBackgroundJob> {
    let raw_note_id: String = row.get(1)?;
    let raw_kind: String = row.get(2)?;
    let raw_lang: String = row.get(3)?;
    let overwrite_int: i64 = row.get(4)?;
    let raw_prompt_id: String = row.get(5)?;
    let raw_custom_instruction: String = row.get(6)?;
    let raw_status: String = row.get(7)?;
    let error_msg: String = row.get(8)?;
    let created_at: i64 = row.get(9)?;
    let updated_at: i64 = row.get(10)?;
    Ok(AiBackgroundJob {
        id: row.get(0)?,
        note_id: ObjectId::from(raw_note_id),
        kind: AiBgTaskKind::parse_str(&raw_kind).unwrap_or(AiBgTaskKind::Tag),
        target_lang: (!raw_lang.trim().is_empty()).then_some(raw_lang),
        overwrite_target: overwrite_int != 0,
        prompt_id: (!raw_prompt_id.trim().is_empty()).then_some(raw_prompt_id),
        custom_instruction: (!raw_custom_instruction.trim().is_empty())
            .then_some(raw_custom_instruction),
        status: AiJobStatus::parse_str(&raw_status).unwrap_or(AiJobStatus::Queued),
        error_msg,
        created_at,
        updated_at,
    })
}

fn row_to_ai_note_state(row: &Row<'_>) -> rusqlite::Result<AiNoteTaskState> {
    let raw_note_id: String = row.get(0)?;
    let raw_kind: String = row.get(1)?;
    let raw_status: String = row.get(2)?;
    Ok(AiNoteTaskState {
        note_id: ObjectId::from(raw_note_id),
        kind: AiBgTaskKind::parse_str(&raw_kind).unwrap_or(AiBgTaskKind::Tag),
        status: AiNoteTaskStatus::parse_str(&raw_status).unwrap_or(AiNoteTaskStatus::Pending),
        note_mtime: row.get(3)?,
        last_error: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

pub(crate) fn enqueue_ai_jobs_conn(
    conn: &mut Connection,
    jobs: &[AiBackgroundJobDraft],
) -> Result<usize, StorageError> {
    if jobs.is_empty() {
        return Ok(0);
    }
    let now = Utc::now().timestamp();
    let tx = conn.transaction().map_err(db_err)?;
    let mut inserted = 0usize;
    {
        let mut stmt = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO ai_job_queue
                 (note_object_id, task_kind, target_lang, overwrite_target, prompt_id, custom_instruction, status, error_msg, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', '', ?7, ?7)",
            )
            .map_err(db_err)?;
        for draft in jobs {
            let lang = draft.target_lang.as_deref().unwrap_or("").trim();
            let prompt_id = draft.prompt_id.as_deref().unwrap_or("").trim();
            let custom_instruction = draft.custom_instruction.as_deref().unwrap_or("").trim();
            let count = stmt
                .execute(params![
                    draft.note_id.as_str(),
                    draft.kind.as_str(),
                    lang,
                    i64::from(draft.overwrite_target),
                    prompt_id,
                    custom_instruction,
                    now,
                ])
                .map_err(db_err)?;
            inserted += count;
        }
    }
    tx.commit().map_err(db_err)?;
    Ok(inserted)
}

pub(crate) fn list_ai_jobs_conn(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<AiBackgroundJob>, StorageError> {
    let lim = i64::try_from(limit.max(1)).unwrap_or(200);
    let mut stmt = conn
        .prepare_cached(
            "SELECT id, note_object_id, task_kind, target_lang, overwrite_target, prompt_id, custom_instruction, status, error_msg, created_at, updated_at
             FROM ai_job_queue
             ORDER BY
               CASE status
                 WHEN 'running' THEN 0
                 WHEN 'queued' THEN 1
                 WHEN 'failed' THEN 2
                 ELSE 3
               END ASC,
               CASE WHEN status = 'queued' THEN id ELSE -id END ASC
             LIMIT ?1",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![lim], row_to_ai_job)
        .map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(crate) fn claim_next_ai_job_conn(
    conn: &mut Connection,
) -> Result<Option<AiBackgroundJob>, StorageError> {
    let now = Utc::now().timestamp();
    let tx = conn.transaction().map_err(db_err)?;
    let next = tx
        .prepare_cached(
            "SELECT id, note_object_id, task_kind, target_lang, overwrite_target, prompt_id, custom_instruction, status, error_msg, created_at, updated_at
             FROM ai_job_queue
             WHERE status = 'queued'
             ORDER BY created_at ASC, id ASC
             LIMIT 1",
        )
        .map_err(db_err)?
        .query_row([], row_to_ai_job)
        .optional()
        .map_err(db_err)?;
    let Some(mut job) = next else {
        tx.commit().map_err(db_err)?;
        return Ok(None);
    };
    tx.prepare_cached(
        "UPDATE ai_job_queue SET status = 'running', updated_at = ?2 WHERE id = ?1",
    )
    .map_err(db_err)?
    .execute(params![job.id, now])
    .map_err(db_err)?;
    job.status = AiJobStatus::Running;
    job.updated_at = now;
    tx.commit().map_err(db_err)?;
    Ok(Some(job))
}

pub(crate) fn reset_running_ai_jobs_conn(conn: &mut Connection) -> Result<usize, StorageError> {
    let now = Utc::now().timestamp();
    let tx = conn.transaction().map_err(db_err)?;
    let count = tx
        .prepare_cached(
            "UPDATE OR IGNORE ai_job_queue
             SET status = 'queued', updated_at = ?1
             WHERE status = 'running'",
        )
        .map_err(db_err)?
        .execute(params![now])
        .map_err(db_err)?;
    tx.prepare_cached("DELETE FROM ai_job_queue WHERE status = 'running'")
        .map_err(db_err)?
        .execute([])
        .map_err(db_err)?;
    prune_completed_ai_jobs_in_tx(
        &tx,
        now,
        MAX_RETAINED_COMPLETED_AI_JOBS,
        MAX_RETAINED_COMPLETED_AGE_SECS,
    )?;
    tx.commit().map_err(db_err)?;
    Ok(count)
}

pub(crate) fn prune_completed_ai_jobs_in_tx(
    tx: &rusqlite::Transaction<'_>,
    now: i64,
    max_retained: usize,
    max_age_secs: i64,
) -> Result<usize, StorageError> {
    let cutoff = now.saturating_sub(max_age_secs.max(0));
    let mut removed = tx
        .prepare_cached(
            "DELETE FROM ai_job_queue WHERE status = 'completed' AND updated_at < ?1",
        )
        .map_err(db_err)?
        .execute(params![cutoff])
        .map_err(db_err)?;
    let keep = i64::try_from(max_retained).unwrap_or(2_000);
    removed += tx
        .prepare_cached(
            "DELETE FROM ai_job_queue
             WHERE id IN (
                 SELECT id FROM ai_job_queue
                 WHERE status = 'completed'
                 ORDER BY updated_at DESC, id DESC
                 LIMIT -1 OFFSET ?1
             )",
        )
        .map_err(db_err)?
        .execute(params![keep])
        .map_err(db_err)?;
    Ok(removed)
}

pub(crate) fn upsert_ai_note_state_in_tx(
    conn: &Connection,
    note_id: &ObjectId,
    kind: AiBgTaskKind,
    note_mtime: i64,
    error_msg: Option<&str>,
    now: i64,
) -> Result<(), StorageError> {
    if !kind.tracks_note_state() {
        return Ok(());
    }
    let (status, err_text) = match error_msg {
        Some(err) => (AiNoteTaskStatus::Failed.as_str(), err.trim()),
        None => (AiNoteTaskStatus::Succeeded.as_str(), ""),
    };
    conn.prepare_cached(
        "INSERT INTO ai_note_state (note_object_id, task_kind, status, note_mtime, last_error, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(note_object_id, task_kind) DO UPDATE SET
           status = excluded.status,
           note_mtime = excluded.note_mtime,
           last_error = excluded.last_error,
           updated_at = excluded.updated_at",
    )
    .map_err(db_err)?
    .execute(params![
        note_id.as_str(),
        kind.as_str(),
        status,
        note_mtime,
        err_text,
        now,
    ])
    .map_err(db_err)?;
    Ok(())
}

pub(crate) fn complete_ai_job_conn(
    conn: &mut Connection,
    job_id: i64,
    note_id: &ObjectId,
    kind: AiBgTaskKind,
    note_mtime: i64,
    error_msg: Option<&str>,
) -> Result<(), StorageError> {
    let now = Utc::now().timestamp();
    let tx = conn.transaction().map_err(db_err)?;
    let (job_status, err_text) = match error_msg {
        Some(err) => (AiJobStatus::Failed.as_str(), err.trim()),
        None => (AiJobStatus::Completed.as_str(), ""),
    };
    tx.prepare_cached(
        "UPDATE ai_job_queue
         SET status = ?2, error_msg = ?3, updated_at = ?4
         WHERE id = ?1",
    )
    .map_err(db_err)?
    .execute(params![job_id, job_status, err_text, now])
    .map_err(db_err)?;
    upsert_ai_note_state_in_tx(&tx, note_id, kind, note_mtime, error_msg, now)?;
    if error_msg.is_none() {
        prune_completed_ai_jobs_in_tx(
            &tx,
            now,
            MAX_RETAINED_COMPLETED_AI_JOBS,
            MAX_RETAINED_COMPLETED_AGE_SECS,
        )?;
    }
    tx.commit().map_err(db_err)
}

pub(crate) fn set_ai_note_state_conn(
    conn: &Connection,
    note_id: &ObjectId,
    kind: AiBgTaskKind,
    note_mtime: i64,
    error_msg: Option<&str>,
) -> Result<(), StorageError> {
    let now = Utc::now().timestamp();
    upsert_ai_note_state_in_tx(conn, note_id, kind, note_mtime, error_msg, now)
}

pub(crate) fn retry_failed_ai_jobs_conn(
    conn: &mut Connection,
    kind: Option<AiBgTaskKind>,
) -> Result<usize, StorageError> {
    let now = Utc::now().timestamp();
    let kind_str = kind.map(AiBgTaskKind::as_str);
    let tx = conn.transaction().map_err(db_err)?;
    let count = tx
        .prepare_cached(
            "UPDATE OR IGNORE ai_job_queue
             SET status = 'queued', error_msg = '', updated_at = ?1
             WHERE status = 'failed' AND (?2 IS NULL OR task_kind = ?2)",
        )
        .map_err(db_err)?
        .execute(params![now, kind_str])
        .map_err(db_err)?;
    tx.prepare_cached(
        "DELETE FROM ai_job_queue
         WHERE status = 'failed' AND (?1 IS NULL OR task_kind = ?1)",
    )
    .map_err(db_err)?
    .execute(params![kind_str])
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    Ok(count)
}

pub(crate) fn clear_finished_ai_jobs_conn(conn: &Connection) -> Result<usize, StorageError> {
    conn.prepare_cached("DELETE FROM ai_job_queue WHERE status IN ('completed', 'failed')")
        .map_err(db_err)?
        .execute([])
        .map_err(db_err)
}

pub(crate) fn cancel_queued_ai_jobs_conn(
    conn: &Connection,
    kind: Option<AiBgTaskKind>,
) -> Result<usize, StorageError> {
    let kind_str = kind.map(AiBgTaskKind::as_str);
    conn.prepare_cached(
        "DELETE FROM ai_job_queue
         WHERE status = 'queued' AND (?1 IS NULL OR task_kind = ?1)",
    )
    .map_err(db_err)?
    .execute(params![kind_str])
    .map_err(db_err)
}

pub(crate) fn list_ai_note_states_conn(
    conn: &Connection,
) -> Result<Vec<AiNoteTaskState>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT note_object_id, task_kind, status, note_mtime, last_error, updated_at
             FROM ai_note_state",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], row_to_ai_note_state)
        .map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(crate) fn ai_job_queue_counts_conn(
    conn: &Connection,
) -> Result<AiJobQueueCounts, StorageError> {
    let mut stmt = conn
        .prepare_cached("SELECT status, COUNT(*) FROM ai_job_queue GROUP BY status")
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut counts = AiJobQueueCounts::default();
    while let Some(row) = rows.next().map_err(db_err)? {
        let raw_status: String = row.get(0).map_err(db_err)?;
        let raw_count: i64 = row.get(1).map_err(db_err)?;
        let n = usize::try_from(raw_count.max(0)).unwrap_or(0);
        match AiJobStatus::parse_str(&raw_status) {
            Some(AiJobStatus::Queued) => counts.queued += n,
            Some(AiJobStatus::Running) => counts.running += n,
            Some(AiJobStatus::Completed) => counts.completed += n,
            Some(AiJobStatus::Failed) => counts.failed += n,
            None => {}
        }
    }
    Ok(counts)
}

pub(crate) fn list_failed_ai_job_note_ids_conn(
    conn: &Connection,
    kind: AiBgTaskKind,
) -> Result<HashSet<ObjectId>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT DISTINCT note_object_id FROM ai_job_queue
             WHERE task_kind = ?1 AND status = 'failed'",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![kind.as_str()], |row| row.get::<_, String>(0))
        .map_err(db_err)?;
    let mut out = HashSet::new();
    for r in rows {
        out.insert(ObjectId::from(r.map_err(db_err)?));
    }
    Ok(out)
}

pub(crate) fn advance_fresh_ai_note_states_conn(
    conn: &mut Connection,
    note_id: &ObjectId,
    prev_mtime: i64,
    new_mtime: i64,
) -> Result<usize, StorageError> {
    if new_mtime <= prev_mtime {
        return Ok(0);
    }
    conn.prepare_cached(
        "UPDATE ai_note_state
         SET note_mtime = ?3
         WHERE note_object_id = ?1
           AND status = 'succeeded'
           AND note_mtime >= ?2
           AND note_mtime < ?3",
    )
    .map_err(db_err)?
    .execute(params![note_id.as_str(), prev_mtime, new_mtime])
    .map_err(db_err)
}
