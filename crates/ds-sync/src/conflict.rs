//! Optimistic `ver` + `check_conflict: true` conflict detection (`1064`),
//! line-level diff calculation, and 3-way resolution (`KeepMine`, `KeepServer`, `DuplicateBoth`).

use crate::api::SynoClient;
use crate::endpoints::NoteApi;
use crate::engine::NullBlobStore;
use crate::engine_push::{
    collect_upload_files_best_effort, extract_ver_and_attachments, persist_returned_attachments,
};
use ds_core::html_plain::html_to_plain_text;
use ds_types::{
    BlobStore, ConflictInfo, ConflictResolution, LocalPrefix, Note, NoteStore, ObjectId,
    ProtocolError, SyncActionKind,
};
use serde_json::Value;
use std::collections::BTreeMap;

/// Line-level diff classification for UI conflict previews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    /// Unchanged line in both revisions.
    Equal,
    /// Present in local revision only.
    LocalAdded,
    /// Present in server revision only.
    ServerOnly,
}

/// Single line entry produced by [`diff_plain_lines`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Change category.
    pub kind: DiffKind,
    /// Line text.
    pub text: String,
}

/// Builds a [`ConflictInfo`] descriptor comparing `local` and `server` revisions.
#[must_use]
pub fn build_conflict_info(local: &Note, server: &Note) -> ConflictInfo {
    ConflictInfo {
        note_id: local.object_id.clone(),
        local_title: local.title.clone(),
        server_title: server.title.clone(),
        local_content: local.content.clone(),
        server_content: server.content.clone(),
        local_mtime: local.mtime,
        server_mtime: server.mtime,
        server_ver: server.ver.clone(),
    }
}

const MAX_DIFF_CELLS: usize = 200_000;

/// Computes an LCS line diff over plain-text conversions of `local_html` and `server_html`.
///
/// # Examples
///
/// ```
/// use ds_sync::conflict::{DiffKind, diff_plain_lines};
///
/// let lines = diff_plain_lines("<p>A</p><p>Local</p>", "<p>A</p><p>Server</p>");
/// assert!(!lines.is_empty());
/// ```
#[must_use]
pub fn diff_plain_lines(local_html: &str, server_html: &str) -> Vec<DiffLine> {
    let local_plain = html_to_plain_text(local_html);
    let server_plain = html_to_plain_text(server_html);
    let a: Vec<&str> = local_plain.split(". ").collect();
    let b: Vec<&str> = server_plain.split(". ").collect();

    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let max_suffix = (a.len() - prefix).min(b.len() - prefix);
    let mut suffix = 0usize;
    while suffix < max_suffix && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let n = a_mid.len();
    let m = b_mid.len();

    let mut out = Vec::with_capacity(a.len() + b.len());
    for seg in &a[..prefix] {
        out.push(DiffLine {
            kind: DiffKind::Equal,
            text: (*seg).to_owned(),
        });
    }

    if n == 0 || m == 0 || n.saturating_mul(m) > MAX_DIFF_CELLS {
        for seg in a_mid {
            out.push(DiffLine {
                kind: DiffKind::LocalAdded,
                text: (*seg).to_owned(),
            });
        }
        for seg in b_mid {
            out.push(DiffLine {
                kind: DiffKind::ServerOnly,
                text: (*seg).to_owned(),
            });
        }
    } else {
        let mut dp = vec![vec![0usize; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i][j] = if a_mid[i] == b_mid[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }

        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if a_mid[i] == b_mid[j] {
                out.push(DiffLine {
                    kind: DiffKind::Equal,
                    text: a_mid[i].to_owned(),
                });
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                out.push(DiffLine {
                    kind: DiffKind::LocalAdded,
                    text: a_mid[i].to_owned(),
                });
                i += 1;
            } else {
                out.push(DiffLine {
                    kind: DiffKind::ServerOnly,
                    text: b_mid[j].to_owned(),
                });
                j += 1;
            }
        }
        while i < n {
            out.push(DiffLine {
                kind: DiffKind::LocalAdded,
                text: a_mid[i].to_owned(),
            });
            i += 1;
        }
        while j < m {
            out.push(DiffLine {
                kind: DiffKind::ServerOnly,
                text: b_mid[j].to_owned(),
            });
            j += 1;
        }
    }

    for seg in &a[a.len() - suffix..] {
        out.push(DiffLine {
            kind: DiffKind::Equal,
            text: (*seg).to_owned(),
        });
    }
    out
}

