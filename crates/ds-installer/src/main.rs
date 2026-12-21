#![forbid(unsafe_code)]
#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod cli;
mod extract;
mod win_shell;
mod win_ui;

use std::env;
use std::path::{Path, PathBuf};
use std::process;

use cli::{
    Mode, default_install_dir, help_text, normalize_install_dir, parse_args, validate_install_dir,
};
use extract::{
    APP_EXE_NAME, copy_self_as_uninstaller, extract_payload, file_size_kb, remove_installed_files,
};

const PAYLOAD_ZIP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));
const APP_TITLE: &str = concat!("DS Note RS ", env!("CARGO_PKG_VERSION"));

fn main() {
    let silent = env::args().any(|arg| arg == "--silent");
    let exit_code = match run() {
        Ok(()) => 0,
        Err(msg) => {
            eprintln!("ds-note-rs-setup error: {msg}");
            if !silent && cfg!(windows) {
                win_shell::show_message(&format!("{APP_TITLE} 错误"), &msg, true);
            }
            1
        }
    };
    process::exit(exit_code);
}

fn run() -> Result<(), String> {
    let cfg = parse_args(env::args())?;
    if cfg.show_help {
        if !cfg.silent {
            println!("{}", help_text());
        }
        return Ok(());
    }

    match cfg.mode {
        Mode::Install => run_install(&cfg),
        Mode::Uninstall => run_uninstall(&cfg),
    }
}

fn run_install(cfg: &cli::InstallConfig) -> Result<(), String> {
    let default_dir =
        normalize_install_dir(&cfg.install_dir.clone().unwrap_or_else(default_install_dir))?;

    let (install_dir, mk_desktop, mk_menu, launch_after) = if cfg.silent {
        (
            default_dir,
            !cfg.no_shortcuts,
            !cfg.no_shortcuts,
            false,
        )
    } else {
        let choices = win_shell::run_install_wizard(&default_dir)?;
        if !choices.confirmed {
            return Ok(());
        }
        let chosen_dir = normalize_install_dir(Path::new(&choices.install_dir))?;
        (
            chosen_dir,
            choices.desktop_shortcut && !cfg.no_shortcuts,
            choices.start_menu_shortcut && !cfg.no_shortcuts,
            choices.launch_after && !cfg.no_launch,
        )
    };

    perform_install(
        &install_dir,
        mk_desktop,
        mk_menu,
        !cfg.no_registry,
        launch_after,
    )?;

    if !cfg.silent && !launch_after {
        win_shell::show_message(
            &format!("{APP_TITLE} 安装完成"),
            &format!("已成功安装到:\n{}", install_dir.display()),
            false,
        );
    }
    Ok(())
}

fn perform_install(
    install_dir: &Path,
    mk_desktop: bool,
    mk_menu: bool,
    write_registry: bool,
    launch_after: bool,
) -> Result<(), String> {
    let install_dir = normalize_install_dir(install_dir)?;
    win_shell::stop_running_app();

    let report = extract_payload(PAYLOAD_ZIP, &install_dir)?;
    copy_self_as_uninstaller(&install_dir)?;

    if mk_desktop || mk_menu {
        win_shell::create_shortcuts(&install_dir, mk_desktop, mk_menu)?;
    }

    if write_registry {
        let kb = file_size_kb(&report.exe_path);
        win_shell::register_uninstall_entry(&install_dir, kb)?;
    }

    if launch_after {
        win_shell::launch_installed_app(&report.exe_path)?;
    }

    Ok(())
}

fn run_uninstall(cfg: &cli::InstallConfig) -> Result<(), String> {
    let install_dir = resolve_uninstall_dir(cfg.install_dir.clone())?;
    validate_install_dir(&install_dir)?;

    if !cfg.silent && !win_shell::confirm_uninstall(&install_dir)? {
        return Ok(());
    }

    win_shell::stop_running_app();
    if !cfg.no_shortcuts {
        win_shell::remove_shortcuts()?;
    }
    if !cfg.no_registry {
        win_shell::remove_uninstall_entry()?;
    }

    let self_delete = remove_installed_files(&install_dir)?;
    if !cfg.silent {
        win_shell::show_message(
            &format!("{APP_TITLE} 卸载完成"),
            "DS Note RS 已从计算机中移除，%LOCALAPPDATA%\\ds-note-rs 中的笔记数据已保留。",
            false,
        );
    }
    if self_delete {
        win_shell::schedule_self_delete(&install_dir);
    }
    Ok(())
}

fn resolve_uninstall_dir(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    let raw = if let Some(dir) = explicit {
        dir
    } else if let Ok(cur) = env::current_exe()
        && let Some(parent) = cur.parent()
        && parent.join(APP_EXE_NAME).exists()
    {
        parent.to_path_buf()
    } else if let Some(reg_dir) = win_shell::query_registered_install_dir() {
        reg_dir
    } else {
        default_install_dir()
    };
    normalize_install_dir(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn resolve_uninstall_dir_preserves_explicit_absolute_dir() {
        let tmp = TempDir::new().expect("temp dir");
        let resolved =
            resolve_uninstall_dir(Some(tmp.path().to_path_buf())).expect("resolve explicit dir");
        assert_eq!(resolved, tmp.path());
    }

    #[test]
    fn silent_install_and_remove_roundtrip_with_absolute_dir() {
        let tmp = TempDir::new().expect("temp dir");
        let dir = tmp.path().join("DSNoteRS");
        perform_install(&dir, false, false, false, false).expect("perform_install");
        assert!(dir.join(APP_EXE_NAME).is_file());
        assert!(dir.join(extract::ICON_FILE_NAME).is_file());
        assert!(dir.join(extract::UNINSTALL_EXE_NAME).is_file());

        let self_delete = remove_installed_files(&dir).expect("remove_installed_files");
        assert!(!self_delete);
        assert!(!dir.exists());
    }

    #[test]
    fn resolve_uninstall_dir_normalizes_relative_path_to_absolute() {
        let rel = PathBuf::from("./relative-ds-note-rs");
        let resolved = resolve_uninstall_dir(Some(rel.clone())).expect("resolve relative dir");
        assert!(
            resolved.is_absolute(),
            "resolved uninstall dir must be absolute, got {}",
            resolved.display()
        );
        let expected = std::path::absolute(&rel).expect("absolute");
        assert_eq!(resolved, expected);
    }
}
