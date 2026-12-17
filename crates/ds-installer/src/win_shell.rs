use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;

use crate::cli::absolutize_path;
use crate::extract::{APP_EXE_NAME, ICON_FILE_NAME, UNINSTALL_EXE_NAME};
use crate::win_ui;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNINSTALL_REG_KEY: &str = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\DSNoteRS";

fn system32_tool(rel: &str, fallback: &str) -> PathBuf {
    if cfg!(windows) {
        let root = env::var_os("SystemRoot")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| OsString::from(r"C:\Windows"));
        PathBuf::from(root).join("System32").join(rel)
    } else {
        PathBuf::from(fallback)
    }
}

pub(crate) fn powershell_exe() -> PathBuf {
    system32_tool(r"WindowsPowerShell\v1.0\powershell.exe", "powershell.exe")
}

pub(crate) fn taskkill_exe() -> PathBuf {
    system32_tool("taskkill.exe", "taskkill.exe")
}

#[derive(Debug, Clone, Deserialize)]
pub struct WizardChoices {
    pub confirmed: bool,
    pub install_dir: String,
    pub desktop_shortcut: bool,
    pub start_menu_shortcut: bool,
    pub launch_after: bool,
}

fn apply_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    #[cfg(not(windows))]
    let _ = cmd;
}

fn encode_utf16le_base64(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    STANDARD.encode(bytes)
}

fn run_powershell(script: &str, envs: &[(&str, &str)]) -> Result<Output, String> {
    let encoded = encode_utf16le_base64(script);
    let mut cmd = Command::new(powershell_exe());
    cmd.args([
        "-STA",
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-EncodedCommand",
        &encoded,
    ]);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    apply_no_window(&mut cmd);

    cmd.output()
        .map_err(|e| format!("failed to launch powershell.exe: {e}"))
}

fn run_powershell_checked(script: &str, envs: &[(&str, &str)]) -> Result<(), String> {
    let out = run_powershell(script, envs)?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let detail = if !stderr.is_empty() { stderr } else { stdout };
    Err(format!("powershell exited with {}: {detail}", out.status))
}

pub(crate) fn parse_wizard_output(
    success: bool,
    status: &impl std::fmt::Display,
    stdout_bytes: &[u8],
    stderr_bytes: &[u8],
) -> Result<WizardChoices, String> {
    if !success {
        let stderr = String::from_utf8_lossy(stderr_bytes).trim().to_owned();
        let stdout = String::from_utf8_lossy(stdout_bytes).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!("powershell exited with {status}: {detail}"));
    }
    let stdout = String::from_utf8_lossy(stdout_bytes);
    let json_line = stdout
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("DS_WIZARD_JSON:"))
        .ok_or_else(|| "wizard output missing DS_WIZARD_JSON payload".to_owned())?;
    serde_json::from_str::<WizardChoices>(json_line)
        .map_err(|e| format!("failed parsing wizard choices: {e}"))
}

pub fn run_install_wizard(default_dir: &Path) -> Result<WizardChoices, String> {
    let setup_exe = env::current_exe().unwrap_or_default();
    let default_str = default_dir.to_string_lossy().into_owned();
    let exe_str = setup_exe.to_string_lossy().into_owned();
    let script = win_ui::wizard_script();

    let out = run_powershell(
        &script,
        &[("DS_DEFAULT_DIR", &default_str), ("DS_SETUP_EXE", &exe_str)],
    )?;
    parse_wizard_output(out.status.success(), &out.status, &out.stdout, &out.stderr)
}

pub(crate) fn parse_confirm_uninstall_result(
    success: bool,
    status: &impl std::fmt::Display,
    stdout_bytes: &[u8],
    stderr_bytes: &[u8],
) -> Result<bool, String> {
    let stdout = String::from_utf8_lossy(stdout_bytes).trim().to_owned();
    let stderr = String::from_utf8_lossy(stderr_bytes).trim().to_owned();
    if !success {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            "no error output".to_owned()
        };
        return Err(format!(
            "uninstall confirmation failed with {status}: {detail}"
        ));
    }
    match stdout.as_str() {
        "YES" => Ok(true),
        "NO" => Ok(false),
        other => {
            let detail = if !stderr.is_empty() {
                format!("stdout={other:?}, stderr={stderr}")
            } else {
                format!("stdout={other:?}")
            };
            Err(format!("unexpected uninstall confirmation output ({detail})"))
        }
    }
}

pub fn confirm_uninstall(install_dir: &Path) -> Result<bool, String> {
    let dir_str = install_dir.to_string_lossy().into_owned();
    let script = win_ui::confirm_uninstall_script();
    let out = run_powershell(&script, &[("DS_INSTALL_DIR", &dir_str)])?;
    parse_confirm_uninstall_result(out.status.success(), &out.status, &out.stdout, &out.stderr)
}

