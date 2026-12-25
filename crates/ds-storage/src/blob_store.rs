//! Atomic filesystem blob storage for note HTML, thumbnails, and attachments.
//!
//! Replaces Chromium's sandboxed HTML5 Persistent FileSystem and eliminates
//! JSON `number[]` IPC overhead and permanent-delete orphan blob leaks.

use ds_types::id::is_valid_object_id;
use ds_types::{BlobStore, ObjectId, StorageError};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_BLOB_READ_BYTES: u64 = 256 * 1024 * 1024;
const MAX_FILENAME_BYTES: usize = 200;

fn set_private_dir_mode(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    reject_if_symlink(dir)?;
    fs::create_dir_all(dir)?;
    reject_if_symlink(dir)?;
    set_private_dir_mode(dir)
}

fn reject_if_symlink(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("refusing to follow symlink at {}", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn remove_dir_no_symlinks(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_symlink() || !ft.is_dir() {
            fs::remove_file(&path)?;
        } else {
            remove_dir_no_symlinks(&path)?;
        }
    }
    fs::remove_dir(dir)
}

/// Local filesystem implementation of [`BlobStore`] using write-to-temp + atomic rename.
#[derive(Debug, Clone)]
pub struct FsBlobStore {
    data_dir: PathBuf,
    blobs_dir: PathBuf,
    notes_dir: PathBuf,
    thumbs_dir: PathBuf,
    attachments_dir: PathBuf,
    tmp_dir: PathBuf,
    preview_temp_root: PathBuf,
}

impl FsBlobStore {
    /// Initializes a blob store rooted at `data_dir` (`<data_dir>/blobs/{notes,thumbs,attachments}`).
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] if directory creation fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_storage::blob_store::FsBlobStore;
    /// use ds_types::{BlobStore, ObjectId};
    ///
    /// let tmp = tempfile::tempdir().unwrap();
    /// let store = FsBlobStore::new(tmp.path()).unwrap();
    /// let id = ObjectId::from("note_demo1");
    /// let rel = store.put_note_content(&id, b"<p>Hello</p>").unwrap();
    /// assert_eq!(rel, "blobs/notes/note_demo1.html");
    /// assert_eq!(store.get_note_content(&id).unwrap(), b"<p>Hello</p>");
    /// ```
    pub fn new(data_dir: impl AsRef<Path>) -> Result<Self, StorageError> {
        let preview_temp_root = data_dir.as_ref().join(".preview_tmp");
        Self::with_preview_root(data_dir, preview_temp_root)
    }

    /// Initializes a blob store with an explicit temporary preview extraction directory.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] if directory creation fails.
    pub fn with_preview_root(
        data_dir: impl AsRef<Path>,
        preview_temp_root: impl AsRef<Path>,
    ) -> Result<Self, StorageError> {
        let data_dir = data_dir.as_ref().to_path_buf();
        let blobs_dir = data_dir.join("blobs");
        let notes_dir = blobs_dir.join("notes");
        let thumbs_dir = blobs_dir.join("thumbs");
        let attachments_dir = blobs_dir.join("attachments");
        let tmp_dir = blobs_dir.join(".tmp");
        let preview_temp_root = preview_temp_root.as_ref().to_path_buf();

        for dir in [
            &data_dir,
            &blobs_dir,
            &notes_dir,
            &thumbs_dir,
            &attachments_dir,
            &tmp_dir,
        ] {
            ensure_private_dir(dir)?;
        }

        Ok(Self {
            data_dir,
            blobs_dir,
            notes_dir,
            thumbs_dir,
            attachments_dir,
            tmp_dir,
            preview_temp_root,
        })
    }

    /// Returns the base data directory path.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Returns the temporary preview extraction root directory.
    #[must_use]
    pub fn preview_temp_root(&self) -> &Path {
        &self.preview_temp_root
    }

    /// Resolves a relative blob path returned by `put_*` into a canonical path inside `data_dir`.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] if `rel_path` attempts directory traversal or leaves `blobs/`.
    pub fn resolve_rel_path(&self, rel_path: &str) -> Result<PathBuf, StorageError> {
        let rel = Path::new(rel_path);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid relative blob path: {rel_path}"),
            )));
        }
        let joined = self.data_dir.join(rel);
        if !joined.starts_with(&self.blobs_dir) {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("blob path escapes blobs directory: {rel_path}"),
            )));
        }
        let mut cur = self.data_dir.clone();
        for comp in rel.components() {
            cur.push(comp);
            reject_if_symlink(&cur)?;
        }
        Ok(joined)
    }

    /// Deletes an attachment payload by `file_id`, ignoring missing files.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] if path validation or file removal fails.
    pub fn delete_attachment(&self, file_id: &ObjectId) -> Result<(), StorageError> {
        <Self as BlobStore>::delete_attachment(self, file_id)
    }

    /// Writes a note HTML blob to `notes/<note_id>.html` without per-file `fsync`.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] if path validation or file writing fails.
    pub(crate) fn put_note_content_cached(
        &self,
        note_id: &ObjectId,
        html: &[u8],
    ) -> Result<String, StorageError> {
        let id = validate_id(note_id)?;
        let filename = format!("{id}.html");
        let target = self.notes_dir.join(&filename);
        write_atomic_inner(&target, &self.tmp_dir, html, false)?;
        Ok(format!("blobs/notes/{filename}"))
    }

    /// Deletes the cached HTML blob for `note_id` if present.
    pub fn delete_note_content(&self, note_id: &ObjectId) -> Result<(), StorageError> {
        let id = validate_id(note_id)?;
        remove_if_exists(&self.notes_dir.join(format!("{id}.html")))
    }

    /// Extracts an attachment to `<preview_temp_root>/<file_id>/<sanitized_filename>` for external launch.
    ///
    /// # Errors
    /// Returns [`StorageError`] if the attachment is missing or temp extraction fails.
    pub fn extract_temp_preview(
        &self,
        file_id: &ObjectId,
        filename: &str,
    ) -> Result<PathBuf, StorageError> {
        let bytes = self.get_attachment(file_id)?;
        self.write_temp_preview(file_id, filename, &bytes)
    }

    /// Writes explicit bytes to `<preview_temp_root>/<file_id>/<sanitized_filename>` with private permissions.
    ///
    /// # Errors
    /// Returns [`StorageError`] on path validation or I/O errors.
    pub fn write_temp_preview(
        &self,
        file_id: &ObjectId,
        filename: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, StorageError> {
        let id = validate_id(file_id)?;
        ensure_private_dir(&self.preview_temp_root)?;
        reject_if_symlink(&self.preview_temp_root)?;
        let safe_name = sanitize_filename(filename);
        let dir = self.preview_temp_root.join(id);
        ensure_private_dir(&dir)?;
        reject_if_symlink(&dir)?;
        let dest = dir.join(safe_name);
        reject_if_symlink(&dest)?;
        write_atomic(&dest, &dir, bytes)?;
        Ok(dest)
    }

    /// Removes all staged temporary preview directories created by [`Self::extract_temp_preview`].
    ///
    /// Never follows symlinks and continues cleaning remaining entries if an individual entry is locked.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] if reading the preview directory fails or the root is a symlink.
    pub fn cleanup_temp_previews(&self) -> Result<usize, StorageError> {
        let meta = match fs::symlink_metadata(&self.preview_temp_root) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(err) => return Err(StorageError::Io(err)),
        };
        if meta.file_type().is_symlink() {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to clean symlink preview root",
            )));
        }
        let mut removed = 0usize;
        for entry in fs::read_dir(&self.preview_temp_root)? {
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let res = if ft.is_symlink() || !ft.is_dir() {
                fs::remove_file(&path)
            } else {
                remove_dir_no_symlinks(&path)
            };
            if res.is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

impl BlobStore for FsBlobStore {
    fn put_note_content(&self, note_id: &ObjectId, html: &[u8]) -> Result<String, StorageError> {
        self.put_note_content_cached(note_id, html)
    }

    fn get_note_content(&self, note_id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        let id = validate_id(note_id)?;
        read_blob_or_not_found(
            &self.notes_dir.join(format!("{id}.html")),
            "note content",
            id,
        )
    }

    fn delete_note_blobs(&self, note_id: &ObjectId) -> Result<(), StorageError> {
        let id = validate_id(note_id)?;
        remove_if_exists(&self.notes_dir.join(format!("{id}.html")))?;
        remove_if_exists(&self.thumbs_dir.join(format!("{id}.png")))?;
        Ok(())
    }

    fn put_attachment(&self, file_id: &ObjectId, bytes: &[u8]) -> Result<String, StorageError> {
        let id = validate_id(file_id)?;
        let filename = format!("{id}.bin");
        let target = self.attachments_dir.join(&filename);
        write_atomic(&target, &self.tmp_dir, bytes)?;
        Ok(format!("blobs/attachments/{filename}"))
    }

    fn get_attachment(&self, file_id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        let id = validate_id(file_id)?;
        read_blob_or_not_found(
            &self.attachments_dir.join(format!("{id}.bin")),
            "attachment",
            id,
        )
    }

    fn read_attachment_prefix(
        &self,
        file_id: &ObjectId,
        max_bytes: usize,
    ) -> Result<Vec<u8>, StorageError> {
        let id = validate_id(file_id)?;
        let path = self.attachments_dir.join(format!("{id}.bin"));
        reject_if_symlink(&path)?;
        let mut file = match File::open(&path) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(StorageError::NotFound(format!("attachment blob '{id}'")));
            }
            Err(err) => return Err(StorageError::Io(err)),
        };
        let mut buf = Vec::with_capacity(max_bytes.min(4096));
        (&mut file)
            .take(u64::try_from(max_bytes).unwrap_or(u64::MAX))
            .read_to_end(&mut buf)?;
        Ok(buf)
    }

    fn attachment_len(&self, file_id: &ObjectId) -> Result<Option<u64>, StorageError> {
        let id = validate_id(file_id)?;
        let path = self.attachments_dir.join(format!("{id}.bin"));
        reject_if_symlink(&path)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => Ok(Some(meta.len())),
            Ok(_) => Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("attachment blob '{id}' is not a regular file"),
            ))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(StorageError::Io(err)),
        }
    }

    fn put_thumb(&self, note_id: &ObjectId, png_bytes: &[u8]) -> Result<String, StorageError> {
        let id = validate_id(note_id)?;
        let filename = format!("{id}.png");
        let target = self.thumbs_dir.join(&filename);
        write_atomic(&target, &self.tmp_dir, png_bytes)?;
        Ok(format!("blobs/thumbs/{filename}"))
    }

    fn get_thumb(&self, note_id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        let id = validate_id(note_id)?;
        read_blob_or_not_found(&self.thumbs_dir.join(format!("{id}.png")), "thumbnail", id)
    }

    fn delete_attachment(&self, file_id: &ObjectId) -> Result<(), StorageError> {
        let id = validate_id(file_id)?;
        remove_if_exists(&self.attachments_dir.join(format!("{id}.bin")))
    }

    fn rename_note_blobs(&self, old_id: &ObjectId, new_id: &ObjectId) -> Result<(), StorageError> {
        let old = validate_id(old_id)?;
        let new = validate_id(new_id)?;
        if old == new {
            return Ok(());
        }
        rename_if_exists(
            &self.notes_dir.join(format!("{old}.html")),
            &self.notes_dir.join(format!("{new}.html")),
        )?;
        rename_if_exists(
            &self.thumbs_dir.join(format!("{old}.png")),
            &self.thumbs_dir.join(format!("{new}.png")),
        )?;
        Ok(())
    }

    fn rename_attachment_blob(
        &self,
        old_id: &ObjectId,
        new_id: &ObjectId,
    ) -> Result<(), StorageError> {
        let old = validate_id(old_id)?;
        let new = validate_id(new_id)?;
        if old == new {
            return Ok(());
        }
        rename_if_exists(
            &self.attachments_dir.join(format!("{old}.bin")),
            &self.attachments_dir.join(format!("{new}.bin")),
        )
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("");
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_id(id: &ObjectId) -> Result<&str, StorageError> {
    let raw = id.as_str().trim();
    if !is_valid_object_id(raw) || raw == "." || raw.ends_with('.') || is_windows_reserved_name(raw)
    {
        return Err(StorageError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid blob object id: '{}'", id.as_str()),
        )));
    }
    Ok(raw)
}

