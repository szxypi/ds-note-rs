//! Pull-after-push [`SyncEngine`] with exponential backoff (`1s..300s`),
//! optimistic `1064` conflict detection, local-to-remote ID remapping, and
//! orphan-free deletion cleanup.

use crate::api::SynoClient;
use crate::conflict::{build_conflict_info, notes_semantically_equal, try_three_way_auto_merge};
use crate::endpoints::NoteApi;
use crate::engine_pull::{
    build_pull_compound_calls, diff_snapshot_notes, fetch_and_materialize_notes,
    fetch_remaining_pages, parse_compound_snapshot, validate_compound_results,
};
use crate::engine_push::{
    PushDispatchResult, apply_returned_attachments, collect_upload_files, dispatch_push_item,
    extract_deleted_attachments_from_payload, extract_ver_and_attachments,
    persist_updated_attachment_meta, resolve_ver_with_get_fallback,
};
use ds_types::{
    BlobStore, ConflictInfo, ConflictMarkResult, NoteStore, NoteSyncBase, ObjectId, ProtocolError,
    StorageError, SyncActionKind, SyncConflictRecord, SynoErrorCode,
};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_AUTO_MERGE_RETRIES: usize = 2;
const MAX_STALE_CONFLICT_RETRIES: usize = 3;
pub(crate) const SYNC_LEASE_LOST_ERR: &str = "sync lease expired and was taken by another process";

/// Maximum exponential backoff delay in seconds (`300s` = 5 minutes).
pub const MAX_BACKOFF_SECS: i64 = 300;

/// Current wall-clock Unix timestamp in seconds.
pub(crate) fn wall_clock_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Computes exponential backoff delay `min(2^retry_count, 300)` seconds,
/// replacing the legacy 500ms spin loop.
///
/// # Examples
///
/// ```
/// use ds_sync::engine::exponential_backoff_secs;
///
/// assert_eq!(exponential_backoff_secs(0), 1);
/// assert_eq!(exponential_backoff_secs(3), 8);
/// assert_eq!(exponential_backoff_secs(20), 300);
/// ```
#[must_use]
pub fn exponential_backoff_secs(retry_count: u32) -> i64 {
    let shift = retry_count.min(9);
    (1i64 << shift).min(MAX_BACKOFF_SECS)
}

/// Result of pushing a single item from the persistent `sync` queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushStepOutcome {
    /// No eligible sync queue items are ready at `now_epoch`.
    Idle,
    /// Item was pushed and removed from the queue.
    Pushed {
        queue_id: i64,
        action: SyncActionKind,
        remapped_id: Option<(ObjectId, ObjectId)>,
    },
    /// Server rejected `SetNote` with `1064` (`NoteConflict`).
    Conflict(ConflictInfo),
    /// An auto-merged push reached the server, but a newer local edit coalesced into the queue
    /// row while the request was in flight. The row stays pending for the next push step.
    Superseded { queue_id: i64 },
    /// Transient error encountered; item rescheduled with exponential backoff.
    RetryScheduled {
        queue_id: i64,
        next_retry_at: i64,
        error: String,
    },
    /// NAS unreachable / network transport error; item stays eligible without backoff penalty.
    NetworkError { queue_id: i64, error: String },
    /// Untrusted TLS certificate awaiting user TOFU confirmation.
    UntrustedCertificate {
        host_port: String,
        fingerprint: String,
    },
    /// Session invalid/expired (`105`/`119`); sync paused until re-authentication.
    AuthRequired,
}

/// Summary statistics from a full metadata/content pull pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PullStats {
    /// Total notebooks seen in server snapshot.
    pub notebooks_seen: usize,
    /// Total notes seen in server snapshot.
    pub notes_seen: usize,
    /// Notes fetched in full (`SYNO.NoteStation.Note` `get`) due to new or changed `ver`.
    pub notes_fetched: usize,
    /// Local synced notes deleted because they were absent from server snapshot.
    pub notes_deleted: usize,
}

/// Result of [`SyncEngine::pull_snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullOutcome {
    /// Pull was deferred because the local push queue is non-empty (pull-after-push invariant).
    DeferredPendingPush,
    /// Pull snapshot completed cleanly.
    Completed(PullStats),
    /// Session expired (`105`/`119`).
    AuthRequired,
}

