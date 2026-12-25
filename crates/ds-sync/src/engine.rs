//! Pull-after-push [`SyncEngine`] with exponential backoff (`1s..300s`),
//! optimistic `1064` conflict detection, local-to-remote ID remapping, and
//! orphan-free deletion cleanup.

use crate::api::SynoClient;
use crate::conflict::{build_conflict_info, notes_semantically_equal, try_three_way_auto_merge};
use crate::endpoints::NoteApi;
use crate::engine_pull::{
    ParsedSnapshot, build_pull_compound_calls, diff_snapshot_notes, fetch_and_materialize_notes,
    fetch_remaining_pages, parse_compound_snapshot, validate_compound_results,
};
use crate::engine_pull_guard::{
    confirm_pruned_notes, needs_prune_confirmation, retain_unlisted_collections,
};
use crate::engine_push::{
    PushDispatchResult, apply_returned_attachments, collect_upload_files, dispatch_push_item,
    extract_deleted_attachments_from_payload, extract_ver_and_attachments,
    persist_updated_attachment_meta, resolve_ver_with_get_fallback,
};
use crate::retry::retry_opening_read;
use ds_types::{
    BlobStore, ConflictInfo, ConflictMarkResult, Note, NoteStore, NoteSyncBase, ObjectId,
    ProtocolError, StorageError, SyncActionKind, SyncConflictRecord, SynoErrorCode,
};
use serde_json::Value;
use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_AUTO_MERGE_RETRIES: usize = 2;
const MAX_STALE_CONFLICT_RETRIES: usize = 3;
pub(crate) const SYNC_LEASE_LOST_ERR: &str = "sync lease expired and was taken by another process";
/// Interval between lease renewals while one network operation is in flight.
const LEASE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// New notes that trigger a pull checkpoint commit.
const PULL_CHECKPOINT_NOTES: usize = 256;
/// Longest time new notes stay uncommitted during a pull.
const PULL_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(5);
/// Queue rows inspected when deciding whether only already rejected items remain.
const REJECTED_ITEM_SCAN_LIMIT: usize = 4096;

/// Maximum exponential backoff delay in seconds (`300s` = 5 minutes).
pub const MAX_BACKOFF_SECS: i64 = 300;

