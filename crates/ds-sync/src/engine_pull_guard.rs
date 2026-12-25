//! Safeguards that keep local data when a pull snapshot is incomplete: server-side confirmation of
//! prune candidates and retention of unlisted notebooks, tags, shortcuts, smarts, and todos.

use crate::api::{CompoundCall, CompoundCallResult, SynoClient};
use crate::endpoints::NoteApi;
use crate::engine_pull::ParsedSnapshot;
use crate::retry::{TransportFault, retry_idempotent};
use ds_types::{NoteStore, ObjectId, ProtocolError, StorageError, SynoErrorCode};
use futures_util::StreamExt as _;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

pub(crate) const NOTE_GET_CHUNK: usize = 64;
const CONFIRM_SINGLE_CONCURRENCY: usize = 6;
const MASS_PRUNE_MIN_NOTES: usize = 50;

/// Returns `true` when a `Note.get` error code proves the note is gone or no longer accessible.
///
/// `1033` is the code DSM returns for `Note.get` on a missing note.
pub(crate) fn is_note_gone_code(raw_code: i32) -> bool {
    matches!(raw_code, 114 | 1003 | 1008 | 1033 | 1049)
        || matches!(
            SynoErrorCode::from_code(raw_code),
            SynoErrorCode::PermissionDenied(_) | SynoErrorCode::InsufficientPrivilege
        )
}

/// Decides whether prune candidates need per-note confirmation: the listing is incomplete, or the
/// prune would remove at least 50 notes and more than half of all synced notes.
pub(crate) fn needs_prune_confirmation(
    listing_complete: bool,
    candidates: usize,
    synced_total: usize,
) -> bool {
    candidates > 0
        && (!listing_complete
            || (candidates >= MASS_PRUNE_MIN_NOTES && candidates * 2 > synced_total))
}

/// Builds one compound `Note.get` sub-call per note ID.
pub(crate) fn note_get_calls<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<CompoundCall> {
    ids.map(|id| CompoundCall {
        api: "SYNO.NoteStation.Note".into(),
        version: 2,
        method: "get".into(),
        params: BTreeMap::from([("object_id".into(), Value::String(id.to_owned()))]),
    })
    .collect()
}

/// Returns `true` when `results` pair up with the requested note IDs by position.
pub(crate) fn note_get_results_match<'a>(
    results: &[CompoundCallResult],
    ids: impl ExactSizeIterator<Item = &'a str>,
) -> bool {
    results.len() == ids.len()
        && results.iter().zip(ids).all(|(r, id)| {
            r.method == "get"
                && r.api == "SYNO.NoteStation.Note"
                && r.data
                    .as_ref()
                    .and_then(|d| d.get("object_id"))
                    .and_then(Value::as_str)
                    .is_none_or(|actual| actual == id)
        })
}

/// Asks the server about every prune candidate and returns only those it reports as gone.
///
/// Notes the server still returns, and notes that fail with any other API error, are kept.
///
/// # Errors
/// Returns [`ProtocolError`] on transport, authentication, or certificate failure.
pub(crate) async fn confirm_pruned_notes(
    client: &SynoClient,
    candidates: Vec<ObjectId>,
) -> Result<Vec<ObjectId>, ProtocolError> {
    let total = candidates.len();
    let mut gone = Vec::new();
    let mut compound_supported = true;
    for chunk in candidates.chunks(NOTE_GET_CHUNK) {
        if compound_supported {
            match confirm_chunk_via_compound(client, chunk).await? {
                Some(confirmed) => {
                    gone.extend(confirmed);
                    continue;
                }
                None => compound_supported = false,
            }
        }
        let checks = chunk
            .iter()
            .map(|id| confirm_single(client.clone(), id.clone()));
        let mut stream = futures_util::stream::iter(checks).buffered(CONFIRM_SINGLE_CONCURRENCY);
        while let Some(res) = stream.next().await {
            gone.extend(res?);
        }
    }
    if gone.len() < total {
        tracing::warn!(
            candidates = total,
            confirmed = gone.len(),
            "server still knows notes missing from its listing; keeping them"
        );
    }
    Ok(gone)
}