pub fn show_message(title: &str, text: &str, is_error: bool) {
    let icon = if is_error { "Error" } else { "Information" };
    let script = win_ui::show_message_script();
    let _ = run_powershell(
        &script,
        &[
            ("DS_MSG_TITLE", title),
            ("DS_MSG_TEXT", text),
            ("DS_MSG_ICON", icon),
        ],
    );
}

pub fn stop_running_app() {
    if !cfg!(windows) {
        return;
    }
    let mut cmd = Command::new(taskkill_exe());
    cmd.args(["/F", "/IM", APP_EXE_NAME]);
    apply_no_window(&mut cmd);
    if let Ok(out) = cmd.output()
        && out.status.success()
    {
        thread::sleep(Duration::from_millis(250));
    }
}

const CREATE_SHORTCUTS_PS: &str = r#"
$ErrorActionPreference = 'Stop'
$ws = New-Object -ComObject WScript.Shell
function New-Lnk($path, $target, $arguments, $workDir, $icon, $desc) {
    $s = $ws.CreateShortcut($path)
    $s.TargetPath = $target
    if ($arguments) { $s.Arguments = $arguments }
    $s.WorkingDirectory = $workDir
    $s.IconLocation = "$icon,0"
    $s.Description = $desc
    $s.Save()
}
if ($env:DS_MK_DESKTOP -eq '1') {
    $d = [Environment]::GetFolderPath('Desktop')
    New-Lnk (Join-Path $d 'DS Note RS.lnk') $env:DS_EXE '' $env:DS_DIR $env:DS_ICON 'DS Note RS'
}
if ($env:DS_MK_MENU -eq '1') {
    $m = Join-Path ([Environment]::GetFolderPath('Programs')) 'DS Note RS'
    New-Item -ItemType Directory -Path $m -Force | Out-Null
    New-Lnk (Join-Path $m 'DS Note RS.lnk') $env:DS_EXE '' $env:DS_DIR $env:DS_ICON 'DS Note RS'
    New-Lnk (Join-Path $m '卸载 DS Note RS.lnk') $env:DS_UNINST '--uninstall' $env:DS_DIR $env:DS_ICON '卸载 DS Note RS'
}
"#;

pub fn create_shortcuts(
    install_dir: &Path,
    desktop: bool,
    start_menu: bool,
) -> Result<(), String> {
    if !desktop && !start_menu {
        return Ok(());
    }
    let install_dir = absolutize_path(install_dir)?;
    let dir_str = install_dir.to_string_lossy().into_owned();
    let exe_str = install_dir.join(APP_EXE_NAME).to_string_lossy().into_owned();
    let icon_str = install_dir.join(ICON_FILE_NAME).to_string_lossy().into_owned();
    let uninst_str = install_dir.join(UNINSTALL_EXE_NAME).to_string_lossy().into_owned();

    run_powershell_checked(
        CREATE_SHORTCUTS_PS,
        &[
            ("DS_DIR", &dir_str),
            ("DS_EXE", &exe_str),
            ("DS_ICON", &icon_str),
            ("DS_UNINST", &uninst_str),
            ("DS_MK_DESKTOP", if desktop { "1" } else { "0" }),
            ("DS_MK_MENU", if start_menu { "1" } else { "0" }),
        ],
    )
}

