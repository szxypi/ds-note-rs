//! Pull-snapshot compound RPC, attachment hydration, and pruning helpers for [`crate::engine::SyncEngine`].

use crate::api::{CompoundCall, CompoundCallResult, SynoClient};
use crate::endpoints::NoteApi;
use crate::endpoints_models::{
    NoteListResp, NotebookListResp, TodoListResp, parse_note_value_with_user, parse_notebook_value,
    parse_shortcut_value, parse_smart_value, parse_tag_value, parse_todo_value,
};
use crate::engine::PullOutcome;
use ds_types::{
    BlobStore, Note, Notebook, ObjectId, ProtocolError, Shortcut, SmartNotebook, SynoErrorCode,
    Tag, Todo,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

const PAGE_LIMIT: usize = 500;
const MAX_PAGINATION_PAGES: usize = 200;
const MAX_CONCURRENT_NOTES: usize = 6;
const MAX_CONCURRENT_ATTACHMENTS: usize = 4;
const MAX_GLOBAL_ATTACHMENT_DOWNLOADS: usize = 32;

pub(crate) struct ParsedSnapshot {
    pub(crate) notebooks: Vec<Notebook>,
    pub(crate) notes: Vec<Note>,
    pub(crate) tags: Vec<Tag>,
    pub(crate) shortcuts: Vec<Shortcut>,
    pub(crate) smarts: Vec<SmartNotebook>,
    pub(crate) todos: Vec<Todo>,
    pub(crate) notebooks_total: usize,
    pub(crate) notes_total: usize,
    pub(crate) smart_notes_total: usize,
    pub(crate) todos_total: usize,
    pub(crate) notes_v2_seen: usize,
    pub(crate) notes_v3_seen: usize,
}

pub(crate) fn build_pull_compound_calls(client: &SynoClient) -> Vec<CompoundCall> {
    let mut calls = vec![
        CompoundCall {
            api: "SYNO.NoteStation.Notebook".into(),
            version: 2,
            method: "list".into(),
            params: BTreeMap::new(),
        },
        CompoundCall {
            api: "SYNO.NoteStation.Note".into(),
            version: 2,
            method: "list".into(),
            params: BTreeMap::new(),
        },
        CompoundCall {
            api: "SYNO.NoteStation.Tag".into(),
            version: 1,
            method: "list".into(),
            params: BTreeMap::new(),
        },
        CompoundCall {
            api: "SYNO.NoteStation.Shortcut".into(),
            version: 1,
            method: "list".into(),
            params: BTreeMap::new(),
        },
        CompoundCall {
            api: "SYNO.NoteStation.Todo".into(),
            version: client
                .endpoint_info("SYNO.NoteStation.Todo")
                .map_or(2, |i| i.max_version.min(2)),
            method: "list".into(),
            params: BTreeMap::from([
                ("filter".into(), serde_json::json!({ "parent_id": "*" })),
                ("raw_sort".into(), Value::Bool(true)),
                ("sort_by".into(), Value::String("parent_id".into())),
                ("sort_direction".into(), Value::String("asc".into())),
            ]),
        },
    ];
    if client
        .endpoint_info("SYNO.NoteStation.Smart")
        .is_none_or(|i| i.max_version >= 1)
    {
        calls.push(CompoundCall {
            api: "SYNO.NoteStation.Smart".into(),
            version: 1,
            method: "list".into(),
            params: BTreeMap::from([("field".into(), serde_json::json!({ "query": true }))]),
        });
    }
    if client
        .endpoint_info("SYNO.NoteStation.Note")
        .is_none_or(|i| i.max_version >= 3)
    {
        calls.push(CompoundCall {
            api: "SYNO.NoteStation.Note".into(),
            version: 3,
            method: "list".into(),
            params: BTreeMap::from([
                ("smart_id".into(), Value::String("*".into())),
                ("perm_from".into(), Value::String("smart".into())),
            ]),
        });
    }
    calls
}

pub(crate) fn validate_compound_results(
    results: &[CompoundCallResult],
) -> Result<Option<PullOutcome>, ProtocolError> {
    let mut saw_note_list = false;
    for r in results {
        if !r.success {
            let code = r.error.as_ref().map_or(100, |e| e.code);
            let syno_code = SynoErrorCode::from_code(code);
            if syno_code.requires_reauth() {
                return Ok(Some(PullOutcome::AuthRequired));
            }
            return Err(ProtocolError::Api {
                api: r.api.clone(),
                raw_code: code,
                code: syno_code,
                message: format!("compound sub-call {} {} failed ({code})", r.api, r.method),
            });
        }
        if r.api == "SYNO.NoteStation.Note" && r.method == "list" {
            saw_note_list = true;
        }
    }
    if !saw_note_list {
        return Err(ProtocolError::Transport(
            "compound pull response missing SYNO.NoteStation.Note list".to_owned(),
        ));
    }
    Ok(None)
}

pub(crate) fn parse_compound_snapshot(
    results: &[CompoundCallResult],
    current_username: Option<&str>,
) -> Result<ParsedSnapshot, ProtocolError> {
    let mut notebooks = Vec::new();
    let mut note_map: HashMap<String, Note> = HashMap::new();
    let mut note_order: Vec<String> = Vec::new();
    let mut tags = Vec::new();
    let mut shortcuts = Vec::new();
    let mut smarts = Vec::new();
    let mut todos = Vec::new();
    let mut notebooks_total = 0usize;
    let mut notes_total = 0usize;
    let mut smart_notes_total = 0usize;
    let mut todos_total = 0usize;
    let mut notes_v2_seen = 0usize;
    let mut notes_v3_seen = 0usize;

    for r in results {
        let Some(data) = r.data.as_ref() else {
            continue;
        };
        let total = data.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        match r.api.as_str() {
            "SYNO.NoteStation.Notebook" => {
                notebooks_total = notebooks_total.max(total);
                if let Some(arr) = data.get("notebooks").and_then(Value::as_array) {
                    notebooks.extend(arr.iter().map(parse_notebook_value));
                }
            }
            "SYNO.NoteStation.Note" => {
                if r.version >= 3 {
                    smart_notes_total = smart_notes_total.max(total);
                } else {
                    notes_total = notes_total.max(total);
                }
                if let Some(arr) = data.get("notes").and_then(Value::as_array) {
                    if r.version >= 3 {
                        notes_v3_seen += arr.len();
                    } else {
                        notes_v2_seen += arr.len();
                    }
                    for item in arr {
                        let note = parse_note_value_with_user(item, current_username);
                        let key = note.object_id.as_str().to_owned();
                        if let Some(existing) = note_map.get_mut(&key) {
                            existing.individual_joined |= note.individual_joined;
                            existing.individual_shared |= note.individual_shared;
                        } else {
                            note_order.push(key.clone());
                            note_map.insert(key, note);
                        }
                    }
                }
            }
            "SYNO.NoteStation.Tag" => {
                if let Some(arr) = data.get("tags").and_then(Value::as_array) {
                    tags.extend(arr.iter().map(parse_tag_value));
                }
            }
            "SYNO.NoteStation.Shortcut" => {
                if let Some(arr) = data.get("shortcuts").and_then(Value::as_array) {
                    shortcuts.extend(arr.iter().map(parse_shortcut_value));
                }
            }
            "SYNO.NoteStation.Smart" => {
                if let Some(arr) = data.get("smarts").and_then(Value::as_array) {
                    smarts.extend(arr.iter().map(parse_smart_value));
                }
            }
            "SYNO.NoteStation.Todo" => {
                todos_total = todos_total.max(total);
                if let Some(arr) = data.get("todos").and_then(Value::as_array) {
                    todos.extend(arr.iter().map(parse_todo_value));
                }
            }
            _ => {}
        }
    }

    let notes = note_order
        .into_iter()
        .filter_map(|k| note_map.remove(&k))
        .collect();
    Ok(ParsedSnapshot {
        notebooks,
        notes,
        tags,
        shortcuts,
        smarts,
        todos,
        notebooks_total,
        notes_total,
        smart_notes_total,
        todos_total,
        notes_v2_seen,
        notes_v3_seen,
    })
}

pub(crate) async fn fetch_remaining_pages(
    client: &SynoClient,
    parsed: &mut ParsedSnapshot,
    current_username: Option<&str>,
) -> Result<(), ProtocolError> {
    let (extra_notebooks, extra_v2_notes, extra_v3_notes, extra_todos) = tokio::try_join!(
        paginate_notebooks_stream(client, &parsed.notebooks, parsed.notebooks_total),
        paginate_notes_stream(
            client,
            2,
            parsed.notes_v2_seen,
            parsed.notes_total,
            current_username,
        ),
        paginate_notes_stream(
            client,
            3,
            parsed.notes_v3_seen,
            parsed.smart_notes_total,
            current_username,
        ),
        paginate_todos_stream(client, &parsed.todos, parsed.todos_total),
    )?;

    parsed.notebooks.extend(extra_notebooks);
    if !extra_v2_notes.is_empty() || !extra_v3_notes.is_empty() {
        let mut index_by_id: HashMap<String, usize> = parsed
            .notes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.object_id.as_str().to_owned(), i))
            .collect();
        for note in extra_v2_notes.into_iter().chain(extra_v3_notes) {
            let key = note.object_id.as_str().to_owned();
            if let Some(&idx) = index_by_id.get(&key) {
                parsed.notes[idx].individual_joined |= note.individual_joined;
                parsed.notes[idx].individual_shared |= note.individual_shared;
            } else {
                index_by_id.insert(key, parsed.notes.len());
                parsed.notes.push(note);
            }
        }
    }
    parsed.todos.extend(extra_todos);
    Ok(())
}

