//! Regression tests for PR-04 (pull safety & batch), PR-05 (push ver/multipart/26 actions),
//! and PR-09 (conflict queue consumption & full NoteApi::set metadata).

#![forbid(unsafe_code)]

use ds_sync::api::SynoClient;
use ds_sync::conflict::resolve_note_conflict;
use ds_sync::engine::{PullOutcome, PushStepOutcome, SyncEngine};
use ds_sync::tls::{MemoryPinStore, TofuCertVerifier};
use ds_types::{
    Attachment, BlobStore, ConflictResolution, Note, NoteSortBy, NoteStore, NoteSummary, Notebook,
    ObjectId, OwnerInfo, PermissionLevel, SearchQuery, Shortcut, SmartNotebook, SortDirection,
    StorageError, SyncActionKind, SyncQueueItem, Tag, Todo, UserSetting,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct MemStore {
    notebooks: Mutex<Vec<Notebook>>,
    notes: Mutex<HashMap<String, Note>>,
    tags: Mutex<Vec<Tag>>,
    shortcuts: Mutex<Vec<Shortcut>>,
    smarts: Mutex<Vec<SmartNotebook>>,
    todos: Mutex<Vec<Todo>>,
    queue: Mutex<Vec<SyncQueueItem>>,
    attachments: Mutex<HashMap<String, Vec<u8>>>,
    deleted_blobs: Mutex<Vec<String>>,
}

impl NoteStore for MemStore {
    fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
        Ok(self.notebooks.lock().unwrap().clone())
    }
    fn list_notes(
        &self,
        _nb: Option<&ObjectId>,
        recycle: bool,
        _sort_by: NoteSortBy,
        _dir: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        Ok(self
            .notes
            .lock()
            .unwrap()
            .values()
            .filter(|n| n.recycle == recycle)
            .map(|n| NoteSummary {
                object_id: n.object_id.clone(),
                parent_id: n.parent_id.clone(),
                title: n.title.clone(),
                brief: n.brief.clone(),
                thumb_path: None,
                mtime: n.mtime,
                ctime: n.ctime,
                recycle: n.recycle,
                encrypt: n.encrypt,
                archive: n.archive,
                tags: n.tags.clone(),
                attachment_count: n.attachments.len(),
            })
            .collect())
    }
    fn get_note(&self, note_id: &ObjectId) -> Result<Note, StorageError> {
        self.notes
            .lock()
            .unwrap()
            .get(note_id.as_str())
            .cloned()
            .ok_or_else(|| StorageError::NotFound(note_id.to_string()))
    }
    fn save_note(&self, note: &Note, _enqueue: bool) -> Result<(), StorageError> {
        self.notes
            .lock()
            .unwrap()
            .insert(note.object_id.as_str().to_owned(), note.clone());
        Ok(())
    }
    fn delete_note(&self, id: &ObjectId, _perm: bool, _enq: bool) -> Result<(), StorageError> {
        self.notes.lock().unwrap().remove(id.as_str());
        Ok(())
    }
    fn restore_note(&self, _id: &ObjectId, _enq: bool) -> Result<(), StorageError> {
        Ok(())
    }
    fn search_notes(&self, _q: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError> {
        Ok(vec![])
    }
    fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
        Ok(self.tags.lock().unwrap().clone())
    }
    fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
        Ok(self.shortcuts.lock().unwrap().clone())
    }
    fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
        Ok(self.smarts.lock().unwrap().clone())
    }
    fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
        Ok(self.todos.lock().unwrap().clone())
    }
    fn save_todo(&self, t: &Todo, _enq: bool) -> Result<(), StorageError> {
        self.todos.lock().unwrap().push(t.clone());
        Ok(())
    }
    fn save_attachment(&self, att: &Attachment) -> Result<(), StorageError> {
        if let Some(n) = self.notes.lock().unwrap().get_mut(att.parent_id.as_str()) {
            for v in n.attachments.values_mut() {
                if v.file_id == att.file_id || v.filename == att.filename {
                    *v = att.clone();
                }
            }
        }
        Ok(())
    }
    fn peek_sync_head(&self, now: i64) -> Result<Option<SyncQueueItem>, StorageError> {
        Ok(self.queue.lock().unwrap().iter().find(|i| i.next_retry_at <= now).cloned())
    }
    fn enqueue_sync(&self, item: &SyncQueueItem) -> Result<i64, StorageError> {
        self.queue.lock().unwrap().push(item.clone());
        Ok(item.id)
    }
    fn mark_sync_retry(&self, qid: i64, next: i64, msg: &str) -> Result<(), StorageError> {
        if let Some(i) = self.queue.lock().unwrap().iter_mut().find(|i| i.id == qid) {
            i.retry_count += 1;
            i.next_retry_at = next;
            i.last_error = Some(msg.to_owned());
        }
        Ok(())
    }
    fn complete_sync_item(&self, qid: i64) -> Result<(), StorageError> {
        self.queue.lock().unwrap().retain(|i| i.id != qid);
        Ok(())
    }
    fn remap_local_id(&self, local: &ObjectId, remote: &ObjectId) -> Result<usize, StorageError> {
        let mut notes = self.notes.lock().unwrap();
        if let Some(mut n) = notes.remove(local.as_str()) {
            n.object_id = remote.clone();
            n.remote_object_id = Some(remote.clone());
            notes.insert(remote.as_str().to_owned(), n);
            return Ok(1);
        }
        Ok(0)
    }
    fn update_note_remote_ver(&self, id: &ObjectId, ver: &str) -> Result<(), StorageError> {
        if let Some(n) = self.notes.lock().unwrap().get_mut(id.as_str()) {
            n.ver = ver.to_owned();
        }
        Ok(())
    }
    fn apply_pull_snapshot_batch(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        tags: &[Tag],
        shortcuts: &[Shortcut],
        smarts: &[SmartNotebook],
        todos: &[Todo],
        pruned_ids: &[ObjectId],
    ) -> Result<(), StorageError> {
        *self.notebooks.lock().unwrap() = notebooks.to_vec();
        *self.tags.lock().unwrap() = tags.to_vec();
        *self.shortcuts.lock().unwrap() = shortcuts.to_vec();
        *self.smarts.lock().unwrap() = smarts.to_vec();
        *self.todos.lock().unwrap() = todos.to_vec();
        let mut nmap = self.notes.lock().unwrap();
        for n in notes {
            nmap.insert(n.object_id.as_str().to_owned(), n.clone());
        }
        for id in pruned_ids {
            nmap.remove(id.as_str());
        }
        Ok(())
    }
    fn load_settings(&self) -> Result<UserSetting, StorageError> {
        Ok(UserSetting::default())
    }
    fn save_settings(&self, _s: &UserSetting) -> Result<(), StorageError> {
        Ok(())
    }
}

