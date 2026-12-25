//! L3 recovery & offline resilience tests for `ds-sync`:
//! - Zero backoff penalty on unreachable NAS (`PushStepOutcome::NetworkError`)
//! - Graceful recovery from orphaned local records (`NotFound`), missing remote notes (`1049`/`1008`),
//!   and missing remote parent notebooks (`1048`)
//! - Aborting mid-pull download failures safely and succeeding once restored
//! - Endpoint roaming (QuickConnect & direct candidates), silent `105`/`119` re-auth,
//!   `OtpRequired`, offline drop during silent re-auth, and partial-push `remapped_ids` preservation

#![forbid(unsafe_code)]

use ds_sync::api::SynoClient;
use ds_sync::engine::{PullOutcome, PushStepOutcome, SyncEngine};
use ds_sync::quickconnect::QuickConnectResolver;
use ds_sync::recovery::{SyncRunOptions, SyncRunOutcome, sync_with_recovery_and_resolver};
use ds_sync::tls::{MemoryPinStore, TofuCertVerifier};
use ds_sync::transport_crypto::rsa_encrypt_b64;
use ds_types::{
    Attachment, BlobStore, Note, NoteSortBy, NoteStore, NoteSummary, Notebook, ObjectId,
    OwnerInfo, PermissionLevel, SearchQuery, ServerInfo, Shortcut, SmartNotebook, SortDirection,
    StorageError, SyncActionKind, SyncQueueItem, Tag, TlsPinRecord, Todo, UserSetting, VaultStore,
};
use rsa::RsaPrivateKey;
use rsa::traits::PublicKeyParts as _;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct MemorySyncVaultStore {
    notebooks: Mutex<HashMap<String, Notebook>>,
    notes: Mutex<HashMap<String, Note>>,
    note_blobs: Mutex<HashMap<String, Vec<u8>>>,
    att_blobs: Mutex<HashMap<String, Vec<u8>>>,
    queue: Mutex<Vec<SyncQueueItem>>,
    next_qid: Mutex<i64>,
    server_info: Mutex<Option<ServerInfo>>,
    secrets: Mutex<HashMap<String, String>>,
    pins: Mutex<HashMap<String, TlsPinRecord>>,
}

impl MemorySyncVaultStore {
    fn push_queue(&self, action: SyncActionKind, source_id: &str, payload: &str) -> i64 {
        let mut nid = self.next_qid.lock().unwrap();
        *nid += 1;
        let id = *nid;
        let mut q = self.queue.lock().unwrap();
        q.push(SyncQueueItem {
            id,
            action,
            source_id: ObjectId::from(source_id),
            payload_json: payload.to_owned(),
            ctime: 100,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        });
        id
    }
}