fn truncate_filename_preserving_ext(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_owned();
    }
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !ext.is_empty()
        && ext.len() + 1 < max_bytes
    {
        let budget = max_bytes - ext.len() - 1;
        let mut end = budget.min(stem.len());
        while end > 0 && !stem.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = stem[..end].trim_end_matches(['.', ' ']);
        if !prefix.is_empty() {
            return format!("{prefix}.{ext}");
        }
    }
    let mut end = max_bytes.min(name.len());
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

/// Sanitizes an arbitrary attachment/export filename for safe local filesystem storage.
#[must_use]
pub fn sanitize_filename(name: &str) -> String {
    let normalized = name.replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or("attachment.bin");
    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    loop {
        let next = cleaned.trim().trim_matches('.').trim().to_owned();
        if next.len() == cleaned.len() {
            cleaned = next;
            break;
        }
        cleaned = next;
    }
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "_");
    }
    if cleaned.is_empty() {
        return "attachment.bin".to_owned();
    }
    if is_windows_reserved_name(&cleaned) {
        cleaned = format!("_{cleaned}");
    }
    truncate_filename_preserving_ext(&cleaned, MAX_FILENAME_BYTES)
}

fn write_atomic(target: &Path, tmp_dir: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    write_atomic_inner(target, tmp_dir, bytes, true)
}

