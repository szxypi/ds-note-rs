//! Pull-snapshot compound RPC, attachment hydration, and pruning helpers for [`crate::engine::SyncEngine`].

use crate::api::{CompoundCall, CompoundCallResult, SynoClient};
use crate::endpoints::NoteApi;
use crate::endpoints_models::{
    NoteListResp, NotebookListResp, TodoListResp, parse_note_value_with_user, parse_notebook_value,
    parse_shortcut_value, parse_smart_value, parse_tag_value, parse_todo_value,
};
use crate::engine::PullOutcome;
use crate::engine_pull_guard::{NOTE_GET_CHUNK, note_get_calls, note_get_results_match};
use crate::retry::{TransportFault, retry_idempotent};
use ds_types::{
    BlobStore, Note, Notebook, ObjectId, ProtocolError, Shortcut, SmartNotebook, SynoErrorCode,
    Tag, Todo,
};
use futures_util::StreamExt as _;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

const PAGE_LIMIT: usize = 500;
const MAX_PAGINATION_PAGES: usize = 200;
const PARALLEL_NOTE_PAGES: usize = 4;
/// Notes prefetched together; bounds how many note bodies stay in memory.
const FETCH_WINDOW: usize = 1024;
const MAX_CONCURRENT_NOTES: usize = 6;
/// Notes one pull may skip because `Note.get` keeps answering HTTP 500.
const MAX_SERVER_ERROR_NOTES: usize = 8;
const MAX_CONCURRENT_ATTACHMENTS: usize = 4;
const MAX_GLOBAL_ATTACHMENT_DOWNLOADS: usize = 32;

/// Listing progress of one server collection.
#[derive(Default)]
struct Listing {
    /// The pull asked the server for this collection.
    requested: bool,
    /// The compound response contains an entry for this collection.
    answered: bool,
    /// The entry carried the expected JSON array.
    has_array: bool,
    /// Highest `total` reported by the server.
    total: usize,
    /// Rows received on the first page; the next page starts at this offset.
    first_page_len: usize,
    /// Distinct IDs received so far; tracked for notes and to-dos only.
    ids: HashSet<String>,
}

impl Listing {
    fn begin_entry(&mut self, total: usize) {
        self.answered = true;
        self.total = self.total.max(total);
    }

    fn accept_array(&mut self, len: usize) {
        self.has_array = true;
        self.first_page_len += len;
    }

    fn covers_total(&self) -> bool {
        self.has_array && self.ids.len() >= self.total
    }
}

pub(crate) struct ParsedSnapshot {
    pub(crate) notebooks: Vec<Notebook>,
    pub(crate) notes: Vec<Note>,
    pub(crate) tags: Vec<Tag>,
    pub(crate) shortcuts: Vec<Shortcut>,
    pub(crate) smarts: Vec<SmartNotebook>,
    pub(crate) todos: Vec<Todo>,
    notebooks_listing: Listing,
    notes_v2: Listing,
    notes_v3: Listing,
    tags_listing: Listing,
    shortcuts_listing: Listing,
    smarts_listing: Listing,
    todos_listing: Listing,
    /// Set once the server proved that this snapshot omits existing objects.
    distrusted: bool,
}

impl ParsedSnapshot {
    /// Marks every non-note collection as incomplete, so its unlisted local rows are kept.
    pub(crate) fn distrust_collections(&mut self) {
        self.distrusted = true;
    }

    /// Returns `true` when both note listings returned every row the server announced.
    ///
    /// A response without any v3 entry comes from a server that does not run the shared-note
    /// listing, so only the v2 listing counts there.
    pub(crate) fn notes_complete(&self) -> bool {
        self.notes_v2.covers_total() && (!self.notes_v3.answered || self.notes_v3.covers_total())
    }

    /// A short listing does not count as incomplete: DSM can report a `total` above the number of
    /// notebooks it lists, and a wrongly pruned notebook row returns with the next pull.
    pub(crate) fn notebooks_incomplete(&self) -> bool {
        self.distrusted || (self.notebooks_listing.requested && !self.notebooks_listing.has_array)
    }

    pub(crate) fn todos_incomplete(&self) -> bool {
        self.distrusted || (self.todos_listing.requested && !self.todos_listing.covers_total())
    }

    pub(crate) fn tags_incomplete(&self) -> bool {
        self.distrusted || (self.tags_listing.requested && !self.tags_listing.has_array)
    }