/// Applies the user's [`ConflictResolution`] against both the remote DSM server
/// and the local [`NoteStore`], consuming any matching conflicted push queue item.
///
/// # Errors
/// Returns [`ProtocolError`] if the remote update fails or local persistence errors.
pub async fn resolve_note_conflict<S: NoteStore>(
    client: &SynoClient,
    store: &S,
    local_note: &Note,
    server_note: &Note,
    resolution: ConflictResolution,
) -> Result<Note, ProtocolError> {
    resolve_note_conflict_with_blobs(
        client,
        store,
        None::<&NullBlobStore>,
        local_note,
        server_note,
        resolution,
    )
    .await
}

/// Applies the user's [`ConflictResolution`] with optional [`BlobStore`] support so
/// `KeepMine` uploads unlinked attachments and `DuplicateBoth` copies note/attachment blobs.
///
/// # Errors
/// Returns [`ProtocolError`] if the remote update fails or local persistence errors.
pub async fn resolve_note_conflict_with_blobs<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    local_note: &Note,
    server_note: &Note,
    resolution: ConflictResolution,
) -> Result<Note, ProtocolError> {
    let head = store
        .peek_sync_head(i64::MAX)
        .map_err(|e| ProtocolError::Storage(e.to_string()))?
        .filter(|item| {
            item.source_id == local_note.object_id
                && matches!(
                    item.action,
                    SyncActionKind::SetNote | SyncActionKind::SetNoteWithFile
                )
        });
    let queue_id = head.as_ref().map(|item| item.id);
    let deleted_remote_ids = head
        .as_ref()
        .map(|item| extract_deleted_attachments(&item.payload_json))
        .unwrap_or_default();
    resolve_note_conflict_item_inner(
        client,
        store,
        blobs,
        local_note,
        server_note,
        resolution,
        queue_id,
        &deleted_remote_ids,
    )
    .await
}

/// Applies [`ConflictResolution`] and consumes the specified `queue_id` if provided.
///
/// # Errors
/// Returns [`ProtocolError`] if the remote update fails or local persistence errors.
pub async fn resolve_note_conflict_item<S: NoteStore>(
    client: &SynoClient,
    store: &S,
    local_note: &Note,
    server_note: &Note,
    resolution: ConflictResolution,
    queue_id: Option<i64>,
) -> Result<Note, ProtocolError> {
    resolve_note_conflict_item_with_blobs(
        client,
        store,
        None::<&NullBlobStore>,
        local_note,
        server_note,
        resolution,
        queue_id,
    )
    .await
}

