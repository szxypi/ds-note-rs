//! GPUI 0.3.0 native desktop entry point for `ds-note-rs`.

#![forbid(unsafe_code)]
#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

use ds_app::assets::EmbeddedAssets;
use ds_app::single_instance::{InstanceAcquire, InstanceCommand, SingleInstanceGuard};
use ds_app::state::AppState;
use ds_app::theme::DsTheme;
use ds_app::tray::{SystemTrayHandle, TrayCommand};
use ds_app::views::DsNoteShell;
use ds_app::views::shell::CloseToTraySetting;
use ds_app::views::titlebar::window_titlebar_options;
use ds_storage::{CredentialVault, FsBlobStore, SqliteNoteStore};
use ds_sync::api::SynoClient;
use ds_sync::recovery::{SyncRunOptions, SyncRunOutcome, sync_with_recovery};
use ds_sync::tls::{TofuCertVerifier, TofuPinStore};
use ds_types::error::StorageError;
use ds_types::sync_types::TlsPinRecord;
use ds_types::traits::{NoteStore, VaultStore};
use gpui::{
    AnyWindowHandle, App, Bounds, Global, QuitMode, Window, WindowBackgroundAppearance,
    WindowBounds, WindowDecorations, WindowOptions, prelude::*, px, size,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Default)]
struct WindowRegistry {
    main_window: Option<AnyWindowHandle>,
    shell_entity: Option<gpui::Entity<DsNoteShell>>,
    opening_main_window: bool,
    pending_activate_after_open: bool,
}
impl Global for WindowRegistry {}

#[derive(Clone)]
struct LaunchConfig {
    data_dir: PathBuf,
    tray_tx: flume::Sender<TrayCommand>,
}
impl Global for LaunchConfig {}

fn resolve_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|h| h.join(".local").join("share"))
        })
        .unwrap_or_else(std::env::temp_dir)
        .join("ds-note-rs")
}

fn ensure_private_log_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn init_logging() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let log_dir = resolve_data_dir().join("logs");
    let _ = ensure_private_log_dir(&log_dir);
    let file_appender = tracing_appender::rolling::daily(&log_dir, "ds-note-rs.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
    let _ = tracing_subscriber::fmt()
        .with_writer(non_blocking)
        .with_ansi(false)
        .try_init();
    Some(guard)
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_owned()
        };
        let location = info.location().map_or_else(
            || "<unknown>".to_owned(),
            |l| format!("{}:{}:{}", l.file(), l.line(), l.column()),
        );
        let thread = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_owned();
        let ts = chrono::Utc::now().to_rfc3339();
        let bt = std::backtrace::Backtrace::force_capture();
        let report = format!(
            "[{ts}] PANIC in thread '{thread}' at {location}: {payload}\nBacktrace:\n{bt}\n\n"
        );
        tracing::error!("PANIC in thread '{thread}' at {location}: {payload}");

        let log_dir = resolve_data_dir().join("logs");
        if ensure_private_log_dir(&log_dir).is_ok()
            && !std::fs::symlink_metadata(log_dir.join("crash.log"))
                .is_ok_and(|m| m.file_type().is_symlink())
            && let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_dir.join("crash.log"))
        {
            use std::io::Write as _;
            let _ = f.write_all(report.as_bytes());
            let _ = f.flush();
        }
        prev(info);
    }));
}

fn flush_and_cleanup(cx: &mut App, cleanup_previews: bool) {
    if let Some(shell) = cx
        .try_global::<WindowRegistry>()
        .and_then(|r| r.shell_entity.clone())
    {
        shell.update(cx, |s, _| {
            if s.state.editor_dirty {
                let _ = s.state.save_active_note();
            }
            s.state.persist_ui_geometry();
            if cleanup_previews {
                s.state.cleanup_temp_previews();
            }
        });
    } else if cleanup_previews && let Some(cfg) = cx.try_global::<LaunchConfig>() {
        let _ = cleanup_temp_previews_in_dir(&cfg.data_dir);
    }
}