pub fn remove_shortcuts() -> Result<(), String> {
    let script = r#"
$ErrorActionPreference = 'Stop'
$desktopLnk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'DS Note RS.lnk'
if (Test-Path -LiteralPath $desktopLnk) { Remove-Item -LiteralPath $desktopLnk -Force }
$menuDir = Join-Path ([Environment]::GetFolderPath('Programs')) 'DS Note RS'
if (Test-Path -LiteralPath $menuDir) {
    $dirItem = Get-Item -LiteralPath $menuDir -Force
    if (-not ($dirItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) {
        foreach ($name in @('DS Note RS.lnk', '卸载 DS Note RS.lnk')) {
            $lnk = Join-Path $menuDir $name
            if (Test-Path -LiteralPath $lnk) { Remove-Item -LiteralPath $lnk -Force }
        }
        $rem = @(Get-ChildItem -LiteralPath $menuDir -Force -ErrorAction SilentlyContinue)
        if ($rem.Count -eq 0) { Remove-Item -LiteralPath $menuDir -Force }
    }
}
"#;
    run_powershell_checked(script, &[])
}

pub fn register_uninstall_entry(install_dir: &Path, estimated_kb: u64) -> Result<(), String> {
    let install_dir = absolutize_path(install_dir)?;
    let dir_str = install_dir.to_string_lossy().into_owned();
    let icon_str = install_dir.join(ICON_FILE_NAME).to_string_lossy().into_owned();
    let uninst_exe = install_dir.join(UNINSTALL_EXE_NAME).to_string_lossy().into_owned();
    let kb_str = estimated_kb.to_string();

    let script = r#"
$ErrorActionPreference = 'Stop'
$key = $env:DS_REG_KEY
New-Item -Path $key -Force | Out-Null
Set-ItemProperty -Path $key -Name 'DisplayName' -Value 'DS Note RS'
Set-ItemProperty -Path $key -Name 'DisplayVersion' -Value '0.1.0'
Set-ItemProperty -Path $key -Name 'Publisher' -Value 'ds-note-rs'
Set-ItemProperty -Path $key -Name 'InstallLocation' -Value $env:DS_DIR
Set-ItemProperty -Path $key -Name 'DisplayIcon' -Value $env:DS_ICON
Set-ItemProperty -Path $key -Name 'UninstallString' -Value "`"$env:DS_UNINST`" --uninstall"
Set-ItemProperty -Path $key -Name 'QuietUninstallString' -Value "`"$env:DS_UNINST`" --uninstall --silent"
New-ItemProperty -Path $key -Name 'NoModify' -PropertyType DWord -Value 1 -Force | Out-Null
New-ItemProperty -Path $key -Name 'NoRepair' -PropertyType DWord -Value 1 -Force | Out-Null
New-ItemProperty -Path $key -Name 'EstimatedSize' -PropertyType DWord -Value ([int]$env:DS_KB) -Force | Out-Null
"#;
    run_powershell_checked(
        script,
        &[
            ("DS_REG_KEY", UNINSTALL_REG_KEY),
            ("DS_DIR", &dir_str),
            ("DS_ICON", &icon_str),
            ("DS_UNINST", &uninst_exe),
            ("DS_KB", &kb_str),
        ],
    )
}

pub fn remove_uninstall_entry() -> Result<(), String> {
    let script = r#"
if (Test-Path -LiteralPath $env:DS_REG_KEY) {
    Remove-Item -LiteralPath $env:DS_REG_KEY -Recurse -Force
}
"#;
    run_powershell_checked(script, &[("DS_REG_KEY", UNINSTALL_REG_KEY)])
}

pub fn query_registered_install_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let script = r#"
if (Test-Path -LiteralPath $env:DS_REG_KEY) {
    $p = (Get-ItemProperty -LiteralPath $env:DS_REG_KEY -ErrorAction SilentlyContinue).InstallLocation
    if ($p) { [Console]::Out.Write($p) }
}
"#;
    let out = run_powershell(script, &[("DS_REG_KEY", UNINSTALL_REG_KEY)]).ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if val.is_empty() {
        None
    } else {
        Some(PathBuf::from(val))
    }
}

