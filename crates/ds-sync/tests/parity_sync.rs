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
        Ok(self
            .queue
            .lock()
            .unwrap()
            .iter()
            .find(|i| i.next_retry_at <= now)
            .cloned())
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
    fn sync_queue_len(&self) -> Result<usize, StorageError> {
        Ok(self.queue.lock().unwrap().len())
    }
    fn load_settings(&self) -> Result<UserSetting, StorageError> {
        Ok(UserSetting::default())
    }
    fn save_settings(&self, _s: &UserSetting) -> Result<(), StorageError> {
        Ok(())
    }
}

impl BlobStore for MemStore {
    fn put_note_content(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_note_content(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Ok(vec![])
    }
    fn delete_note_blobs(&self, id: &ObjectId) -> Result<(), StorageError> {
        self.deleted_blobs
            .lock()
            .unwrap()
            .push(id.as_str().to_owned());
        Ok(())
    }
    fn put_attachment(&self, f: &ObjectId, b: &[u8]) -> Result<String, StorageError> {
        self.attachments
            .lock()
            .unwrap()
            .insert(f.as_str().to_owned(), b.to_vec());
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
    fn put_thumb(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_thumb(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Ok(vec![])
    }
}

async fn spawn_mock(handler: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    spawn_lossy_mock(move |req| Some(handler(req))).await
}

/// Handler answer that makes the mock server respond with HTTP 500.
const HTTP_500: &str = "<http-500>";

/// Mock server that closes the connection without an answer when `handler` returns `None`.
async fn spawn_lossy_mock(
    handler: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
) -> String {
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
                let Some(body) = h(&req) else {
                    return;
                };
                if body == HTTP_500 {
                    let _ = sock
                        .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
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
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: Some("https://example.com".into()),
        latitude: Some(30.2),
        longitude: Some(120.1),
        location: Some("Hangzhou".into()),
        owner: OwnerInfo::default(),
        commit_msg: Some(r#"{"device":"rs"}"#.into()),
        acl: None,
        perm: PermissionLevel::Rw,
        ver: ver.into(),
        mtime: 100,
        ctime: 100,
        recycle: false,
        encrypt: false,
        token: Some("tok1".into()),
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec![],
        attachments: BTreeMap::new(),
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
    store
        .save_note(&mk_note("stale_remote", "1"), false)
        .unwrap();

    let res = engine.pull_snapshot(&store, &store).await.unwrap();
    assert!(
        matches!(res, PullOutcome::Completed(ref s) if s.notebooks_seen == 1 && s.notes_fetched == 1 && s.notes_deleted == 1)
    );
    assert_eq!(store.list_notebooks().unwrap().len(), 1);
    assert_eq!(store.list_tags().unwrap().len(), 1);
    assert_eq!(store.list_shortcuts().unwrap().len(), 1);
    assert_eq!(store.list_smart_notebooks().unwrap().len(), 1);
    assert_eq!(store.list_todos().unwrap().len(), 1);
    assert_eq!(
        store.get_attachment(&ObjectId::from("f_1")).unwrap(),
        b"DATA"
    );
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
            file_id: ObjectId::from("f_local"),
            remote_file_id: None,
            parent_id: local_note.object_id.clone(),
            md5: String::new(),
            path: String::new(),
            filename: "pic.png".into(),
            size: 3,
            width: 1,
            height: 1,
            mime_type: "image/png".into(),
            ctime: 1,
            ref_id: Some("r1".into()),
            pdf_ref: None,
            url: None,
            progress: 0,
            encrypt: false,
            extra: None,
        },
    );
    store
        .put_attachment(&ObjectId::from("f_local"), b"PNG")
        .unwrap();
    store.save_note(&local_note, false).unwrap();
    store
        .enqueue_sync(&SyncQueueItem {
            id: 1,
            action: SyncActionKind::CreateNoteWithFile,
            source_id: ObjectId::from("note_local_1"),
            payload_json: "{}".into(),
            ctime: 1,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();
    store
        .enqueue_sync(&SyncQueueItem {
            id: 2,
            action: SyncActionKind::SetPresentationSetting,
            source_id: ObjectId::from("settings"),
            payload_json: r#"{"theme":"dark"}"#.into(),
            ctime: 2,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();

    let p1 = engine
        .push_once_with_blobs(&store, &store, 10)
        .await
        .unwrap();
    assert!(
        matches!(p1, PushStepOutcome::Pushed { remapped_id: Some((_, ref r)), .. } if r.as_str() == "remote_new")
    );
    let updated = store.get_note(&ObjectId::from("remote_new")).unwrap();
    assert_eq!(updated.ver, "2");
    assert_eq!(
        updated.attachments["f_local"]
            .remote_file_id
            .as_ref()
            .map(|o| o.as_str()),
        Some("rf_9")
    );
    assert_eq!(updated.attachments["f_local"].md5, "deadbeef");

    let p2 = engine
        .push_once_with_blobs(&store, &store, 10)
        .await
        .unwrap();
    assert!(matches!(
        p2,
        PushStepOutcome::Pushed {
            action: SyncActionKind::SetPresentationSetting,
            ..
        }
    ));

    // PR-09 conflict resolution consumes conflicted queue item and transmits full metadata.
    store
        .enqueue_sync(&SyncQueueItem {
            id: 3,
            action: SyncActionKind::SetNote,
            source_id: ObjectId::from("remote_new"),
            payload_json: "{}".into(),
            ctime: 3,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();
    let server_note = mk_note("remote_new", "9");
    let resolved = resolve_note_conflict(
        &client,
        &store,
        &updated,
        &server_note,
        ConflictResolution::KeepMine,
    )
    .await
    .unwrap();
    assert_eq!(resolved.ver, "3");
    assert!(store.peek_sync_head(i64::MAX).unwrap().is_none());

    let log = seen.lock().unwrap();
    assert!(log.iter().any(|r| r.contains("multipart/form-data")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Setting")));
    assert!(
        log.iter().any(|r| r.contains("source_url")
            && r.contains("location")
            && r.contains("commit_msg"))
    );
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
    store6
        .put_attachment(&ObjectId::from("att_enc"), b"\x89PNG\r\n\x1a\n")
        .unwrap();
    let out6 = SyncEngine::new(SynoClient::new(base_sy6, verifier).unwrap())
        .pull_snapshot(&store6, &store6)
        .await
        .unwrap();
    assert!(matches!(out6, PullOutcome::Completed(_)));
    assert_eq!(
        store6
            .get_note(&ObjectId::from("enc_1"))
            .unwrap()
            .attachments["att_enc"]
            .path,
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
    })
    .await;
    let c_store = MemStore::default();
    c_store.save_note(&mk_note("r1", "1"), false).unwrap();
    c_store
        .enqueue_sync(&SyncQueueItem {
            id: 1,
            action: SyncActionKind::SetNote,
            source_id: ObjectId::from("r1"),
            payload_json: "{}".into(),
            ctime: 1,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();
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
    SyncEngine::new(restored_client)
        .pull_snapshot(&store9, &store9)
        .await
        .unwrap();
    assert_eq!(
        att_text_calls.load(Ordering::SeqCst),
        1,
        "expected lazy API info to enable v4 get_attachment_text"
    );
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
    AuthService
        .login(
            &authed_client,
            &LoginRequest {
                account: "alice".into(),
                password: "pw".into(),
                otp_code: None,
                trust_device: false,
                device_id: None,
            },
        )
        .await
        .unwrap();
    let store10 = MemStore::default();
    SyncEngine::new(authed_client)
        .pull_snapshot(&store10, &store10)
        .await
        .unwrap();
    let pulled = store10.get_note(&ObjectId::from("n_owned_shared")).unwrap();
    assert!(pulled.individual_shared);
    assert!(
        !pulled.individual_joined,
        "owner's own shared note must not be marked individual_joined"
    );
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

    resolve_note_conflict(
        &client,
        &store,
        &local_note,
        &server_note,
        ConflictResolution::DuplicateBoth,
    )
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
    let res = engine
        .push_once_with_blobs(&store, &store, 10)
        .await
        .unwrap();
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
    store
        .put_attachment(&ObjectId::from("att_local_new"), b"ABC")
        .unwrap();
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
    store_dup
        .put_attachment(&ObjectId::from("rf_orig"), b"ORIG")
        .unwrap();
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
        fn remap_local_id(
            &self,
            local: &ObjectId,
            remote: &ObjectId,
        ) -> Result<usize, StorageError> {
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
            *self.applied_note_order.lock().unwrap() = notes
                .iter()
                .map(|n| n.object_id.as_str().to_owned())
                .collect();
            self.inner.apply_pull_snapshot_batch(
                notebooks, notes, tags, shortcuts, smarts, todos, pruned_ids,
            )
        }
        fn list_note_sync_meta(
            &self,
        ) -> Result<HashMap<ObjectId, (String, Option<String>)>, StorageError> {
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
    store
        .save_note(&mk_note("stale_active", "1"), false)
        .unwrap();
    let mut stale_recycled = mk_note("stale_recycled", "1");
    stale_recycled.recycle = true;
    store.save_note(&stale_recycled, false).unwrap();
    store
        .save_note(&mk_note("note_local_1", "0"), false)
        .unwrap();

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
    assert_eq!(&put_order[..6], &["f_a", "f_b", "f_c", "f_d", "f_e", "f_f"]);
    assert_eq!(
        store.get_attachment(&ObjectId::from("f_a")).unwrap(),
        b"AAA"
    );
    assert_eq!(
        store.get_attachment(&ObjectId::from("f_f")).unwrap(),
        b"FFF"
    );
    let n1 = store.get_note(&ObjectId::from("n_01")).unwrap();
    assert!(
        n1.attachments["f_a"]
            .extra
            .as_deref()
            .unwrap()
            .contains("extracted")
    );

    // Pruned remote notes removed and blobs cleaned; local-only note preserved.
    assert!(
        store
            .inner
            .notes
            .lock()
            .unwrap()
            .get("stale_active")
            .is_none()
    );
    assert!(
        store
            .inner
            .notes
            .lock()
            .unwrap()
            .get("stale_recycled")
            .is_none()
    );
    assert!(
        store
            .inner
            .notes
            .lock()
            .unwrap()
            .get("note_local_1")
            .is_some()
    );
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
    let engine =
        SyncEngine::new(SynoClient::new(format!("http://{addr}"), verifier.clone()).unwrap());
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

#[tokio::test]
async fn parallel_compound_push_creates_and_sets_deduplicated_with_conflict_quarantine() {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let notes_map = Arc::new(std::sync::Mutex::new(
        HashMap::<String, serde_json::Value>::new(),
    ));
    let create_count = Arc::new(AtomicUsize::new(0));
    let set_count = Arc::new(AtomicUsize::new(0));
    let conflict_targets: HashSet<&'static str> = HashSet::from(["1026_BAD1", "1026_BAD2"]);
    let compound_calls = Arc::new(AtomicUsize::new(0));
    let individual_mutations = Arc::new(AtomicUsize::new(0));

    let base = spawn_mock({
        let notes_map = notes_map.clone();
        let create_count = create_count.clone();
        let set_count = set_count.clone();
        let compound_calls = compound_calls.clone();
        let individual_mutations = individual_mutations.clone();
        move |req| {
            if req.contains("SYNO.API.Info") {
                return r#"{"success":true,"data":{"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4},"SYNO.Entry.Request":{"path":"entry.cgi","minVersion":1,"maxVersion":1}}}"#.into();
            }
            let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
            let form: HashMap<String, String> = body
                .split('&')
                .filter_map(|p| p.split_once('='))
                .map(|(k, v)| {
                    let dec = |s: &str| -> String {
                        let bytes = s.as_bytes();
                        let mut out = Vec::with_capacity(bytes.len());
                        let mut i = 0;
                        while i < bytes.len() {
                            if bytes[i] == b'%' && i + 2 < bytes.len() {
                                let h = u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(32);
                                out.push(h);
                                i += 3;
                            } else {
                                out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
                                i += 1;
                            }
                        }
                        String::from_utf8_lossy(&out).into_owned()
                    };
                    let val = dec(v);
                    let unq = serde_json::from_str::<String>(&val).unwrap_or(val);
                    (dec(k), unq)
                })
                .collect();

            if let Some(compound) = form.get("compound") {
                compound_calls.fetch_add(1, Ordering::SeqCst);
                let calls: Vec<serde_json::Value> = serde_json::from_str(compound).unwrap();
                let mut results = Vec::new();
                let mut map = notes_map.lock().unwrap();
                for c in calls {
                    let api = c["api"].as_str().unwrap_or("").to_owned();
                    let ver = c["version"].as_u64().unwrap_or(1);
                    let method = c["method"].as_str().unwrap_or("").to_owned();
                    match (api.as_str(), method.as_str()) {
                        ("SYNO.NoteStation.Notebook", "list") => {
                            results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"total":1,"notebooks":[{"object_id":"nb_1","title":"NB","ver":"1"}]}}));
                        }
                        ("SYNO.NoteStation.Note", "list") if ver < 3 => {
                            let arr: Vec<_> = map.values().cloned().collect();
                            results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"total":arr.len(),"notes":arr}}));
                        }
                        ("SYNO.NoteStation.Note", "list") => {
                            results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"total":0,"notes":[]}}));
                        }
                        ("SYNO.NoteStation.Note", "get") => {
                            let oid = c["object_id"].as_str().unwrap_or("");
                            if let Some(n) = map.get(oid) {
                                results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":n}));
                            } else {
                                results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":false,"error":{"code":1008}}));
                            }
                        }
                        ("SYNO.NoteStation.Note", "create") => {
                            create_count.fetch_add(1, Ordering::SeqCst);
                            let oid = format!("1026_NEW_{}", create_count.load(Ordering::SeqCst));
                            let mut n = c.clone();
                            n["object_id"] = serde_json::json!(oid);
                            n["ver"] = serde_json::json!("1");
                            map.insert(oid.clone(), n);
                            results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"object_id":oid,"ver":"1"}}));
                        }
                        ("SYNO.NoteStation.Note", "set") => {
                            set_count.fetch_add(1, Ordering::SeqCst);
                            let oid = c["object_id"].as_str().unwrap_or("").to_owned();
                            if conflict_targets.contains(oid.as_str()) {
                                results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":false,"error":{"code":1064}}));
                                continue;
                            }
                            let mut n = map.get(&oid).cloned().unwrap_or_else(|| serde_json::json!({"object_id":oid}));
                            for k in ["title", "content", "brief", "parent_id", "mtime", "tag"] {
                                if let Some(v) = c.get(k) {
                                    n[k] = v.clone();
                                }
                            }
                            let next_ver = n.get("ver").and_then(|v| v.as_str()).unwrap_or("1").parse::<u64>().unwrap_or(1) + 1;
                            n["ver"] = serde_json::json!(next_ver.to_string());
                            map.insert(oid.clone(), n);
                            results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"object_id":oid,"ver":next_ver.to_string()}}));
                        }
                        _ => {
                            results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{}}));
                        }
                    }
                }
                return serde_json::json!({"success":true,"data":{"result":results}}).to_string();
            }

            // Individual fallback calls
            if req.contains("method=set") {
                individual_mutations.fetch_add(1, Ordering::SeqCst);
                let oid = form.get("object_id").cloned().unwrap_or_default();
                let mut map = notes_map.lock().unwrap();
                let cur_ver = map.get(&oid).and_then(|n| n.get("ver")).and_then(|v| v.as_str()).unwrap_or("1").to_owned();
                let is_conflict = if conflict_targets.contains(oid.as_str()) && cur_ver == "1" {
                    // Bump map to ver 9 once to represent server-side concurrent edit.
                    if let Some(existing) = map.get_mut(&oid) {
                        existing["ver"] = serde_json::json!("9");
                        existing["content"] = serde_json::json!("<p>conflicting remote body</p>");
                    }
                    true
                } else {
                    false
                };
                if is_conflict && cur_ver == "1" {
                    return r#"{"success":false,"error":{"code":1064}}"#.into();
                }
                let next_v = cur_ver.parse::<u64>().unwrap_or(1) + 1;
                let entry = map.entry(oid.clone()).or_insert_with(|| serde_json::json!({"object_id": oid}));
                entry["ver"] = serde_json::json!(next_v.to_string());
                return serde_json::json!({"success":true,"data":{"object_id":oid,"ver":next_v.to_string()}}).to_string();
            }
            if req.contains("method=get") {
                let oid = form.get("object_id").cloned().unwrap_or_default();
                if oid == "1026_BAD1" || oid == "1026_BAD2" {
                    return serde_json::json!({"success":true,"data":{
                        "object_id": oid, "parent_id": "nb_1", "title": "Server Edit",
                        "content": "<p>conflicting remote body</p>", "ver": "9", "mtime": 999
                    }}).to_string();
                }
                if let Some(n) = notes_map.lock().unwrap().get(&oid) {
                    return serde_json::json!({"success":true,"data":n}).to_string();
                }
            }
            r#"{"success":true,"data":{}}"#.into()
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(ds_storage::FsBlobStore::new(tmp.path()).unwrap());
    let store = ds_storage::SqliteNoteStore::open(tmp.path().join("p.db"))
        .unwrap()
        .with_blob_store(blobs.clone());

    let nb = Notebook {
        object_id: ObjectId::from("nb_1"),
        remote_object_id: Some(ObjectId::from("nb_1")),
        title: "NB".into(),
        owner: OwnerInfo::default(),
        acl: None,
        ver: "1".into(),
        mtime: 1,
        ctime: 1,
        preset: false,
        stack: None,
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    };
    store.save_notebook(&nb, false).unwrap();

    // Seed 30 synced remote notes, 2 of which will hit 1064.
    for i in 0..30 {
        let oid = if i < 2 {
            format!("1026_BAD{}", i + 1)
        } else {
            format!("1026_R{i}")
        };
        let mut n = mk_note(&oid, "1");
        n.remote_object_id = Some(ObjectId::from(oid.as_str()));
        notes_map.lock().unwrap().insert(oid.clone(), serde_json::json!({
            "object_id": oid, "parent_id": "nb_1", "title": n.title, "content": n.content, "ver": "1", "mtime": 100
        }));
        store.save_note(&n, false).unwrap();
        store
            .save_note_sync_base(&ds_types::NoteSyncBase::from_note(&n, 100))
            .unwrap();
    }
    for i in 0..40 {
        let local_id = ObjectId::mint_local(ds_types::LocalPrefix::Note);
        let mut n = mk_note(local_id.as_str(), "");
        n.object_id = local_id.clone();
        n.remote_object_id = None;
        n.title = format!("Offline {i}");
        store.save_note(&n, true).unwrap();
    }
    // Edit 30 remote notes (28 clean, 2 conflicting -> overlap with non-overlapping body so 3-way merges or quarantines).
    for i in 0..30 {
        let oid = if i < 2 {
            format!("1026_BAD{}", i + 1)
        } else {
            format!("1026_R{i}")
        };
        let mut n = store.get_note(&ObjectId::from(oid.as_str())).unwrap();
        n.title = format!("Local Edit {i}");
        store.save_note(&n, true).unwrap();
    }

    let engine = SyncEngine::new(
        SynoClient::new(
            base,
            Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None)),
        )
        .unwrap(),
    );
    let _report = engine
        .sync_cycle(&store, blobs.as_ref(), 1_000, 500)
        .await
        .unwrap();

    // All 40 offline creates must succeed exactly once on server.
    assert_eq!(
        create_count.load(Ordering::SeqCst),
        40,
        "no duplicate CreateNote allowed"
    );
    // Every newly created note must have its local ID remapped to a server ID.
    let remaining_notes: Vec<_> = store
        .list_notes(None, false, NoteSortBy::Mtime, SortDirection::Desc)
        .unwrap();
    assert_eq!(remaining_notes.len(), 70);
    for n in &remaining_notes {
        assert!(
            !n.object_id.is_local(),
            "unsynced local ID remained after push: {}",
            n.object_id
        );
    }
    // Server notes map must hold all 30 original + 40 new = 70 notes.
    assert_eq!(notes_map.lock().unwrap().len(), 70);
    // The 2 conflicting notes either auto-merged (with local title preserved) or quarantined; neither was lost.
    for bad in ["1026_BAD1", "1026_BAD2"] {
        let local = store.get_note(&ObjectId::from(bad)).unwrap();
        assert!(local.title.starts_with("Local Edit") || store.sync_conflict_count().unwrap() > 0);
    }
    assert!(
        compound_calls.load(Ordering::SeqCst) < 20,
        "expected compound batching, got {} compound calls",
        compound_calls.load(Ordering::SeqCst)
    );
    let _ = individual_mutations;
}

