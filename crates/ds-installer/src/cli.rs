use std::env;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Install,
    Uninstall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallConfig {
    pub mode: Mode,
    pub silent: bool,
    pub install_dir: Option<PathBuf>,
    pub no_shortcuts: bool,
    pub no_registry: bool,
    pub no_launch: bool,
    pub show_help: bool,
}

impl Default for InstallConfig {
    fn default() -> Self {
        Self {
            mode: Mode::Install,
            silent: false,
            install_dir: None,
            no_shortcuts: false,
            no_registry: false,
            no_launch: false,
            show_help: false,
        }
    }
}

pub fn parse_args<I, S>(args: I) -> Result<InstallConfig, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut cfg = InstallConfig::default();
    let mut iter = args.into_iter();
    let _program = iter.next();

    while let Some(arg) = iter.next() {
        let s = arg.as_ref();
        match s {
            "--uninstall" => cfg.mode = Mode::Uninstall,
            "--silent" => cfg.silent = true,
            "--no-shortcuts" => cfg.no_shortcuts = true,
            "--no-registry" => cfg.no_registry = true,
            "--no-launch" => cfg.no_launch = true,
            "--help" | "-h" => cfg.show_help = true,
            "--install-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --install-dir".to_owned())?;
                let trimmed = val.as_ref().trim();
                if trimmed.is_empty() {
                    return Err("--install-dir cannot be empty".to_owned());
                }
                cfg.install_dir = Some(PathBuf::from(trimmed));
            }
            _ if s.starts_with("--install-dir=") => {
                let val = s.trim_start_matches("--install-dir=").trim();
                if val.is_empty() {
                    return Err("--install-dir cannot be empty".to_owned());
                }
                cfg.install_dir = Some(PathBuf::from(val));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if let Some(dir) = &cfg.install_dir {
        validate_install_dir(dir)?;
    }

    Ok(cfg)
}

pub fn default_install_dir() -> PathBuf {
    if let Ok(local) = env::var("LOCALAPPDATA") {
        let trimmed = local.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("DSNoteRS");
        }
    }
    if let Ok(profile) = env::var("USERPROFILE") {
        let trimmed = profile.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("AppData")
                .join("Local")
                .join("DSNoteRS");
        }
    }
    if cfg!(windows) {
        PathBuf::from(r"C:\Users\Public\DSNoteRS")
    } else {
        env::temp_dir().join("DSNoteRS")
    }
}