async fn paginate_notebooks_stream(
    client: &SynoClient,
    existing: &[Notebook],
    total: usize,
) -> Result<Vec<Notebook>, ProtocolError> {
    if existing.len() >= total {
        return Ok(Vec::new());
    }
    let mut seen: HashSet<String> = existing
        .iter()
        .map(|n| n.object_id.as_str().to_owned())
        .collect();
    let mut added_notebooks = Vec::new();
    let mut offset = existing.len();
    let mut pages = 0usize;
    while offset < total {
        if pages >= MAX_PAGINATION_PAGES {
            tracing::warn!(
                pages,
                total,
                "notebook pagination page limit reached; stopping"
            );
            break;
        }
        pages += 1;
        let p = BTreeMap::from([
            ("offset".into(), Value::from(offset)),
            ("limit".into(), Value::from(PAGE_LIMIT)),
        ]);
        let resp: NotebookListResp = client
            .call_entry("SYNO.NoteStation.Notebook", 2, "list", &p)
            .await?;
        let page_len = resp.notebooks.len();
        let mut added = 0usize;
        for v in &resp.notebooks {
            let nb = parse_notebook_value(v);
            if seen.insert(nb.object_id.as_str().to_owned()) {
                added_notebooks.push(nb);
                added += 1;
            }
        }
        if page_len == 0 || added == 0 {
            break;
        }
        offset += page_len;
    }
    Ok(added_notebooks)
}

