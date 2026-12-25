//! Endpoint roaming, connectivity probing, and silent session recovery for sync cycles.

use crate::api::SynoClient;
use crate::auth::{AuthOutcome, AuthService};
use crate::engine::{PullOutcome, SyncEngine};
use crate::quickconnect::{QuickConnectResolver, build_direct_candidates, get_quickconnect_id};
use crate::quickconnect_probe::{detect_cn_region, probe_direct_candidates};
use crate::tls::{build_standard_http_client, build_tls_client_config};
use ds_types::{
    BlobStore, ConflictInfo, NoteStore, ObjectId, ProtocolError, ServerInfo, VaultStore,
};
use crate::engine::wall_clock_epoch;
use reqwest::Client;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const ROAM_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const ROAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const SYNC_LEASE_TTL_SECS: i64 = 60;
const LEASE_RETRY_DELAYS_MS: [u64; 3] = [250, 500, 1000];
static LEASE_SEQ: AtomicU64 = AtomicU64::new(1);

struct SyncLeaseGuard<'a, S: NoteStore> {
    store: &'a S,
    owner: String,
}

impl<'a, S: NoteStore> SyncLeaseGuard<'a, S> {
    async fn acquire(store: &'a S) -> Result<Option<Self>, ProtocolError> {
        let owner = format!(
            "pid-{}-{}",
            std::process::id(),
            LEASE_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        if store
            .try_acquire_sync_lease(&owner, wall_clock_epoch(), SYNC_LEASE_TTL_SECS)
            .map_err(|e| ProtocolError::Storage(e.to_string()))?
        {
            return Ok(Some(Self { store, owner }));
        }
        for delay_ms in LEASE_RETRY_DELAYS_MS {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            if store
                .try_acquire_sync_lease(&owner, wall_clock_epoch(), SYNC_LEASE_TTL_SECS)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?
            {
                return Ok(Some(Self { store, owner }));
            }
        }
        Ok(None)
    }

    fn renew(&self) -> Result<bool, ProtocolError> {
        self.store
            .renew_sync_lease(&self.owner, wall_clock_epoch(), SYNC_LEASE_TTL_SECS)
            .map_err(|e| ProtocolError::Storage(e.to_string()))
    }
}

impl<S: NoteStore> Drop for SyncLeaseGuard<'_, S> {
    fn drop(&mut self) {
        let _ = self.store.release_sync_lease(&self.owner);
    }
}

/// Options governing a recovery-aware [`sync_with_recovery`] execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncRunOptions {
    /// Current Unix timestamp in seconds.
    pub now_epoch: i64,
    /// Maximum push queue items processed per cycle before pulling.
    pub max_push_steps: usize,
    /// Bypass per-item retry backoff timers when peeking the push queue.
    pub force_retry: bool,
}

/// High-level terminal outcome of [`sync_with_recovery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncRunOutcome {
    /// Sync finished cleanly (all eligible pending items pushed and pull completed/deferred).
    Completed,
    /// Sync quarantined one or more conflicts while completing independent notes.
    Conflict(ConflictInfo),
    /// Another process or sync runner currently holds the storage sync lease.
    Busy,
    /// Push hit a non-network, non-auth error scheduled for retry.
    PushDeferred { error: String },
    /// NAS could not be reached even after endpoint roaming; offline edits remain queued.
    Offline { error: String },
    /// Stored credentials failed or were missing during silent re-authentication.
    AuthRequired,
    /// Server requested a fresh 2FA OTP code during silent re-authentication.
    OtpRequired,
}

