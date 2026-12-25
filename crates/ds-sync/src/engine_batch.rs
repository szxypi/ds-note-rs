//! Parallel push wave execution with `RecordingStore` write capture and single-transaction commit.
//!
//! Only stores reporting `supports_batch_push_commit() == true` (`SqliteNoteStore`) enter this path.
//! Each eligible item runs the exact production [`crate::engine_push::dispatch_push_item`] logic:
//! reads go to the underlying store, writes are captured in memory, and all successful items'
//! captured writes are applied in one SQLite transaction. Items that fail (conflicts, missing
//! parent/note, transient API errors, network errors, auth) are executed on the real store via the
//! unchanged sequential loop so conflict auto-merge, quarantine, fallback, and backoff semantics
//! remain identical.

use crate::api::CompoundCall;
use crate::endpoints::{
    note_delete_params, notebook_create_params, notebook_delete_params, notebook_set_params,
    object_id_params, stack_delete_params, stack_set_params,
};
use crate::endpoints_misc::{
    smart_create_params, smart_set_params, tag_delete_params, tag_set_params, todo_delete_params,
};
use crate::engine::{PushStepInternal, PushStepOutcome, PushWave, SyncEngine};
use crate::engine_push::{PreExecuted, PushDispatchResult, dispatch_push_item_pre};
use ds_types::{
    BlobStore, Note, NoteSortBy, NoteStore, NoteSyncBase, Notebook, ObjectId, ProtocolError,
    SearchQuery, Shortcut, SmartNotebook, SortDirection, StorageError, SyncActionKind,
    SyncBatchWrite, SyncQueueItem, Tag, Todo, UserSetting,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::Mutex;

pub(crate) const PUSH_WAVE_SIZE: usize = 256;

struct WaveItemResult {
    item: SyncQueueItem,
    rev: i64,
    result: Result<PushDispatchResult, ProtocolError>,
    writes: Vec<SyncBatchWrite>,
}

/// Executes one wave of eligible items. Returns `None` if there are no eligible items.
///
/// `pushed_count` and report deltas are accumulated by the caller from the returned outcomes in
/// exact sequential-loop order.
pub(crate) async fn run_parallel_push_wave<S, B>(
    engine: &SyncEngine,
    store: &S,
    blobs: &B,
    peek_epoch: i64,
    now_epoch: i64,
    max_items: usize,
) -> Result<Option<PushWave>, ProtocolError>
where
    S: NoteStore,
    B: BlobStore,
{
    if max_items < 16 {
        let out = engine
            .push_once_inner(store, Some(blobs), peek_epoch, now_epoch)
            .await?;
        return Ok(Some(out.into()));
    }
    let limit = max_items.min(PUSH_WAVE_SIZE);
    let batch = store
        .list_eligible_sync_batch(peek_epoch, limit)
        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
    if batch.is_empty() {
        return Ok(None);
    }

    engine.renew_lease_throttled(store, true)?;

    if batch.len() == 1 {
        let (item, rev) = batch.into_iter().next().unwrap();
        let internal = engine
            .push_item_on_store(store, Some(blobs), &item, rev, peek_epoch, now_epoch, true)
            .await?;
        return Ok(Some(internal.into()));
    }

    let client = engine.client().clone();

    // Plan pure-JSON actions into SYNO.Entry.Request compound calls; multipart and special-poll
    // actions (ArchiveNotebook, CopyNote) run via normal individual push below.
    let mut pre_plans: Vec<(i64, CompoundCall)> = Vec::new();
    for (item, _) in &batch {
        if let Some(call) = plan_json_call(store, item) {
            pre_plans.push((item.id, call));
        }
    }

    // Execute compound batches concurrently (up to 8 in flight, 40 subcalls each).
    let mut pre_map = engine
        .hold_lease_for_write(store, execute_compound_plan(&client, &pre_plans))
        .await?;

    let stream = futures_util::stream::iter(batch.into_iter().map(|(item, rev)| {
        let client = client.clone();
        let rec = RecordingStore::new(store);
        let pre = pre_map.remove(&item.id);
        async move {
            let res = dispatch_push_item_pre(&client, &rec, Some(blobs), &item, pre).await;
            let writes = rec.into_writes();
            WaveItemResult {
                item,
                rev,
                result: res,
                writes,
            }
        }
    }));
    use futures_util::StreamExt;
    let mut ordered: Vec<WaveItemResult> = engine
        .hold_lease_for_write(store, stream.buffer_unordered(PUSH_WAVE_SIZE).collect())
        .await;
    ordered.sort_by_key(|r| r.item.id);

    // Pre-check lease before committing a batch of side-effects; if another runner stole it,
    // discard captured local writes so we never write without holding the lease.
    engine.renew_lease_throttled(store, true)?;

    // Commit EVERY successful item's captured writes in one transaction. Never drop a successful
    // push's local bookkeeping (especially CreateNote ID remaps) due to an unrelated peer failure,
    // which would otherwise duplicate server notes on retry.
    let error_by_item: HashMap<i64, ProtocolError> = ordered
        .iter()
        .filter_map(|r| r.result.as_ref().err().map(|e| (r.item.id, e.clone())))
        .collect();
    let mut success_items: Vec<(i64, std::ops::Range<usize>, PushStepInternal)> = Vec::new();
    let mut all_success_writes: Vec<SyncBatchWrite> = Vec::new();
    let mut outcomes: Vec<PushStepInternal> = Vec::new();
    let mut failed_items: Vec<SyncQueueItem> = Vec::new();
    let mut stop_failures = false;

    for res in ordered {
        match res.result {
            Ok(disp) => {
                let remapped_from_create =
                    is_create_action(res.item.action) && disp.remapped_id.is_some();
                let updated_ver = disp.updated_ver.clone();
                let remapped_out = disp.remapped_id.clone();
                let mut item_writes = res.writes;
                item_writes.push(SyncBatchWrite::CompleteChecked {
                    queue_id: res.item.id,
                    expected_revision: res.rev,
                    sent_deleted_attachments: disp.sent_deleted_attachments.clone(),
                    remapped_from_create,
                });
                let internal = PushStepInternal {
                    outcome: PushStepOutcome::Pushed {
                        queue_id: res.item.id,
                        action: res.item.action,
                        remapped_id: remapped_out,
                    },
                    updated_ver,
                    auto_merged: None,
                    quarantined: false,
                };
                let start = all_success_writes.len();
                all_success_writes.extend(item_writes);
                success_items.push((res.item.id, start..all_success_writes.len(), internal));
            }
            Err(_) => {
                failed_items.push(res.item);
            }
        }
    }

    if !all_success_writes.is_empty() {
        match store.apply_sync_batch_writes(&all_success_writes) {
            Ok(()) => outcomes.extend(success_items.into_iter().map(|(_, _, out)| out)),
            Err(batch_err) => {
                // Isolate an item-level local commit failure so unrelated remote-succeeded items
                // keep their ID remaps and queue completions instead of re-creating on the NAS.
                tracing::warn!(error = %batch_err, "parallel push batch commit failed; applying per-item writes");
                for (queue_id, range, ok_outcome) in success_items {
                    match store.apply_sync_batch_writes(&all_success_writes[range]) {
                        Ok(()) => outcomes.push(ok_outcome),
                        Err(item_err) => {
                            let next_retry_at =
                                now_epoch + crate::engine::exponential_backoff_secs(0);
                            let msg = item_err.to_string();
                            store
                                .mark_sync_retry(queue_id, next_retry_at, &msg)
                                .ok();
                            outcomes.push(PushStepInternal {
                                outcome: PushStepOutcome::RetryScheduled {
                                    queue_id,
                                    next_retry_at,
                                    error: msg,
                                },
                                updated_ver: None,
                                auto_merged: None,
                                quarantined: false,
                            });
                        }
                    }
                }
            }
        }
    }

    // Replay failed items in FIFO order on the real store with full sequential semantics
    // (1064 auto-merge/quarantine, 1049 recreate, 1048 parent fallback, retry backoff, etc.).
    // Group failed items with their captured error so auth/network errors short-circuit locally.

    for item in failed_items {
        if stop_failures {
            break;
        }
        let stored_err = error_by_item.get(&item.id).cloned();
        if let Some(ref err) = stored_err {
            if err.requires_reauth() {
                outcomes.push(PushStepInternal {
                    outcome: PushStepOutcome::AuthRequired,
                    updated_ver: None,
                    auto_merged: None,
                    quarantined: false,
                });
                break;
            }
            if err.is_network_error() {
                outcomes.push(PushStepInternal {
                    outcome: PushStepOutcome::NetworkError {
                        queue_id: item.id,
                        error: err.to_string(),
                    },
                    updated_ver: None,
                    auto_merged: None,
                    quarantined: false,
                });
                break;
            }
            if let ProtocolError::UntrustedCertificate {
                host_port,
                fingerprint,
            } = err
            {
                return Ok(halted_wave(
                    outcomes,
                    ProtocolError::UntrustedCertificate {
                        host_port: host_port.clone(),
                        fingerprint: fingerprint.clone(),
                    },
                ));
            }
            if matches!(err, ProtocolError::CertificatePinMismatch { .. }) {
                return Ok(halted_wave(outcomes, err.clone()));
            }
        }

        let (cur, cur_rev) = match find_item_in_store(store, item.id, peek_epoch) {
            Ok(Some(found)) => found,
            Ok(None) => continue,
            Err(err) => return Ok(halted_wave(outcomes, err)),
        };
        let replayed = engine
            .push_item_on_store(
                store,
                Some(blobs),
                &cur,
                cur_rev,
                peek_epoch,
                now_epoch,
                true,
            )
            .await;
        let internal = match replayed {
            Ok(step) => step,
            Err(err) => return Ok(halted_wave(outcomes, err)),
        };
        match &internal.outcome {
            PushStepOutcome::Idle => break,
            PushStepOutcome::Pushed { .. }
            | PushStepOutcome::Superseded { .. }
            | PushStepOutcome::RetryScheduled { .. } => {
                outcomes.push(internal);
            }
            PushStepOutcome::Conflict(_) => {
                let quarantined = internal.quarantined;
                outcomes.push(internal);
                if !quarantined {
                    stop_failures = true;
                }
            }
            PushStepOutcome::NetworkError { .. } | PushStepOutcome::AuthRequired => {
                outcomes.push(internal);
                stop_failures = true;
            }
            PushStepOutcome::UntrustedCertificate {
                host_port,
                fingerprint,
            } => {
                let err = ProtocolError::UntrustedCertificate {
                    host_port: host_port.clone(),
                    fingerprint: fingerprint.clone(),
                };
                return Ok(halted_wave(outcomes, err));
            }
        }
    }

    Ok(Some(PushWave {
        steps: outcomes,
        halted: None,
    }))
}

fn halted_wave(steps: Vec<PushStepInternal>, err: ProtocolError) -> Option<PushWave> {
    Some(PushWave {
        steps,
        halted: Some(err),
    })
}

fn find_item_in_store<S: NoteStore>(
    store: &S,
    queue_id: i64,
    peek_epoch: i64,
) -> Result<Option<(SyncQueueItem, i64)>, ProtocolError> {
    // Scan eligible rows first (fast path: target is the current head).
    if let Some(pair) = store
        .peek_sync_head_with_revision(peek_epoch)
        .map_err(|e| ProtocolError::Storage(e.to_string()))?
        && pair.0.id == queue_id
    {
        return Ok(Some(pair));
    }
    // Item may be quarantined (already handled) or removed; list pending items via list_eligible_sync_batch.
    let candidates = store
        .list_eligible_sync_batch(peek_epoch, 8192)
        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
    Ok(candidates.into_iter().find(|(it, _)| it.id == queue_id))
}

fn is_create_action(action: SyncActionKind) -> bool {
    matches!(
        action,
        SyncActionKind::CreateNote
            | SyncActionKind::CreateNoteWithFile
            | SyncActionKind::CreateNotebook
            | SyncActionKind::CreateSmart
            | SyncActionKind::CreateTodo
    )
}

/// NoteStore wrapper that captures writes into memory while forwarding reads to `inner`.
struct RecordingStore<'a, S: ?Sized> {
    inner: &'a S,
    state: Mutex<RecordingState>,
}