async fn paginate_notes_stream(
    client: &SynoClient,
    version: u32,
    initial_offset: usize,
    total: usize,
    current_username: Option<&str>,
) -> Result<Vec<Note>, ProtocolError> {
    if initial_offset >= total {
        return Ok(Vec::new());
    }
    let mut collected: Vec<Note> = Vec::new();
    let mut local_index: HashMap<String, usize> = HashMap::new();
    let mut page_seen = HashSet::new();
    let mut offset = initial_offset;
    let mut pages = 0usize;
    while offset < total {
        if pages >= MAX_PAGINATION_PAGES {
            tracing::warn!(
                version,
                pages,
                total,
                "note pagination page limit reached; stopping"
            );
            break;
        }
        pages += 1;
        let mut p = BTreeMap::from([
            ("offset".into(), Value::from(offset)),
            ("limit".into(), Value::from(PAGE_LIMIT)),
        ]);
        if version >= 3 {
            p.insert("smart_id".into(), Value::String("*".into()));
            p.insert("perm_from".into(), Value::String("smart".into()));
        }
        let resp: NoteListResp = client
            .call_entry("SYNO.NoteStation.Note", version, "list", &p)
            .await?;
        let page_len = resp.notes.len();
        let mut new_in_stream = 0usize;
        for v in &resp.notes {
            let note = parse_note_value_with_user(v, current_username);
            let key = note.object_id.as_str().to_owned();
            if page_seen.insert(key.clone()) {
                new_in_stream += 1;
            }
            if let Some(&idx) = local_index.get(&key) {
                collected[idx].individual_joined |= note.individual_joined;
                collected[idx].individual_shared |= note.individual_shared;
            } else {
                local_index.insert(key, collected.len());
                collected.push(note);
            }
        }
        if page_len == 0 || new_in_stream == 0 {
            break;
        }
        offset += page_len;
    }
    Ok(collected)
}