#[tokio::test]
async fn parallel_push_falls_back_to_individual_calls_when_compound_not_supported() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let set_ok = Arc::new(AtomicUsize::new(0));
    let sok = set_ok.clone();
    let base = spawn_mock(move |req| {
        if req.contains("SYNO.Entry.Request") {
            if req.contains("Notebook") || req.contains("SYNO%2E") || req.contains("SYNO.NoteStation.Notebook") || req.contains("Notebook%22") {
                return json_pull_envelope_empty();
            }
            // Push compound gateway returns generic success without `data.result` -> triggers fallback.
            return r#"{"success":true,"data":{}}"#.into();
        }
        if req.contains("method=set") {
            sok.fetch_add(1, Ordering::SeqCst);
            return r#"{"success":true,"data":{"ver":"2"}}"#.into();
        }
        if req.contains("method=list") {
            return r#"{"success":true,"data":{"total":0,"notes":[],"notebooks":[],"tags":[],"shortcuts":[],"smarts":[],"todos":[]}}"#.into();
        }
        r#"{"success":true,"data":{}}"#.into()
    })
    .await;

    let store = MemStore::default();
    for i in 0..10 {
        let oid = format!("n_remote_{i}");
        store.save_note(&mk_note(&oid, "1"), false).unwrap();
        let mut edited = mk_note(&oid, "1");
        edited.title = format!("Edit {i}");
        store.save_note(&edited, false).unwrap();
        store
            .enqueue_sync(&SyncQueueItem {
                id: i64::from(i) + 1,
                action: SyncActionKind::SetNote,
                source_id: ObjectId::from(oid.as_str()),
                payload_json:
                    serde_json::json!({"object_id": oid, "title": format!("Edit {i}"), "ver": "1"})
                        .to_string(),
                ctime: 10,
                retry_count: 0,
                next_retry_at: 0,
                last_error: None,
            })
            .unwrap();
    }
    assert_eq!(store.sync_queue_len().unwrap(), 10);

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());
    let report = engine.sync_cycle(&store, &store, 100, 32).await.unwrap();
    assert_eq!(report.pushed_count, 10, "report = {report:?}");
    assert_eq!(
        set_ok.load(Ordering::SeqCst),
        10,
        "each SetNote must be sent individually once compound is unsupported, report = {report:?}"
    );
    assert_eq!(report.remaining_pending, 0);
}