impl NoteStore for MemorySyncVaultStore {
    fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
        Ok(self.notebooks.lock().unwrap().values().cloned().collect())
    }
    fn list_notes(
        &self,
        _nb: Option<&ObjectId>,
        _recycle: bool,
        _sort_by: NoteSortBy,
        _dir: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        Ok(self
            .notes
            .lock()
            .unwrap()
            .values()
            .map(|n| NoteSummary {
                object_id: n.object_id.clone(),
                parent_id: n.parent_id.clone(),
                title: n.title.clone(),
                brief: n.brief.clone(),
                thumb_path: n.thumb_path.clone(),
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
    fn save_note(&self, note: &Note, _enqueue_sync: bool) -> Result<(), StorageError> {
        self.notes
            .lock()
            .unwrap()
            .insert(note.object_id.as_str().to_owned(), note.clone());
        Ok(())
    }
    fn delete_note(
        &self,
        note_id: &ObjectId,
        _permanent: bool,
        _enqueue_sync: bool,
    ) -> Result<(), StorageError> {
        self.notes.lock().unwrap().remove(note_id.as_str());
        Ok(())
    }
    fn restore_note(&self, _note_id: &ObjectId, _enqueue_sync: bool) -> Result<(), StorageError> {
        Ok(())
    }
    fn search_notes(&self, _q: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError> {
        Ok(vec![])
    }
    fn list_tags(&self) -> Result<Vec<Tag>, StorageError> {
        Ok(vec![])
    }
    fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> {
        Ok(vec![])
    }
    fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> {
        Ok(vec![])
    }
    fn list_todos(&self) -> Result<Vec<Todo>, StorageError> {
        Ok(vec![])
    }
    fn save_todo(&self, _t: &Todo, _e: bool) -> Result<(), StorageError> {
        Ok(())
    }
    fn save_attachment(&self, _a: &Attachment) -> Result<(), StorageError> {
        Ok(())
    }
    fn save_notebook(&self, nb: &Notebook, _enqueue_sync: bool) -> Result<(), StorageError> {
        self.notebooks
            .lock()
            .unwrap()
            .insert(nb.object_id.as_str().to_owned(), nb.clone());
        Ok(())
    }
    fn peek_sync_head(&self, now_epoch: i64) -> Result<Option<SyncQueueItem>, StorageError> {
        let q = self.queue.lock().unwrap();
        Ok(q.iter().find(|i| i.next_retry_at <= now_epoch).cloned())
    }
    fn enqueue_sync(&self, item: &SyncQueueItem) -> Result<i64, StorageError> {
        let id = self.push_queue(item.action, item.source_id.as_str(), &item.payload_json);
        Ok(id)
    }
    fn mark_sync_retry(
        &self,
        queue_id: i64,
        next_retry_at: i64,
        error_msg: &str,
    ) -> Result<(), StorageError> {
        let mut q = self.queue.lock().unwrap();
        if let Some(item) = q.iter_mut().find(|i| i.id == queue_id) {
            item.retry_count += 1;
            item.next_retry_at = next_retry_at;
            item.last_error = Some(error_msg.to_owned());
        }
        Ok(())
    }
    fn complete_sync_item(&self, queue_id: i64) -> Result<(), StorageError> {
        self.queue.lock().unwrap().retain(|i| i.id != queue_id);
        Ok(())
    }
    fn remap_local_id(&self, local_id: &ObjectId, remote_id: &ObjectId) -> Result<usize, StorageError> {
        let mut count = 0;
        let mut notes = self.notes.lock().unwrap();
        if let Some(mut note) = notes.remove(local_id.as_str()) {
            note.object_id = remote_id.clone();
            note.remote_object_id = Some(remote_id.clone());
            notes.insert(remote_id.as_str().to_owned(), note);
            count += 1;
        }
        for n in notes.values_mut() {
            if &n.parent_id == local_id {
                n.parent_id = remote_id.clone();
            }
        }
        let mut q = self.queue.lock().unwrap();
        for item in q.iter_mut() {
            if &item.source_id == local_id {
                item.source_id = remote_id.clone();
            }
        }
        Ok(count)
    }
    fn list_note_sync_meta(
        &self,
    ) -> Result<HashMap<ObjectId, (String, Option<String>)>, StorageError> {
        Ok(self
            .notes
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (ObjectId::from(k.as_str()), (v.ver.clone(), v.thumb.clone())))
            .collect())
    }
    fn list_shared_note_ids(&self) -> Result<HashSet<ObjectId>, StorageError> {
        Ok(HashSet::new())
    }
    fn apply_pull_snapshot_batch(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        _tags: &[Tag],
        _shortcuts: &[Shortcut],
        _smarts: &[SmartNotebook],
        _todos: &[Todo],
        pruned_note_ids: &[ObjectId],
    ) -> Result<(), StorageError> {
        {
            let mut nbs = self.notebooks.lock().unwrap();
            for nb in notebooks {
                nbs.insert(nb.object_id.as_str().to_owned(), nb.clone());
            }
        }
        let mut ns = self.notes.lock().unwrap();
        for id in pruned_note_ids {
            ns.remove(id.as_str());
        }
        for n in notes {
            ns.insert(n.object_id.as_str().to_owned(), n.clone());
        }
        Ok(())
    }
    fn apply_pull_snapshot_batch_guarded(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        tags: &[Tag],
        shortcuts: &[Shortcut],
        smarts: &[SmartNotebook],
        todos: &[Todo],
        pruned_note_ids: &[ObjectId],
    ) -> Result<(), StorageError> {
        self.apply_pull_snapshot_batch(
            notebooks,
            notes,
            tags,
            shortcuts,
            smarts,
            todos,
            pruned_note_ids,
        )
    }
    fn sync_queue_len(&self) -> Result<usize, StorageError> {
        Ok(self.queue.lock().unwrap().len())
    }
    fn reset_sync_backoff(&self) -> Result<usize, StorageError> {
        let mut q = self.queue.lock().unwrap();
        let mut n = 0;
        for item in q.iter_mut() {
            if item.retry_count != 0 || item.next_retry_at != 0 {
                item.retry_count = 0;
                item.next_retry_at = 0;
                n += 1;
            }
        }
        Ok(n)
    }
    fn load_settings(&self) -> Result<UserSetting, StorageError> {
        Ok(UserSetting::default())
    }
    fn save_settings(&self, _s: &UserSetting) -> Result<(), StorageError> {
        Ok(())
    }
}

impl BlobStore for MemorySyncVaultStore {
    fn put_note_content(&self, id: &ObjectId, html: &[u8]) -> Result<String, StorageError> {
        self.note_blobs
            .lock()
            .unwrap()
            .insert(id.as_str().to_owned(), html.to_vec());
        Ok(format!("blobs/notes/{}.html", id.as_str()))
    }
    fn get_note_content(&self, id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        self.note_blobs
            .lock()
            .unwrap()
            .get(id.as_str())
            .cloned()
            .ok_or_else(|| StorageError::NotFound(id.to_string()))
    }
    fn delete_note_blobs(&self, id: &ObjectId) -> Result<(), StorageError> {
        self.note_blobs.lock().unwrap().remove(id.as_str());
        Ok(())
    }
    fn put_attachment(&self, f: &ObjectId, bytes: &[u8]) -> Result<String, StorageError> {
        self.att_blobs
            .lock()
            .unwrap()
            .insert(f.as_str().to_owned(), bytes.to_vec());
        Ok(format!("blobs/attachments/{}.bin", f.as_str()))
    }
    fn get_attachment(&self, f: &ObjectId) -> Result<Vec<u8>, StorageError> {
        self.att_blobs
            .lock()
            .unwrap()
            .get(f.as_str())
            .cloned()
            .ok_or_else(|| StorageError::NotFound(f.to_string()))
    }
    fn put_thumb(&self, _id: &ObjectId, _bytes: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_thumb(&self, _id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Ok(vec![])
    }
}

impl VaultStore for MemorySyncVaultStore {
    fn save_server_info(&self, info: &ServerInfo) -> Result<(), StorageError> {
        *self.server_info.lock().unwrap() = Some(info.clone());
        Ok(())
    }
    fn load_server_info(&self) -> Result<Option<ServerInfo>, StorageError> {
        Ok(self.server_info.lock().unwrap().clone())
    }
    fn clear_session(&self) -> Result<(), StorageError> {
        *self.server_info.lock().unwrap() = None;
        self.secrets.lock().unwrap().clear();
        Ok(())
    }
    fn save_secret(&self, account: &str, secret: &str) -> Result<(), StorageError> {
        self.secrets
            .lock()
            .unwrap()
            .insert(account.to_owned(), secret.to_owned());
        Ok(())
    }
    fn load_secret(&self, account: &str) -> Result<Option<String>, StorageError> {
        Ok(self.secrets.lock().unwrap().get(account).cloned())
    }
    fn save_tls_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError> {
        self.pins
            .lock()
            .unwrap()
            .insert(pin.host_port.clone(), pin.clone());
        Ok(())
    }
    fn load_tls_pin(&self, host_port: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        Ok(self.pins.lock().unwrap().get(host_port).cloned())
    }
}

async fn spawn_http_mock<F>(handler: F) -> String
where
    F: Fn(&str) -> Vec<u8> + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let h = handler.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let resp = h(&req);
                let _ = sock.write_all(&resp).await;
            });
        }
    });
    format!("http://{addr}")
}