async fn paginate_todos_stream(
    client: &SynoClient,
    existing: &[Todo],
    total: usize,
) -> Result<Vec<Todo>, ProtocolError> {
    if existing.len() >= total {
        return Ok(Vec::new());
    }
    let ver = client
        .endpoint_info("SYNO.NoteStation.Todo")
        .map_or(2, |i| i.max_version.min(2));
    let mut seen: HashSet<String> = existing
        .iter()
        .map(|t| t.object_id.as_str().to_owned())
        .collect();
    let mut added_todos = Vec::new();
    let mut offset = existing.len();
    let mut pages = 0usize;
    while offset < total {
        if pages >= MAX_PAGINATION_PAGES {
            tracing::warn!(pages, total, "todo pagination page limit reached; stopping");
            break;
        }
        pages += 1;
        let p = BTreeMap::from([
            ("filter".into(), serde_json::json!({ "parent_id": "*" })),
            ("raw_sort".into(), Value::Bool(true)),
            ("sort_by".into(), Value::String("parent_id".into())),
            ("sort_direction".into(), Value::String("asc".into())),
            ("offset".into(), Value::from(offset)),
            ("limit".into(), Value::from(PAGE_LIMIT)),
        ]);
        let resp: TodoListResp = client
            .call_entry("SYNO.NoteStation.Todo", ver, "list", &p)
            .await?;
        let page_len = resp.todos.len();
        let mut added = 0usize;
        for v in &resp.todos {
            let td = parse_todo_value(v);
            if seen.insert(td.object_id.as_str().to_owned()) {
                added_todos.push(td);
                added += 1;
            }
        }
        if page_len == 0 || added == 0 {
            break;
        }
        offset += page_len;
    }
    Ok(added_todos)
}

#[derive(Clone)]
pub(crate) struct NoteFetchTarget {
    pub(crate) index: usize,
    pub(crate) object_id: String,
    pub(crate) individual_joined: bool,
    pub(crate) individual_shared: bool,
}

pub(crate) struct DownloadedAttachment {
    key: String,
    bytes: Option<Vec<u8>>,
    extracted_text: Option<String>,
}

pub(crate) struct FetchedNoteData {
    index: usize,
    note: Note,
    thumb_bytes: Option<Vec<u8>>,
    attachments: Vec<DownloadedAttachment>,
}

struct FetchedNoteMeta {
    index: usize,
    note: Note,
}

enum BlobFetchTask {
    Thumb,
    Attachment {
        key: String,
        file_id: String,
        download_bytes: bool,
        fetch_text: bool,
    },
}

enum BlobFetchResult {
    Thumb(Option<Vec<u8>>),
    Attachment(DownloadedAttachment),
}

pub(crate) fn diff_snapshot_notes(
    remote_notes: &[Note],
    local_sync_meta: &HashMap<ObjectId, (String, Option<String>)>,
) -> (Vec<NoteFetchTarget>, Vec<ObjectId>) {
    let mut remote_ids = HashSet::with_capacity(remote_notes.len());
    let mut to_fetch = Vec::new();
    for (index, summary) in remote_notes.iter().enumerate() {
        remote_ids.insert(&summary.object_id);
        let needs_fetch = match local_sync_meta.get(&summary.object_id) {
            Some((local_ver, local_thumb)) => {
                *local_ver != summary.ver || *local_thumb != summary.thumb
            }
            None => true,
        };
        if needs_fetch {
            to_fetch.push(NoteFetchTarget {
                index,
                object_id: summary.object_id.as_str().to_owned(),
                individual_joined: summary.individual_joined,
                individual_shared: summary.individual_shared,
            });
        }
    }

    let mut pruned = Vec::new();
    for local_id in local_sync_meta.keys() {
        if !local_id.is_local() && !remote_ids.contains(local_id) {
            pruned.push(local_id.clone());
        }
    }
    pruned.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    (to_fetch, pruned)
}