/// Writes a blob atomically via rename, optionally calling `fsync` on the temp file before rename.
/// Callers skipping `sync` treat the on-disk blob as a derived cache of SQLite WAL state.
fn write_atomic_inner(
    target: &Path,
    tmp_dir: &Path,
    bytes: &[u8],
    sync: bool,
) -> Result<(), StorageError> {
    ensure_private_dir(tmp_dir)?;
    reject_if_symlink(target)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let rnd: u128 = rand::random();
    let tmp_path = tmp_dir.join(format!(
        ".tmp.{}.{}.{:032x}.part",
        std::process::id(),
        seq,
        rnd
    ));

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        if sync {
            file.sync_all()?;
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(StorageError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(StorageError::Io(err));
    }

    Ok(())
}

fn read_blob_or_not_found(path: &Path, kind: &str, id: &str) -> Result<Vec<u8>, StorageError> {
    reject_if_symlink(path)?;
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(StorageError::NotFound(format!("{kind} blob '{id}'")));
        }
        Err(err) => return Err(StorageError::Io(err)),
    };
    let meta = file.metadata()?;
    if meta.len() > MAX_BLOB_READ_BYTES {
        return Err(StorageError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{kind} blob '{id}' exceeds maximum allowed size"),
        )));
    }
    let mut out = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    (&file)
        .take(MAX_BLOB_READ_BYTES + 1)
        .read_to_end(&mut out)?;
    if out.len() as u64 > MAX_BLOB_READ_BYTES {
        return Err(StorageError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{kind} blob '{id}' exceeds maximum allowed size"),
        )));
    }
    Ok(out)
}