/// Combined push + pull cycle report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCycleReport {
    /// Push steps executed during this cycle.
    pub pushed_count: usize,
    /// Local-to-remote ID mappings created during push.
    pub remapped_ids: Vec<(ObjectId, ObjectId)>,
    /// Note IDs and server `ver` tokens updated during push.
    pub updated_note_vers: Vec<(ObjectId, String)>,
    /// First conflict encountered during push (retained for single-conflict callers).
    pub conflict: Option<ConflictInfo>,
    /// All conflicts quarantined (or halting) during this cycle.
    pub conflicts: Vec<ConflictInfo>,
    /// Notes resolved cleanly via deterministic 3-way auto-merge during this cycle.
    pub auto_merged_notes: Vec<ObjectId>,
    /// Optional transient non-network push error message that deferred pull.
    pub push_error: Option<String>,
    /// Optional network/transport error message when NAS became unreachable during push.
    pub network_error: Option<String>,
    /// Remaining non-conflicted pending items in the offline sync queue after this cycle.
    pub remaining_pending: usize,
    /// Pull stage outcome.
    pub pull: PullOutcome,
}

pub(crate) struct PushStepInternal {
    pub(crate) outcome: PushStepOutcome,
    pub(crate) updated_ver: Option<(ObjectId, String)>,
    pub(crate) auto_merged: Option<ObjectId>,
    pub(crate) quarantined: bool,
}

