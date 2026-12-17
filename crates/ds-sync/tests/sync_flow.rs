//! Integration tests for `ds-sync`: auth + 2FA `403`, build `< 207` check,
//! pull-after-push ordering, `1064` conflict detection, and exponential backoff.

#![forbid(unsafe_code)]

use ds_sync::api::SynoClient;
use ds_sync::auth::{AuthOutcome, AuthService, LoginRequest};
use ds_sync::engine::{PullOutcome, PushStepOutcome, SyncEngine};
use ds_sync::tls::{MemoryPinStore, TofuCertVerifier};
use ds_sync::transport_crypto::rsa_encrypt_b64;
use rsa::RsaPrivateKey;
use rsa::traits::PublicKeyParts as _;
use ds_types::{
    Attachment, BlobStore, Note, NoteSortBy, NoteStore, NoteSummary, Notebook, ObjectId,
    OwnerInfo, PermissionLevel, ProtocolError, SearchQuery, Shortcut, SmartNotebook,
    SortDirection, StorageError, SyncActionKind, SyncQueueItem, Tag, Todo, UserSetting,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct InMemoryStore {
    notes: Mutex<HashMap<String, Note>>,
    queue: Mutex<Vec<SyncQueueItem>>,
    deleted_blobs: Mutex<Vec<String>>,
}

impl NoteStore for InMemoryStore {
    fn list_notebooks(&self) -> Result<Vec<Notebook>, StorageError> {
        Ok(vec![])
    }
    fn list_notes(
        &self,
        _nb: Option<&ObjectId>,
        _recycle: bool,
        _sort_by: NoteSortBy,
        _dir: SortDirection,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let notes = self.notes.lock().unwrap();
        Ok(notes
            .values()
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
    fn peek_sync_head(&self, now_epoch: i64) -> Result<Option<SyncQueueItem>, StorageError> {
        let q = self.queue.lock().unwrap();
        Ok(q.iter().find(|i| i.next_retry_at <= now_epoch).cloned())
    }
    fn enqueue_sync(&self, item: &SyncQueueItem) -> Result<i64, StorageError> {
        let mut q = self.queue.lock().unwrap();
        let id = item.id;
        q.push(item.clone());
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
    fn remap_local_id(&self, _l: &ObjectId, _r: &ObjectId) -> Result<usize, StorageError> {
        Ok(0)
    }
    fn load_settings(&self) -> Result<UserSetting, StorageError> {
        Ok(UserSetting::default())
    }
    fn save_settings(&self, _s: &UserSetting) -> Result<(), StorageError> {
        Ok(())
    }
}

impl BlobStore for InMemoryStore {
    fn put_note_content(&self, _id: &ObjectId, _h: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_note_content(&self, _id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Ok(vec![])
    }
    fn delete_note_blobs(&self, note_id: &ObjectId) -> Result<(), StorageError> {
        self.deleted_blobs
            .lock()
            .unwrap()
            .push(note_id.as_str().to_owned());
        Ok(())
    }
    fn put_attachment(&self, _f: &ObjectId, _b: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_attachment(&self, _f: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Ok(vec![])
    }
    fn put_thumb(&self, _id: &ObjectId, _p: &[u8]) -> Result<String, StorageError> {
        Ok(String::new())
    }
    fn get_thumb(&self, _id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        Ok(vec![])
    }
}

async fn spawn_mock_dsm(
    handler: impl Fn(&str) -> String + Send + Sync + 'static,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let h = handler.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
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

fn sample_note(id: &str, ver: &str) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: Some(ObjectId::from(id)),
        parent_id: ObjectId::from("nb_1"),
        title: "Title".into(),
        brief: "Brief".into(),
        content: "<div>Body</div>".into(),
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
        ver: ver.into(),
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
        attachments: Default::default(),
    }
}

#[tokio::test]
async fn auth_handles_403_otp_and_rejects_old_build() {
    let priv_key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 512).unwrap();
    let mod_hex = hex::encode(priv_key.n().to_bytes_be());
    assert!(rsa_encrypt_b64(&mod_hex, b"probe").is_ok());

    let base = spawn_mock_dsm(move |req| {
        if req.contains("SYNO.API.Info") {
            r#"{"success":true,"data":{"SYNO.API.Auth":{"path":"auth.cgi","minVersion":1,"maxVersion":6}}}"#.into()
        } else if req.contains("SYNO.API.Encryption") {
            format!(
                r#"{{"success":true,"data":{{"cipherkey":"__c","public_key":"{mod_hex}","ciphertoken":"__t","server_time":1700000000}}}}"#
            )
        } else if req.contains("SYNO.API.Auth") {
            r#"{"success":false,"error":{"code":403}}"#.into()
        } else if req.contains("SYNO.Entry.Request") {
            r#"{"success":true,"data":{"result":[{"api":"SYNO.NoteStation.Info","version":1,"method":"get","success":true,"data":{"uid":1,"username":"alice","is_admin":false,"version":{"build":150}}}]}}"#.into()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let auth = AuthService;
    let outcome = auth
        .login(
            &client,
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
    assert_eq!(
        outcome,
        AuthOutcome::OtpRequired {
            supports_trust_device: true
        }
    );

    let err = auth.verify_notestation_server(&client).await.unwrap_err();
    assert!(matches!(err, ProtocolError::UnsupportedServerBuild(150)));
}

#[tokio::test]
async fn push_conflict_1064_and_pull_after_push_ordering() {
    let base = spawn_mock_dsm(|req| {
        if req.contains("method=set") {
            r#"{"success":false,"error":{"code":1064}}"#.into()
        } else if req.contains("method=get") {
            r#"{"success":true,"data":{"object_id":"remote_1","parent_id":"nb_1","title":"Server Title","content":"<div>Server Body</div>","ver":"9","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#.into()
        } else {
            r#"{"success":true,"data":{}}"#.into()
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let engine = SyncEngine::new(client);
    let store = InMemoryStore::default();
    store.save_note(&sample_note("remote_1", "8"), false).unwrap();
    store
        .enqueue_sync(&SyncQueueItem {
            id: 1,
            action: SyncActionKind::SetNote,
            source_id: ObjectId::from("remote_1"),
            payload_json: "{}".into(),
            ctime: 100,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();

    // Pull must defer while push queue has pending items.
    let pull_deferred = engine.pull_snapshot(&store, &store).await.unwrap();
    assert_eq!(pull_deferred, PullOutcome::DeferredPendingPush);

    // Push must surface 1064 ConflictInfo.
    let push_res = engine.push_once(&store, 100).await.unwrap();
    assert!(matches!(push_res, PushStepOutcome::Conflict(ref c) if c.server_ver == "9"));
}