/// Combined outcome and accumulated state deltas produced by [`sync_with_recovery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRunResult {
    /// Total push steps completed across initial attempt and recovery retries.
    pub pushed_count: usize,
    /// Local-to-remote ID remappings committed during push.
    pub remapped_ids: Vec<(ObjectId, ObjectId)>,
    /// Remote note `ver` updates committed during push.
    pub updated_note_vers: Vec<(ObjectId, String)>,
    /// All conflicts quarantined (or halting) during this run.
    pub conflicts: Vec<ConflictInfo>,
    /// Notes resolved cleanly via 3-way auto-merge during this run.
    pub auto_merged_notes: Vec<ObjectId>,
    /// Non-conflicted pending queue items remaining after this run.
    pub remaining_pending: usize,
    /// Pull outcome from the final cycle.
    pub pull: PullOutcome,
    /// Classified terminal status.
    pub outcome: SyncRunOutcome,
    /// New base URL if endpoint roaming switched to a different reachable host.
    pub roamed_host: Option<String>,
    /// Updated [`ServerInfo`] whenever roaming or silent re-auth mutated persisted session metadata.
    pub updated_server_info: Option<ServerInfo>,
}

/// Re-resolves the active DSM endpoint for `info` using QuickConnect or direct-host probing.
///
/// # Errors
/// Returns [`ProtocolError`] if no candidate endpoint is reachable or TLS verification fails.
pub async fn re_resolve_server_endpoint(
    client: &SynoClient,
    info: &ServerInfo,
) -> Result<String, ProtocolError> {
    re_resolve_with_resolver(client, info, None).await
}

/// Variant of [`re_resolve_server_endpoint`] accepting an explicit [`QuickConnectResolver`]
/// (useful for deterministic testing with mock directory endpoints).
///
/// # Errors
/// Returns [`ProtocolError`] if no candidate endpoint is reachable or TLS verification fails.
pub async fn re_resolve_with_resolver(
    client: &SynoClient,
    info: &ServerInfo,
    qc_resolver: Option<&QuickConnectResolver>,
) -> Result<String, ProtocolError> {
    let https = infer_prefers_https(info);

    if info.quickconnect {
        let qc_id = info
            .quick_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| get_quickconnect_id(&info.server_input));

        if let Some(id) = qc_id {
            let owned_resolver;
            let resolver = if let Some(r) = qc_resolver {
                r
            } else {
                let std_http = build_standard_http_client(ROAM_HTTP_TIMEOUT)?;
                let tls_cfg = build_tls_client_config(client.tls_verifier());
                let probe_http = Client::builder()
                    .use_preconfigured_tls(tls_cfg)
                    .cookie_store(true)
                    .connect_timeout(ROAM_CONNECT_TIMEOUT)
                    .timeout(ROAM_HTTP_TIMEOUT)
                    .build()
                    .map_err(|e| ProtocolError::Transport(format!("build roam probe client: {e}")))?;
                owned_resolver = QuickConnectResolver::new(std_http).with_probe_client(probe_http);
                &owned_resolver
            };
            let resolved = resolver
                .resolve(&id, https, detect_cn_region(None))
                .await?;
            return Ok(resolved.base_url);
        }
    }

    let candidates = collect_direct_roam_candidates(info, https);
    probe_direct_candidates(&candidates, client.tls_verifier()).await
}

/// Checks if the current endpoint is reachable within `timeout`; if unreachable due to a network
/// error, attempts endpoint roaming and updates `client`, `info`, and `vault` on success.
///
/// Returns `Ok(Some(new_host))` when the active host changed, `Ok(None)` when the existing host
/// is reachable, or `Err(...)` when still unreachable or untrusted.
///
/// # Errors
/// Returns [`ProtocolError`] if both the current host and endpoint roaming fail.
pub async fn probe_or_roam_endpoint(
    client: &SynoClient,
    info: &mut ServerInfo,
    vault: &dyn VaultStore,
    timeout: Duration,
    qc_resolver: Option<&QuickConnectResolver>,
) -> Result<Option<String>, ProtocolError> {
    match client.probe_reachable(timeout).await {
        Ok(()) => Ok(None),
        Err(err) if !err.is_network_error() => Err(err),
        Err(orig_err) => {
            match re_resolve_with_resolver(client, info, qc_resolver).await {
                Ok(new_host) => {
                    let changed = apply_roamed_host(client, info, vault, &new_host);
                    Ok(changed)
                }
                Err(
                    roam_err @ (ProtocolError::UntrustedCertificate { .. }
                    | ProtocolError::CertificatePinMismatch { .. }),
                ) => Err(roam_err),
                Err(_) => Err(orig_err),
            }
        }
    }
}

