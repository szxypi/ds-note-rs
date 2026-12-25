//! Remote version history, sharing, and `SyncEngine::sync_cycle` tasks for [`DsNoteShell`].

use crate::error_ui::classify_sync_error;
use crate::i18n_ui::UiLocaleExt;
use crate::state::{ActiveModal, AppState};
use crate::views::shell::DsNoteShell;
use crate::views::shell_sync::ArcVaultPinStore;
use ds_sync::api::SynoClient;
use ds_sync::auth::{AuthOutcome, AuthService};
use ds_sync::endpoints::{NoteApi, ShareApi};
use ds_sync::engine::PullOutcome;
use ds_sync::recovery::{SyncRunOptions, SyncRunOutcome, SyncRunResult, sync_with_recovery};
use ds_sync::tls::TofuCertVerifier;
use ds_types::id::ObjectId;
use ds_types::models::{Note, PermissionLevel, ShareSettings};
use ds_types::sync_types::{LoginState, SyncStatus, TlsPinRecord};
use ds_types::{BlobStore, NoteStore, ProtocolError, VaultStore};
use gpui::{Context, WeakEntity};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncTrigger {
    Auto,
    Manual,
    Recovery,
}

const OFFLINE_PROBE_DELAYS_SECS: [i64; 6] = [5, 10, 15, 20, 30, 60];

/// Returns the backoff delay (in seconds) before the next offline reachability probe.
#[must_use]
pub(crate) fn compute_offline_probe_delay_secs(consecutive_failures: u32) -> i64 {
    let idx = (consecutive_failures as usize).min(OFFLINE_PROBE_DELAYS_SECS.len() - 1);
    OFFLINE_PROBE_DELAYS_SECS[idx]
}

async fn run_batched_recovery_sync<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: &B,
    vault: &dyn VaultStore,
    server_info: &ds_types::sync_types::ServerInfo,
    trigger: SyncTrigger,
) -> Result<SyncRunResult, ProtocolError> {
    const MAX_BATCHES: usize = 16;
    const BATCH_SIZE: usize = 1_000;

    if matches!(trigger, SyncTrigger::Manual | SyncTrigger::Recovery) {
        let _ = store.reset_sync_backoff();
    }

    let mut info = server_info.clone();
    let mut total_pushed = 0usize;
    let mut all_remapped = Vec::new();
    let mut all_vers = Vec::new();
    let mut all_conflicts = Vec::new();
    let mut all_auto_merged = Vec::new();
    let mut roamed_host = None;
    let mut updated_server_info = None;
    let mut seen_conflict_keys: std::collections::HashSet<(ObjectId, String)> =
        std::collections::HashSet::new();

    for batch_idx in 0..MAX_BATCHES {
        let now = chrono::Utc::now().timestamp();
        let force = trigger != SyncTrigger::Auto;
        let step = match sync_with_recovery(
            client,
            store,
            blobs,
            vault,
            &info,
            SyncRunOptions {
                now_epoch: now,
                max_push_steps: BATCH_SIZE,
                force_retry: force,
            },
        )
        .await
        {
            Ok(res) => res,
            Err(err) => {
                return Err(err);
            }
        };

        total_pushed += step.pushed_count;
        all_remapped.extend(step.remapped_ids);
        all_vers.extend(step.updated_note_vers);
        all_conflicts.extend(step.conflicts.iter().cloned());
        all_auto_merged.extend(step.auto_merged_notes);
        if let Some(rh) = step.roamed_host {
            roamed_host = Some(rh);
        }
        if let Some(upd) = step.updated_server_info {
            info = upd.clone();
            updated_server_info = Some(upd);
        }

        if matches!(step.outcome, SyncRunOutcome::Busy) {
            return Ok(SyncRunResult {
                pushed_count: total_pushed,
                remapped_ids: all_remapped,
                updated_note_vers: all_vers,
                conflicts: all_conflicts,
                auto_merged_notes: all_auto_merged,
                remaining_pending: step.remaining_pending,
                pull: step.pull,
                outcome: SyncRunOutcome::Busy,
                roamed_host,
                updated_server_info,
            });
        }

        let mut saw_repeated_conflict = false;
        for c in &step.conflicts {
            if !seen_conflict_keys.insert((c.note_id.clone(), c.server_ver.clone())) {
                saw_repeated_conflict = true;
            }
        }
        let should_continue = matches!(
            step.outcome,
            SyncRunOutcome::Completed | SyncRunOutcome::Conflict(_)
        ) && !matches!(step.pull, PullOutcome::Completed(_))
            && !saw_repeated_conflict
            && step.remaining_pending > 0
            && (step.pushed_count > 0 || !step.conflicts.is_empty());
        if !should_continue || batch_idx + 1 == MAX_BATCHES {
            let final_outcome = if matches!(step.outcome, SyncRunOutcome::Completed)
                && let Some(first_conflict) = all_conflicts.first().cloned()
            {
                SyncRunOutcome::Conflict(first_conflict)
            } else {
                step.outcome
            };
            return Ok(SyncRunResult {
                pushed_count: total_pushed,
                remapped_ids: all_remapped,
                updated_note_vers: all_vers,
                conflicts: all_conflicts,
                auto_merged_notes: all_auto_merged,
                remaining_pending: step.remaining_pending,
                pull: step.pull,
                outcome: final_outcome,
                roamed_host,
                updated_server_info,
            });
        }
    }

    unreachable!("loop always returns before exhausting MAX_BATCHES")
}