pub(crate) async fn fetch_and_materialize_notes<B: BlobStore>(
    client: &SynoClient,
    blobs: &B,
    targets: Vec<NoteFetchTarget>,
    supports_att_text: bool,
    mut on_progress: impl FnMut() -> Result<(), ProtocolError>,
) -> Result<Vec<Note>, ProtocolError> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }

    // 1. Fast path: batch note bodies through SYNO.Entry.Request compound `get` calls.
    let mut targets = targets;
    for (seq, t) in targets.iter_mut().enumerate() {
        t.index = seq;
    }
    let mut prefetched_map = prefetch_notes_via_compound(client, &targets).await?;

    // Every target flows through the same metadata -> blob task -> materialize pipeline in original
    // index order; pending holds only completed items that are not yet flushed.
    let total_targets = targets.len();

    enum PendingMaterialize {
        Ready(Note),
        WithBlobs(FetchedNoteData),
    }

    let global_att_sem = Arc::new(Semaphore::new(MAX_GLOBAL_ATTACHMENT_DOWNLOADS));
    let mut meta_set: JoinSet<Result<FetchedNoteMeta, ProtocolError>> = JoinSet::new();
    let mut blob_set: JoinSet<Result<FetchedNoteData, ProtocolError>> = JoinSet::new();
    let mut pending: BTreeMap<usize, PendingMaterialize> = BTreeMap::new();
    let mut next_to_flush = 0usize;
    let mut materialized: Vec<Note> = Vec::with_capacity(total_targets);
    let mut iter = targets
        .into_iter()
        .map(|t| {
            let pre = prefetched_map.remove(&t.index);
            (t, pre)
        });
    let mut in_flight = 0usize;
    let max_window = 64usize;

    let mut flush_ready = |pending: &mut BTreeMap<usize, PendingMaterialize>,
                           next_to_flush: &mut usize,
                           materialized: &mut Vec<Note>|
     -> Result<(), ProtocolError> {
        let mut flushed = false;
        while let Some(item) = pending.remove(next_to_flush) {
            let note = match item {
                PendingMaterialize::Ready(n) => n,
                PendingMaterialize::WithBlobs(payload) => materialize_single_note(blobs, payload)?,
            };
            materialized.push(note);
            *next_to_flush += 1;
            flushed = true;
        }
        if flushed {
            on_progress()?;
        }
        Ok(())
    };

    fill_note_fetch_window(
        &mut iter,
        client,
        &mut meta_set,
        &mut in_flight,
        pending.len(),
        max_window,
    );

    while next_to_flush < total_targets {
        if meta_set.is_empty() && blob_set.is_empty() {
            flush_ready(&mut pending, &mut next_to_flush, &mut materialized)?;
            if next_to_flush >= total_targets {
                break;
            }
            // Remaining pending entries will unblock once in-flight fetches complete; if nothing
            // is in flight and iter is exhausted, remaining must already be in pending.
            fill_note_fetch_window(
                &mut iter,
                client,
                &mut meta_set,
                &mut in_flight,
                pending.len(),
                max_window,
            );
            if meta_set.is_empty() && blob_set.is_empty() {
                break;
            }
        }
        tokio::select! {
            Some(res) = meta_set.join_next(), if !meta_set.is_empty() => {
                let meta = match res {
                    Ok(Ok(m)) => m,
                    Ok(Err(err)) => {
                        meta_set.abort_all();
                        blob_set.abort_all();
                        return Err(err);
                    }
                    Err(join_err) => {
                        meta_set.abort_all();
                        blob_set.abort_all();
                        return Err(ProtocolError::Transport(format!("note fetch task failed: {join_err}")));
                    }
                };
                let (mut note, download_tasks) = prepare_blob_tasks(blobs, meta.note, supports_att_text);
                if download_tasks.is_empty() {
                    in_flight = in_flight.saturating_sub(1);
                    note.attachments.values_mut().for_each(|att| {
                        if att.path.is_empty() && blobs.get_attachment(&att.file_id).is_ok() {
                            att.path = format!("blobs/attachments/{}.bin", att.file_id.as_str());
                            att.progress = 100;
                        }
                    });
                    pending.insert(meta.index, PendingMaterialize::Ready(note));
                } else {
                    blob_set.spawn(fetch_note_blobs(
                        client.clone(),
                        meta.index,
                        note,
                        download_tasks,
                        global_att_sem.clone(),
                    ));
                }
                flush_ready(&mut pending, &mut next_to_flush, &mut materialized)?;
            }
            Some(res) = blob_set.join_next(), if !blob_set.is_empty() => {
                in_flight = in_flight.saturating_sub(1);
                let payload = match res {
                    Ok(Ok(p)) => p,
                    Ok(Err(err)) => {
                        meta_set.abort_all();
                        blob_set.abort_all();
                        return Err(err);
                    }
                    Err(join_err) => {
                        meta_set.abort_all();
                        blob_set.abort_all();
                        return Err(ProtocolError::Transport(format!("blob fetch task failed: {join_err}")));
                    }
                };
                pending.insert(payload.index, PendingMaterialize::WithBlobs(payload));
                flush_ready(&mut pending, &mut next_to_flush, &mut materialized)?;
            }
        }

        fill_note_fetch_window(
            &mut iter,
            client,
            &mut meta_set,
            &mut in_flight,
            pending.len(),
            max_window,
        );
    }

    flush_ready(&mut pending, &mut next_to_flush, &mut materialized)?;
    Ok(materialized)
}

