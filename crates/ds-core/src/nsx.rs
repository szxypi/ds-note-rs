//! Streaming `.nsx` (PKZIP) archive exporter and shared manifest types.
//!
//! Fixes legacy `export_worker.js` / `webview.js` defects:
//! - Rejects 7z archives (`37 7A BC AF 27 1C`) with [`NsxError::InvalidArchive`].
//! - Handles missing attachment blobs gracefully without crashing.
//! - Decrypts locked notes via a caller-provided unlock callback.

use crate::crypto::{
    decrypt_note_html, decrypt_openssl_salted_bytes, is_encrypted_attachment_blob,
    is_salted_ciphertext,
};
use crate::html_plain::extract_brief;
use crate::md5::md5_hex;
use ds_types::{Note, Notebook, NsxError, ObjectId, StorageError, Subtask, Todo};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Seek, Write};
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

pub use crate::nsx_import::import_nsx;

/// 7-Zip file signature rejected explicitly by `.nsx` import.
pub const SEVEN_Z_MAGIC: &[u8; 6] = &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];

/// Manifest (`config.json`) inside an `.nsx` archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NsxConfig {
    /// Notebook entry names in the archive.
    #[serde(default)]
    pub notebook: Vec<String>,
    /// Note entry names in the archive.
    #[serde(default)]
    pub note: Vec<String>,
    /// To-do entry names in the archive.
    #[serde(default)]
    pub todo: Vec<String>,
}

/// Export bundle passed into [`export_nsx`].
#[derive(Debug, Clone, Default)]
pub struct NsxExportBundle {
    /// Notebooks to include.
    pub notebooks: Vec<Notebook>,
    /// Notes to include.
    pub notes: Vec<Note>,
    /// To-do tasks to include.
    pub todos: Vec<Todo>,
}

/// Summary metrics produced by [`export_nsx`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NsxExportStats {
    /// Notebooks written.
    pub notebooks: usize,
    /// Notes written.
    pub notes: usize,
    /// To-dos written.
    pub todos: usize,
    /// Attachment binary entries written.
    pub attachments: usize,
    /// Missing local attachment blobs skipped cleanly without panicking.
    pub skipped_missing_blobs: usize,
    /// Encrypted notes skipped because no unlock passphrase was provided.
    pub skipped_encrypted: usize,
    /// Non-fatal warnings encountered during export.
    pub warnings: Vec<String>,
}

/// Imported archive contents returned by [`import_nsx`].
#[derive(Debug, Clone, Default)]
pub struct NsxImportResult {
    /// Parsed notebooks.
    pub notebooks: Vec<Notebook>,
    /// Parsed notes.
    pub notes: Vec<Note>,
    /// Parsed to-do tasks.
    pub todos: Vec<Todo>,
    /// Raw attachment bytes keyed by archive entry name (`file_<md5>` or `file_enc_...`).
    pub blobs: BTreeMap<String, Vec<u8>>,
    /// Raw attachment bytes keyed directly by minted [`Attachment::file_id`](ds_types::Attachment::file_id).
    pub file_blobs: BTreeMap<ObjectId, Vec<u8>>,
    /// Mapping from archive note entry ID to minted local note [`ObjectId`].
    pub note_id_map: BTreeMap<String, ObjectId>,
    /// Mapping from archive todo entry ID to minted local todo [`ObjectId`].
    pub todo_id_map: BTreeMap<String, ObjectId>,
    /// Non-fatal import warnings (e.g. missing attachment payloads).
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct NsxNotebookJson {
    pub(crate) category: String,
    pub(crate) title: String,
    pub(crate) ctime: i64,
    pub(crate) mtime: i64,
    #[serde(default)]
    pub(crate) stack: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct NsxAttachmentJson {
    pub(crate) md5: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) size: u64,
    #[serde(default)]
    pub(crate) width: u32,
    #[serde(default)]
    pub(crate) height: u32,
    #[serde(default, rename = "type")]
    pub(crate) mime_type: String,
    #[serde(default)]
    pub(crate) ctime: i64,
    #[serde(default, rename = "ref")]
    pub(crate) ref_id: Option<String>,
    #[serde(default)]
    pub(crate) pdf_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct NsxNoteJson {
    pub(crate) category: String,
    pub(crate) parent_id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) thumb: Option<String>,
    pub(crate) mtime: i64,
    pub(crate) ctime: i64,
    #[serde(default)]
    pub(crate) latitude: Option<f64>,
    #[serde(default)]
    pub(crate) longitude: Option<f64>,
    #[serde(default)]
    pub(crate) encrypt: bool,
    #[serde(default)]
    pub(crate) attachment: BTreeMap<String, NsxAttachmentJson>,
    #[serde(default)]
    pub(crate) brief: String,
    #[serde(default)]
    pub(crate) content: String,
    #[serde(default)]
    pub(crate) tag: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct NsxTodoJson {
    pub(crate) category: String,
    #[serde(default)]
    pub(crate) parent_id: Option<String>,
    #[serde(default)]
    pub(crate) note_id: Option<String>,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) star: bool,
    #[serde(default)]
    pub(crate) done: bool,
    #[serde(default)]
    pub(crate) comment: String,
    #[serde(default)]
    pub(crate) priority: u8,
    #[serde(default)]
    pub(crate) due_date: Option<i64>,
    #[serde(default)]
    pub(crate) reminder_offset: Option<i64>,
    #[serde(default)]
    pub(crate) items: Vec<Subtask>,
}

/// Sanitizes an entity ID for `.nsx` ZIP entry names, removing path separators,
/// traversal sequences (`..`), NULs, and control characters.
#[must_use]
pub fn sanitize_nsx_id(id: &str) -> String {
    let mut out: String = id
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | '\0') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    while out.contains("..") {
        out = out.replace("..", "__");
    }
    if out.is_empty() || out == "." {
        "_".to_owned()
    } else {
        out
    }
}