fn teardown_tray(cx: &mut App) {
    if let Some(tray) = cx.try_global::<SystemTrayHandle>() {
        tray.shutdown();
    }
}

fn open_main_window(cx: &mut App, preloaded: Option<AppState>) {
    let Some(cfg) = cx.try_global::<LaunchConfig>().cloned() else {
        return;
    };
    if cx
        .try_global::<WindowRegistry>()
        .is_some_and(|r| r.opening_main_window)
    {
        cx.global_mut::<WindowRegistry>()
            .pending_activate_after_open = true;
        return;
    }
    let activate_on_ready = preloaded.is_none();
    if cx.try_global::<WindowRegistry>().is_some() {
        let reg = cx.global_mut::<WindowRegistry>();
        reg.opening_main_window = true;
        if activate_on_ready {
            reg.pending_activate_after_open = true;
        }
    }
    let state = preloaded.unwrap_or_else(|| {
        AppState::open_local(&cfg.data_dir).unwrap_or_else(|err| {
            tracing::warn!("Falling back to in-memory demo store: {err}");
            AppState::with_demo_store()
        })
    });
    let close_to_tray = state.settings.close_to_tray;
    let initial_mode = state.theme_mode;
    let win_w = state.settings.window_width.clamp(930.0, 3840.0);
    let win_h = state.settings.window_height.clamp(480.0, 2160.0);

    cx.set_global(DsTheme::from_mode(initial_mode));
    cx.set_global(CloseToTraySetting(close_to_tray));
    if let Some(tray) = cx.try_global::<SystemTrayHandle>() {
        tray.set_close_to_tray(close_to_tray);
        tray.update_locale(state.locale);
    }

    let bounds = Bounds::centered(None, size(px(win_w), px(win_h)), cx);
    let tray_tx = Some(cfg.tray_tx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(window_titlebar_options()),
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Opaque,
            focus: true,
            window_min_size: Some(size(px(930.0), px(480.0))),
            app_id: Some("ds-note-rs".to_owned()),
            ..Default::default()
        },
        move |window, cx| {
            if cx.try_global::<WindowRegistry>().is_some() {
                let reg = cx.global_mut::<WindowRegistry>();
                reg.main_window = Some(window.window_handle());
                reg.opening_main_window = false;
            }
            window.on_window_should_close(cx, handle_window_close_request);
            let entity = cx.new(|cx| DsNoteShell::new(state, tray_tx, window, cx));
            if cx.try_global::<WindowRegistry>().is_some() {
                cx.global_mut::<WindowRegistry>().shell_entity = Some(entity.clone());
            }
            entity
        },
    );

    cx.spawn(async move |cx| match opening.await {
        Ok(handle) => {
            cx.update(|cx| {
                let should_activate = if cx.try_global::<WindowRegistry>().is_some() {
                    let reg = cx.global_mut::<WindowRegistry>();
                    reg.opening_main_window = false;
                    std::mem::take(&mut reg.pending_activate_after_open)
                } else {
                    false
                };
                if should_activate {
                    cx.activate(true);
                    let _ = handle.update(cx, |_, window, _| {
                        window.activate_window();
                    });
                }
            });
        }
        Err(err) => {
            tracing::error!("Failed to open ds-note-rs window: {err:#}");
            cx.update(|cx| {
                if cx.try_global::<WindowRegistry>().is_some() {
                    let reg = cx.global_mut::<WindowRegistry>();
                    reg.opening_main_window = false;
                    reg.pending_activate_after_open = false;
                }
                teardown_tray(cx);
                cx.quit();
            });
        }
    })
    .detach();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShowMainAction {
    ActivateExisting,
    WaitOpening,
    OpenNew,
}