struct RecordingState {
    writes: Vec<SyncBatchWrite>,
    id_map: Vec<(ObjectId, ObjectId)>,
    notes: HashMap<ObjectId, Note>,
    notebooks: HashMap<ObjectId, Notebook>,
    smarts: HashMap<ObjectId, SmartNotebook>,
}

impl<'a, S: NoteStore + ?Sized> RecordingStore<'a, S> {
    fn new(inner: &'a S) -> Self {
        Self {
            inner,
            state: Mutex::new(RecordingState {
                writes: Vec::new(),
                id_map: Vec::new(),
                notes: HashMap::new(),
                notebooks: HashMap::new(),
                smarts: HashMap::new(),
            }),
        }
    }

    fn resolve_id(&self, id: &ObjectId) -> ObjectId {
        let st = self.state.lock().unwrap();
        remapped_id_in(&st.id_map, id)
    }

    fn into_writes(self) -> Vec<SyncBatchWrite> {
        self.state.into_inner().unwrap().writes
    }
}

fn remapped_id_in(id_map: &[(ObjectId, ObjectId)], id: &ObjectId) -> ObjectId {
    let mut cur = id.clone();
    for _ in 0..16 {
        match id_map.iter().find(|(l, _)| l == &cur) {
            Some((_, next)) if next != &cur => cur = next.clone(),
            _ => break,
        }
    }
    cur
}