async fn confirm_chunk_via_compound(
    client: &SynoClient,
    chunk: &[ObjectId],
) -> Result<Option<Vec<ObjectId>>, ProtocolError> {
    let calls = note_get_calls(chunk.iter().map(ObjectId::as_str));
    let results =
        match retry_idempotent(|| client.call_compound_optional(&calls, true, false)).await {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(None),
            Err(err @ ProtocolError::Api { .. }) if !err.requires_reauth() => return Ok(None),
            // An HTTP 4xx answer rejects the compound endpoint itself; single calls may still work.
            Err(err)
                if matches!(
                    TransportFault::of(&err),
                    Some(TransportFault::Http(400..=499))
                ) =>
            {
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
    if !note_get_results_match(&results, chunk.iter().map(ObjectId::as_str)) {
        return Ok(None);
    }
    let mut gone = Vec::new();
    for (id, r) in chunk.iter().zip(results) {
        if r.success {
            continue;
        }
        let raw_code = r.error.as_ref().map_or(100, |e| e.code);
        let code = SynoErrorCode::from_code(raw_code);
        if code.requires_reauth() {
            return Err(ProtocolError::Api {
                api: r.api,
                raw_code,
                code,
                message: format!("compound Note.get {id} failed ({raw_code})"),
            });
        }
        if is_note_gone_code(raw_code) {
            gone.push(id.clone());
        }
    }
    Ok(Some(gone))
}

async fn confirm_single(
    client: SynoClient,
    id: ObjectId,
) -> Result<Option<ObjectId>, ProtocolError> {
    match retry_idempotent(|| async { NoteApi.get(&client, id.as_str()).await }).await {
        Ok(_) => Ok(None),
        Err(err) if err.requires_reauth() => Err(err),
        Err(ProtocolError::Api { raw_code, .. }) => Ok(is_note_gone_code(raw_code).then_some(id)),
        Err(err) => Err(err),
    }
}

/// Appends local synced rows to every incompletely listed collection so the store's stale-row
/// pruning keeps them.
///
/// # Errors
/// Returns [`StorageError`] if a local collection cannot be read.
pub(crate) fn retain_unlisted_collections<S: NoteStore>(
    store: &S,
    parsed: &mut ParsedSnapshot,
) -> Result<(), StorageError> {
    let synced = |id: &ObjectId, remote: &Option<ObjectId>| !id.is_local() || remote.is_some();
    if parsed.notebooks_incomplete() {
        let seen: HashSet<ObjectId> = ids_of(&parsed.notebooks, |n| &n.object_id);
        parsed.notebooks.extend(
            store.list_notebooks()?.into_iter().filter(|n| {
                synced(&n.object_id, &n.remote_object_id) && !seen.contains(&n.object_id)
            }),
        );
    }
    if parsed.smarts_incomplete() {
        let seen: HashSet<ObjectId> = ids_of(&parsed.smarts, |s| &s.object_id);
        parsed.smarts.extend(
            store.list_smart_notebooks()?.into_iter().filter(|s| {
                synced(&s.object_id, &s.remote_object_id) && !seen.contains(&s.object_id)
            }),
        );
    }
    if parsed.todos_incomplete() {
        let seen: HashSet<ObjectId> = ids_of(&parsed.todos, |t| &t.object_id);
        parsed.todos.extend(
            store.list_todos()?.into_iter().filter(|t| {
                synced(&t.object_id, &t.remote_object_id) && !seen.contains(&t.object_id)
            }),
        );
    }
    if parsed.shortcuts_incomplete() {
        let seen: HashSet<String> = ids_of(&parsed.shortcuts, |s| &s.ref_object_id);
        parsed.shortcuts.extend(
            store
                .list_shortcuts()?
                .into_iter()
                .filter(|s| !seen.contains(&s.ref_object_id)),
        );
    }
    if parsed.tags_incomplete() {
        let seen: HashSet<String> = ids_of(&parsed.tags, |t| &t.tag_id.0);
        parsed.tags.extend(
            store
                .list_tags()?
                .into_iter()
                .filter(|t| !seen.contains(&t.tag_id.0)),
        );
    }
    Ok(())
}

fn ids_of<T, K: Clone + Eq + std::hash::Hash>(items: &[T], key: impl Fn(&T) -> &K) -> HashSet<K> {
    items.iter().map(|item| key(item).clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_gone_codes_cover_missing_and_denied_only() {
        for code in [114, 160, 1003, 1008, 1020, 1023, 1028, 1033, 1049] {
            assert!(is_note_gone_code(code), "{code} must confirm the prune");
        }
        for code in [100, 101, 105, 119, 402, 1012, 1048, 1050, 1064, 9999] {
            assert!(!is_note_gone_code(code), "{code} must keep the local note");
        }
    }

    #[test]
    fn prune_confirmation_triggers_on_incomplete_listing_or_mass_delete() {
        assert!(!needs_prune_confirmation(false, 0, 10));
        assert!(needs_prune_confirmation(false, 1, 10));
        assert!(!needs_prune_confirmation(true, 49, 49));
        assert!(!needs_prune_confirmation(true, 50, 100));
        assert!(needs_prune_confirmation(true, 51, 100));
    }
}
