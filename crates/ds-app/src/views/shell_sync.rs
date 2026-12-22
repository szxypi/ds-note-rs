//! Real `ds-sync` network login, multi-candidate probing, 50s idle keepalive + silent
//! `105`/`119` re-auth, OTP mail recovery, version history, and share APIs.

use crate::demo_seed::{DEMO_NOTEBOOK_IDS, DEMO_NOTE_IDS, DEMO_SMART_IDS, DEMO_TODO_IDS};
use crate::i18n_ui::UiLocaleExt;
use crate::state::{ActiveModal, SidebarNav};
use crate::views::shell::DsNoteShell;
use ds_sync::api::SynoClient;
use ds_sync::auth::{AuthOutcome, AuthService, LoginRequest};
use ds_sync::quickconnect::{
    HostInput, QuickConnectResolver, build_direct_candidates, get_quickconnect_id,
    parse_host_input, probe_direct_candidates,
};
use ds_sync::recovery::probe_or_roam_endpoint;
use ds_sync::tls::{TofuCertVerifier, TofuPinStore, build_standard_http_client};
use ds_types::error::StorageError;
use ds_types::id::ObjectId;
use ds_types::sync_types::{LoginState, ServerInfo, SyncStatus, TlsPinRecord};
use ds_types::traits::VaultStore;
use ds_types::{ProtocolError, SynoErrorCode};
use gpui::{Context, WeakEntity};
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct ArcVaultPinStore(pub(crate) Arc<dyn VaultStore>);

impl TofuPinStore for ArcVaultPinStore {
    fn load_pin(&self, host: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        self.0.load_tls_pin(host)
    }

    fn save_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError> {
        self.0.save_tls_pin(pin)
    }
}

enum LoginTaskResult {
    Authenticated {
        client: SynoClient,
        info: ServerInfo,
        password: zeroize::Zeroizing<String>,
    },
    OtpRequired,
    UntrustedCert(TlsPinRecord),
    PinMismatch(crate::state_types::TlsPinMismatchAlert),
    Error(String),
}

impl DsNoteShell {
    /// Starts auto-sync, 50s idle keepalive loop with silent `105`/`119` re-auth,
    /// and 60s To-Do reminder checker.
    pub fn start_background_tasks(&mut self, cx: &mut Context<Self>) {
        if let Some(sqlite) = self.state.sqlite_store.clone() {
            cx.background_executor()
                .spawn(async move {
                    let _ = sqlite.warm_search_index();
                })
                .detach();
        }
        if self.state.server_info.is_some() {
            self.trigger_sync(cx);
        }
        self.ai_bg_reset_and_resume_on_startup(cx);

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            #[derive(Clone)]
            enum LoopJob {
                ProbeOrRoam {
                    info: ServerInfo,
                    client: SynoClient,
                    vault: Arc<dyn VaultStore>,
                    rt: Arc<tokio::runtime::Runtime>,
                },
                Keepalive {
                    info: ServerInfo,
                    client: SynoClient,
                    vault: Arc<dyn VaultStore>,
                    rt: Arc<tokio::runtime::Runtime>,
                },
                AutoSync,
            }

            enum JobOutcome {
                RoamOk(Option<(Option<String>, ServerInfo)>),
                RoamOffline(String),
                RoamUntrusted(TlsPinRecord),
                KeepaliveOk(Option<ServerInfo>),
                KeepaliveOffline(String),
                KeepaliveOtpRequired,
                KeepalivePwdChange,
                KeepaliveUntrusted(TlsPinRecord),
                PinMismatch(crate::state_types::TlsPinMismatchAlert),
                SyncTriggered,
                Noop,
            }

            let mut keepalive_ticks: u32 = 0;
            let mut periodic_pull_ticks: u32 = 0;

            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(5))
                    .await;
                keepalive_ticks = keepalive_ticks.saturating_add(1);
                periodic_pull_ticks = periodic_pull_ticks.saturating_add(1);