fn fill_note_fetch_window(
    iter: &mut impl Iterator<Item = (NoteFetchTarget, Option<Note>)>,
    client: &SynoClient,
    meta_set: &mut JoinSet<Result<FetchedNoteMeta, ProtocolError>>,
    in_flight: &mut usize,
    pending_len: usize,
    max_window: usize,
) {
    while *in_flight < MAX_CONCURRENT_NOTES && pending_len < max_window {
        let Some((target, pre_note)) = iter.next() else {
            break;
        };
        *in_flight += 1;
        meta_set.spawn(fetch_single_note_meta(client.clone(), target, pre_note));
    }
}

const PULL_GET_CHUNK: usize = 64;
const PULL_GET_PARALLEL_BATCHES: usize = 16;

/// Fetches note bodies in compound `SYNO.Entry.Request` batches. Returns a map of fetched notes
/// keyed by `target.index`; entries not in the map are fetched individually by the caller.
/// `AuthRequired` aborts immediately; stops prefetching further chunks once compound is unsupported.
async fn prefetch_notes_via_compound(
    client: &SynoClient,
    targets: &[NoteFetchTarget],
) -> Result<HashMap<usize, Note>, ProtocolError> {
    let mut prefetched: HashMap<usize, Note> = HashMap::with_capacity(targets.len());

    // Stream chunks with bounded concurrency so fast batches immediately pull the next chunk
    // instead of stalling on the slowest batch in a wave.
    use futures_util::StreamExt as _;
    let futures_stream = futures_util::stream::iter(targets.chunks(PULL_GET_CHUNK).map(|chunk| {
        let client = client.clone();
        async move { fetch_one_compound_chunk(&client, chunk).await }
    }))
    .buffer_unordered(PULL_GET_PARALLEL_BATCHES);
    futures_util::pin_mut!(futures_stream);
    while let Some(res) = futures_stream.next().await {
        match res? {
            Some(entries) => {
                for (idx, note) in entries {
                    prefetched.insert(idx, note);
                }
            }
            None => break,
        }
    }

    Ok(prefetched)
}

async fn fetch_one_compound_chunk(
    client: &SynoClient,
    chunk: &[NoteFetchTarget],
) -> Result<Option<Vec<(usize, Note)>>, ProtocolError> {
    let calls: Vec<CompoundCall> = chunk
        .iter()
        .map(|t| CompoundCall {
            api: "SYNO.NoteStation.Note".into(),
            version: 2,
            method: "get".into(),
            params: BTreeMap::from([("object_id".into(), Value::String(t.object_id.clone()))]),
        })
        .collect();

    let results = client.call_compound_optional(&calls, true, false).await;
    let results = match results {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(None),
        Err(err) if err.requires_reauth() => return Err(err),
        Err(err)
            if matches!(
                err,
                ProtocolError::UntrustedCertificate { .. }
                    | ProtocolError::CertificatePinMismatch { .. }
            ) =>
        {
            return Err(err);
        }
        Err(_) => return Ok(None),
    };

    if results.len() != chunk.len()
        || results.iter().zip(chunk.iter()).any(|(r, t)| {
            r.method != "get" || r.api != "SYNO.NoteStation.Note" || {
                // If server returned a different object_id than requested, reject batch match.
                r.data
                    .as_ref()
                    .and_then(|d| d.get("object_id"))
                    .and_then(Value::as_str)
                    .is_some_and(|actual| actual != t.object_id)
            }
        })
    {
        return Ok(None);
    }

    let mut fetched = Vec::with_capacity(chunk.len());
    for (t, r) in chunk.iter().zip(results) {
        if r.success {
            if let Some(data) = r.data
                && data.get("object_id").and_then(Value::as_str) == Some(t.object_id.as_str())
            {
                let username = client.username();
                let mut note = parse_note_value_with_user(&data, username.as_deref());
                note.individual_joined |= t.individual_joined;
                note.individual_shared |= t.individual_shared;
                fetched.push((t.index, note));
            }
        } else {
            let code = r.error.as_ref().map_or(100, |e| e.code);
            let syno_code = SynoErrorCode::from_code(code);
            if syno_code.requires_reauth() {
                return Err(ProtocolError::Api {
                    api: r.api.clone(),
                    raw_code: code,
                    code: syno_code,
                    message: format!("compound Note.get {} failed ({code})", t.object_id),
                });
            }
        }
    }
    Ok(Some(fetched))
}