    pub(crate) fn shortcuts_incomplete(&self) -> bool {
        self.distrusted || (self.shortcuts_listing.requested && !self.shortcuts_listing.has_array)
    }

    pub(crate) fn smarts_incomplete(&self) -> bool {
        self.distrusted || (self.smarts_listing.requested && !self.smarts_listing.has_array)
    }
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
    calls: &[CompoundCall],
    results: &[CompoundCallResult],
    current_username: Option<&str>,
) -> ParsedSnapshot {
    let listing = |api: &str| Listing {
        requested: calls.iter().any(|c| c.api == api),
        ..Listing::default()
    };
    let mut parsed = ParsedSnapshot {
        notebooks: Vec::new(),
        notes: Vec::new(),
        tags: Vec::new(),
        shortcuts: Vec::new(),
        smarts: Vec::new(),
        todos: Vec::new(),
        notebooks_listing: listing("SYNO.NoteStation.Notebook"),
        notes_v2: listing("SYNO.NoteStation.Note"),
        notes_v3: listing("SYNO.NoteStation.Note"),
        tags_listing: listing("SYNO.NoteStation.Tag"),
        shortcuts_listing: listing("SYNO.NoteStation.Shortcut"),
        smarts_listing: listing("SYNO.NoteStation.Smart"),
        todos_listing: listing("SYNO.NoteStation.Todo"),
        distrusted: false,
    };
    let mut note_index: HashMap<String, usize> = HashMap::new();

    for r in results {
        let data = r.data.as_ref();
        let total = data
            .and_then(|d| d.get("total"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let array = |key: &str| data.and_then(|d| d.get(key)).and_then(Value::as_array);
        match r.api.as_str() {
            "SYNO.NoteStation.Notebook" => {
                parsed.notebooks_listing.begin_entry(total);
                if let Some(arr) = array("notebooks") {
                    parsed.notebooks_listing.accept_array(arr.len());
                    parsed
                        .notebooks
                        .extend(arr.iter().map(parse_notebook_value));
                }
            }
            "SYNO.NoteStation.Note" => {
                let listing = if r.version >= 3 {
                    &mut parsed.notes_v3
                } else {
                    &mut parsed.notes_v2
                };
                listing.begin_entry(total);
                if let Some(arr) = array("notes") {
                    listing.accept_array(arr.len());
                    for item in arr {
                        let note = parse_note_value_with_user(item, current_username);
                        listing.ids.insert(note.object_id.as_str().to_owned());
                        merge_listed_note(&mut parsed.notes, &mut note_index, note);
                    }
                }
            }
            "SYNO.NoteStation.Tag" => {
                parsed.tags_listing.begin_entry(total);
                if let Some(arr) = array("tags") {
                    parsed.tags_listing.accept_array(arr.len());
                    parsed.tags.extend(arr.iter().map(parse_tag_value));
                }
            }
            "SYNO.NoteStation.Shortcut" => {
                parsed.shortcuts_listing.begin_entry(total);
                if let Some(arr) = array("shortcuts") {
                    parsed.shortcuts_listing.accept_array(arr.len());
                    parsed
                        .shortcuts
                        .extend(arr.iter().map(parse_shortcut_value));
                }
            }
            "SYNO.NoteStation.Smart" => {
                parsed.smarts_listing.begin_entry(total);
                if let Some(arr) = array("smarts") {
                    parsed.smarts_listing.accept_array(arr.len());
                    parsed.smarts.extend(arr.iter().map(parse_smart_value));
                }
            }
            "SYNO.NoteStation.Todo" => {
                parsed.todos_listing.begin_entry(total);
                if let Some(arr) = array("todos") {
                    parsed.todos_listing.accept_array(arr.len());
                    for todo in arr.iter().map(parse_todo_value) {
                        parsed
                            .todos_listing
                            .ids
                            .insert(todo.object_id.as_str().to_owned());
                        parsed.todos.push(todo);
                    }
                }
            }
            _ => {}
        }
    }
    parsed
}

/// Appends `note`, or merges its sharing flags into the entry already listed under the same ID.
fn merge_listed_note(notes: &mut Vec<Note>, index: &mut HashMap<String, usize>, note: Note) {
    if let Some(&idx) = index.get(note.object_id.as_str()) {
        notes[idx].individual_joined |= note.individual_joined;
        notes[idx].individual_shared |= note.individual_shared;
    } else {
        index.insert(note.object_id.as_str().to_owned(), notes.len());
        notes.push(note);
    }
}

pub(crate) async fn fetch_remaining_pages(
    client: &SynoClient,
    parsed: &mut ParsedSnapshot,
    current_username: Option<&str>,
) -> Result<(), ProtocolError> {
    let (extra_notebooks, extra_v2_notes, extra_v3_notes, extra_todos) = tokio::try_join!(
        paginate_notebooks_stream(client, &parsed.notebooks, parsed.notebooks_listing.total),
        paginate_notes_stream(client, 2, &parsed.notes_v2, current_username),
        paginate_notes_stream(client, 3, &parsed.notes_v3, current_username),
        paginate_todos_stream(client, &parsed.todos, parsed.todos_listing.total),
    )?;

    parsed.notebooks.extend(extra_notebooks);
    if !extra_v2_notes.is_empty() || !extra_v3_notes.is_empty() {
        let mut index_by_id: HashMap<String, usize> = parsed
            .notes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.object_id.as_str().to_owned(), i))
            .collect();
        for (listing, extra) in [
            (&mut parsed.notes_v2, extra_v2_notes),
            (&mut parsed.notes_v3, extra_v3_notes),
        ] {
            for note in extra {
                listing.ids.insert(note.object_id.as_str().to_owned());
                merge_listed_note(&mut parsed.notes, &mut index_by_id, note);
            }
        }
    }
    for todo in extra_todos {
        parsed
            .todos_listing
            .ids
            .insert(todo.object_id.as_str().to_owned());
        parsed.todos.push(todo);
    }
    if !parsed.notes_complete() {
        tracing::warn!(
            v2_listed = parsed.notes_v2.ids.len(),
            v2_total = parsed.notes_v2.total,
            v3_listed = parsed.notes_v3.ids.len(),
            v3_total = parsed.notes_v3.total,
            "server note listing is incomplete"
        );
    }
    Ok(())
}

