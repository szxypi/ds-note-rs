use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};
use zip::ZipArchive;

pub const APP_EXE_NAME: &str = "ds-note-rs.exe";
pub const ICON_FILE_NAME: &str = "icon.ico";
pub const UNINSTALL_EXE_NAME: &str = "uninstall.exe";
const MAX_PAYLOAD_ENTRIES: usize = 32;
const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
static TEMP_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractReport {
    pub exe_path: PathBuf,
    pub icon_path: PathBuf,
    pub exe_sha256: String,
    pub total_bytes: u64,
}

pub fn extract_payload(payload_zip: &[u8], install_dir: &Path) -> Result<ExtractReport, String> {
    reject_if_symlink(install_dir)?;
    fs::create_dir_all(install_dir)
        .map_err(|e| format!("failed to create {}: {e}", install_dir.display()))?;
    reject_if_symlink(install_dir)?;

    let mut archive = ZipArchive::new(Cursor::new(payload_zip))
        .map_err(|e| format!("invalid embedded payload archive: {e}"))?;
    if archive.len() > MAX_PAYLOAD_ENTRIES {
        return Err(format!(
            "payload entry count {} exceeds limit {}",
            archive.len(),
            MAX_PAYLOAD_ENTRIES
        ));
    }

    let mut exe_sha256: Option<String> = None;
    let mut exe_path: Option<PathBuf> = None;
    let mut icon_path: Option<PathBuf> = None;
    let mut total_bytes: u64 = 0;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| format!("failed reading payload entry {idx}: {e}"))?;
        let name = entry.name().to_owned();
        if !is_safe_flat_filename(&name) {
            return Err(format!("unsafe payload entry path: {name}"));
        }
        if entry.is_dir() {
            continue;
        }
        if name != APP_EXE_NAME && name != ICON_FILE_NAME {
            continue;
        }

        let mut buf = Vec::with_capacity(
            usize::try_from(entry.size())
                .unwrap_or(0)
                .min(4 * 1024 * 1024),
        );
        entry
            .take(MAX_ENTRY_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed reading {name} from payload: {e}"))?;
        if (buf.len() as u64) > MAX_ENTRY_BYTES {
            return Err(format!("payload entry {name} exceeds {MAX_ENTRY_BYTES}-byte limit"));
        }
        total_bytes = total_bytes.saturating_add(buf.len() as u64);

        let dest = install_dir.join(&name);
        write_bytes_with_retry(&dest, &buf)?;

        if name == APP_EXE_NAME {
            exe_sha256 = Some(sha256_hex(&buf));
            exe_path = Some(dest);
        } else if name == ICON_FILE_NAME {
            icon_path = Some(dest);
        }
    }

    let exe_path = exe_path.ok_or_else(|| format!("payload missing {APP_EXE_NAME}"))?;
    let icon_path = icon_path.ok_or_else(|| format!("payload missing {ICON_FILE_NAME}"))?;
    let exe_sha256 = exe_sha256.ok_or_else(|| format!("payload missing {APP_EXE_NAME}"))?;

    Ok(ExtractReport {
        exe_path,
        icon_path,
        exe_sha256,
        total_bytes,
    })
}

pub fn copy_self_as_uninstaller(install_dir: &Path) -> Result<PathBuf, String> {
    reject_if_symlink(install_dir)?;
    let current = env::current_exe().map_err(|e| format!("locate current executable: {e}"))?;
    reject_if_symlink(&current)?;
    let dest = install_dir.join(UNINSTALL_EXE_NAME);
    reject_if_symlink(&dest)?;

    if paths_match(&current, &dest) {
        return Ok(dest);
    }

    let meta = fs::metadata(&current)
        .map_err(|e| format!("inspect installer executable {}: {e}", current.display()))?;
    if meta.len() > MAX_ENTRY_BYTES {
        return Err(format!(
            "installer executable {} exceeds {MAX_ENTRY_BYTES}-byte limit",
            current.display()
        ));
    }
    let bytes = fs::read(&current)
        .map_err(|e| format!("read installer executable {}: {e}", current.display()))?;
    write_bytes_with_retry(&dest, &bytes)?;
    Ok(dest)
}

pub fn remove_installed_files(install_dir: &Path) -> Result<bool, String> {
    reject_if_symlink(install_dir)?;
    for name in [APP_EXE_NAME, ICON_FILE_NAME] {
        let p = install_dir.join(name);
        if fs::symlink_metadata(&p).is_ok() {
            remove_file_with_retry(&p)?;
        }
    }

    let uninstall_path = install_dir.join(UNINSTALL_EXE_NAME);
    let self_is_uninstaller = env::current_exe()
        .map(|cur| paths_match(&cur, &uninstall_path))
        .unwrap_or(false);

    if fs::symlink_metadata(&uninstall_path).is_ok() && !self_is_uninstaller {
        remove_file_with_retry(&uninstall_path)?;
        let _ = fs::remove_dir(install_dir);
    }

    Ok(self_is_uninstaller)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn is_safe_flat_filename(name: &str) -> bool {
    if name.is_empty() || name.contains('\\') || name.contains('/') || name.contains(':') {
        return false;
    }
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

fn reject_if_symlink(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "refusing symlink path during installation: {}",
            path.display()
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("failed inspecting {}: {e}", path.display())),
    }
}