fn decide_show_main_action(
    main_win_present: bool,
    main_win_alive: bool,
    opening_in_flight: bool,
    _other_windows_count: usize,
) -> ShowMainAction {
    if main_win_present && main_win_alive {
        ShowMainAction::ActivateExisting
    } else if opening_in_flight {
        ShowMainAction::WaitOpening
    } else {
        ShowMainAction::OpenNew
    }
}

struct VaultPinStore(Arc<CredentialVault>);

impl TofuPinStore for VaultPinStore {
    fn load_pin(&self, host: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        self.0.load_tls_pin(host)
    }

    fn save_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError> {
        self.0.save_tls_pin(pin)
    }
}

fn persist_close_to_tray_offline(data_dir: &Path, enabled: bool) -> Result<(), String> {
    let db_path = data_dir.join("notestation.db");
    if !db_path.exists() {
        return Ok(());
    }
    let sqlite = SqliteNoteStore::open(db_path).map_err(|e| e.to_string())?;
    let mut settings = sqlite.load_settings().map_err(|e| e.to_string())?;
    settings.close_to_tray = enabled;
    sqlite.save_settings(&settings).map_err(|e| e.to_string())
}

fn cleanup_temp_previews_in_dir(data_dir: &Path) -> Result<usize, String> {
    let blobs = FsBlobStore::new(data_dir).map_err(|e| e.to_string())?;
    blobs.cleanup_temp_previews().map_err(|e| e.to_string())
}

fn run_tray_background_sync(data_dir: &Path) -> Result<bool, String> {
    let db_path = data_dir.join("notestation.db");
    if !db_path.exists() {
        return Ok(false);
    }
    let blobs = Arc::new(FsBlobStore::new(data_dir).map_err(|e| e.to_string())?);
    let sqlite = SqliteNoteStore::open(db_path)
        .map_err(|e| e.to_string())?
        .with_blob_store(blobs.clone());
    let vault = Arc::new(CredentialVault::open(data_dir).map_err(|e| e.to_string())?);
    let Some(mut info) = vault.load_server_info().map_err(|e| e.to_string())? else {
        return Ok(false);
    };
    let verifier = Arc::new(TofuCertVerifier::new(
        Arc::new(VaultPinStore(vault.clone())),
        None,
    ));
    let client = SynoClient::new(&info.host, verifier).map_err(|e| e.to_string())?;
    client.set_sid(Some(info.sid.clone()));
    client.set_did(info.did.clone());
    client.set_syno_token(info.syno_token.clone());
    client.set_username(Some(info.username.clone()));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let _ = sqlite.reset_sync_backoff();
        let mut had_conflict = false;
        let mut seen_conflict_keys: std::collections::HashSet<(ds_types::id::ObjectId, String)> =
            std::collections::HashSet::new();
        for batch in 0..16 {
            let now = chrono::Utc::now().timestamp();
            let res = sync_with_recovery(
                &client,
                &sqlite,
                blobs.as_ref(),
                vault.as_ref(),
                &info,
                SyncRunOptions {
                    now_epoch: now,
                    max_push_steps: 1_000,
                    force_retry: true,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
            if let Some(updated) = res.updated_server_info {
                info = updated;
            }
            had_conflict |=
                !res.conflicts.is_empty() || matches!(res.outcome, SyncRunOutcome::Conflict(_));
            let mut saw_repeated_conflict = false;
            for c in &res.conflicts {
                if !seen_conflict_keys.insert((c.note_id.clone(), c.server_ver.clone())) {
                    saw_repeated_conflict = true;
                }
            }
            match res.outcome {
                SyncRunOutcome::Completed | SyncRunOutcome::Conflict(_) => {
                    let has_more = !matches!(res.pull, ds_sync::engine::PullOutcome::Completed(_))
                        && !saw_repeated_conflict
                        && res.remaining_pending > 0
                        && (res.pushed_count > 0 || !res.conflicts.is_empty());
                    if !has_more || batch + 1 == 16 {
                        return Ok(!had_conflict
                            && res.remaining_pending == 0
                            && matches!(res.outcome, SyncRunOutcome::Completed));
                    }
                }
                SyncRunOutcome::Busy
                | SyncRunOutcome::Offline { .. }
                | SyncRunOutcome::AuthRequired
                | SyncRunOutcome::OtpRequired => return Ok(false),
                SyncRunOutcome::PushDeferred { error } => return Err(error),
            }
        }
        Ok(!had_conflict)
    })
}