fn json_http(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
    .into_bytes()
}

fn sample_note(id: &str, nb_id: &str, ver: &str) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        parent_id: ObjectId::from(nb_id),
        title: format!("Title {id}"),
        brief: "brief".to_owned(),
        content: "<p>body</p>".to_owned(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo {
            uid: 1024,
            display_name: "scott".to_owned(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: ver.to_owned(),
        mtime: 100,
        ctime: 100,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec![],
        attachments: BTreeMap::new(),
    }
}

fn sample_notebook(id: &str, title: &str) -> Notebook {
    Notebook {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        title: title.to_owned(),
        owner: OwnerInfo {
            uid: 1024,
            display_name: "scott".to_owned(),
        },
        acl: None,
        ver: "1".to_owned(),
        mtime: 100,
        ctime: 100,
        preset: false,
        stack: None,
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    }
}

fn sample_server_info(host: &str, qc: bool, qid: Option<&str>) -> ServerInfo {
    ServerInfo {
        host: host.to_owned(),
        server_input: qid.unwrap_or(host).to_owned(),
        username: "scott".to_owned(),
        sid: "sid_1".to_owned(),
        did: None,
        syno_token: None,
        quickconnect: qc,
        quick_id: qid.map(ToOwned::to_owned),
        uid: 1024,
        is_admin: false,
        build_version: 813,
    }
}

async fn dead_local_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}")
}