async fn fetch_single_note_meta(
    client: SynoClient,
    target: NoteFetchTarget,
    prefetched: Option<Note>,
) -> Result<FetchedNoteMeta, ProtocolError> {
    let mut full_note = match prefetched {
        Some(note) => note,
        None => NoteApi.get(&client, &target.object_id).await?,
    };
    if full_note.object_id.as_str().is_empty() {
        full_note.object_id = ObjectId::from(target.object_id.as_str());
    }
    full_note.individual_joined |= target.individual_joined;
    full_note.individual_shared |= target.individual_shared;
    Ok(FetchedNoteMeta {
        index: target.index,
        note: full_note,
    })
}

fn prepare_blob_tasks<B: BlobStore>(
    blobs: &B,
    mut note: Note,
    supports_att_text: bool,
) -> (Note, Vec<BlobFetchTask>) {
    let mut download_tasks =
        Vec::with_capacity(note.attachments.len() + usize::from(note.thumb.is_some()));
    if note.thumb.is_some() {
        download_tasks.push(BlobFetchTask::Thumb);
    }
    let att_base_text = supports_att_text && !note.encrypt;
    for (key, att) in &mut note.attachments {
        let mut download_bytes = true;
        if !note.encrypt
            && !att.md5.is_empty()
            && let Ok(existing) = blobs.get_attachment(&att.file_id)
            && ds_core::md5::md5_hex(&existing).eq_ignore_ascii_case(&att.md5)
        {
            download_bytes = false;
            if att.path.is_empty() {
                att.path = format!("blobs/attachments/{}.bin", att.file_id.as_str());
            }
            att.progress = 100;
        }
        let fetch_text = att_base_text && !is_binary_non_text_filename(&att.filename);
        if download_bytes || fetch_text {
            download_tasks.push(BlobFetchTask::Attachment {
                key: key.clone(),
                file_id: att.file_id.as_str().to_owned(),
                download_bytes,
                fetch_text,
            });
        }
    }
    (note, download_tasks)
}

async fn fetch_note_blobs(
    client: SynoClient,
    index: usize,
    full_note: Note,
    download_tasks: Vec<BlobFetchTask>,
    global_sem: Arc<Semaphore>,
) -> Result<FetchedNoteData, ProtocolError> {
    let note_id = full_note.object_id.as_str().to_owned();
    let mut join_set = JoinSet::new();
    let mut iter = download_tasks.into_iter();
    for _ in 0..MAX_CONCURRENT_ATTACHMENTS {
        if let Some(task) = iter.next() {
            join_set.spawn(run_blob_fetch_task(
                client.clone(),
                note_id.clone(),
                task,
                global_sem.clone(),
            ));
        } else {
            break;
        }
    }
    let mut thumb_bytes = None;
    let mut attachments = Vec::with_capacity(full_note.attachments.len());
    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(item)) => {
                match item {
                    BlobFetchResult::Thumb(bytes) => thumb_bytes = bytes,
                    BlobFetchResult::Attachment(att) => attachments.push(att),
                }
                if let Some(next) = iter.next() {
                    join_set.spawn(run_blob_fetch_task(
                        client.clone(),
                        note_id.clone(),
                        next,
                        global_sem.clone(),
                    ));
                }
            }
            Ok(Err(err)) => {
                join_set.abort_all();
                return Err(err);
            }
            Err(join_err) => {
                join_set.abort_all();
                return Err(ProtocolError::Transport(format!(
                    "blob fetch task failed: {join_err}"
                )));
            }
        }
    }
    attachments.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(FetchedNoteData {
        index,
        note: full_note,
        thumb_bytes,
        attachments,
    })
}