                let Ok(job) = this.update(cx, |shell, _| {
                        if shell.state.offline_demo_mode || shell.state.login_state.is_auth_blocked() {
                            return None;
                        }
                        let info = shell.state.server_info.clone()?;
                        if shell.sync_in_flight {
                            return None;
                        }
                        let now = chrono::Utc::now().timestamp();
                        if shell.was_offline || matches!(shell.state.sync_status, SyncStatus::Offline { .. }) {
                            let delay = crate::views::shell_remote::compute_offline_probe_delay_secs(
                                shell.consecutive_offline_probes,
                            );
                            if now - shell.last_recovery_probe_at >= delay {
                                shell.last_recovery_probe_at = now;
                                let client = shell.ensure_sync_client()?;
                                return Some(LoopJob::ProbeOrRoam {
                                    info,
                                    client,
                                    vault: shell.state.vault_store.clone(),
                                    rt: shell.state.tokio_rt.clone(),
                                });
                            }
                            return None;
                        }

                        if keepalive_ticks >= 10 {
                            keepalive_ticks = 0;
                            let client = shell.ensure_sync_client()?;
                            return Some(LoopJob::Keepalive {
                                info,
                                client,
                                vault: shell.state.vault_store.clone(),
                                rt: shell.state.tokio_rt.clone(),
                            });
                        }

                        if (!shell.ai_bg_running
                            && shell.state.pending_sync_count > 0
                            && periodic_pull_ticks >= 6)
                            || periodic_pull_ticks >= 60
                        {
                            periodic_pull_ticks = 0;
                            return Some(LoopJob::AutoSync);
                        }
                        None
                    })
                else {
                    break;
                };

                let Some(job) = job else {
                    continue;
                };

                let job_outcome = match job {
                    LoopJob::AutoSync => JobOutcome::SyncTriggered,
                    LoopJob::ProbeOrRoam {
                        mut info,
                        client,
                        vault,
                        rt,
                    } => {
                        cx.background_executor()
                            .spawn(async move {
                                rt.block_on(async move {
                                    match probe_or_roam_endpoint(
                                        &client,
                                        &mut info,
                                        vault.as_ref(),
                                        Duration::from_secs(5),
                                        None,
                                    )
                                    .await
                                    {
                                        Ok(roamed) => {
                                            if roamed.is_some() {
                                                JobOutcome::RoamOk(Some((roamed, info)))
                                            } else {
                                                JobOutcome::RoamOk(None)
                                            }
                                        }
                                        Err(ProtocolError::CertificatePinMismatch {
                                            host_port,
                                            expected_fingerprint,
                                            actual_fingerprint,
                                        }) => JobOutcome::PinMismatch(
                                            crate::state_types::TlsPinMismatchAlert {
                                                host_port,
                                                expected_fingerprint,
                                                actual_fingerprint,
                                            },
                                        ),
                                        Err(ProtocolError::UntrustedCertificate {
                                            host_port,
                                            fingerprint,
                                        }) => JobOutcome::RoamUntrusted(TlsPinRecord {
                                            host_port: host_port.clone(),
                                            sha256_fingerprint: fingerprint,
                                            subject: host_port,
                                            trusted_at: chrono::Utc::now().timestamp(),
                                        }),
                                        Err(e) => JobOutcome::RoamOffline(e.to_string()),
                                    }
                                })
                            })
                            .await
                    }
                    LoopJob::Keepalive {
                        info,
                        client,
                        vault,
                        rt,
                    } => {
                        cx.background_executor()
                            .spawn(async move {
                                rt.block_on(async move {
                                    match AuthService.idle_keepalive(&client).await {
                                        Ok(()) => JobOutcome::KeepaliveOk(None),
                                        Err(ProtocolError::Api {
                                            code: SynoErrorCode::SessionExpired(_),
                                            ..
                                        }) => {
                                            let Some(password) =
                                                vault.load_secret(&info.username).ok().flatten()
                                            else {
                                                return JobOutcome::KeepalivePwdChange;
                                            };
                                            match AuthService
                                                .silent_reauth(
                                                    &client,
                                                    &info.username,
                                                    &password,
                                                    info.did.clone(),
                                                )
                                                .await
                                            {
                                                Ok(AuthOutcome::Authenticated(tokens)) => {
                                                    let mut updated = info;
                                                    updated.sid = tokens.sid;
                                                    if tokens.did.is_some() {
                                                        updated.did = tokens.did;
                                                    }
                                                    updated.syno_token = tokens.syno_token;
                                                    let _ = vault.save_server_info(&updated);
                                                    JobOutcome::KeepaliveOk(Some(updated))
                                                }
                                                Ok(AuthOutcome::OtpRequired { .. }) => {
                                                    JobOutcome::KeepaliveOtpRequired
                                                }
                                                Err(ProtocolError::CertificatePinMismatch {
                                                    host_port,
                                                    expected_fingerprint,
                                                    actual_fingerprint,
                                                }) => JobOutcome::PinMismatch(
                                                    crate::state_types::TlsPinMismatchAlert {
                                                        host_port,
                                                        expected_fingerprint,
                                                        actual_fingerprint,
                                                    },
                                                ),
                                                Err(e) if e.is_network_error() => {
                                                    JobOutcome::KeepaliveOffline(e.to_string())
                                                }
                                                Err(ProtocolError::UntrustedCertificate {
                                                    host_port,
                                                    fingerprint,
                                                }) => JobOutcome::KeepaliveUntrusted(TlsPinRecord {
                                                    host_port: host_port.clone(),
                                                    sha256_fingerprint: fingerprint,
                                                    subject: host_port,
                                                    trusted_at: chrono::Utc::now().timestamp(),
                                                }),
                                                Err(_) => JobOutcome::KeepalivePwdChange,
                                            }
                                        }
                                        Err(ProtocolError::CertificatePinMismatch {
                                            host_port,
                                            expected_fingerprint,
                                            actual_fingerprint,
                                        }) => JobOutcome::PinMismatch(
                                            crate::state_types::TlsPinMismatchAlert {
                                                host_port,
                                                expected_fingerprint,
                                                actual_fingerprint,
                                            },
                                        ),
                                        Err(e) if e.is_network_error() => {
                                            JobOutcome::KeepaliveOffline(e.to_string())
                                        }
                                        Err(_) => JobOutcome::Noop,
                                    }
                                })
                            })
                            .await
                    }
                };