/// Current wall-clock Unix timestamp in seconds.
pub(crate) fn wall_clock_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn is_lease_lost(err: &ProtocolError) -> bool {
    matches!(err, ProtocolError::Storage(msg) if msg == SYNC_LEASE_LOST_ERR)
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
    /// Listed notes the server refused to return; the next pull tries them again.
    pub notes_skipped: usize,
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
    /// Optional transient non-network push error message. The pull is deferred unless every
    /// remaining pushable item was already tried and rejected by the server.
    pub push_error: Option<String>,
    /// Optional network/transport error message when NAS became unreachable during push or pull.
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

/// Steps executed by one push wave.
pub(crate) struct PushWave {
    pub(crate) steps: Vec<PushStepInternal>,
    /// Error that ended the wave after `steps` were already committed.
    pub(crate) halted: Option<ProtocolError>,
}

impl From<PushStepInternal> for PushWave {
    fn from(step: PushStepInternal) -> Self {
        Self {
            steps: vec![step],
            halted: None,
        }
    }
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
    keepalive_interval: Duration,
}

/// Commit progress of one pull that stores fetched notes in several transactions.
struct PullCheckpoints {
    supported: bool,
    collections_sent: bool,
    committed_notes: usize,
    last_commit: Instant,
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
            keepalive_interval: LEASE_KEEPALIVE_INTERVAL,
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
            keepalive_interval: self.keepalive_interval,
        }
    }

    /// Overrides the lease keepalive interval so tests do not wait for the production interval.
    #[cfg(test)]
    pub(crate) fn with_keepalive_interval(mut self, interval: Duration) -> Self {
        self.keepalive_interval = interval;
        self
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

    /// Throttled renewal for long-running loops: only a lost lease is an error. A storage failure
    /// such as `SQLITE_BUSY` is logged and the next call tries again.
    fn refresh_lease<S: NoteStore>(&self, store: &S) -> Result<(), ProtocolError> {
        match self.renew_lease_throttled(store, false) {
            Err(err) if !is_lease_lost(&err) => {
                tracing::warn!(error = %err, "sync lease renewal failed; will retry");
                Ok(())
            }
            other => other,
        }
    }

    /// Awaits a read-only network operation while keeping the lease alive.
    ///
    /// # Errors
    /// Cancels `fut` and returns the lease-lost error when another process took the lease.
    pub(crate) async fn hold_lease_for_read<S: NoteStore, F: Future>(
        &self,
        store: &S,
        fut: F,
    ) -> Result<F::Output, ProtocolError> {
        if self.lease.is_none() {
            return Ok(fut.await);
        }
        tokio::pin!(fut);
        loop {
            tokio::select! {
                biased;
                out = &mut fut => return Ok(out),
                () = tokio::time::sleep(self.keepalive_interval) => self.refresh_lease(store)?,
            }
        }
    }

    /// Awaits an operation that sends server writes while keeping the lease alive.
    ///
    /// The operation always runs to completion, because cancelling a sent write would lose its
    /// result and cause a duplicate on the next push. The caller checks the lease before committing.
    pub(crate) async fn hold_lease_for_write<S: NoteStore, F: Future>(
        &self,
        store: &S,
        fut: F,
    ) -> F::Output {
        if self.lease.is_none() {
            return fut.await;
        }
        tokio::pin!(fut);
        loop {
            tokio::select! {
                biased;
                out = &mut fut => return out,
                () = tokio::time::sleep(self.keepalive_interval) => {
                    if let Err(err) = self.refresh_lease(store) {
                        tracing::warn!(error = %err, "sync lease lost while a write is in flight");
                    }
                }
            }
        }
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

            let dispatched = self
                .hold_lease_for_write(store, dispatch_push_item(&self.client, store, blobs, &item))
                .await;
            match dispatched {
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
            let fetched = self
                .hold_lease_for_read(store, NoteApi.get(&self.client, &remote_id))
                .await?;
            let server_note = match fetched {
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
                let pushed = self
                    .hold_lease_for_write(
                        store,
                        NoteApi.set_with_attachment_ops(
                            &self.client,
                            &merged,
                            true,
                            files,
                            &deleted_remote_ids,
                        ),
                    )
                    .await;
                match pushed {
                    Ok(resp) => {
                        let (raw_ver, att_resp) = extract_ver_and_attachments(&resp);
                        let note_id = merged.object_id.clone();
                        let matched_keys = att_resp
                            .map(|att_map| {
                                apply_returned_attachments(&mut merged, &note_id, att_map)
                            })
                            .unwrap_or_default();
                        let final_ver = self
                            .hold_lease_for_write(
                                store,
                                resolve_ver_with_get_fallback(
                                    &self.client,
                                    &remote_id,
                                    raw_ver,
                                    Some(&merged),
                                    &deleted_remote_ids,
                                ),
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
        self.pull_snapshot_inner(store, blobs, false).await
    }

    /// Pull implementation. With `allow_pending` it runs although the push queue is non-empty; the
    /// guarded store commits then protect every entity that has a queued mutation.
    async fn pull_snapshot_inner<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: &B,
        allow_pending: bool,
    ) -> Result<PullOutcome, ProtocolError> {
        self.renew_lease(store)?;
        if !allow_pending
            && store
                .peek_sync_head(i64::MAX)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?
                .is_some()
        {
            return Ok(PullOutcome::DeferredPendingPush);
        }

        if self.client.endpoint_info("SYNO.NoteStation.Note").is_none() {
            let info = self
                .hold_lease_for_read(store, self.client.query_api_info("all"))
                .await?;
            match info {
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
        let opening = self
            .hold_lease_for_read(
                store,
                retry_opening_read(|| self.client.call_compound(&calls, false, false)),
            )
            .await?;
        let compound_res = match opening {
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
        let mut parsed = parse_compound_snapshot(&calls, &compound_res, username.as_deref());
        drop(compound_res);
        let paged = self
            .hold_lease_for_read(
                store,
                fetch_remaining_pages(&self.client, &mut parsed, username.as_deref()),
            )
            .await?;
        match paged {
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
        let deleted_notebooks = store
            .pending_notebook_deletions()
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        let pending_sources = store
            .pending_sync_sources()
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        let (mut notes_to_fetch, mut pruned_note_ids) =
            diff_snapshot_notes(&parsed.notes, &local_sync_meta);
        if !conflicted_ids.is_empty() {
            notes_to_fetch.retain(|t| !conflicted_ids.contains(&t.object_id));
            pruned_note_ids.retain(|id| !conflicted_ids.contains(id.as_str()));
        }
        // The guarded commit skips rows with a queued mutation, but attachments and thumbnails are
        // written to disk while fetching, so such notes must not be fetched at all.
        if !pending_sources.is_empty() {
            notes_to_fetch.retain(|t| !pending_sources.contains(&t.object_id));
            pruned_note_ids.retain(|id| !pending_sources.contains(id.as_str()));
        }
        if !deleted_notebooks.is_empty() {
            notes_to_fetch
                .retain(|t| !deleted_notebooks.contains(&parsed.notes[t.index].parent_id));
        }
        let synced_total = local_sync_meta.keys().filter(|id| !id.is_local()).count();
        if needs_prune_confirmation(parsed.notes_complete(), pruned_note_ids.len(), synced_total) {
            let candidates = pruned_note_ids.len();
            let confirmed = self
                .hold_lease_for_read(store, confirm_pruned_notes(&self.client, pruned_note_ids))
                .await?;
            pruned_note_ids = match confirmed {
                Ok(ids) => ids,
                Err(err) if err.requires_reauth() => {
                    return Ok(PullOutcome::AuthRequired);
                }
                Err(e) => return Err(e),
            };
            if pruned_note_ids.len() < candidates {
                parsed.distrust_collections();
            }
        }
        let supports_att_text = self
            .client
            .endpoint_info("SYNO.NoteStation.Note")
            .is_some_and(|i| i.max_version >= 4);

        let mut checkpoints = PullCheckpoints {
            supported: true,
            collections_sent: false,
            committed_notes: 0,
            last_commit: Instant::now(),
        };
        let on_ready = |ready: &mut Vec<Note>| {
            if checkpoints.supported
                && !ready.is_empty()
                && (ready.len() >= PULL_CHECKPOINT_NOTES
                    || checkpoints.last_commit.elapsed() >= PULL_CHECKPOINT_INTERVAL)
            {
                self.commit_pull_checkpoint(store, &parsed, ready, &mut checkpoints)
            } else {
                self.refresh_lease(store)
            }
        };
        let fetched = self
            .hold_lease_for_read(
                store,
                fetch_and_materialize_notes(
                    &self.client,
                    blobs,
                    notes_to_fetch,
                    supports_att_text,
                    on_ready,
                ),
            )
            .await?;
        let fetched = match fetched {
            Ok(v) => v,
            Err(err) if err.requires_reauth() => {
                return Ok(PullOutcome::AuthRequired);
            }
            Err(e) => return Err(e),
        };

        self.renew_lease(store)?;
        let mut final_notes = fetched.new_notes;
        final_notes.extend(fetched.updated_notes);
        discard_notes_of_deleted_notebooks(store, &mut final_notes)?;
        let notebooks_seen = parsed.notebooks.len();
        retain_unlisted_collections(store, &mut parsed)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        store
            .apply_pull_snapshot_batch_guarded(
                &parsed.notebooks,
                &final_notes,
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
            notebooks_seen,
            notes_seen: parsed.notes.len(),
            notes_fetched: checkpoints.committed_notes + final_notes.len(),
            notes_skipped: fetched.skipped,
            notes_deleted,
        }))
    }

    /// Commits the new notes in `ready` without pruning and clears the vector. When the store
    /// does not support checkpoints, the notes stay in `ready` for the final commit.
    fn commit_pull_checkpoint<S: NoteStore>(
        &self,
        store: &S,
        parsed: &ParsedSnapshot,
        ready: &mut Vec<Note>,
        checkpoints: &mut PullCheckpoints,
    ) -> Result<(), ProtocolError> {
        self.renew_lease(store)?;
        discard_notes_of_deleted_notebooks(store, ready)?;
        let (notebooks, tags) = if checkpoints.collections_sent {
            (&[][..], &[][..])
        } else {
            (parsed.notebooks.as_slice(), parsed.tags.as_slice())
        };
        checkpoints.supported = store
            .apply_pull_notes_partial(notebooks, ready, tags)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        if checkpoints.supported {
            checkpoints.collections_sent = true;
            checkpoints.committed_notes += ready.len();
            checkpoints.last_commit = Instant::now();
            ready.clear();
        }
        Ok(())
    }

    /// Runs up to `max_push_steps` push operations followed by `pull_snapshot`.
    ///
    /// A network failure in either stage is reported in [`SyncCycleReport::network_error`] so the
    /// results of items already pushed are never lost.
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
            let wave = if supports_batch && budget > 1 && !sequential_fallback {
                crate::engine_batch::run_parallel_push_wave(
                    self, store, blobs, peek_epoch, now_epoch, budget,
                )
                .await
            } else {
                self.push_once_inner(store, Some(blobs), peek_epoch, now_epoch)
                    .await
                    .map(|step| Some(PushWave::from(step)))
            };
            let PushWave { steps, halted } = match wave {
                Ok(Some(wave)) => wave,
                Ok(None) => break,
                Err(err) => PushWave {
                    steps: Vec::new(),
                    halted: Some(err),
                },
            };
            if steps.is_empty() && halted.is_none() {
                break;
            }
            budget = budget.saturating_sub(steps.len().max(1));

            // Record every step of the wave before acting on the first terminal outcome, so
            // committed ID remaps and versions always reach the caller.
            let mut terminal: Option<PushStepOutcome> = None;
            for internal in steps {
                // The wave goes on after a rejected item, so a later network, auth, certificate, or
                // conflict stop replaces a `RetryScheduled` terminal.
                let replaceable = matches!(
                    terminal,
                    None | Some(PushStepOutcome::RetryScheduled { .. })
                );
                match internal.outcome {
                    PushStepOutcome::Idle => budget = 0,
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
                        report.conflicts.push(info.clone());
                        if !internal.quarantined && replaceable {
                            terminal = Some(PushStepOutcome::Conflict(info));
                        }
                    }
                    outcome @ PushStepOutcome::RetryScheduled { .. } => {
                        if terminal.is_none() {
                            terminal = Some(outcome);
                        }
                    }
                    outcome => {
                        if replaceable {
                            terminal = Some(outcome);
                        }
                    }
                }
            }

            if let Some(err) = halted {
                if is_lease_lost(&err) {
                    report.remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(1);
                    return Ok((report, true));
                }
                return Err(err);
            }
            match terminal {
                None => {}
                Some(PushStepOutcome::RetryScheduled { error, .. }) => {
                    report.push_error = Some(error);
                    if only_rejected_items_remain(store) {
                        return self.run_pull_stage(store, blobs, report, true).await;
                    }
                    report.remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(1);
                    return Ok((report, false));
                }
                Some(PushStepOutcome::UntrustedCertificate {
                    host_port,
                    fingerprint,
                }) => {
                    return Err(ProtocolError::UntrustedCertificate {
                        host_port,
                        fingerprint,
                    });
                }
                Some(outcome) => {
                    match outcome {
                        PushStepOutcome::Conflict(_) => {
                            report.conflict = report.conflicts.first().cloned();
                        }
                        PushStepOutcome::NetworkError { error, .. } => {
                            report.network_error = Some(error);
                        }
                        PushStepOutcome::AuthRequired => report.pull = PullOutcome::AuthRequired,
                        _ => {}
                    }
                    report.remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(1);
                    return Ok((report, false));
                }
            }
        }

        // While rejected items wait out their backoff the pull stays deferred: their next retry
        // round, at most `MAX_BACKOFF_SECS` away, pulls. This bounds full pulls to the retry rate
        // instead of the caller's polling rate.
        self.run_pull_stage(store, blobs, report, false).await
    }

    /// Runs the pull stage of a cycle and folds its result into `report`. The second tuple field is
    /// `true` when the sync lease was lost.
    async fn run_pull_stage<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: &B,
        mut report: SyncCycleReport,
        allow_pending: bool,
    ) -> Result<(SyncCycleReport, bool), ProtocolError> {
        report.conflict = report.conflicts.first().cloned();
        let mut lease_lost = false;
        match self.pull_snapshot_inner(store, blobs, allow_pending).await {
            Ok(pull) => report.pull = pull,
            Err(err) if is_lease_lost(&err) => lease_lost = true,
            Err(err) if err.is_network_error() => report.network_error = Some(err.to_string()),
            Err(err) => return Err(err),
        }
        report.remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(0);
        Ok((report, lease_lost))
    }
}

/// Returns `true` when the queue is non-empty and the server already rejected every pushable item at
/// least once. Returns `false` when an item was never tried, when the queue exceeds the scan limit,
/// or when the store cannot protect queued entities during a pull.
fn only_rejected_items_remain<S: NoteStore>(store: &S) -> bool {
    store.supports_batch_push_commit()
        && store
            .list_eligible_sync_batch(i64::MAX, REJECTED_ITEM_SCAN_LIMIT)
            .is_ok_and(|items| {
                !items.is_empty()
                    && items.len() < REJECTED_ITEM_SCAN_LIMIT
                    && items.iter().all(|(item, _)| item.retry_count > 0)
            })
}

/// Drops fetched notes whose notebook is queued for deletion, so a pull cannot bring them back.
fn discard_notes_of_deleted_notebooks<S: NoteStore>(
    store: &S,
    notes: &mut Vec<Note>,
) -> Result<(), ProtocolError> {
    if notes.is_empty() {
        return Ok(());
    }
    let deleted = store
        .pending_notebook_deletions()
        .map_err(|e| ProtocolError::Storage(e.to_string()))?;
    if !deleted.is_empty() {
        notes.retain(|n| !deleted.contains(&n.parent_id));
    }
    Ok(())
}