fn json_pull_envelope_empty() -> String {
    r#"{"success":true,"data":{"result":[
        {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":0,"notebooks":[]}},
        {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":0,"notes":[]}},
        {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
        {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
        {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
    ]}}"#.into()
}

#[tokio::test]
async fn create_notebook_applies_stack_via_set_and_setstack_ignores_114() {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_h = seen.clone();
    let base = spawn_mock(move |req| {
        seen_h.lock().unwrap().push(req.to_owned());
        if req.contains("method=create") && req.contains("Notebook") {
            return r#"{"success":true,"data":{"object_id":"1036_RemoteNbStack1","version":"v1"}}"#.into();
        }
        if req.contains("method=set") && req.contains("SYNO.NoteStation.Stack") {
            return r#"{"success":false,"error":{"code":114,"message":{"synodrive":0}}}"#.into();
        }
        r#"{"success":true,"data":{"version":"v2"}}"#.into()
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(ds_storage::FsBlobStore::new(tmp.path()).unwrap());
    let store = ds_storage::SqliteNoteStore::open(tmp.path().join("nb_stack.db"))
        .unwrap()
        .with_blob_store(blobs.clone());

    let local_id = ObjectId::from("nb_local_stack_probe");
    let nb = Notebook {
        object_id: local_id.clone(),
        remote_object_id: None,
        title: "StackedNB".into(),
        owner: OwnerInfo::default(),
        acl: None,
        ver: "1".into(),
        mtime: 1,
        ctime: 1,
        preset: false,
        stack: Some("ProjA".into()),
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    };
    store.save_notebook(&nb, true).unwrap();

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());
    let out1 = engine.push_once_with_blobs(&store, blobs.as_ref(), 100).await.unwrap();
    assert!(matches!(out1, PushStepOutcome::Pushed { .. }), "expected CreateNotebook pushed, got {out1:?}");

    {
        let reqs = seen.lock().unwrap();
        let create_idx = reqs.iter().position(|r| r.contains("method=create") && r.contains("Notebook")).expect("create request");
        let set_idx = reqs.iter().position(|r| r.contains("method=set") && r.contains("Stack") && r.contains("ProjA")).expect("post-create stack set request");
        assert!(set_idx > create_idx, "stack set must follow notebook create");
        assert!(reqs[set_idx].contains("1036_RemoteNbStack1"), "stack set must target remapped remote id: {}", reqs[set_idx]);
    }

    let remapped = store.get_notebook(&ObjectId::from("1036_RemoteNbStack1")).unwrap();
    assert!(remapped.is_some(), "local notebook should be remapped to remote id");
    assert!(store.list_pending_sync().unwrap().is_empty(), "queue empty after CreateNotebook and stack set");

    store
        .enqueue_sync(&SyncQueueItem {
            id: 0,
            action: SyncActionKind::SetStack,
            source_id: ObjectId::from("ProjA#1036"),
            payload_json: serde_json::json!({ "name": "ProjB" }).to_string(),
            ctime: 10,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();
    let out2 = engine.push_once_with_blobs(&store, blobs.as_ref(), 100).await.unwrap();
    assert!(matches!(out2, PushStepOutcome::Pushed { .. }), "SetStack 114 must be treated as non-fatal, got {out2:?}");
    assert!(store.list_pending_sync().unwrap().is_empty(), "SetStack 114 item must complete, not retry");
}

#[tokio::test]
async fn parallel_wave_create_notebook_stack_set_failure_keeps_setnotebook_pending() {
    let base = spawn_mock(|req| {
        if req.contains("api=SYNO.Entry.Request") || req.contains("api=%22SYNO.Entry.Request%22") {
            let calls = compound_calls_from_req(req).unwrap_or_default();
            let results: Vec<serde_json::Value> = calls
                .iter()
                .map(|c| {
                    let api = c.get("api").cloned().unwrap_or(serde_json::json!(""));
                    let method = c.get("method").and_then(|m| m.as_str()).unwrap_or("");
                    let version = c.get("version").cloned().unwrap_or(serde_json::json!(1));
                    if method == "create" {
                        serde_json::json!({
                            "api": api, "version": version, "method": method,
                            "success": true, "data": { "object_id": "1036_RemoteNbWave1", "version": "v1" }
                        })
                    } else {
                        serde_json::json!({
                            "api": api, "version": version, "method": method,
                            "success": true, "data": { "total": 0, "notebooks": [], "notes": [], "tags": [], "shortcuts": [], "smarts": [], "todos": [] }
                        })
                    }
                })
                .collect();
            return serde_json::json!({ "success": true, "data": { "result": results } }).to_string();
        }
        if req.contains("method=set") && req.contains("Notebook") {
            return r#"{"success":false,"error":{"code":1055,"message":"simulated stack attach failure"}}"#.into();
        }
        r#"{"success":true,"data":{"total":0,"notebooks":[],"notes":[],"tags":[],"shortcuts":[],"smarts":[],"todos":[]}}"#.into()
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(ds_storage::FsBlobStore::new(tmp.path()).unwrap());
    let store = ds_storage::SqliteNoteStore::open(tmp.path().join("nb_wave.db"))
        .unwrap()
        .with_blob_store(blobs.clone());

    let local_id = ObjectId::from("nb_local_wave_probe");
    let nb = Notebook {
        object_id: local_id.clone(),
        remote_object_id: None,
        title: "WaveNB".into(),
        owner: OwnerInfo::default(),
        acl: None,
        ver: "1".into(),
        mtime: 1,
        ctime: 1,
        preset: false,
        stack: Some("WaveProj".into()),
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    };
    store.save_notebook(&nb, true).unwrap();
    store
        .enqueue_sync(&SyncQueueItem {
            id: 0,
            action: SyncActionKind::SetTag,
            source_id: ObjectId::from("tagwave@1036"),
            payload_json: serde_json::json!({ "title": "wave-tag" }).to_string(),
            ctime: 11,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());
    let report = engine.sync_cycle(&store, blobs.as_ref(), 100, 32).await.unwrap();
    assert!(report.pushed_count >= 1, "report = {report:?}");

    let remote_id = ObjectId::from("1036_RemoteNbWave1");
    let pending = store.list_pending_sync().unwrap();
    assert!(
        pending.iter().any(|i| i.action == SyncActionKind::SetNotebook && i.source_id == remote_id),
        "parallel wave fallback must leave SetNotebook pending for remapped remote id: {pending:?}"
    );
    let kept = store.get_notebook(&remote_id).unwrap();
    assert!(kept.is_some(), "newly created remote notebook must survive pull prune while SetNotebook pending");
}

fn compound_calls_from_req(req: &str) -> Option<Vec<serde_json::Value>> {
    let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    let (_, raw) = url::form_urlencoded::parse(body.as_bytes()).find(|(k, _)| k == "compound")?;
    serde_json::from_str(&raw).ok()
}

fn open_sqlite_store_with_blobs(tmp: &std::path::Path) -> (ds_storage::SqliteNoteStore, Arc<ds_storage::FsBlobStore>) {
    let blobs = Arc::new(ds_storage::FsBlobStore::new(tmp).unwrap());
    let store = ds_storage::SqliteNoteStore::open(tmp.join("test.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    (store, blobs)
}

#[tokio::test]
async fn pull_compound_prefetched_notes_download_blobs_and_thumbnails() {
    let detail = serde_json::json!({
        "object_id": "1026_att_note", "parent_id": "1026_NB1", "title": "AttNote",
        "content": "<div>Body with image</div>", "ver": "5", "thumb": "t1", "mtime": 10, "ctime": 1,
        "attachment": {"f_att_1": {"md5": "", "name": "pic.png", "size": 4, "type": "image/png", "ctime": 1}}
    });
    let base = spawn_mock(move |req| {
        if let Some(calls) = compound_calls_from_req(req) {
            let results: Vec<serde_json::Value> = calls
                .iter()
                .map(|c| {
                    let api = c["api"].as_str().unwrap_or("");
                    let version = c["version"].as_u64().unwrap_or(1);
                    let method = c["method"].as_str().unwrap_or("");
                    let data = match (api, method) {
                        ("SYNO.NoteStation.Notebook", "list") => serde_json::json!({"total": 1, "notebooks": [{"object_id": "1026_NB1", "title": "NB", "ver": "1"}]}),
                        ("SYNO.NoteStation.Note", "list") => serde_json::json!({"total": 1, "notes": [{"object_id": "1026_att_note", "parent_id": "1026_NB1", "title": "AttNote", "ver": "5"}]}),
                        ("SYNO.NoteStation.Note", "get") => detail.clone(),
                        ("SYNO.NoteStation.Tag", _) => serde_json::json!({"tags": []}),
                        ("SYNO.NoteStation.Shortcut", _) => serde_json::json!({"shortcuts": []}),
                        ("SYNO.NoteStation.Todo", _) => serde_json::json!({"todos": []}),
                        ("SYNO.NoteStation.Smart", _) => serde_json::json!({"smarts": []}),
                        _ => serde_json::json!({}),
                    };
                    serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": data})
                })
                .collect();
            return serde_json::json!({"success": true, "data": {"result": results}}).to_string();
        }
        if req.contains("method=download") {
            return "DATA".into();
        }
        if req.contains("method=get") {
            return serde_json::json!({"success": true, "data": detail}).to_string();
        }
        r#"{"success":true,"data":{}}"#.into()
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());

    let res = engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap();
    assert!(matches!(res, PullOutcome::Completed(ref s) if s.notes_fetched == 1), "pull = {res:?}");
    assert_eq!(blobs.get_attachment(&ObjectId::from("f_att_1")).unwrap(), b"DATA");
    assert_eq!(blobs.get_thumb(&ObjectId::from("1026_att_note")).unwrap(), b"DATA");
    let n = store.get_note(&ObjectId::from("1026_att_note")).unwrap();
    assert_eq!(n.attachments["f_att_1"].progress, 100);
    assert!(!n.attachments["f_att_1"].path.is_empty());
    assert!(n.thumb_path.is_some());
}

#[tokio::test]
async fn pull_prefetch_partial_miss_still_fetches_all_notes() {
    let base = spawn_mock(|req| {
        let detail = |id: &str| {
            serde_json::json!({
                "object_id": id, "parent_id": "1026_NB1", "title": format!("T {id}"),
                "content": format!("<p>body of {id}</p>"), "ver": "1", "mtime": 10, "ctime": 1
            })
        };
        if let Some(calls) = compound_calls_from_req(req) {
            let results: Vec<serde_json::Value> = calls
                .iter()
                .map(|c| {
                    let api = c["api"].as_str().unwrap_or("");
                    let version = c["version"].as_u64().unwrap_or(1);
                    let method = c["method"].as_str().unwrap_or("");
                    match (api, method) {
                        ("SYNO.NoteStation.Notebook", "list") => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"total": 1, "notebooks": [{"object_id": "1026_NB1", "title": "NB", "ver": "1"}]}}),
                        ("SYNO.NoteStation.Note", "list") => {
                            let notes: Vec<_> = (0..70).map(|i| serde_json::json!({"object_id": format!("1026_n{i}"), "parent_id": "1026_NB1", "title": format!("T {i}"), "ver": "1"})).collect();
                            serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"total": 70, "notes": notes}})
                        }
                        ("SYNO.NoteStation.Note", "get") => {
                            let oid = c["object_id"].as_str().unwrap_or("");
                            if oid == "1026_n0" {
                                serde_json::json!({"api": api, "version": version, "method": method, "success": false, "error": {"code": 114}})
                            } else {
                                serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": detail(oid)})
                            }
                        }
                        ("SYNO.NoteStation.Tag", _) => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"tags": []}}),
                        ("SYNO.NoteStation.Shortcut", _) => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"shortcuts": []}}),
                        ("SYNO.NoteStation.Todo", _) => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"todos": []}}),
                        ("SYNO.NoteStation.Smart", _) => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"smarts": []}}),
                        _ => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {}}),
                    }
                })
                .collect();
            return serde_json::json!({"success": true, "data": {"result": results}}).to_string();
        }
        if req.contains("method=get") {
            return serde_json::json!({"success": true, "data": detail("1026_n0")}).to_string();
        }
        r#"{"success":true,"data":{}}"#.into()
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());

    let res = engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap();
    assert!(matches!(res, PullOutcome::Completed(ref s) if s.notes_fetched == 70), "pull = {res:?}");
    assert_eq!(store.list_notes(None, false, NoteSortBy::Mtime, SortDirection::Desc).unwrap().len(), 70);
    assert!(store.get_note(&ObjectId::from("1026_n0")).unwrap().content.contains("1026_n0"));
}

