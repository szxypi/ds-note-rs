//! Streaming `.nsx` (PKZIP) archive importer and round-trip property tests.

use crate::html::{HtmlNode, NoteLinkTarget, parse_html, sanitize_note_html, serialize_html};
use crate::html_plain::extract_brief;
use crate::nsx::{
    NsxConfig, NsxImportResult, NsxNoteJson, NsxNotebookJson, NsxTodoJson, SEVEN_Z_MAGIC,
    sanitize_nsx_id, zip_to_nsx,
};
use ds_types::{
    Attachment, LocalPrefix, Note, Notebook, NsxError, ObjectId, OwnerInfo, PermissionLevel,
    Todo, TodoPriority,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{Read, Seek};
use zip::ZipArchive;
use zip::result::ZipError;

const MAX_NSX_ENTRIES: usize = 10_000;
const MAX_NSX_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_NSX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_NSX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_NSX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_INITIAL_ALLOC_BYTES: u64 = 1024 * 1024;

fn read_magic_prefix<R: Read>(reader: &mut R, buf: &mut [u8; 6]) -> Result<usize, std::io::Error> {
    let mut read_len = 0;
    while read_len < buf.len() {
        match reader.read(&mut buf[read_len..]) {
            Ok(0) => break,
            Ok(n) => read_len += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(read_len)
}

fn sanitize_imported_filename(name: &str) -> String {
    let mut cleaned: String = name
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect();
    cleaned = cleaned.trim().to_owned();
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "_");
    }
    if cleaned.is_empty() || cleaned == "." {
        "attachment".to_owned()
    } else {
        cleaned
    }
}

/// Imports notebooks, notes, to-dos, and attachment payloads from an `.nsx` archive.
///
/// # Errors
/// - Returns [`NsxError::InvalidArchive`] if the file starts with 7z magic, has invalid ZIP/JSON,
///   contains traversal entry names, symlinks, or exceeds decompression/materialization size bounds.
/// - Returns [`NsxError::MissingEntry`] if `config.json` or declared metadata entries are missing.
pub fn import_nsx<R: Read + Seek>(mut reader: R) -> Result<NsxImportResult, NsxError> {
    let mut header = [0u8; 6];
    let n = read_magic_prefix(&mut reader, &mut header)?;
    if n == 6 && &header == SEVEN_Z_MAGIC {
        return Err(NsxError::InvalidArchive(
            "7z archives are not valid .nsx PKZIP packages".to_owned(),
        ));
    }
    reader.rewind()?;

    let mut archive = ZipArchive::new(reader).map_err(zip_to_nsx)?;
    if archive.len() > MAX_NSX_ENTRIES {
        return Err(NsxError::InvalidArchive(format!(
            "NSX archive contains too many entries ({})",
            archive.len()
        )));
    }
    let mut total_read = 0u64;
    let mut total_materialized = 0u64;
    let config: NsxConfig = read_json_entry(
        &mut archive,
        "config.json",
        MAX_NSX_CONFIG_BYTES,
        &mut total_read,
    )?;
    if config.notebook.len() + config.note.len() + config.todo.len() > MAX_NSX_ENTRIES {
        return Err(NsxError::InvalidArchive(
            "NSX config manifest exceeds maximum allowed entry count".to_owned(),
        ));
    }
    let mut result = NsxImportResult::default();
    let mut nb_id_map: BTreeMap<String, ObjectId> = BTreeMap::new();
    let mut note_id_map: BTreeMap<String, ObjectId> = BTreeMap::new();

    for nb_key in &config.notebook {
        validate_entry_name(nb_key)?;
        let parsed: NsxNotebookJson =
            read_json_entry(&mut archive, nb_key, MAX_NSX_CONFIG_BYTES, &mut total_read)?;
        let local_id = ObjectId::mint_local(LocalPrefix::Notebook);
        nb_id_map.insert(nb_key.clone(), local_id.clone());
        result.notebooks.push(Notebook {
            object_id: local_id,
            remote_object_id: None,
            title: parsed.title,
            owner: OwnerInfo::default(),
            acl: None,
            ver: String::new(),
            mtime: parsed.mtime,
            ctime: parsed.ctime,
            preset: false,
            stack: parsed.stack,
            archive: false,
            perm: PermissionLevel::Rw,
            items: 0,
        });
    }

    for note_key in &config.note {
        validate_entry_name(note_key)?;
        let parsed: NsxNoteJson =
            read_json_entry(&mut archive, note_key, MAX_NSX_JSON_BYTES, &mut total_read)?;
        let local_note_id = ObjectId::mint_local(LocalPrefix::Note);
        note_id_map.insert(note_key.clone(), local_note_id.clone());
        let parent_id = nb_id_map
            .get(&parsed.parent_id)
            .cloned()
            .or_else(|| ObjectId::try_new(parsed.parent_id.as_str()).ok())
            .unwrap_or_else(|| ObjectId::from(sanitize_nsx_id(&parsed.parent_id)));

        let mut attachments = BTreeMap::new();
        for (att_key, att) in parsed.attachment {
            let file_id = ObjectId::mint_local(LocalPrefix::File);
            let safe_note_key = sanitize_nsx_id(note_key);
            let safe_md5 = sanitize_nsx_id(&att.md5);
            let candidate_name = if parsed.encrypt {
                format!("file_enc_{safe_note_key}_{safe_md5}")
            } else {
                format!("file_{safe_md5}")
            };
            let fallback_name = format!("file_{safe_md5}");
            let blob_key = if archive_has_entry(&mut archive, &candidate_name) {
                Some(candidate_name)
            } else if archive_has_entry(&mut archive, &fallback_name) {
                Some(fallback_name)
            } else {
                None
            };
            let mut actual_size = att.size;
            let resolved_path = if let Some(entry_name) = blob_key {
                let bytes = if let Some(existing) = result.blobs.get(&entry_name) {
                    let next_total = total_materialized.saturating_add(existing.len() as u64);
                    if next_total > MAX_NSX_TOTAL_BYTES {
                        return Err(NsxError::InvalidArchive(format!(
                            "NSX attachment references exceed total decompressed size limit ({MAX_NSX_TOTAL_BYTES} bytes)"
                        )));
                    }
                    existing.clone()
                } else {
                    let loaded = read_bytes_entry(
                        &mut archive,
                        &entry_name,
                        MAX_NSX_ENTRY_BYTES,
                        &mut total_read,
                    )?;
                    let next_total = total_materialized.saturating_add(loaded.len() as u64);
                    if next_total > MAX_NSX_TOTAL_BYTES {
                        return Err(NsxError::InvalidArchive(
                            "NSX archive exceeds total decompressed size limit".to_owned(),
                        ));
                    }
                    result.blobs.insert(entry_name, loaded.clone());
                    loaded
                };
                total_materialized = total_materialized.saturating_add(bytes.len() as u64);
                actual_size = bytes.len() as u64;
                result.file_blobs.insert(file_id.clone(), bytes);
                format!("blobs/attachments/{file_id}.bin")
            } else {
                result.warnings.push(format!(
                    "missing attachment payload {} for note {note_key}",
                    att.md5
                ));
                String::new()
            };
            attachments.insert(
                att_key,
                Attachment {
                    file_id,
                    remote_file_id: None,
                    parent_id: local_note_id.clone(),
                    md5: att.md5,
                    path: resolved_path,
                    filename: sanitize_imported_filename(&att.name),
                    size: actual_size,
                    width: att.width,
                    height: att.height,
                    mime_type: att.mime_type,
                    ctime: att.ctime,
                    ref_id: att.ref_id,
                    pdf_ref: att.pdf_ref,
                    url: None,
                    progress: 100,
                    encrypt: parsed.encrypt,
                    extra: None,
                },
            );
        }

        let safe_content = if parsed.encrypt {
            parsed.content
        } else {
            sanitize_note_html(&parsed.content)
        };
        let brief = if parsed.encrypt {
            String::new()
        } else if parsed.brief.is_empty() {
            extract_brief(&safe_content, 120)
        } else {
            parsed.brief
        };

        result.notes.push(Note {
            object_id: local_note_id,
            remote_object_id: None,
            parent_id,
            title: parsed.title,
            brief,
            content: safe_content,
            thumb: parsed.thumb,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: parsed.latitude,
            longitude: parsed.longitude,
            location: None,
            owner: OwnerInfo::default(),
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: String::new(),
            mtime: parsed.mtime,
            ctime: parsed.ctime,
            recycle: false,
            encrypt: parsed.encrypt,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: parsed.tag,
            attachments,
        });
    }

    for note in &mut result.notes {
        if !note.encrypt && note.content.contains("notestation://") {
            let mut doc = parse_html(&note.content);
            if remap_imported_note_links(&mut doc.nodes, &note_id_map) > 0 {
                note.content = serialize_html(&doc);
            }
        }
    }

    let mut raw_todos: Vec<(String, ObjectId, NsxTodoJson)> = Vec::with_capacity(config.todo.len());
    let mut todo_id_map: BTreeMap<String, ObjectId> = BTreeMap::new();
    for todo_key in &config.todo {
        validate_entry_name(todo_key)?;
        let parsed: NsxTodoJson =
            read_json_entry(&mut archive, todo_key, MAX_NSX_CONFIG_BYTES, &mut total_read)?;
        let local_todo_id = ObjectId::mint_local(LocalPrefix::Todo);
        todo_id_map.insert(todo_key.clone(), local_todo_id.clone());
        raw_todos.push((todo_key.clone(), local_todo_id, parsed));
    }

    for (_todo_key, local_todo_id, parsed) in raw_todos {
        let remapped_note_id = parsed.note_id.as_deref().and_then(|nid| {
            note_id_map
                .get(nid)
                .or_else(|| note_id_map.get(&sanitize_nsx_id(nid)))
                .cloned()
        });
        let remapped_parent_id = parsed
            .parent_id
            .as_deref()
            .filter(|pid| !pid.is_empty())
            .and_then(|pid| {
                todo_id_map
                    .get(pid)
                    .or_else(|| todo_id_map.get(&sanitize_nsx_id(pid)))
                    .map(|id| id.as_str().to_owned())
            });
        result.todos.push(Todo {
            object_id: local_todo_id,
            remote_object_id: None,
            title: parsed.title,
            done: parsed.done,
            due_date: parsed.due_date,
            priority: match parsed.priority {
                1 => TodoPriority::Low,
                2 => TodoPriority::Medium,
                3 => TodoPriority::High,
                _ => TodoPriority::None,
            },
            reminder_offset: parsed.reminder_offset,
            note_id: remapped_note_id,
            new_add: false,
            star: parsed.star,
            parent_id: remapped_parent_id,
            comment: parsed.comment,
            subtasks: parsed.items,
        });
    }

    result.note_id_map = note_id_map;
    result.todo_id_map = todo_id_map;

    Ok(result)
}

fn remap_imported_note_links(
    nodes: &mut [HtmlNode],
    note_id_map: &BTreeMap<String, ObjectId>,
) -> usize {
    let mut changed = 0;
    for node in nodes {
        if let HtmlNode::Element(el) = node {
            if el.tag == "a"
                && let Some(href) = el.attr("href")
                && let Some(target) = NoteLinkTarget::parse(href)
            {
                let old_id = match &target {
                    NoteLinkTarget::RemoteSelf { note_id }
                    | NoteLinkTarget::LocalSelf { note_id }
                    | NoteLinkTarget::RemoteSmart { note_id, .. } => note_id,
                };
                if let Some(mapped) = note_id_map
                    .get(old_id)
                    .or_else(|| note_id_map.get(&sanitize_nsx_id(old_id)))
                {
                    let updated = NoteLinkTarget::LocalSelf {
                        note_id: mapped.as_str().to_owned(),
                    };
                    el.set_attr("href", updated.to_uri());
                    changed += 1;
                }
            }
            changed += remap_imported_note_links(&mut el.children, note_id_map);
        }
    }
    changed
}

fn validate_entry_name(name: &str) -> Result<(), NsxError> {
    if name.is_empty()
        || name == "."
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(|c| c == '\0' || c.is_control())
    {
        return Err(NsxError::InvalidArchive(format!(
            "unsafe NSX entry name: {name}"
        )));
    }
    Ok(())
}

fn read_json_entry<R: Read + Seek, T: for<'de> Deserialize<'de>>(
    archive: &mut ZipArchive<R>,
    name: &str,
    entry_limit: u64,
    total_read: &mut u64,
) -> Result<T, NsxError> {
    let bytes = read_bytes_entry(archive, name, entry_limit, total_read)?;
    serde_json::from_slice(&bytes)
        .map_err(|e| NsxError::InvalidArchive(format!("json decode {name}: {e}")))
}

fn read_bytes_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    entry_limit: u64,
    total_read: &mut u64,
) -> Result<Vec<u8>, NsxError> {
    let remaining = MAX_NSX_TOTAL_BYTES.saturating_sub(*total_read);
    let max_allowed = entry_limit.min(remaining);
    let mut file = archive.by_name(name).map_err(|e| match e {
        ZipError::FileNotFound => NsxError::MissingEntry(name.to_owned()),
        other => zip_to_nsx(other),
    })?;
    if file.is_symlink() || !file.is_file() {
        return Err(NsxError::InvalidArchive(format!(
            "NSX entry {name} is not a regular file"
        )));
    }
    let cap = file.size().min(max_allowed).min(MAX_INITIAL_ALLOC_BYTES) as usize;
    let mut buf = Vec::with_capacity(cap);
    (&mut file)
        .take(max_allowed.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_allowed {
        return Err(NsxError::InvalidArchive(format!(
            "NSX entry {name} exceeds maximum decompressed size limit"
        )));
    }
    *total_read = total_read.saturating_add(buf.len() as u64);
    Ok(buf)
}

fn archive_has_entry<R: Read + Seek>(archive: &mut ZipArchive<R>, name: &str) -> bool {
    archive.index_for_name(name).is_some()
}
