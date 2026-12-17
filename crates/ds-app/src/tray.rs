//! Safe cross-platform system tray integration using `flume::unbounded` and `tray-icon`.

use crate::assets::APP_ICON_32_PNG;
use crate::i18n_ui::UiLocale;
#[cfg(target_os = "windows")]
use crate::i18n_ui::tr;
#[cfg(target_os = "windows")]
use parking_lot::Mutex;
#[cfg(target_os = "windows")]
use std::sync::Arc;
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Stable tray icon identifier used within this process.
pub const TRAY_ICON_ID: &str = "ds-note-rs-tray";
/// Menu item identifier for restoring the main window.
pub const MENU_ID_RESTORE: &str = "ds-tray-restore";
/// Menu item identifier for toggling close-to-tray behavior.
pub const MENU_ID_CLOSE_TO_TRAY: &str = "ds-tray-close-to-tray";
/// Menu item identifier for triggering manual sync.
pub const MENU_ID_SYNC: &str = "ds-tray-sync";
/// Menu item identifier for exiting the application.
pub const MENU_ID_QUIT: &str = "ds-tray-quit";

const TRAY_RESTORE_DEBOUNCE: Duration = Duration::from_millis(200);

#[cfg(target_os = "windows")]
static TRAY_ACTIVE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "windows")]
struct TrayDispatchState {
    tx: flume::Sender<TrayCommand>,
    close_flag: Arc<AtomicBool>,
    last_restore: Option<Instant>,
}

#[cfg(target_os = "windows")]
static TRAY_DISPATCH: Mutex<Option<TrayDispatchState>> = Mutex::new(None);

#[cfg(target_os = "windows")]
static HANDLERS_REGISTERED: AtomicBool = AtomicBool::new(false);

/// Commands emitted from the native system tray into the GPUI event loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayCommand {
    /// Restore and activate the main window.
    RestoreWindow,
    /// Toggle `close_to_tray` setting.
    ToggleCloseToTray(bool),
    /// Trigger an immediate background sync.
    TriggerSync,
    /// Quit the application completely.
    Quit,
}

/// Coalesces rapid left-click and double-click tray events into a single restore command.
pub fn should_emit_tray_restore(last_emit: &mut Option<Instant>, now: Instant) -> bool {
    if let Some(prev) = *last_emit
        && now.saturating_duration_since(prev) < TRAY_RESTORE_DEBOUNCE
    {
        return false;
    }
    *last_emit = Some(now);
    true
}

/// Maps a tray menu item ID and checked flag to a [`TrayCommand`].
#[must_use]
pub fn parse_tray_menu_command(id: &str, close_to_tray_checked: bool) -> Option<TrayCommand> {
    match id {
        MENU_ID_RESTORE => Some(TrayCommand::RestoreWindow),
        MENU_ID_CLOSE_TO_TRAY => Some(TrayCommand::ToggleCloseToTray(close_to_tray_checked)),
        MENU_ID_SYNC => Some(TrayCommand::TriggerSync),
        MENU_ID_QUIT => Some(TrayCommand::Quit),
        _ => None,
    }
}

/// Decodes the embedded 32x32 PNG icon into raw RGBA8 bytes and `(width, height)`.
///
/// # Errors
/// Returns an error string if the embedded PNG cannot be decoded.
pub fn decode_tray_rgba() -> Result<(Vec<u8>, u32, u32), String> {
    let decoded = image::load_from_memory_with_format(APP_ICON_32_PNG, image::ImageFormat::Png)
        .map_err(|err| format!("failed to decode embedded tray PNG: {err}"))?;
    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();
    Ok((rgba.into_raw(), width, height))
}

#[cfg(target_os = "windows")]
struct WindowsTrayState {
    tray: tray_icon::TrayIcon,
    close_item: tray_icon::menu::CheckMenuItem,
    restore_item: tray_icon::menu::MenuItem,
    sync_item: tray_icon::menu::MenuItem,
    quit_item: tray_icon::menu::MenuItem,
    close_flag: Arc<AtomicBool>,
}

/// Global lifetime handle keeping the system tray icon alive on Windows and exposing
/// a `flume::Sender<TrayCommand>` bridge plus synchronized menu state.
pub struct SystemTrayHandle {
    #[cfg(target_os = "windows")]
    inner: Mutex<Option<WindowsTrayState>>,
    #[cfg(target_os = "windows")]
    owns_active_slot: AtomicBool,
    tx: flume::Sender<TrayCommand>,
}