/// Applies [`ConflictResolution`] with optional [`BlobStore`] support and consumes `queue_id`.
///
/// # Errors
/// Returns [`ProtocolError`] if the remote update fails or local persistence errors.
pub async fn resolve_note_conflict_item_with_blobs<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    local_note: &Note,
    server_note: &Note,
    resolution: ConflictResolution,
    queue_id: Option<i64>,
) -> Result<Note, ProtocolError> {
    let deleted_remote_ids = store
        .peek_sync_head(i64::MAX)
        .ok()
        .flatten()
        .filter(|item| Some(item.id) == queue_id)
        .map(|item| extract_deleted_attachments(&item.payload_json))
        .unwrap_or_default();
    resolve_note_conflict_item_inner(
        client,
        store,
        blobs,
        local_note,
        server_note,
        resolution,
        queue_id,
        &deleted_remote_ids,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn resolve_note_conflict_item_inner<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    local_note: &Note,
    server_note: &Note,
    resolution: ConflictResolution,
    queue_id: Option<i64>,
    deleted_remote_ids: &[String],
) -> Result<Note, ProtocolError> {
    let api = NoteApi;
    let result = match resolution {
        ConflictResolution::KeepMine => {
            let mut updated = local_note.clone();
            updated.ver = server_note.ver.clone();
            let files = collect_upload_files_best_effort(&updated, blobs, true);
            let resp = api
                .set_with_attachment_ops(client, &updated, false, files, deleted_remote_ids)
                .await?;
            let (new_ver, att_map) = extract_ver_and_attachments(&resp);
            if let Some(new_ver) = new_ver {
                updated.ver = new_ver;
            }
            store
                .save_note(&updated, false)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            if let Some(att_map) = att_map {
                let note_id = updated.object_id.clone();
                persist_returned_attachments(store, &mut updated, &note_id, att_map)?;
            }
            Ok(updated)
        }
        ConflictResolution::KeepServer => {
            let mut accepted = server_note.clone();
            accepted.object_id = local_note.object_id.clone();
            if let Some(b) = blobs
                && !accepted.content.is_empty()
            {
                b.put_note_content(&accepted.object_id, accepted.content.as_bytes())
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            }
            store
                .save_note(&accepted, false)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            Ok(accepted)
        }
        ConflictResolution::DuplicateBoth => {
            let mut accepted = server_note.clone();
            accepted.object_id = local_note.object_id.clone();
            if let Some(b) = blobs
                && !accepted.content.is_empty()
            {
                b.put_note_content(&accepted.object_id, accepted.content.as_bytes())
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            }
            store
                .save_note(&accepted, false)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;

            let mut dup = local_note.clone();
            let dup_id = ObjectId::mint_local(LocalPrefix::Note);
            dup.object_id = dup_id.clone();
            dup.remote_object_id = None;
            dup.ver.clear();
            dup.title = format!("{} (Conflict Copy)", local_note.title);
            let mut reminted_attachments = BTreeMap::new();
            for (_key, mut att) in std::mem::take(&mut dup.attachments) {
                let old_file_id = att.file_id.clone();
                let new_file_id = ObjectId::mint_local(LocalPrefix::File);
                att.file_id = new_file_id.clone();
                att.remote_file_id = None;
                att.parent_id = dup_id.clone();
                if let Some(b) = blobs
                    && let Ok(bytes) = b.get_attachment(&old_file_id)
                {
                    let new_path = b
                        .put_attachment(&new_file_id, &bytes)
                        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                    att.path = new_path;
                    att.progress = 100;
                } else {
                    att.path.clear();
                }
                reminted_attachments.insert(new_file_id.as_str().to_owned(), att);
            }
            dup.attachments = reminted_attachments;
            if let Some(b) = blobs
                && !dup.content.is_empty()
            {
                b.put_note_content(&dup_id, dup.content.as_bytes())
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            }
            store
                .save_note(&dup, true)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            Ok(accepted)
        }
    }?;
    if let Some(qid) = queue_id {
        store
            .complete_sync_item(qid)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
    }
    Ok(result)
}

fn extract_deleted_attachments(payload_json: &str) -> Vec<String> {
    serde_json::from_str::<Value>(payload_json)
        .ok()
        .and_then(|v| v.get("deleted_attachments").cloned())
        .and_then(|v| v.as_array().cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_identifies_equal_local_and_server_segments() {
        let diff = diff_plain_lines("<div>Alpha. Beta</div>", "<div>Alpha. Gamma</div>");
        assert!(diff.iter().any(|d| d.kind == DiffKind::Equal && d.text == "Alpha"));
        assert!(diff.iter().any(|d| d.kind == DiffKind::LocalAdded && d.text == "Beta"));
        assert!(diff.iter().any(|d| d.kind == DiffKind::ServerOnly && d.text == "Gamma"));
    }

    #[test]
    fn large_diff_caps_dp_memory_and_preserves_equal_prefix_suffix() {
        let mid_a: String = (0..600).map(|i| format!("a{i}")).collect::<Vec<_>>().join(". ");
        let mid_b: String = (0..600).map(|i| format!("b{i}")).collect::<Vec<_>>().join(". ");
        let local = format!("<div>Head. {mid_a}. Tail</div>");
        let server = format!("<div>Head. {mid_b}. Tail</div>");
        let diff = diff_plain_lines(&local, &server);
        assert_eq!(diff.first(), Some(&DiffLine { kind: DiffKind::Equal, text: "Head".into() }));
        assert_eq!(diff.last(), Some(&DiffLine { kind: DiffKind::Equal, text: "Tail".into() }));
        assert!(diff.len() > 1000);
    }
}