async fn list_page<T: DeserializeOwned>(
    client: &SynoClient,
    api: &str,
    version: u32,
    params: &BTreeMap<String, Value>,
) -> Result<T, ProtocolError> {
    retry_idempotent(|| client.call_entry(api, version, "list", params)).await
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
        let resp: NotebookListResp = list_page(client, "SYNO.NoteStation.Notebook", 2, &p).await?;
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

async fn fetch_note_page(
    client: SynoClient,
    version: u32,
    offset: usize,
) -> Result<Vec<Value>, ProtocolError> {
    let mut p = BTreeMap::from([
        ("offset".into(), Value::from(offset)),
        ("limit".into(), Value::from(PAGE_LIMIT)),
    ]);
    if version >= 3 {
        p.insert("smart_id".into(), Value::String("*".into()));
        p.insert("perm_from".into(), Value::String("smart".into()));
    }
    let resp: NoteListResp = list_page(&client, "SYNO.NoteStation.Note", version, &p).await?;
    Ok(resp.notes)
}

/// Lists the note pages after the first one, in offset order.
///
/// Pages are requested concurrently at fixed [`PAGE_LIMIT`] offsets. When a page length differs
/// from the requested length, those offsets no longer line up with the server's pages, so the
/// remaining concurrent results are dropped and listing continues one page at a time from the
/// actual offset.
async fn paginate_notes_stream(
    client: &SynoClient,
    version: u32,
    listing: &Listing,
    current_username: Option<&str>,
) -> Result<Vec<Note>, ProtocolError> {
    let total = listing.total;
    let mut offset = listing.first_page_len;
    if offset >= total {
        return Ok(Vec::new());
    }
    let mut collected: Vec<Note> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut absorb = |page: &[Value]| {
        let before = collected.len();
        for v in page {
            let note = parse_note_value_with_user(v, current_username);
            merge_listed_note(&mut collected, &mut index, note);
        }
        collected.len() > before
    };
    let mut pages = 0usize;

    {
        let offsets = (offset..total)
            .step_by(PAGE_LIMIT)
            .take(MAX_PAGINATION_PAGES);
        let mut stream = futures_util::stream::iter(
            offsets.map(|at| fetch_note_page(client.clone(), version, at)),
        )
        .buffered(PARALLEL_NOTE_PAGES);
        while let Some(page) = stream.next().await {
            let page = page?;
            pages += 1;
            let requested = PAGE_LIMIT.min(total - offset);
            if !absorb(&page) {
                return Ok(collected);
            }
            offset += page.len();
            if page.len() != requested {
                break;
            }
        }
    }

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
        let page = fetch_note_page(client.clone(), version, offset).await?;
        if !absorb(&page) {
            break;
        }
        offset += page.len();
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
        let resp: TodoListResp = list_page(client, "SYNO.NoteStation.Todo", ver, &p).await?;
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
    /// The note did not exist locally when the pull started.
    pub(crate) is_new: bool,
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
    /// `None` when the server refused this single note and the pull skips it.
    note: Option<Note>,
    /// HTTP 500 failure behind a skipped note.
    server_error: Option<ProtocolError>,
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
                is_new: !local_sync_meta.contains_key(&summary.object_id),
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

/// Notes left for the caller's final commit plus the number of notes the server refused.
#[derive(Default)]
pub(crate) struct FetchedNotes {
    /// Notes that did not exist locally when the pull started.
    pub(crate) new_notes: Vec<Note>,
    /// New revisions of notes that already exist locally.
    pub(crate) updated_notes: Vec<Note>,
    pub(crate) skipped: usize,
    /// Skipped notes whose `Note.get` kept answering HTTP 500.
    server_errors: usize,
}

/// Fetches `targets` in windows of [`FETCH_WINDOW`] and materializes them in original order.
///
/// `on_ready` runs after each flush with the new notes not yet consumed. It may drain the vector to
/// commit a checkpoint; whatever remains is returned. Updated notes are only returned.
///
/// # Errors
/// Besides fatal errors, returns the last HTTP 500 error once more than [`MAX_SERVER_ERROR_NOTES`]
/// notes failed with it, because that points to a server failure instead of broken notes.
pub(crate) async fn fetch_and_materialize_notes<B: BlobStore>(
    client: &SynoClient,
    blobs: &B,
    mut targets: Vec<NoteFetchTarget>,
    supports_att_text: bool,
    mut on_ready: impl FnMut(&mut Vec<Note>) -> Result<(), ProtocolError>,
) -> Result<FetchedNotes, ProtocolError> {
    let mut out = FetchedNotes::default();
    for window in targets.chunks_mut(FETCH_WINDOW) {
        for (seq, t) in window.iter_mut().enumerate() {
            t.index = seq;
        }
        let prefetched = prefetch_notes_via_compound(client, window).await?;
        fetch_note_window(
            client,
            blobs,
            window,
            prefetched,
            supports_att_text,
            &mut out,
            &mut on_ready,
        )
        .await?;
    }
    Ok(out)
}

/// Runs one window through the metadata -> blob task -> materialize pipeline. `pending` holds only
/// completed items that are not yet flushed; flushing follows the original index order.
async fn fetch_note_window<B: BlobStore>(
    client: &SynoClient,
    blobs: &B,
    targets: &[NoteFetchTarget],
    mut prefetched_map: HashMap<usize, Note>,
    supports_att_text: bool,
    out: &mut FetchedNotes,
    on_ready: &mut impl FnMut(&mut Vec<Note>) -> Result<(), ProtocolError>,
) -> Result<(), ProtocolError> {
    let total_targets = targets.len();

    enum PendingMaterialize {
        Ready(Note),
        WithBlobs(FetchedNoteData),
        Skipped,
    }

    let global_att_sem = Arc::new(Semaphore::new(MAX_GLOBAL_ATTACHMENT_DOWNLOADS));
    let mut meta_set: JoinSet<Result<FetchedNoteMeta, ProtocolError>> = JoinSet::new();
    let mut blob_set: JoinSet<Result<BlobFetchOutcome, ProtocolError>> = JoinSet::new();
    let mut pending: BTreeMap<usize, PendingMaterialize> = BTreeMap::new();
    let mut next_to_flush = 0usize;
    let mut iter = targets.iter().cloned().map(|t| {
        let pre = prefetched_map.remove(&t.index);
        (t, pre)
    });
    let mut in_flight = 0usize;
    let max_window = 64usize;

    let mut flush_ready = |pending: &mut BTreeMap<usize, PendingMaterialize>,
                           next_to_flush: &mut usize|
     -> Result<(), ProtocolError> {
        let mut flushed = false;
        while let Some(item) = pending.remove(next_to_flush) {
            let note = match item {
                PendingMaterialize::Ready(n) => Some(n),
                PendingMaterialize::WithBlobs(payload) => {
                    Some(materialize_single_note(blobs, payload)?)
                }
                PendingMaterialize::Skipped => None,
            };
            match note {
                Some(n) if targets[*next_to_flush].is_new => out.new_notes.push(n),
                Some(n) => out.updated_notes.push(n),
                None => out.skipped += 1,
            }
            *next_to_flush += 1;
            flushed = true;
        }
        if flushed {
            on_ready(&mut out.new_notes)?;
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
            flush_ready(&mut pending, &mut next_to_flush)?;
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
                if let Some(fetched) = meta.note {
                    let (mut note, download_tasks) = prepare_blob_tasks(blobs, fetched, supports_att_text);
                    if download_tasks.is_empty() {
                        in_flight = in_flight.saturating_sub(1);
                        note.attachments.values_mut().for_each(|att| {
                            if att.path.is_empty()
                                && matches!(blobs.attachment_len(&att.file_id), Ok(Some(_)))
                            {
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
                } else {
                    if let Some(err) = meta.server_error {
                        out.server_errors += 1;
                        if out.server_errors > MAX_SERVER_ERROR_NOTES {
                            meta_set.abort_all();
                            blob_set.abort_all();
                            return Err(err);
                        }
                    }
                    in_flight = in_flight.saturating_sub(1);
                    pending.insert(meta.index, PendingMaterialize::Skipped);
                }
                flush_ready(&mut pending, &mut next_to_flush)?;
            }
            Some(res) = blob_set.join_next(), if !blob_set.is_empty() => {
                in_flight = in_flight.saturating_sub(1);
                match res {
                    Ok(Ok(BlobFetchOutcome::Complete(payload))) => {
                        pending.insert(payload.index, PendingMaterialize::WithBlobs(*payload));
                    }
                    Ok(Ok(BlobFetchOutcome::Skipped { index, server_error })) => {
                        if let Some(err) = server_error {
                            out.server_errors += 1;
                            if out.server_errors > MAX_SERVER_ERROR_NOTES {
                                meta_set.abort_all();
                                blob_set.abort_all();
                                return Err(err);
                            }
                        }
                        pending.insert(index, PendingMaterialize::Skipped);
                    }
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
                }
                flush_ready(&mut pending, &mut next_to_flush)?;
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

    flush_ready(&mut pending, &mut next_to_flush)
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

const PULL_GET_PARALLEL_BATCHES: usize = 16;

/// Result of one compound `Note.get` batch.
enum PrefetchedChunk {
    Notes(Vec<(usize, Note)>),
    /// The batch failed; its notes are fetched one by one.
    Failed,
    /// The server does not execute compound `Note.get` batches.
    Unsupported,
}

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
    let futures_stream = futures_util::stream::iter(targets.chunks(NOTE_GET_CHUNK).map(|chunk| {
        let client = client.clone();
        async move { fetch_one_compound_chunk(&client, chunk).await }
    }))
    .buffer_unordered(PULL_GET_PARALLEL_BATCHES);
    futures_util::pin_mut!(futures_stream);
    while let Some(res) = futures_stream.next().await {
        match res? {
            PrefetchedChunk::Notes(entries) => prefetched.extend(entries),
            PrefetchedChunk::Failed => {}
            PrefetchedChunk::Unsupported => break,
        }
    }

    Ok(prefetched)
}

async fn fetch_one_compound_chunk(
    client: &SynoClient,
    chunk: &[NoteFetchTarget],
) -> Result<PrefetchedChunk, ProtocolError> {
    let calls = note_get_calls(chunk.iter().map(|t| t.object_id.as_str()));
    let results = retry_idempotent(|| client.call_compound_optional(&calls, true, false)).await;
    let results = match results {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(PrefetchedChunk::Unsupported),
        Err(err) if err.requires_reauth() || is_certificate_error(&err) => return Err(err),
        Err(err) => {
            tracing::warn!(%err, notes = chunk.len(), "compound note batch failed; fetching notes one by one");
            return Ok(PrefetchedChunk::Failed);
        }
    };

    if !note_get_results_match(&results, chunk.iter().map(|t| t.object_id.as_str())) {
        return Ok(PrefetchedChunk::Unsupported);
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
    Ok(PrefetchedChunk::Notes(fetched))
}

fn is_certificate_error(err: &ProtocolError) -> bool {
    matches!(
        err,
        ProtocolError::UntrustedCertificate { .. } | ProtocolError::CertificatePinMismatch { .. }
    )
}

/// Loads one note body. A non-auth API error or a persistent HTTP 500 affects only this note, so it
/// is reported as skipped and the next pull tries it again because the stored `ver` stays unchanged.
async fn fetch_single_note_meta(
    client: SynoClient,
    target: NoteFetchTarget,
    prefetched: Option<Note>,
) -> Result<FetchedNoteMeta, ProtocolError> {
    let mut full_note = match prefetched {
        Some(note) => note,
        None => {
            match retry_idempotent(|| async { NoteApi.get(&client, &target.object_id).await }).await
            {
                Ok(note) => note,
                Err(err) => {
                    let is_http_500 = TransportFault::of(&err) == Some(TransportFault::Http(500));
                    let is_note_api_error =
                        matches!(err, ProtocolError::Api { .. }) && !err.requires_reauth();
                    if !is_http_500 && !is_note_api_error {
                        return Err(err);
                    }
                    tracing::warn!(note = %target.object_id, %err, "note skipped during pull");
                    return Ok(FetchedNoteMeta {
                        index: target.index,
                        note: None,
                        server_error: is_http_500.then_some(err),
                    });
                }
            }
        }
    };
    if full_note.object_id.as_str().is_empty() {
        full_note.object_id = ObjectId::from(target.object_id.as_str());
    }
    full_note.individual_joined |= target.individual_joined;
    full_note.individual_shared |= target.individual_shared;
    Ok(FetchedNoteMeta {
        index: target.index,
        note: Some(full_note),
        server_error: None,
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
            && let Ok(Some(len)) = blobs.attachment_len(&att.file_id)
            && (att.size == 0 || att.size == len)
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

enum BlobFetchOutcome {
    Complete(Box<FetchedNoteData>),
    /// The whole note is skipped for this pull so its stored `ver` stays unchanged; HTTP 500
    /// carries the error for the server-failure circuit breaker.
    Skipped {
        index: usize,
        server_error: Option<ProtocolError>,
    },
}

async fn fetch_note_blobs(
    client: SynoClient,
    index: usize,
    full_note: Note,
    download_tasks: Vec<BlobFetchTask>,
    global_sem: Arc<Semaphore>,
) -> Result<BlobFetchOutcome, ProtocolError> {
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
                if TransportFault::of(&err) == Some(TransportFault::Http(500)) {
                    return Ok(BlobFetchOutcome::Skipped {
                        index,
                        server_error: Some(err),
                    });
                }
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
    Ok(BlobFetchOutcome::Complete(Box::new(FetchedNoteData {
        index,
        note: full_note,
        thumb_bytes,
        attachments,
    })))
}

/// Returns `true` when a blob download fails with a per-object API error (such as an attachment
/// the server no longer has), so only that blob is skipped. Transport failures propagate.
fn is_single_blob_error(err: &ProtocolError) -> bool {
    matches!(err, ProtocolError::Api { .. }) && !err.requires_reauth()
}

async fn download_blob(
    client: &SynoClient,
    note_id: &str,
    file_id: &str,
) -> Result<Option<Vec<u8>>, ProtocolError> {
    match retry_idempotent(|| async { NoteApi.download(client, note_id, file_id).await }).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if is_single_blob_error(&err) => {
            tracing::warn!(note = %note_id, file = %file_id, %err, "attachment download skipped");
            Ok(None)
        }
        Err(err) => Err(err),
    }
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
        BlobFetchTask::Thumb => download_blob(&client, &note_id, "thumb")
            .await
            .map(BlobFetchResult::Thumb),
        BlobFetchTask::Attachment {
            key,
            file_id,
            download_bytes,
            fetch_text,
        } => {
            let bytes = if download_bytes {
                download_blob(&client, &note_id, &file_id).await?
            } else {
                None
            };
            let extracted_text = if fetch_text {
                let text_res = retry_idempotent(|| async {
                    NoteApi
                        .get_attachment_text(&client, &note_id, &file_id)
                        .await
                })
                .await;
                match text_res {
                    Ok(text_val)
                        if text_val.get("status").and_then(Value::as_str) == Some("ready") =>
                    {
                        text_val
                            .get("text")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    }
                    Ok(_) => None,
                    Err(err) if err.requires_reauth() || is_certificate_error(&err) => {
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