impl DsNoteShell {
    /// Fetches local snapshots from SQLite and (when online & synced) server revisions
    /// via `SYNO.NoteStation.Note.Version` (`UI-14`).
    pub fn fetch_note_versions(&mut self, note_id: ObjectId, cx: &mut Context<Self>) {
        let local_snaps = self
            .state
            .sqlite_store
            .as_ref()
            .and_then(|s| s.list_local_note_versions(&note_id, 30).ok())
            .unwrap_or_default();
        let first_local_key = local_snaps.first().map(|s| format!("local:{}", s.id));
        if local_snaps.is_empty() {
            self.state.local_version_cache.remove(&note_id);
        } else {
            crate::state_nav::insert_bounded_aux(
                &mut self.state.local_version_cache,
                note_id.clone(),
                local_snaps,
            );
        }

        self.dialog_ui.selected_version_id = None;
        self.dialog_ui.version_history_error = None;
        self.dialog_ui.version_preview_error = None;
        self.dialog_ui.version_preview_loading = false;

        let note_opt = self.state.note_store.get_note(&note_id).ok();
        let is_synced_remote = note_opt
            .as_ref()
            .is_some_and(|n| n.remote_object_id.is_some() || !n.object_id.is_local());
        let client = if is_synced_remote && !self.state.offline_demo_mode {
            self.ensure_sync_client()
        } else {
            None
        };
        let Some(client) = client else {
            self.dialog_ui.version_history_loading = false;
            self.dialog_ui.selected_version_id = first_local_key;
            cx.notify();
            return;
        };

        let remote_id = note_opt
            .and_then(|n| n.remote_object_id)
            .unwrap_or_else(|| note_id.clone());
        self.dialog_ui.version_history_loading = true;
        cx.notify();

        let rt = self.state.tokio_rt.clone();
        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                NoteApi
                    .version_list(&client, remote_id.as_str(), 50)
                    .await
                    .map(|r| r.versions)
                    .map_err(|e| e.to_string())
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |shell, cx| {
                if !matches!(
                    shell.state.active_modal,
                    Some(ActiveModal::VersionHistory(ref open_id)) if open_id == &note_id
                ) {
                    return;
                }
                shell.dialog_ui.version_history_loading = false;
                match res {
                    Ok(versions) => {
                        shell.dialog_ui.version_history_error = None;
                        let first_remote_key = versions.first().map(|v| {
                            if v.version.trim().is_empty() {
                                v.id.clone()
                            } else {
                                v.version.clone()
                            }
                        });
                        crate::state_nav::insert_bounded_aux(
                            &mut shell.state.version_cache,
                            note_id.clone(),
                            versions,
                        );
                        if let Some(key) = first_remote_key {
                            shell.dialog_ui.selected_version_id = Some(key.clone());
                            shell.fetch_version_preview(note_id, key, cx);
                            return;
                        }
                        shell.dialog_ui.selected_version_id = first_local_key;
                    }
                    Err(err) => {
                        tracing::warn!(
                            note = %note_id,
                            error = %err,
                            "failed to fetch DSM note version history"
                        );
                        shell.dialog_ui.version_history_error = Some(err);
                        if shell.dialog_ui.selected_version_id.is_none() {
                            shell.dialog_ui.selected_version_id = first_local_key;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Fetches the content of a specific remote version so the History modal can diff real body text.
    pub fn fetch_version_preview(
        &mut self,
        note_id: ObjectId,
        ver_key: String,
        cx: &mut Context<Self>,
    ) {
        if ver_key.starts_with("local:") {
            self.dialog_ui.version_preview_loading = false;
            self.dialog_ui.version_preview_error = None;
            cx.notify();
            return;
        }
        if self
            .state
            .version_content_cache
            .contains_key(&(note_id.clone(), ver_key.clone()))
        {
            self.dialog_ui.version_preview_loading = false;
            self.dialog_ui.version_preview_error = None;
            cx.notify();
            return;
        }
        let Some(client) = self.ensure_sync_client() else {
            self.dialog_ui.version_preview_loading = false;
            cx.notify();
            return;
        };
        let remote_id = self
            .state
            .note_store
            .get_note(&note_id)
            .ok()
            .and_then(|n| n.remote_object_id)
            .unwrap_or_else(|| note_id.clone());
        self.dialog_ui.version_preview_loading = true;
        self.dialog_ui.version_preview_error = None;
        cx.notify();

        let ver_req = ver_key.clone();
        let rt = self.state.tokio_rt.clone();
        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                NoteApi
                    .get_version(&client, remote_id.as_str(), &ver_req)
                    .await
                    .map_err(|e| e.to_string())
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |shell, cx| {
                if shell.dialog_ui.selected_version_id.as_deref() != Some(ver_key.as_str()) {
                    return;
                }
                shell.dialog_ui.version_preview_loading = false;
                match res {
                    Ok(ver_note) => {
                        shell.dialog_ui.version_preview_error = None;
                        crate::state_nav::insert_bounded_aux(
                            &mut shell.state.version_content_cache,
                            (note_id, ver_key),
                            ver_note,
                        );
                    }
                    Err(err) => {
                        tracing::warn!(
                            note = %note_id,
                            ver = %ver_key,
                            error = %err,
                            "failed to fetch remote version content preview"
                        );
                        shell.dialog_ui.version_preview_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Restores or copies either a local snapshot (`local:<id>`) or a remote DSM version.
    pub fn restore_note_version(
        &mut self,
        note_id: ObjectId,
        ver_id: String,
        as_copy: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(raw_snap_id) = ver_id.strip_prefix("local:") {
            let Ok(snap_id) = raw_snap_id.parse::<i64>() else {
                self.show_toast(
                    self.state
                        .locale
                        .pick("Invalid local snapshot ID", "无效的本地快照 ID"),
                    true,
                    cx,
                );
                return;
            };
            let snap_opt = self
                .state
                .sqlite_store
                .as_ref()
                .and_then(|s| s.get_local_note_version(snap_id).ok().flatten())
                .or_else(|| {
                    self.state
                        .local_version_cache
                        .get(&note_id)
                        .and_then(|list| list.iter().find(|v| v.id == snap_id).cloned())
                });
            let Some(snap) = snap_opt else {
                self.show_toast(
                    self.state
                        .locale
                        .pick("Local snapshot not found", "未找到该本地快照"),
                    true,
                    cx,
                );
                return;
            };
            if as_copy {
                let mut src = match self.state.note_store.get_note(&note_id) {
                    Ok(n) => n,
                    Err(e) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Failed to copy snapshot",
                            "复制本地快照失败",
                            &e.to_string(),
                            self.state.locale,
                        );
                        self.show_toast(msg, true, cx);
                        return;
                    }
                };
                src.title = snap.title;
                src.content = snap.content;
                src.brief = snap.brief;
                src.encrypt = snap.encrypt;
                let label = format!("local-{snap_id}");
                match create_copied_version_note(&mut self.state, Some(src), &label) {
                    Ok(_) => {
                        self.state.active_modal = None;
                        self.sync_editor_inputs_to_active_note(cx);
                        self.schedule_auto_sync(cx);
                        self.show_toast(
                            self.state.locale.pick(
                                "Copied local snapshot to new note",
                                "已将本地快照存为新笔记",
                            ),
                            false,
                            cx,
                        );
                    }
                    Err(err) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Failed to copy snapshot",
                            "复制本地快照失败",
                            &err,
                            self.state.locale,
                        );
                        self.show_toast_with_detail(msg, true, Some(err), cx);
                    }
                }
            } else {
                match apply_restored_local_snapshot(&mut self.state, &note_id, &snap) {
                    Ok(()) => {
                        crate::views::note_popout::close_popouts_for_note(note_id.as_str(), cx);
                        self.state.active_modal = None;
                        self.sync_editor_inputs_to_active_note(cx);
                        self.schedule_auto_sync(cx);
                        self.show_toast(
                            self.state
                                .locale
                                .pick("Restored local snapshot", "已恢复本地快照"),
                            false,
                            cx,
                        );
                    }
                    Err(err) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Failed to restore snapshot",
                            "恢复本地快照失败",
                            &err,
                            self.state.locale,
                        );
                        self.show_toast_with_detail(msg, true, Some(err), cx);
                    }
                }
            }
            return;
        }

        let Some(client) = self.ensure_sync_client() else {
            self.show_toast(
                self.state.locale.pick(
                    "Connect to Synology DSM to restore or copy a historical version",
                    "请先连接群晖 NAS 再恢复或复制历史版本",
                ),
                true,
                cx,
            );
            return;
        };
        let remote_id = self
            .state
            .note_store
            .get_note(&note_id)
            .ok()
            .and_then(|n| n.remote_object_id)
            .unwrap_or_else(|| note_id.clone());
        let rt = self.state.tokio_rt.clone();
        let ver_clone = ver_id.clone();
        let short_ver: String = ver_id.chars().take(7).collect();
        if as_copy {
            let cached = self
                .state
                .version_content_cache
                .get(&(note_id.clone(), ver_id.clone()))
                .cloned();
            let bg = cx.background_executor().spawn(async move {
                if let Some(note) = cached {
                    return Ok(note);
                }
                rt.block_on(async move {
                    NoteApi
                        .get_version(&client, remote_id.as_str(), &ver_clone)
                        .await
                        .map_err(|e| e.to_string())
                })
            });
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                let res = bg.await;
                let _ = this.update(cx, |shell, cx| match res {
                    Ok(mut src) => {
                        src.object_id = note_id.clone();
                        match create_copied_version_note(&mut shell.state, Some(src), &short_ver) {
                            Ok(_) => {
                                shell.state.active_modal = None;
                                shell.sync_editor_inputs_to_active_note(cx);
                                shell.schedule_auto_sync(cx);
                                shell.show_toast(
                                    shell.state.locale.pick(
                                        "Copied historical version to new note",
                                        "已将历史版本存为新笔记",
                                    ),
                                    false,
                                    cx,
                                );
                            }
                            Err(err) => {
                                let msg = crate::error_ui::localize_error_with_context(
                                    "Failed to copy version",
                                    "复制历史版本失败",
                                    &err,
                                    shell.state.locale,
                                );
                                shell.show_toast_with_detail(msg, true, Some(err), cx);
                            }
                        }
                    }
                    Err(err) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Failed to copy version",
                            "复制历史版本失败",
                            &err,
                            shell.state.locale,
                        );
                        shell.show_toast_with_detail(msg, true, Some(err), cx);
                    }
                });
            })
            .detach();
            return;
        }
        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                NoteApi
                    .version_restore(&client, remote_id.as_str(), &ver_clone)
                    .await
                    .map_err(|e| e.to_string())?;
                NoteApi
                    .get(&client, remote_id.as_str())
                    .await
                    .map_err(|e| e.to_string())
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |shell, cx| match res {
                Ok(server_note) => {
                    apply_restored_server_note(&mut shell.state, &note_id, server_note);
                    shell.state.version_cache.remove(&note_id);
                    shell
                        .state
                        .version_content_cache
                        .retain(|(nid, _), _| nid != &note_id);
                    crate::views::note_popout::close_popouts_for_note(note_id.as_str(), cx);
                    shell.state.active_modal = None;
                    shell.sync_editor_inputs_to_active_note(cx);
                    shell.show_toast(
                        shell
                            .state
                            .locale
                            .pick("Restored historical version", "已恢复历史版本"),
                        false,
                        cx,
                    );
                }
                Err(err) => {
                    let msg = crate::error_ui::localize_error_with_context(
                        "Failed to restore version",
                        "恢复历史版本失败",
                        &err,
                        shell.state.locale,
                    );
                    shell.show_toast_with_detail(msg, true, Some(err), cx);
                }
            });
        })
        .detach();
    }

    /// Loads or updates public share link & permission via `ShareApi` (`UI-15`).
    pub fn sync_share_settings(
        &mut self,
        note_id: ObjectId,
        toggle_perm: bool,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .state
            .share_cache
            .get(&note_id)
            .cloned()
            .unwrap_or_default();
        let next_perm = if toggle_perm {
            match current.public_perm {
                PermissionLevel::Ro => PermissionLevel::Rw,
                PermissionLevel::Rw => PermissionLevel::Ro,
            }
        } else {
            current.public_perm
        };
        let Some(client) = self.ensure_sync_client() else {
            let mut updated = current;
            updated.public_perm = next_perm;
            crate::state_nav::insert_bounded_aux(&mut self.state.share_cache, note_id, updated);
            cx.notify();
            return;
        };
        let remote_id = self
            .state
            .note_store
            .get_note(&note_id)
            .ok()
            .and_then(|n| n.remote_object_id)
            .unwrap_or_else(|| note_id.clone());
        let rt = self.state.tokio_rt.clone();
        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                if toggle_perm {
                    ShareApi
                        .set_public_perm(&client, remote_id.as_str(), next_perm)
                        .await
                        .map_err(|e| e.to_string())?;
                    let link = ShareApi
                        .public_link(&client, remote_id.as_str())
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok::<_, String>((link, None))
                } else {
                    let link = ShareApi
                        .public_link(&client, remote_id.as_str())
                        .await
                        .map_err(|e| e.to_string())?;
                    let perm = ShareApi
                        .get_permission(&client, remote_id.as_str())
                        .await
                        .ok();
                    Ok((link, perm))
                }
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |shell, cx| {
                let existing: ShareSettings = shell
                    .state
                    .share_cache
                    .get(&note_id)
                    .cloned()
                    .unwrap_or_default();
                match apply_share_settings_result(existing, next_perm, res) {
                    Ok(updated) => {
                        shell.dialog_ui.public_share_rw =
                            updated.public_perm == PermissionLevel::Rw;
                        crate::state_nav::insert_bounded_aux(
                            &mut shell.state.share_cache,
                            note_id,
                            updated,
                        );
                        cx.notify();
                    }
                    Err(err) => {
                        shell.dialog_ui.public_share_rw = shell
                            .state
                            .share_cache
                            .get(&note_id)
                            .is_some_and(|s| s.public_perm == PermissionLevel::Rw);
                        let msg = crate::error_ui::localize_error_with_context(
                            "Share settings update failed",
                            "更新共享设置失败",
                            &err,
                            shell.state.locale,
                        );
                        shell.show_toast_with_detail(msg, true, Some(err), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn ensure_sync_client(&mut self) -> Option<SynoClient> {
        let info = self.state.server_info.as_ref()?;
        if let Some(c) = self.state.sync_client.clone() {
            if c.base_url() != info.host.trim().trim_end_matches('/') && !info.host.is_empty() {
                c.set_base_url(&info.host);
            }
            if c.username().is_none() && !info.username.is_empty() {
                c.set_username(Some(info.username.clone()));
            }
            if c.sid().as_deref() != Some(info.sid.as_str()) {
                c.set_sid(Some(info.sid.clone()));
            }
            c.set_did(info.did.clone());
            c.set_syno_token(info.syno_token.clone());
            return Some(c);
        }
        let verifier = Arc::new(TofuCertVerifier::new(
            Arc::new(ArcVaultPinStore(self.state.vault_store.clone())),
            None,
        ));
        let client = SynoClient::new(&info.host, verifier).ok()?;
        client.set_sid(Some(info.sid.clone()));
        client.set_did(info.did.clone());
        client.set_syno_token(info.syno_token.clone());
        if !info.username.is_empty() {
            client.set_username(Some(info.username.clone()));
        }
        self.state.sync_client = Some(client.clone());
        Some(client)
    }

    /// Schedules a 2000ms debounced background push+pull sync after local mutations.
    pub fn schedule_auto_sync(&mut self, cx: &mut Context<Self>) {
        self.schedule_auto_sync_with_delay(2000, cx);
    }

    /// Schedules a debounced background push+pull sync after `delay_ms`.
    pub fn schedule_auto_sync_with_delay(&mut self, delay_ms: u64, cx: &mut Context<Self>) {
        if self.state.offline_demo_mode
            || self.state.server_info.is_none()
            || self.state.login_state.is_auth_blocked()
        {
            return;
        }
        self.state.refresh_pending_sync_count();
        self.auto_sync_debounce_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.auto_sync_debounce_task = None;
                if shell.sync_in_flight {
                    shell.sync_queued_after_inflight = true;
                } else {
                    shell.trigger_sync(cx);
                }
            });
        }));
    }

    /// Opens the friendly sync diagnostics modal for the current or provided error.
    pub(crate) fn open_sync_error_modal(&mut self, fallback_raw: &str, cx: &mut Context<Self>) {
        let fe = self
            .last_sync_error
            .clone()
            .unwrap_or_else(|| classify_sync_error(fallback_raw, self.state.locale));
        self.state.active_modal = Some(ActiveModal::SyncError {
            title: fe.title,
            hint: fe.hint,
            detail: fe.raw_detail,
            auth_required: fe.auth_required,
        });
        cx.notify();
    }

    /// Triggers a background/auto pull-after-push sync cycle.
    pub fn trigger_sync(&mut self, cx: &mut Context<Self>) {
        self.trigger_sync_inner(SyncTrigger::Auto, cx);
    }

    /// Triggers a manual sync cycle, immediately retrying any queued items in backoff.
    pub fn trigger_sync_manual(&mut self, cx: &mut Context<Self>) {
        self.trigger_sync_inner(SyncTrigger::Manual, cx);
    }

    /// Triggers a recovery sync cycle immediately after connectivity returns.
    pub fn trigger_sync_recovery(&mut self, cx: &mut Context<Self>) {
        self.trigger_sync_inner(SyncTrigger::Recovery, cx);
    }

    fn apply_shell_push_remaps(&mut self, remapped: &[(ObjectId, ObjectId)]) {
        for (old_id, new_id) in remapped {
            if old_id == new_id {
                continue;
            }
            if self.notified_todos.remove(old_id) {
                self.notified_todos.insert(new_id.clone());
            }
            if self.hydrating_encrypted_notes.remove(old_id) {
                self.hydrating_encrypted_notes.insert(new_id.clone());
            }
            if self.pending_todo_ids.remove(old_id) {
                self.pending_todo_ids.insert(new_id.clone());
            }
        }
    }

    fn trigger_sync_inner(&mut self, trigger: SyncTrigger, cx: &mut Context<Self>) {
        if self.sync_in_flight {
            if trigger != SyncTrigger::Recovery {
                self.sync_queued_after_inflight = true;
            }
            return;
        }
        if !self.is_todo_composing(cx) {
            self.flush_pending_todo_saves();
        }
        if !self.is_editor_composing(cx) {
            self.md_preview_debounce_task = None;
            let active_has_conflict = self.state.active_note.as_ref().is_some_and(|n| {
                self.state
                    .note_store
                    .get_sync_conflict_for_note(&n.object_id)
                    .ok()
                    .flatten()
                    .is_some()
            });
            if !active_has_conflict
                && self.state.editor_dirty
                && self.state.is_active_note_editable()
            {
                let _ = self.state.save_active_note();
            }
        }
        if self.state.offline_demo_mode || self.state.server_info.is_none() {
            self.state.sync_status = SyncStatus::Synced {
                timestamp: chrono::Utc::now().timestamp(),
            };
            if trigger == SyncTrigger::Manual {
                self.show_toast(
                    self.state.locale.pick(
                        "Local store synced (offline mode)",
                        "本地存储已保存 (离线模式)",
                    ),
                    false,
                    cx,
                );
            }
            return;
        }
        if self.state.login_state.is_auth_blocked() && trigger != SyncTrigger::Manual {
            return;
        }

        let Some(server_info) = self.state.server_info.clone() else {
            return;
        };
        let Some(client) = self.ensure_sync_client() else {
            return;
        };
        if !try_acquire_sync_flag(&mut self.sync_in_flight) {
            return;
        }
        self.sync_queued_after_inflight = false;
        self.state.sync_status = SyncStatus::Syncing {
            progress_pct: 30,
            message: self
                .state
                .locale
                .pick(
                    "Syncing with Synology NAS...",
                    "正在与 Synology NAS 同步...",
                )
                .to_owned(),
        };
        cx.notify();

        let rt = self.state.tokio_rt.clone();
        let sqlite = self.state.sqlite_store.clone();
        let blobs = self.state.fs_blobs.clone();
        let demo = self.state.demo_store.clone();
        let vault = self.state.vault_store.clone();

        let bg_handle = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                if let (Some(s), Some(b)) = (sqlite, blobs) {
                    run_batched_recovery_sync(
                        &client,
                        s.as_ref(),
                        b.as_ref(),
                        vault.as_ref(),
                        &server_info,
                        trigger,
                    )
                    .await
                } else if let Some(d) = demo {
                    run_batched_recovery_sync(
                        &client,
                        d.as_ref(),
                        d.as_ref(),
                        vault.as_ref(),
                        &server_info,
                        trigger,
                    )
                    .await
                } else {
                    Err(ProtocolError::Storage("No store attached".to_owned()))
                }
            })
        });

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let outcome: Result<SyncRunResult, ProtocolError> = bg_handle.await;
            let _ = this.update(cx, |shell, cx| {
                shell.sync_in_flight = false;
                let mut completed_cleanly = false;
                match outcome {
                    Ok(res) => {
                        if let Some(upd_info) = res.updated_server_info {
                            if let Some(c) = &shell.state.sync_client {
                                c.set_base_url(&upd_info.host);
                                c.set_sid(Some(upd_info.sid.clone()));
                                c.set_did(upd_info.did.clone());
                                c.set_syno_token(upd_info.syno_token.clone());
                            }
                            shell.state.server_info = Some(upd_info);
                        }
                        if !res.remapped_ids.is_empty() || !res.updated_note_vers.is_empty() {
                            let composing = shell.is_editor_composing(cx);
                            let active_dirty_id = (shell.state.editor_dirty || composing)
                                .then(|| {
                                    shell
                                        .state
                                        .active_note
                                        .as_ref()
                                        .map(|n| n.object_id.clone())
                                })
                                .flatten();
                            let filtered_vers: Vec<_> = if let Some(ref aid) = active_dirty_id
                                && res.auto_merged_notes.contains(aid)
                            {
                                shell.state.active_diverged_from_server = true;
                                res.updated_note_vers
                                    .iter()
                                    .filter(|(nid, _)| nid != aid)
                                    .cloned()
                                    .collect()
                            } else {
                                res.updated_note_vers.clone()
                            };
                            shell
                                .state
                                .apply_push_updates(&res.remapped_ids, &filtered_vers);
                            shell.apply_shell_push_remaps(&res.remapped_ids);
                        }

                        match res.outcome {
                            SyncRunOutcome::Completed => {
                                completed_cleanly = true;
                                shell.was_offline = false;
                                shell.consecutive_offline_probes = 0;
                                shell.last_sync_error = None;
                                match res.pull {
                                    PullOutcome::Completed(stats) => {
                                        shell.state.sync_status = SyncStatus::Synced {
                                            timestamp: chrono::Utc::now().timestamp(),
                                        };
                                        shell.reconcile_post_pull(cx);
                                        if trigger != SyncTrigger::Auto
                                            || res.pushed_count > 0
                                            || stats.notes_fetched > 0
                                            || !res.auto_merged_notes.is_empty()
                                            || res.roamed_host.is_some()
                                        {
                                            let prefix = if res.roamed_host.is_some() {
                                                shell.state.locale.pick(
                                                    "Synced via new address",
                                                    "已切换地址并同步",
                                                )
                                            } else {
                                                shell.state.locale.pick("Synced", "同步完成")
                                            };
                                            let merged_suffix = if res.auto_merged_notes.is_empty() {
                                                String::new()
                                            } else if shell.state.locale.is_cjk_zh() {
                                                format!(
                                                    "，自动合并 {} 篇",
                                                    res.auto_merged_notes.len()
                                                )
                                            } else {
                                                format!(
                                                    ", merged {}",
                                                    res.auto_merged_notes.len()
                                                )
                                            };
                                            shell.show_toast(
                                                format!(
                                                    "{prefix} (↑{} ↓{}{merged_suffix})",
                                                    res.pushed_count, stats.notes_fetched
                                                ),
                                                false,
                                                cx,
                                            );
                                        }
                                    }
                                    PullOutcome::DeferredPendingPush
                                    | PullOutcome::AuthRequired => {
                                        shell.cancel_async_note_list_load();
                                        shell.state.refresh_all();
                                        shell.reload_active_if_auto_merged(
                                            &res.auto_merged_notes,
                                            cx,
                                        );
                                        shell.state.sync_status = SyncStatus::Idle;
                                    }
                                }
                            }
                            SyncRunOutcome::Busy => {
                                if res.pushed_count > 0
                                    || !res.auto_merged_notes.is_empty()
                                    || !res.conflicts.is_empty()
                                {
                                    shell.cancel_async_note_list_load();
                                    shell.state.refresh_all();
                                    shell.reload_active_if_auto_merged(&res.auto_merged_notes, cx);
                                    if shell.state.active_modal.is_none()
                                        && let Some(first_conflict) = res.conflicts.first().cloned()
                                    {
                                        shell.state.active_modal =
                                            Some(ActiveModal::Conflict(first_conflict));
                                    }
                                }
                                shell.state.sync_status = SyncStatus::Idle;
                                shell.sync_queued_after_inflight = false;
                                if !shell.was_offline && !shell.state.login_state.is_auth_blocked() {
                                    shell.schedule_auto_sync_with_delay(3000, cx);
                                }
                            }
                            SyncRunOutcome::Offline { error } => {
                                if !res.auto_merged_notes.is_empty() {
                                    shell.cancel_async_note_list_load();
                                    shell.state.refresh_all();
                                    shell.reload_active_if_auto_merged(&res.auto_merged_notes, cx);
                                }
                                shell.was_offline = true;
                                shell.last_recovery_probe_at = chrono::Utc::now().timestamp();
                                let fe = classify_sync_error(&error, shell.state.locale);
                                shell.last_sync_error = Some(fe);
                                shell.state.refresh_pending_sync_count();
                                let pending_count = res
                                    .remaining_pending
                                    .max(shell.state.pending_sync_count);
                                shell.state.sync_status = SyncStatus::Offline {
                                    pending_count,
                                    message: error,
                                };
                                if trigger == SyncTrigger::Manual {
                                    shell.show_toast(
                                        shell.state.locale.pick(
                                            "NAS unreachable; edits saved offline and will auto-sync on reconnect",
                                            "NAS 当前不可达，修改已本地保存，连网后将自动同步",
                                        ),
                                        false,
                                        cx,
                                    );
                                }
                            }
                            SyncRunOutcome::Conflict(conflict) => {
                                shell.was_offline = false;
                                shell.consecutive_offline_probes = 0;
                                shell.last_sync_error = None;
                                if matches!(res.pull, PullOutcome::Completed(_)) {
                                    shell.reconcile_post_pull(cx);
                                } else {
                                    shell.cancel_async_note_list_load();
                                    shell.state.refresh_all();
                                    shell.reload_active_if_auto_merged(&res.auto_merged_notes, cx);
                                }
                                shell.state.sync_status = SyncStatus::Idle;
                                let newly_quarantined = !res.conflicts.is_empty();
                                if shell.state.active_modal.is_none()
                                    && (trigger == SyncTrigger::Manual || newly_quarantined)
                                {
                                    shell.state.active_modal =
                                        Some(ActiveModal::Conflict(conflict));
                                }
                                if res.conflicts.len() > 1 {
                                    let msg = if shell.state.locale.is_cjk_zh() {
                                        format!(
                                            "其余笔记已同步，发现 {} 篇冲突待处理",
                                            res.conflicts.len()
                                        )
                                    } else {
                                        format!(
                                            "Other notes synced; {} conflicts need review",
                                            res.conflicts.len()
                                        )
                                    };
                                    shell.show_toast(msg, true, cx);
                                }
                            }
                            SyncRunOutcome::AuthRequired => {
                                if !res.auto_merged_notes.is_empty() {
                                    shell.cancel_async_note_list_load();
                                    shell.state.refresh_all();
                                    shell.reload_active_if_auto_merged(&res.auto_merged_notes, cx);
                                }
                                let fe = classify_sync_error(
                                    "Session expired (code 105)",
                                    shell.state.locale,
                                );
                                shell.last_sync_error = Some(fe.clone());
                                if let Some(info) = shell.state.server_info.clone() {
                                    shell.login_ui.prefill_from_server(&info, cx);
                                }
                                shell.state.login_state = LoginState::PwdChange;
                                shell.state.active_modal =
                                    Some(ActiveModal::Login { is_relogin: true });
                                shell.state.sync_status = SyncStatus::Error {
                                    code: Some(105),
                                    message: fe.title,
                                    auth_required: true,
                                };
                            }
                            SyncRunOutcome::OtpRequired => {
                                if !res.auto_merged_notes.is_empty() {
                                    shell.cancel_async_note_list_load();
                                    shell.state.refresh_all();
                                    shell.reload_active_if_auto_merged(&res.auto_merged_notes, cx);
                                }
                                let fe = classify_sync_error(
                                    "OTP verification required (code 403)",
                                    shell.state.locale,
                                );
                                shell.last_sync_error = Some(fe.clone());
                                if let Some(info) = shell.state.server_info.clone() {
                                    shell.login_ui.prefill_from_server(&info, cx);
                                }
                                shell.state.login_state = LoginState::OtpRequired;
                                shell.state.active_modal =
                                    Some(ActiveModal::Login { is_relogin: true });
                                shell.state.sync_status = SyncStatus::Error {
                                    code: Some(403),
                                    message: fe.title,
                                    auth_required: true,
                                };
                            }
                            SyncRunOutcome::PushDeferred { error } => {
                                if matches!(res.pull, PullOutcome::Completed(_)) {
                                    shell.reconcile_post_pull(cx);
                                } else if !res.auto_merged_notes.is_empty() {
                                    shell.cancel_async_note_list_load();
                                    shell.state.refresh_all();
                                    shell.reload_active_if_auto_merged(&res.auto_merged_notes, cx);
                                }
                                shell.was_offline = false;
                                shell.consecutive_offline_probes = 0;
                                let fe = classify_sync_error(&error, shell.state.locale);
                                shell.last_sync_error = Some(fe.clone());
                                shell.state.sync_status = SyncStatus::Error {
                                    code: None,
                                    message: fe.title.clone(),
                                    auth_required: fe.auth_required,
                                };
                                if trigger == SyncTrigger::Manual {
                                    shell.show_toast_with_detail(
                                        fe.title,
                                        true,
                                        Some(fe.raw_detail),
                                        cx,
                                    );
                                }
                            }
                        }
                    }
                    Err(ProtocolError::CertificatePinMismatch {
                        host_port,
                        expected_fingerprint,
                        actual_fingerprint,
                    }) => {
                        shell.state.pending_tls_pin = None;
                        shell.state.pending_tls_mismatch =
                            Some(crate::state_types::TlsPinMismatchAlert {
                                host_port: host_port.clone(),
                                expected_fingerprint,
                                actual_fingerprint,
                            });
                        if let Some(info) = shell.state.server_info.clone() {
                            shell.login_ui.prefill_from_server(&info, cx);
                        }
                        shell.state.active_modal = Some(ActiveModal::Login { is_relogin: true });
                        let raw = format!("TLS certificate pin mismatch for {host_port}");
                        let fe = classify_sync_error(&raw, shell.state.locale);
                        shell.last_sync_error = Some(fe.clone());
                        shell.state.sync_status = SyncStatus::Error {
                            code: None,
                            message: fe.title,
                            auth_required: false,
                        };
                    }
                    Err(ProtocolError::UntrustedCertificate {
                        host_port,
                        fingerprint,
                    }) => {
                        let pin = TlsPinRecord {
                            host_port: host_port.clone(),
                            sha256_fingerprint: fingerprint,
                            subject: host_port.clone(),
                            trusted_at: chrono::Utc::now().timestamp(),
                        };
                        shell.state.pending_tls_mismatch = None;
                        shell.state.pending_tls_pin = Some(pin);
                        if let Some(info) = shell.state.server_info.clone() {
                            shell.login_ui.prefill_from_server(&info, cx);
                        }
                        shell.state.active_modal = Some(ActiveModal::Login { is_relogin: true });
                        let raw = format!("untrusted TLS certificate for {host_port}");
                        let fe = classify_sync_error(&raw, shell.state.locale);
                        shell.last_sync_error = Some(fe.clone());
                        shell.state.sync_status = SyncStatus::Error {
                            code: None,
                            message: fe.title,
                            auth_required: false,
                        };
                    }
                    Err(err) => {
                        let raw = err.to_string();
                        if err.is_network_error() {
                            shell.was_offline = true;
                            shell.last_recovery_probe_at = chrono::Utc::now().timestamp();
                            let fe = classify_sync_error(&raw, shell.state.locale);
                            shell.last_sync_error = Some(fe);
                            shell.state.refresh_pending_sync_count();
                            shell.state.sync_status = SyncStatus::Offline {
                                pending_count: shell.state.pending_sync_count,
                                message: raw,
                            };
                        } else {
                            let fe = classify_sync_error(&raw, shell.state.locale);
                            shell.last_sync_error = Some(fe.clone());
                            shell.state.sync_status = SyncStatus::Error {
                                code: None,
                                message: fe.title.clone(),
                                auth_required: fe.auth_required,
                            };
                            if trigger == SyncTrigger::Manual {
                                shell.show_toast_with_detail(
                                    fe.title,
                                    true,
                                    Some(fe.raw_detail),
                                    cx,
                                );
                            }
                        }
                    }
                }
                shell.state.refresh_pending_sync_count();
                if shell.sync_queued_after_inflight {
                    shell.sync_queued_after_inflight = false;
                    if completed_cleanly
                        && !shell.was_offline
                        && !shell.state.login_state.is_auth_blocked()
                    {
                        shell.schedule_auto_sync(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reconcile_post_pull(&mut self, cx: &mut Context<Self>) {
        self.cancel_async_note_list_load();
        self.state.refresh_all();
        let nav_valid = match &self.state.nav {
            crate::state::SidebarNav::Notebook(id)
            | crate::state::SidebarNav::ArchiveNotebook(id) => {
                self.state.notebooks.iter().any(|n| &n.object_id == id)
            }
            crate::state::SidebarNav::Stack(st) => self
                .state
                .notebooks
                .iter()
                .any(|n| n.stack.as_deref() == Some(st.as_str())),
            crate::state::SidebarNav::SmartNotebook(id) => self
                .state
                .smart_notebooks
                .iter()
                .any(|s| &s.object_id == id),
            crate::state::SidebarNav::Tag(tag) => self.state.tags.iter().any(|t| &t.title == tag),
            _ => true,
        };
        if !nav_valid {
            self.state.nav = crate::state::SidebarNav::AllNotes;
            self.state.refresh_note_list();
        }
        let composing = self.is_editor_composing(cx);
        let skip_active_id = (self.state.editor_dirty || composing)
            .then(|| self.state.active_note.as_ref().map(|n| n.object_id.clone()))
            .flatten();
        let unlocked_ids: Vec<ObjectId> = self
            .state
            .unlocked_notes
            .keys()
            .chain(self.state.unlocked_passphrases.keys())
            .filter(|id| skip_active_id.as_ref() != Some(*id))
            .cloned()
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        for uid in unlocked_ids {
            match self.state.note_store.get_note(&uid) {
                Ok(stored) => self.state.sync_unlocked_state_after_server_pull(&stored),
                Err(_) => self.state.purge_unlocked_note_state(&uid),
            }
        }
        match decide_post_pull_active_action(&self.state, composing) {
            PostPullActiveAction::KeepEditor { sync_meta_only } => {
                if sync_meta_only {
                    if let Some(id) = self.state.active_note.as_ref().map(|n| n.object_id.clone())
                        && let Ok(stored) = self.state.note_store.get_note(&id)
                        && let Some(active) = self.state.active_note.as_mut()
                    {
                        active.ver = stored.ver;
                        active.mtime = stored.mtime;
                        active.brief = stored.brief;
                        active.remote_object_id = stored.remote_object_id;
                        active.commit_msg = stored.commit_msg;
                        active.acl = stored.acl;
                        active.owner = stored.owner;
                        active.individual_joined = stored.individual_joined;
                        active.individual_shared = stored.individual_shared;
                    }
                } else if let Some(active) = self.state.active_note.as_ref()
                    && let Ok(stored) = self.state.note_store.get_note(&active.object_id)
                    && stored.ver != active.ver
                    && stored_note_differs_from_active(&self.state, active, &stored)
                {
                    self.state.active_diverged_from_server = true;
                }
            }
            PostPullActiveAction::ReloadActive => {
                if let Some(active) = self.state.active_note.clone() {
                    self.pdf_cache.evict_note(&active);
                    self.state.open_note(&active.object_id);
                }
                self.sync_editor_inputs_to_active_note(cx);
            }
            PostPullActiveAction::RebindOrClear => {
                if let Some(first) = self
                    .state
                    .note_summaries
                    .first()
                    .map(|s| s.object_id.clone())
                {
                    self.state.open_note(&first);
                } else {
                    self.state.clear_active_note();
                }
                self.sync_editor_inputs_to_active_note(cx);
            }
        }
    }

    fn reload_active_if_auto_merged(&mut self, auto_merged: &[ObjectId], cx: &mut Context<Self>) {
        if auto_merged.is_empty() || self.state.editor_dirty || self.is_editor_composing(cx) {
            return;
        }
        if let Some(active_id) = self.state.active_note.as_ref().map(|n| n.object_id.clone())
            && auto_merged.contains(&active_id)
        {
            if let Some(active) = self.state.active_note.clone() {
                self.pdf_cache.evict_note(&active);
            }
            self.state.open_note(&active_id);
            self.sync_editor_inputs_to_active_note(cx);
        }
    }

    /// Decrypts `Salted__` attachments locally or downloads decrypted plaintext attachments
    /// from DSM using a `SYNO.NoteStation.Note.Encrypt` token for the currently unlocked note.
    pub(crate) fn maybe_hydrate_active_encrypted_attachments(&mut self, cx: &mut Context<Self>) {
        let Some(note) = self.state.active_note.clone() else {
            self.editor_ui.hydrating_images = false;
            return;
        };
        if !note.encrypt || note.attachments.is_empty() {
            self.editor_ui.hydrating_images = false;
            return;
        }
        let note_id = note.object_id.clone();
        let Some(passphrase) = self.state.unlocked_passphrases.get(&note_id).cloned() else {
            self.editor_ui.hydrating_images = false;
            return;
        };
        if self.hydrating_encrypted_notes.contains(&note_id) {
            self.editor_ui.hydrating_images = true;
            return;
        }

        let mut seen_fids = std::collections::HashSet::new();
        let mut local_decrypted = 0usize;
        let mut remote_needed: Vec<(ObjectId, ObjectId)> = Vec::new();
        for att in note.attachments.values() {
            if !seen_fids.insert(att.file_id.clone()) {
                continue;
            }
            match self.state.blob_store.get_attachment(&att.file_id) {
                Ok(bytes) if !ds_core::crypto::is_encrypted_attachment_blob(&bytes) => {}
                Ok(bytes) if !ds_core::crypto::is_saltv2_ciphertext(&bytes) => {
                    // Keep encrypted attachment blobs as ciphertext at rest on disk; all image,
                    // PDF, export, and popout readers decrypt `Salted__` blobs in memory.
                    if ds_core::crypto::decrypt_openssl_salted_bytes(&bytes, &passphrase).is_ok() {
                        local_decrypted += 1;
                    } else if !att.file_id.is_local() || att.remote_file_id.is_some() {
                        let rfid = att
                            .remote_file_id
                            .clone()
                            .unwrap_or_else(|| att.file_id.clone());
                        remote_needed.push((att.file_id.clone(), rfid));
                    }
                }
                _ => {
                    if !att.file_id.is_local() || att.remote_file_id.is_some() {
                        let rfid = att
                            .remote_file_id
                            .clone()
                            .unwrap_or_else(|| att.file_id.clone());
                        remote_needed.push((att.file_id.clone(), rfid));
                    }
                }
            }
        }

        if local_decrypted > 0 {
            self.state.invalidate_note_image_cache(&note);
            self.pdf_cache.evict_note(&note);
            self.editor_ui
                .block_list_state
                .reset(self.editor_total_items());
            self.prefetch_active_note_pdf_previews(cx);
            cx.notify();
        }
        if remote_needed.is_empty() {
            self.editor_ui.hydrating_images = false;
            return;
        }

        let Some(remote_note_id) = note
            .remote_object_id
            .clone()
            .or_else(|| (!note_id.is_local()).then(|| note_id.clone()))
        else {
            self.editor_ui.hydrating_images = false;
            return;
        };
        let Some(client) = self.ensure_sync_client() else {
            self.editor_ui.hydrating_images = false;
            return;
        };

        self.hydrating_encrypted_notes.insert(note_id.clone());
        self.editor_ui.hydrating_images = true;
        cx.notify();

        let rt = self.state.tokio_rt.clone();
        let blobs = self.state.blob_store.clone();
        let vault = self.state.vault_store.clone();
        let server_info = self.state.server_info.clone();
        let note_ver = note.ver.clone();

        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                let mut refreshed_info = None;
                let mut token_res = NoteApi
                    .create_encrypt_token(&client, remote_note_id.as_str(), &passphrase, 120)
                    .await;
                if let Err(ProtocolError::Api { code, .. }) = &token_res
                    && code.requires_reauth()
                    && let Some(mut info) = server_info
                    && let Ok(Some(pwd)) = vault.load_secret(&info.username)
                    && let Ok(AuthOutcome::Authenticated(tokens)) = AuthService
                        .silent_reauth(&client, &info.username, &pwd, info.did.clone())
                        .await
                {
                    info.sid = tokens.sid;
                    if tokens.did.is_some() {
                        info.did = tokens.did;
                    }
                    if tokens.syno_token.is_some() {
                        info.syno_token = tokens.syno_token;
                    }
                    let _ = vault.save_server_info(&info);
                    refreshed_info = Some(info);
                    token_res = NoteApi
                        .create_encrypt_token(&client, remote_note_id.as_str(), &passphrase, 120)
                        .await;
                }

                let token = match token_res {
                    Ok(t) => t,
                    Err(e) => return (0usize, Some(e.to_string()), refreshed_info),
                };

                let mut hydrated = 0usize;
                let mut last_error: Option<String> = None;
                let ver_opt = (!note_ver.is_empty()).then_some(note_ver.as_str());
                for (local_fid, remote_fid) in remote_needed {
                    match NoteApi
                        .download_with_token(
                            &client,
                            remote_note_id.as_str(),
                            remote_fid.as_str(),
                            ver_opt,
                            Some(&token),
                        )
                        .await
                    {
                        Ok(bytes) => {
                            if ds_core::crypto::is_saltv2_ciphertext(&bytes) {
                                last_error = Some(
                                    "server returned Saltv2__ ciphertext with encrypt token"
                                        .to_owned(),
                                );
                                continue;
                            }
                            let encrypted_bytes =
                                if ds_core::crypto::is_encrypted_attachment_blob(&bytes) {
                                    match ds_core::crypto::decrypt_openssl_salted_bytes(
                                        &bytes,
                                        &passphrase,
                                    ) {
                                        Ok(_) => bytes,
                                        Err(e) => {
                                            last_error = Some(e.to_string());
                                            continue;
                                        }
                                    }
                                } else {
                                    match ds_core::crypto::encrypt_openssl_salted_bytes(
                                        &bytes,
                                        &passphrase,
                                    ) {
                                        Ok(ct) => ct,
                                        Err(e) => {
                                            last_error = Some(e.to_string());
                                            continue;
                                        }
                                    }
                                };
                            if let Err(e) = blobs.put_attachment(&local_fid, &encrypted_bytes) {
                                last_error = Some(e.to_string());
                            } else {
                                hydrated += 1;
                            }
                        }
                        Err(e) => {
                            last_error = Some(e.to_string());
                        }
                    }
                }
                (hydrated, last_error, refreshed_info)
            })
        });

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let (hydrated, last_error, refreshed_info) = bg.await;
            let _ = this.update(cx, |shell, cx| {
                shell.hydrating_encrypted_notes.remove(&note_id);
                if let Some(info) = refreshed_info {
                    shell.state.server_info = Some(info);
                }
                let is_still_active = shell
                    .state
                    .active_note
                    .as_ref()
                    .is_some_and(|n| n.object_id == note_id);
                if is_still_active {
                    shell.editor_ui.hydrating_images = false;
                }
                if hydrated > 0 {
                    if let Ok(refreshed_note) = shell.state.note_store.get_note(&note_id) {
                        shell.state.invalidate_note_image_cache(&refreshed_note);
                        shell.pdf_cache.evict_note(&refreshed_note);
                    } else if let Some(active) = shell.state.active_note.clone() {
                        shell.state.invalidate_note_image_cache(&active);
                        shell.pdf_cache.evict_note(&active);
                    }
                    if is_still_active {
                        shell
                            .editor_ui
                            .block_list_state
                            .reset(shell.editor_total_items());
                        shell.prefetch_active_note_pdf_previews(cx);
                        if let Some(crate::state::ActiveModal::PdfViewer { file_id, .. }) =
                            shell.state.active_modal.clone()
                        {
                            let cur = shell.pdf_viewer_ui.current_page;
                            let tw = crate::views::pdf_viewer::reader_target_render_width(
                                shell.pdf_viewer_ui.zoom_pct,
                                None,
                            );
                            shell.ensure_pdf_page_rendered(&file_id, cur, tw, true, cx);
                        }
                    }
                    cx.notify();
                } else if is_still_active {
                    if let Some(active) = shell.state.active_note.clone() {
                        let err_msg = last_error
                            .clone()
                            .unwrap_or_else(|| "encrypted attachment unavailable".to_owned());
                        for att in active.attachments.values() {
                            if crate::pdf_render::is_pdf_attachment_meta(
                                &att.mime_type,
                                &att.filename,
                                att.pdf_ref.as_deref(),
                            ) && shell
                                .pdf_cache
                                .get_any_width_page(att.file_id.as_str(), 0, 0)
                                .is_none()
                            {
                                shell.pdf_cache.doc_errors.insert(
                                    att.file_id.as_str().to_owned(),
                                    crate::pdf_render::PdfRenderError::RenderFailed(
                                        err_msg.clone(),
                                    ),
                                );
                            }
                        }
                    }
                    if let Some(err) = last_error {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Failed to load encrypted attachments",
                            "加载加密笔记附件失败",
                            &err,
                            shell.state.locale,
                        );
                        shell.show_toast_with_detail(msg, true, Some(err), cx);
                    }
                    cx.notify();
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// Attempts to acquire the single-flight sync lock (`SH-3`).
pub(crate) fn try_acquire_sync_flag(in_flight: &mut bool) -> bool {
    if *in_flight {
        return false;
    }
    *in_flight = true;
    true
}

/// Applies `sync_share_settings` RPC output onto cached share settings (`SH-8`).
pub(crate) fn apply_share_settings_result(
    mut entry: ShareSettings,
    next_perm: PermissionLevel,
    res: Result<(serde_json::Value, Option<serde_json::Value>), String>,
) -> Result<ShareSettings, String> {
    let (val, perm_opt) = res?;
    entry.public_perm = next_perm;
    if let Some(link) = val
        .get("link")
        .or_else(|| val.get("url"))
        .and_then(|v| v.as_str())
    {
        entry.public_link = Some(link.to_owned());
    }
    if let Some(perm_val) = perm_opt {
        let (pub_p, acls) = crate::views::shell_remote_share::parse_permission_value(&perm_val);
        if let Some(p) = pub_p {
            entry.public_perm = p;
        }
        entry.entries = acls;
    }
    Ok(entry)
}

/// Persists restored server version content locally and opens `note_id` (`SH-4`).
pub(crate) fn apply_restored_server_note(
    state: &mut crate::state::AppState,
    note_id: &ObjectId,
    mut server_note: ds_types::models::Note,
) {
    state.purge_unlocked_note_state(note_id);
    server_note.object_id = note_id.clone();
    if let Ok(local) = state.note_store.get_note(note_id) {
        let mut needs_hydration = false;
        let mut preserved = std::collections::BTreeMap::new();
        let att_key = |a: &ds_types::models::Attachment| -> String {
            a.remote_file_id
                .as_ref()
                .map(|id| id.as_str().to_owned())
                .unwrap_or_else(|| a.file_id.as_str().to_owned())
        };
        let srv_ids: std::collections::BTreeSet<String> =
            server_note.attachments.values().map(att_key).collect();
        let local_ids: std::collections::BTreeSet<String> =
            local.attachments.values().map(att_key).collect();
        let atts_differ = local
            .attachments
            .values()
            .any(|a| a.remote_file_id.is_none())
            || local_ids != srv_ids;
        for (_, mut srv_att) in std::mem::take(&mut server_note.attachments) {
            let srv_remote = att_key(&srv_att);
            if let Some(la) = local
                .attachments
                .values()
                .find(|la| att_key(la) == srv_remote)
                && state.blob_store.get_attachment(&la.file_id).is_ok()
            {
                srv_att.file_id = la.file_id.clone();
                srv_att.path = la.path.clone();
                srv_att.progress = la.progress;
                srv_att.parent_id = note_id.clone();
                preserved.insert(la.file_id.as_str().to_owned(), srv_att);
                continue;
            }
            needs_hydration = true;
            srv_att.parent_id = note_id.clone();
            preserved.insert(srv_att.file_id.as_str().to_owned(), srv_att);
        }
        server_note.attachments = preserved;
        if atts_differ || needs_hydration {
            server_note.ver.clear();
        }
    }
    let _ = state
        .blob_store
        .put_note_content(note_id, server_note.content.as_bytes());
    let _ = state
        .note_store
        .save_note_resolving_conflict(&server_note, false, &[]);
    if state
        .active_note
        .as_ref()
        .is_some_and(|a| &a.object_id == note_id)
    {
        state.editor_dirty = false;
        state.active_diverged_from_server = false;
    }
    state.refresh_all();
    state.open_note(note_id);
}

/// Restores a locally captured snapshot into `note_id`, snapshotting current content and queuing sync.
pub(crate) fn apply_restored_local_snapshot(
    state: &mut crate::state::AppState,
    note_id: &ObjectId,
    snap: &ds_types::models::LocalNoteVersion,
) -> Result<(), String> {
    let mut note = state
        .note_store
        .get_note(note_id)
        .map_err(|e| e.to_string())?;
    note.title = snap.title.clone();
    note.content = snap.content.clone();
    note.brief = snap.brief.clone();
    note.encrypt = snap.encrypt;
    note.mtime = chrono::Utc::now().timestamp();
    note.commit_msg = Some(crate::state_ops::DEFAULT_EDIT_COMMIT_MSG.to_owned());

    if note.encrypt {
        state.purge_unlocked_note_state(note_id);
    } else {
        let _ = state
            .blob_store
            .put_note_content(note_id, note.content.as_bytes());
    }

    if let Some(sqlite) = &state.sqlite_store {
        let expected = (!note.ver.is_empty()).then_some(note.ver.as_str());
        sqlite
            .save_note_revision(&note, expected)
            .map_err(|e| e.to_string())?;
    } else {
        state
            .note_store
            .save_note(&note, true)
            .map_err(|e| e.to_string())?;
    }
    if state
        .active_note
        .as_ref()
        .is_some_and(|a| &a.object_id == note_id)
    {
        state.editor_dirty = false;
        state.active_diverged_from_server = false;
    }
    state.refresh_all();
    state.open_note(note_id);
    Ok(())
}

/// Creates a copied note from fetched version content (`SH-4`).
pub(crate) fn create_copied_version_note(
    state: &mut crate::state::AppState,
    source_note: Option<ds_types::models::Note>,
    ver_id: &str,
) -> Result<ObjectId, String> {
    let src =
        source_note.ok_or_else(|| "Historical version content unavailable offline".to_owned())?;
    let unlocked_pass = if src.encrypt {
        Some(
            state
                .unlocked_passphrases
                .get(&src.object_id)
                .cloned()
                .ok_or_else(|| {
                    "Unlock the encrypted note before copying a historical version".to_owned()
                })?,
        )
    } else {
        None
    };
    let html = if src.encrypt && ds_core::crypto::is_salted_ciphertext(&src.content) {
        let pass = unlocked_pass.as_ref().ok_or_else(|| {
            "Unlock the encrypted note before copying a historical version".to_owned()
        })?;
        ds_core::crypto::decrypt_note_html(&src.content, pass).map_err(|e| e.to_string())?
    } else {
        src.content.clone()
    };
    let target_nb = if state
        .notebooks
        .iter()
        .any(|nb| nb.object_id == src.parent_id && !nb.archive)
    {
        src.parent_id.clone()
    } else {
        state.default_notebook_id()
    };
    state.nav = crate::state::SidebarNav::Notebook(target_nb);
    let new_id = if let Some(pass) = unlocked_pass.as_ref() {
        state.create_encrypted_note(pass)?
    } else {
        state.create_new_note(false)
    };
    let base_title = if src.title.trim().is_empty() {
        "Untitled Note"
    } else {
        src.title.trim()
    };
    state.editor_title = format!("{base_title} (v{ver_id})");
    state.editor_doc = crate::rich_model::RichDocument::from_html(&html);
    state.editor_markdown = crate::rich_markdown::rich_doc_to_markdown(&state.editor_doc);
    state.mark_editor_dirty();
    state.save_active_note()?;
    for tag in &src.tags {
        state.add_tag_to_active_note(tag);
    }
    Ok(new_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PostPullActiveAction {
    KeepEditor { sync_meta_only: bool },
    ReloadActive,
    RebindOrClear,
}

fn stored_note_differs_from_active(state: &AppState, active: &Note, stored: &Note) -> bool {
    if active.title != stored.title
        || active.encrypt != stored.encrypt
        || active.recycle != stored.recycle
        || active.archive != stored.archive
        || active.perm != stored.perm
        || active.parent_id != stored.parent_id
        || active.tags != stored.tags
        || active.source_url != stored.source_url
        || active.location != stored.location
        || active.attachments != stored.attachments
    {
        return true;
    }
    if stored.encrypt {
        return active.content != stored.content;
    }
    let stored_html = state
        .blob_store
        .get_note_content(&stored.object_id)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| stored.content.clone());
    if !active.content.is_empty() || !stored.content.is_empty() {
        active.content != stored_html
    } else {
        active.ver != stored.ver || active.mtime != stored.mtime
    }
}

pub(crate) fn decide_post_pull_active_action(
    state: &AppState,
    is_composing: bool,
) -> PostPullActiveAction {
    let Some(active) = state.active_note.as_ref() else {
        return PostPullActiveAction::RebindOrClear;
    };
    let Ok(stored) = state.note_store.get_note(&active.object_id) else {
        return PostPullActiveAction::RebindOrClear;
    };
    if state.editor_dirty || is_composing {
        return PostPullActiveAction::KeepEditor {
            sync_meta_only: false,
        };
    }
    if stored_note_differs_from_active(state, active, &stored) {
        PostPullActiveAction::ReloadActive
    } else {
        PostPullActiveAction::KeepEditor {
            sync_meta_only: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_types::models::OwnerInfo;

    #[test]
    fn characterization_share_settings_commits_on_ok() {
        let entry = ShareSettings {
            public_perm: PermissionLevel::Ro,
            ..Default::default()
        };
        let updated = apply_share_settings_result(
            entry,
            PermissionLevel::Rw,
            Ok((serde_json::json!({ "link": "https://nas/s/1" }), None)),
        )
        .unwrap();
        assert_eq!(updated.public_perm, PermissionLevel::Rw);
        assert_eq!(updated.public_link.as_deref(), Some("https://nas/s/1"));
    }

    #[test]
    fn sh3_sync_in_flight_prevents_overlapping_syncs() {
        let mut in_flight = false;
        assert!(try_acquire_sync_flag(&mut in_flight));
        assert!(!try_acquire_sync_flag(&mut in_flight));
    }

    #[test]
    fn sh8_share_settings_error_does_not_commit_flipped_permission() {
        let entry = ShareSettings {
            public_perm: PermissionLevel::Ro,
            ..Default::default()
        };
        let res = apply_share_settings_result(
            entry,
            PermissionLevel::Rw,
            Err("permission denied".to_owned()),
        );
        assert!(res.is_err());
    }

    #[test]
    fn sh4_version_restore_purges_stale_unlocked_cache_and_copy_uses_fetched_content() {
        let mut s = AppState::with_demo_store();
        s.settings.copy_delete_orig = true;
        let id = s.create_new_note(false);
        s.editor_title = "Secret".to_owned();
        s.editor_markdown = "v2 latest body".to_owned();
        s.set_note_encrypted(&id, true, "pw123").unwrap();
        s.unlock_note(&id, "pw123").unwrap();
        assert!(s.unlocked_notes.contains_key(&id));

        let mut v1_server = s.note_store.get_note(&id).unwrap();
        v1_server.content =
            ds_core::crypto::encrypt_note_html("<div>v1 old body</div>", "pw123").unwrap();
        v1_server.ver = "1".to_owned();
        apply_restored_server_note(&mut s, &id, v1_server);
        assert!(!s.unlocked_notes.contains_key(&id));
        assert!(s.active_note.as_ref().is_some_and(|n| n.encrypt));

        assert!(create_copied_version_note(&mut s, None, "1").is_err());
        let src = Note {
            object_id: ObjectId::from("remote_src"),
            remote_object_id: None,
            parent_id: s.default_notebook_id(),
            title: "Original".to_owned(),
            brief: String::new(),
            content: "<div>restored version body</div>".to_owned(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo {
                uid: 1,
                display_name: "u".to_owned(),
            },
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".to_owned(),
            mtime: 2,
            ctime: 1,
            recycle: false,
            encrypt: false,
            token: None,
            individual_shared: false,
            individual_joined: false,
            archive: false,
            empty: false,
            tags: vec!["tag-v1".to_owned()],
            attachments: Default::default(),
        };
        let copy_id = create_copied_version_note(&mut s, Some(src), "1").unwrap();
        let copy_content = s.blob_store.get_note_content(&copy_id).unwrap();
        let copy_text = String::from_utf8_lossy(&copy_content);
        assert!(copy_text.contains("restored version body"));
        assert!(
            s.note_store
                .get_note(&copy_id)
                .unwrap()
                .tags
                .contains(&"tag-v1".to_owned())
        );
    }

    #[test]
    fn offline_probe_delay_schedule_clamps_at_60s() {
        assert_eq!(compute_offline_probe_delay_secs(0), 5);
        assert_eq!(compute_offline_probe_delay_secs(1), 10);
        assert_eq!(compute_offline_probe_delay_secs(2), 15);
        assert_eq!(compute_offline_probe_delay_secs(3), 20);
        assert_eq!(compute_offline_probe_delay_secs(4), 30);
        assert_eq!(compute_offline_probe_delay_secs(5), 60);
        assert_eq!(compute_offline_probe_delay_secs(99), 60);
    }

    #[test]
    fn copying_encrypted_version_preserves_encryption_and_clears_brief() {
        let mut s = AppState::with_demo_store();
        s.settings.copy_delete_orig = true;
        let id = s.create_new_note(false);
        s.editor_title = "Vault".to_owned();
        s.editor_markdown = "v2 body".to_owned();
        s.set_note_encrypted(&id, true, "pw123").unwrap();
        s.unlock_note(&id, "pw123").unwrap();

        let mut v1_src = s.note_store.get_note(&id).unwrap();
        v1_src.content =
            ds_core::crypto::encrypt_note_html("<div>v1 encrypted body</div>", "pw123").unwrap();
        v1_src.ver = "1".to_owned();

        let copy_id = create_copied_version_note(&mut s, Some(v1_src), "1").unwrap();
        let copy = s.note_store.get_note(&copy_id).unwrap();
        assert!(copy.encrypt);
        assert!(copy.brief.is_empty());
        assert!(ds_core::crypto::is_salted_ciphertext(&copy.content));
        let decrypted = ds_core::crypto::decrypt_note_html(&copy.content, "pw123").unwrap();
        assert!(decrypted.contains("v1 encrypted body"));
    }

    #[test]
    fn post_pull_action_keeps_unchanged_or_composing_note_and_reloads_remote_changes() {
        let mut s = AppState::with_demo_store();
        let id = s.create_new_note(false);
        s.editor_title = "Original".to_owned();
        s.editor_doc = crate::rich_model::RichDocument::from_html("<div>Hello world</div>");
        s.save_active_note().unwrap();

        assert_eq!(
            decide_post_pull_active_action(&s, false),
            PostPullActiveAction::KeepEditor {
                sync_meta_only: true,
            }
        );

        let mut remote = s.note_store.get_note(&id).unwrap();
        remote.content = "<div>Updated remotely</div>".to_owned();
        remote.ver = "2".to_owned();
        s.note_store.save_note(&remote, false).unwrap();
        let _ = s
            .blob_store
            .put_note_content(&id, remote.content.as_bytes());

        assert_eq!(
            decide_post_pull_active_action(&s, true),
            PostPullActiveAction::KeepEditor {
                sync_meta_only: false,
            }
        );

        s.editor_dirty = true;
        assert_eq!(
            decide_post_pull_active_action(&s, false),
            PostPullActiveAction::KeepEditor {
                sync_meta_only: false,
            }
        );

        s.editor_dirty = false;
        assert_eq!(
            decide_post_pull_active_action(&s, false),
            PostPullActiveAction::ReloadActive
        );

        s.note_store.delete_note(&id, true, false).unwrap();
        assert_eq!(
            decide_post_pull_active_action(&s, false),
            PostPullActiveAction::RebindOrClear
        );
    }

    #[test]
    fn save_active_note_sets_listable_commit_msg_and_local_snapshot_restores_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = AppState::open_local(tmp.path()).unwrap();
        let id = s.create_new_note(false);
        if let Some(n) = s.active_note.as_mut() {
            n.commit_msg =
                Some(r#"{"device":"PC Client","first_version":true,"listable":false}"#.to_owned());
        }
        s.editor_title = "First Rev".to_owned();
        s.editor_doc = crate::rich_model::RichDocument::from_html("<div>Body V1</div>");
        s.save_active_note().unwrap();

        let saved = s.note_store.get_note(&id).unwrap();
        let cm: serde_json::Value =
            serde_json::from_str(saved.commit_msg.as_deref().unwrap()).unwrap();
        assert_eq!(cm.get("listable").and_then(|v| v.as_bool()), Some(true));
        assert!(cm.get("first_version").is_none());

        s.editor_title = "Second Rev".to_owned();
        s.editor_doc = crate::rich_model::RichDocument::from_html("<div>Body V2</div>");
        s.save_active_note().unwrap();

        let sqlite = s.sqlite_store.as_ref().unwrap();
        let snaps = sqlite.list_local_note_versions(&id, 30).unwrap();
        assert_eq!(snaps.len(), 2);
        let first_rev = snaps
            .iter()
            .find(|v| v.title == "First Rev")
            .unwrap()
            .clone();

        apply_restored_local_snapshot(&mut s, &id, &first_rev).unwrap();
        let restored = s.note_store.get_note(&id).unwrap();
        assert_eq!(restored.title, "First Rev");
        assert!(restored.content.contains("Body V1"));
    }
}