fn write_bytes_with_retry(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    reject_if_symlink(dest)?;
    let parent = dest
        .parent()
        .ok_or_else(|| format!("invalid destination path: {}", dest.display()))?;
    let mut last_err = None;
    for attempt in 0..6 {
        let seq = TEMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".ds-inst-tmp-{}-{}.tmp", std::process::id(), seq));
        let mut f = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && attempt < 5 => {
                last_err = Some(e);
                thread::sleep(Duration::from_millis(150));
                continue;
            }
            Err(e) => return Err(format!("failed creating temp file {}: {e}", tmp.display())),
        };
        if let Err(e) = f.write_all(bytes).and_then(|()| f.flush()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(format!("failed writing temp file {}: {e}", tmp.display()));
        }
        drop(f);
        reject_if_symlink(dest)?;
        match fs::rename(&tmp, dest) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && attempt < 5 => {
                let _ = fs::remove_file(&tmp);
                last_err = Some(e);
                thread::sleep(Duration::from_millis(150));
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(format!("failed writing {}: {e}", dest.display()));
            }
        }
    }
    Err(format!(
        "failed writing {} after retries: {}",
        dest.display(),
        last_err.map_or_else(|| "unknown error".to_owned(), |e| e.to_string())
    ))
}

fn remove_file_with_retry(path: &Path) -> Result<(), String> {
    reject_if_symlink(path)?;
    let mut last_err = None;
    for attempt in 0..6 {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && attempt < 5 => {
                last_err = Some(e);
                thread::sleep(Duration::from_millis(150));
            }
            Err(e) => return Err(format!("failed removing {}: {e}", path.display())),
        }
    }
    Err(format!(
        "failed removing {} after retries: {}",
        path.display(),
        last_err.map_or_else(|| "unknown error".to_owned(), |e| e.to_string())
    ))
}

pub fn paths_match(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        if cfg!(windows) {
            return ca
                .to_string_lossy()
                .eq_ignore_ascii_case(&cb.to_string_lossy());
        }
        return ca == cb;
    }
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

pub fn file_size_kb(path: &Path) -> u64 {
    File::open(path)
        .and_then(|f| f.metadata())
        .map(|m| m.len().div_ceil(1024).clamp(1, i32::MAX as u64))
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buf);
            let opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, data) in entries {
                writer.start_file(*name, opts).expect("start zip entry");
                writer.write_all(data).expect("write zip entry");
            }
            writer.finish().expect("finish zip");
        }
        buf.into_inner()
    }

    #[test]
    fn extracts_embedded_payload_to_temp_dir() {
        let payload = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));
        let tmp = TempDir::new().expect("temp dir");
        let report = extract_payload(payload, tmp.path()).expect("extract payload");

        assert!(report.exe_path.is_file());
        assert!(report.icon_path.is_file());
        assert_eq!(report.exe_sha256.len(), 64);
        assert!(report.total_bytes > 0);
    }

    #[test]
    fn rejects_path_traversal_entries() {
        let bad = make_zip(&[("../evil.exe", b"nope")]);
        let tmp = TempDir::new().expect("temp dir");
        let err = extract_payload(&bad, tmp.path()).expect_err("must reject traversal");
        assert!(err.contains("unsafe payload entry"));
    }

    #[test]
    fn rejects_missing_required_files() {
        let incomplete = make_zip(&[(ICON_FILE_NAME, b"ico")]);
        let tmp = TempDir::new().expect("temp dir");
        let err = extract_payload(&incomplete, tmp.path()).expect_err("must reject missing exe");
        assert!(err.contains(APP_EXE_NAME));
    }

    #[test]
    fn rejects_payload_with_excess_entries() {
        let names: Vec<String> = (0..=MAX_PAYLOAD_ENTRIES)
            .map(|i| format!("extra_{i}.txt"))
            .collect();
        let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), b"x".as_slice())).collect();
        let bad = make_zip(&entries);
        let tmp = TempDir::new().expect("temp dir");
        let err = extract_payload(&bad, tmp.path()).expect_err("must reject too many entries");
        assert!(err.contains("exceeds limit"));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_destination() {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new().expect("temp dir");
        let target = tmp.path().join("outside.txt");
        fs::write(&target, b"keep-me").expect("write target");
        let dest_link = tmp.path().join(APP_EXE_NAME);
        symlink(&target, &dest_link).expect("create symlink");

        let zip = make_zip(&[(APP_EXE_NAME, b"new-exe"), (ICON_FILE_NAME, b"ico")]);
        let err = extract_payload(&zip, tmp.path()).expect_err("must reject symlink dest");
        assert!(err.contains("symlink"));
        assert_eq!(fs::read(&target).unwrap(), b"keep-me");
    }
}