pub(crate) struct NullBlobStore;
impl BlobStore for NullBlobStore {
    fn put_note_content(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_note_content(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Err(StorageError::NotFound("no blobs".into()))
    }
    fn delete_note_blobs(&self, _: &ObjectId) -> Result<(), StorageError> {
        Ok(())
    }
    fn put_attachment(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_attachment(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Err(StorageError::NotFound("no blobs".into()))
    }
    fn put_thumb(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_thumb(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Err(StorageError::NotFound("no blobs".into()))
    }
}

/// Pull-after-push synchronization coordinator over [`SynoClient`].
#[derive(Debug, Clone)]
pub struct SyncEngine {
    client: SynoClient,
    lease: Option<Arc<Mutex<LeaseRenewalState>>>,
}

#[derive(Debug)]
struct LeaseRenewalState {
    owner: String,
    ttl_secs: i64,
    last_renew_epoch: i64,
}

impl SyncEngine {
    /// Creates a new [`SyncEngine`] bound to `client`.
    #[must_use]
    pub fn new(client: SynoClient) -> Self {
        Self {
            client,
            lease: None,
        }
    }

    /// Binds this engine to an advisory cross-process sync lease so every network step renews it.
    #[must_use]
    pub fn with_sync_lease(self, owner: impl Into<String>, ttl_secs: i64) -> Self {
        let now = wall_clock_epoch();
        // Backdate `last_renew_epoch` so the first renew on entry executes immediately.
        let initial_renew_epoch = now.saturating_sub(ttl_secs.max(1));
        Self {
            client: self.client,
            lease: Some(Arc::new(Mutex::new(LeaseRenewalState {
                owner: owner.into(),
                ttl_secs,
                last_renew_epoch: initial_renew_epoch,
            }))),
        }
    }

    /// Renews the advisory sync lease immediately (no-op when no lease is bound).
    fn renew_lease<S: NoteStore>(&self, store: &S) -> Result<(), ProtocolError> {
        self.renew_lease_inner(store, true)
    }

    /// Renews the advisory sync lease, skipping redundant writes when the previous renewal is
    /// still fresh relative to `ttl_secs` (called on hot per-item paths).
    pub(crate) fn renew_lease_throttled<S: NoteStore>(
        &self,
        store: &S,
        force: bool,
    ) -> Result<(), ProtocolError> {
        self.renew_lease_inner(store, force)
    }

    fn renew_lease_inner<S: NoteStore>(&self, store: &S, force: bool) -> Result<(), ProtocolError> {
        let Some(lease_mutex) = &self.lease else {
            return Ok(());
        };
        let now = wall_clock_epoch();
        let (owner, ttl_secs, needs_renew) = {
            let state = lease_mutex.lock().unwrap_or_else(|e| e.into_inner());
            let min_interval = (state.ttl_secs.max(1) / 3).clamp(1, 10);
            let needed = force || now.saturating_sub(state.last_renew_epoch) >= min_interval;
            (state.owner.clone(), state.ttl_secs, needed)
        };
        if !needs_renew {
            return Ok(());
        }
        let renewed = store
            .renew_sync_lease(&owner, now, ttl_secs)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        if !renewed {
            return Err(ProtocolError::Storage(SYNC_LEASE_LOST_ERR.to_owned()));
        }
        let mut state = lease_mutex.lock().unwrap_or_else(|e| e.into_inner());
        state.last_renew_epoch = now;
        Ok(())
    }

    /// Sets the authenticated DSM username on the underlying client for ACL parsing.
    #[must_use]
    pub fn with_username(self, username: impl Into<String>) -> Self {
        self.client.set_username(Some(username.into()));
        self
    }

    /// Returns the underlying [`SynoClient`].
    #[must_use]
    pub fn client(&self) -> &SynoClient {
        &self.client
    }

    /// Executes one eligible push queue item (`peek_sync_head(now_epoch)`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if local store access fails unexpectedly.
    pub async fn push_once<S: NoteStore>(
        &self,
        store: &S,
        now_epoch: i64,
    ) -> Result<PushStepOutcome, ProtocolError> {
        Ok(self
            .push_once_inner(store, None::<&NullBlobStore>, now_epoch, now_epoch)
            .await?
            .outcome)
    }

    /// Executes one eligible push queue item with [`BlobStore`] support for `*WithFile` uploads.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if local store access fails unexpectedly.
    pub async fn push_once_with_blobs<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: &B,
        now_epoch: i64,
    ) -> Result<PushStepOutcome, ProtocolError> {
        Ok(self
            .push_once_inner(store, Some(blobs), now_epoch, now_epoch)
            .await?
            .outcome)
    }

    pub(crate) async fn push_once_inner<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: Option<&B>,
        peek_epoch: i64,
        now_epoch: i64,
    ) -> Result<PushStepInternal, ProtocolError> {
        self.renew_lease_throttled(store, true)?;
        let Some((item, expected_revision)) = store
            .peek_sync_head_with_revision(peek_epoch)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?
        else {
            return Ok(PushStepInternal {
                outcome: PushStepOutcome::Idle,
                updated_ver: None,
                auto_merged: None,
                quarantined: false,
            });
        };
        self.push_item_on_store(
            store,
            blobs,
            &item,
            expected_revision,
            peek_epoch,
            now_epoch,
            true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn push_item_on_store<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: Option<&B>,
        initial_item: &ds_types::SyncQueueItem,
        initial_revision: i64,
        peek_epoch: i64,
        now_epoch: i64,
        allow_retries: bool,
    ) -> Result<PushStepInternal, ProtocolError> {
        let mut last_queue_id: Option<i64> = None;
        let mut next_item = Some((initial_item.clone(), initial_revision));
        for attempt in 0..MAX_STALE_CONFLICT_RETRIES {
            self.renew_lease_throttled(store, attempt == 0)?;
            let (item, expected_revision) = match next_item.take() {
                Some(v) => v,
                None => {
                    if !allow_retries {
                        return Ok(PushStepInternal {
                            outcome: PushStepOutcome::Superseded {
                                queue_id: initial_item.id,
                            },
                            updated_ver: None,
                            auto_merged: None,
                            quarantined: false,
                        });
                    }
                    let Some(pair) = store
                        .peek_sync_head_with_revision(peek_epoch)
                        .map_err(|e| ProtocolError::Storage(e.to_string()))?
                    else {
                        return Ok(PushStepInternal {
                            outcome: PushStepOutcome::Idle,
                            updated_ver: None,
                            auto_merged: None,
                            quarantined: false,
                        });
                    };
                    pair
                }
            };
            last_queue_id = Some(item.id);

            match dispatch_push_item(&self.client, store, blobs, &item).await {
                Ok(PushDispatchResult {
                    remapped_id,
                    updated_ver,
                    sent_deleted_attachments,
                }) => {
                    let remapped_from_create = remapped_id.is_some()
                        && matches!(
                            item.action,
                            SyncActionKind::CreateNote
                                | SyncActionKind::CreateNoteWithFile
                                | SyncActionKind::CreateNotebook
                                | SyncActionKind::CreateSmart
                                | SyncActionKind::CreateTodo
                        );
                    store
                        .complete_sync_item_checked(
                            item.id,
                            expected_revision,
                            &sent_deleted_attachments,
                            remapped_from_create,
                        )
                        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                    return Ok(PushStepInternal {
                        outcome: PushStepOutcome::Pushed {
                            queue_id: item.id,
                            action: item.action,
                            remapped_id,
                        },
                        updated_ver,
                        auto_merged: None,
                        quarantined: false,
                    });
                }
                Err(ProtocolError::Api {
                    code: SynoErrorCode::NoteConflict,
                    ..
                }) => {
                    if let Some(res) = self
                        .handle_note_conflict(store, blobs, &item, expected_revision, now_epoch)
                        .await?
                    {
                        return Ok(res);
                    }
                    continue;
                }
                Err(err) if err.requires_reauth() => {
                    return Ok(PushStepInternal {
                        outcome: PushStepOutcome::AuthRequired,
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    });
                }
                Err(ProtocolError::UntrustedCertificate {
                    host_port,
                    fingerprint,
                }) => {
                    return Ok(PushStepInternal {
                        outcome: PushStepOutcome::UntrustedCertificate {
                            host_port,
                            fingerprint,
                        },
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    });
                }
                Err(err @ ProtocolError::CertificatePinMismatch { .. }) => return Err(err),
                Err(err) if err.is_network_error() => {
                    return Ok(PushStepInternal {
                        outcome: PushStepOutcome::NetworkError {
                            queue_id: item.id,
                            error: err.to_string(),
                        },
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    });
                }
                Err(ProtocolError::Api {
                    code:
                        SynoErrorCode::ItemMissing
                        | SynoErrorCode::TargetNoteMissing
                        | SynoErrorCode::ObjectNotExist
                        | SynoErrorCode::NotFound,
                    ..
                }) if matches!(
                    item.action,
                    SyncActionKind::DeleteNote
                        | SyncActionKind::DeleteNotebook
                        | SyncActionKind::DeleteTag
                        | SyncActionKind::DeleteShortcut
                        | SyncActionKind::DeleteSmart
                        | SyncActionKind::DeleteTodo
                        | SyncActionKind::DeletePermission
                ) =>
                {
                    store
                        .complete_sync_item_checked(item.id, expected_revision, &[], false)
                        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                    return Ok(PushStepInternal {
                        outcome: PushStepOutcome::Pushed {
                            queue_id: item.id,
                            action: item.action,
                            remapped_id: None,
                        },
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    });
                }
                Err(err) => {
                    let delay = exponential_backoff_secs(item.retry_count);
                    let next_retry_at = now_epoch + delay;
                    let msg = err.to_string();
                    store
                        .mark_sync_retry(item.id, next_retry_at, &msg)
                        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                    return Ok(PushStepInternal {
                        outcome: PushStepOutcome::RetryScheduled {
                            queue_id: item.id,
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

        Ok(PushStepInternal {
            outcome: match last_queue_id {
                Some(queue_id) => PushStepOutcome::Superseded { queue_id },
                None => PushStepOutcome::Idle,
            },
            updated_ver: None,
            auto_merged: None,
            quarantined: false,
        })
    }

    async fn handle_note_conflict<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: Option<&B>,
        item: &ds_types::SyncQueueItem,
        expected_revision: i64,
        now_epoch: i64,
    ) -> Result<Option<PushStepInternal>, ProtocolError> {
        let payload: Value = serde_json::from_str(&item.payload_json).unwrap_or(Value::Null);
        let deleted_remote_ids = extract_deleted_attachments_from_payload(&payload);

        for attempt in 0..=MAX_AUTO_MERGE_RETRIES {
            self.renew_lease(store)?;
            let local_note = match store.get_note(&item.source_id) {
                Ok(n) => n,
                Err(StorageError::NotFound(_)) => {
                    store
                        .complete_sync_item_checked(item.id, expected_revision, &[], false)
                        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                    return Ok(Some(PushStepInternal {
                        outcome: PushStepOutcome::Pushed {
                            queue_id: item.id,
                            action: item.action,
                            remapped_id: None,
                        },
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    }));
                }
                Err(e) => return Err(ProtocolError::Storage(e.to_string())),
            };

            let remote_id = local_note
                .remote_object_id
                .as_ref()
                .unwrap_or(&local_note.object_id)
                .as_str()
                .to_owned();
            let server_note = match NoteApi.get(&self.client, &remote_id).await {
                Ok(note) => note,
                Err(err) if err.requires_reauth() => {
                    return Ok(Some(PushStepInternal {
                        outcome: PushStepOutcome::AuthRequired,
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    }));
                }
                Err(err) if err.is_network_error() => {
                    return Ok(Some(PushStepInternal {
                        outcome: PushStepOutcome::NetworkError {
                            queue_id: item.id,
                            error: err.to_string(),
                        },
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    }));
                }
                Err(ProtocolError::UntrustedCertificate {
                    host_port,
                    fingerprint,
                }) => {
                    return Ok(Some(PushStepInternal {
                        outcome: PushStepOutcome::UntrustedCertificate {
                            host_port,
                            fingerprint,
                        },
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    }));
                }
                Err(err @ ProtocolError::CertificatePinMismatch { .. }) => return Err(err),
                Err(e) => {
                    let delay = exponential_backoff_secs(item.retry_count);
                    let next_retry_at = now_epoch + delay;
                    let msg = e.to_string();
                    store
                        .mark_sync_retry(item.id, next_retry_at, &msg)
                        .map_err(|se| ProtocolError::Storage(se.to_string()))?;
                    return Ok(Some(PushStepInternal {
                        outcome: PushStepOutcome::RetryScheduled {
                            queue_id: item.id,
                            next_retry_at,
                            error: msg,
                        },
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    }));
                }
            };

            if notes_semantically_equal(&local_note, &server_note, &deleted_remote_ids) {
                if !server_note.ver.is_empty() {
                    match store.update_note_remote_ver(&local_note.object_id, &server_note.ver) {
                        Ok(()) => {
                            let mut base_note = server_note.clone();
                            base_note.object_id = local_note.object_id.clone();
                            let _ = store.save_note_sync_base(&NoteSyncBase::from_note(
                                &base_note, now_epoch,
                            ));
                        }
                        Err(err) => {
                            tracing::warn!(note = %local_note.object_id, error = %err, "failed to adopt equal server ver");
                        }
                    }
                }
                store
                    .complete_sync_item_checked(item.id, expected_revision, &[], false)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                return Ok(Some(PushStepInternal {
                    outcome: PushStepOutcome::Pushed {
                        queue_id: item.id,
                        action: item.action,
                        remapped_id: None,
                    },
                    updated_ver: (!server_note.ver.is_empty())
                        .then(|| (local_note.object_id.clone(), server_note.ver.clone())),
                    auto_merged: None,
                    quarantined: false,
                }));
            }

            if attempt < MAX_AUTO_MERGE_RETRIES
                && let Some(base) = store
                    .get_note_sync_base(&local_note.object_id)
                    .ok()
                    .flatten()
                && let Some(mut merged) =
                    try_three_way_auto_merge(&base, &local_note, &server_note, &deleted_remote_ids)
            {
                let files = match collect_upload_files(&merged, blobs, true) {
                    Ok(f) => f,
                    Err(err) => {
                        let delay = exponential_backoff_secs(item.retry_count);
                        let next_retry_at = now_epoch + delay;
                        let msg = err.to_string();
                        store
                            .mark_sync_retry(item.id, next_retry_at, &msg)
                            .map_err(|se| ProtocolError::Storage(se.to_string()))?;
                        return Ok(Some(PushStepInternal {
                            outcome: PushStepOutcome::RetryScheduled {
                                queue_id: item.id,
                                next_retry_at,
                                error: msg,
                            },
                            updated_ver: None,
                            auto_merged: None,
                            quarantined: false,
                        }));
                    }
                };
                match NoteApi
                    .set_with_attachment_ops(
                        &self.client,
                        &merged,
                        true,
                        files,
                        &deleted_remote_ids,
                    )
                    .await
                {
                    Ok(resp) => {
                        let (raw_ver, att_resp) = extract_ver_and_attachments(&resp);
                        let note_id = merged.object_id.clone();
                        let matched_keys = att_resp
                            .map(|att_map| {
                                apply_returned_attachments(&mut merged, &note_id, att_map)
                            })
                            .unwrap_or_default();
                        let final_ver = resolve_ver_with_get_fallback(
                            &self.client,
                            &remote_id,
                            raw_ver,
                            Some(&merged),
                            &deleted_remote_ids,
                        )
                        .await;
                        if let Some(ref v) = final_ver {
                            merged.ver = v.clone();
                        } else {
                            merged.ver.clear();
                        }
                        let fully_done = store
                            .commit_auto_merged_note(
                                item.id,
                                expected_revision,
                                &merged,
                                &deleted_remote_ids,
                                now_epoch,
                            )
                            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                        if !fully_done {
                            // Update remote metadata only for attachment rows that still exist so
                            // concurrently deleted attachments are never resurrected.
                            let _ = persist_updated_attachment_meta(
                                store,
                                &merged,
                                &note_id,
                                &matched_keys,
                            );
                            // Do not advance `active_note.ver` to `merged.ver` when a newer local
                            // edit won the revision race, so the next push hits 1064 against the
                            // NAS merged revision instead of silently clobbering server edits.
                            return Ok(Some(PushStepInternal {
                                outcome: PushStepOutcome::Superseded { queue_id: item.id },
                                updated_ver: None,
                                auto_merged: None,
                                quarantined: false,
                            }));
                        }
                        if let Some(b) = blobs
                            && !merged.content.is_empty()
                            && store
                                .get_note(&merged.object_id)
                                .ok()
                                .is_some_and(|n| n.content == merged.content && n.ver == merged.ver)
                        {
                            let _ =
                                b.put_note_content(&merged.object_id, merged.content.as_bytes());
                        }
                        let updated_ver = (!merged.ver.is_empty())
                            .then(|| (merged.object_id.clone(), merged.ver.clone()));
                        return Ok(Some(PushStepInternal {
                            outcome: PushStepOutcome::Pushed {
                                queue_id: item.id,
                                action: item.action,
                                remapped_id: None,
                            },
                            updated_ver,
                            auto_merged: Some(merged.object_id),
                            quarantined: false,
                        }));
                    }
                    Err(ProtocolError::Api {
                        code: SynoErrorCode::NoteConflict,
                        ..
                    }) => continue,
                    Err(err) if err.requires_reauth() => {
                        return Ok(Some(PushStepInternal {
                            outcome: PushStepOutcome::AuthRequired,
                            updated_ver: None,
                            auto_merged: None,
                            quarantined: false,
                        }));
                    }
                    Err(err) if err.is_network_error() => {
                        return Ok(Some(PushStepInternal {
                            outcome: PushStepOutcome::NetworkError {
                                queue_id: item.id,
                                error: err.to_string(),
                            },
                            updated_ver: None,
                            auto_merged: None,
                            quarantined: false,
                        }));
                    }
                    Err(ProtocolError::UntrustedCertificate {
                        host_port,
                        fingerprint,
                    }) => {
                        return Ok(Some(PushStepInternal {
                            outcome: PushStepOutcome::UntrustedCertificate {
                                host_port,
                                fingerprint,
                            },
                            updated_ver: None,
                            auto_merged: None,
                            quarantined: false,
                        }));
                    }
                    Err(err @ ProtocolError::CertificatePinMismatch { .. }) => return Err(err),
                    Err(err) => {
                        let delay = exponential_backoff_secs(item.retry_count);
                        let next_retry_at = now_epoch + delay;
                        let msg = err.to_string();
                        store
                            .mark_sync_retry(item.id, next_retry_at, &msg)
                            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                        return Ok(Some(PushStepInternal {
                            outcome: PushStepOutcome::RetryScheduled {
                                queue_id: item.id,
                                next_retry_at,
                                error: msg,
                            },
                            updated_ver: None,
                            auto_merged: None,
                            quarantined: false,
                        }));
                    }
                }
            }

            let conflict_info = build_conflict_info(&local_note, &server_note);
            let record = SyncConflictRecord {
                queue_id: item.id,
                info: conflict_info.clone(),
                server_note: Some(server_note),
                deleted_attachments: deleted_remote_ids,
            };
            match store
                .mark_sync_conflict(item.id, expected_revision, &record)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?
            {
                ConflictMarkResult::StaleRevision => return Ok(None),
                ConflictMarkResult::Quarantined => {
                    return Ok(Some(PushStepInternal {
                        outcome: PushStepOutcome::Conflict(conflict_info),
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: true,
                    }));
                }
                ConflictMarkResult::Unsupported => {
                    return Ok(Some(PushStepInternal {
                        outcome: PushStepOutcome::Conflict(conflict_info),
                        updated_ver: None,
                        auto_merged: None,
                        quarantined: false,
                    }));
                }
            }
        }

        unreachable!("conflict loop always returns on final attempt")
    }

    /// Executes a pull metadata snapshot ONLY if the push queue is empty (`i64::MAX` peek).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if compound RPC or storage operations fail.
    pub async fn pull_snapshot<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: &B,
    ) -> Result<PullOutcome, ProtocolError> {
        self.renew_lease(store)?;
        let pending = store
            .peek_sync_head(i64::MAX)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        if pending.is_some() {
            return Ok(PullOutcome::DeferredPendingPush);
        }

        if self.client.endpoint_info("SYNO.NoteStation.Note").is_none() {
            match self.client.query_api_info("all").await {
                Ok(_) => {}
                Err(err) if err.requires_reauth() => {
                    return Ok(PullOutcome::AuthRequired);
                }
                Err(
                    err @ (ProtocolError::UntrustedCertificate { .. }
                    | ProtocolError::CertificatePinMismatch { .. }),
                ) => {
                    return Err(err);
                }
                Err(err) if crate::recovery::is_pure_connect_or_timeout(&err) => {
                    return Err(err);
                }
                Err(e) => {
                    tracing::debug!(error = %e, "lazy SYNO.API.Info query skipped during pull");
                }
            }
        }

        let calls = build_pull_compound_calls(&self.client);
        let compound_res = match self.client.call_compound(&calls, false, false).await {
            Ok(r) => r,
            Err(err) if err.requires_reauth() => {
                return Ok(PullOutcome::AuthRequired);
            }
            Err(e) => return Err(e),
        };

        if let Some(outcome) = validate_compound_results(&compound_res)? {
            return Ok(outcome);
        }

        let username = self.client.username();
        let mut parsed = parse_compound_snapshot(&compound_res, username.as_deref())?;
        match fetch_remaining_pages(&self.client, &mut parsed, username.as_deref()).await {
            Ok(()) => {}
            Err(err) if err.requires_reauth() => {
                return Ok(PullOutcome::AuthRequired);
            }
            Err(e) => return Err(e),
        }
        self.renew_lease(store)?;
        let local_sync_meta = store
            .list_note_sync_meta()
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        let conflicted_ids: HashSet<String> = store
            .list_sync_conflicts()
            .map_err(|e| ProtocolError::Storage(e.to_string()))?
            .into_iter()
            .map(|rec| rec.info.note_id.as_str().to_owned())
            .collect();
        let (mut notes_to_fetch, mut pruned_note_ids) =
            diff_snapshot_notes(&parsed.notes, &local_sync_meta);
        if !conflicted_ids.is_empty() {
            notes_to_fetch.retain(|t| !conflicted_ids.contains(&t.object_id));
            pruned_note_ids.retain(|id| !conflicted_ids.contains(id.as_str()));
        }
        let supports_att_text = self
            .client
            .endpoint_info("SYNO.NoteStation.Note")
            .is_some_and(|i| i.max_version >= 4);

        let fetched_notes = match fetch_and_materialize_notes(
            &self.client,
            blobs,
            notes_to_fetch,
            supports_att_text,
            || self.renew_lease(store),
        )
        .await
        {
            Ok(v) => v,
            Err(err) if err.requires_reauth() => {
                return Ok(PullOutcome::AuthRequired);
            }
            Err(e) => return Err(e),
        };

        self.renew_lease(store)?;
        store
            .apply_pull_snapshot_batch_guarded(
                &parsed.notebooks,
                &fetched_notes,
                &parsed.tags,
                &parsed.shortcuts,
                &parsed.smarts,
                &parsed.todos,
                &pruned_note_ids,
            )
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;

        let has_concurrent_pending = store.sync_queue_len().unwrap_or(0) > 0;
        let mut notes_deleted = 0usize;
        for id in &pruned_note_ids {
            if !has_concurrent_pending || store.get_note(id).is_err() {
                blobs
                    .delete_note_blobs(id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                notes_deleted += 1;
            }
        }

        Ok(PullOutcome::Completed(PullStats {
            notebooks_seen: parsed.notebooks.len(),
            notes_seen: parsed.notes.len(),
            notes_fetched: fetched_notes.len(),
            notes_deleted,
        }))
    }

    /// Runs up to `max_push_steps` push operations followed by `pull_snapshot`.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if storage or unrecoverable RPC calls fail.
    pub async fn sync_cycle<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: &B,
        now_epoch: i64,
        max_push_steps: usize,
    ) -> Result<SyncCycleReport, ProtocolError> {
        self.sync_cycle_with_force(store, blobs, now_epoch, max_push_steps, false)
            .await
    }

    /// Runs push + pull sync; when `force_retry` is `true`, bypasses backoff timers for manual retries.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if storage or unrecoverable RPC calls fail.
    pub async fn sync_cycle_with_force<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: &B,
        now_epoch: i64,
        max_push_steps: usize,
        force_retry: bool,
    ) -> Result<SyncCycleReport, ProtocolError> {
        let (report, lease_lost) = self
            .sync_cycle_with_force_inner(store, blobs, now_epoch, max_push_steps, force_retry)
            .await?;
        if lease_lost {
            return Err(ProtocolError::Storage(SYNC_LEASE_LOST_ERR.to_owned()));
        }
        Ok(report)
    }

    pub(crate) async fn sync_cycle_with_force_inner<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: &B,
        now_epoch: i64,
        max_push_steps: usize,
        force_retry: bool,
    ) -> Result<(SyncCycleReport, bool), ProtocolError> {
        let peek_epoch = if force_retry { i64::MAX } else { now_epoch };
        let mut report = SyncCycleReport {
            pushed_count: 0,
            remapped_ids: Vec::new(),
            updated_note_vers: Vec::new(),
            conflict: None,
            conflicts: Vec::new(),
            auto_merged_notes: Vec::new(),
            push_error: None,
            network_error: None,
            remaining_pending: 0,
            pull: PullOutcome::DeferredPendingPush,
        };

        let supports_batch = store.supports_batch_push_commit();
        let mut budget = max_push_steps;
        let mut sequential_fallback = false;

        while budget > 0 {
            let results: Vec<PushStepInternal> =
                if supports_batch && budget > 1 && !sequential_fallback {
                    match crate::engine_batch::run_parallel_push_wave(
                        self, store, blobs, peek_epoch, now_epoch, budget,
                    )
                    .await
                    {
                        Ok(Some(list)) => {
                            if list.is_empty() {
                                break;
                            }
                            let n = list.len().max(1);
                            budget = budget.saturating_sub(n);
                            list
                        }
                        Ok(None) => break,
                        Err(ProtocolError::Storage(ref msg)) if msg == SYNC_LEASE_LOST_ERR => {
                            report.remaining_pending =
                                store.pending_non_conflict_sync_len().unwrap_or(1);
                            return Ok((report, true));
                        }
                        Err(err) => return Err(err),
                    }
                } else {
                    let res = match self
                        .push_once_inner(store, Some(blobs), peek_epoch, now_epoch)
                        .await
                    {
                        Ok(r) => r,
                        Err(ProtocolError::Storage(ref msg)) if msg == SYNC_LEASE_LOST_ERR => {
                            report.remaining_pending =
                                store.pending_non_conflict_sync_len().unwrap_or(1);
                            return Ok((report, true));
                        }
                        Err(err) => return Err(err),
                    };
                    budget = budget.saturating_sub(1);
                    vec![res]
                };

            for internal in results {
                match internal.outcome {
                    PushStepOutcome::Idle => {
                        budget = 0;
                        break;
                    }
                    PushStepOutcome::Pushed { remapped_id, .. } => {
                        report.pushed_count += 1;
                        if let Some(pair) = remapped_id {
                            report.remapped_ids.push(pair);
                        }
                        if let Some(ver_entry) = internal.updated_ver {
                            report.updated_note_vers.push(ver_entry);
                        }
                        if let Some(merged_id) = internal.auto_merged {
                            report.auto_merged_notes.push(merged_id);
                        }
                    }
                    PushStepOutcome::Superseded { .. } => {
                        if let Some(ver_entry) = internal.updated_ver {
                            report.updated_note_vers.push(ver_entry);
                        }
                        sequential_fallback = true;
                    }
                    PushStepOutcome::Conflict(info) => {
                        report.conflicts.push(info);
                        if internal.quarantined {
                            continue;
                        }
                        report.conflict = report.conflicts.first().cloned();
                        report.pull = PullOutcome::DeferredPendingPush;
                        report.remaining_pending =
                            store.pending_non_conflict_sync_len().unwrap_or(1);
                        return Ok((report, false));
                    }
                    PushStepOutcome::RetryScheduled { error, .. } => {
                        report.push_error = Some(error);
                        report.remaining_pending =
                            store.pending_non_conflict_sync_len().unwrap_or(1);
                        return Ok((report, false));
                    }
                    PushStepOutcome::NetworkError { error, .. } => {
                        report.network_error = Some(error);
                        report.remaining_pending =
                            store.pending_non_conflict_sync_len().unwrap_or(1);
                        return Ok((report, false));
                    }
                    PushStepOutcome::UntrustedCertificate {
                        host_port,
                        fingerprint,
                    } => {
                        return Err(ProtocolError::UntrustedCertificate {
                            host_port,
                            fingerprint,
                        });
                    }
                    PushStepOutcome::AuthRequired => {
                        report.pull = PullOutcome::AuthRequired;
                        report.remaining_pending =
                            store.pending_non_conflict_sync_len().unwrap_or(1);
                        return Ok((report, false));
                    }
                }
            }
        }

        report.conflict = report.conflicts.first().cloned();
        let pull = match self.pull_snapshot(store, blobs).await {
            Ok(p) => p,
            Err(ProtocolError::Storage(ref msg)) if msg == SYNC_LEASE_LOST_ERR => {
                report.remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(0);
                return Ok((report, true));
            }
            Err(err) => return Err(err),
        };
        if !matches!(report.pull, PullOutcome::AuthRequired) {
            report.pull = pull;
        }
        report.remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(0);
        Ok((report, false))
    }
}