#[tokio::test]
async fn parallel_create_note_with_linked_attachment_creates_once_on_nas() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let create_calls = Arc::new(AtomicUsize::new(0));
    let server_notes = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let cc = create_calls.clone();
    let sn = server_notes.clone();
    let base = spawn_mock(move |req| {
        let next_create = |parent: &str, title: &str, content: &str| -> String {
        let n = cc.fetch_add(1, Ordering::SeqCst) + 1;
        let oid = format!("1026_CREATED_{n}");
        sn.lock().unwrap().push(serde_json::json!({
            "object_id": oid, "parent_id": parent, "title": title, "content": content, "ver": "1", "mtime": 10, "ctime": 1
        }));
        oid
    };
        if let Some(calls) = compound_calls_from_req(req) {
            let results: Vec<serde_json::Value> = calls
                .iter()
                .map(|c| {
                    let api = c["api"].as_str().unwrap_or("");
                    let version = c["version"].as_u64().unwrap_or(1);
                    let method = c["method"].as_str().unwrap_or("");
                    match (api, method) {
                        ("SYNO.NoteStation.Note", "create") => {
                            let oid = next_create(
                                c["parent_id"].as_str().unwrap_or("1026_NB1"),
                                c["title"].as_str().unwrap_or(""),
                                c["content"].as_str().unwrap_or(""),
                            );
                            serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"object_id": oid, "ver": "1"}})
                        }
                        ("SYNO.NoteStation.Notebook", "list") => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"total": 0, "notebooks": []}}),
                        ("SYNO.NoteStation.Note", "list") => {
                            let notes = sn.lock().unwrap().clone();
                            serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"total": notes.len(), "notes": notes}})
                        }
                        ("SYNO.NoteStation.Tag", _) => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"tags": []}}),
                        ("SYNO.NoteStation.Shortcut", _) => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"shortcuts": []}}),
                        ("SYNO.NoteStation.Todo", _) => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"todos": []}}),
                        ("SYNO.NoteStation.Smart", _) => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {"smarts": []}}),
                        _ => serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": {}}),
                    }
                })
                .collect();
            return serde_json::json!({"success": true, "data": {"result": results}}).to_string();
        }
        if req.contains("method=create") || req.contains("name=\"method\"\r\n\r\ncreate") {
            let oid = next_create("1026_NB1", "LinkedAttNote", "<p>linked</p>");
            return serde_json::json!({"success": true, "data": {"object_id": oid, "ver": "1"}}).to_string();
        }
        r#"{"success":true,"data":{"total":0,"notes":[],"notebooks":[]}}"#.into()
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    let mut linked_note = mk_note("note_local_linked", "");
    linked_note.remote_object_id = None;
    linked_note.parent_id = ObjectId::from("1026_NB1");
    linked_note.attachments.insert(
        "file_att_local_1".to_owned(),
        Attachment {
            file_id: ObjectId::from("file_att_local_1"),
            remote_file_id: Some(ObjectId::from("1026_RF1")),
            parent_id: ObjectId::from("note_local_linked"),
            md5: String::new(),
            path: String::new(),
            filename: "pic.png".into(),
            size: 4,
            width: 1,
            height: 1,
            mime_type: "image/png".into(),
            ctime: 1,
            ref_id: None,
            pdf_ref: None,
            url: None,
            progress: 0,
            encrypt: false,
            extra: None,
        },
    );
    blobs.put_attachment(&ObjectId::from("file_att_local_1"), b"DATA").unwrap();
    store.save_note(&linked_note, true).unwrap();

    let mut plain_note = mk_note("note_local_plain", "");
    plain_note.remote_object_id = None;
    plain_note.parent_id = ObjectId::from("1026_NB1");
    store.save_note(&plain_note, true).unwrap();

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());
    let report = engine.sync_cycle(&store, blobs.as_ref(), 100, 32).await.unwrap();
    assert_eq!(create_calls.load(Ordering::SeqCst), 2, "each local note must be created on NAS exactly once; report = {report:?}");
    assert_eq!(report.pushed_count, 2, "report = {report:?}");
    assert_eq!(report.remaining_pending, 0, "report = {report:?}");
}