impl<S: NoteStore + ?Sized> NoteStore for RecordingStore<'_, S> {
    fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
        let mut nbs = self.inner.list_notebooks()?;
        let st = self.state.lock().unwrap();
        for nb in &mut nbs {
            if let Some(cached) = st.notebooks.get(&nb.object_id) {
                nb.ver = cached.ver.clone();
            }
        }
        Ok(nbs)
    }

    fn list_notes(
        &self,
        nb: Option<&ObjectId>,
        recycle: bool,
        sort_by: NoteSortBy,
        dir: SortDirection,
    ) -> Result<Vec<ds_types::NoteSummary>, StorageError> {
        self.inner.list_notes(nb, recycle, sort_by, dir)
    }

    fn get_note(&self, note_id: &ObjectId) -> Result<Note, StorageError> {
        let resolved = self.resolve_id(note_id);
        let mut note = {
            let st = self.state.lock().unwrap();
            if let Some(n) = st.notes.get(&resolved) {
                n.clone()
            } else {
                drop(st);
                self.inner.get_note(&resolved)?
            }
        };
        let st = self.state.lock().unwrap();
        note.parent_id = remapped_id_in(&st.id_map, &note.parent_id);
        note.remote_object_id = note
            .remote_object_id
            .as_ref()
            .map(|r| remapped_id_in(&st.id_map, r))
            .or_else(|| (!note.object_id.is_local()).then(|| note.object_id.clone()));
        for att in note.attachments.values_mut() {
            if let Some(rf) = att
                .remote_file_id
                .as_ref()
                .filter(|r| !r.is_local() && !st.id_map.iter().any(|(l, _)| l == *r))
            {
                att.remote_file_id = Some(rf.clone());
            } else {
                let mapped_file = remapped_id_in(&st.id_map, &att.file_id);
                let mapped_rf = att
                    .remote_file_id
                    .as_ref()
                    .map(|rf| remapped_id_in(&st.id_map, rf))
                    .filter(|r| r != &att.file_id || r == &mapped_file);
                att.remote_file_id = if mapped_file != att.file_id {
                    Some(mapped_file)
                } else {
                    mapped_rf
                };
            }
        }
        Ok(note)
    }

    fn save_note(&self, note: &Note, enqueue_sync: bool) -> Result<(), StorageError> {
        let mut st = self.state.lock().unwrap();
        let mut effective = note.clone();
        effective.object_id = remapped_id_in(&st.id_map, &note.object_id);
        effective.parent_id = remapped_id_in(&st.id_map, &note.parent_id);
        st.notes
            .insert(effective.object_id.clone(), effective.clone());
        st.writes.push(SyncBatchWrite::SaveNote {
            note: Box::new(effective),
            enqueue_sync,
        });
        Ok(())
    }

    fn delete_note(
        &self,
        note_id: &ObjectId,
        _permanent: bool,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        self.state.lock().unwrap().notes.remove(note_id);
        Ok(())
    }

    fn restore_note(&self, _note_id: &ObjectId, _enqueue_sync: bool) -> Result<(), StorageError> {
        Ok(())
    }

    fn search_notes(&self, _q: &SearchQuery) -> Result<Vec<ds_types::NoteSummary>, StorageError> {
        Ok(Vec::new())
    }

    fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
        self.inner.list_tags()
    }

    fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
        self.inner.list_shortcuts()
    }

    fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
        self.inner.list_smart_notebooks()
    }

    fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
        self.inner.list_todos()
    }

    fn save_todo(&self, _todo: &Todo, _enqueue_sync: bool) -> Result<(), StorageError> {
        Ok(())
    }

    fn save_attachment(&self, att: &ds_types::Attachment) -> Result<(), StorageError> {
        self.update_attachment_remote_meta(
            &att.parent_id,
            &att.file_id,
            att.remote_file_id.as_ref().unwrap_or(&att.file_id),
            (!att.md5.is_empty()).then_some(att.md5.as_str()),
        )?;
        Ok(())
    }

    fn peek_sync_head(&self, now_epoch: i64) -> Result<Option<SyncQueueItem>, StorageError> {
        self.inner.peek_sync_head(now_epoch)
    }

    fn enqueue_sync(&self, _item: &SyncQueueItem) -> Result<i64, StorageError> {
        Ok(0)
    }

    fn mark_sync_retry(
        &self,
        queue_id: i64,
        next_retry_at: i64,
        error_msg: &str,
    ) -> Result<(), StorageError> {
        self.state
            .lock()
            .unwrap()
            .writes
            .push(SyncBatchWrite::MarkRetry {
                queue_id,
                next_retry_at,
                error: error_msg.to_owned(),
            });
        Ok(())
    }

    fn complete_sync_item(&self, queue_id: i64) -> Result<(), StorageError> {
        self.state
            .lock()
            .unwrap()
            .writes
            .push(SyncBatchWrite::Complete { queue_id });
        Ok(())
    }

    fn remap_local_id(
        &self,
        local_id: &ObjectId,
        remote_id: &ObjectId,
    ) -> Result<usize, StorageError> {
        let mut st = self.state.lock().unwrap();
        st.id_map.push((local_id.clone(), remote_id.clone()));
        if let Some(mut note) = st.notes.remove(local_id) {
            note.object_id = remote_id.clone();
            note.remote_object_id = Some(remote_id.clone());
            st.notes.insert(remote_id.clone(), note);
        }
        if let Some(mut nb) = st.notebooks.remove(local_id) {
            nb.object_id = remote_id.clone();
            nb.remote_object_id = Some(remote_id.clone());
            st.notebooks.insert(remote_id.clone(), nb);
        }
        if let Some(mut sm) = st.smarts.remove(local_id) {
            sm.object_id = remote_id.clone();
            sm.remote_object_id = Some(remote_id.clone());
            st.smarts.insert(remote_id.clone(), sm);
        }
        st.writes.push(SyncBatchWrite::RemapId {
            local_id: local_id.clone(),
            remote_id: remote_id.clone(),
        });
        Ok(1)
    }

    fn load_settings(&self) -> Result<UserSetting, StorageError> {
        self.inner.load_settings()
    }

    fn save_settings(&self, _settings: &UserSetting) -> Result<(), StorageError> {
        Ok(())
    }

    fn save_notebook(&self, notebook: &Notebook, enqueue_sync: bool) -> Result<(), StorageError> {
        let mut st = self.state.lock().unwrap();
        st.notebooks
            .insert(notebook.object_id.clone(), notebook.clone());
        st.writes.push(SyncBatchWrite::SaveNotebook {
            notebook: Box::new(notebook.clone()),
            enqueue_sync,
        });
        Ok(())
    }

    fn get_notebook(&self, id: &ObjectId) -> Result<Option<Notebook>, StorageError> {
        let resolved = self.resolve_id(id);
        {
            let st = self.state.lock().unwrap();
            if let Some(nb) = st.notebooks.get(&resolved) {
                return Ok(Some(nb.clone()));
            }
            for nb in st.notebooks.values() {
                if nb.remote_object_id.as_ref() == Some(&resolved) || nb.object_id == resolved {
                    return Ok(Some(nb.clone()));
                }
            }
        }
        let nb = self.inner.get_notebook(&resolved)?;
        if let Some(ref n) = nb {
            self.state
                .lock()
                .unwrap()
                .notebooks
                .insert(n.object_id.clone(), n.clone());
        }
        Ok(nb)
    }

    fn get_smart_notebook(&self, id: &ObjectId) -> Result<Option<SmartNotebook>, StorageError> {
        let resolved = self.resolve_id(id);
        let local_candidates: Vec<ObjectId> = {
            let st = self.state.lock().unwrap();
            if let Some(sm) = st.smarts.get(&resolved).or_else(|| st.smarts.get(id)) {
                return Ok(Some(sm.clone()));
            }
            st.id_map
                .iter()
                .map(|(l, _)| l)
                .filter(|l| remapped_id_in(&st.id_map, l) == resolved)
                .cloned()
                .collect()
        };
        if let Some(mut sm) = self.inner.get_smart_notebook(&resolved)? {
            sm.object_id = resolved.clone();
            sm.remote_object_id = Some(resolved.clone());
            self.state
                .lock()
                .unwrap()
                .smarts
                .insert(resolved.clone(), sm.clone());
            return Ok(Some(sm));
        }
        for local_id in local_candidates {
            if let Some(mut sm) = self.inner.get_smart_notebook(&local_id)? {
                sm.object_id = resolved.clone();
                sm.remote_object_id = Some(resolved.clone());
                self.state
                    .lock()
                    .unwrap()
                    .smarts
                    .insert(resolved.clone(), sm.clone());
                return Ok(Some(sm));
            }
        }
        Ok(None)
    }

    fn get_todo(&self, id: &ObjectId) -> Result<Option<Todo>, StorageError> {
        self.inner.get_todo(id)
    }

    fn save_smart_notebook(
        &self,
        smart: &SmartNotebook,
        enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        let mut st = self.state.lock().unwrap();
        st.smarts.insert(smart.object_id.clone(), smart.clone());
        st.writes.push(SyncBatchWrite::SaveSmart {
            smart: Box::new(smart.clone()),
            enqueue_sync,
        });
        Ok(())
    }

    fn update_note_remote_ver(&self, note_id: &ObjectId, ver: &str) -> Result<(), StorageError> {
        let resolved = self.resolve_id(note_id);
        let mut st = self.state.lock().unwrap();
        if let Some(n) = st.notes.get_mut(&resolved) {
            n.ver = ver.to_owned();
        } else if let Ok(n) = self.inner.get_note(&resolved) {
            let mut copy = n;
            copy.ver = ver.to_owned();
            st.notes.insert(resolved.clone(), copy);
        }
        st.writes.push(SyncBatchWrite::UpdateNoteVer {
            note_id: resolved,
            ver: ver.to_owned(),
        });
        Ok(())
    }

    fn save_note_sync_base(&self, base: &NoteSyncBase) -> Result<(), StorageError> {
        self.state
            .lock()
            .unwrap()
            .writes
            .push(SyncBatchWrite::SaveNoteSyncBase(base.clone()));
        Ok(())
    }

    fn update_attachment_remote_meta(
        &self,
        note_id: &ObjectId,
        file_id: &ObjectId,
        remote_file_id: &ObjectId,
        md5: Option<&str>,
    ) -> Result<bool, StorageError> {
        self.state
            .lock()
            .unwrap()
            .writes
            .push(SyncBatchWrite::UpdateAttachmentMeta {
                note_id: note_id.clone(),
                file_id: file_id.clone(),
                remote_file_id: remote_file_id.clone(),
                md5: md5.map(str::to_owned),
            });
        Ok(true)
    }
}

