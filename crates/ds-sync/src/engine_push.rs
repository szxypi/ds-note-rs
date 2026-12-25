//! Push action dispatch helper for [`crate::engine::SyncEngine`].

use crate::api::SynoClient;
use crate::conflict::notes_semantically_equal;
use crate::endpoints::{
    NoteApi, NotebookApi, SettingApi, ShareApi, ShortcutApi, SmartApi, StackApi, TagApi, TodoApi,
    ok_ignoring,
};
use ds_types::{
    BlobStore, Note, NoteStore, NoteSyncBase, ObjectId, ProtocolError, StorageError,
    SyncActionKind, SyncQueueItem, SynoErrorCode, Todo, TodoPriority,
};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(crate) struct PushDispatchResult {
    pub(crate) remapped_id: Option<(ObjectId, ObjectId)>,
    pub(crate) updated_ver: Option<(ObjectId, String)>,
    pub(crate) sent_deleted_attachments: Vec<String>,
}

pub(crate) fn extract_shortcut_target(payload: &Value, fallback_source: &str) -> (String, String) {
    let first_non_empty = |v: &Value| -> Option<String> {
        match v {
            Value::String(s) => {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_owned())
            }
            Value::Array(arr) => arr.iter().find_map(|el| {
                let t = el.as_str()?.trim();
                (!t.is_empty()).then(|| t.to_owned())
            }),
            _ => None,
        }
    };
    let read_key = |k: &str| payload.get(k).and_then(first_non_empty);
    let (id, inferred_category) = if let Some(s) = read_key("ref_object_id") {
        (s, "")
    } else if let Some(s) = read_key("object_id") {
        (s, "note")
    } else if let Some(s) = read_key("tag_id") {
        (s, "tag")
    } else if let Some(s) = read_key("stack_id") {
        (s, "stack")
    } else if let Some(s) = read_key("id") {
        (s, "")
    } else {
        (fallback_source.trim().to_owned(), "")
    };
    let explicit_category = payload
        .get("category")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let category = explicit_category.unwrap_or(inferred_category).to_owned();
    (id, category)
}

pub(crate) fn extract_deleted_attachments_from_payload(payload: &Value) -> Vec<String> {
    payload
        .get("deleted_attachments")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) async fn resolve_ver_with_get_fallback(
    client: &SynoClient,
    remote_id: &str,
    ver: Option<String>,
    pushed: Option<&Note>,
    _deleted_remote_ids: &[String],
) -> Option<String> {
    if let Some(v) = ver.filter(|s| !s.is_empty()) {
        return Some(v);
    }
    match NoteApi.get(client, remote_id).await {
        Ok(fetched) if !fetched.ver.is_empty() => {
            if let Some(expected) = pushed
                && !notes_semantically_equal(expected, &fetched, &[])
            {
                tracing::warn!(
                    remote_id,
                    fetched_ver = %fetched.ver,
                    "post-push NoteApi.get returned a concurrently modified revision; deferring ver adoption to pull"
                );
                return None;
            }
            Some(fetched.ver)
        }
        Ok(_) => None,
        Err(err) => {
            tracing::warn!(remote_id, error = %err, "post-push NoteApi.get fallback failed");
            None
        }
    }
}

/// Pre-executed network outcome for a JSON push call so parallel waves can submit many calls in
/// one `SYNO.Entry.Request` batch and still run the exact local post-processing below.
pub(crate) enum PreExecuted {
    Ok(Value),
    ApiError(ProtocolError),
}

impl PreExecuted {
    fn into_result(self) -> Result<Value, ProtocolError> {
        match self {
            Self::Ok(v) => Ok(v),
            Self::ApiError(e) => Err(e),
        }
    }
}

fn take_pre(pre: &mut Option<PreExecuted>) -> Option<Result<Value, ProtocolError>> {
    pre.take().map(PreExecuted::into_result)
}

pub(crate) async fn dispatch_push_item<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    item: &SyncQueueItem,
) -> Result<PushDispatchResult, ProtocolError> {
    dispatch_push_item_pre(client, store, blobs, item, None).await
}

