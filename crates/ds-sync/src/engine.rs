//! Pull-after-push [`SyncEngine`] with exponential backoff (`1s..300s`),
//! optimistic `1064` conflict detection, local-to-remote ID remapping, and
//! orphan-free deletion cleanup.

use crate::api::SynoClient;
use crate::conflict::build_conflict_info;
use crate::endpoints::NoteApi;
use crate::engine_pull::{
    build_pull_compound_calls, diff_snapshot_notes, fetch_and_materialize_notes,
    fetch_remaining_pages, parse_compound_snapshot, validate_compound_results,
};
use crate::engine_push::{PushDispatchResult, dispatch_push_item};
use ds_types::{
    BlobStore, ConflictInfo, NoteStore, ObjectId, ProtocolError, StorageError, SyncActionKind,
    SynoErrorCode,
};

/// Maximum exponential backoff delay in seconds (`300s` = 5 minutes).
pub const MAX_BACKOFF_SECS: i64 = 300;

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
    /// Transient error encountered; item rescheduled with exponential backoff.
    RetryScheduled {
        queue_id: i64,
        next_retry_at: i64,
        error: String,
    },
    /// NAS unreachable / network transport error; item stays eligible without backoff penalty.
    NetworkError {
        queue_id: i64,
        error: String,
    },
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
    /// Optional conflict encountered during push (halts cycle for UI resolution).
    pub conflict: Option<ConflictInfo>,
    /// Optional transient non-network push error message that deferred pull.
    pub push_error: Option<String>,
    /// Optional network/transport error message when NAS became unreachable during push.
    pub network_error: Option<String>,
    /// Remaining pending items in the offline sync queue after this cycle.
    pub remaining_pending: usize,
    /// Pull stage outcome.
    pub pull: PullOutcome,
}