fn plan_json_call<S: NoteStore>(store: &S, item: &SyncQueueItem) -> Option<CompoundCall> {
    let payload: Value = serde_json::from_str(&item.payload_json).unwrap_or(Value::Null);
    let mk = |api: &str, version: u32, method: &str, params: BTreeMap<String, Value>| {
        Some(CompoundCall {
            api: api.to_owned(),
            version,
            method: method.to_owned(),
            params,
        })
    };
    match item.action {
        SyncActionKind::CreateNote | SyncActionKind::CreateNoteWithFile => {
            let note = store.get_note(&item.source_id).ok()?;
            // Create dispatch collects all attachments (only_unlinked = false); only pure-JSON
            // create with zero attachments matches pre-executed JSON `Note.create`.
            if !note.attachments.is_empty() {
                return None;
            }
            mk(
                "SYNO.NoteStation.Note",
                2,
                "create",
                crate::endpoints_note_params::build_note_create_params(&note),
            )
        }
        SyncActionKind::SetNote | SyncActionKind::SetNoteWithFile => {
            let note = store.get_note(&item.source_id).ok()?;
            let has_unlinked = note
                .attachments
                .values()
                .any(|a| a.remote_file_id.is_none());
            if has_unlinked {
                return None;
            }
            let deleted = crate::engine_push::extract_deleted_attachments_from_payload(&payload);
            let params =
                crate::endpoints::NoteApi::build_set_entry_params(&note, true, &[], &deleted);
            mk("SYNO.NoteStation.Note", 2, "set", params)
        }
        SyncActionKind::DeleteNote => {
            let recycle = payload
                .get("recycle")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            mk(
                "SYNO.NoteStation.Note",
                2,
                "delete",
                note_delete_params(item.source_id.as_str(), recycle),
            )
        }
        SyncActionKind::RestoreNote => mk(
            "SYNO.NoteStation.Note",
            2,
            "restore",
            object_id_params(item.source_id.as_str()),
        ),
        SyncActionKind::CreateNotebook => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Notebook");
            let stack = payload.get("stack").and_then(Value::as_str);
            mk(
                "SYNO.NoteStation.Notebook",
                2,
                "create",
                notebook_create_params(title, stack),
            )
        }
        SyncActionKind::SetNotebook => {
            let title = payload.get("title").and_then(Value::as_str);
            let stack = match payload.get("stack") {
                Some(Value::String(s)) => Some(s.as_str()),
                Some(Value::Null) => Some(""),
                _ => None,
            };
            mk(
                "SYNO.NoteStation.Notebook",
                2,
                "set",
                notebook_set_params(item.source_id.as_str(), title, stack),
            )
        }
        SyncActionKind::DeleteNotebook => {
            let recursive = payload
                .get("recursive")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            mk(
                "SYNO.NoteStation.Notebook",
                2,
                "delete",
                notebook_delete_params(item.source_id.as_str(), recursive),
            )
        }
        SyncActionKind::SetAsPreset => mk(
            "SYNO.NoteStation.Notebook.Preset",
            1,
            "set",
            object_id_params(item.source_id.as_str()),
        ),
        SyncActionKind::CreateSmart => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Smart");
            let query = payload
                .get("query")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            mk("SYNO.NoteStation.Smart", 1, "create", smart_create_params(title, &query))
        }
        SyncActionKind::SetSmart => {
            let title = payload.get("title").and_then(Value::as_str);
            mk(
                "SYNO.NoteStation.Smart",
                1,
                "set",
                smart_set_params(item.source_id.as_str(), title, payload.get("query")),
            )
        }
        SyncActionKind::DeleteSmart => mk(
            "SYNO.NoteStation.Smart",
            1,
            "delete",
            object_id_params(item.source_id.as_str()),
        ),
        SyncActionKind::SetShortcut => {
            let (id, category) =
                crate::engine_push::extract_shortcut_target(&payload, item.source_id.as_str());
            if id.is_empty() {
                return None;
            }
            mk(
                "SYNO.NoteStation.Shortcut",
                1,
                "set",
                crate::endpoints_misc::shortcut_target_params(&id, &category),
            )
        }
        SyncActionKind::DeleteShortcut => {
            let (id, category) =
                crate::engine_push::extract_shortcut_target(&payload, item.source_id.as_str());
            if id.is_empty() {
                return None;
            }
            mk(
                "SYNO.NoteStation.Shortcut",
                1,
                "delete",
                crate::endpoints_misc::shortcut_target_params(&id, &category),
            )
        }
        SyncActionKind::SetStack => {
            let name = payload
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            mk(
                "SYNO.NoteStation.Stack",
                1,
                "set",
                stack_set_params(item.source_id.as_str(), name),
            )
        }
        SyncActionKind::DeleteStack => mk(
            "SYNO.NoteStation.Stack",
            1,
            "delete",
            stack_delete_params(item.source_id.as_str()),
        ),
        SyncActionKind::SetTag => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default();
            mk(
                "SYNO.NoteStation.Tag",
                1,
                "set",
                tag_set_params(item.source_id.as_str(), title),
            )
        }
        SyncActionKind::DeleteTag => mk(
            "SYNO.NoteStation.Tag",
            1,
            "delete",
            tag_delete_params(item.source_id.as_str()),
        ),
        SyncActionKind::CreateTodo => {
            let todo = crate::engine_push::load_or_build_todo(store, &item.source_id, &payload);
            mk(
                "SYNO.NoteStation.Todo",
                2,
                "create",
                crate::endpoints_misc::todo_create_params(&todo),
            )
        }
        SyncActionKind::SetTodo => {
            let todo = crate::engine_push::load_or_build_todo(store, &item.source_id, &payload);
            mk(
                "SYNO.NoteStation.Todo",
                2,
                "set",
                crate::endpoints_misc::todo_set_params(&todo),
            )
        }
        SyncActionKind::DeleteTodo => mk(
            "SYNO.NoteStation.Todo",
            1,
            "delete",
            todo_delete_params(item.source_id.as_str()),
        ),
        SyncActionKind::DeletePermission => mk(
            "SYNO.NoteStation.Permission.User",
            1,
            "delete",
            crate::endpoints_share::delete_user_perm_params(
                item.source_id.as_str(),
                payload.get("username").and_then(Value::as_str),
            ),
        ),
        SyncActionKind::SetPresentationSetting => {
            let map: BTreeMap<String, Value> = payload
                .as_object()
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            mk("SYNO.NoteStation.Setting", 2, "set", map)
        }
        _ => None,
    }
}