pub fn launch_installed_app(exe_path: &Path) -> Result<(), String> {
    let exe_path = absolutize_path(exe_path)?;
    let mut cmd = Command::new(&exe_path);
    if let Some(parent) = exe_path.parent() {
        cmd.current_dir(parent);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to launch {}: {e}", exe_path.display()))
}

const SELF_DELETE_PS: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
try { Set-Location -LiteralPath ([System.IO.Path]::GetTempPath()) } catch {}
$uninst = $env:DS_UNINST
$dir = $env:DS_DIR
for ($i = 0; $i -lt 30; $i++) {
    Start-Sleep -Milliseconds 300
    if ($uninst -and (Test-Path -LiteralPath $uninst)) {
        Remove-Item -LiteralPath $uninst -Force -ErrorAction SilentlyContinue
    }
    if (-not $uninst -or -not (Test-Path -LiteralPath $uninst)) {
        break
    }
}
if ($dir -and (Test-Path -LiteralPath $dir)) {
    $items = @(Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue)
    if ($items.Count -eq 0) {
        Remove-Item -LiteralPath $dir -Force -ErrorAction SilentlyContinue
    }
}
"#;

pub(crate) fn build_self_delete_command(install_dir: &Path) -> Command {
    let abs_dir = absolutize_path(install_dir).unwrap_or_else(|_| install_dir.to_path_buf());
    let uninst = abs_dir.join(UNINSTALL_EXE_NAME);
    let encoded = encode_utf16le_base64(SELF_DELETE_PS);
    let mut cmd = Command::new(powershell_exe());
    cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-EncodedCommand", &encoded]);
    cmd.env("DS_UNINST", uninst);
    cmd.env("DS_DIR", abs_dir);
    cmd.current_dir(env::temp_dir());
    apply_no_window(&mut cmd);
    cmd
}

pub fn schedule_self_delete(install_dir: &Path) {
    if !cfg!(windows) {
        return;
    }
    let mut cmd = build_self_delete_command(install_dir);
    let _ = cmd.spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn new_lnk_uses_arguments_param_instead_of_automatic_args() {
        assert!(CREATE_SHORTCUTS_PS.contains("function New-Lnk($path, $target, $arguments, $workDir, $icon, $desc)"));
        assert!(CREATE_SHORTCUTS_PS.contains("if ($arguments) { $s.Arguments = $arguments }"));
        assert!(CREATE_SHORTCUTS_PS.contains("--uninstall"));
        assert!(!CREATE_SHORTCUTS_PS.contains("$args"));
    }

    #[test]
    fn self_delete_command_uses_hidden_powershell_and_env_vars() {
        let dir = Path::new(r"C:\Users\测试 用户\App Data\DS Note RS");
        let cmd = build_self_delete_command(dir);
        assert_eq!(cmd.get_program(), powershell_exe().as_os_str());

        let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().expect("utf-8 arg")).collect();
        let expected_b64 = encode_utf16le_base64(SELF_DELETE_PS);
        assert_eq!(
            args,
            ["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-EncodedCommand", &expected_b64]
        );

        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        let expected_uninst = dir.join(UNINSTALL_EXE_NAME);
        assert!(envs.contains(&(OsStr::new("DS_UNINST"), Some(expected_uninst.as_os_str()))));
        assert!(envs.contains(&(OsStr::new("DS_DIR"), Some(dir.as_os_str()))));

        assert!(SELF_DELETE_PS.contains("$env:DS_UNINST"));
        assert!(SELF_DELETE_PS.contains("$env:DS_DIR"));
        assert!(SELF_DELETE_PS.contains("-LiteralPath"));
    }

    #[test]
    fn confirm_uninstall_surfaces_errors_and_parses_yes_no() {
        assert!(parse_confirm_uninstall_result(true, &"exit status: 0", b"YES", b"#< CLIXML\n").unwrap());
        assert!(!parse_confirm_uninstall_result(true, &"exit status: 0", b"NO\r\n", b"").unwrap());

        let err = parse_confirm_uninstall_result(false, &"exit status: 1", b"", b"boom")
            .expect_err("non-zero exit must fail");
        assert!(err.contains("boom"));

        let err_empty = parse_confirm_uninstall_result(true, &"exit status: 0", b"", b"")
            .expect_err("empty stdout must fail");
        assert!(err_empty.contains("unexpected"));
    }

    #[test]
    fn self_delete_command_normalizes_relative_install_dir() {
        let rel = Path::new("./rel-ds-note-rs");
        let cmd = build_self_delete_command(rel);
        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        let ds_dir = envs
            .iter()
            .find_map(|(k, v)| (*k == OsStr::new("DS_DIR")).then_some(*v).flatten())
            .expect("DS_DIR env");
        let ds_uninst = envs
            .iter()
            .find_map(|(k, v)| (*k == OsStr::new("DS_UNINST")).then_some(*v).flatten())
            .expect("DS_UNINST env");

        let expected_dir = std::path::absolute(rel).expect("absolute dir");
        assert!(
            Path::new(ds_dir).is_absolute(),
            "DS_DIR must be absolute even when current_dir is temp_dir, got {:?}",
            ds_dir
        );
        assert_eq!(Path::new(ds_dir), expected_dir);
        assert_eq!(Path::new(ds_uninst), expected_dir.join(UNINSTALL_EXE_NAME));
    }

    #[test]
    fn parse_wizard_output_parses_marked_json_line_and_rejects_failures() {
        let stdout = b"some warning\nDS_WIZARD_JSON:{\"confirmed\":true,\"install_dir\":\"C:\\\\Apps\\\\DSNoteRS\",\"desktop_shortcut\":true,\"start_menu_shortcut\":false,\"launch_after\":true}\n";
        let choices = parse_wizard_output(true, &"exit status: 0", stdout, b"").expect("wizard json");
        assert!(choices.confirmed);
        assert_eq!(choices.install_dir, r"C:\Apps\DSNoteRS");
        assert!(choices.desktop_shortcut);
        assert!(!choices.start_menu_shortcut);
        assert!(choices.launch_after);

        assert!(parse_wizard_output(false, &"exit status: 1", b"", b"failed").is_err());
        assert!(parse_wizard_output(true, &"exit status: 0", b"no marker", b"").is_err());
    }
}