/// Executes push + pull synchronization with automatic endpoint roaming on transport failures
/// and silent re-authentication on expired (`105`/`119`) sessions.
///
/// # Errors
/// Returns [`ProtocolError`] on unrecoverable storage errors or untrusted TLS certificates.
pub async fn sync_with_recovery<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: &B,
    vault: &dyn VaultStore,
    server_info: &ServerInfo,
    opts: SyncRunOptions,
) -> Result<SyncRunResult, ProtocolError> {
    sync_with_recovery_and_resolver(client, store, blobs, vault, server_info, opts, None).await
}

/// Same as [`sync_with_recovery`], allowing tests to inject a custom [`QuickConnectResolver`].
///
/// # Errors
/// Returns [`ProtocolError`] on unrecoverable storage errors or untrusted TLS certificates.
pub async fn sync_with_recovery_and_resolver<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: &B,
    vault: &dyn VaultStore,
    server_info: &ServerInfo,
    opts: SyncRunOptions,
    qc_resolver: Option<&QuickConnectResolver>,
) -> Result<SyncRunResult, ProtocolError> {
    let mut info = server_info.clone();
    if client.username().is_none() && !info.username.trim().is_empty() {
        client.set_username(Some(info.username.clone()));
    }

    let Some(lease) = SyncLeaseGuard::acquire(store).await? else {
        let remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(0);
        return Ok(SyncRunResult {
            pushed_count: 0,
            remapped_ids: Vec::new(),
            updated_note_vers: Vec::new(),
            conflicts: Vec::new(),
            auto_merged_notes: Vec::new(),
            remaining_pending,
            pull: PullOutcome::DeferredPendingPush,
            outcome: SyncRunOutcome::Busy,
            roamed_host: None,
            updated_server_info: None,
        });
    };

    let mut pushed_count = 0usize;
    let mut remapped_ids = Vec::new();
    let mut updated_note_vers = Vec::new();
    let mut all_conflicts = Vec::new();
    let mut all_auto_merged = Vec::new();
    let mut roamed_host: Option<String> = None;
    let mut info_changed = false;
    let mut attempted_roam = false;

    // Warm SYNO.API.Info once up front so an offline host fails/roams once instead of once
    // inside push_once_inner and again inside pull_snapshot.
    if client.endpoint_info("SYNO.NoteStation.Note").is_none()
        && let Err(err) = client.query_api_info("all").await
    {
        if matches!(
            err,
            ProtocolError::UntrustedCertificate { .. } | ProtocolError::CertificatePinMismatch { .. }
        ) {
            return Err(err);
        }
        if is_pure_connect_or_timeout(&err) {
            attempted_roam = true;
            match re_resolve_with_resolver(client, &info, qc_resolver).await {
                Ok(new_host) => {
                    if lease.renew()? {
                        if let Some(changed) =
                            apply_roamed_host(client, &mut info, vault, &new_host)
                        {
                            roamed_host = Some(changed);
                            info_changed = true;
                        }
                        let _ = store.reset_sync_backoff();
                        let _ = client.query_api_info("all").await;
                    } else {
                        let remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(0);
                        return Ok(SyncRunResult {
                            pushed_count: 0,
                            remapped_ids,
                            updated_note_vers,
                            conflicts: all_conflicts,
                            auto_merged_notes: all_auto_merged,
                            remaining_pending,
                            pull: PullOutcome::DeferredPendingPush,
                            outcome: SyncRunOutcome::Busy,
                            roamed_host,
                            updated_server_info: info_changed.then_some(info),
                        });
                    }
                }
                Err(
                    roam_err @ (ProtocolError::UntrustedCertificate { .. }
                    | ProtocolError::CertificatePinMismatch { .. }),
                ) => {
                    return Err(roam_err);
                }
                Err(_) => {
                    let remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(0);
                    return Ok(SyncRunResult {
                        pushed_count: 0,
                        remapped_ids,
                        updated_note_vers,
                        conflicts: all_conflicts,
                        auto_merged_notes: all_auto_merged,
                        remaining_pending,
                        pull: PullOutcome::DeferredPendingPush,
                        outcome: SyncRunOutcome::Offline {
                            error: err.to_string(),
                        },
                        roamed_host: None,
                        updated_server_info: None,
                    });
                }
            }
        }
    }

    let engine = SyncEngine::new(client.clone())
        .with_username(info.username.clone())
        .with_sync_lease(lease.owner.clone(), SYNC_LEASE_TTL_SECS);
    let mut attempted_reauth = false;

    loop {
        if !lease.renew()? {
            let remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(0);
            return Ok(SyncRunResult {
                pushed_count,
                remapped_ids,
                updated_note_vers,
                conflicts: all_conflicts,
                auto_merged_notes: all_auto_merged,
                remaining_pending,
                pull: PullOutcome::DeferredPendingPush,
                outcome: SyncRunOutcome::Busy,
                roamed_host,
                updated_server_info: info_changed.then_some(info),
            });
        }
        let remaining_push = opts.max_push_steps.saturating_sub(pushed_count);
        let cycle_res = engine
            .sync_cycle_with_force_inner(
                store,
                blobs,
                opts.now_epoch,
                remaining_push,
                opts.force_retry,
            )
            .await;

        let (report, lease_lost) = match cycle_res {
            Ok(pair) => pair,
            Err(err) if err.is_network_error() => {
                if !attempted_roam {
                    attempted_roam = true;
                    match re_resolve_with_resolver(client, &info, qc_resolver).await {
                        Ok(new_host) => {
                            if !lease.renew()? {
                                let remaining_pending =
                                    store.pending_non_conflict_sync_len().unwrap_or(0);
                                return Ok(SyncRunResult {
                                    pushed_count,
                                    remapped_ids,
                                    updated_note_vers,
                                    conflicts: all_conflicts,
                                    auto_merged_notes: all_auto_merged,
                                    remaining_pending,
                                    pull: PullOutcome::DeferredPendingPush,
                                    outcome: SyncRunOutcome::Busy,
                                    roamed_host,
                                    updated_server_info: info_changed.then_some(info),
                                });
                            }
                            if let Some(changed) =
                                apply_roamed_host(client, &mut info, vault, &new_host)
                            {
                                roamed_host = Some(changed);
                                info_changed = true;
                            }
                            let _ = store.reset_sync_backoff();
                            let _ = client.query_api_info("all").await;
                            continue;
                        }
                        Err(
                            roam_err @ (ProtocolError::UntrustedCertificate { .. }
                            | ProtocolError::CertificatePinMismatch { .. }),
                        ) => {
                            return Err(roam_err);
                        }
                        Err(_) => {}
                    }
                }
                let remaining_pending = store.pending_non_conflict_sync_len().unwrap_or(0);
                return Ok(SyncRunResult {
                    pushed_count,
                    remapped_ids,
                    updated_note_vers,
                    conflicts: all_conflicts,
                    auto_merged_notes: all_auto_merged,
                    remaining_pending,
                    pull: PullOutcome::DeferredPendingPush,
                    outcome: SyncRunOutcome::Offline {
                        error: err.to_string(),
                    },
                    roamed_host,
                    updated_server_info: info_changed.then_some(info),
                });
            }
            Err(err) => return Err(err),
        };

        pushed_count += report.pushed_count;
        remapped_ids.extend(report.remapped_ids);
        updated_note_vers.extend(report.updated_note_vers);
        all_conflicts.extend(report.conflicts);
        all_auto_merged.extend(report.auto_merged_notes);

        if lease_lost {
            return Ok(SyncRunResult {
                pushed_count,
                remapped_ids,
                updated_note_vers,
                conflicts: all_conflicts,
                auto_merged_notes: all_auto_merged,
                remaining_pending: report.remaining_pending,
                pull: PullOutcome::DeferredPendingPush,
                outcome: SyncRunOutcome::Busy,
                roamed_host,
                updated_server_info: info_changed.then_some(info),
            });
        }

        if let Some(net_err) = report.network_error {
            if !attempted_roam {
                attempted_roam = true;
                match re_resolve_with_resolver(client, &info, qc_resolver).await {
                    Ok(new_host) => {
                        if !lease.renew()? {
                            return Ok(SyncRunResult {
                                pushed_count,
                                remapped_ids,
                                updated_note_vers,
                                conflicts: all_conflicts,
                                auto_merged_notes: all_auto_merged,
                                remaining_pending: report.remaining_pending,
                                pull: report.pull,
                                outcome: SyncRunOutcome::Busy,
                                roamed_host,
                                updated_server_info: info_changed.then_some(info),
                            });
                        }
                        if let Some(changed) =
                            apply_roamed_host(client, &mut info, vault, &new_host)
                        {
                            roamed_host = Some(changed);
                            info_changed = true;
                        }
                        let _ = store.reset_sync_backoff();
                        let _ = client.query_api_info("all").await;
                        continue;
                    }
                    Err(
                        roam_err @ (ProtocolError::UntrustedCertificate { .. }
                        | ProtocolError::CertificatePinMismatch { .. }),
                    ) => {
                        return Err(roam_err);
                    }
                    Err(_) => {}
                }
            }
            return Ok(SyncRunResult {
                pushed_count,
                remapped_ids,
                updated_note_vers,
                conflicts: all_conflicts,
                auto_merged_notes: all_auto_merged,
                remaining_pending: report.remaining_pending,
                pull: report.pull,
                outcome: SyncRunOutcome::Offline { error: net_err },
                roamed_host,
                updated_server_info: info_changed.then_some(info),
            });
        }

        // An expired session outranks a rejected push item: silent re-auth must run first.
        let session_expired = matches!(report.pull, PullOutcome::AuthRequired);
        if let Some(push_err) = report.push_error.filter(|_| !session_expired) {
            return Ok(SyncRunResult {
                pushed_count,
                remapped_ids,
                updated_note_vers,
                conflicts: all_conflicts,
                auto_merged_notes: all_auto_merged,
                remaining_pending: report.remaining_pending,
                pull: report.pull,
                outcome: SyncRunOutcome::PushDeferred { error: push_err },
                roamed_host,
                updated_server_info: info_changed.then_some(info),
            });
        }

        if session_expired {
            if !attempted_reauth {
                attempted_reauth = true;
                if let Ok(Some(secret)) = vault.load_secret(&info.username)
                    && !secret.is_empty()
                {
                    match AuthService
                        .silent_reauth(client, &info.username, &secret, info.did.clone())
                        .await
                    {
                        Ok(AuthOutcome::Authenticated(tokens)) => {
                            if !lease.renew()? {
                                return Ok(SyncRunResult {
                                    pushed_count,
                                    remapped_ids,
                                    updated_note_vers,
                                    conflicts: all_conflicts,
                                    auto_merged_notes: all_auto_merged,
                                    remaining_pending: report.remaining_pending,
                                    pull: report.pull,
                                    outcome: SyncRunOutcome::Busy,
                                    roamed_host,
                                    updated_server_info: info_changed.then_some(info),
                                });
                            }
                            info.sid = tokens.sid;
                            if tokens.did.is_some() {
                                info.did = tokens.did;
                            }
                            info.syno_token = tokens.syno_token;
                            info_changed = true;
                            let _ = vault.save_server_info(&info);
                            let _ = store.reset_sync_backoff();
                            continue;
                        }
                        Ok(AuthOutcome::OtpRequired { .. }) => {
                            return Ok(SyncRunResult {
                                pushed_count,
                                remapped_ids,
                                updated_note_vers,
                                conflicts: all_conflicts,
                                auto_merged_notes: all_auto_merged,
                                remaining_pending: report.remaining_pending,
                                pull: report.pull,
                                outcome: SyncRunOutcome::OtpRequired,
                                roamed_host,
                                updated_server_info: info_changed.then_some(info),
                            });
                        }
                        Err(
                            e @ (ProtocolError::UntrustedCertificate { .. }
                            | ProtocolError::CertificatePinMismatch { .. }),
                        ) => {
                            return Err(e);
                        }
                        Err(e) if e.is_network_error() => {
                            return Ok(SyncRunResult {
                                pushed_count,
                                remapped_ids,
                                updated_note_vers,
                                conflicts: all_conflicts,
                                auto_merged_notes: all_auto_merged,
                                remaining_pending: report.remaining_pending,
                                pull: report.pull,
                                outcome: SyncRunOutcome::Offline {
                                    error: e.to_string(),
                                },
                                roamed_host,
                                updated_server_info: info_changed.then_some(info),
                            });
                        }
                        Err(_) => {}
                    }
                }
            }
            return Ok(SyncRunResult {
                pushed_count,
                remapped_ids,
                updated_note_vers,
                conflicts: all_conflicts,
                auto_merged_notes: all_auto_merged,
                remaining_pending: report.remaining_pending,
                pull: report.pull,
                outcome: SyncRunOutcome::AuthRequired,
                roamed_host,
                updated_server_info: info_changed.then_some(info),
            });
        }

        let outcome = if let Some(first_conflict) = all_conflicts.first().cloned() {
            SyncRunOutcome::Conflict(first_conflict)
        } else {
            SyncRunOutcome::Completed
        };
        return Ok(SyncRunResult {
            pushed_count,
            remapped_ids,
            updated_note_vers,
            conflicts: all_conflicts,
            auto_merged_notes: all_auto_merged,
            remaining_pending: report.remaining_pending,
            pull: report.pull,
            outcome,
            roamed_host,
            updated_server_info: info_changed.then_some(info),
        });
    }
}