async fn execute_compound_plan(
    client: &crate::api::SynoClient,
    plans: &[(i64, CompoundCall)],
) -> Result<HashMap<i64, PreExecuted>, ProtocolError> {
    const CHUNK: usize = 40;
    let chunks: Vec<&[(i64, CompoundCall)]> = plans.chunks(CHUNK).collect();
    let mut out: HashMap<i64, PreExecuted> = HashMap::with_capacity(plans.len());
    for wave in chunks.chunks(8) {
        let futs = wave.iter().map(|chunk| {
            let client = client.clone();
            let chunk = *chunk;
            async move {
                let calls: Vec<CompoundCall> = chunk.iter().map(|(_, c)| c.clone()).collect();
                // Sequential subcall mode guarantees `data.result` order matches `calls` order so
                // positional pairing cannot swap same-method results (e.g. two Note.create IDs).
                match client.call_compound_optional(&calls, true, false).await {
                    Ok(Some(results))
                        if results.len() == calls.len()
                            && calls.iter().zip(results.iter()).all(|(c, r)| {
                                c.api == r.api && c.method == r.method && c.version == r.version
                            }) =>
                    {
                        let mut items = Vec::with_capacity(chunk.len());
                        for ((idx, _), r) in chunk.iter().zip(results) {
                            if r.success {
                                items.push((*idx, PreExecuted::Ok(r.data.unwrap_or(Value::Null))));
                            } else {
                                let eb = r.error.unwrap_or(crate::api::SynoApiErrorBody {
                                    code: 100,
                                    errors: None,
                                });
                                items.push((
                                    *idx,
                                    PreExecuted::ApiError(ProtocolError::Api {
                                        api: r.api,
                                        raw_code: eb.code,
                                        code: ds_types::SynoErrorCode::from_code(eb.code),
                                        message: eb.errors.map_or_else(
                                            || format!("code {}", eb.code),
                                            |v| v.to_string(),
                                        ),
                                    }),
                                ));
                            }
                        }
                        Ok(items)
                    }
                    Ok(_) => Ok(Vec::new()),
                    Err(err) => {
                        if matches!(err, ProtocolError::CertificatePinMismatch { .. }) {
                            return Err(err);
                        }
                        let mut items = Vec::with_capacity(chunk.len());
                        for (idx, _) in chunk.iter() {
                            items.push((*idx, PreExecuted::ApiError(err.clone())));
                        }
                        Ok(items)
                    }
                }
            }
        });
        let wave_results = futures_util::future::join_all(futs).await;
        for wr in wave_results {
            for (idx, item) in wr? {
                out.insert(idx, item);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_types::{OwnerInfo, PermissionLevel, SmartNotebook};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn protocol_error_clone_preserves_variants() {
        let cert = ProtocolError::UntrustedCertificate {
            host_port: "nas:5001".into(),
            fingerprint: "abc".into(),
        };
        let cloned = cert.clone();
        assert!(matches!(cloned, ProtocolError::UntrustedCertificate { .. }));
        assert!(!cloned.is_network_error());

        let pin = ProtocolError::CertificatePinMismatch {
            host_port: "nas:5001".into(),
            expected_fingerprint: "aa".into(),
            actual_fingerprint: "bb".into(),
        };
        let cloned = pin.clone();
        assert!(matches!(cloned, ProtocolError::CertificatePinMismatch { .. }));
        assert!(!cloned.is_network_error());

        let build = ProtocolError::UnsupportedServerBuild(100);
        let cloned = build.clone();
        assert!(matches!(cloned, ProtocolError::UnsupportedServerBuild(100)));
        assert!(!cloned.is_network_error());
    }

    #[tokio::test]
    async fn parallel_wave_create_smart_persists_link_id() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        let text = String::from_utf8_lossy(&buf);
                        if let Some((h, b)) = text.split_once("\r\n\r\n") {
                            let clen = h.lines().find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            }).unwrap_or(0);
                            if b.len() >= clen {
                                break;
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&buf);
                    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
                    let mut results = Vec::new();
                    for (_, raw) in url::form_urlencoded::parse(body.as_bytes())
                        .filter(|(k, _)| k == "compound")
                    {
                        let calls: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
                        for c in calls {
                            let api = c["api"].as_str().unwrap_or("");
                            let method = c["method"].as_str().unwrap_or("");
                            let version = c["version"].as_u64().unwrap_or(1);
                            let data = if method == "create" && api == "SYNO.NoteStation.Smart" {
                                serde_json::json!({"object_id": "1026_SM_REMOTE", "link_id": "LID999"})
                            } else {
                                serde_json::json!({})
                            };
                            results.push(serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": data}));
                        }
                    }
                    let out = serde_json::json!({"success": true, "data": {"result": results}}).to_string();
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let store = ds_storage::SqliteNoteStore::open(tmp.path().join("smart.db")).unwrap();
        let blobs = ds_storage::FsBlobStore::new(tmp.path()).unwrap();
        let sm = SmartNotebook {
            object_id: ObjectId::from("smart_local_sm1"),
            remote_object_id: None,
            title: "My Smart".into(),
            owner: OwnerInfo { uid: 1024, display_name: "me".into() },
            acl: None,
            mtime: 1,
            ctime: 1,
            link_id: None,
            query: "{}".into(),
            category: "smart".into(),
            perm: PermissionLevel::Rw,
        };
        store.save_smart_notebook(&sm, true).unwrap();
        store
            .enqueue_sync(&SyncQueueItem {
                id: 0,
                action: SyncActionKind::SetTag,
                source_id: ObjectId::from("tag1@1024"),
                payload_json: serde_json::json!({"title": "t"}).to_string(),
                ctime: 2,
                retry_count: 0,
                next_retry_at: 0,
                last_error: None,
            })
            .unwrap();

        let verifier = Arc::new(crate::tls::TofuCertVerifier::new(Arc::new(crate::tls::MemoryPinStore::new()), None));
        let client = crate::api::SynoClient::new(format!("http://{addr}"), verifier).unwrap();
        let engine = SyncEngine::new(client);
        let out = run_parallel_push_wave(&engine, &store, &blobs, 100, 100, 32).await.unwrap();
        assert!(out.is_some());
        let got = store.get_smart_notebook(&ObjectId::from("1026_SM_REMOTE")).unwrap().unwrap();
        assert_eq!(got.link_id.as_deref(), Some("LID999"));
    }

    #[tokio::test]
    async fn lease_keepalive_renews_in_flight_and_reports_loss_to_reads_only() {
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let store = ds_storage::SqliteNoteStore::open(tmp.path().join("lease.db")).unwrap();
        let now = crate::engine::wall_clock_epoch();
        // The lease is already expired, so only a renewal can keep the other runner out.
        assert!(store.try_acquire_sync_lease("a", now - 1_000, 1).unwrap());
        let verifier = Arc::new(crate::tls::TofuCertVerifier::new(Arc::new(crate::tls::MemoryPinStore::new()), None));
        let client = crate::api::SynoClient::new("http://127.0.0.1:1", verifier).unwrap();
        let engine = SyncEngine::new(client)
            .with_sync_lease("a", 60)
            .with_keepalive_interval(Duration::from_millis(10));
        let slow = || async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            7
        };
        assert_eq!(engine.hold_lease_for_write(&store, slow()).await, 7);
        assert!(!store.try_acquire_sync_lease("b", now, 60).unwrap());

        store.release_sync_lease("a").unwrap();
        assert!(store.try_acquire_sync_lease("b", now, 60).unwrap());
        let engine = engine.with_sync_lease("a", 60);
        let lost = engine
            .hold_lease_for_read(&store, std::future::pending::<()>())
            .await
            .unwrap_err();
        assert!(lost.to_string().contains(crate::engine::SYNC_LEASE_LOST_ERR));
        assert_eq!(engine.hold_lease_for_write(&store, slow()).await, 7);
    }
}
