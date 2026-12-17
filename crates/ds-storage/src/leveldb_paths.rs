//! Pure safe Rust reader for Chromium's `File System/000/p/Paths/` LevelDB table.
//!
//! Resolves Chromium's `FileSystemDirectoryDatabase` Pickle records into virtual
//! paths (for example `/note/<id>/content` -> `<p_dir>/00/00000005`).

use crate::leveldb_codec::{
    LevelEntry, parse_sstable, parse_write_batch, read_length_prefixed, read_log_records,
    read_varint32, read_varint64,
};
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

pub(crate) const MAX_LEGACY_BLOB_BYTES: u64 = 256 * 1024 * 1024;
const MAX_LEVELDB_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CURRENT_BYTES: u64 = 4096;

pub(crate) fn is_non_symlink_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
}

pub(crate) fn is_regular_non_symlink_path_under(root: &Path, full: &Path) -> bool {
    let Ok(rel) = full.strip_prefix(root) else {
        return false;
    };
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return false;
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return false;
    }
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        let Ok(meta) = fs::symlink_metadata(&cur) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
    }
    fs::symlink_metadata(full).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
}

pub(crate) fn read_regular_file_capped(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let sym = fs::symlink_metadata(path).ok()?;
    if sym.file_type().is_symlink() || !sym.is_file() || sym.len() > max_bytes {
        return None;
    }
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut out = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    (&file).take(max_bytes + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= max_bytes).then_some(out)
}

#[derive(Debug, Clone)]
struct DirNode {
    parent_id: i64,
    data_path: String,
    name: String,
}

/// Resolves virtual paths (such as `/note/<id>/content`) inside a Chromium Persistent
/// FileSystem directory (`File System/000/p/`) by reading `Paths/` LevelDB tables.
pub(crate) fn load_chromium_fs_map(fs_root: &Path) -> Option<HashMap<String, PathBuf>> {
    let p_dir = find_chromium_p_dir(fs_root)?;
    let paths_dir = p_dir.join("Paths");
    let live_kv = read_leveldb_live_map(&paths_dir)?;
    let mut nodes: HashMap<i64, DirNode> = HashMap::new();

    for (key_bytes, val_bytes) in live_kv {
        let Ok(key_str) = std::str::from_utf8(&key_bytes) else {
            continue;
        };
        let Ok(node_id) = key_str.parse::<i64>() else {
            continue;
        };
        if let Some(node) = parse_file_info_pickle(&val_bytes) {
            nodes.insert(node_id, node);
        }
    }

    let mut resolved = HashMap::new();
    for (&node_id, node) in &nodes {
        if node.data_path.trim().is_empty() {
            continue;
        }
        let Some(vpath) = build_virtual_path(node_id, &nodes) else {
            continue;
        };
        if let Some(backing) = resolve_backing_path(&p_dir, &node.data_path) {
            resolved.insert(vpath, backing);
        }
    }
    Some(resolved)
}

fn find_chromium_p_dir(root: &Path) -> Option<PathBuf> {
    if !is_non_symlink_dir(root) {
        return None;
    }
    if root.file_name().and_then(|n| n.to_str()) == Some("Paths")
        && let Some(parent) = root.parent()
        && is_non_symlink_dir(parent)
    {
        return Some(parent.to_path_buf());
    }
    for candidate in [
        root.to_path_buf(),
        root.join("p"),
        root.join("000").join("p"),
        root.join("File System").join("000").join("p"),
    ] {
        if is_non_symlink_dir(&candidate) && is_non_symlink_dir(&candidate.join("Paths")) {
            return Some(candidate);
        }
    }
    let fs_dir = root.join("File System");
    if is_non_symlink_dir(&fs_dir)
        && let Ok(entries) = fs::read_dir(&fs_dir)
    {
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|e| !e.file_type().is_ok_and(|t| t.is_symlink()))
            .map(|e| e.path().join("p"))
            .filter(|p| is_non_symlink_dir(p) && is_non_symlink_dir(&p.join("Paths")))
            .collect();
        dirs.sort();
        if let Some(first) = dirs.into_iter().next() {
            return Some(first);
        }
    }
    None
}