pub fn validate_install_dir(path: &Path) -> Result<(), String> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("install directory cannot be empty".to_owned());
    }
    if trimmed.chars().any(char::is_control) || trimmed.contains('"') {
        return Err(format!(
            "install directory contains invalid characters: {}",
            path.display()
        ));
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err(format!(
            "refusing UNC network install directory: {}",
            path.display()
        ));
    }
    let normalized = trimmed.replace('/', "\\");
    let stripped = normalized.trim_end_matches('\\');
    let lower = stripped.to_ascii_lowercase();
    let is_drive_root = stripped.len() == 2
        && stripped.as_bytes()[0].is_ascii_alphabetic()
        && stripped.as_bytes()[1] == b':';
    if stripped.is_empty()
        || is_drive_root
        || lower.ends_with(":\\windows")
        || lower.ends_with(":\\windows\\system32")
        || lower.ends_with(":\\windows\\syswow64")
    {
        return Err(format!(
            "refusing root or system directory as install target: {}",
            path.display()
        ));
    }
    for segment in raw.split(['\\', '/']) {
        let part = segment.trim().to_ascii_lowercase();
        if part == "notestation" || part == ".note_data" {
            return Err(format!(
                "refusing to use NoteStation data directory: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

pub(crate) fn absolutize_path(path: &Path) -> Result<PathBuf, String> {
    if !cfg!(windows) && is_windows_absolute_syntax(path) {
        return Ok(path.to_path_buf());
    }
    std::path::absolute(path)
        .map_err(|e| format!("failed resolving path {}: {e}", path.display()))
}

pub fn normalize_install_dir(path: &Path) -> Result<PathBuf, String> {
    validate_install_dir(path)?;
    let abs = absolutize_path(path)?;
    validate_install_dir(&abs)?;
    Ok(abs)
}

fn is_windows_absolute_syntax(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    raw.starts_with(r"\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
}

pub fn help_text() -> &'static str {
    concat!(
        "DS Note RS ",
        env!("CARGO_PKG_VERSION"),
        " Setup\n\n\
Usage: ds-note-rs-setup.exe [OPTIONS]\n\n\
Options:\n  \
  --install-dir <PATH>   Install or uninstall directory (default: %LOCALAPPDATA%\\DSNoteRS)\n  \
  --silent               Run without wizard or confirmation dialogs\n  \
  --no-shortcuts         Skip Desktop and Start Menu shortcuts\n  \
  --no-registry          Skip HKCU Uninstall registry entry\n  \
  --no-launch            Do not launch DS Note RS after installation\n  \
  --uninstall            Uninstall DS Note RS (preserves user note data)\n  \
  -h, --help             Show this help message\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_interactive_args() {
        let cfg = parse_args(["ds-note-rs-setup.exe"]).expect("parse defaults");
        assert_eq!(cfg.mode, Mode::Install);
        assert!(!cfg.silent);
        assert!(cfg.install_dir.is_none());
        assert!(!cfg.no_shortcuts);
        assert!(!cfg.no_registry);
        assert!(!cfg.no_launch);
        assert!(!cfg.show_help);
    }

    #[test]
    fn parses_silent_verify_flags() {
        let cfg = parse_args([
            "ds-note-rs-setup.exe",
            "--silent",
            "--install-dir",
            r"C:\temp\ds-note-rs-verify",
            "--no-shortcuts",
            "--no-registry",
            "--no-launch",
        ])
        .expect("parse silent flags");
        assert_eq!(cfg.mode, Mode::Install);
        assert!(cfg.silent);
        assert_eq!(
            cfg.install_dir,
            Some(PathBuf::from(r"C:\temp\ds-note-rs-verify"))
        );
        assert!(cfg.no_shortcuts);
        assert!(cfg.no_registry);
        assert!(cfg.no_launch);
    }

    #[test]
    fn parses_equals_install_dir_and_uninstall() {
        let cfg = parse_args([
            "uninstall.exe",
            "--uninstall",
            "--silent",
            "--install-dir=D:\\Apps\\DSNoteRS",
        ])
        .expect("parse uninstall flags");
        assert_eq!(cfg.mode, Mode::Uninstall);
        assert!(cfg.silent);
        assert_eq!(cfg.install_dir, Some(PathBuf::from(r"D:\Apps\DSNoteRS")));
    }

    #[test]
    fn rejects_unknown_and_missing_value() {
        assert!(parse_args(["setup.exe", "--unknown"]).is_err());
        assert!(parse_args(["setup.exe", "--install-dir"]).is_err());
        assert!(parse_args(["setup.exe", "--install-dir", "   "]).is_err());
    }

    #[test]
    fn rejects_notestation_directory() {
        let err = parse_args([
            "setup.exe",
            "--install-dir",
            r"C:\Users\scott\AppData\Local\NoteStation",
        ])
        .expect_err("must reject NoteStation dir");
        assert!(err.contains("NoteStation"));
    }

    #[test]
    fn normalize_install_dir_resolves_relative_paths_and_rejects_traversal_to_notestation() {
        let rel = Path::new("./ds-note-rs-rel");
        let normalized = normalize_install_dir(rel).expect("normalize relative path");
        assert!(normalized.is_absolute());
        assert_eq!(normalized, std::path::absolute(rel).expect("absolute"));

        let err = normalize_install_dir(Path::new("sub/../NoteStation"))
            .expect_err("must reject relative traversal into NoteStation");
        assert!(err.contains("NoteStation"));
    }

    #[test]
    fn rejects_unc_quotes_controls_root_and_windows_system_dirs() {
        assert!(validate_install_dir(Path::new(r"\\server\share\DSNoteRS")).is_err());
        assert!(validate_install_dir(Path::new(r#"C:\Apps\"evil"#)).is_err());
        assert!(validate_install_dir(Path::new("C:\\Apps\\bad\ndir")).is_err());
        assert!(validate_install_dir(Path::new(r"C:\")).is_err());
        assert!(validate_install_dir(Path::new("/")).is_err());
        assert!(validate_install_dir(Path::new(r"C:\Windows")).is_err());
        assert!(validate_install_dir(Path::new(r"C:\Windows\System32\")).is_err());
    }
}