#[tokio::test]
async fn network_error_does_not_penalize_backoff_and_drains_immediately_on_recovery() {
    let dead_url = dead_local_url().await;
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(dead_url, verifier).unwrap();
    let store = MemorySyncVaultStore::default();

    store.save_note(&sample_note("remote_n1", "remote_nb1", "1"), false).unwrap();
    store.push_queue(SyncActionKind::SetNote, "remote_n1", r#"{"ver":"1"}"#);

    let engine = SyncEngine::new(client.clone());
    let report = engine
        .sync_cycle(&store, &store, 1_000, 16)
        .await
        .unwrap();
    assert!(report.network_error.is_some());
    assert!(report.push_error.is_none());

    // Queue item must NOT have retry_count incremented or next_retry_at pushed out.
    let head = store.peek_sync_head(1_000).unwrap().unwrap();
    assert_eq!(head.retry_count, 0);
    assert_eq!(head.next_retry_at, 0);

    // Server comes back up; non-forced sync drains immediately!
    let live_url = spawn_http_mock(|req| {
        if req.contains("method=set") {
            json_http(r#"{"success":true,"data":{"object_id":"remote_n1","ver":"2"}}"#)
        } else if req.contains("SYNO.Entry.Request") {
            json_http(r#"{"success":true,"data":{"result":[
                {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":1,"notebooks":[{"object_id":"remote_nb1","title":"NB"}]}},
                {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":1,"notes":[{"object_id":"remote_n1","parent_id":"remote_nb1","title":"Title remote_n1","ver":"2"}]}},
                {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
            ]}}"#)
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;
    client.set_base_url(live_url);

    let recovered = engine
        .sync_cycle(&store, &store, 1_000, 16)
        .await
        .unwrap();
    assert_eq!(recovered.pushed_count, 1);
    assert!(recovered.network_error.is_none());
    assert!(matches!(recovered.pull, PullOutcome::Completed(_)));
    assert_eq!(store.sync_queue_len().unwrap(), 0);
}

#[tokio::test]
async fn orphaned_local_note_and_remote_1049_1048_recover_cleanly() {
    let base = spawn_http_mock(|req| {
        if req.contains("SYNO.NoteStation.Note") && req.contains("method=set") {
            if req.contains("missing_on_server") {
                return json_http(r#"{"success":false,"error":{"code":1049}}"#);
            }
            return json_http(r#"{"success":true,"data":{"object_id":"1026_OK","ver":"2"}}"#);
        }
        if req.contains("SYNO.NoteStation.Note") && req.contains("method=create") {
            if req.contains("nb_missing_remote") {
                return json_http(r#"{"success":false,"error":{"code":1048}}"#);
            }
            return json_http(r#"{"success":true,"data":{"object_id":"1026_RECREATED","ver":"1"}}"#);
        }
        if req.contains("SYNO.NoteStation.Notebook") && req.contains("method=list") {
            return json_http(
                r#"{"success":true,"data":{"total":1,"notebooks":[{"object_id":"1026_FALLBACK_NB","title":"Fallback","preset":true}]}}"#,
            );
        }
        json_http(r#"{"success":true,"data":{}}"#)
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let engine = SyncEngine::new(client);
    let store = MemorySyncVaultStore::default();

    // 1. Orphaned CreateNote (note no longer exists locally) -> completed & dropped cleanly.
    store.push_queue(SyncActionKind::CreateNote, "note_orphaned", "{}");
    let step1 = engine.push_once(&store, 100).await.unwrap();
    assert!(matches!(step1, PushStepOutcome::Pushed { .. }));
    assert_eq!(store.sync_queue_len().unwrap(), 0);

    // 2. SetNote receiving 1049 while parent notebook on create receives 1048 -> falls back to server notebook & recreates.
    store
        .save_notebook(&sample_notebook("1026_FALLBACK_NB", "Fallback"), false)
        .unwrap();
    let mut broken = sample_note("missing_on_server", "nb_missing_remote", "4");
    broken.remote_object_id = Some(ObjectId::from("missing_on_server"));
    store.save_note(&broken, false).unwrap();
    store
        .put_note_content(&broken.object_id, b"<p>recreated content</p>")
        .unwrap();
    store.push_queue(SyncActionKind::SetNote, "missing_on_server", r#"{"ver":"4"}"#);

    let step2 = engine.push_once_with_blobs(&store, &store, 100).await.unwrap();
    assert!(matches!(
        step2,
        PushStepOutcome::Pushed {
            remapped_id: Some((_, ref new_id)),
            ..
        } if new_id.as_str() == "1026_RECREATED"
    ));
    assert!(store.get_note(&ObjectId::from("1026_RECREATED")).is_ok());
    assert_eq!(
        store
            .get_note(&ObjectId::from("1026_RECREATED"))
            .unwrap()
            .parent_id
            .as_str(),
        "1026_FALLBACK_NB"
    );
}

#[tokio::test]
async fn mid_pull_attachment_drop_aborts_cleanly_and_succeeds_on_retry() {
    let drop_att = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let drop_flag = drop_att.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let df = drop_flag.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                if req.contains("method=download") {
                    if df.load(std::sync::atomic::Ordering::SeqCst) {
                        // Drop TCP socket immediately without sending HTTP response.
                        drop(sock);
                        return;
                    }
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 5\r\nConnection: close\r\n\r\nHELLO",
                        )
                        .await;
                    return;
                }
                let body = if req.contains("SYNO.Entry.Request") {
                    serde_json::json!({
                        "success": true,
                        "data": { "result": [
                            {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":1,"notebooks":[{"object_id":"nb1","title":"NB"}]}},
                            {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":1,"notes":[{"object_id":"n1","parent_id":"nb1","title":"WithAtt","ver":"2","attachment":{"f1":{"file_id":"f1","name":"a.txt"}}}]}},
                            {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                            {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                            {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
                        ]}
                    }).to_string()
                } else if req.contains("SYNO.NoteStation.Note") && req.contains("method=get") {
                    serde_json::json!({
                        "success": true,
                        "data": {
                            "object_id": "n1",
                            "parent_id": "nb1",
                            "title": "WithAtt",
                            "content": "<p>ok</p>",
                            "ver": "2",
                            "attachment": { "f1": { "file_id": "f1", "name": "a.txt" } }
                        }
                    })
                    .to_string()
                } else {
                    r#"{"success":true,"data":{}}"#.to_owned()
                };
                let _ = sock.write_all(&json_http(&body)).await;
            });
        }
    });

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(format!("http://{addr}"), verifier).unwrap();
    let engine = SyncEngine::new(client);
    let store = MemorySyncVaultStore::default();

    // First pull aborts on mid-pull attachment drop without committing n1.
    let err = engine.pull_snapshot(&store, &store).await.unwrap_err();
    assert!(err.is_network_error());
    assert!(store.get_note(&ObjectId::from("n1")).is_err());

    // Network recovers -> pull completes cleanly with attachment bytes stored.
    drop_att.store(false, std::sync::atomic::Ordering::SeqCst);
    let PullOutcome::Completed(stats) = engine.pull_snapshot(&store, &store).await.unwrap() else {
        panic!("expected PullOutcome::Completed after recovery");
    };
    assert_eq!(stats.notes_fetched, 1);
    assert_eq!(
        store.get_attachment(&ObjectId::from("f1")).unwrap(),
        b"HELLO"
    );
}

#[tokio::test]
async fn sync_with_recovery_roams_qc_and_direct_hosts_and_persists_server_info() {
    // 1. QuickConnect roaming via mock Serv.php + pingpong.cgi
    let live_nas = spawn_http_mock(|req| {
        if req.contains("pingpong") {
            json_http(r#"{"ezid":"5d41402abc4b2a76b9719d911017c592"}"#)
        } else if req.contains("SYNO.API.Info") {
            json_http(r#"{"success":true,"data":{"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4},"SYNO.Entry.Request":{"path":"entry.cgi","minVersion":1,"maxVersion":1}}}"#)
        } else if req.contains("SYNO.Entry.Request") {
            json_http(r#"{"success":true,"data":{"result":[
                {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":0,"notebooks":[]}},
                {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":0,"notes":[]}},
                {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
            ]}}"#)
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;
    let live_port: u16 = live_nas.rsplit(':').next().unwrap().parse().unwrap();

    let site_holder = Arc::new(Mutex::new(String::new()));
    let sh = site_holder.clone();
    let qc_dir = spawn_http_mock(move |req| {
        let s = sh.lock().unwrap().clone();
        if req.contains("get_site_list") {
            json_http(&serde_json::json!({ "sites": [s] }).to_string())
        } else {
            json_http(
                &serde_json::json!({
                    "errno": 0,
                    "server": { "serverID": "hello", "interface": [{ "ip": "127.0.0.1" }] },
                    "service": { "port": live_port, "ext_port": live_port }
                })
                .to_string(),
            )
        }
    })
    .await;
    let qc_site = format!("{qc_dir}/Serv.php");
    *site_holder.lock().unwrap() = qc_site.clone();
    let resolver = QuickConnectResolver::new(reqwest::Client::new()).with_endpoints(
        qc_site.clone(),
        qc_site,
        Duration::from_secs(2),
    );

    let dead_url = dead_local_url().await;
    let store = MemorySyncVaultStore::default();
    let qc_info = sample_server_info(&dead_url, true, Some("my_nas"));
    store.save_server_info(&qc_info).unwrap();

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(&dead_url, verifier).unwrap();

    let res = sync_with_recovery_and_resolver(
        &client,
        &store,
        &store,
        &store,
        &qc_info,
        SyncRunOptions {
            now_epoch: 1_000,
            max_push_steps: 16,
            force_retry: true,
        },
        Some(&resolver),
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, SyncRunOutcome::Completed);
    let expected_roamed = format!("http://127.0.0.1:{live_port}");
    assert_eq!(res.roamed_host.as_deref(), Some(expected_roamed.as_str()));
    assert_eq!(
        store.load_server_info().unwrap().unwrap().host,
        expected_roamed
    );

    // 2. Direct-host roaming from dead old IP back to direct `server_input` candidate (`http://127.0.0.1:<port>`).
    let dead_old_host = dead_local_url().await;
    let mut direct_info = sample_server_info(&dead_old_host, false, None);
    direct_info.server_input = live_nas.clone();
    store.save_server_info(&direct_info).unwrap();

    let client2 = SynoClient::new(
        &dead_old_host,
        Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None)),
    )
    .unwrap();
    let res2 = sync_with_recovery_and_resolver(
        &client2,
        &store,
        &store,
        &store,
        &direct_info,
        SyncRunOptions {
            now_epoch: 1_000,
            max_push_steps: 16,
            force_retry: true,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(res2.outcome, SyncRunOutcome::Completed);
    assert_eq!(res2.roamed_host.as_deref(), Some(live_nas.as_str()));
    assert_eq!(store.load_server_info().unwrap().unwrap().host, live_nas);
}

#[tokio::test]
async fn sync_with_recovery_handles_silent_reauth_otp_offline_drop_and_partial_push_remaps() {
    let priv_key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 512).unwrap();
    let mod_hex = hex::encode(priv_key.n().to_bytes_be());
    assert!(rsa_encrypt_b64(&mod_hex, b"pw").is_ok());

    let mode = Arc::new(Mutex::new("reauth_ok"));
    let authed_once = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mode_h = mode.clone();
    let auth_h = authed_once.clone();
    let mod_h = mod_hex.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let m = *mode_h.lock().unwrap();
            let a = auth_h.clone();
            let mh = mod_h.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                if req.contains("SYNO.API.Info") {
                    let _ = sock
                        .write_all(&json_http(r#"{"success":true,"data":{"SYNO.API.Auth":{"path":"auth.cgi","minVersion":1,"maxVersion":6},"SYNO.API.Encryption":{"path":"encryption.cgi","minVersion":1,"maxVersion":1},"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4},"SYNO.Entry.Request":{"path":"entry.cgi","minVersion":1,"maxVersion":1}}}"#))
                        .await;
                    return;
                }
                if req.contains("SYNO.API.Encryption") {
                    if m == "reauth_drop" {
                        drop(sock);
                        return;
                    }
                    let _ = sock
                        .write_all(&json_http(&format!(
                            r#"{{"success":true,"data":{{"cipherkey":"__c","public_key":"{mh}","ciphertoken":"__t","server_time":1700000000}}}}"#
                        )))
                        .await;
                    return;
                }
                if req.contains("SYNO.API.Auth") {
                    if m == "reauth_otp" {
                        let _ = sock
                            .write_all(&json_http(r#"{"success":false,"error":{"code":403}}"#))
                            .await;
                    } else {
                        a.store(true, std::sync::atomic::Ordering::SeqCst);
                        let _ = sock
                            .write_all(&json_http(
                                r#"{"success":true,"data":{"sid":"fresh_sid","did":"fresh_did","synotoken":"fresh_tok"}}"#,
                            ))
                            .await;
                    }
                    return;
                }
                if !a.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = sock
                        .write_all(&json_http(r#"{"success":false,"error":{"code":105}}"#))
                        .await;
                    return;
                }
                if req.contains("SYNO.NoteStation.Note") && req.contains("method=create") {
                    if req.contains("Second") && m == "drop_second" {
                        drop(sock);
                        return;
                    }
                    let _ = sock
                        .write_all(&json_http(
                            r#"{"success":true,"data":{"object_id":"1026_FIRST_CREATED","ver":"1"}}"#,
                        ))
                        .await;
                    return;
                }
                if req.contains("SYNO.Entry.Request") {
                    let _ = sock
                        .write_all(&json_http(r#"{"success":true,"data":{"result":[
                            {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":0,"notebooks":[]}},
                            {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":0,"notes":[]}},
                            {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                            {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                            {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
                        ]}}"#))
                        .await;
                    return;
                }
                let _ = sock.write_all(&json_http(r#"{"success":true,"data":{}}"#)).await;
            });
        }
    });

    let base = format!("http://{addr}");
    let store = MemorySyncVaultStore::default();
    let info = sample_server_info(&base, false, None);
    store.save_server_info(&info).unwrap();
    store.save_secret("scott", "secret_pw").unwrap();

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(&base, verifier).unwrap();

    // 1. Expired session -> silent re-auth refreshes tokens and completes cycle.
    let ok_res = sync_with_recovery_and_resolver(
        &client,
        &store,
        &store,
        &store,
        &info,
        SyncRunOptions {
            now_epoch: 1_000,
            max_push_steps: 16,
            force_retry: true,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(ok_res.outcome, SyncRunOutcome::Completed);
    let saved_info = store.load_server_info().unwrap().unwrap();
    assert_eq!(saved_info.sid, "fresh_sid");
    assert_eq!(saved_info.did.as_deref(), Some("fresh_did"));

    // 2. OTP required (403) during silent re-auth -> returns SyncRunOutcome::OtpRequired.
    authed_once.store(false, std::sync::atomic::Ordering::SeqCst);
    *mode.lock().unwrap() = "reauth_otp";
    let otp_res = sync_with_recovery_and_resolver(
        &client,
        &store,
        &store,
        &store,
        &info,
        SyncRunOptions {
            now_epoch: 1_000,
            max_push_steps: 16,
            force_retry: true,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(otp_res.outcome, SyncRunOutcome::OtpRequired);

    // 3. Network drop during silent re-auth -> returns SyncRunOutcome::Offline (NOT AuthRequired).
    *mode.lock().unwrap() = "reauth_drop";
    let drop_res = sync_with_recovery_and_resolver(
        &client,
        &store,
        &store,
        &store,
        &info,
        SyncRunOptions {
            now_epoch: 1_000,
            max_push_steps: 16,
            force_retry: true,
        },
        None,
    )
    .await
    .unwrap();
    assert!(matches!(drop_res.outcome, SyncRunOutcome::Offline { .. }));

    // 4. Partial push succeeds on item 1 before item 2 hits Offline -> remapped_ids preserved!
    authed_once.store(true, std::sync::atomic::Ordering::SeqCst);
    *mode.lock().unwrap() = "drop_second";
    let mut n1 = sample_note("note_first_local", "1026_NB", "");
    n1.title = "First".to_owned();
    let mut n2 = sample_note("note_second_local", "1026_NB", "");
    n2.title = "Second".to_owned();
    store.save_note(&n1, false).unwrap();
    store.save_note(&n2, false).unwrap();
    store.put_note_content(&n1.object_id, b"<p>1</p>").unwrap();
    store.put_note_content(&n2.object_id, b"<p>2</p>").unwrap();
    store.push_queue(SyncActionKind::CreateNote, "note_first_local", "{}");
    store.push_queue(SyncActionKind::CreateNote, "note_second_local", "{}");

    let partial = sync_with_recovery_and_resolver(
        &client,
        &store,
        &store,
        &store,
        &info,
        SyncRunOptions {
            now_epoch: 1_000,
            max_push_steps: 16,
            force_retry: true,
        },
        None,
    )
    .await
    .unwrap();
    assert!(matches!(partial.outcome, SyncRunOutcome::Offline { .. }));
    assert_eq!(partial.pushed_count, 1);
    assert_eq!(
        partial.remapped_ids,
        vec![(
            ObjectId::from("note_first_local"),
            ObjectId::from("1026_FIRST_CREATED")
        )]
    );
    assert_eq!(partial.remaining_pending, 1);
}

#[tokio::test]
async fn expired_session_during_pull_with_rejected_push_reauthenticates_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let priv_key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 512).unwrap();
    let mod_hex = hex::encode(priv_key.n().to_bytes_be());
    let logins = Arc::new(AtomicUsize::new(0));
    let logins_h = logins.clone();
    let base = spawn_http_mock(move |req| {
        if req.contains("SYNO.API.Info") {
            json_http(r#"{"success":true,"data":{"SYNO.API.Auth":{"path":"auth.cgi","minVersion":1,"maxVersion":6},"SYNO.API.Encryption":{"path":"encryption.cgi","minVersion":1,"maxVersion":1},"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4}}}"#)
        } else if req.contains("SYNO.API.Encryption") {
            json_http(&format!(
                r#"{{"success":true,"data":{{"cipherkey":"__c","public_key":"{mod_hex}","ciphertoken":"__t","server_time":1700000000}}}}"#
            ))
        } else if req.contains("SYNO.API.Auth") {
            logins_h.fetch_add(1, Ordering::SeqCst);
            json_http(r#"{"success":true,"data":{"sid":"fresh_sid","did":"fresh_did","synotoken":"t"}}"#)
        } else if req.contains("method=set") {
            json_http(r#"{"success":false,"error":{"code":1028}}"#)
        } else {
            json_http(r#"{"success":false,"error":{"code":105}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(ds_storage::FsBlobStore::new(tmp.path()).unwrap());
    let store = ds_storage::SqliteNoteStore::open(tmp.path().join("reauth.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    let note = sample_note("1026_denied", "1026_NB", "1");
    store.save_note(&note, false).unwrap();
    store.save_note(&note, true).unwrap();
    let vault = MemorySyncVaultStore::default();
    vault.save_secret("scott", "secret_pw").unwrap();
    let info = sample_server_info(&base, false, None);
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(&base, verifier).unwrap();

    let res = sync_with_recovery_and_resolver(
        &client,
        &store,
        blobs.as_ref(),
        &vault,
        &info,
        SyncRunOptions {
            now_epoch: 1_000,
            max_push_steps: 16,
            force_retry: true,
        },
        None,
    )
    .await
    .unwrap();
    // The server rejects the fresh session as well, so the run must stop after one login.
    assert_eq!(res.outcome, SyncRunOutcome::AuthRequired);
    assert_eq!(logins.load(Ordering::SeqCst), 1);
    assert_eq!(res.remaining_pending, 1);
}