impl gpui::Global for SystemTrayHandle {}

impl SystemTrayHandle {
    /// Creates the tray icon (on Windows via safe `tray_icon::Icon::from_rgba`) and
    /// returns `(SystemTrayHandle, flume::Receiver<TrayCommand>)`.
    #[must_use]
    pub fn create(close_to_tray: bool, locale: UiLocale) -> (Self, flume::Receiver<TrayCommand>) {
        let (tx, rx) = flume::unbounded();

        #[cfg(target_os = "windows")]
        {
            use tray_icon::menu::{
                CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem,
            };
            use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

            if TRAY_ACTIVE
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return (
                    Self {
                        inner: Mutex::new(None),
                        owns_active_slot: AtomicBool::new(false),
                        tx,
                    },
                    rx,
                );
            }

            let restore_item =
                MenuItem::with_id(MENU_ID_RESTORE, tr(locale, "tray_open"), true, None);
            let sync_item = MenuItem::with_id(MENU_ID_SYNC, tr(locale, "sync_now"), true, None);
            let close_item = CheckMenuItem::with_id(
                MENU_ID_CLOSE_TO_TRAY,
                tr(locale, "tray_close_to_tray"),
                true,
                close_to_tray,
                None,
            );
            let quit_item = MenuItem::with_id(MENU_ID_QUIT, tr(locale, "tray_exit"), true, None);

            let menu = Menu::new();
            let menu_ok = menu.append(&restore_item).is_ok()
                && menu.append(&sync_item).is_ok()
                && menu.append(&PredefinedMenuItem::separator()).is_ok()
                && menu.append(&close_item).is_ok()
                && menu.append(&PredefinedMenuItem::separator()).is_ok()
                && menu.append(&quit_item).is_ok();

            let close_flag = Arc::new(AtomicBool::new(close_to_tray));

            if menu_ok
                && let Ok((rgba, width, height)) = decode_tray_rgba()
                && let Ok(icon) = Icon::from_rgba(rgba, width, height)
            {
                *TRAY_DISPATCH.lock() = Some(TrayDispatchState {
                    tx: tx.clone(),
                    close_flag: close_flag.clone(),
                    last_restore: None,
                });

                MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                    let cmd_and_tx = {
                        let guard = TRAY_DISPATCH.lock();
                        guard.as_ref().and_then(|state| {
                            let id = event.id().as_ref();
                            let next_checked = if id == MENU_ID_CLOSE_TO_TRAY {
                                !state.close_flag.fetch_xor(true, Ordering::Relaxed)
                            } else {
                                state.close_flag.load(Ordering::Relaxed)
                            };
                            parse_tray_menu_command(id, next_checked)
                                .map(|cmd| (cmd, state.tx.clone()))
                        })
                    };
                    if let Some((cmd, sender)) = cmd_and_tx {
                        let _ = sender.send(cmd);
                    }
                })));

                if !HANDLERS_REGISTERED.swap(true, Ordering::AcqRel) {
                    TrayIconEvent::set_event_handler(Some(|event| {
                        if matches!(
                            event,
                            TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            } | TrayIconEvent::DoubleClick {
                                button: MouseButton::Left,
                                ..
                            }
                        ) {
                            let sender = {
                                let mut guard = TRAY_DISPATCH.lock();
                                guard.as_mut().and_then(|state| {
                                    should_emit_tray_restore(&mut state.last_restore, Instant::now())
                                        .then(|| state.tx.clone())
                                })
                            };
                            if let Some(sender) = sender {
                                let _ = sender.send(TrayCommand::RestoreWindow);
                            }
                        }
                    }));
                }

                if let Ok(tray) = TrayIconBuilder::new()
                    .with_id(TRAY_ICON_ID)
                    .with_tooltip(tr(locale, "app_title"))
                    .with_icon(icon)
                    .with_menu(Box::new(menu))
                    .with_menu_on_left_click(false)
                    .build()
                {
                    return (
                        Self {
                            inner: Mutex::new(Some(WindowsTrayState {
                                tray,
                                close_item,
                                restore_item,
                                sync_item,
                                quit_item,
                                close_flag,
                            })),
                            owns_active_slot: AtomicBool::new(true),
                            tx,
                        },
                        rx,
                    );
                }
            }

            *TRAY_DISPATCH.lock() = None;
            TRAY_ACTIVE.store(false, Ordering::Release);
            (
                Self {
                    inner: Mutex::new(None),
                    owns_active_slot: AtomicBool::new(false),
                    tx,
                },
                rx,
            )
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (close_to_tray, locale);
            (Self { tx }, rx)
        }
    }

    /// Synchronizes the native tray `CheckMenuItem` checkmark with Settings (`UI-10`).
    pub fn set_close_to_tray(&self, enabled: bool) {
        #[cfg(target_os = "windows")]
        {
            let guard = self.inner.lock();
            if let Some(state) = guard.as_ref() {
                state.close_flag.store(enabled, Ordering::Relaxed);
                state.close_item.set_checked(enabled);
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = enabled;
    }

    /// Updates tray menu labels when UI locale changes (`UI-21`).
    pub fn update_locale(&self, locale: UiLocale) {
        #[cfg(target_os = "windows")]
        {
            let guard = self.inner.lock();
            if let Some(state) = guard.as_ref() {
                state.restore_item.set_text(tr(locale, "tray_open"));
                state.sync_item.set_text(tr(locale, "sync_now"));
                state
                    .close_item
                    .set_text(tr(locale, "tray_close_to_tray"));
                state.quit_item.set_text(tr(locale, "tray_exit"));
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = locale;
    }

    /// Explicitly hides and destroys the native tray icon and clears event dispatch.
    ///
    /// Safe to call multiple times; subsequent calls are no-ops.
    pub fn shutdown(&self) {
        #[cfg(target_os = "windows")]
        {
            let state = self.inner.lock().take();
            if let Some(state) = state {
                let _ = state.tray.set_visible(false);
                drop(state);
            }
            if self.owns_active_slot.swap(false, Ordering::AcqRel) {
                *TRAY_DISPATCH.lock() = None;
                tray_icon::menu::MenuEvent::set_event_handler(None);
                tray_icon::TrayIconEvent::set_event_handler::<fn(tray_icon::TrayIconEvent)>(None);
                TRAY_ACTIVE.store(false, Ordering::Release);
            }
        }
    }

    /// Sends a command programmatically on the tray channel.
    pub fn send(&self, cmd: TrayCommand) {
        let _ = self.tx.send(cmd);
    }

    /// Clones the underlying tray command sender for GPUI views.
    #[must_use]
    pub fn sender(&self) -> flume::Sender<TrayCommand> {
        self.tx.clone()
    }
}

impl Drop for SystemTrayHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_rgba_decodes_cleanly() {
        let (rgba, w, h) = decode_tray_rgba().expect("decode icon-32.png");
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
    }

    #[test]
    fn parse_tray_commands_maps_all_ids() {
        assert_eq!(
            parse_tray_menu_command(MENU_ID_RESTORE, true),
            Some(TrayCommand::RestoreWindow)
        );
        assert_eq!(
            parse_tray_menu_command(MENU_ID_CLOSE_TO_TRAY, false),
            Some(TrayCommand::ToggleCloseToTray(false))
        );
        assert_eq!(
            parse_tray_menu_command(MENU_ID_SYNC, true),
            Some(TrayCommand::TriggerSync)
        );
        assert_eq!(
            parse_tray_menu_command(MENU_ID_QUIT, true),
            Some(TrayCommand::Quit)
        );
        assert_eq!(parse_tray_menu_command("unknown", false), None);
    }

    #[test]
    fn should_emit_tray_restore_debounces_rapid_clicks() {
        let base = Instant::now();
        let mut last = None;

        assert!(should_emit_tray_restore(&mut last, base));
        assert!(!should_emit_tray_restore(
            &mut last,
            base + Duration::from_millis(50)
        ));
        assert!(!should_emit_tray_restore(
            &mut last,
            base + Duration::from_millis(199)
        ));
        assert!(should_emit_tray_restore(
            &mut last,
            base + Duration::from_millis(200)
        ));
        assert!(!should_emit_tray_restore(
            &mut last,
            base + Duration::from_millis(250)
        ));
    }

    #[test]
    fn system_tray_handle_shutdown_is_idempotent() {
        let (handle, _rx) = SystemTrayHandle::create(true, UiLocale::ZhCn);
        handle.shutdown();
        handle.shutdown();
        handle.set_close_to_tray(false);
        handle.update_locale(UiLocale::En);
    }
}