pub(crate) struct NullBlobStore;
impl BlobStore for NullBlobStore {
    fn put_note_content(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> { Ok(String::new()) }
    fn get_note_content(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> { Err(StorageError::NotFound("no blobs".into())) }
    fn delete_note_blobs(&self, _: &ObjectId) -> Result<(), StorageError> { Ok(()) }
    fn put_attachment(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> { Ok(String::new()) }
    fn get_attachment(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> { Err(StorageError::NotFound("no blobs".into())) }
    fn put_thumb(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> { Ok(String::new()) }
    fn get_thumb(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> { Err(StorageError::NotFound("no blobs".into())) }
}

/// Pull-after-push synchronization coordinator over [`SynoClient`].
#[derive(Debug, Clone)]
pub struct SyncEngine {
    client: SynoClient,
}

impl SyncEngine {
    /// Creates a new [`SyncEngine`] bound to `client`.
    #[must_use]
    pub fn new(client: SynoClient) -> Self {
        Self { client }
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
            .0)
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
            .0)
    }

    async fn push_once_inner<S: NoteStore, B: BlobStore>(
        &self,
        store: &S,
        blobs: Option<&B>,
        peek_epoch: i64,
        now_epoch: i64,
    ) -> Result<(PushStepOutcome, Option<(ObjectId, String)>), ProtocolError> {
        let Some(item) = store
            .peek_sync_head(peek_epoch)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?
        else {
            return Ok((PushStepOutcome::Idle, None));
        };

        match dispatch_push_item(&self.client, store, blobs, &item).await {
            Ok(PushDispatchResult {
                remapped_id,
                updated_ver,
            }) => {
                store
                    .complete_sync_item(item.id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                Ok((
                    PushStepOutcome::Pushed {
                        queue_id: item.id,
                        action: item.action,
                        remapped_id,
                    },
                    updated_ver,
                ))
            }
            Err(ProtocolError::Api {
                code: SynoErrorCode::NoteConflict,
                ..
            }) => {
                let local_note = match store.get_note(&item.source_id) {
                    Ok(n) => n,
                    Err(StorageError::NotFound(_)) => {
                        store
                            .complete_sync_item(item.id)
                            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                        return Ok((
                            PushStepOutcome::Pushed {
                                queue_id: item.id,
                                action: item.action,
                                remapped_id: None,
                            },
                            None,
                        ));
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
                        return Ok((PushStepOutcome::AuthRequired, None));
                    }
                    Err(err) if err.is_network_error() => {
                        return Ok((
                            PushStepOutcome::NetworkError {
                                queue_id: item.id,
                                error: err.to_string(),
                            },
                            None,
                        ));
                    }
                    Err(ProtocolError::UntrustedCertificate {
                        host_port,
                        fingerprint,
                    }) => {
                        return Ok((
                            PushStepOutcome::UntrustedCertificate {
                                host_port,
                                fingerprint,
                            },
                            None,
                        ));
                    }
                    Err(err @ ProtocolError::CertificatePinMismatch { .. }) => return Err(err),
                    Err(e) => return Err(e),
                };
                Ok((
                    PushStepOutcome::Conflict(build_conflict_info(&local_note, &server_note)),
                    None,
                ))
            }
            Err(err) if err.requires_reauth() => Ok((PushStepOutcome::AuthRequired, None)),
            Err(ProtocolError::UntrustedCertificate {
                host_port,
                fingerprint,
            }) => Ok((
                PushStepOutcome::UntrustedCertificate {
                    host_port,
                    fingerprint,
                },
                None,
            )),
            Err(err @ ProtocolError::CertificatePinMismatch { .. }) => Err(err),
            Err(err) if err.is_network_error() => Ok((
                PushStepOutcome::NetworkError {
                    queue_id: item.id,
                    error: err.to_string(),
                },
                None,
            )),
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
                    .complete_sync_item(item.id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                Ok((
                    PushStepOutcome::Pushed {
                        queue_id: item.id,
                        action: item.action,
                        remapped_id: None,
                    },
                    None,
                ))
            }
            Err(err) => {
                let delay = exponential_backoff_secs(item.retry_count);
                let next_retry_at = now_epoch + delay;
                let msg = err.to_string();
                store
                    .mark_sync_retry(item.id, next_retry_at, &msg)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                Ok((
                    PushStepOutcome::RetryScheduled {
                        queue_id: item.id,
                        next_retry_at,
                        error: msg,
                    },
                    None,
                ))
            }
        }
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
        let local_sync_meta = store
            .list_note_sync_meta()
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        let (notes_to_fetch, pruned_note_ids) =
            diff_snapshot_notes(&parsed.notes, &local_sync_meta);
        let supports_att_text = self
            .client
            .endpoint_info("SYNO.NoteStation.Note")
            .is_some_and(|i| i.max_version >= 4);

        let fetched_notes = match fetch_and_materialize_notes(
            &self.client,
            blobs,
            notes_to_fetch,
            supports_att_text,
        )
        .await
        {
            Ok(v) => v,
            Err(err) if err.requires_reauth() => {
                return Ok(PullOutcome::AuthRequired);
            }
            Err(e) => return Err(e),
        };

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
        let peek_epoch = if force_retry { i64::MAX } else { now_epoch };
        let mut pushed_count = 0usize;
        let mut remapped_ids = Vec::new();
        let mut updated_note_vers = Vec::new();
        for _ in 0..max_push_steps {
            let (step, updated_ver) = self
                .push_once_inner(store, Some(blobs), peek_epoch, now_epoch)
                .await?;
            match step {
                PushStepOutcome::Idle => break,
                PushStepOutcome::Pushed { remapped_id, .. } => {
                    pushed_count += 1;
                    if let Some(pair) = remapped_id {
                        remapped_ids.push(pair);
                    }
                    if let Some(ver_entry) = updated_ver {
                        updated_note_vers.push(ver_entry);
                    }
                }
                PushStepOutcome::Conflict(info) => {
                    return Ok(SyncCycleReport {
                        pushed_count,
                        remapped_ids,
                        updated_note_vers,
                        conflict: Some(info),
                        push_error: None,
                        network_error: None,
                        remaining_pending: store.sync_queue_len().unwrap_or(1),
                        pull: PullOutcome::DeferredPendingPush,
                    });
                }
                PushStepOutcome::RetryScheduled { error, .. } => {
                    return Ok(SyncCycleReport {
                        pushed_count,
                        remapped_ids,
                        updated_note_vers,
                        conflict: None,
                        push_error: Some(error),
                        network_error: None,
                        remaining_pending: store.sync_queue_len().unwrap_or(1),
                        pull: PullOutcome::DeferredPendingPush,
                    });
                }
                PushStepOutcome::NetworkError { error, .. } => {
                    return Ok(SyncCycleReport {
                        pushed_count,
                        remapped_ids,
                        updated_note_vers,
                        conflict: None,
                        push_error: None,
                        network_error: Some(error),
                        remaining_pending: store.sync_queue_len().unwrap_or(1),
                        pull: PullOutcome::DeferredPendingPush,
                    });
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
                    return Ok(SyncCycleReport {
                        pushed_count,
                        remapped_ids,
                        updated_note_vers,
                        conflict: None,
                        push_error: None,
                        network_error: None,
                        remaining_pending: store.sync_queue_len().unwrap_or(1),
                        pull: PullOutcome::AuthRequired,
                    });
                }
            }
        }

        let pull = self.pull_snapshot(store, blobs).await?;
        let remaining_pending = store.sync_queue_len().unwrap_or(0);
        Ok(SyncCycleReport {
            pushed_count,
            remapped_ids,
            updated_note_vers,
            conflict: None,
            push_error: None,
            network_error: None,
            remaining_pending,
            pull,
        })
    }
}