/// Streams notebooks, notes, to-dos, and verified attachment blobs into an `.nsx` ZIP archive.
///
/// # Errors
/// Returns [`NsxError`] on ZIP write/serialization failures or invalid passphrases
/// returned by `unlock_note`.
pub fn export_nsx<W: Write + Seek>(
    writer: W,
    bundle: &NsxExportBundle,
    blob_reader: &dyn Fn(&ObjectId) -> Result<Vec<u8>, StorageError>,
    unlock_note: &mut dyn FnMut(&Note) -> Option<String>,
) -> Result<NsxExportStats, NsxError> {
    let mut zip = ZipWriter::new(writer);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut config = NsxConfig::default();
    let mut stats = NsxExportStats::default();
    let mut written_files: BTreeSet<String> = BTreeSet::new();

    for nb in &bundle.notebooks {
        let entry_id = alloc_unique_entry(&mut written_files, nb.object_id.as_str());
        let record = NsxNotebookJson {
            category: "notebook".to_owned(),
            title: nb.title.clone(),
            ctime: nb.ctime,
            mtime: nb.mtime,
            stack: nb.stack.clone(),
        };
        write_json_entry(&mut zip, opts, &entry_id, &record)?;
        config.notebook.push(entry_id);
        stats.notebooks += 1;
    }

    for note in &bundle.notes {
        let is_locked = note.encrypt || is_salted_ciphertext(&note.content);
        let (note_pass, content) = if is_locked {
            let Some(pass) = unlock_note(note) else {
                stats.skipped_encrypted += 1;
                stats
                    .warnings
                    .push(format!("skipped locked note {}", note.object_id));
                continue;
            };
            let plain = decrypt_note_html(&note.content, &pass)
                .map_err(|e| NsxError::InvalidArchive(format!("decrypt {}: {e}", note.object_id)))?;
            (Some(pass), plain)
        } else {
            (None, note.content.clone())
        };

        let mut att_map = BTreeMap::new();
        for (k, att) in &note.attachments {
            match blob_reader(&att.file_id) {
                Ok(raw_bytes) => {
                    let was_encrypted = att.encrypt || is_encrypted_attachment_blob(&raw_bytes);
                    let bytes = if was_encrypted {
                        let pass = note_pass
                            .clone()
                            .or_else(|| unlock_note(note))
                            .ok_or_else(|| {
                                NsxError::InvalidArchive(format!(
                                    "missing passphrase for encrypted attachment {}",
                                    att.file_id
                                ))
                            })?;
                        decrypt_openssl_salted_bytes(&raw_bytes, &pass).map_err(|e| {
                            NsxError::InvalidArchive(format!(
                                "decrypt attachment {}: {e}",
                                att.file_id
                            ))
                        })?
                    } else {
                        raw_bytes
                    };
                    let digest = md5_hex(&bytes);
                    let blob_name = format!("file_{digest}");
                    if written_files.insert(blob_name.clone()) {
                        zip.start_file(&blob_name, opts).map_err(zip_to_nsx)?;
                        zip.write_all(&bytes)?;
                        stats.attachments += 1;
                    }
                    att_map.insert(
                        k.clone(),
                        NsxAttachmentJson {
                            md5: digest,
                            name: att.filename.clone(),
                            size: bytes.len() as u64,
                            width: att.width,
                            height: att.height,
                            mime_type: att.mime_type.clone(),
                            ctime: att.ctime,
                            ref_id: att.ref_id.clone(),
                            pdf_ref: att.pdf_ref.clone(),
                        },
                    );
                }
                Err(err) => {
                    stats.skipped_missing_blobs += 1;
                    stats
                        .warnings
                        .push(format!("missing blob {} ({err})", att.file_id));
                }
            }
        }

        let entry_id = alloc_unique_entry(&mut written_files, note.object_id.as_str());
        let record = NsxNoteJson {
            category: "note".to_owned(),
            parent_id: sanitize_nsx_id(note.parent_id.as_str()),
            title: note.title.clone(),
            thumb: note.thumb.clone(),
            mtime: note.mtime,
            ctime: note.ctime,
            latitude: note.latitude,
            longitude: note.longitude,
            encrypt: false,
            attachment: att_map,
            brief: extract_brief(&content, 120),
            content,
            tag: note.tags.clone(),
        };
        write_json_entry(&mut zip, opts, &entry_id, &record)?;
        config.note.push(entry_id);
        stats.notes += 1;
    }

    for todo in &bundle.todos {
        let entry_id = alloc_unique_entry(&mut written_files, todo.object_id.as_str());
        let record = NsxTodoJson {
            category: "todo".to_owned(),
            parent_id: todo
                .parent_id
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(sanitize_nsx_id),
            note_id: todo.note_id.as_ref().map(|id| sanitize_nsx_id(id.as_str())),
            title: todo.title.clone(),
            star: todo.star,
            done: todo.done,
            comment: todo.comment.clone(),
            priority: todo.priority as u8,
            due_date: todo.due_date,
            reminder_offset: todo.reminder_offset,
            items: todo.subtasks.clone(),
        };
        write_json_entry(&mut zip, opts, &entry_id, &record)?;
        config.todo.push(entry_id);
        stats.todos += 1;
    }

    write_json_entry(&mut zip, opts, "config.json", &config)?;
    zip.finish().map_err(zip_to_nsx)?;
    Ok(stats)
}