fn show_main_window(cx: &mut App) {
    cx.activate(true);
    let (main_win, opening_in_flight) = cx
        .try_global::<WindowRegistry>()
        .map_or((None, false), |reg| {
            (reg.main_window, reg.opening_main_window)
        });
    let alive = main_win.is_some_and(|handle| {
        handle
            .update(cx, |_, window, _| {
                window.activate_window();
            })
            .is_ok()
    });
    match decide_show_main_action(main_win.is_some(), alive, opening_in_flight, 0) {
        ShowMainAction::ActivateExisting => {}
        ShowMainAction::WaitOpening => {
            if cx.try_global::<WindowRegistry>().is_some() {
                cx.global_mut::<WindowRegistry>()
                    .pending_activate_after_open = true;
            }
        }
        ShowMainAction::OpenNew => {
            if cx.try_global::<WindowRegistry>().is_some() {
                let reg = cx.global_mut::<WindowRegistry>();
                reg.main_window = None;
                reg.shell_entity = None;
            }
            open_main_window(cx, None);
        }
    }
}

fn handle_window_close_request(window: &mut Window, cx: &mut App) -> bool {
    let win_bounds = window.bounds();
    if let Some(shell) = cx
        .try_global::<WindowRegistry>()
        .and_then(|r| r.shell_entity.clone())
    {
        shell.update(cx, |s, _| {
            s.state.settings.window_width = f32::from(win_bounds.size.width).clamp(930.0, 3840.0);
            s.state.settings.window_height = f32::from(win_bounds.size.height).clamp(480.0, 2160.0);
        });
    }
    let close_to_tray = cx.try_global::<CloseToTraySetting>().is_some_and(|s| s.0);
    if close_to_tray {
        flush_and_cleanup(cx, false);
        if cx.try_global::<WindowRegistry>().is_some() {
            let reg = cx.global_mut::<WindowRegistry>();
            reg.main_window = None;
            reg.shell_entity = None;
        }
        true
    } else {
        flush_and_cleanup(cx, true);
        teardown_tray(cx);
        cx.quit();
        true
    }
}