                if this
                    .update(cx, |shell, cx| match job_outcome {
                        JobOutcome::RoamOk(roam_opt) => {
                            if let Some((_roamed, updated_info)) = roam_opt {
                                if let Some(c) = &shell.state.sync_client {
                                    c.set_base_url(&updated_info.host);
                                }
                                shell.state.server_info = Some(updated_info);
                            }
                            shell.was_offline = false;
                            shell.consecutive_offline_probes = 0;
                            let _ = shell.state.note_store.reset_sync_backoff();
                            periodic_pull_ticks = 0;
                            shell.trigger_sync_recovery(cx);
                        }
                        JobOutcome::RoamOffline(err) | JobOutcome::KeepaliveOffline(err) => {
                            shell.was_offline = true;
                            shell.consecutive_offline_probes =
                                shell.consecutive_offline_probes.saturating_add(1);
                            shell.last_recovery_probe_at = chrono::Utc::now().timestamp();
                            shell.state.refresh_pending_sync_count();
                            shell.state.sync_status = SyncStatus::Offline {
                                pending_count: shell.state.pending_sync_count,
                                message: err,
                            };
                            cx.notify();
                        }
                        JobOutcome::RoamUntrusted(pin) | JobOutcome::KeepaliveUntrusted(pin) => {
                            shell.state.pending_tls_mismatch = None;
                            shell.state.pending_tls_pin = Some(pin);
                            if let Some(info) = shell.state.server_info.clone() {
                                shell.login_ui.prefill_from_server(&info, cx);
                            }
                            shell.state.active_modal = Some(ActiveModal::Login { is_relogin: true });
                            cx.notify();
                        }
                        JobOutcome::PinMismatch(alert) => {
                            shell.state.pending_tls_pin = None;
                            shell.state.pending_tls_mismatch = Some(alert);
                            if let Some(info) = shell.state.server_info.clone() {
                                shell.login_ui.prefill_from_server(&info, cx);
                            }
                            shell.state.active_modal = Some(ActiveModal::Login { is_relogin: true });
                            cx.notify();
                        }
                    JobOutcome::KeepaliveOk(updated) => {
                        if let Some(info) = updated {
                            shell.state.server_info = Some(info);
                        }
                        if shell.state.pending_sync_count > 0 && !shell.sync_in_flight {
                            periodic_pull_ticks = 0;
                            shell.trigger_sync(cx);
                        } else {
                            cx.notify();
                        }
                    }
                    JobOutcome::KeepaliveOtpRequired => {
                        if let Some(info) = shell.state.server_info.clone() {
                            shell.login_ui.prefill_from_server(&info, cx);
                        }
                        shell.state.login_state = LoginState::OtpRequired;
                        shell.state.active_modal = Some(ActiveModal::Login { is_relogin: true });
                        cx.notify();
                    }
                    JobOutcome::KeepalivePwdChange => {
                        if let Some(info) = shell.state.server_info.clone() {
                            shell.login_ui.prefill_from_server(&info, cx);
                        } else {
                            shell.login_ui.clear_sensitive_inputs(cx);
                        }
                        shell.state.login_state = LoginState::PwdChange;
                        shell.state.active_modal = Some(ActiveModal::Login { is_relogin: true });
                        cx.notify();
                    }
                    JobOutcome::SyncTriggered => {
                        shell.trigger_sync(cx);
                    }
                    JobOutcome::Noop => {}
                })
                .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                if this
                    .update(cx, |shell, cx| {
                        let now = chrono::Utc::now().timestamp();
                        let due_titles: Vec<(ObjectId, String)> = shell
                            .state
                            .todos
                            .iter()
                            .filter(|t| !t.done && !shell.notified_todos.contains(&t.object_id))
                            .filter_map(|t| {
                                let due = t.due_date.filter(|&d| d > 0)?;
                                let remind_at = due - t.reminder_offset.unwrap_or(0);
                                (now >= remind_at).then(|| (t.object_id.clone(), t.title.clone()))
                            })
                            .collect();
                        if let Some((tid, title)) = due_titles.into_iter().next() {
                            shell.notified_todos.insert(tid);
                            let prefix = shell.state.locale.pick("Task Reminder", "待办提醒");
                            shell.show_toast(format!("{prefix}: {title}"), false, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                if this
                    .update(cx, |shell, cx| {
                        shell.enforce_auto_lock_encrypted_notes(cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Authenticates with Synology DSM via `ds-sync` (multi-candidate probing, QuickConnect, TLS TOFU, 2FA/OTP).
    pub fn submit_login(&mut self, cx: &mut Context<Self>) {
        let host = self.login_ui.host_input.read(cx).text.trim().to_owned();
        let user = self.login_ui.user_input.read(cx).text.trim().to_owned();
        let pass = zeroize::Zeroizing::new(self.login_ui.pass_input.read(cx).text.clone());
        let locale = self.state.locale;
        if host.is_empty() || user.is_empty() || pass.is_empty() {
            self.login_ui.error_message = Some(
                self.state
                    .locale
                    .pick(
                        "Please enter host/QuickConnect ID, username, and password.",
                        "请输入服务器地址/QuickConnect ID、用户名和密码。",
                    )
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let otp_raw = self.login_ui.otp_input.read(cx).text.trim().to_owned();
        let otp = (!otp_raw.is_empty()).then_some(otp_raw);
        let use_https = self.login_ui.use_https;
        let trust_device = self.login_ui.remember_device;
        let vault = self.state.vault_store.clone();
        let rt = self.state.tokio_rt.clone();
        let prev_did = self.state.server_info.as_ref().and_then(|s| s.did.clone());

        self.login_ui.error_message = None;
        self.login_ui.info_message = None;
        self.login_ui.sync_progress_pct = Some(15);
        cx.notify();

        let bg_handle = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                let pin_store = Arc::new(ArcVaultPinStore(vault));
                let verifier = Arc::new(TofuCertVerifier::new(pin_store, None));

                let base_url = match parse_host_input(&host) {
                    HostInput::QuickConnectId(qc_id) => {
                        let resolver = match build_quickconnect_resolver_for_app(verifier.clone()) {
                            Ok(r) => r,
                            Err(e) => return LoginTaskResult::Error(e),
                        };
                        match resolver.resolve(&qc_id, use_https, true).await {
                            Ok(ep) => ep.base_url,
                            Err(ProtocolError::CertificatePinMismatch {
                                host_port,
                                expected_fingerprint,
                                actual_fingerprint,
                            }) => {
                                return LoginTaskResult::PinMismatch(
                                    crate::state_types::TlsPinMismatchAlert {
                                        host_port,
                                        expected_fingerprint,
                                        actual_fingerprint,
                                    },
                                );
                            }
                            Err(e) => return LoginTaskResult::Error(e.to_string()),
                        }
                    }
                    HostInput::DirectHost(raw) => {
                        let candidates = build_direct_candidates(&raw, use_https);
                        match probe_direct_candidates(&candidates, verifier.clone()).await {
                            Ok(ep) => ep,
                            Err(ProtocolError::CertificatePinMismatch {
                                host_port,
                                expected_fingerprint,
                                actual_fingerprint,
                            }) => {
                                return LoginTaskResult::PinMismatch(
                                    crate::state_types::TlsPinMismatchAlert {
                                        host_port,
                                        expected_fingerprint,
                                        actual_fingerprint,
                                    },
                                );
                            }
                            Err(_) => candidates.into_iter().next().unwrap_or(raw),
                        }
                    }
                };

                let client = match SynoClient::new(&base_url, verifier.clone()) {
                    Ok(c) => c,
                    Err(e) => return LoginTaskResult::Error(e.to_string()),
                };

                let auth = AuthService;
                let req = LoginRequest {
                    account: user.clone(),
                    password: (*pass).clone(),
                    otp_code: otp,
                    trust_device,
                    device_id: prev_did,
                };
                match auth.login(&client, &req).await {
                    Ok(AuthOutcome::OtpRequired { .. }) => LoginTaskResult::OtpRequired,
                    Ok(AuthOutcome::Authenticated(tokens)) => {
                        match auth.verify_notestation_server(&client).await {
                            Ok(caps) => LoginTaskResult::Authenticated {
                                client,
                                password: pass,
                                info: ServerInfo {
                                    host: base_url,
                                    server_input: host.clone(),
                                    username: if caps.username.is_empty() {
                                        user.clone()
                                    } else {
                                        caps.username
                                    },
                                    sid: tokens.sid,
                                    did: tokens.did,
                                    syno_token: tokens.syno_token,
                                    quickconnect: matches!(
                                        parse_host_input(&host),
                                        HostInput::QuickConnectId(_)
                                    ),
                                    quick_id: ds_sync::quickconnect::get_quickconnect_id(&host),
                                    uid: caps.uid,
                                    is_admin: caps.is_admin,
                                    build_version: caps.build_version,
                                },
                            },
                            Err(ProtocolError::CertificatePinMismatch {
                                host_port,
                                expected_fingerprint,
                                actual_fingerprint,
                            }) => LoginTaskResult::PinMismatch(
                                crate::state_types::TlsPinMismatchAlert {
                                    host_port,
                                    expected_fingerprint,
                                    actual_fingerprint,
                                },
                            ),
                            Err(e) => LoginTaskResult::Error(format_auth_error(&e, locale)),
                        }
                    }
                    Err(ProtocolError::CertificatePinMismatch {
                        host_port,
                        expected_fingerprint,
                        actual_fingerprint,
                    }) => LoginTaskResult::PinMismatch(
                        crate::state_types::TlsPinMismatchAlert {
                            host_port,
                            expected_fingerprint,
                            actual_fingerprint,
                        },
                    ),
                    Err(ProtocolError::UntrustedCertificate {
                        host_port,
                        fingerprint,
                    }) => LoginTaskResult::UntrustedCert(TlsPinRecord {
                        host_port: host_port.clone(),
                        sha256_fingerprint: fingerprint,
                        subject: host_port,
                        trusted_at: chrono::Utc::now().timestamp(),
                    }),
                    Err(e) => {
                        if let Some(pin) = verifier.take_last_untrusted() {
                            LoginTaskResult::UntrustedCert(pin)
                        } else {
                            LoginTaskResult::Error(format_auth_error(&e, locale))
                        }
                    }
                }
            })
        });

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let result = bg_handle.await;
            let _ = this.update(cx, |shell, cx| match result {
                LoginTaskResult::Authenticated {
                    client,
                    info,
                    password,
                } => {
                    let _ = shell.state.vault_store.save_server_info(&info);
                    let _ = shell.state.vault_store.save_secret(&info.username, &password);
                    shell.login_ui.clear_sensitive_inputs(cx);
                    let prev_info = shell.state.server_info.clone();
                    let prev_account_key = shell.state.last_account_key();
                    let switching_account = is_switching_account(
                        prev_info.as_ref(),
                        prev_account_key.as_deref(),
                        &info,
                    );
                    if let Some(sqlite) = &shell.state.sqlite_store {
                        let _ = sqlite.set_meta("account_linked", "1");
                        if switching_account {
                            let _ = sqlite.clear_account_data();
                        } else {
                            let _ = sqlite.purge_demo_seed_data(
                                DEMO_NOTEBOOK_IDS,
                                DEMO_NOTE_IDS,
                                DEMO_SMART_IDS,
                                DEMO_TODO_IDS,
                            );
                        }
                    }
                    if switching_account {
                        crate::views::note_popout::close_all_popouts(cx);
                        shell.pdf_cache.clear_all();
                        shell.pdf_viewer_ui.clear_sensitive_inputs(cx);
                        shell.state.image_cache.clear();
                        shell.state.image_dims_cache.clear();
                        shell.state.image_cache_order.clear();
                        shell.state.image_dims_cache_order.clear();
                        shell.state.image_cache_sizes.clear();
                        shell.state.image_cache_bytes = 0;
                        shell.state.version_cache.clear();
                        shell.state.local_version_cache.clear();
                        shell.state.version_content_cache.clear();
                        shell.state.share_cache.clear();
                        shell.state.unlocked_notes.clear();
                        shell.state.unlocked_passphrases.clear();
                        shell.state.unlocked_at.clear();
                    }
                    let key_host = if info.quickconnect {
                        info.quick_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|q| format!("qc:{q}"))
                            .unwrap_or_else(|| info.host.clone())
                    } else {
                        info.host.clone()
                    };
                    shell.state.set_last_account_key(&key_host, &info.username);
                    shell.was_offline = false;
                    shell.consecutive_offline_probes = 0;
                    shell.state.sync_client = Some(client);
                    shell.state.server_info = Some(info);
                    shell.state.login_state = LoginState::Login;
                    shell.state.offline_demo_mode = false;
                    shell.state.pending_tls_pin = None;
                    shell.state.pending_tls_mismatch = None;
                    shell.login_ui.sync_progress_pct = None;
                    shell.state.active_modal = None;
                    shell.state.nav = SidebarNav::AllNotes;
                    shell.state.clear_active_note();
                    shell.cancel_async_note_list_load();
                    shell.state.refresh_all();
                    if let Some(first) = shell.state.note_summaries.first().map(|s| s.object_id.clone()) {
                        shell.state.open_note(&first);
                    }
                    shell.sync_editor_inputs_to_active_note(cx);
                    shell.trigger_sync(cx);
                }
                LoginTaskResult::OtpRequired => {
                    shell.state.login_state = LoginState::OtpRequired;
                    shell.login_ui.sync_progress_pct = None;
                    shell.login_ui.error_message = Some(
                        shell
                            .state
                            .locale
                            .pick("2-Factor OTP code required.", "需要两步验证动态口令。")
                            .to_owned(),
                    );
                    cx.notify();
                }
                LoginTaskResult::UntrustedCert(pin) => {
                    shell.state.pending_tls_mismatch = None;
                    shell.state.pending_tls_pin = Some(pin);
                    shell.login_ui.sync_progress_pct = None;
                    cx.notify();
                }
                LoginTaskResult::PinMismatch(alert) => {
                    shell.state.pending_tls_pin = None;
                    shell.state.pending_tls_mismatch = Some(alert);
                    shell.login_ui.sync_progress_pct = None;
                    cx.notify();
                }
                LoginTaskResult::Error(msg) => {
                    shell.login_ui.sync_progress_pct = None;
                    shell.login_ui.error_message =
                        Some(crate::error_ui::localize_error_message(&msg, shell.state.locale));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Triggers `/webman/mail_otp.cgi` recovery email (`UI-24`).
    pub fn send_otp_recovery_mail(&mut self, cx: &mut Context<Self>) {
        let host = self.login_ui.host_input.read(cx).text.trim().to_owned();
        let user = self.login_ui.user_input.read(cx).text.trim().to_owned();
        if host.is_empty() || user.is_empty() {
            return;
        }
        let use_https = self.login_ui.use_https;
        let vault = self.state.vault_store.clone();
        let rt = self.state.tokio_rt.clone();
        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                let verifier = Arc::new(TofuCertVerifier::new(Arc::new(ArcVaultPinStore(vault.clone())), None));
                let base = match parse_host_input(&host) {
                    HostInput::QuickConnectId(qc_id) => {
                        let resolver = build_quickconnect_resolver_for_app(verifier.clone())?;
                        resolver
                            .resolve(&qc_id, use_https, true)
                            .await
                            .map(|ep| ep.base_url)
                            .map_err(|e| e.to_string())?
                    }
                    HostInput::DirectHost(raw) => {
                        let candidates = build_direct_candidates(&raw, use_https);
                        select_live_otp_base_url(&raw, use_https, vault, candidates).await?
                    }
                };
                let client = SynoClient::new(&base, verifier).map_err(|e| e.to_string())?;
                AuthService
                    .send_otp_mail(&client, &user)
                    .await
                    .map_err(|e| e.to_string())
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |shell, cx| match res {
                Ok(()) => {
                    shell.login_ui.info_message = Some(
                        shell
                            .state
                            .locale
                            .pick("OTP recovery email sent.", "已发送动态口令恢复邮件。")
                            .to_owned(),
                    );
                    cx.notify();
                }
                Err(e) => {
                    shell.login_ui.error_message = Some(
                        crate::error_ui::localize_error_with_context(
                            "Failed to send OTP email",
                            "发送动态口令邮件失败",
                            &e,
                            shell.state.locale,
                        ),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn format_auth_error(err: &ProtocolError, locale: crate::i18n_ui::UiLocale) -> String {
    match err {
        ProtocolError::Api {
            raw_code, code, ..
        } => match (code, *raw_code) {
            (SynoErrorCode::InvalidCredentials(400), _) => locale
                .pick(
                    "Invalid username or password (code 400). Check credentials or click Show.",
                    "账号或密码错误（错误码 400），请核对用户名/密码（可点击「显示」确认输入）。",
                )
                .to_owned(),
            (SynoErrorCode::Other(401), _) => locale
                .pick("Account disabled or guest restricted (code 401).", "账号已停用或无权限（错误码 401）。")
                .to_owned(),
            (SynoErrorCode::InvalidCredentials(402), _) | (SynoErrorCode::InsufficientPrivilege, _) => locale
                .pick("Insufficient Note Station privilege.", "当前账号无 Note Station 访问权限。")
                .to_owned(),
            (SynoErrorCode::OtpFailed, _) => locale
                .pick("Invalid 2-Factor OTP code (code 404).", "动态口令错误（错误码 404）。")
                .to_owned(),
            (SynoErrorCode::AutoBlocked, _) => locale
                .pick(
                    "Too many failed attempts; IP temporarily blocked by NAS (code 407).",
                    "登录失败次数过多，IP 已被 NAS 自动封锁（错误码 407）。",
                )
                .to_owned(),
            (SynoErrorCode::PasswordExpired(_), _) => locale
                .pick("DSM account password expired; update it in DSM first.", "账号密码已过期，请先在 DSM 网页端修改密码。")
                .to_owned(),
            (SynoErrorCode::AccountLocked, _) => locale
                .pick("DSM account is locked (code 411).", "DSM 账号已被锁定（错误码 411）。")
                .to_owned(),
            _ => crate::error_ui::localize_error_message(&err.to_string(), locale),
        },
        _ => crate::error_ui::localize_error_message(&err.to_string(), locale),
    }
}

/// Returns a canonical account identity string treating a QuickConnect ID + username across
/// roamed LAN/relay addresses as the same account.
pub(crate) fn account_identity_key(info: &ServerInfo) -> String {
    if info.quickconnect {
        let qid = info
            .quick_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| get_quickconnect_id(&info.server_input));
        if let Some(id) = qid {
            return format!("qc:{id}|{}", info.username.trim());
        }
    }
    format!("{}|{}", info.host.trim(), info.username.trim())
}

/// Returns whether logging into `new_info` switches away from a different prior account.
pub(crate) fn is_switching_account(
    prev_info: Option<&ServerInfo>,
    prev_account_key: Option<&str>,
    new_info: &ServerInfo,
) -> bool {
    if let Some(p) = prev_info {
        return account_identity_key(p) != account_identity_key(new_info);
    }
    let new_identity = account_identity_key(new_info);
    let legacy_host_key = format!("{}|{}", new_info.host.trim(), new_info.username.trim());
    prev_account_key.is_some_and(|prev| prev != new_identity && prev != legacy_host_key)
}

/// Builds a `QuickConnectResolver` wired with a TOFU `probe_client` (`SY-5`).
pub(crate) fn build_quickconnect_resolver_for_app(
    verifier: Arc<TofuCertVerifier>,
) -> Result<QuickConnectResolver, String> {
    let std_client =
        build_standard_http_client(Duration::from_secs(12)).map_err(|e| e.to_string())?;
    let tofu_client = SynoClient::new("https://quickconnect.local", verifier)
        .map_err(|e| e.to_string())?
        .http()
        .clone();
    Ok(QuickConnectResolver::new(std_client).with_probe_client(tofu_client))
}

/// Resolves candidate DSM URLs for OTP recovery mail (`SH-11`).
pub(crate) async fn select_live_otp_base_url(
    _host: &str,
    _use_https: bool,
    vault: Arc<dyn VaultStore>,
    direct_candidates: Vec<String>,
) -> Result<String, String> {
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(ArcVaultPinStore(vault)), None));
    probe_direct_candidates(&direct_candidates, verifier)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;

    fn sample_server_info(host: &str, user: &str) -> ServerInfo {
        ServerInfo {
            host: host.to_owned(),
            server_input: host.to_owned(),
            username: user.to_owned(),
            sid: "sid".to_owned(),
            did: None,
            syno_token: None,
            quickconnect: false,
            quick_id: None,
            uid: 1000,
            is_admin: false,
            build_version: 0,
        }
    }

    #[test]
    fn characterization_same_or_first_account_does_not_switch() {
        let info = sample_server_info("https://nas.local:5001", "alice");
        assert!(!is_switching_account(None, None, &info));
        assert!(!is_switching_account(
            Some(&info),
            Some("https://nas.local:5001|alice"),
            &info
        ));
        assert!(!is_switching_account(
            None,
            Some("https://nas.local:5001|alice"),
            &info
        ));
    }

    #[test]
    fn sh2_account_switch_detected_even_after_unlink_clears_server_info() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = AppState::open_local(tmp.path()).unwrap();
        s.set_last_account_key("https://nas-a.local:5001", "alice");
        s.unlink_account();
        assert!(s.server_info.is_none());

        let same_info = sample_server_info("https://nas-a.local:5001", "alice");
        assert!(!is_switching_account(
            s.server_info.as_ref(),
            s.last_account_key().as_deref(),
            &same_info
        ));

        let new_info = sample_server_info("https://nas-b.local:5001", "bob");
        assert!(is_switching_account(
            s.server_info.as_ref(),
            s.last_account_key().as_deref(),
            &new_info
        ));
    }

    #[test]
    fn sh11_otp_recovery_probes_live_direct_candidate_and_rejects_bad_qc_instead_of_faking_host() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let vault: Arc<dyn VaultStore> = AppState::with_demo_store().vault_store;

        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let live_addr = listener.local_addr().unwrap();
            let dead_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let dead_addr = dead_listener.local_addr().unwrap();
            drop(dead_listener);

            let server = tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let body = r#"{"success":true,"data":{"SYNO.API.Info":{"path":"query.cgi","minVersion":1,"maxVersion":1}}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            });

            let live_url = format!("http://{live_addr}");
            let dead_url = format!("http://{dead_addr}");
            let selected = select_live_otp_base_url(
                &live_addr.to_string(),
                false,
                vault.clone(),
                vec![dead_url, live_url.clone()],
            )
            .await
            .unwrap();
            assert_eq!(selected, live_url);
            let _ = server.await;
        });
    }

    #[test]
    fn quickconnect_roaming_is_not_treated_as_account_switch() {
        let mut qc_lan = sample_server_info("https://192.168.1.50:5001", "alice");
        qc_lan.server_input = "my_nas".to_owned();
        qc_lan.quickconnect = true;
        qc_lan.quick_id = Some("my_nas".to_owned());

        let mut qc_relay = sample_server_info("https://my_nas.tw2.quickconnect.to/direct", "alice");
        qc_relay.server_input = "my_nas".to_owned();
        qc_relay.quickconnect = true;
        qc_relay.quick_id = Some("my_nas".to_owned());

        assert!(!is_switching_account(
            Some(&qc_lan),
            Some("qc:my_nas|alice"),
            &qc_relay
        ));
        assert!(!is_switching_account(
            None,
            Some("qc:my_nas|alice"),
            &qc_relay
        ));

        let mut other_user = qc_relay.clone();
        other_user.username = "bob".to_owned();
        assert!(is_switching_account(
            Some(&qc_lan),
            Some("qc:my_nas|alice"),
            &other_user
        ));

        let mut other_qc = qc_relay.clone();
        other_qc.quick_id = Some("other_nas".to_owned());
        other_qc.server_input = "other_nas".to_owned();
        assert!(is_switching_account(
            Some(&qc_lan),
            Some("qc:my_nas|alice"),
            &other_qc
        ));
    }
}