#[tokio::test]
async fn parallel_push_auth_error_wave_reports_auth_required() {
    let base = spawn_mock(|req| {
        if let Some(calls) = compound_calls_from_req(req) {
            if calls.iter().any(|c| c["method"].as_str() == Some("set")) {
                let results: Vec<serde_json::Value> = calls
                    .iter()
                    .map(|c| serde_json::json!({
                        "api": c["api"], "version": c["version"], "method": c["method"],
                        "success": false, "error": {"code": 119}
                    }))
                    .collect();
                return serde_json::json!({"success": true, "data": {"result": results}}).to_string();
            }
            let results: Vec<serde_json::Value> = calls
                .iter()
                .map(|c| {
                    let api = c["api"].as_str().unwrap_or("");
                    let version = c["version"].as_u64().unwrap_or(1);
                    let method = c["method"].as_str().unwrap_or("");
                    let data = match api {
                        "SYNO.NoteStation.Notebook" => serde_json::json!({"total": 0, "notebooks": []}),
                        "SYNO.NoteStation.Note" => serde_json::json!({"total": 0, "notes": []}),
                        "SYNO.NoteStation.Tag" => serde_json::json!({"tags": []}),
                        "SYNO.NoteStation.Shortcut" => serde_json::json!({"shortcuts": []}),
                        "SYNO.NoteStation.Todo" => serde_json::json!({"todos": []}),
                        "SYNO.NoteStation.Smart" => serde_json::json!({"smarts": []}),
                        _ => serde_json::json!({}),
                    };
                    serde_json::json!({"api": api, "version": version, "method": method, "success": true, "data": data})
                })
                .collect();
            return serde_json::json!({"success": true, "data": {"result": results}}).to_string();
        }
        if req.contains("method=set") {
            return r#"{"success":false,"error":{"code":119}}"#.into();
        }
        r#"{"success":true,"data":{"total":0,"notes":[],"notebooks":[]}}"#.into()
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    for i in 0..4 {
        let oid = format!("1026_AUTH_{i}");
        store.save_note(&mk_note(&oid, "1"), false).unwrap();
        store
            .enqueue_sync(&SyncQueueItem {
                id: 0,
                action: SyncActionKind::SetNote,
                source_id: ObjectId::from(oid.clone()),
                payload_json: serde_json::json!({"object_id": oid, "ver": "1"}).to_string(),
                ctime: 10,
                retry_count: 0,
                next_retry_at: 0,
                last_error: None,
            })
            .unwrap();
    }

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let engine = SyncEngine::new(SynoClient::new(base, verifier).unwrap());
    let report = engine.sync_cycle(&store, blobs.as_ref(), 100, 32).await.unwrap();
    assert!(matches!(report.pull, PullOutcome::AuthRequired), "report = {report:?}");
    assert_eq!(store.list_pending_sync().unwrap().len(), 4);
}

type SubReply = Result<serde_json::Value, i32>;

/// Answers every compound sub-call with `special(api, method, call)`; other lists are empty.
fn compound_reply(
    calls: &[serde_json::Value],
    special: impl Fn(&str, &str, &serde_json::Value) -> Option<SubReply>,
) -> String {
    let results: Vec<serde_json::Value> = calls
        .iter()
        .map(|c| {
            let api = c["api"].as_str().unwrap_or("");
            let method = c["method"].as_str().unwrap_or("");
            let reply = special(api, method, c).unwrap_or_else(|| {
                Ok(serde_json::json!({
                    "total": 0, "notebooks": [], "notes": [], "tags": [],
                    "shortcuts": [], "smarts": [], "todos": []
                }))
            });
            match reply {
                Ok(data) => serde_json::json!({"api": api, "version": c["version"], "method": method, "success": true, "data": data}),
                Err(code) => serde_json::json!({"api": api, "version": c["version"], "method": method, "success": false, "error": {"code": code}}),
            }
        })
        .collect();
    serde_json::json!({"success": true, "data": {"result": results}}).to_string()
}

fn remote_note(id: &str, parent: &str, ver: &str) -> serde_json::Value {
    serde_json::json!({
        "object_id": id, "parent_id": parent, "title": id, "content": format!("<p>{id}</p>"),
        "ver": ver, "mtime": 10, "ctime": 1
    })
}

fn is_v2_note_list(api: &str, method: &str, call: &serde_json::Value) -> bool {
    api == "SYNO.NoteStation.Note" && method == "list" && call["version"] == 2
}

fn form_value(req: &str, key: &str) -> Option<String> {
    let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    let (_, raw) = url::form_urlencoded::parse(body.as_bytes()).find(|(k, _)| k == key)?;
    Some(serde_json::from_str::<String>(&raw).unwrap_or_else(|_| raw.into_owned()))
}

fn sync_engine(base: String) -> SyncEngine {
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    SyncEngine::new(SynoClient::new(base, verifier).unwrap())
}

fn mk_remote_notebook(id: &str) -> Notebook {
    Notebook {
        object_id: ObjectId::from(id),
        remote_object_id: Some(ObjectId::from(id)),
        title: id.into(),
        owner: OwnerInfo::default(),
        acl: None,
        ver: "1".into(),
        mtime: 1,
        ctime: 1,
        preset: false,
        stack: None,
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    }
}

fn completed(outcome: PullOutcome) -> ds_sync::engine::PullStats {
    match outcome {
        PullOutcome::Completed(stats) => stats,
        other => panic!("expected completed pull, got {other:?}"),
    }
}

#[tokio::test]
async fn incomplete_note_listing_confirms_prunes_with_server() {
    let base = spawn_mock(|req| {
        if let Some(calls) = compound_calls_from_req(req) {
            return compound_reply(&calls, |api, method, c| match c["object_id"].as_str() {
                Some("1026_gone") => Some(Err(1033)),
                Some(id) => Some(Ok(remote_note(id, "nb_1", "1"))),
                None if is_v2_note_list(api, method, c) => {
                    Some(Ok(serde_json::json!({"total": 3, "notes": [remote_note("1026_a", "nb_1", "1")]})))
                }
                None => None,
            });
        }
        r#"{"success":true,"data":{"total":3,"notes":[]}}"#.into()
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    for id in ["1026_a", "1026_kept", "1026_gone"] {
        store.save_note(&mk_note(id, "1"), false).unwrap();
    }

    let stats = completed(sync_engine(base).pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!(stats.notes_deleted, 1);
    assert!(store.get_note(&ObjectId::from("1026_kept")).is_ok());
    assert!(blobs.get_note_content(&ObjectId::from("1026_kept")).is_ok());
    assert!(store.get_note(&ObjectId::from("1026_gone")).is_err());
}

#[tokio::test]
async fn empty_note_listing_does_not_wipe_local_notes() {
    // Compound `Note.get` is unavailable here, so confirmation uses single `Note.get` calls.
    let base = spawn_mock(|req| {
        if let Some(calls) = compound_calls_from_req(req) {
            if calls.iter().any(|c| c["method"] == "get") {
                return r#"{"success":true,"data":{}}"#.into();
            }
            return compound_reply(&calls, |_, _, _| None);
        }
        let id = form_value(req, "object_id").unwrap_or_default();
        serde_json::json!({"success": true, "data": remote_note(&id, "nb_1", "1")}).to_string()
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    for i in 0..60 {
        store.save_note(&mk_note(&format!("1026_n{i}"), "1"), false).unwrap();
    }
    store.save_notebook(&mk_remote_notebook("1026_NB"), false).unwrap();

    let stats = completed(sync_engine(base).pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!(stats.notes_deleted, 0);
    assert_eq!(store.list_note_sync_meta().unwrap().len(), 60);
    assert!(store.get_notebook(&ObjectId::from("1026_NB")).unwrap().is_some());
}

#[tokio::test]
async fn notebook_listing_without_array_keeps_local_notebooks() {
    let base = spawn_mock(|req| {
        let calls = compound_calls_from_req(req).unwrap_or_default();
        compound_reply(&calls, |api, _, _| {
            (api == "SYNO.NoteStation.Notebook").then(|| Ok(serde_json::json!({"total": 1})))
        })
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    store.save_notebook(&mk_remote_notebook("1026_NB"), false).unwrap();

    completed(sync_engine(base).pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert!(store.get_notebook(&ObjectId::from("1026_NB")).unwrap().is_some());
}

#[tokio::test]
async fn dropped_page_request_is_retried_but_dropped_write_is_not() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pages = Arc::new(AtomicUsize::new(0));
    let writes = Arc::new(AtomicUsize::new(0));
    let creates = Arc::new(AtomicUsize::new(0));
    let (pages_h, writes_h, creates_h) = (pages.clone(), writes.clone(), creates.clone());
    let base = spawn_lossy_mock(move |req| {
        if let Some(calls) = compound_calls_from_req(req) {
            if calls.iter().any(|c| c["method"] == "create") {
                creates_h.fetch_add(1, Ordering::SeqCst);
                return None;
            }
            return Some(compound_reply(&calls, |api, method, c| match c["object_id"].as_str() {
                Some(id) => Some(Ok(remote_note(id, "nb_1", "1"))),
                None => is_v2_note_list(api, method, c).then(|| {
                    Ok(serde_json::json!({"total": 2, "notes": [remote_note("1026_a", "nb_1", "1")]}))
                }),
            }));
        }
        if req.contains("method=list") {
            if pages_h.fetch_add(1, Ordering::SeqCst) == 0 {
                return None;
            }
            return Some(
                serde_json::json!({"success": true, "data": {"total": 2, "notes": [remote_note("1026_b", "nb_1", "1")]}})
                    .to_string(),
            );
        }
        if req.contains("method=set") {
            writes_h.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        if req.contains("method=create") {
            creates_h.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        Some(r#"{"success":true,"data":{}}"#.into())
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    let engine = sync_engine(base);

    let stats = completed(engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!(stats.notes_fetched, 2);
    assert_eq!(pages.load(Ordering::SeqCst), 2);

    store.save_note(&mk_note("1026_a", "1"), true).unwrap();
    let step = engine.push_once(&store, 100).await.unwrap();
    assert!(matches!(step, PushStepOutcome::NetworkError { .. }), "{step:?}");
    assert_eq!(writes.load(Ordering::SeqCst), 1);

    // Neither a single `Note.create` nor a compound batch of creates may be sent twice.
    let set_id = store.peek_sync_head(100).unwrap().unwrap().id;
    store.complete_sync_item(set_id).unwrap();
    for (title, sent) in [("one", 1), ("two", 2)] {
        let mut note = mk_note(&format!("note_local_{title}"), "");
        note.remote_object_id = None;
        store.save_note(&note, true).unwrap();
        let report = engine.sync_cycle(&store, blobs.as_ref(), 100, 32).await.unwrap();
        assert!(report.network_error.is_some());
        assert_eq!(creates.load(Ordering::SeqCst), sent, "after note {title}");
    }
}

#[tokio::test]
async fn single_note_api_error_is_skipped_and_retried_next_pull() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let broken = Arc::new(AtomicBool::new(true));
    let broken_h = broken.clone();
    let base = spawn_mock(move |req| {
        let refuse = broken_h.load(Ordering::SeqCst);
        if let Some(calls) = compound_calls_from_req(req) {
            return compound_reply(&calls, |api, method, c| match c["object_id"].as_str() {
                Some("1026_n1") if refuse => Some(Err(1028)),
                Some(id) => Some(Ok(remote_note(id, "nb_1", "1"))),
                None => is_v2_note_list(api, method, c).then(|| {
                    let notes: Vec<_> = (0..3).map(|i| remote_note(&format!("1026_n{i}"), "nb_1", "1")).collect();
                    Ok(serde_json::json!({"total": 3, "notes": notes}))
                }),
            });
        }
        r#"{"success":false,"error":{"code":1028}}"#.into()
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    let engine = sync_engine(base);

    let stats = completed(engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!((stats.notes_fetched, stats.notes_skipped), (2, 1));
    assert!(store.get_note(&ObjectId::from("1026_n2")).is_ok());
    assert!(store.get_note(&ObjectId::from("1026_n1")).is_err());

    broken.store(false, Ordering::SeqCst);
    let stats = completed(engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!((stats.notes_fetched, stats.notes_skipped), (1, 0));
}

#[tokio::test]
async fn attachment_missing_business_error_still_saves_note_body() {
    let detail = serde_json::json!({
        "object_id": "1026_att_api", "parent_id": "1026_NB1", "title": "AttApi",
        "content": "<div>Body text</div>", "ver": "5", "mtime": 10, "ctime": 1,
        "attachment": {"f_att_1": {"md5": "", "name": "pic.png", "size": 4, "type": "image/png", "ctime": 1}}
    });
    let base = spawn_mock(move |req| {
        if let Some(calls) = compound_calls_from_req(req) {
            return compound_reply(&calls, |api, method, c| match c["object_id"].as_str() {
                Some("1026_att_api") => Some(Ok(detail.clone())),
                None if is_v2_note_list(api, method, c) => {
                    Some(Ok(serde_json::json!({"total": 1, "notes": [detail.clone()]})))
                }
                _ => None,
            });
        }
        if req.contains("method=download") {
            return r#"{"success":false,"error":{"code":1008}}"#.into();
        }
        if req.contains("method=get") {
            return serde_json::json!({"success": true, "data": detail}).to_string();
        }
        r#"{"success":true,"data":{}}"#.into()
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    let stats = completed(sync_engine(base).pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!((stats.notes_fetched, stats.notes_skipped), (1, 0));
    let n = store.get_note(&ObjectId::from("1026_att_api")).unwrap();
    assert_eq!(n.ver, "5");
    assert!(blobs.get_attachment(&ObjectId::from("f_att_1")).is_err());
}

#[tokio::test]
async fn attachment_http_500_skips_note_without_advancing_ver_and_retries_next_pull() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let broken = Arc::new(AtomicBool::new(true));
    let broken_h = broken.clone();
    let detail = serde_json::json!({
        "object_id": "1026_att_500", "parent_id": "1026_NB1", "title": "Att500",
        "content": "<div>Body with image</div>", "ver": "5", "mtime": 10, "ctime": 1,
        "attachment": {"f_att_1": {"md5": "", "name": "pic.png", "size": 4, "type": "image/png", "ctime": 1}}
    });
    let base = spawn_mock(move |req| {
        if let Some(calls) = compound_calls_from_req(req) {
            return compound_reply(&calls, |api, method, c| match c["object_id"].as_str() {
                Some("1026_att_500") => Some(Ok(detail.clone())),
                None if is_v2_note_list(api, method, c) => {
                    Some(Ok(serde_json::json!({"total": 1, "notes": [detail.clone()]})))
                }
                _ => None,
            });
        }
        if req.contains("method=download") {
            let query = req.split_whitespace().nth(1).and_then(|p| p.split_once('?').map(|(_, q)| q)).unwrap_or("");
            let file_id = url::form_urlencoded::parse(query.as_bytes())
                .find(|(k, _)| k == "file_id")
                .map(|(_, v)| serde_json::from_str::<String>(&v).unwrap_or_else(|_| v.into_owned()))
                .unwrap_or_default();
            if file_id == "f_att_1" && broken_h.load(Ordering::SeqCst) {
                return HTTP_500.into();
            }
            return "DATA".into();
        }
        if req.contains("method=get") {
            return serde_json::json!({"success": true, "data": detail}).to_string();
        }
        r#"{"success":true,"data":{}}"#.into()
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    let engine = sync_engine(base);

    // First pull: attachment keeps answering HTTP 500 -> note must be skipped, ver not committed.
    let stats = completed(engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!((stats.notes_fetched, stats.notes_skipped), (0, 1), "broken attachment pull stats");
    assert!(
        store.get_note(&ObjectId::from("1026_att_500")).is_err(),
        "note with missing attachment blob must not be committed at the new ver"
    );
    assert!(blobs.get_attachment(&ObjectId::from("f_att_1")).is_err());

    // Server recovers: next pull must still fetch the note and download its attachment.
    broken.store(false, Ordering::SeqCst);
    let stats = completed(engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!((stats.notes_fetched, stats.notes_skipped), (1, 0), "retry pull stats");
    assert_eq!(blobs.get_attachment(&ObjectId::from("f_att_1")).unwrap(), b"DATA");
    let n = store.get_note(&ObjectId::from("1026_att_500")).unwrap();
    assert_eq!(n.ver, "5");
    assert_eq!(n.attachments["f_att_1"].progress, 100);
}

#[tokio::test]
async fn persistent_http_500_skips_few_notes_but_aborts_on_server_failure() {
    for (broken, expect_ok) in [(1usize, true), (9, false)] {
        let base = spawn_mock(move |req| {
            let is_broken = |id: &str| {
                id.trim_start_matches("1026_n").parse::<usize>().is_ok_and(|n| n < broken)
            };
            if let Some(calls) = compound_calls_from_req(req) {
                if calls.iter().filter_map(|c| c["object_id"].as_str()).any(is_broken) {
                    return HTTP_500.into();
                }
                return compound_reply(&calls, |api, method, c| {
                    is_v2_note_list(api, method, c).then(|| {
                        let notes: Vec<_> = (0..12).map(|i| remote_note(&format!("1026_n{i}"), "nb_1", "1")).collect();
                        Ok(serde_json::json!({"total": 12, "notes": notes}))
                    })
                });
            }
            match form_value(req, "object_id") {
                Some(id) if is_broken(&id) => HTTP_500.into(),
                Some(id) => serde_json::json!({"success": true, "data": remote_note(&id, "nb_1", "1")}).to_string(),
                None => r#"{"success":true,"data":{}}"#.into(),
            }
        })
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
        let res = sync_engine(base).pull_snapshot(&store, blobs.as_ref()).await;
        if expect_ok {
            let stats = completed(res.unwrap());
            assert_eq!((stats.notes_fetched, stats.notes_skipped), (11, 1));
        } else {
            let err = res.unwrap_err();
            assert!(err.is_network_error() && err.to_string().contains("HTTP 500"), "{err}");
        }
    }
}

#[tokio::test]
async fn interrupted_pull_checkpoints_new_notes_only_and_resumes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let offline = Arc::new(AtomicBool::new(true));
    let offline_h = offline.clone();
    let base = spawn_lossy_mock(move |req| {
        let dropped = |id: &str| {
            let n = id.trim_start_matches("1026_n").parse::<usize>().unwrap_or(0);
            offline_h.load(Ordering::SeqCst) && n >= 560
        };
        if let Some(calls) = compound_calls_from_req(req) {
            if calls.iter().filter_map(|c| c["object_id"].as_str()).any(dropped) {
                return None;
            }
            return Some(compound_reply(&calls, |api, method, c| match c["object_id"].as_str() {
                Some("1026_open") => Some(Ok(remote_note("1026_open", "1026_NB", "2"))),
                Some(id) => Some(Ok(remote_note(id, "1026_NB", "1"))),
                None if api == "SYNO.NoteStation.Notebook" => {
                    Some(Ok(serde_json::json!({"total": 1, "notebooks": [{"object_id": "1026_NB", "title": "NB", "ver": "1"}]})))
                }
                None => is_v2_note_list(api, method, c).then(|| {
                    let mut notes = vec![remote_note("1026_open", "1026_NB", "2")];
                    notes.extend((0..600).map(|i| remote_note(&format!("1026_n{i}"), "1026_NB", "1")));
                    Ok(serde_json::json!({"total": 601, "notes": notes}))
                }),
            }));
        }
        let id = form_value(req, "object_id").unwrap_or_default();
        (!dropped(&id)).then(|| {
            serde_json::json!({"success": true, "data": remote_note(&id, "1026_NB", "1")}).to_string()
        })
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    store.save_note(&mk_note("1026_stale", "1"), false).unwrap();
    store.save_note(&mk_note("1026_open", "1"), false).unwrap();
    let engine = sync_engine(base);

    let err = engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap_err();
    assert!(err.is_network_error());
    let meta = store.list_note_sync_meta().unwrap();
    // Two size-triggered checkpoints; a slow machine may add time-triggered ones.
    let committed = meta.len() - 2;
    assert!((512..=560).contains(&committed), "committed {committed} new notes");
    assert!(meta.contains_key(&ObjectId::from("1026_stale")));
    // Advancing `ver` here would let an open editor overwrite the server revision without a 1064.
    let open = store.get_note(&ObjectId::from("1026_open")).unwrap();
    assert_eq!((open.ver.as_str(), open.content.as_str()), ("1", "<div>C</div>"));
    assert!(store.get_notebook(&ObjectId::from("1026_NB")).unwrap().is_some());

    offline.store(false, Ordering::SeqCst);
    let stats = completed(engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap());
    assert_eq!((stats.notes_fetched, stats.notes_deleted), (601 - committed, 1));
    assert_eq!(store.list_note_sync_meta().unwrap().len(), 601);
    assert_eq!(store.get_note(&ObjectId::from("1026_open")).unwrap().ver, "2");
}

#[tokio::test]
async fn rejected_push_items_do_not_defer_pull_or_lose_local_data() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pushes = Arc::new(AtomicUsize::new(0));
    let protected_reads = Arc::new(AtomicUsize::new(0));
    let (pushes_h, reads_h) = (pushes.clone(), protected_reads.clone());
    let base = spawn_mock(move |req| {
        if (req.contains("method=get") || req.contains("method=download")) && req.contains("1026_e") {
            reads_h.fetch_add(1, Ordering::SeqCst);
        }
        if let Some(calls) = compound_calls_from_req(req) {
            return compound_reply(&calls, |api, method, c| match (api, method) {
                (_, "set") => {
                    pushes_h.fetch_add(1, Ordering::SeqCst);
                    Some(Err(1028))
                }
                (_, "get") => {
                    let id = c["object_id"].as_str().unwrap();
                    if id.starts_with("1026_e") {
                        reads_h.fetch_add(1, Ordering::SeqCst);
                    }
                    Some(Ok(remote_note(id, "nb_1", "9")))
                }
                _ => is_v2_note_list(api, method, c).then(|| {
                    let ids = ["1026_e0", "1026_e1", "1026_e2", "1026_new"];
                    let notes: Vec<_> = ids.iter().map(|id| remote_note(id, "nb_1", "9")).collect();
                    Ok(serde_json::json!({"total": 4, "notes": notes}))
                }),
            });
        }
        r#"{"success":false,"error":{"code":1028}}"#.into()
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    let file_id = ObjectId::from("f_att");
    blobs.put_attachment(&file_id, b"LOCAL").unwrap();
    for i in 0..3 {
        let mut note = mk_note(&format!("1026_e{i}"), "1");
        if i == 0 {
            note.attachments.insert(
                "f_att".into(),
                Attachment {
                    file_id: file_id.clone(),
                    remote_file_id: Some(file_id.clone()),
                    parent_id: note.object_id.clone(),
                    md5: String::new(),
                    path: "blobs/attachments/f_att.bin".into(),
                    filename: "a.bin".into(),
                    size: 5,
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
        }
        store.save_note(&note, false).unwrap();
        note.content = "<p>my local edit</p>".into();
        store.save_note(&note, true).unwrap();
    }
    let engine = sync_engine(base);

    // One forced round tries all three items and still pulls.
    let forced = engine
        .sync_cycle_with_force(&store, blobs.as_ref(), 1_000, 32, true)
        .await
        .unwrap();
    assert!(forced.push_error.is_some());
    assert_eq!(forced.remaining_pending, 3);
    assert_eq!(completed(forced.pull).notes_fetched, 1);
    assert!(store.get_note(&ObjectId::from("1026_new")).is_ok());
    for i in 0..3 {
        let kept = store.get_note(&ObjectId::from(format!("1026_e{i}"))).unwrap();
        assert_eq!((kept.content.as_str(), kept.ver.as_str()), ("<p>my local edit</p>", "1"));
    }
    assert_eq!(blobs.get_attachment(&file_id).unwrap(), b"LOCAL");
    assert_eq!(protected_reads.load(Ordering::SeqCst), 0);

    // While all items wait out their backoff, frequent polling neither pushes nor pulls.
    let pushed_before = pushes.load(Ordering::SeqCst);
    let backoff = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 32).await.unwrap();
    assert_eq!(pushes.load(Ordering::SeqCst), pushed_before);
    assert_eq!(backoff.pull, PullOutcome::DeferredPendingPush);
    assert_eq!(backoff.remaining_pending, 3);

    // The next automatic retry round is rejected again and pulls.
    let retried = engine.sync_cycle(&store, blobs.as_ref(), 1_400, 32).await.unwrap();
    assert!(pushes.load(Ordering::SeqCst) > pushed_before);
    assert!(retried.push_error.is_some_and(|e| e.contains("1028")));
    completed(retried.pull);

    // An item that was never tried still defers the pull.
    store.save_note(&mk_note("1026_untried", "1"), true).unwrap();
    let deferred = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 0).await.unwrap();
    assert_eq!(deferred.pull, PullOutcome::DeferredPendingPush);
    assert!(deferred.push_error.is_none());
    assert_eq!(
        engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap(),
        PullOutcome::DeferredPendingPush,
        "public pull still requires an empty queue"
    );
}

#[tokio::test]
async fn pull_with_stuck_notebook_deletion_does_not_revive_its_notes() {
    let base = spawn_mock(|req| {
        if let Some(calls) = compound_calls_from_req(req) {
            return compound_reply(&calls, |api, method, c| match (api, method) {
                (_, "delete") => Some(Err(1028)),
                (_, "get") => {
                    let id = c["object_id"].as_str().unwrap();
                    let parent = if id == "1026_child" { "1026_DEL" } else { "1026_NB" };
                    Some(Ok(remote_note(id, parent, "1")))
                }
                ("SYNO.NoteStation.Notebook", _) => Some(Ok(serde_json::json!({"total": 2, "notebooks": [
                    {"object_id": "1026_DEL", "title": "Del", "ver": "1"},
                    {"object_id": "1026_NB", "title": "NB", "ver": "1"}
                ]}))),
                _ => is_v2_note_list(api, method, c).then(|| {
                    Ok(serde_json::json!({"total": 2, "notes": [
                        remote_note("1026_child", "1026_DEL", "1"), remote_note("1026_other", "1026_NB", "1")
                    ]}))
                }),
            });
        }
        r#"{"success":false,"error":{"code":1028}}"#.into()
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    store.save_notebook(&mk_remote_notebook("1026_DEL"), false).unwrap();
    let mut child = mk_note("1026_child", "1");
    child.parent_id = ObjectId::from("1026_DEL");
    store.save_note(&child, false).unwrap();
    store.delete_notebook(&ObjectId::from("1026_DEL"), true).unwrap();
    let qid = store.peek_sync_head(i64::MAX).unwrap().unwrap().id;
    store.mark_sync_retry(qid, 0, "denied").unwrap();

    let report = sync_engine(base).sync_cycle(&store, blobs.as_ref(), 1_000, 32).await.unwrap();
    assert_eq!(completed(report.pull).notes_fetched, 1);
    assert!(store.get_note(&ObjectId::from("1026_child")).is_err());
    assert!(store.get_notebook(&ObjectId::from("1026_DEL")).unwrap().is_none());
    assert!(store.get_note(&ObjectId::from("1026_other")).is_ok());
}

#[tokio::test]
async fn mixed_wave_and_failed_pull_still_report_all_remapped_ids() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let reject_second = Arc::new(AtomicBool::new(true));
    let reject_h = reject_second.clone();
    let base = spawn_lossy_mock(move |req| {
        let reject = reject_h.load(Ordering::SeqCst);
        let Some(calls) = compound_calls_from_req(req) else {
            return Some(if reject || !req.contains("method=create") {
                r#"{"success":false,"error":{"code":1050}}"#.into()
            } else {
                r#"{"success":true,"data":{"object_id":"1026_second","ver":"1"}}"#.into()
            });
        };
        if calls.iter().any(|c| c["method"] == "list") {
            return None;
        }
        Some(compound_reply(&calls, |_, _, c| {
            let title = c["title"].as_str().unwrap_or("");
            if reject && title == "second" {
                return Some(Err(1050));
            }
            Some(Ok(serde_json::json!({"object_id": format!("1026_{title}"), "ver": "1"})))
        }))
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
    for title in ["first", "second", "third"] {
        let mut note = mk_note(&format!("note_local_{title}"), "");
        note.remote_object_id = None;
        note.title = title.into();
        store.save_note(&note, true).unwrap();
    }
    let engine = sync_engine(base);
    let pair = |t: &str| (ObjectId::from(format!("note_local_{t}")), ObjectId::from(format!("1026_{t}")));

    let mixed = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 32).await.unwrap();
    assert!(mixed.push_error.is_some());
    assert_eq!(mixed.remapped_ids, vec![pair("first"), pair("third")]);

    reject_second.store(false, Ordering::SeqCst);
    let pushed = engine.sync_cycle(&store, blobs.as_ref(), 2_000, 32).await.unwrap();
    assert!(pushed.network_error.is_some(), "pull stage lost the connection");
    assert_eq!(pushed.pull, PullOutcome::DeferredPendingPush);
    assert_eq!(pushed.remapped_ids, vec![pair("second")]);
}

#[tokio::test]
async fn parallel_pagination_lists_every_note_when_server_caps_page_size() {
    const TOTAL: usize = 2_150;
    for cap in [100usize, 500] {
        let page = move |offset: usize, limit: usize| {
            let end = (offset + limit.min(cap)).min(TOTAL);
            let notes: Vec<_> = (offset..end).map(|i| remote_note(&format!("1026_n{i}"), "nb_1", "1")).collect();
            serde_json::json!({"total": TOTAL, "notes": notes})
        };
        let base = spawn_mock(move |req| {
            if let Some(calls) = compound_calls_from_req(req) {
                return compound_reply(&calls, |api, method, c| match c["object_id"].as_str() {
                    Some(id) => Some(Ok(remote_note(id, "nb_1", "1"))),
                    None => is_v2_note_list(api, method, c).then(|| Ok(page(0, cap))),
                });
            }
            if !req.contains("method=list") {
                return r#"{"success":true,"data":{}}"#.into();
            }
            let num = |key| form_value(req, key).and_then(|v| v.parse::<usize>().ok()).unwrap();
            serde_json::json!({"success": true, "data": page(num("offset"), num("limit"))}).to_string()
        })
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let (store, blobs) = open_sqlite_store_with_blobs(tmp.path());
        let stats = completed(sync_engine(base).pull_snapshot(&store, blobs.as_ref()).await.unwrap());
        assert_eq!((stats.notes_seen, stats.notes_fetched), (TOTAL, TOTAL), "cap={cap}");
        assert_eq!(store.list_note_sync_meta().unwrap().len(), TOTAL);
    }
}