impl BlobStore for MemStore {
    fn put_note_content(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> { Ok(String::new()) }
    fn get_note_content(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> { Ok(vec![]) }
    fn delete_note_blobs(&self, id: &ObjectId) -> Result<(), StorageError> {
        self.deleted_blobs.lock().unwrap().push(id.as_str().to_owned());
        Ok(())
    }
    fn put_attachment(&self, f: &ObjectId, b: &[u8]) -> Result<String, StorageError> {
        self.attachments.lock().unwrap().insert(f.as_str().to_owned(), b.to_vec());
        Ok(format!("att/{}.bin", f.as_str()))
    }
    fn get_attachment(&self, f: &ObjectId) -> Result<Vec<u8>, StorageError> {
        self.attachments
            .lock()
            .unwrap()
            .get(f.as_str())
            .cloned()
            .ok_or_else(|| StorageError::NotFound(f.to_string()))
    }
    fn put_thumb(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> { Ok(String::new()) }
    fn get_thumb(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> { Ok(vec![]) }
}

async fn spawn_mock(handler: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let h = handler.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 4096];
                let mut content_len: Option<usize> = None;
                let mut header_end: Option<usize> = None;
                loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        let need = content_len.unwrap_or(0);
                        if buf.len() >= hend + need {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let body = h(&req);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

fn mk_note(id: &str, ver: &str) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: Some(ObjectId::from(id)),
        parent_id: ObjectId::from("nb_1"),
        title: "Note".into(),
        brief: "B".into(),
        content: "<div>C</div>".into(),
        thumb: None, thumb_path: None, thumb_url: None,
        source_url: Some("https://example.com".into()),
        latitude: Some(30.2), longitude: Some(120.1), location: Some("Hangzhou".into()),
        owner: OwnerInfo::default(), commit_msg: Some(r#"{"device":"rs"}"#.into()),
        acl: None, perm: PermissionLevel::Rw, ver: ver.into(), mtime: 100, ctime: 100,
        recycle: false, encrypt: false, token: Some("tok1".into()),
        individual_joined: false, individual_shared: false, archive: false, empty: false,
        tags: vec![], attachments: BTreeMap::new(),
    }
}

#[tokio::test]
async fn pr04_pull_aborts_on_failed_subcall_without_deleting_local_notes() {
    let base = spawn_mock(|req| {
        if req.contains("SYNO.Entry.Request") {
            r#"{"success":true,"data":{"result":[{"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"notebooks":[]}},{"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":false,"error":{"code":105}}]}}"#.into()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());
    let store = MemStore::default();
    store.save_note(&mk_note("keep_me", "1"), false).unwrap();

    let res = engine.pull_snapshot(&store, &store).await.unwrap();
    assert_eq!(res, PullOutcome::AuthRequired);
    assert!(store.get_note(&ObjectId::from("keep_me")).is_ok());
}

#[tokio::test]
async fn pr04_full_pull_syncs_all_entities_and_attachments() {
    let base = spawn_mock(|req| {
        if req.contains("SYNO.Entry.Request") {
            r#"{"success":true,"data":{"result":[
                {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"notebooks":[{"object_id":"nb_1","title":"Work","ver":"1"}]}},
                {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"notes":[{"object_id":"n_remote","parent_id":"nb_1","title":"Remote","ver":"5"}]}},
                {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[{"tag_id":"t@1","category":"tag","title":"t","items":1}]}},
                {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[{"id":"n_remote","category":"note","title":"Remote"}]}},
                {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"todos":[{"object_id":"td_1","title":"Task","items":[{"id":"s1","title":"Sub","done":false}]}]}},
                {"api":"SYNO.NoteStation.Smart","version":1,"method":"list","success":true,"data":{"smarts":[{"object_id":"sm_1","title":"Smart","query":{},"category":"smart"}]}},
                {"api":"SYNO.NoteStation.Note","version":3,"method":"list","success":true,"data":{"notes":[]}}
            ]}}"#.into()
        } else if req.contains("method=get") {
            r#"{"success":true,"data":{"object_id":"n_remote","parent_id":"nb_1","title":"Remote","content":"<div>Hi</div>","ver":"5","attachment":{"f_1":{"md5":"abc","name":"a.txt","size":4,"type":"text/plain"}}}}"#.into()
        } else if req.contains("method=download") {
            "DATA".into()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());
    let store = MemStore::default();
    store.save_note(&mk_note("stale_remote", "1"), false).unwrap();

    let res = engine.pull_snapshot(&store, &store).await.unwrap();
    assert!(matches!(res, PullOutcome::Completed(ref s) if s.notebooks_seen == 1 && s.notes_fetched == 1 && s.notes_deleted == 1));
    assert_eq!(store.list_notebooks().unwrap().len(), 1);
    assert_eq!(store.list_tags().unwrap().len(), 1);
    assert_eq!(store.list_shortcuts().unwrap().len(), 1);
    assert_eq!(store.list_smart_notebooks().unwrap().len(), 1);
    assert_eq!(store.list_todos().unwrap().len(), 1);
    assert_eq!(store.get_attachment(&ObjectId::from("f_1")).unwrap(), b"DATA");
    assert!(store.get_note(&ObjectId::from("stale_remote")).is_err());
}

#[tokio::test]
async fn pr05_pr09_multipart_ver_persistence_26_actions_and_conflict_consume() {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let sc = seen.clone();
    let base = spawn_mock(move |req| {
        sc.lock().unwrap().push(req.to_owned());
        if req.contains("method=create") || req.contains("name=\"method\"\r\n\r\ncreate") {
            r#"{"success":true,"data":{"object_id":"remote_new","ver":"2","attachment":{"rf_9":{"md5":"deadbeef","name":"pic.png","size":3}}}}"#.into()
        } else if (req.contains("method=set") || req.contains("name=\"method\"\r\n\r\nset"))
            && req.contains("SYNO.NoteStation.Note")
        {
            r#"{"success":true,"data":[{"object_id":"remote_new","ver":"3"}]}"#.into()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let engine = SyncEngine::new(client.clone());
    let store = MemStore::default();

    let mut local_note = mk_note("note_local_1", "");
    local_note.remote_object_id = None;
    local_note.attachments.insert(
        "f_local".into(),
        Attachment {
            file_id: ObjectId::from("f_local"), remote_file_id: None,
            parent_id: local_note.object_id.clone(), md5: String::new(), path: String::new(),
            filename: "pic.png".into(), size: 3, width: 1, height: 1, mime_type: "image/png".into(),
            ctime: 1, ref_id: Some("r1".into()), pdf_ref: None, url: None, progress: 0,
            encrypt: false, extra: None,
        },
    );
    store.put_attachment(&ObjectId::from("f_local"), b"PNG").unwrap();
    store.save_note(&local_note, false).unwrap();
    store.enqueue_sync(&SyncQueueItem {
        id: 1, action: SyncActionKind::CreateNoteWithFile, source_id: ObjectId::from("note_local_1"),
        payload_json: "{}".into(), ctime: 1, retry_count: 0, next_retry_at: 0, last_error: None,
    }).unwrap();
    store.enqueue_sync(&SyncQueueItem {
        id: 2, action: SyncActionKind::SetPresentationSetting, source_id: ObjectId::from("settings"),
        payload_json: r#"{"theme":"dark"}"#.into(), ctime: 2, retry_count: 0, next_retry_at: 0, last_error: None,
    }).unwrap();

    let p1 = engine.push_once_with_blobs(&store, &store, 10).await.unwrap();
    assert!(matches!(p1, PushStepOutcome::Pushed { remapped_id: Some((_, ref r)), .. } if r.as_str() == "remote_new"));
    let updated = store.get_note(&ObjectId::from("remote_new")).unwrap();
    assert_eq!(updated.ver, "2");
    assert_eq!(updated.attachments["f_local"].remote_file_id.as_ref().map(|o| o.as_str()), Some("rf_9"));
    assert_eq!(updated.attachments["f_local"].md5, "deadbeef");

    let p2 = engine.push_once_with_blobs(&store, &store, 10).await.unwrap();
    assert!(matches!(p2, PushStepOutcome::Pushed { action: SyncActionKind::SetPresentationSetting, .. }));

    // PR-09 conflict resolution consumes conflicted queue item and transmits full metadata.
    store.enqueue_sync(&SyncQueueItem {
        id: 3, action: SyncActionKind::SetNote, source_id: ObjectId::from("remote_new"),
        payload_json: "{}".into(), ctime: 3, retry_count: 0, next_retry_at: 0, last_error: None,
    }).unwrap();
    let server_note = mk_note("remote_new", "9");
    let resolved = resolve_note_conflict(&client, &store, &updated, &server_note, ConflictResolution::KeepMine)
        .await
        .unwrap();
    assert_eq!(resolved.ver, "3");
    assert!(store.peek_sync_head(i64::MAX).unwrap().is_none());

    let log = seen.lock().unwrap();
    assert!(log.iter().any(|r| r.contains("multipart/form-data")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Setting")));
    assert!(log.iter().any(|r| r.contains("source_url") && r.contains("location") && r.contains("commit_msg")));
}

#[tokio::test]
async fn pull_preserves_locally_decrypted_attachment_when_server_sends_saltv2() {
    let base = spawn_mock(|req| {
        if req.contains("method=download") {
            "Saltv2__1234567890123456ciphertext".into()
        } else if req.contains("SYNO.Entry.Request") {
            serde_json::json!({
                "success": true,
                "data": {
                    "result": [
                        {"api": "SYNO.NoteStation.Notebook", "version": 2, "method": "list", "success": true, "data": {"notebooks": []}},
                        {"api": "SYNO.NoteStation.Note", "version": 2, "method": "list", "success": true, "data": {
                            "notes": [{
                                "object_id": "enc_1",
                                "parent_id": "nb_1",
                                "title": "Secret Note",
                                "content": "U2FsdGVkX1abcdef",
                                "ver": "3",
                                "mtime": 200,
                                "ctime": 100,
                                "recycle": false,
                                "encrypt": true,
                                "attachment": {
                                    "att_enc": {
                                        "file_id": "att_enc",
                                        "filename": "secret.png",
                                        "size": 8,
                                        "type": "image/png",
                                        "encrypt": true
                                    }
                                }
                            }]
                        }},
                        {"api": "SYNO.NoteStation.Tag", "version": 1, "method": "list", "success": true, "data": {"tags": []}},
                        {"api": "SYNO.NoteStation.Shortcut", "version": 1, "method": "list", "success": true, "data": {"shortcuts": []}},
                        {"api": "SYNO.NoteStation.Smart", "version": 1, "method": "list", "success": true, "data": {"smarts": []}},
                        {"api": "SYNO.NoteStation.Todo", "version": 2, "method": "list", "success": true, "data": {"todos": []}}
                    ]
                }
            })
            .to_string()
        } else if req.contains("method=get") {
            serde_json::json!({
                "success": true,
                "data": {
                    "object_id": "enc_1",
                    "parent_id": "nb_1",
                    "title": "Secret Note",
                    "content": "U2FsdGVkX1abcdef",
                    "ver": "3",
                    "mtime": 200,
                    "ctime": 100,
                    "recycle": false,
                    "encrypt": true,
                    "attachment": {
                        "att_enc": {
                            "file_id": "att_enc",
                            "filename": "secret.png",
                            "size": 8,
                            "type": "image/png",
                            "encrypt": true
                        }
                    }
                }
            })
            .to_string()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let engine = SyncEngine::new(client);
    let store = MemStore::default();
    let plaintext_png = b"\x89PNG\r\n\x1a\n";
    store
        .put_attachment(&ObjectId::from("att_enc"), plaintext_png)
        .unwrap();

    let out = engine.pull_snapshot(&store, &store).await.unwrap();
    assert!(matches!(out, PullOutcome::Completed(_)));
    assert_eq!(
        store.get_attachment(&ObjectId::from("att_enc")).unwrap(),
        plaintext_png,
        "pull must not overwrite decrypted local image with Saltv2__ ciphertext"
    );
}

#[tokio::test]
async fn sy6_pull_sets_blobs_prefix_path_when_preserving_decrypted_attachment() {
    let base_sy6 = spawn_mock(|req| {
        if req.contains("method=download") {
            "Saltv2__1234567890123456ciphertext".into()
        } else if req.contains("SYNO.Entry.Request") {
            serde_json::json!({
                "success": true,
                "data": { "result": [
                    {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"notebooks":[]}},
                    {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"notes":[{
                        "object_id":"enc_1","parent_id":"nb_1","title":"Secret","content":"U2FsdGVkX1abcdef","ver":"3",
                        "encrypt":true,"attachment":{"att_enc":{"file_id":"att_enc","name":"secret.png","size":8,"type":"image/png"}}
                    }]}},
                    {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                    {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                    {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"todos":[]}}
                ]}
            }).to_string()
        } else if req.contains("method=get") {
            serde_json::json!({
                "success": true,
                "data": {
                    "object_id":"enc_1","parent_id":"nb_1","title":"Secret","content":"U2FsdGVkX1abcdef","ver":"3",
                    "encrypt":true,"attachment":{"att_enc":{"file_id":"att_enc","name":"secret.png","size":8,"type":"image/png"}}
                }
            }).to_string()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    }).await;
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let store6 = MemStore::default();
    store6.put_attachment(&ObjectId::from("att_enc"), b"\x89PNG\r\n\x1a\n").unwrap();
    let out6 = SyncEngine::new(SynoClient::new(base_sy6, verifier).unwrap())
        .pull_snapshot(&store6, &store6)
        .await
        .unwrap();
    assert!(matches!(out6, PullOutcome::Completed(_)));
    assert_eq!(
        store6.get_note(&ObjectId::from("enc_1")).unwrap().attachments["att_enc"].path,
        "blobs/attachments/att_enc.bin"
    );
}

#[tokio::test]
async fn sy2_pull_and_conflict_return_auth_required_on_session_expired() {
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let base_sy2 = spawn_mock(|req| {
        if req.contains("SYNO.Entry.Request") {
            serde_json::json!({
                "success": true,
                "data": { "result": [
                    {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"notebooks":[]}},
                    {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"notes":[{"object_id":"n1","parent_id":"nb1","title":"T","ver":"1"}]}},
                    {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                    {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                    {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"todos":[]}}
                ]}
            }).to_string()
        } else if req.contains("method=get") {
            r#"{"success":false,"error":{"code":119}}"#.into()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    }).await;
    let out2 = SyncEngine::new(SynoClient::new(base_sy2, verifier.clone()).unwrap())
        .pull_snapshot(&MemStore::default(), &MemStore::default())
        .await
        .unwrap();
    assert_eq!(out2, PullOutcome::AuthRequired);

    // Also on 1064 conflict NoteApi.get returning 119 -> PushStepOutcome::AuthRequired
    let base_conflict = spawn_mock(|req| {
        if req.contains("method=set") {
            r#"{"success":false,"error":{"code":1064}}"#.into()
        } else if req.contains("method=get") {
            r#"{"success":false,"error":{"code":119}}"#.into()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    }).await;
    let c_store = MemStore::default();
    c_store.save_note(&mk_note("r1", "1"), false).unwrap();
    c_store.enqueue_sync(&SyncQueueItem {
        id: 1, action: SyncActionKind::SetNote, source_id: ObjectId::from("r1"),
        payload_json: "{}".into(), ctime: 1, retry_count: 0, next_retry_at: 0, last_error: None,
    }).unwrap();
    let push_res = SyncEngine::new(SynoClient::new(base_conflict, verifier).unwrap())
        .push_once(&c_store, 10)
        .await
        .unwrap();
    assert_eq!(push_res, PushStepOutcome::AuthRequired);
}

#[tokio::test]
async fn sy9_lazy_api_info_enables_v4_att_text_on_restored_client() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let att_text_calls = Arc::new(AtomicUsize::new(0));
    let atc = att_text_calls.clone();
    let base_sy9 = spawn_mock(move |req| {
        if req.contains("SYNO.API.Info") {
            r#"{"success":true,"data":{"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4}}}"#.into()
        } else if req.contains("SYNO.Entry.Request") {
            serde_json::json!({
                "success": true,
                "data": { "result": [
                    {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"notebooks":[]}},
                    {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"notes":[{"object_id":"n1","parent_id":"nb1","title":"T","ver":"1"}]}},
                    {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                    {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                    {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"todos":[]}}
                ]}
            }).to_string()
        } else if req.contains("method=get_attachment_text") {
            atc.fetch_add(1, Ordering::SeqCst);
            r#"{"success":true,"data":{"status":"ready","text":"indexed pdf text"}}"#.into()
        } else if req.contains("method=get") {
            serde_json::json!({
                "success": true,
                "data": {
                    "object_id":"n1","parent_id":"nb1","title":"T","content":"<p>hi</p>","ver":"1",
                    "attachment":{"f1":{"name":"doc.pdf","size":4,"type":"application/pdf"}}
                }
            }).to_string()
        } else if req.contains("method=download") {
            "PDF!".into()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    }).await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let restored_client = SynoClient::new(base_sy9, verifier).unwrap();
    let store9 = MemStore::default();
    SyncEngine::new(restored_client).pull_snapshot(&store9, &store9).await.unwrap();
    assert_eq!(att_text_calls.load(Ordering::SeqCst), 1, "expected lazy API info to enable v4 get_attachment_text");
}

#[tokio::test]
async fn sy10_owner_shared_acl_not_marked_individual_joined() {
    use ds_sync::auth::{AuthService, LoginRequest};

    let base_sy10 = spawn_mock(move |req| {
        if req.contains("SYNO.API.Info") {
            r#"{"success":true,"data":{"SYNO.API.Auth":{"path":"entry.cgi","minVersion":1,"maxVersion":7},"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4}}}"#.into()
        } else if req.contains("SYNO.API.Encryption") {
            let priv_k = rsa::RsaPrivateKey::new(&mut rand::rngs::OsRng, 512).unwrap();
            let mod_hex = hex::encode(rsa::traits::PublicKeyParts::n(&priv_k).to_bytes_be());
            serde_json::json!({
                "success": true,
                "data": {"cipherkey":"__c","public_key":mod_hex,"ciphertoken":"__t","server_time":1_700_000_000i64}
            }).to_string()
        } else if req.contains("SYNO.API.Auth") {
            r#"{"success":true,"data":{"sid":"sid1"}}"#.into()
        } else if req.contains("SYNO.Entry.Request") {
            serde_json::json!({
                "success": true,
                "data": { "result": [
                    {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"notebooks":[]}},
                    {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"notes":[{
                        "object_id":"n_owned_shared","parent_id":"nb1","title":"SharedByAlice","ver":"1",
                        "acl":{"enabled":true,"dsm_user":{"bob":{"perm":"rw","inherit":false}}}
                    }]}},
                    {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                    {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                    {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"todos":[]}}
                ]}
            }).to_string()
        } else if req.contains("method=get") {
            serde_json::json!({
                "success": true,
                "data": {
                    "object_id":"n_owned_shared","parent_id":"nb1","title":"SharedByAlice","content":"<p>hi</p>","ver":"1",
                    "acl":{"enabled":true,"dsm_user":{"bob":{"perm":"rw","inherit":false}}}
                }
            }).to_string()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    }).await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let authed_client = SynoClient::new(base_sy10, verifier).unwrap();
    AuthService.login(&authed_client, &LoginRequest {
        account: "alice".into(), password: "pw".into(), otp_code: None, trust_device: false, device_id: None,
    }).await.unwrap();
    let store10 = MemStore::default();
    SyncEngine::new(authed_client).pull_snapshot(&store10, &store10).await.unwrap();
    let pulled = store10.get_note(&ObjectId::from("n_owned_shared")).unwrap();
    assert!(pulled.individual_shared);
    assert!(!pulled.individual_joined, "owner's own shared note must not be marked individual_joined");
}

#[tokio::test]
async fn sy7_duplicate_both_remints_attachment_ids_without_stealing_server_note() {
    let base = spawn_mock(|_| r#"{"success":true,"data":{}}"#.into()).await;
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let store = MemStore::default();

    let mut local_note = mk_note("remote_1", "1");
    local_note.attachments.insert(
        "att_remote_1".into(),
        Attachment {
            file_id: ObjectId::from("att_remote_1"),
            remote_file_id: Some(ObjectId::from("att_remote_1")),
            parent_id: ObjectId::from("remote_1"),
            md5: "abc".into(),
            path: "blobs/attachments/att_remote_1.bin".into(),
            filename: "pic.png".into(),
            size: 3,
            width: 1,
            height: 1,
            mime_type: "image/png".into(),
            ctime: 1,
            ref_id: Some("r1".into()),
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: false,
            extra: None,
        },
    );
    let server_note = local_note.clone();
    store.save_note(&local_note, false).unwrap();

    resolve_note_conflict(&client, &store, &local_note, &server_note, ConflictResolution::DuplicateBoth)
        .await
        .unwrap();

    let notes_map = store.notes.lock().unwrap();
    let dup = notes_map
        .values()
        .find(|n| n.object_id.as_str() != "remote_1")
        .expect("conflict copy created");
    assert_eq!(dup.attachments.len(), 1);
    let dup_att = dup.attachments.values().next().unwrap();
    assert_ne!(dup_att.file_id.as_str(), "att_remote_1");
    assert_eq!(dup_att.parent_id, dup.object_id);
    assert_eq!(dup_att.remote_file_id, None);
}

#[tokio::test]
async fn sy8_missing_blob_prevents_silent_create_drop_and_dangling_set_meta() {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let sc = seen.clone();
    let base = spawn_mock(move |req| {
        sc.lock().unwrap().push(req.to_owned());
        r#"{"success":true,"data":{"object_id":"r_new","ver":"2"}}"#.into()
    })
    .await;
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let engine = SyncEngine::new(client.clone());

    // CreateNoteWithFile with missing attachment blob must NOT mark item pushed/complete.
    let store = MemStore::default();
    let mut local_note = mk_note("note_local_missing", "");
    local_note.remote_object_id = None;
    local_note.attachments.insert(
        "att_local_1".into(),
        Attachment {
            file_id: ObjectId::from("att_local_1"),
            remote_file_id: None,
            parent_id: local_note.object_id.clone(),
            md5: String::new(),
            path: String::new(),
            filename: "missing.bin".into(),
            size: 10,
            width: 0,
            height: 0,
            mime_type: "application/octet-stream".into(),
            ctime: 1,
            ref_id: None,
            pdf_ref: None,
            url: None,
            progress: 0,
            encrypt: false,
            extra: None,
        },
    );
    store.save_note(&local_note, false).unwrap();
    store
        .enqueue_sync(&SyncQueueItem {
            id: 1,
            action: SyncActionKind::CreateNoteWithFile,
            source_id: ObjectId::from("note_local_missing"),
            payload_json: "{}".into(),
            ctime: 1,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();
    let res = engine.push_once_with_blobs(&store, &store, 10).await.unwrap();
    assert!(
        matches!(res, PushStepOutcome::RetryScheduled { .. }),
        "expected RetryScheduled when CreateNoteWithFile blob is missing, got {res:?}"
    );
    assert!(store.peek_sync_head(i64::MAX).unwrap().is_some());

    // NoteApi::set_with_attachment_ops with empty files must not emit dangling action=create.
    let mut synced_note = mk_note("r_synced", "1");
    synced_note.attachments.insert(
        "att_local_2".into(),
        local_note.attachments["att_local_1"].clone(),
    );
    ds_sync::endpoints::NoteApi
        .set_with_attachment_ops(&client, &synced_note, true, vec![], &[])
        .await
        .unwrap();
    let req_body = seen.lock().unwrap().last().cloned().unwrap_or_default();
    assert!(
        !req_body.contains("attachment="),
        "must not emit dangling attachment create metadata without multipart files: {req_body}"
    );
}

#[tokio::test]
async fn sy7_resolve_conflict_with_blobs_handles_keep_mine_uploads_and_duplicate_both_blobs() {
    use ds_sync::conflict::resolve_note_conflict_with_blobs;

    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let sc = seen.clone();
    let base = spawn_mock(move |req| {
        sc.lock().unwrap().push(req.to_owned());
        r#"{"success":true,"data":[{"object_id":"r_1","ver":"10","attachment":{"rf_new":{"md5":"m_new","name":"added.png","size":3}}}]}"#.into()
    })
    .await;
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();

    // KeepMine with BlobStore uploads unlinked attachment and passes deleted_attachments.
    let store = MemStore::default();
    let mut local_note = mk_note("r_1", "1");
    local_note.attachments.insert(
        "att_local_new".into(),
        Attachment {
            file_id: ObjectId::from("att_local_new"),
            remote_file_id: None,
            parent_id: ObjectId::from("r_1"),
            md5: String::new(),
            path: "blobs/attachments/att_local_new.bin".into(),
            filename: "added.png".into(),
            size: 3,
            width: 1,
            height: 1,
            mime_type: "image/png".into(),
            ctime: 1,
            ref_id: Some("ref_new".into()),
            pdf_ref: None,
            url: None,
            progress: 0,
            encrypt: false,
            extra: None,
        },
    );
    store.put_attachment(&ObjectId::from("att_local_new"), b"ABC").unwrap();
    store.save_note(&local_note, false).unwrap();
    store
        .enqueue_sync(&SyncQueueItem {
            id: 42,
            action: SyncActionKind::SetNoteWithFile,
            source_id: ObjectId::from("r_1"),
            payload_json: r#"{"deleted_attachments":["rf_old"]}"#.into(),
            ctime: 1,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();

    let server_note = mk_note("r_1", "9");
    let resolved = resolve_note_conflict_with_blobs(
        &client,
        &store,
        Some(&store),
        &local_note,
        &server_note,
        ConflictResolution::KeepMine,
    )
    .await
    .unwrap();
    assert_eq!(resolved.ver, "10");
    assert!(store.peek_sync_head(i64::MAX).unwrap().is_none());
    let mp = seen.lock().unwrap().first().cloned().unwrap_or_default();
    assert!(mp.contains("multipart/form-data"));
    assert!(mp.contains("added.png") && mp.contains("rf_old") && mp.contains("delete"));

    // DuplicateBoth with BlobStore copies attachment bytes to the newly minted file_id.
    let store_dup = MemStore::default();
    let mut local_dup = mk_note("r_2", "1");
    local_dup.attachments.insert(
        "rf_orig".into(),
        Attachment {
            file_id: ObjectId::from("rf_orig"),
            remote_file_id: Some(ObjectId::from("rf_orig")),
            parent_id: ObjectId::from("r_2"),
            md5: "m0".into(),
            path: "blobs/attachments/rf_orig.bin".into(),
            filename: "orig.bin".into(),
            size: 4,
            width: 0,
            height: 0,
            mime_type: "application/octet-stream".into(),
            ctime: 1,
            ref_id: None,
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: false,
            extra: None,
        },
    );
    store_dup.put_attachment(&ObjectId::from("rf_orig"), b"ORIG").unwrap();
    store_dup.save_note(&local_dup, false).unwrap();

    resolve_note_conflict_with_blobs(
        &client,
        &store_dup,
        Some(&store_dup),
        &local_dup,
        &mk_note("r_2", "9"),
        ConflictResolution::DuplicateBoth,
    )
    .await
    .unwrap();

    let dup_note = store_dup
        .notes
        .lock()
        .unwrap()
        .values()
        .find(|n| n.object_id.as_str() != "r_2")
        .unwrap()
        .clone();
    let dup_att = dup_note.attachments.values().next().unwrap();
    assert_eq!(store_dup.get_attachment(&dup_att.file_id).unwrap(), b"ORIG");
}

#[tokio::test]
async fn wave2_concurrent_pull_single_query_meta_deterministic_order_and_bounded_caps() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct CountingStore<'a> {
        inner: MemStore,
        borrow_tag: &'a str,
        sync_meta_calls: AtomicUsize,
        get_note_calls: AtomicUsize,
        list_notes_calls: AtomicUsize,
        applied_note_order: Mutex<Vec<String>>,
        put_attachment_order: Mutex<Vec<String>>,
    }

    impl<'a> CountingStore<'a> {
        fn new(borrow_tag: &'a str) -> Self {
            Self {
                inner: MemStore::default(),
                borrow_tag,
                sync_meta_calls: AtomicUsize::new(0),
                get_note_calls: AtomicUsize::new(0),
                list_notes_calls: AtomicUsize::new(0),
                applied_note_order: Mutex::new(Vec::new()),
                put_attachment_order: Mutex::new(Vec::new()),
            }
        }
    }

    impl NoteStore for CountingStore<'_> {
        fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
            self.inner.list_notebooks()
        }
        fn list_notes(
            &self,
            nb: Option<&ObjectId>,
            recycle: bool,
            sort_by: NoteSortBy,
            dir: SortDirection,
        ) -> Result<Vec<NoteSummary>, StorageError> {
            self.list_notes_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.list_notes(nb, recycle, sort_by, dir)
        }
        fn get_note(&self, note_id: &ObjectId) -> Result<Note, StorageError> {
            self.get_note_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.get_note(note_id)
        }
        fn save_note(&self, note: &Note, enqueue: bool) -> Result<(), StorageError> {
            self.inner.save_note(note, enqueue)
        }
        fn delete_note(&self, id: &ObjectId, perm: bool, enq: bool) -> Result<(), StorageError> {
            self.inner.delete_note(id, perm, enq)
        }
        fn restore_note(&self, id: &ObjectId, enq: bool) -> Result<(), StorageError> {
            self.inner.restore_note(id, enq)
        }
        fn search_notes(&self, q: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError> {
            self.inner.search_notes(q)
        }
        fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
            self.inner.list_tags()
        }
        fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
            self.inner.list_shortcuts()
        }
        fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
            self.inner.list_smart_notebooks()
        }
        fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
            self.inner.list_todos()
        }
        fn save_todo(&self, t: &Todo, enq: bool) -> Result<(), StorageError> {
            self.inner.save_todo(t, enq)
        }
        fn save_attachment(&self, att: &Attachment) -> Result<(), StorageError> {
            self.inner.save_attachment(att)
        }
        fn peek_sync_head(&self, now: i64) -> Result<Option<SyncQueueItem>, StorageError> {
            self.inner.peek_sync_head(now)
        }
        fn enqueue_sync(&self, item: &SyncQueueItem) -> Result<i64, StorageError> {
            self.inner.enqueue_sync(item)
        }
        fn mark_sync_retry(&self, qid: i64, next: i64, msg: &str) -> Result<(), StorageError> {
            self.inner.mark_sync_retry(qid, next, msg)
        }
        fn complete_sync_item(&self, qid: i64) -> Result<(), StorageError> {
            self.inner.complete_sync_item(qid)
        }
        fn remap_local_id(&self, local: &ObjectId, remote: &ObjectId) -> Result<usize, StorageError> {
            self.inner.remap_local_id(local, remote)
        }
        fn apply_pull_snapshot_batch(
            &self,
            notebooks: &[Notebook],
            notes: &[Note],
            tags: &[Tag],
            shortcuts: &[Shortcut],
            smarts: &[SmartNotebook],
            todos: &[Todo],
            pruned_ids: &[ObjectId],
        ) -> Result<(), StorageError> {
            *self.applied_note_order.lock().unwrap() =
                notes.iter().map(|n| n.object_id.as_str().to_owned()).collect();
            self.inner.apply_pull_snapshot_batch(
                notebooks, notes, tags, shortcuts, smarts, todos, pruned_ids,
            )
        }
        fn list_note_sync_meta(&self) -> Result<HashMap<ObjectId, (String, Option<String>)>, StorageError> {
            self.sync_meta_calls.fetch_add(1, Ordering::SeqCst);
            let notes = self.inner.notes.lock().unwrap();
            Ok(notes
                .values()
                .map(|n| (n.object_id.clone(), (n.ver.clone(), n.thumb.clone())))
                .collect())
        }
        fn load_settings(&self) -> Result<UserSetting, StorageError> {
            self.inner.load_settings()
        }
        fn save_settings(&self, s: &UserSetting) -> Result<(), StorageError> {
            self.inner.save_settings(s)
        }
    }

    impl BlobStore for CountingStore<'_> {
        fn put_note_content(&self, id: &ObjectId, h: &[u8]) -> Result<String, StorageError> {
            self.inner.put_note_content(id, h)
        }
        fn get_note_content(&self, id: &ObjectId) -> Result<Vec<u8>, StorageError> {
            self.inner.get_note_content(id)
        }
        fn delete_note_blobs(&self, id: &ObjectId) -> Result<(), StorageError> {
            self.inner.delete_note_blobs(id)
        }
        fn put_attachment(&self, f: &ObjectId, b: &[u8]) -> Result<String, StorageError> {
            assert!(!self.borrow_tag.is_empty());
            self.put_attachment_order
                .lock()
                .unwrap()
                .push(f.as_str().to_owned());
            self.inner.put_attachment(f, b)
        }
        fn get_attachment(&self, f: &ObjectId) -> Result<Vec<u8>, StorageError> {
            self.inner.get_attachment(f)
        }
        fn put_thumb(&self, id: &ObjectId, p: &[u8]) -> Result<String, StorageError> {
            self.inner.put_thumb(id, p)
        }
        fn get_thumb(&self, id: &ObjectId) -> Result<Vec<u8>, StorageError> {
            self.inner.get_thumb(id)
        }
    }

    let in_flight_gets = Arc::new(AtomicUsize::new(0));
    let max_in_flight_gets = Arc::new(AtomicUsize::new(0));
    let in_flight_n1_downloads = Arc::new(AtomicUsize::new(0));
    let max_in_flight_n1_downloads = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let gets_cur = in_flight_gets.clone();
    let gets_max = max_in_flight_gets.clone();
    let dl_cur = in_flight_n1_downloads.clone();
    let dl_max = max_in_flight_n1_downloads.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let gets_cur = gets_cur.clone();
            let gets_max = gets_max.clone();
            let dl_cur = dl_cur.clone();
            let dl_max = dl_max.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 4096];
                let mut content_len: Option<usize> = None;
                let mut header_end: Option<usize> = None;
                loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let Some(hend) = header_end
                        && buf.len() >= hend + content_len.unwrap_or(0)
                    {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let body = if req.contains("SYNO.API.Info") {
                    r#"{"success":true,"data":{"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4},"SYNO.NoteStation.Todo":{"path":"entry.cgi","minVersion":1,"maxVersion":2}}}"#.into()
                } else if req.contains("SYNO.Entry.Request") {
                    serde_json::json!({
                        "success": true,
                        "data": { "result": [
                            {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":2,"notebooks":[{"object_id":"nb1","title":"NB1"}]}},
                            {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":11,"notes":[
                                {"object_id":"n_keep","parent_id":"nb1","title":"Keep","ver":"1","thumb":"th_same"},
                                {"object_id":"n_01","parent_id":"nb1","title":"N1","ver":"1"},
                                {"object_id":"n_02","parent_id":"nb1","title":"N2","ver":"1"},
                                {"object_id":"n_03","parent_id":"nb1","title":"N3","ver":"1"},
                                {"object_id":"n_04","parent_id":"nb1","title":"N4","ver":"1"},
                                {"object_id":"n_05","parent_id":"nb1","title":"N5","ver":"1"}
                            ]}},
                            {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                            {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                            {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":2,"todos":[{"object_id":"td_1","title":"T1","items":[]}]}}
                        ]}
                    }).to_string()
                } else if req.contains("SYNO.NoteStation.Notebook") && req.contains("method=list") {
                    r#"{"success":true,"data":{"total":2,"notebooks":[{"object_id":"nb2","title":"NB2"}]}}"#.into()
                } else if req.contains("SYNO.NoteStation.Todo") && req.contains("method=list") {
                    r#"{"success":true,"data":{"total":2,"todos":[{"object_id":"td_2","title":"T2","items":[]}]}}"#.into()
                } else if req.contains("SYNO.NoteStation.Note") && req.contains("method=list") {
                    serde_json::json!({
                        "success": true,
                        "data": { "total": 11, "notes": [
                            {"object_id":"n_06","parent_id":"nb1","title":"N6","ver":"1"},
                            {"object_id":"n_07","parent_id":"nb1","title":"N7","ver":"1"},
                            {"object_id":"n_08","parent_id":"nb1","title":"N8","ver":"1"},
                            {"object_id":"n_update","parent_id":"nb1","title":"Upd","ver":"2"},
                            {"object_id":"n_thumb_change","parent_id":"nb1","title":"ThumbChg","ver":"1","thumb":"th_new"}
                        ]}
                    }).to_string()
                } else if req.contains("method=get_attachment_text") {
                    r#"{"success":true,"data":{"status":"ready","text":"extracted"}}"#.into()
                } else if req.contains("method=get") {
                    let cur = gets_cur.fetch_add(1, Ordering::SeqCst) + 1;
                    gets_max.fetch_max(cur, Ordering::SeqCst);
                    let id = [
                        "n_thumb_change",
                        "n_update",
                        "n_01",
                        "n_02",
                        "n_03",
                        "n_04",
                        "n_05",
                        "n_06",
                        "n_07",
                        "n_08",
                    ]
                    .into_iter()
                    .find(|i| req.contains(i))
                    .unwrap_or("n_01");
                    // Reverse delay so earlier notes finish slower than later notes.
                    let delay_ms = if id == "n_01" { 25 } else { 2 };
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    gets_cur.fetch_sub(1, Ordering::SeqCst);
                    if id == "n_01" {
                        serde_json::json!({
                            "success": true,
                            "data": {
                                "object_id": "n_01", "parent_id": "nb1", "title": "N1", "content": "<p>N1</p>", "ver": "1",
                                "thumb": "th_n1",
                                "attachment": {
                                    "f_a": {"file_id":"f_a","name":"a.txt","size":3,"type":"text/plain"},
                                    "f_b": {"file_id":"f_b","name":"b.txt","size":3,"type":"text/plain"},
                                    "f_c": {"file_id":"f_c","name":"c.txt","size":3,"type":"text/plain"},
                                    "f_d": {"file_id":"f_d","name":"d.txt","size":3,"type":"text/plain"},
                                    "f_e": {"file_id":"f_e","name":"e.txt","size":3,"type":"text/plain"},
                                    "f_f": {"file_id":"f_f","name":"f.txt","size":3,"type":"text/plain"}
                                }
                            }
                        }).to_string()
                    } else {
                        let ver = if id == "n_update" { "2" } else { "1" };
                        serde_json::json!({
                            "success": true,
                            "data": {
                                "object_id": id, "parent_id": "nb1", "title": id, "content": "<p>ok</p>", "ver": ver,
                                "attachment": {
                                    format!("att_{id}"): {"file_id": format!("att_{id}"), "name": "x.bin", "size": 3, "type": "application/octet-stream"}
                                }
                            }
                        }).to_string()
                    }
                } else if req.contains("method=download") {
                    let is_n1 = req.contains("object_id=n_01");
                    if is_n1 {
                        let cur = dl_cur.fetch_add(1, Ordering::SeqCst) + 1;
                        dl_max.fetch_max(cur, Ordering::SeqCst);
                    }
                    tokio::time::sleep(Duration::from_millis(8)).await;
                    if is_n1 {
                        dl_cur.fetch_sub(1, Ordering::SeqCst);
                    }
                    if req.contains("file_id=f_a") {
                        "AAA".into()
                    } else if req.contains("file_id=f_f") {
                        "FFF".into()
                    } else {
                        "BIN".into()
                    }
                } else {
                    r#"{"success":true,"data":{}}"#.into()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let tag = String::from("stack-borrowed-non-static");
    let store = CountingStore::new(&tag);
    let mut n_keep = mk_note("n_keep", "1");
    n_keep.thumb = Some("th_same".into());
    store.save_note(&n_keep, false).unwrap();
    store.save_note(&mk_note("n_update", "1"), false).unwrap();
    let mut n_thumb = mk_note("n_thumb_change", "1");
    n_thumb.thumb = Some("th_old".into());
    store.save_note(&n_thumb, false).unwrap();
    store.save_note(&mk_note("stale_active", "1"), false).unwrap();
    let mut stale_recycled = mk_note("stale_recycled", "1");
    stale_recycled.recycle = true;
    store.save_note(&stale_recycled, false).unwrap();
    store.save_note(&mk_note("note_local_1", "0"), false).unwrap();

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(format!("http://{addr}"), verifier).unwrap();
    let engine = SyncEngine::new(client);

    let PullOutcome::Completed(stats) = engine.pull_snapshot(&store, &store).await.unwrap() else {
        panic!("expected PullOutcome::Completed");
    };

    assert_eq!(stats.notebooks_seen, 2);
    assert_eq!(stats.notes_seen, 11);
    assert_eq!(stats.notes_fetched, 10);
    assert_eq!(stats.notes_deleted, 2);
    assert_eq!(store.list_todos().unwrap().len(), 2);

    // Single-query sync diff & pruning: 1 list_note_sync_meta call, 0 per-note get_note or list_notes scans.
    assert_eq!(store.sync_meta_calls.load(Ordering::SeqCst), 1);
    assert_eq!(store.get_note_calls.load(Ordering::SeqCst), 0);
    assert_eq!(store.list_notes_calls.load(Ordering::SeqCst), 0);

    // Bounded concurrency caps respected.
    assert!(max_in_flight_gets.load(Ordering::SeqCst) <= 6);
    assert!(max_in_flight_n1_downloads.load(Ordering::SeqCst) <= 4);

    // Deterministic original note order preserved despite reverse server delays.
    assert_eq!(
        *store.applied_note_order.lock().unwrap(),
        vec![
            "n_01",
            "n_02",
            "n_03",
            "n_04",
            "n_05",
            "n_06",
            "n_07",
            "n_08",
            "n_update",
            "n_thumb_change",
        ]
    );

    // Deterministic attachment write order & extracted text preserved.
    let put_order = store.put_attachment_order.lock().unwrap().clone();
    assert_eq!(
        &put_order[..6],
        &["f_a", "f_b", "f_c", "f_d", "f_e", "f_f"]
    );
    assert_eq!(store.get_attachment(&ObjectId::from("f_a")).unwrap(), b"AAA");
    assert_eq!(store.get_attachment(&ObjectId::from("f_f")).unwrap(), b"FFF");
    let n1 = store.get_note(&ObjectId::from("n_01")).unwrap();
    assert!(n1.attachments["f_a"].extra.as_deref().unwrap().contains("extracted"));

    // Pruned remote notes removed and blobs cleaned; local-only note preserved.
    assert!(store.inner.notes.lock().unwrap().get("stale_active").is_none());
    assert!(store.inner.notes.lock().unwrap().get("stale_recycled").is_none());
    assert!(store.inner.notes.lock().unwrap().get("note_local_1").is_some());
    let mut deleted = store.inner.deleted_blobs.lock().unwrap().clone();
    deleted.sort();
    assert_eq!(deleted, vec!["stale_active", "stale_recycled"]);
}

#[tokio::test]
async fn wave2_concurrent_pull_aborts_immediately_on_attachment_or_pagination_auth_required() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    // 1. AuthRequired (119) on attachment download inside concurrent note fetch aborts pull without mutating store.
    let started_slow = Arc::new(AtomicUsize::new(0));
    let ss = started_slow.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let ss = ss.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if req.contains("SYNO.Entry.Request") {
                    serde_json::json!({
                        "success": true,
                        "data": { "result": [
                            {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"notebooks":[]}},
                            {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"notes":[
                                {"object_id":"n_auth_fail","parent_id":"nb1","title":"Fail","ver":"1"},
                                {"object_id":"n_slow","parent_id":"nb1","title":"Slow","ver":"1"}
                            ]}},
                            {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                            {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                            {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"todos":[]}}
                        ]}
                    }).to_string()
                } else if req.contains("method=get") && req.contains("n_auth_fail") {
                    serde_json::json!({
                        "success": true,
                        "data": {
                            "object_id":"n_auth_fail","parent_id":"nb1","title":"Fail","content":"<p>x</p>","ver":"1",
                            "attachment":{"att_1":{"file_id":"att_1","name":"a.bin","size":4,"type":"application/octet-stream"}}
                        }
                    }).to_string()
                } else if req.contains("method=get") && req.contains("n_slow") {
                    ss.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    r#"{"success":true,"data":{"object_id":"n_slow","parent_id":"nb1","title":"Slow","content":"<p>s</p>","ver":"1"}}"#.into()
                } else if req.contains("method=download") {
                    r#"{"success":false,"error":{"code":119}}"#.into()
                } else {
                    r#"{"success":true,"data":{}}"#.into()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(format!("http://{addr}"), verifier.clone()).unwrap());
    let store = MemStore::default();
    store.save_note(&mk_note("keep_local", "1"), false).unwrap();

    let started = std::time::Instant::now();
    let res = engine.pull_snapshot(&store, &store).await.unwrap();
    assert_eq!(res, PullOutcome::AuthRequired);
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "AuthRequired must abort in-flight concurrent fetches promptly"
    );
    assert!(store.get_note(&ObjectId::from("keep_local")).is_ok());
    assert!(store.deleted_blobs.lock().unwrap().is_empty());

    // 2. AuthRequired (105) during concurrent fetch_remaining_pages returns PullOutcome::AuthRequired.
    let page_base = spawn_mock(|req| {
        if req.contains("SYNO.Entry.Request") {
            serde_json::json!({
                "success": true,
                "data": { "result": [
                    {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":2,"notebooks":[{"object_id":"nb1","title":"NB1"}]}},
                    {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":1,"notes":[{"object_id":"n1","parent_id":"nb1","title":"N1","ver":"1"}]}},
                    {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                    {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                    {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":2,"todos":[{"object_id":"td1","title":"TD1","items":[]}]}}
                ]}
            }).to_string()
        } else if req.contains("SYNO.NoteStation.Todo") && req.contains("method=list") {
            r#"{"success":false,"error":{"code":105}}"#.into()
        } else {
            r#"{"success":true,"data":{"total":2,"notebooks":[{"object_id":"nb2","title":"NB2"}]}}"#.into()
        }
    })
    .await;
    let page_res = SyncEngine::new(SynoClient::new(page_base, verifier).unwrap())
        .pull_snapshot(&MemStore::default(), &MemStore::default())
        .await
        .unwrap();
    assert_eq!(page_res, PullOutcome::AuthRequired);
}