pub(crate) fn sanitize_relative_subpath(raw: &str, allow_leading_slash: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    if trimmed.starts_with('\\') || trimmed.starts_with("//") {
        return None;
    }
    if !allow_leading_slash && trimmed.starts_with('/') {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let rel = if allow_leading_slash {
        normalized.trim_start_matches('/')
    } else {
        normalized.as_str()
    };
    if rel.is_empty() {
        return None;
    }
    let bytes = rel.as_bytes();
    if (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') || rel.contains(':')
    {
        return None;
    }
    let mut clean_parts = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        clean_parts.push(seg);
    }
    let joined = clean_parts.join("/");
    let p = Path::new(&joined);
    if p.is_absolute()
        || p.components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    Some(joined)
}

fn resolve_backing_path(p_dir: &Path, raw_data_path: &str) -> Option<PathBuf> {
    let rel = sanitize_relative_subpath(raw_data_path, false)?;
    let direct = p_dir.join(&rel);
    if is_regular_non_symlink_path_under(p_dir, &direct) {
        return Some(direct);
    }
    let bucket_dir = p_dir.join("00");
    let bucket_fallback = bucket_dir.join(&rel);
    if is_non_symlink_dir(&bucket_dir) && is_regular_non_symlink_path_under(&bucket_dir, &bucket_fallback) {
        return Some(bucket_fallback);
    }
    None
}

fn build_virtual_path(mut node_id: i64, nodes: &HashMap<i64, DirNode>) -> Option<String> {
    let mut segments: Vec<&str> = Vec::new();
    for _ in 0..64 {
        if node_id == 0 {
            break;
        }
        let node = nodes.get(&node_id)?;
        if !node.name.is_empty() && node.name != "/" {
            segments.push(&node.name);
        }
        if node.parent_id == node_id || node.parent_id < 0 {
            break;
        }
        node_id = node.parent_id;
    }
    segments.reverse();
    if segments.is_empty() {
        None
    } else {
        Some(format!("/{}", segments.join("/")))
    }
}

fn parse_file_info_pickle(raw: &[u8]) -> Option<DirNode> {
    if raw.len() < 4 {
        return None;
    }
    let payload_len = u32::from_le_bytes(raw[0..4].try_into().ok()?) as usize;
    let payload_end = 4_usize.checked_add(payload_len)?;
    let payload = raw.get(4..payload_end)?;
    let mut pos = 0usize;

    let parent_end = pos.checked_add(8)?;
    let parent_id = i64::from_le_bytes(payload.get(pos..parent_end)?.try_into().ok()?);
    pos = parent_end;
    let data_path = read_pickle_string(payload, &mut pos)?;
    let name = read_pickle_string(payload, &mut pos)?;
    Some(DirNode {
        parent_id,
        data_path,
        name,
    })
}

fn read_pickle_string(payload: &[u8], pos: &mut usize) -> Option<String> {
    let hdr_end = pos.checked_add(4)?;
    let byte_len = u32::from_le_bytes(payload.get(*pos..hdr_end)?.try_into().ok()?) as usize;
    *pos = hdr_end;
    let str_end = pos.checked_add(byte_len)?;
    let slice = payload.get(*pos..str_end)?;
    let padded = byte_len.checked_add(3)? & !3;
    *pos = pos.saturating_add(padded).min(payload.len());
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn read_leveldb_live_map(paths_dir: &Path) -> Option<HashMap<Vec<u8>, Vec<u8>>> {
    if !is_non_symlink_dir(paths_dir) {
        return None;
    }
    let entries_dir = fs::read_dir(paths_dir).ok()?;
    let mut sstables: Vec<(u64, PathBuf)> = Vec::new();
    let mut logs: Vec<(u64, PathBuf)> = Vec::new();

    for entry in entries_dir.filter_map(Result::ok) {
        let path = entry.path();
        if !is_regular_non_symlink_path_under(paths_dir, &path) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(ext, "ldb" | "sst")
            && let Ok(num) = stem.parse::<u64>()
        {
            sstables.push((num, path));
        } else if ext == "log"
            && let Ok(num) = stem.parse::<u64>()
        {
            logs.push((num, path));
        }
    }

    if let Some((ref live_ssts, min_log)) = read_manifest_state(paths_dir) {
        sstables.retain(|(num, _)| live_ssts.contains(num));
        if let Some(log_floor) = min_log {
            logs.retain(|(num, _)| *num >= log_floor);
        }
    }

    sstables.sort_by_key(|(n, _)| *n);
    logs.sort_by_key(|(n, _)| *n);

    let mut all_records: Vec<LevelEntry> = Vec::new();
    for (_, path) in sstables {
        if let Some(bytes) = read_regular_file_capped(&path, MAX_LEVELDB_FILE_BYTES) {
            parse_sstable(&bytes, &mut all_records);
        }
    }
    for (_, path) in logs {
        if let Some(bytes) = read_regular_file_capped(&path, MAX_LEVELDB_FILE_BYTES) {
            for batch in read_log_records(&bytes) {
                parse_write_batch(&batch, &mut all_records);
            }
        }
    }

    let mut latest: HashMap<Vec<u8>, (u64, bool, Vec<u8>)> = HashMap::new();
    for rec in all_records {
        match latest.get(&rec.key) {
            Some((existing_seq, _, _)) if *existing_seq >= rec.seq => {}
            _ => {
                latest.insert(rec.key, (rec.seq, rec.is_value, rec.value));
            }
        }
    }

    Some(
        latest
            .into_iter()
            .filter_map(|(k, (_, is_val, v))| is_val.then_some((k, v)))
            .collect(),
    )
}

fn is_safe_manifest_filename(name: &str) -> bool {
    if name.is_empty()
        || name.contains('\0')
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains("..")
    {
        return false;
    }
    let p = Path::new(name);
    !p.is_absolute()
        && p.components().count() == 1
        && matches!(p.components().next(), Some(std::path::Component::Normal(_)))
}

fn read_manifest_state(paths_dir: &Path) -> Option<(BTreeSet<u64>, Option<u64>)> {
    let current_path = paths_dir.join("CURRENT");
    if !is_regular_non_symlink_path_under(paths_dir, &current_path) {
        return None;
    }
    let current_bytes = read_regular_file_capped(&current_path, MAX_CURRENT_BYTES)?;
    let current = std::str::from_utf8(&current_bytes).ok()?;
    let manifest_name = current.trim();
    if !is_safe_manifest_filename(manifest_name) {
        return None;
    }
    let manifest_path = paths_dir.join(manifest_name);
    if !is_regular_non_symlink_path_under(paths_dir, &manifest_path) {
        return None;
    }
    let bytes = read_regular_file_capped(&manifest_path, MAX_MANIFEST_BYTES)?;
    let mut live_ssts = BTreeSet::new();
    let mut log_number = None;

    for record in read_log_records(&bytes) {
        let mut pos = 0usize;
        while pos < record.len() {
            let Some(tag) = read_varint32(&record, &mut pos) else {
                break;
            };
            match tag {
                1 => {
                    if read_length_prefixed(&record, &mut pos).is_none() {
                        break;
                    }
                }
                2 => log_number = read_varint64(&record, &mut pos),
                3 | 4 | 9 => {
                    if read_varint64(&record, &mut pos).is_none() {
                        break;
                    }
                }
                5 => {
                    if read_varint32(&record, &mut pos).is_none()
                        || read_length_prefixed(&record, &mut pos).is_none()
                    {
                        break;
                    }
                }
                6 => {
                    if read_varint32(&record, &mut pos).is_none() {
                        break;
                    }
                    let Some(file_num) = read_varint64(&record, &mut pos) else {
                        break;
                    };
                    live_ssts.remove(&file_num);
                }
                7 => {
                    if read_varint32(&record, &mut pos).is_none() {
                        break;
                    }
                    let Some(file_num) = read_varint64(&record, &mut pos) else {
                        break;
                    };
                    if read_varint64(&record, &mut pos).is_none()
                        || read_length_prefixed(&record, &mut pos).is_none()
                        || read_length_prefixed(&record, &mut pos).is_none()
                    {
                        break;
                    }
                    live_ssts.insert(file_num);
                }
                _ => break,
            }
        }
    }
    Some((live_ssts, log_number))
}

#[cfg(test)]
mod tests {
    use super::{is_safe_manifest_filename, parse_file_info_pickle, sanitize_relative_subpath};

    #[test]
    fn path_sanitization_rejects_windows_drives_unc_and_traversal() {
        assert_eq!(sanitize_relative_subpath("00/00000004", false).as_deref(), Some("00/00000004"));
        assert_eq!(sanitize_relative_subpath("/note/n1/content", true).as_deref(), Some("note/n1/content"));
        assert!(sanitize_relative_subpath("/00/00000004", false).is_none());
        assert!(sanitize_relative_subpath(r"C:\Windows\win.ini", true).is_none());
        assert!(sanitize_relative_subpath("C:secret.txt", true).is_none());
        assert!(sanitize_relative_subpath(r"\\server\share\file", true).is_none());
        assert!(sanitize_relative_subpath(r"\Windows\win.ini", true).is_none());
        assert!(sanitize_relative_subpath("note/../secret", true).is_none());
        assert!(sanitize_relative_subpath("note/./secret", true).is_none());

        assert!(is_safe_manifest_filename("MANIFEST-000001"));
        assert!(!is_safe_manifest_filename("/etc/passwd"));
        assert!(!is_safe_manifest_filename(r"C:\MANIFEST-000001"));
        assert!(!is_safe_manifest_filename("sub/MANIFEST-000001"));
        assert!(!is_safe_manifest_filename(".."));
    }

    #[test]
    fn pickle_parser_rejects_u32_max_lengths_cleanly() {
        let mut bad_payload = u32::MAX.to_le_bytes().to_vec();
        bad_payload.extend_from_slice(&[0_u8; 16]);
        assert!(parse_file_info_pickle(&bad_payload).is_none());

        let mut bad_str = Vec::new();
        bad_str.extend_from_slice(&20_u32.to_le_bytes());
        bad_str.extend_from_slice(&0_i64.to_le_bytes());
        bad_str.extend_from_slice(&u32::MAX.to_le_bytes());
        bad_str.extend_from_slice(&[0_u8; 8]);
        assert!(parse_file_info_pickle(&bad_str).is_none());
    }
}