fn alloc_unique_entry(written_files: &mut BTreeSet<String>, raw_id: &str) -> String {
    let base = sanitize_nsx_id(raw_id);
    let candidate = if base.eq_ignore_ascii_case("config.json") {
        format!("item_{base}")
    } else {
        base
    };
    if written_files.insert(candidate.clone()) {
        return candidate;
    }
    let mut suffix = 1usize;
    loop {
        let next = format!("{candidate}_{suffix}");
        if !next.eq_ignore_ascii_case("config.json") && written_files.insert(next.clone()) {
            return next;
        }
        suffix += 1;
    }
}

fn write_json_entry<W: Write + Seek, T: Serialize>(
    zip: &mut ZipWriter<W>,
    opts: SimpleFileOptions,
    name: &str,
    value: &T,
) -> Result<(), NsxError> {
    zip.start_file(name, opts).map_err(zip_to_nsx)?;
    let bytes = serde_json::to_vec(value)
        .map_err(|e| NsxError::InvalidArchive(format!("json encode {name}: {e}")))?;
    zip.write_all(&bytes)?;
    Ok(())
}

pub(crate) fn zip_to_nsx(err: ZipError) -> NsxError {
    match err {
        ZipError::FileNotFound => NsxError::MissingEntry("archive entry not found".to_owned()),
        ZipError::Io(io_err) => NsxError::Io(io_err),
        other => NsxError::InvalidArchive(other.to_string()),
    }
}