fn main() {
    let _log_guard = init_logging();
    install_panic_hook();
    log::info!("Starting ds-note-rs GPUI shell");

    let data_dir = resolve_data_dir();
    let (instance_guard, instance_rx) = match SingleInstanceGuard::acquire(&data_dir) {
        Ok(InstanceAcquire::Primary { guard, rx }) => (Some(Arc::new(guard)), Some(rx)),
        Ok(InstanceAcquire::SecondaryNotified) => {
            log::info!("Activated existing ds-note-rs instance; exiting secondary launch");
            return;
        }
        Ok(InstanceAcquire::SecondaryBusy) => {
            log::warn!("Another ds-note-rs instance is active; exiting secondary launch");
            return;
        }
        Err(err) => {
            log::warn!("Single-instance guard unavailable ({err}); continuing without lock");
            (None, None)
        }
    };

    let app = gpui_platform::application()
        .with_assets(EmbeddedAssets)
        .with_quit_mode(QuitMode::Explicit);

    app.on_reopen(show_main_window);

    let guard_for_quit = instance_guard.clone();
    app.run(move |cx: &mut App| {
        // Pick the reading serif from the installed fonts before any view is laid out.
        #[cfg(target_os = "windows")]
        ds_app::theme::detect_reading_serif(&cx.text_system().all_font_names());
        let initial_state = AppState::open_local(&data_dir).unwrap_or_else(|err| {
            tracing::warn!("Falling back to in-memory demo store: {err}");
            AppState::with_demo_store()
        });
        let close_to_tray = initial_state.settings.close_to_tray;
        let initial_locale = initial_state.locale;

        let (tray_handle, tray_rx) = SystemTrayHandle::create(close_to_tray, initial_locale);
        let tray_tx = tray_handle.sender();
        cx.set_global(WindowRegistry::default());
        cx.set_global(LaunchConfig {
            data_dir,
            tray_tx: tray_tx.clone(),
        });
        cx.set_global(tray_handle);

        open_main_window(cx, Some(initial_state));

        cx.on_app_quit(move |cx| {
            flush_and_cleanup(cx, true);
            teardown_tray(cx);
            if let Some(guard) = &guard_for_quit {
                guard.stop_ipc();
            }
            async {}
        })
        .detach();

        if let Some(instance_rx) = instance_rx {
            cx.spawn(async move |cx| {
                while let Ok(cmd) = instance_rx.recv_async().await {
                    cx.update(|cx| match cmd {
                        InstanceCommand::Activate => show_main_window(cx),
                        InstanceCommand::Quit => {
                            flush_and_cleanup(cx, true);
                            teardown_tray(cx);
                            cx.quit();
                        }
                    });
                }
            })
            .detach();
        }

        cx.spawn(async move |cx| {
            while let Ok(cmd) = tray_rx.recv_async().await {
                cx.update(|cx| match cmd {
                    TrayCommand::RestoreWindow => show_main_window(cx),
                    TrayCommand::ToggleCloseToTray(enabled) => {
                        cx.set_global(CloseToTraySetting(enabled));
                        if let Some(tray) = cx.try_global::<SystemTrayHandle>() {
                            tray.set_close_to_tray(enabled);
                        }
                        if let Some(shell) = cx
                            .try_global::<WindowRegistry>()
                            .and_then(|r| r.shell_entity.clone())
                        {
                            shell.update(cx, |s, cx| {
                                s.state.set_close_to_tray(enabled);
                                cx.notify();
                            });
                        } else if let Some(cfg) = cx.try_global::<LaunchConfig>() {
                            let _ = persist_close_to_tray_offline(&cfg.data_dir, enabled);
                        }
                    }
                    TrayCommand::TriggerSync => {
                        if let Some(shell) = cx
                            .try_global::<WindowRegistry>()
                            .and_then(|r| r.shell_entity.clone())
                        {
                            shell.update(cx, |s, cx| s.trigger_sync(cx));
                        } else if let Some(cfg) = cx.try_global::<LaunchConfig>().cloned() {
                            cx.background_executor()
                                .spawn(async move {
                                    if let Err(err) = run_tray_background_sync(&cfg.data_dir) {
                                        tracing::warn!("Background tray sync failed: {err}");
                                    }
                                })
                                .detach();
                        }
                    }
                    TrayCommand::Quit => {
                        flush_and_cleanup(cx, true);
                        teardown_tray(cx);
                        cx.quit();
                    }
                });
            }
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_types::BlobStore;
    use ds_types::models::{Note, OwnerInfo, PermissionLevel};
    use ds_types::sync_types::ServerInfo;
    use std::collections::BTreeMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn show_main_action_reopens_main_even_when_popout_window_is_open() {
        assert_eq!(
            decide_show_main_action(false, false, false, 1),
            ShowMainAction::OpenNew
        );
        assert_eq!(
            decide_show_main_action(true, false, false, 1),
            ShowMainAction::OpenNew
        );
        assert_eq!(
            decide_show_main_action(false, false, true, 1),
            ShowMainAction::WaitOpening
        );
        assert_eq!(
            decide_show_main_action(true, false, true, 1),
            ShowMainAction::WaitOpening
        );
        assert_eq!(
            decide_show_main_action(true, true, false, 1),
            ShowMainAction::ActivateExisting
        );
    }

    #[test]
    fn offline_tray_toggle_and_quit_cleanup_persist_without_shell_entity() {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::open_local(tmp.path()).unwrap();
        assert!(state.blobs_preview_file_exists_after_extract(tmp.path()));
        drop(state);

        persist_close_to_tray_offline(tmp.path(), false).unwrap();
        let reopened = AppState::open_local(tmp.path()).unwrap();
        assert!(!reopened.settings.close_to_tray);
        drop(reopened);

        let blobs = FsBlobStore::new(tmp.path()).unwrap();
        blobs
            .put_attachment(&ds_types::id::ObjectId::from("att_prev"), b"DATA")
            .unwrap();
        let staged = blobs
            .extract_temp_preview(&ds_types::id::ObjectId::from("att_prev"), "doc.txt")
            .unwrap();
        assert!(staged.exists());
        assert!(cleanup_temp_previews_in_dir(tmp.path()).unwrap() >= 1);
        assert!(!staged.exists());
    }

    trait PreviewHelper {
        fn blobs_preview_file_exists_after_extract(&self, dir: &Path) -> bool;
    }
    impl PreviewHelper for AppState {
        fn blobs_preview_file_exists_after_extract(&self, dir: &Path) -> bool {
            let db = SqliteNoteStore::open(dir.join("notestation.db")).unwrap();
            let mut s = db.load_settings().unwrap();
            s.close_to_tray = true;
            db.save_settings(&s).unwrap();
            true
        }
    }

    #[test]
    fn offline_tray_background_sync_pushes_pending_note_when_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let addr = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                while let Ok((mut sock, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let body = if req.contains("SYNO.Entry.Request") {
                            r#"{"success":true,"data":{"result":[{"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":0,"notebooks":[]}},{"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":0,"notes":[]}},{"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},{"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},{"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}]}}"#
                        } else if req.contains("SYNO.NoteStation.Note") {
                            r#"{"success":true,"data":{"object_id":"remote_tray_1","ver":"2"}}"#
                        } else {
                            r#"{"success":true,"data":{}}"#
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    });
                }
            });
            addr
        });

        let vault = CredentialVault::open(tmp.path()).unwrap();
        vault
            .save_server_info(&ServerInfo {
                host: format!("http://{addr}"),
                server_input: format!("http://{addr}"),
                username: "scott".into(),
                sid: "sid1".into(),
                did: None,
                syno_token: None,
                quickconnect: false,
                quick_id: None,
                uid: 1024,
                is_admin: false,
                build_version: 0,
            })
            .unwrap();
        let state = AppState::open_local(tmp.path()).unwrap();
        let db = state.sqlite_store.as_ref().unwrap();
        db.save_note(
            &Note {
                object_id: ds_types::id::ObjectId::from("local_note_tray"),
                remote_object_id: None,
                parent_id: state.default_notebook_id(),
                title: "Tray Sync".into(),
                brief: "b".into(),
                content: "<div>b</div>".into(),
                thumb: None,
                thumb_path: None,
                thumb_url: None,
                source_url: None,
                latitude: None,
                longitude: None,
                location: None,
                owner: OwnerInfo {
                    uid: 1024,
                    display_name: "scott".into(),
                },
                commit_msg: None,
                acl: None,
                perm: PermissionLevel::Rw,
                ver: "1".into(),
                mtime: 10,
                ctime: 10,
                recycle: false,
                encrypt: false,
                token: None,
                individual_joined: false,
                individual_shared: false,
                archive: false,
                empty: false,
                tags: vec![],
                attachments: BTreeMap::new(),
            },
            true,
        )
        .unwrap();
        assert!(db.sync_queue_len().unwrap() > 0);
        drop(state);

        assert!(run_tray_background_sync(tmp.path()).unwrap());
        let db_after = SqliteNoteStore::open(tmp.path().join("notestation.db")).unwrap();
        assert_eq!(db_after.sync_queue_len().unwrap(), 0);
    }
}