fn infer_prefers_https(info: &ServerInfo) -> bool {
    let host = info.host.trim();
    if host.starts_with("https://") {
        return true;
    }
    if host.starts_with("http://") {
        return false;
    }
    !info.server_input.trim().starts_with("http://")
}

fn collect_direct_roam_candidates(info: &ServerInfo, https: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |cand: String| {
        let trimmed = cand.trim().trim_end_matches('/').to_owned();
        if !trimmed.is_empty() && !out.contains(&trimmed) {
            out.push(trimmed);
        }
    };
    let input = info.server_input.trim();
    if !input.is_empty() {
        for c in build_direct_candidates(input, https) {
            push_unique(c);
        }
    }
    let host = info.host.trim().trim_end_matches('/').to_owned();
    if !host.is_empty() {
        push_unique(host);
    }
    out
}

fn apply_roamed_host(
    client: &SynoClient,
    info: &mut ServerInfo,
    vault: &dyn VaultStore,
    new_host: &str,
) -> Option<String> {
    let normalized = new_host.trim().trim_end_matches('/').to_owned();
    client.set_base_url(&normalized);
    if normalized != info.host.trim().trim_end_matches('/') {
        info.host = normalized.clone();
        let _ = vault.save_server_info(info);
        Some(normalized)
    } else {
        None
    }
}

pub(crate) fn is_pure_connect_or_timeout(err: &ProtocolError) -> bool {
    if !err.is_network_error() {
        return false;
    }
    let msg = err.to_string();
    !msg.contains("HTTP 4") && !msg.contains("invalid json")
}
