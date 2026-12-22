//! Optimistic `ver` + `check_conflict: true` conflict detection (`1064`),
//! line-level diff calculation, and 3-way resolution (`KeepMine`, `KeepServer`, `DuplicateBoth`).

use crate::api::SynoClient;
use crate::endpoints::NoteApi;
use crate::engine::NullBlobStore;
use crate::engine_push::{
    apply_returned_attachments, collect_upload_files_best_effort,
    extract_deleted_attachments_from_payload, extract_ver_and_attachments,
    persist_updated_attachment_meta, resolve_ver_with_get_fallback,
};
use ds_core::crypto::is_salted_ciphertext;
use ds_core::html_plain::html_to_plain_text;
use ds_types::{
    BlobStore, ConflictInfo, ConflictResolution, LocalPrefix, Note, NoteStore, NoteSyncBase,
    ObjectId, PermissionLevel, ProtocolError, SyncActionKind,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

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

fn normalize_html_for_compare(raw: &str) -> String {
    raw.trim().replace("\r\n", "\n")
}

fn normalize_opt_str(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

fn sorted_unique_tags(tags: &[String]) -> Vec<&str> {
    let mut set = BTreeSet::new();
    for tag in tags {
        let trimmed = tag.trim();
        if !trimmed.is_empty() {
            set.insert(trimmed);
        }
    }
    set.into_iter().collect()
}

fn remote_attachment_id_set(note: &Note) -> BTreeSet<&str> {
    note.attachments
        .values()
        .filter_map(|att| {
            att.remote_file_id
                .as_ref()
                .map(ObjectId::as_str)
                .or_else(|| (!att.file_id.is_local()).then_some(att.file_id.as_str()))
        })
        .collect()
}

/// Returns `true` when `local` and `server` already carry identical user-visible state
/// (and no pending local attachment uploads or deletions remain).
#[must_use]
pub fn notes_semantically_equal(
    local: &Note,
    server: &Note,
    deleted_attachments: &[String],
) -> bool {
    if !deleted_attachments.is_empty()
        || local.attachments.values().any(|a| a.remote_file_id.is_none())
    {
        return false;
    }
    let content_equal = if local.encrypt || server.encrypt {
        local.content.trim() == server.content.trim()
    } else {
        normalize_html_for_compare(&local.content) == normalize_html_for_compare(&server.content)
    };
    local.title == server.title
        && content_equal
        && sorted_unique_tags(&local.tags) == sorted_unique_tags(&server.tags)
        && local.parent_id == server.parent_id
        && local.recycle == server.recycle
        && local.archive == server.archive
        && local.encrypt == server.encrypt
        && normalize_opt_str(local.source_url.as_deref())
            == normalize_opt_str(server.source_url.as_deref())
        && normalize_opt_str(local.location.as_deref())
            == normalize_opt_str(server.location.as_deref())
        && remote_attachment_id_set(local) == remote_attachment_id_set(server)
}

fn merge_scalar<'a, T: PartialEq>(base: &T, local: &'a T, server: &'a T) -> Option<&'a T> {
    if local == server {
        Some(local)
    } else if local == base {
        Some(server)
    } else if server == base {
        Some(local)
    } else {
        None
    }
}

fn merge_tags_three_way(base: &[String], local: &[String], server: &[String]) -> Vec<String> {
    let base_set: BTreeSet<&str> = sorted_unique_tags(base).into_iter().collect();
    let local_set: BTreeSet<&str> = sorted_unique_tags(local).into_iter().collect();
    let server_set: BTreeSet<&str> = sorted_unique_tags(server).into_iter().collect();

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for tag in server.iter().chain(local.iter()) {
        let trimmed = tag.trim();
        if trimmed.is_empty() || !seen.insert(trimmed) {
            continue;
        }
        let in_base = base_set.contains(trimmed);
        let in_local = local_set.contains(trimmed);
        let in_server = server_set.contains(trimmed);
        let keep = match (in_base, in_local, in_server) {
            (false, true, _) | (false, _, true) | (true, true, true) => true,
            (true, false, _) | (true, _, false) | (false, false, false) => false,
        };
        if keep {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// Attempts a lossless field-level 3-way merge relative to `base`.
///
/// Returns `None` for encrypted notes, overlapping edits to the same content/title/metadata
/// field, read-only server permissions, archive mismatches, or ambiguous concurrent attachment
/// changes so genuine conflicts surface to the user.
#[must_use]
pub fn try_three_way_auto_merge(
    base: &NoteSyncBase,
    local: &Note,
    server: &Note,
    deleted_attachments: &[String],
) -> Option<Note> {
    if base.encrypt
        || local.encrypt
        || server.encrypt
        || is_salted_ciphertext(&base.content)
        || is_salted_ciphertext(&local.content)
        || is_salted_ciphertext(&server.content)
    {
        return None;
    }

    if !deleted_attachments.is_empty()
        || server.perm == PermissionLevel::Ro
        || local.archive != server.archive
    {
        return None;
    }

    let local_remote_atts = remote_attachment_id_set(local);
    let server_remote_atts = remote_attachment_id_set(server);
    if local_remote_atts != server_remote_atts {
        return None;
    }

    let title = merge_scalar(&base.title, &local.title, &server.title)?;
    let base_norm_content = normalize_html_for_compare(&base.content);
    let local_norm_content = normalize_html_for_compare(&local.content);
    let server_norm_content = normalize_html_for_compare(&server.content);
    let (content, brief) = if local_norm_content == server_norm_content {
        (local.content.clone(), local.brief.clone())
    } else if local_norm_content == base_norm_content {
        (server.content.clone(), server.brief.clone())
    } else if server_norm_content == base_norm_content {
        (local.content.clone(), local.brief.clone())
    } else {
        return None;
    };

    let parent_id = merge_scalar(&base.parent_id, &local.parent_id, &server.parent_id)?;
    let recycle = *merge_scalar(&base.recycle, &local.recycle, &server.recycle)?;
    let base_src = normalize_opt_str(base.source_url.as_deref());
    let local_src = normalize_opt_str(local.source_url.as_deref());
    let server_src = normalize_opt_str(server.source_url.as_deref());
    let source_url = merge_scalar(&base_src, &local_src, &server_src)?
        .map(ToOwned::to_owned);
    let base_loc = normalize_opt_str(base.location.as_deref());
    let local_loc = normalize_opt_str(local.location.as_deref());
    let server_loc = normalize_opt_str(server.location.as_deref());
    let location = merge_scalar(&base_loc, &local_loc, &server_loc)?
        .map(ToOwned::to_owned);

    let mut merged = local.clone();
    merged.title = title.clone();
    merged.content = content;
    merged.brief = brief;
    merged.parent_id = parent_id.clone();
    merged.recycle = recycle;
    merged.source_url = source_url;
    merged.location = location;
    merged.tags = merge_tags_three_way(&base.tags, &local.tags, &server.tags);
    // Preserve server-authoritative metadata fields while leaving local thumb_* so pull still
    // fetches updated thumbnails when the server thumbnail changes.
    merged.latitude = server.latitude;
    merged.longitude = server.longitude;
    merged.acl = server.acl.clone();
    merged.perm = server.perm;
    merged.archive = server.archive;
    merged.individual_shared = server.individual_shared;
    merged.individual_joined = server.individual_joined;
    merged.token = server.token.clone();
    merged.ver = server.ver.clone();
    merged.mtime = local.mtime.max(server.mtime);
    Some(merged)
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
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
    let conflict_rec = store
        .get_sync_conflict_for_note(&local_note.object_id)
        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
    let (queue_id, deleted_remote_ids) = if let Some(rec) = conflict_rec {
        (Some(rec.queue_id), rec.deleted_attachments)
    } else {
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
        (
            head.as_ref().map(|item| item.id),
            head.as_ref()
                .map(|item| extract_deleted_attachments(&item.payload_json))
                .unwrap_or_default(),
        )
    };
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
    let conflict_rec = store
        .get_sync_conflict_for_note(&local_note.object_id)
        .ok()
        .flatten()
        .filter(|rec| queue_id.is_none() || Some(rec.queue_id) == queue_id);
    let (effective_qid, deleted_remote_ids) = if let Some(rec) = conflict_rec {
        (Some(rec.queue_id), rec.deleted_attachments)
    } else {
        let deleted = store
            .peek_sync_head(i64::MAX)
            .ok()
            .flatten()
            .filter(|item| Some(item.id) == queue_id)
            .map(|item| extract_deleted_attachments(&item.payload_json))
            .unwrap_or_default();
        (queue_id, deleted)
    };
    resolve_note_conflict_item_inner(
        client,
        store,
        blobs,
        local_note,
        server_note,
        resolution,
        effective_qid,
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
            let (raw_ver, att_map) = extract_ver_and_attachments(&resp);
            let note_id = updated.object_id.clone();
            let matched_keys = att_map
                .map(|m| apply_returned_attachments(&mut updated, &note_id, m))
                .unwrap_or_default();
            let remote_id = updated
                .remote_object_id
                .as_ref()
                .unwrap_or(&updated.object_id)
                .as_str()
                .to_owned();
            let confirmed_ver = resolve_ver_with_get_fallback(
                client,
                &remote_id,
                raw_ver,
                Some(&updated),
                deleted_remote_ids,
            )
            .await;
            if let Some(ref v) = confirmed_ver {
                updated.ver = v.clone();
            } else {
                updated.ver.clear();
            }
            store
                .save_note(&updated, false)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            persist_updated_attachment_meta(store, &updated, &note_id, &matched_keys)?;
            if confirmed_ver.is_some() && !updated.object_id.is_local() {
                let _ =
                    store.save_note_sync_base(&NoteSyncBase::from_note(&updated, now_unix_secs()));
            }
            Ok(updated)
        }
        ConflictResolution::KeepServer => {
            let accepted = prepare_accepted_server_note(local_note, server_note, blobs);
            if let Some(b) = blobs
                && !accepted.content.is_empty()
            {
                b.put_note_content(&accepted.object_id, accepted.content.as_bytes())
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            }
            store
                .save_note(&accepted, false)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            if !accepted.object_id.is_local() {
                let _ =
                    store.save_note_sync_base(&NoteSyncBase::from_note(&accepted, now_unix_secs()));
            }
            Ok(accepted)
        }
        ConflictResolution::DuplicateBoth => {
            // Save the conflict copy BEFORE saving `accepted` so `remove_deleted_attachments_in_tx`
            // cannot delete local-only attachment blobs before `dup` copies them.
            let mut dup = local_note.clone();
            let dup_id = ObjectId::mint_local(LocalPrefix::Note);
            dup.object_id = dup_id.clone();
            dup.remote_object_id = None;
            dup.ver.clear();
            dup.recycle = false;
            dup.archive = false;
            dup.title = format!("{} (Conflict Copy)", local_note.title);
            let mut reminted_attachments = BTreeMap::new();
            for (_key, mut att) in std::mem::take(&mut dup.attachments) {
                let old_file_id = att.file_id.clone();
                let new_file_id = ObjectId::mint_local(LocalPrefix::File);
                if att.ref_id.is_none() {
                    att.ref_id = Some(old_file_id.as_str().to_owned());
                }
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

            let accepted = prepare_accepted_server_note(local_note, server_note, blobs);
            if let Some(b) = blobs
                && !accepted.content.is_empty()
            {
                b.put_note_content(&accepted.object_id, accepted.content.as_bytes())
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            }
            store
                .save_note(&accepted, false)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            if !accepted.object_id.is_local() {
                let _ =
                    store.save_note_sync_base(&NoteSyncBase::from_note(&accepted, now_unix_secs()));
            }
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

fn prepare_accepted_server_note<B: BlobStore>(
    local_note: &Note,
    server_note: &Note,
    blobs: Option<&B>,
) -> Note {
    let mut accepted = server_note.clone();
    accepted.object_id = local_note.object_id.clone();
    let atts_differ = local_note
        .attachments
        .values()
        .any(|a| a.remote_file_id.is_none())
        || remote_attachment_id_set(local_note) != remote_attachment_id_set(server_note);

    let mut needs_att_hydration = false;
    let mut preserved = BTreeMap::new();
    for (_, mut srv_att) in std::mem::take(&mut accepted.attachments) {
        let srv_remote = srv_att
            .remote_file_id
            .as_ref()
            .unwrap_or(&srv_att.file_id);
        let local_match = local_note
            .attachments
            .values()
            .find(|la| la.remote_file_id.as_ref().unwrap_or(&la.file_id) == srv_remote);
        if let Some(la) = local_match
            && blobs.is_none_or(|b| b.get_attachment(&la.file_id).is_ok())
        {
            srv_att.file_id = la.file_id.clone();
            srv_att.path = la.path.clone();
            srv_att.progress = la.progress;
            srv_att.parent_id = accepted.object_id.clone();
            preserved.insert(la.file_id.as_str().to_owned(), srv_att);
            continue;
        }
        needs_att_hydration = true;
        srv_att.parent_id = accepted.object_id.clone();
        preserved.insert(srv_att.file_id.as_str().to_owned(), srv_att);
    }
    accepted.attachments = preserved;

    if atts_differ || needs_att_hydration {
        accepted.ver.clear();
    } else if accepted.thumb != local_note.thumb {
        accepted.thumb = local_note.thumb.clone();
        accepted.thumb_path = local_note.thumb_path.clone();
        accepted.thumb_url = local_note.thumb_url.clone();
    }
    accepted
}

fn extract_deleted_attachments(payload_json: &str) -> Vec<String> {
    serde_json::from_str::<Value>(payload_json)
        .ok()
        .map(|v| extract_deleted_attachments_from_payload(&v))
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
