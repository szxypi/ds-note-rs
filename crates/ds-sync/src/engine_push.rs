//! Push action dispatch helper for [`crate::engine::SyncEngine`].

use crate::api::SynoClient;
use crate::endpoints::{
    NoteApi, NotebookApi, SettingApi, ShareApi, ShortcutApi, SmartApi, StackApi, TagApi, TodoApi,
};
use ds_types::{
    BlobStore, Note, NoteStore, ObjectId, ProtocolError, StorageError, SyncActionKind,
    SyncQueueItem, SynoErrorCode, Todo, TodoPriority,
};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(crate) struct PushDispatchResult {
    pub(crate) remapped_id: Option<(ObjectId, ObjectId)>,
    pub(crate) updated_ver: Option<(ObjectId, String)>,
}

pub(crate) async fn dispatch_push_item<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    item: &SyncQueueItem,
) -> Result<PushDispatchResult, ProtocolError> {
    let payload: Value = serde_json::from_str(&item.payload_json).unwrap_or(Value::Null);
    match item.action {
        SyncActionKind::CreateNote | SyncActionKind::CreateNoteWithFile => {
            push_create_note(client, store, blobs, item).await
        }
        SyncActionKind::SetNote | SyncActionKind::SetNoteWithFile => {
            push_set_note(client, store, blobs, item, &payload).await
        }
        SyncActionKind::CopyNote => {
            let note = match store.get_note(&item.source_id) {
                Ok(n) => n,
                Err(StorageError::NotFound(_)) => {
                    tracing::warn!(source = %item.source_id, "dropping orphaned CopyNote for deleted local note");
                    return Ok(PushDispatchResult::default());
                }
                Err(e) => return Err(ProtocolError::Storage(e.to_string())),
            };
            let postfix = payload.get("title_postfix").and_then(Value::as_str);
            let resp = NoteApi.copy(client, &note, postfix).await?;
            let (ver, _) = extract_ver_and_attachments(&resp);
            if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
                let remote_id = ObjectId::from(remote_raw);
                store
                    .remap_local_id(&item.source_id, &remote_id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                if let Some(ref v) = ver {
                    let _ = store.update_note_remote_ver(&remote_id, v);
                }
                return Ok(PushDispatchResult {
                    remapped_id: (remote_id != item.source_id)
                        .then(|| (item.source_id.clone(), remote_id.clone())),
                    updated_ver: ver.map(|v| (remote_id, v)),
                });
            }
            Ok(PushDispatchResult {
                remapped_id: None,
                updated_ver: ver.map(|v| (item.source_id.clone(), v)),
            })
        }
        SyncActionKind::DeleteNote => {
            let recycle = payload.get("recycle").and_then(Value::as_bool).unwrap_or(true);
            NoteApi.delete(client, item.source_id.as_str(), recycle).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::RestoreNote => {
            match NoteApi.restore(client, item.source_id.as_str()).await {
                Ok(_) => Ok(PushDispatchResult::default()),
                Err(ProtocolError::Api {
                    code:
                        SynoErrorCode::TargetNoteMissing
                        | SynoErrorCode::ItemMissing
                        | SynoErrorCode::ObjectNotExist,
                    ..
                }) => match store.get_note(&item.source_id) {
                    Ok(mut note) => {
                        note.recycle = false;
                        create_note_with_parent_fallback(client, store, blobs, note, &item.source_id, true)
                            .await
                    }
                    Err(StorageError::NotFound(_)) => Ok(PushDispatchResult::default()),
                    Err(e) => Err(ProtocolError::Storage(e.to_string())),
                },
                Err(e) => Err(e),
            }
        }
        SyncActionKind::CreateNotebook => {
            let title = payload.get("title").and_then(Value::as_str).unwrap_or("Notebook");
            let stack = payload.get("stack").and_then(Value::as_str);
            let resp = NotebookApi.create(client, title, stack).await?;
            if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
                let remote_id = ObjectId::from(remote_raw);
                store
                    .remap_local_id(&item.source_id, &remote_id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                let ver = value_ver_str(resp.get("ver").or_else(|| resp.get("version")));
                if let Some(ver) = ver
                    && let Ok(Some(mut nb)) = store.get_notebook(&remote_id)
                {
                    nb.ver = ver;
                    let _ = store.save_notebook(&nb, false);
                }
                return Ok(PushDispatchResult {
                    remapped_id: Some((item.source_id.clone(), remote_id)),
                    updated_ver: None,
                });
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetNotebook => {
            let title = payload.get("title").and_then(Value::as_str);
            let stack = match payload.get("stack") {
                Some(Value::String(s)) => Some(s.as_str()),
                Some(Value::Null) => Some(""),
                _ => None,
            };
            NotebookApi.set(client, item.source_id.as_str(), title, stack).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteNotebook => {
            let recursive = payload.get("recursive").and_then(Value::as_bool).unwrap_or(true);
            NotebookApi.delete(client, item.source_id.as_str(), recursive).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetAsPreset => {
            NotebookApi.set_preset(client, item.source_id.as_str()).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::ArchiveNotebook => {
            let enable = payload.get("enable").and_then(Value::as_bool).unwrap_or(true);
            NotebookApi
                .archive_and_poll(client, item.source_id.as_str(), enable)
                .await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::CreateSmart => {
            let title = payload.get("title").and_then(Value::as_str).unwrap_or("Smart");
            let query = payload.get("query").cloned().unwrap_or(Value::Object(Default::default()));
            let resp = SmartApi.create(client, title, &query).await?;
            if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
                let remote_id = ObjectId::from(remote_raw);
                store
                    .remap_local_id(&item.source_id, &remote_id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                if let Some(link_id) = resp.get("link_id").and_then(Value::as_str)
                    && let Ok(Some(mut sm)) = store.get_smart_notebook(&remote_id)
                {
                    sm.link_id = Some(link_id.to_owned());
                    let _ = store.save_smart_notebook(&sm, false);
                }
                return Ok(PushDispatchResult {
                    remapped_id: Some((item.source_id.clone(), remote_id)),
                    updated_ver: None,
                });
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetSmart => {
            let title = payload.get("title").and_then(Value::as_str);
            let query = payload.get("query");
            SmartApi.set(client, item.source_id.as_str(), title, query).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteSmart => {
            SmartApi.delete(client, item.source_id.as_str()).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetShortcut => {
            let id = payload.get("id").and_then(Value::as_str).unwrap_or(item.source_id.as_str());
            let category = payload.get("category").and_then(Value::as_str).unwrap_or("note");
            let title = payload.get("title").and_then(Value::as_str);
            ShortcutApi.set(client, id, category, title).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteShortcut => {
            let id = payload.get("id").and_then(Value::as_str).unwrap_or(item.source_id.as_str());
            let category = payload.get("category").and_then(Value::as_str).unwrap_or("");
            ShortcutApi.delete(client, id, category).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetStack => {
            let name = payload.get("name").and_then(Value::as_str).unwrap_or_default();
            StackApi.set(client, item.source_id.as_str(), name).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteStack => {
            StackApi.delete(client, item.source_id.as_str()).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetTag => {
            let title = payload.get("title").and_then(Value::as_str).unwrap_or_default();
            TagApi.set(client, item.source_id.as_str(), title).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteTag => {
            TagApi.delete(client, item.source_id.as_str()).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::CreateTodo => {
            let todo = load_or_build_todo(store, &item.source_id, &payload);
            let resp = TodoApi.create_todo(client, &todo).await?;
            if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
                let remote_id = ObjectId::from(remote_raw);
                store
                    .remap_local_id(&item.source_id, &remote_id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                return Ok(PushDispatchResult {
                    remapped_id: Some((item.source_id.clone(), remote_id)),
                    updated_ver: None,
                });
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetTodo => {
            let todo = load_or_build_todo(store, &item.source_id, &payload);
            match TodoApi.set(client, &todo).await {
                Ok(_) => Ok(PushDispatchResult::default()),
                Err(ProtocolError::Api {
                    code:
                        SynoErrorCode::ItemMissing
                        | SynoErrorCode::NotFound
                        | SynoErrorCode::ObjectNotExist,
                    ..
                }) => {
                    let resp = TodoApi.create_todo(client, &todo).await?;
                    if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
                        let remote_id = ObjectId::from(remote_raw);
                        if remote_id != item.source_id {
                            store
                                .remap_local_id(&item.source_id, &remote_id)
                                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                            return Ok(PushDispatchResult {
                                remapped_id: Some((item.source_id.clone(), remote_id)),
                                updated_ver: None,
                            });
                        }
                    }
                    Ok(PushDispatchResult::default())
                }
                Err(e) => Err(e),
            }
        }
        SyncActionKind::DeleteTodo => {
            TodoApi.delete(client, item.source_id.as_str()).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeletePermission => {
            let username = payload.get("username").and_then(Value::as_str);
            ShareApi.delete_user_perm(client, item.source_id.as_str(), username).await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetPresentationSetting => {
            let map: BTreeMap<String, Value> = payload
                .as_object()
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            SettingApi.set_presentation(client, &map).await?;
            Ok(PushDispatchResult::default())
        }
    }
}

async fn push_create_note<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    item: &SyncQueueItem,
) -> Result<PushDispatchResult, ProtocolError> {
    let note = match store.get_note(&item.source_id) {
        Ok(n) => n,
        Err(StorageError::NotFound(_)) => {
            tracing::warn!(source = %item.source_id, "dropping orphaned CreateNote for deleted local note");
            return Ok(PushDispatchResult::default());
        }
        Err(e) => return Err(ProtocolError::Storage(e.to_string())),
    };
    create_note_with_parent_fallback(client, store, blobs, note, &item.source_id, false).await
}

async fn create_note_with_parent_fallback<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    mut note: Note,
    source_id: &ObjectId,
    best_effort_files: bool,
) -> Result<PushDispatchResult, ProtocolError> {
    let files = if best_effort_files {
        collect_upload_files_best_effort(&note, blobs, false)
    } else {
        collect_upload_files(&note, blobs, false)?
    };
    let create_res = if !files.is_empty() {
        NoteApi.create_with_files(client, &note, files).await
    } else {
        NoteApi.create(client, &note).await
    };

    let resp = match create_res {
        Ok(r) => r,
        Err(ProtocolError::Api {
            code: SynoErrorCode::ParentNotebookMissing,
            ..
        }) => {
            let Some(fallback_nb) = find_fallback_remote_notebook(store, &note.parent_id) else {
                return Err(ProtocolError::Api {
                    api: "SYNO.NoteStation.Note".to_owned(),
                    raw_code: 1048,
                    code: SynoErrorCode::ParentNotebookMissing,
                    message: "code 1048 (no fallback notebook available)".to_owned(),
                });
            };
            tracing::warn!(
                note = %source_id,
                missing_parent = %note.parent_id,
                fallback_parent = %fallback_nb,
                "parent notebook missing on NAS (1048); moving note to fallback notebook"
            );
            note.parent_id = fallback_nb;
            note.remote_object_id = None;
            store
                .save_note(&note, false)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            let retry_files = if best_effort_files {
                collect_upload_files_best_effort(&note, blobs, false)
            } else {
                collect_upload_files(&note, blobs, false)?
            };
            if !retry_files.is_empty() {
                NoteApi.create_with_files(client, &note, retry_files).await?
            } else {
                NoteApi.create(client, &note).await?
            }
        }
        Err(e) => return Err(e),
    };

    let (ver, att_resp) = extract_ver_and_attachments(&resp);
    if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
        let remote_id = ObjectId::from(remote_raw);
        let remapped_id = if remote_id != *source_id {
            store
                .remap_local_id(source_id, &remote_id)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            Some((source_id.clone(), remote_id.clone()))
        } else {
            note.remote_object_id = Some(remote_id.clone());
            let _ = store.save_note(&note, false);
            None
        };
        if let Some(ref v) = ver {
            let _ = store.update_note_remote_ver(&remote_id, v);
        }
        if let Some(att_map) = att_resp {
            persist_returned_attachments(store, &mut note, &remote_id, att_map)?;
        }
        Ok(PushDispatchResult {
            remapped_id,
            updated_ver: ver.map(|v| (remote_id, v)),
        })
    } else {
        if let Some(ref v) = ver {
            let _ = store.update_note_remote_ver(source_id, v);
        }
        Ok(PushDispatchResult {
            remapped_id: None,
            updated_ver: ver.map(|v| (source_id.clone(), v)),
        })
    }
}

fn find_fallback_remote_notebook<S: NoteStore>(
    store: &S,
    excluded: &ObjectId,
) -> Option<ObjectId> {
    let nbs = store.list_notebooks().ok()?;
    let is_synced = |nb: &&ds_types::Notebook| {
        nb.remote_object_id.is_some() || !nb.object_id.is_local()
    };
    nbs.iter()
        .find(|nb| !nb.archive && nb.object_id != *excluded && nb.preset && is_synced(nb))
        .or_else(|| {
            nbs.iter()
                .find(|nb| !nb.archive && nb.object_id != *excluded && is_synced(nb))
        })
        .or_else(|| nbs.iter().find(|nb| !nb.archive && nb.object_id != *excluded))
        .map(|nb| nb.object_id.clone())
}

async fn push_set_note<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    item: &SyncQueueItem,
    payload: &Value,
) -> Result<PushDispatchResult, ProtocolError> {
    let mut note = match store.get_note(&item.source_id) {
        Ok(n) => n,
        Err(StorageError::NotFound(_)) => {
            tracing::warn!(source = %item.source_id, "dropping orphaned SetNote for deleted local note");
            return Ok(PushDispatchResult::default());
        }
        Err(e) => return Err(ProtocolError::Storage(e.to_string())),
    };
    let files = collect_upload_files(&note, blobs, true)?;
    let deleted_remote_ids: Vec<String> = payload
        .get("deleted_attachments")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let resp = match NoteApi
        .set_with_attachment_ops(client, &note, true, files, &deleted_remote_ids)
        .await
    {
        Ok(r) => r,
        Err(ProtocolError::Api {
            code:
                SynoErrorCode::TargetNoteMissing
                | SynoErrorCode::ItemMissing
                | SynoErrorCode::ObjectNotExist,
            ..
        }) => {
            tracing::warn!(
                note = %item.source_id,
                "remote note missing on NAS during SetNote; recreating from local copy to preserve offline edits"
            );
            let mut recreated = note;
            recreated.remote_object_id = None;
            recreated.ver.clear();
            return create_note_with_parent_fallback(
                client,
                store,
                blobs,
                recreated,
                &item.source_id,
                true,
            )
            .await;
        }
        Err(e) => return Err(e),
    };

    let (ver, att_resp) = extract_ver_and_attachments(&resp);
    if let Some(ref v) = ver {
        let _ = store.update_note_remote_ver(&note.object_id, v);
    }
    if let Some(att_map) = att_resp {
        let note_id = note.object_id.clone();
        persist_returned_attachments(store, &mut note, &note_id, att_map)?;
    }
    Ok(PushDispatchResult {
        remapped_id: None,
        updated_ver: ver.map(|v| (note.object_id.clone(), v)),
    })
}

pub(crate) fn collect_upload_files<B: BlobStore>(
    note: &Note,
    blobs: Option<&B>,
    only_unlinked: bool,
) -> Result<Vec<(String, String, Vec<u8>)>, ProtocolError> {
    let mut files = Vec::new();
    for (key, att) in &note.attachments {
        if only_unlinked && att.remote_file_id.is_some() {
            continue;
        }
        let Some(blobs) = blobs else {
            return Err(ProtocolError::Storage(format!(
                "missing BlobStore for unlinked attachment '{}' on note '{}'",
                att.file_id.as_str(),
                note.object_id.as_str()
            )));
        };
        let bytes = blobs.get_attachment(&att.file_id).map_err(|e| {
            ProtocolError::Storage(format!(
                "missing attachment blob '{}' for note '{}': {e}",
                att.file_id.as_str(),
                note.object_id.as_str()
            ))
        })?;
        files.push((key.clone(), att.filename.clone(), bytes));
    }
    Ok(files)
}

pub(crate) fn collect_upload_files_best_effort<B: BlobStore>(
    note: &Note,
    blobs: Option<&B>,
    only_unlinked: bool,
) -> Vec<(String, String, Vec<u8>)> {
    let Some(blobs) = blobs else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for (key, att) in &note.attachments {
        if only_unlinked && att.remote_file_id.is_some() {
            continue;
        }
        if let Ok(bytes) = blobs.get_attachment(&att.file_id) {
            files.push((key.clone(), att.filename.clone(), bytes));
        }
    }
    files
}

pub(crate) fn persist_returned_attachments<S: NoteStore>(
    store: &S,
    note: &mut Note,
    note_id: &ObjectId,
    att_map: &serde_json::Map<String, Value>,
) -> Result<(), ProtocolError> {
    let mut matched_keys = std::collections::HashSet::with_capacity(att_map.len());
    for (remote_fid, av) in att_map {
        let md5 = av.get("md5").and_then(Value::as_str).unwrap_or_default();
        let name = av.get("name").and_then(Value::as_str).unwrap_or_default();
        let size = av.get("size").and_then(Value::as_u64).unwrap_or(0);
        let matched_key = note
            .attachments
            .iter()
            .find(|(k, a)| {
                !matched_keys.contains(k.as_str())
                    && (a.file_id.as_str() == remote_fid
                        || a.remote_file_id
                            .as_ref()
                            .is_some_and(|rf| rf.as_str() == remote_fid))
            })
            .or_else(|| {
                if md5.is_empty() {
                    None
                } else {
                    note.attachments.iter().find(|(k, a)| {
                        !matched_keys.contains(k.as_str())
                            && !a.md5.is_empty()
                            && a.md5.eq_ignore_ascii_case(md5)
                    })
                }
            })
            .or_else(|| {
                note.attachments.iter().find(|(k, a)| {
                    !matched_keys.contains(k.as_str()) && a.filename == name && a.size == size
                })
            })
            .map(|(k, _)| k.clone());
        if let Some(key) = matched_key {
            matched_keys.insert(key.clone());
            if let Some(att) = note.attachments.get_mut(&key) {
                att.parent_id = note_id.clone();
                att.remote_file_id = Some(ObjectId::from(remote_fid.as_str()));
                if !md5.is_empty() {
                    att.md5 = md5.to_owned();
                }
                att.progress = 100;
                store
                    .save_attachment(att)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn extract_ver_and_attachments(
    resp: &Value,
) -> (Option<String>, Option<&serde_json::Map<String, Value>>) {
    let obj = resp
        .as_array()
        .and_then(|arr| arr.first())
        .or_else(|| resp.get("data").and_then(Value::as_array).and_then(|a| a.first()))
        .unwrap_or(resp);
    let ver = value_ver_str(obj.get("ver"));
    let att = obj.get("attachment").and_then(Value::as_object);
    (ver, att)
}

fn value_ver_str(val: Option<&Value>) -> Option<String> {
    val.and_then(|v| {
        v.as_str()
            .map(ToOwned::to_owned)
            .or_else(|| v.as_i64().map(|n| n.to_string()))
    })
}

fn load_or_build_todo<S: NoteStore>(store: &S, id: &ObjectId, payload: &Value) -> Todo {
    if let Ok(Some(found)) = store.get_todo(id) {
        return found;
    }
    Todo {
        object_id: id.clone(),
        remote_object_id: Some(id.clone()),
        title: payload.get("title").and_then(Value::as_str).unwrap_or("Todo").to_owned(),
        done: payload.get("done").and_then(Value::as_bool).unwrap_or(false),
        due_date: payload.get("due_date").and_then(Value::as_i64).filter(|&d| d > 0),
        priority: match payload.get("priority") {
            Some(Value::Number(n)) => match n.as_i64() {
                Some(1 | 100) => TodoPriority::Low,
                Some(2 | 200) => TodoPriority::Medium,
                Some(3 | 300) => TodoPriority::High,
                _ => TodoPriority::None,
            },
            Some(Value::String(s)) => match s.as_str() {
                "Low" => TodoPriority::Low,
                "Medium" => TodoPriority::Medium,
                "High" => TodoPriority::High,
                _ => TodoPriority::None,
            },
            _ => TodoPriority::None,
        },
        reminder_offset: payload
            .get("reminder_offset")
            .and_then(Value::as_i64)
            .filter(|&r| r >= 0),
        note_id: payload
            .get("note_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ObjectId::from),
        new_add: false,
        star: payload.get("star").and_then(Value::as_bool).unwrap_or(false),
        parent_id: payload
            .get("parent_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        comment: payload.get("comment").and_then(Value::as_str).unwrap_or_default().to_owned(),
        subtasks: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_types::{Attachment, NoteSortBy, OwnerInfo, PermissionLevel, Shortcut, SmartNotebook, SortDirection, StorageError, Tag};
    use std::sync::Mutex;

    #[derive(Default)]
    struct MockStore {
        saved: Mutex<Vec<Attachment>>,
    }

    impl NoteStore for MockStore {
        fn list_notebooks(&self) -> Result<Vec<ds_types::Notebook>, StorageError> { Ok(Vec::new()) }
        fn save_notebook(&self, _: &ds_types::Notebook, _: bool) -> Result<(), StorageError> { Ok(()) }
        fn delete_notebook(&self, _: &ObjectId, _: bool) -> Result<(), StorageError> { Ok(()) }
        fn list_notes(&self, _: Option<&ObjectId>, _: bool, _: NoteSortBy, _: SortDirection) -> Result<Vec<ds_types::NoteSummary>, StorageError> { Ok(Vec::new()) }
        fn get_note(&self, _: &ObjectId) -> Result<Note, StorageError> { Err(StorageError::NotFound("none".into())) }
        fn save_note(&self, _: &Note, _: bool) -> Result<(), StorageError> { Ok(()) }
        fn delete_note(&self, _: &ObjectId, _: bool, _: bool) -> Result<(), StorageError> { Ok(()) }
        fn restore_note(&self, _: &ObjectId, _: bool) -> Result<(), StorageError> { Ok(()) }
        fn search_notes(&self, _: &ds_types::SearchQuery) -> Result<Vec<ds_types::NoteSummary>, StorageError> { Ok(Vec::new()) }
        fn list_tags(&self) -> Result<Vec<Tag>, StorageError> { Ok(Vec::new()) }
        fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> { Ok(Vec::new()) }
        fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> { Ok(Vec::new()) }
        fn list_todos(&self) -> Result<Vec<Todo>, StorageError> { Ok(Vec::new()) }
        fn save_todo(&self, _: &Todo, _: bool) -> Result<(), StorageError> { Ok(()) }
        fn save_attachment(&self, att: &Attachment) -> Result<(), StorageError> {
            self.saved.lock().unwrap().push(att.clone());
            Ok(())
        }
        fn peek_sync_head(&self, _: i64) -> Result<Option<SyncQueueItem>, StorageError> { Ok(None) }
        fn enqueue_sync(&self, _: &SyncQueueItem) -> Result<i64, StorageError> { Ok(1) }
        fn mark_sync_retry(&self, _: i64, _: i64, _: &str) -> Result<(), StorageError> { Ok(()) }
        fn complete_sync_item(&self, _: i64) -> Result<(), StorageError> { Ok(()) }
        fn remap_local_id(&self, _: &ObjectId, _: &ObjectId) -> Result<usize, StorageError> { Ok(0) }
        fn load_settings(&self) -> Result<ds_types::UserSetting, StorageError> { Ok(ds_types::UserSetting::default()) }
        fn save_settings(&self, _: &ds_types::UserSetting) -> Result<(), StorageError> { Ok(()) }
    }

    #[test]
    fn persist_returned_attachments_dedups_identical_filename_and_size() {
        let mut note = Note {
            object_id: ObjectId::from("note_1"),
            remote_object_id: None,
            parent_id: ObjectId::from("nb_1"),
            title: "Dup".into(),
            brief: String::new(),
            content: String::new(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo::default(),
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".into(),
            mtime: 0,
            ctime: 0,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: Vec::new(),
            attachments: BTreeMap::from([
                ("local_a".into(), Attachment {
                    file_id: ObjectId::from("local_a"),
                    remote_file_id: None,
                    parent_id: ObjectId::from("note_1"),
                    filename: "same.png".into(),
                    size: 42,
                    width: 0,
                    height: 0,
                    mime_type: "image/png".into(),
                    ctime: 0,
                    ref_id: None,
                    pdf_ref: None,
                    url: None,
                    md5: "1111".into(),
                    path: String::new(),
                    encrypt: false,
                    progress: 0,
                    extra: None,
                }),
                ("local_b".into(), Attachment {
                    file_id: ObjectId::from("local_b"),
                    remote_file_id: None,
                    parent_id: ObjectId::from("note_1"),
                    filename: "same.png".into(),
                    size: 42,
                    width: 0,
                    height: 0,
                    mime_type: "image/png".into(),
                    ctime: 0,
                    ref_id: None,
                    pdf_ref: None,
                    url: None,
                    md5: "2222".into(),
                    path: String::new(),
                    encrypt: false,
                    progress: 0,
                    extra: None,
                }),
            ]),
        };
        let att_map: serde_json::Map<String, Value> = serde_json::from_str(
            r#"{
                "rf_a": {"name": "same.png", "size": 42, "md5": "1111"},
                "rf_b": {"name": "same.png", "size": 42, "md5": "2222"}
            }"#,
        )
        .unwrap();
        let store = MockStore::default();
        persist_returned_attachments(&store, &mut note, &ObjectId::from("note_1"), &att_map).unwrap();
        assert_eq!(note.attachments["local_a"].remote_file_id.as_ref().unwrap().as_str(), "rf_a");
        assert_eq!(note.attachments["local_b"].remote_file_id.as_ref().unwrap().as_str(), "rf_b");
        assert_eq!(store.saved.lock().unwrap().len(), 2);
    }
}