pub(crate) async fn dispatch_push_item_pre<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    item: &SyncQueueItem,
    pre: Option<PreExecuted>,
) -> Result<PushDispatchResult, ProtocolError> {
    let mut pre = pre;
    let payload: Value = serde_json::from_str(&item.payload_json).unwrap_or(Value::Null);
    match item.action {
        SyncActionKind::CreateNote | SyncActionKind::CreateNoteWithFile => {
            push_create_note(client, store, blobs, item, &mut pre).await
        }
        SyncActionKind::SetNote | SyncActionKind::SetNoteWithFile => {
            push_set_note(client, store, blobs, item, &payload, &mut pre).await
        }
        SyncActionKind::CopyNote => {
            let mut note = match store.get_note(&item.source_id) {
                Ok(n) => n,
                Err(StorageError::NotFound(_)) => {
                    tracing::warn!(source = %item.source_id, "dropping orphaned CopyNote for deleted local note");
                    return Ok(PushDispatchResult::default());
                }
                Err(e) => return Err(ProtocolError::Storage(e.to_string())),
            };
            let postfix = payload.get("title_postfix").and_then(Value::as_str);
            let resp = NoteApi.copy(client, &note, postfix).await?;
            let (raw_ver, _) = extract_ver_and_attachments(&resp);
            if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
                let remote_id = ObjectId::from(remote_raw);
                let ver =
                    resolve_ver_with_get_fallback(client, remote_id.as_str(), raw_ver, None, &[])
                        .await;
                store
                    .remap_local_id(&item.source_id, &remote_id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                note.object_id = remote_id.clone();
                note.remote_object_id = Some(remote_id.clone());
                if let Some(ref v) = ver {
                    match store.update_note_remote_ver(&remote_id, v) {
                        Ok(()) => {
                            note.ver = v.clone();
                            let _ = store.save_note_sync_base(&NoteSyncBase::from_note(
                                &note,
                                crate::engine::wall_clock_epoch(),
                            ));
                        }
                        Err(err) => {
                            tracing::warn!(remote_id = %remote_id, error = %err, "failed to persist remote ver after CopyNote");
                        }
                    }
                }
                return Ok(PushDispatchResult {
                    remapped_id: (remote_id != item.source_id)
                        .then(|| (item.source_id.clone(), remote_id.clone())),
                    updated_ver: ver.map(|v| (remote_id, v)),
                    sent_deleted_attachments: Vec::new(),
                });
            }
            Ok(PushDispatchResult {
                remapped_id: None,
                updated_ver: raw_ver.map(|v| (item.source_id.clone(), v)),
                sent_deleted_attachments: Vec::new(),
            })
        }
        SyncActionKind::DeleteNote => {
            let recycle = payload
                .get("recycle")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let res = match take_pre(&mut pre) {
                Some(r) => r,
                None => NoteApi
                    .delete(client, item.source_id.as_str(), recycle)
                    .await
                    .map(|_| Value::Null),
            };
            ok_ignoring(res, &[SynoErrorCode::ItemMissing])?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::RestoreNote => {
            let restore_res = match take_pre(&mut pre) {
                Some(r) => r,
                None => NoteApi.restore(client, item.source_id.as_str()).await,
            };
            match restore_res {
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
                        create_note_with_parent_fallback(
                            client,
                            store,
                            blobs,
                            note,
                            &item.source_id,
                            true,
                        )
                        .await
                    }
                    Err(StorageError::NotFound(_)) => Ok(PushDispatchResult::default()),
                    Err(e) => Err(ProtocolError::Storage(e.to_string())),
                },
                Err(e) => Err(e),
            }
        }
        SyncActionKind::CreateNotebook => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Notebook");
            let stack = payload.get("stack").and_then(Value::as_str);
            let resp = match take_pre(&mut pre) {
                Some(r) => r?,
                None => NotebookApi.create(client, title, stack).await?,
            };
            if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
                let remote_id = ObjectId::from(remote_raw);
                let local_nb = store.get_notebook(&item.source_id).ok().flatten();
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
                // Synology `Notebook.create` ignores `stack`; attach stack via `Notebook.set` after remap.
                if let Some(stack_name) = stack.filter(|s| !s.trim().is_empty())
                    && let Err(err) = NotebookApi.set(client, remote_raw, None, Some(stack_name)).await
                {
                    tracing::warn!(error = %err, notebook_id = remote_raw, "post-create Notebook.set stack failed; queuing SetNotebook retry");
                    if let Some(mut nb) = local_nb {
                        nb.object_id = remote_id.clone();
                        nb.remote_object_id = Some(remote_id.clone());
                        nb.stack = Some(stack_name.to_owned());
                        let _ = store.save_notebook(&nb, true);
                    }
                }
                return Ok(PushDispatchResult {
                    remapped_id: Some((item.source_id.clone(), remote_id)),
                    updated_ver: None,
                    sent_deleted_attachments: Vec::new(),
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
            if let Some(pre_r) = take_pre(&mut pre) {
                pre_r?;
            } else {
                NotebookApi
                    .set(client, item.source_id.as_str(), title, stack)
                    .await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteNotebook => {
            let recursive = payload
                .get("recursive")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if let Some(pre_r) = take_pre(&mut pre) {
                ok_ignoring(
                    pre_r,
                    &[
                        SynoErrorCode::ItemMissing,
                        SynoErrorCode::NotFound,
                        SynoErrorCode::ObjectNotExist,
                    ],
                )?;
            } else {
                NotebookApi
                    .delete(client, item.source_id.as_str(), recursive)
                    .await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetAsPreset => {
            if let Some(pre_r) = take_pre(&mut pre) {
                pre_r?;
            } else {
                NotebookApi
                    .set_preset(client, item.source_id.as_str())
                    .await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::ArchiveNotebook => {
            let enable = payload
                .get("enable")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            NotebookApi
                .archive_and_poll(client, item.source_id.as_str(), enable)
                .await?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::CreateSmart => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Smart");
            let query = payload
                .get("query")
                .cloned()
                .unwrap_or(Value::Object(Default::default()));
            let resp = if let Some(pre_r) = take_pre(&mut pre) {
                pre_r?
            } else {
                SmartApi.create(client, title, &query).await?
            };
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
                    sent_deleted_attachments: Vec::new(),
                });
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetSmart => {
            let title = payload.get("title").and_then(Value::as_str);
            let query = payload.get("query");
            if let Some(pre_r) = take_pre(&mut pre) {
                pre_r?;
            } else {
                SmartApi
                    .set(client, item.source_id.as_str(), title, query)
                    .await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteSmart => {
            match take_pre(&mut pre) {
                Some(r) => ok_ignoring(r, &[SynoErrorCode::ItemMissing, SynoErrorCode::NotFound])?,
                None => SmartApi.delete(client, item.source_id.as_str()).await?,
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetShortcut => {
            let (id, category) = extract_shortcut_target(&payload, item.source_id.as_str());
            if id.is_empty() {
                tracing::warn!(
                    queue_id = item.id,
                    "dropping SetShortcut with empty target id"
                );
                return Ok(PushDispatchResult::default());
            }
            let title = payload.get("title").and_then(Value::as_str);
            if let Some(pre_r) = take_pre(&mut pre) {
                ok_ignoring(pre_r, &[SynoErrorCode::ItemMissing])?;
            } else {
                ShortcutApi.set(client, &id, &category, title).await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteShortcut => {
            let (id, category) = extract_shortcut_target(&payload, item.source_id.as_str());
            if id.is_empty() {
                tracing::warn!(
                    queue_id = item.id,
                    "dropping DeleteShortcut with empty target id"
                );
                return Ok(PushDispatchResult::default());
            }
            if let Some(pre_r) = take_pre(&mut pre) {
                ok_ignoring(pre_r, &[SynoErrorCode::ItemMissing, SynoErrorCode::NotFound])?;
            } else {
                ShortcutApi.delete(client, &id, &category).await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetStack => {
            let name = payload
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let res = match take_pre(&mut pre) {
                Some(r) => r,
                None => StackApi.set(client, item.source_id.as_str(), name).await,
            };
            ok_ignoring(res, &[SynoErrorCode::NotFound])?;
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteStack => {
            match take_pre(&mut pre) {
                Some(r) => ok_ignoring(r, &[SynoErrorCode::NotFound])?,
                None => StackApi.delete(client, item.source_id.as_str()).await?,
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetTag => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(pre_r) = take_pre(&mut pre) {
                pre_r?;
            } else {
                TagApi.set(client, item.source_id.as_str(), title).await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeleteTag => {
            if let Some(pre_r) = take_pre(&mut pre) {
                pre_r?;
            } else {
                TagApi.delete(client, item.source_id.as_str()).await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::CreateTodo => {
            let todo = load_or_build_todo(store, &item.source_id, &payload);
            let resp = match take_pre(&mut pre) {
                Some(r) => r?,
                None => TodoApi.create_todo(client, &todo).await?,
            };
            if let Some(remote_raw) = resp.get("object_id").and_then(Value::as_str) {
                let remote_id = ObjectId::from(remote_raw);
                store
                    .remap_local_id(&item.source_id, &remote_id)
                    .map_err(|e| ProtocolError::Storage(e.to_string()))?;
                return Ok(PushDispatchResult {
                    remapped_id: Some((item.source_id.clone(), remote_id)),
                    updated_ver: None,
                    sent_deleted_attachments: Vec::new(),
                });
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetTodo => {
            let todo = load_or_build_todo(store, &item.source_id, &payload);
            let todo_res = match take_pre(&mut pre) {
                Some(r) => r,
                None => TodoApi.set(client, &todo).await,
            };
            match todo_res {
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
                                sent_deleted_attachments: Vec::new(),
                            });
                        }
                    }
                    Ok(PushDispatchResult::default())
                }
                Err(e) => Err(e),
            }
        }
        SyncActionKind::DeleteTodo => {
            match take_pre(&mut pre) {
                Some(r) => ok_ignoring(r, &[SynoErrorCode::ItemMissing, SynoErrorCode::NotFound])?,
                None => TodoApi.delete(client, item.source_id.as_str()).await?,
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::DeletePermission => {
            let username = payload.get("username").and_then(Value::as_str);
            if let Some(pre_r) = take_pre(&mut pre) {
                pre_r?;
            } else {
                ShareApi
                    .delete_user_perm(client, item.source_id.as_str(), username)
                    .await?;
            }
            Ok(PushDispatchResult::default())
        }
        SyncActionKind::SetPresentationSetting => {
            let map: BTreeMap<String, Value> = payload
                .as_object()
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            if let Some(pre_r) = take_pre(&mut pre) {
                pre_r?;
            } else {
                SettingApi.set_presentation(client, &map).await?;
            }
            Ok(PushDispatchResult::default())
        }
    }
}

async fn push_create_note<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    item: &SyncQueueItem,
    pre: &mut Option<PreExecuted>,
) -> Result<PushDispatchResult, ProtocolError> {
    let note = match store.get_note(&item.source_id) {
        Ok(n) => n,
        Err(StorageError::NotFound(_)) => {
            tracing::warn!(source = %item.source_id, "dropping orphaned CreateNote for deleted local note");
            return Ok(PushDispatchResult::default());
        }
        Err(e) => return Err(ProtocolError::Storage(e.to_string())),
    };
    create_note_with_parent_fallback_pre(
        client,
        store,
        blobs,
        note,
        &item.source_id,
        false,
        pre.take(),
    )
    .await
}

async fn create_note_with_parent_fallback<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    note: Note,
    source_id: &ObjectId,
    best_effort_files: bool,
) -> Result<PushDispatchResult, ProtocolError> {
    create_note_with_parent_fallback_pre(
        client,
        store,
        blobs,
        note,
        source_id,
        best_effort_files,
        None,
    )
    .await
}

async fn create_note_with_parent_fallback_pre<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    mut note: Note,
    source_id: &ObjectId,
    best_effort_files: bool,
    pre: Option<PreExecuted>,
) -> Result<PushDispatchResult, ProtocolError> {
    // A pre-executed create has already run on the server; always consume its outcome rather than
    // issuing a second create when local attachments changed after planning.
    let files = if pre.is_some() {
        Vec::new()
    } else if best_effort_files {
        collect_upload_files_best_effort(&note, blobs, false)
    } else {
        collect_upload_files(&note, blobs, false)?
    };
    let create_res = match pre {
        Some(p) => p.into_result(),
        None if !files.is_empty() => NoteApi.create_with_files(client, &note, files).await,
        None => NoteApi.create(client, &note).await,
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
                NoteApi
                    .create_with_files(client, &note, retry_files)
                    .await?
            } else {
                NoteApi.create(client, &note).await?
            }
        }
        Err(e) => return Err(e),
    };

    let (raw_ver, att_resp) = extract_ver_and_attachments(&resp);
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
        note.object_id = remote_id.clone();
        note.remote_object_id = Some(remote_id.clone());
        let matched_keys = att_resp
            .map(|att_map| apply_returned_attachments(&mut note, &remote_id, att_map))
            .unwrap_or_default();
        let ver =
            resolve_ver_with_get_fallback(client, remote_id.as_str(), raw_ver, Some(&note), &[])
                .await;
        if let Some(ref v) = ver {
            match store.update_note_remote_ver(&remote_id, v) {
                Ok(()) => {
                    note.ver = v.clone();
                    let _ = store.save_note_sync_base(&NoteSyncBase::from_note(
                        &note,
                        crate::engine::wall_clock_epoch(),
                    ));
                }
                Err(err) => {
                    tracing::warn!(remote_id = %remote_id, error = %err, "failed to persist remote ver after CreateNote");
                }
            }
        }
        persist_updated_attachment_meta(store, &note, &remote_id, &matched_keys)?;
        Ok(PushDispatchResult {
            remapped_id,
            updated_ver: ver.map(|v| (remote_id, v)),
            sent_deleted_attachments: Vec::new(),
        })
    } else {
        if let Some(ref v) = raw_ver {
            match store.update_note_remote_ver(source_id, v) {
                Ok(()) => {
                    note.ver = v.clone();
                    if !source_id.is_local() {
                        let _ = store.save_note_sync_base(&NoteSyncBase::from_note(
                            &note,
                            crate::engine::wall_clock_epoch(),
                        ));
                    }
                }
                Err(err) => {
                    tracing::warn!(source = %source_id, error = %err, "failed to persist remote ver after CreateNote");
                }
            }
        }
        Ok(PushDispatchResult {
            remapped_id: None,
            updated_ver: raw_ver.map(|v| (source_id.clone(), v)),
            sent_deleted_attachments: Vec::new(),
        })
    }
}

fn find_fallback_remote_notebook<S: NoteStore>(store: &S, excluded: &ObjectId) -> Option<ObjectId> {
    let nbs = store.list_notebooks().ok()?;
    let is_synced =
        |nb: &&ds_types::Notebook| nb.remote_object_id.is_some() || !nb.object_id.is_local();
    nbs.iter()
        .find(|nb| !nb.archive && nb.object_id != *excluded && nb.preset && is_synced(nb))
        .or_else(|| {
            nbs.iter()
                .find(|nb| !nb.archive && nb.object_id != *excluded && is_synced(nb))
        })
        .or_else(|| {
            nbs.iter()
                .find(|nb| !nb.archive && nb.object_id != *excluded)
        })
        .map(|nb| nb.object_id.clone())
}

async fn push_set_note<S: NoteStore, B: BlobStore>(
    client: &SynoClient,
    store: &S,
    blobs: Option<&B>,
    item: &SyncQueueItem,
    payload: &Value,
    pre: &mut Option<PreExecuted>,
) -> Result<PushDispatchResult, ProtocolError> {
    let mut note = match store.get_note(&item.source_id) {
        Ok(n) => n,
        Err(StorageError::NotFound(_)) => {
            tracing::warn!(source = %item.source_id, "dropping orphaned SetNote for deleted local note");
            return Ok(PushDispatchResult::default());
        }
        Err(e) => return Err(ProtocolError::Storage(e.to_string())),
    };
    let files = if pre.is_some() {
        Vec::new()
    } else {
        collect_upload_files(&note, blobs, true)?
    };
    let deleted_remote_ids = extract_deleted_attachments_from_payload(payload);
    let set_res = match pre.take() {
        Some(p) => p.into_result(),
        None => {
            NoteApi
                .set_with_attachment_ops(client, &note, true, files, &deleted_remote_ids)
                .await
        }
    };
    let resp = match set_res {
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
            let mut res = create_note_with_parent_fallback(
                client,
                store,
                blobs,
                recreated,
                &item.source_id,
                true,
            )
            .await?;
            res.sent_deleted_attachments = deleted_remote_ids;
            return Ok(res);
        }
        Err(e) => return Err(e),
    };

    let (raw_ver, att_resp) = extract_ver_and_attachments(&resp);
    let remote_id = note
        .remote_object_id
        .as_ref()
        .unwrap_or(&note.object_id)
        .as_str()
        .to_owned();
    let note_id = note.object_id.clone();
    let matched_keys = att_resp
        .map(|att_map| apply_returned_attachments(&mut note, &note_id, att_map))
        .unwrap_or_default();
    let ver = resolve_ver_with_get_fallback(
        client,
        &remote_id,
        raw_ver,
        Some(&note),
        &deleted_remote_ids,
    )
    .await;
    if let Some(ref v) = ver {
        match store.update_note_remote_ver(&note.object_id, v) {
            Ok(()) => {
                note.ver = v.clone();
                if !note.object_id.is_local() {
                    let _ = store.save_note_sync_base(&NoteSyncBase::from_note(
                        &note,
                        crate::engine::wall_clock_epoch(),
                    ));
                }
            }
            Err(err) => {
                tracing::warn!(note = %note.object_id, error = %err, "failed to persist remote ver after SetNote");
            }
        }
    }
    persist_updated_attachment_meta(store, &note, &note_id, &matched_keys)?;
    Ok(PushDispatchResult {
        remapped_id: None,
        updated_ver: ver.map(|v| (note.object_id.clone(), v)),
        sent_deleted_attachments: deleted_remote_ids,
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

pub(crate) fn apply_returned_attachments(
    note: &mut Note,
    note_id: &ObjectId,
    att_map: &serde_json::Map<String, Value>,
) -> Vec<String> {
    let mut matched_keys = std::collections::HashSet::with_capacity(att_map.len());
    let mut ordered = Vec::with_capacity(att_map.len());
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
                ordered.push(key);
            }
        }
    }
    ordered
}

pub(crate) fn persist_updated_attachment_meta<S: NoteStore>(
    store: &S,
    note: &Note,
    note_id: &ObjectId,
    matched_keys: &[String],
) -> Result<(), ProtocolError> {
    for key in matched_keys {
        if let Some(att) = note.attachments.get(key)
            && let Some(ref rfid) = att.remote_file_id
        {
            store
                .update_attachment_remote_meta(
                    note_id,
                    &att.file_id,
                    rfid,
                    (!att.md5.is_empty()).then_some(att.md5.as_str()),
                )
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn persist_returned_attachments<S: NoteStore>(
    store: &S,
    note: &mut Note,
    note_id: &ObjectId,
    att_map: &serde_json::Map<String, Value>,
) -> Result<(), ProtocolError> {
    let matched_keys = apply_returned_attachments(note, note_id, att_map);
    persist_updated_attachment_meta(store, note, note_id, &matched_keys)
}

pub(crate) fn extract_ver_and_attachments(
    resp: &Value,
) -> (Option<String>, Option<&serde_json::Map<String, Value>>) {
    let obj = resp
        .as_array()
        .and_then(|arr| arr.first())
        .or_else(|| {
            resp.get("data")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
        })
        .or_else(|| {
            resp.get("notes")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
        })
        .unwrap_or(resp);
    let ver = value_ver_str(obj.get("ver").or_else(|| obj.get("version")));
    let att = obj.get("attachment").and_then(Value::as_object);
    (ver, att)
}

pub(crate) fn value_ver_str(val: Option<&Value>) -> Option<String> {
    val.and_then(|v| {
        v.as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| v.as_i64().map(|n| n.to_string()))
    })
}

pub(crate) fn load_or_build_todo<S: NoteStore>(store: &S, id: &ObjectId, payload: &Value) -> Todo {
    if let Ok(Some(found)) = store.get_todo(id) {
        return found;
    }
    Todo {
        object_id: id.clone(),
        remote_object_id: Some(id.clone()),
        title: payload
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Todo")
            .to_owned(),
        done: payload
            .get("done")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        due_date: payload
            .get("due_date")
            .and_then(Value::as_i64)
            .filter(|&d| d > 0),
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
        star: payload
            .get("star")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        parent_id: payload
            .get("parent_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        comment: payload
            .get("comment")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        subtasks: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_types::{
        Attachment, NoteSortBy, OwnerInfo, PermissionLevel, Shortcut, SmartNotebook, SortDirection,
        StorageError, Tag,
    };
    use std::sync::Mutex;

    #[derive(Default)]
    struct MockStore {
        saved: Mutex<Vec<Attachment>>,
    }

    impl NoteStore for MockStore {
        fn list_notebooks(&self) -> Result<Vec<ds_types::Notebook>, StorageError> {
            Ok(Vec::new())
        }
        fn save_notebook(&self, _: &ds_types::Notebook, _: bool) -> Result<(), StorageError> {
            Ok(())
        }
        fn delete_notebook(&self, _: &ObjectId, _: bool) -> Result<(), StorageError> {
            Ok(())
        }
        fn list_notes(
            &self,
            _: Option<&ObjectId>,
            _: bool,
            _: NoteSortBy,
            _: SortDirection,
        ) -> Result<Vec<ds_types::NoteSummary>, StorageError> {
            Ok(Vec::new())
        }
        fn get_note(&self, _: &ObjectId) -> Result<Note, StorageError> {
            Err(StorageError::NotFound("none".into()))
        }
        fn save_note(&self, _: &Note, _: bool) -> Result<(), StorageError> {
            Ok(())
        }
        fn delete_note(&self, _: &ObjectId, _: bool, _: bool) -> Result<(), StorageError> {
            Ok(())
        }
        fn restore_note(&self, _: &ObjectId, _: bool) -> Result<(), StorageError> {
            Ok(())
        }
        fn search_notes(
            &self,
            _: &ds_types::SearchQuery,
        ) -> Result<Vec<ds_types::NoteSummary>, StorageError> {
            Ok(Vec::new())
        }
        fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
            Ok(Vec::new())
        }
        fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
            Ok(Vec::new())
        }
        fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
            Ok(Vec::new())
        }
        fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
            Ok(Vec::new())
        }
        fn save_todo(&self, _: &Todo, _: bool) -> Result<(), StorageError> {
            Ok(())
        }
        fn save_attachment(&self, att: &Attachment) -> Result<(), StorageError> {
            self.saved.lock().unwrap().push(att.clone());
            Ok(())
        }
        fn update_attachment_remote_meta(
            &self,
            note_id: &ObjectId,
            file_id: &ObjectId,
            remote_file_id: &ObjectId,
            md5: Option<&str>,
        ) -> Result<bool, StorageError> {
            self.saved.lock().unwrap().push(Attachment {
                file_id: file_id.clone(),
                remote_file_id: Some(remote_file_id.clone()),
                parent_id: note_id.clone(),
                md5: md5.unwrap_or_default().to_owned(),
                progress: 100,
                filename: String::new(),
                size: 0,
                width: 0,
                height: 0,
                mime_type: String::new(),
                ctime: 0,
                ref_id: None,
                pdf_ref: None,
                url: None,
                path: String::new(),
                encrypt: false,
                extra: None,
            });
            Ok(true)
        }
        fn peek_sync_head(&self, _: i64) -> Result<Option<SyncQueueItem>, StorageError> {
            Ok(None)
        }
        fn enqueue_sync(&self, _: &SyncQueueItem) -> Result<i64, StorageError> {
            Ok(1)
        }
        fn mark_sync_retry(&self, _: i64, _: i64, _: &str) -> Result<(), StorageError> {
            Ok(())
        }
        fn complete_sync_item(&self, _: i64) -> Result<(), StorageError> {
            Ok(())
        }
        fn remap_local_id(&self, _: &ObjectId, _: &ObjectId) -> Result<usize, StorageError> {
            Ok(0)
        }
        fn load_settings(&self) -> Result<ds_types::UserSetting, StorageError> {
            Ok(ds_types::UserSetting::default())
        }
        fn save_settings(&self, _: &ds_types::UserSetting) -> Result<(), StorageError> {
            Ok(())
        }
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
                (
                    "local_a".into(),
                    Attachment {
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
                    },
                ),
                (
                    "local_b".into(),
                    Attachment {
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
                    },
                ),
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
        persist_returned_attachments(&store, &mut note, &ObjectId::from("note_1"), &att_map)
            .unwrap();
        assert_eq!(
            note.attachments["local_a"]
                .remote_file_id
                .as_ref()
                .unwrap()
                .as_str(),
            "rf_a"
        );
        assert_eq!(
            note.attachments["local_b"]
                .remote_file_id
                .as_ref()
                .unwrap()
                .as_str(),
            "rf_b"
        );
        assert_eq!(store.saved.lock().unwrap().len(), 2);
    }
}