async fn run_blob_fetch_task(
    client: SynoClient,
    note_id: String,
    task: BlobFetchTask,
    global_sem: Arc<Semaphore>,
) -> Result<BlobFetchResult, ProtocolError> {
    let _permit = global_sem
        .acquire_owned()
        .await
        .map_err(|_| ProtocolError::Transport("attachment semaphore closed".into()))?;
    match task {
        BlobFetchTask::Thumb => match NoteApi.download(&client, &note_id, "thumb").await {
            Ok(bytes) => Ok(BlobFetchResult::Thumb(Some(bytes))),
            Err(err)
                if err.requires_reauth()
                    || err.is_network_error()
                    || matches!(
                        err,
                        ProtocolError::UntrustedCertificate { .. }
                            | ProtocolError::CertificatePinMismatch { .. }
                    ) =>
            {
                Err(err)
            }
            Err(_) => Ok(BlobFetchResult::Thumb(None)),
        },
        BlobFetchTask::Attachment {
            key,
            file_id,
            download_bytes,
            fetch_text,
        } => {
            let bytes = if download_bytes {
                match NoteApi.download(&client, &note_id, &file_id).await {
                    Ok(bytes) => Some(bytes),
                    Err(err)
                        if err.requires_reauth()
                            || err.is_network_error()
                            || matches!(
                                err,
                                ProtocolError::UntrustedCertificate { .. }
                                    | ProtocolError::CertificatePinMismatch { .. }
                            ) =>
                    {
                        return Err(err);
                    }
                    Err(err) => {
                        tracing::warn!(note = %note_id, file = %file_id, %err, "attachment download skipped");
                        None
                    }
                }
            } else {
                None
            };
            let extracted_text = if fetch_text {
                match NoteApi
                    .get_attachment_text(&client, &note_id, &file_id)
                    .await
                {
                    Ok(text_val)
                        if text_val.get("status").and_then(Value::as_str) == Some("ready") =>
                    {
                        text_val
                            .get("text")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    }
                    Ok(_) => None,
                    Err(err)
                        if err.requires_reauth()
                            || matches!(
                                err,
                                ProtocolError::UntrustedCertificate { .. }
                                    | ProtocolError::CertificatePinMismatch { .. }
                            ) =>
                    {
                        return Err(err);
                    }
                    Err(_) => None,
                }
            } else {
                None
            };
            Ok(BlobFetchResult::Attachment(DownloadedAttachment {
                key,
                bytes,
                extracted_text,
            }))
        }
    }
}

fn materialize_single_note<B: BlobStore>(
    blobs: &B,
    mut payload: FetchedNoteData,
) -> Result<Note, ProtocolError> {
    if let Some(thumb_bytes) = payload.thumb_bytes {
        let path = blobs
            .put_thumb(&payload.note.object_id, &thumb_bytes)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        payload.note.thumb_path = Some(path);
    } else if payload.note.thumb.is_some()
        && let Ok(existing) = blobs.get_thumb(&payload.note.object_id)
        && let Ok(path) = blobs.put_thumb(&payload.note.object_id, &existing)
    {
        payload.note.thumb_path = Some(path);
    }

    for att_res in payload.attachments {
        if let Some(bytes) = att_res.bytes {
            let keep_existing_decrypted = payload.note.encrypt
                && ds_core::crypto::is_encrypted_attachment_blob(&bytes)
                && blobs
                    .get_attachment(&payload.note.attachments[&att_res.key].file_id)
                    .ok()
                    .is_some_and(|existing| {
                        let expected_sz = payload.note.attachments[&att_res.key].size;
                        let is_local_salted = ds_core::crypto::is_saltv2_ciphertext(&bytes)
                            && !ds_core::crypto::is_saltv2_ciphertext(&existing)
                            && ds_core::crypto::is_encrypted_attachment_blob(&existing);
                        let is_local_plain =
                            !ds_core::crypto::is_encrypted_attachment_blob(&existing)
                                && (expected_sz == 0 || existing.len() as u64 == expected_sz);
                        is_local_salted || is_local_plain
                    });
            if keep_existing_decrypted {
                if let Some(att) = payload.note.attachments.get_mut(&att_res.key) {
                    if att.path.is_empty() {
                        att.path = format!("blobs/attachments/{}.bin", att.file_id.as_str());
                    }
                    att.progress = 100;
                }
            } else {
                let path = blobs
                    .put_attachment(&payload.note.attachments[&att_res.key].file_id, &bytes)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                if let Some(att) = payload.note.attachments.get_mut(&att_res.key) {
                    att.path = path;
                    att.progress = 100;
                }
            }
        }
        if let Some(text) = att_res.extracted_text
            && let Some(att) = payload.note.attachments.get_mut(&att_res.key)
        {
            let mut extra_obj = att
                .extra
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Map<String, Value>>(s).ok())
                .unwrap_or_default();
            extra_obj.insert("text".into(), Value::String(text));
            att.extra = Some(Value::Object(extra_obj).to_string());
        }
    }
    Ok(payload.note)
}

fn is_binary_non_text_filename(filename: &str) -> bool {
    let Some((_, ext)) = filename.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "ico"
            | "tif"
            | "tiff"
            | "heic"
            | "avif"
            | "mp3"
            | "wav"
            | "ogg"
            | "flac"
            | "aac"
            | "m4a"
            | "mp4"
            | "mkv"
            | "avi"
            | "mov"
            | "webm"
            | "wmv"
            | "m4v"
            | "zip"
            | "rar"
            | "7z"
            | "tar"
            | "gz"
            | "bz2"
            | "xz"
            | "nsx"
            | "exe"
            | "dll"
            | "so"
            | "dylib"
            | "bin"
            | "iso"
            | "dmg"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "eot"
    )
}
