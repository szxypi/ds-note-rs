//! Safe cross-platform system tray integration using `flume::unbounded` and `tray-icon`.

use crate::assets::APP_ICON_32_PNG;
use crate::i18n_ui::UiLocale;
#[cfg(target_os = "windows")]
use crate::i18n_ui::tr;

/// Menu item identifier for restoring the main window.
pub const MENU_ID_RESTORE: &str = "ds-tray-restore";
/// Menu item identifier for toggling close-to-tray behavior.
pub const MENU_ID_CLOSE_TO_TRAY: &str = "ds-tray-close-to-tray";
/// Menu item identifier for triggering manual sync.
pub const MENU_ID_SYNC: &str = "ds-tray-sync";
/// Menu item identifier for exiting the application.
pub const MENU_ID_QUIT: &str = "ds-tray-quit";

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

/// Global lifetime handle keeping the system tray icon alive on Windows and exposing
/// a `flume::Sender<TrayCommand>` bridge plus synchronized menu state.
pub struct SystemTrayHandle {
    #[cfg(target_os = "windows")]
    _tray: Option<tray_icon::TrayIcon>,
    #[cfg(target_os = "windows")]
    close_item: Option<tray_icon::menu::CheckMenuItem>,
    #[cfg(target_os = "windows")]
    restore_item: Option<tray_icon::menu::MenuItem>,
    #[cfg(target_os = "windows")]
    sync_item: Option<tray_icon::menu::MenuItem>,
    #[cfg(target_os = "windows")]
    quit_item: Option<tray_icon::menu::MenuItem>,
    #[cfg(target_os = "windows")]
    close_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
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

            let close_flag =
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(close_to_tray));

            if menu_ok
                && let Ok((rgba, width, height)) = decode_tray_rgba()
                && let Ok(icon) = Icon::from_rgba(rgba, width, height)
            {
                let menu_tx = tx.clone();
                let flag_cb = close_flag.clone();
                MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
                    let id = event.id().as_ref();
                    let next_checked = if id == MENU_ID_CLOSE_TO_TRAY {
                        !flag_cb.fetch_xor(true, std::sync::atomic::Ordering::Relaxed)
                    } else {
                        flag_cb.load(std::sync::atomic::Ordering::Relaxed)
                    };
                    if let Some(cmd) = parse_tray_menu_command(id, next_checked) {
                        let _ = menu_tx.send(cmd);
                    }
                })));

                let click_tx = tx.clone();
                TrayIconEvent::set_event_handler(Some(move |event| {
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
                        let _ = click_tx.send(TrayCommand::RestoreWindow);
                    }
                }));

                if let Ok(tray) = TrayIconBuilder::new()
                    .with_tooltip(tr(locale, "app_title"))
                    .with_icon(icon)
                    .with_menu(Box::new(menu))
                    .with_menu_on_left_click(false)
                    .build()
                {
                    return (
                        Self {
                            _tray: Some(tray),
                            close_item: Some(close_item),
                            restore_item: Some(restore_item),
                            sync_item: Some(sync_item),
                            quit_item: Some(quit_item),
                            close_flag,
                            tx,
                        },
                        rx,
                    );
                }
            }

            (
                Self {
                    _tray: None,
                    close_item: None,
                    restore_item: None,
                    sync_item: None,
                    quit_item: None,
                    close_flag,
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
            self.close_flag
                .store(enabled, std::sync::atomic::Ordering::Relaxed);
            if let Some(item) = &self.close_item {
                item.set_checked(enabled);
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = enabled;
    }

    /// Updates tray menu labels when UI locale changes (`UI-21`).
    pub fn update_locale(&self, locale: UiLocale) {
        #[cfg(target_os = "windows")]
        {
            if let Some(item) = &self.restore_item {
                item.set_text(tr(locale, "tray_open"));
            }
            if let Some(item) = &self.sync_item {
                item.set_text(tr(locale, "sync_now"));
            }
            if let Some(item) = &self.close_item {
                item.set_text(tr(locale, "tray_close_to_tray"));
            }
            if let Some(item) = &self.quit_item {
                item.set_text(tr(locale, "tray_exit"));
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = locale;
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
}