fn remove_if_exists(path: &Path) -> Result<(), StorageError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StorageError::Io(err)),
    }
}

fn rename_if_exists(src: &Path, dst: &Path) -> Result<(), StorageError> {
    if src == dst {
        return Ok(());
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StorageError::Io(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_root_defaults_inside_private_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let store = FsBlobStore::new(tmp.path()).unwrap();
        assert_eq!(store.preview_temp_root(), tmp.path().join(".preview_tmp"));
        assert!(
            !store
                .preview_temp_root()
                .starts_with(std::env::temp_dir().join("ds-note-rs"))
        );
    }

    #[test]
    fn sanitize_filename_handles_traversal_reserved_names_and_truncation() {
        assert_eq!(sanitize_filename("../../evil/secret.txt"), "secret.txt");
        assert_eq!(sanitize_filename("CON"), "_CON");
        assert_eq!(sanitize_filename("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_filename("COM1"), "_COM1");
        assert_eq!(sanitize_filename("...  .. "), "attachment.bin");

        let long_name = format!("{}.png", "a".repeat(250));
        let truncated = sanitize_filename(&long_name);
        assert!(truncated.len() <= MAX_FILENAME_BYTES);
        assert!(truncated.ends_with(".png"));
    }

    #[test]
    fn read_attachment_prefix_caps_bytes_without_reading_entire_blob() {
        let tmp = tempfile::tempdir().unwrap();
        let store = FsBlobStore::new(tmp.path()).unwrap();
        let id = ObjectId::from("att_prefix_test");
        store.put_attachment(&id, b"U2FsdGVkX1abcdefghij").unwrap();

        let prefix = store.read_attachment_prefix(&id, 10).unwrap();
        assert_eq!(prefix, b"U2FsdGVkX1");
        assert_eq!(store.attachment_len(&id).unwrap(), Some(20));
        assert_eq!(
            store.attachment_len(&ObjectId::from("att_absent")).unwrap(),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_across_blobs_and_preview_cleanup() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside_secret.txt");
        fs::write(&outside, b"top-secret").unwrap();

        let data_dir = tmp.path().join("profile");
        let store = FsBlobStore::new(&data_dir).unwrap();
        let id = ObjectId::from("att_sym");
        let sym_blob = data_dir
            .join("blobs")
            .join("attachments")
            .join("att_sym.bin");
        symlink(&outside, &sym_blob).unwrap();

        assert!(
            store
                .resolve_rel_path("blobs/attachments/att_sym.bin")
                .is_err()
        );
        assert!(store.get_attachment(&id).is_err());
        assert!(store.read_attachment_prefix(&id, 8).is_err());
        assert!(store.attachment_len(&id).is_err());
        assert!(store.put_attachment(&id, b"overwrite").is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"top-secret");

        fs::create_dir_all(store.preview_temp_root()).unwrap();
        let link_in_preview = store.preview_temp_root().join("leak_link");
        symlink(&outside, &link_in_preview).unwrap();
        let removed = store.cleanup_temp_previews().unwrap();
        assert_eq!(removed, 1);
        assert!(
            outside.exists(),
            "cleanup must unlink symlink without deleting target"
        );
    }
}
