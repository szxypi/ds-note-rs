//! NAS compatibility regression tests for `ds-sync`:
//! DSM 7 Auth v7 + `X-SYNO-TOKEN`, incremental attachments, Share ACL RPCs, and pull pagination.

#![forbid(unsafe_code)]

use ds_sync::api::SynoClient;
use ds_sync::auth::{AuthOutcome, AuthService, LoginRequest};
use ds_sync::endpoints::{NoteApi, ShareApi};
use ds_sync::engine::{PullOutcome, PushStepOutcome, SyncEngine};
use ds_sync::tls::{MemoryPinStore, TofuCertVerifier};
use ds_types::{
    Attachment, BlobStore, Note, NoteSortBy, NoteStore, NoteSummary, Notebook, ObjectId,
    OwnerInfo, PermissionLevel, SearchQuery, Shortcut, SmartNotebook, SortDirection, StorageError,
    SyncActionKind, SyncQueueItem, Tag, Todo, UserSetting,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct CompatStore {
    notebooks: Mutex<Vec<Notebook>>,
    notes: Mutex<HashMap<String, Note>>,
    queue: Mutex<Vec<SyncQueueItem>>,
    blobs: Mutex<HashMap<String, Vec<u8>>>,
}

impl NoteStore for CompatStore {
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
    fn delete_note(&self, id: &ObjectId, _: bool, _: bool) -> Result<(), StorageError> {
        self.notes.lock().unwrap().remove(id.as_str());
        Ok(())
    }
    fn restore_note(&self, _: &ObjectId, _: bool) -> Result<(), StorageError> { Ok(()) }
    fn search_notes(&self, _: &SearchQuery) -> Result<Vec<NoteSummary>, StorageError> { Ok(vec![]) }
    fn list_tags(&self) -> Result<Vec<Tag>, StorageError> { Ok(vec![]) }
    fn list_shortcuts(&self) -> Result<Vec<Shortcut>, StorageError> { Ok(vec![]) }
    fn list_smart_notebooks(&self) -> Result<Vec<SmartNotebook>, StorageError> { Ok(vec![]) }
    fn list_todos(&self) -> Result<Vec<Todo>, StorageError> { Ok(vec![]) }
    fn save_todo(&self, _: &Todo, _: bool) -> Result<(), StorageError> { Ok(()) }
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
    fn mark_sync_retry(&self, _: i64, _: i64, _: &str) -> Result<(), StorageError> { Ok(()) }
    fn complete_sync_item(&self, qid: i64) -> Result<(), StorageError> {
        self.queue.lock().unwrap().retain(|i| i.id != qid);
        Ok(())
    }
    fn remap_local_id(&self, _: &ObjectId, _: &ObjectId) -> Result<usize, StorageError> { Ok(0) }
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
        _: &[Tag],
        _: &[Shortcut],
        _: &[SmartNotebook],
        _: &[Todo],
        _: &[ObjectId],
    ) -> Result<(), StorageError> {
        *self.notebooks.lock().unwrap() = notebooks.to_vec();
        let mut nmap = self.notes.lock().unwrap();
        for n in notes {
            nmap.insert(n.object_id.as_str().to_owned(), n.clone());
        }
        Ok(())
    }
    fn load_settings(&self) -> Result<UserSetting, StorageError> { Ok(UserSetting::default()) }
    fn save_settings(&self, _: &UserSetting) -> Result<(), StorageError> { Ok(()) }
}

impl BlobStore for CompatStore {
    fn put_note_content(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> { Ok(String::new()) }
    fn get_note_content(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> { Ok(vec![]) }
    fn delete_note_blobs(&self, _: &ObjectId) -> Result<(), StorageError> { Ok(()) }
    fn put_attachment(&self, f: &ObjectId, b: &[u8]) -> Result<String, StorageError> {
        self.blobs.lock().unwrap().insert(f.as_str().to_owned(), b.to_vec());
        Ok(format!("att/{}.bin", f.as_str()))
    }
    fn get_attachment(&self, f: &ObjectId) -> Result<Vec<u8>, StorageError> {
        self.blobs.lock().unwrap().get(f.as_str()).cloned().ok_or_else(|| StorageError::NotFound(f.to_string()))
    }
    fn put_thumb(&self, _: &ObjectId, _: &[u8]) -> Result<String, StorageError> { Ok(String::new()) }
    fn get_thumb(&self, _: &ObjectId) -> Result<Vec<u8>, StorageError> { Ok(vec![]) }
}

async fn spawn_compat_mock(
    handler: impl Fn(&str) -> (&'static str, Vec<u8>) + Send + Sync + 'static,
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
                let mut content_len = None;
                let mut header_end = None;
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
                let (ct, body) = h(&req);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
            });
        }
    });
    format!("http://{addr}")
}

fn new_client(url: &str) -> SynoClient {
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::default()), None));
    SynoClient::new(url, verifier).unwrap()
}

#[tokio::test]
async fn dsm7_auth_v6_device_token_and_synotoken_csrf_header() {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_clone = seen.clone();
    let url = spawn_compat_mock(move |req| {
        seen_clone.lock().unwrap().push(req.to_owned());
        let body = if req.contains("SYNO.API.Info") {
            r#"{"success":true,"data":{"SYNO.API.Auth":{"path":"entry.cgi","minVersion":1,"maxVersion":7}}}"#
        } else if req.contains("SYNO.API.Encryption") {
            let priv_k = rsa::RsaPrivateKey::new(&mut rand::rngs::OsRng, 512).unwrap();
            let mod_hex = hex::encode(rsa::traits::PublicKeyParts::n(&priv_k).to_bytes_be());
            return ("application/json", serde_json::json!({
                "success": true,
                "data": {"cipherkey":"__k","ciphertoken":"__t","public_key":mod_hex,"server_time":1700000000}
            }).to_string().into_bytes());
        } else if req.contains("SYNO.API.Auth") {
            r#"{"success":true,"data":{"sid":"sid-dsm7","did":"did-7","synotoken":"csrf-tok-999"}}"#
        } else if req.contains("method=download") {
            return ("application/octet-stream", b"PNGDATA".to_vec());
        } else {
            r#"{"success":true,"data":{}}"#
        };
        ("application/json", body.as_bytes().to_vec())
    }).await;

    let client = new_client(&url);
    // 1. Initial non-OTP login: must cap at version=6, enable_syno_token=yes, and NOT send enable_device_token
    let out = AuthService.login(&client, &LoginRequest {
        account: "scott".into(), password: "secret".into(), otp_code: None, trust_device: true, device_id: None,
    }).await.unwrap();
    let AuthOutcome::Authenticated(tok) = out else { panic!("expected authenticated"); };
    assert_eq!(tok.login_version, 6);
    assert_eq!(tok.syno_token.as_deref(), Some("csrf-tok-999"));

    // 2. OTP login with trust_device=true: must send otp_code, enable_device_token=yes, and device_name
    AuthService.login(&client, &LoginRequest {
        account: "scott".into(), password: "secret".into(), otp_code: Some("123456".into()), trust_device: true, device_id: None,
    }).await.unwrap();

    // 3. Re-login with trusted device_id: must send device_id and device_name
    AuthService.login(&client, &LoginRequest {
        account: "scott".into(), password: "secret".into(), otp_code: None, trust_device: false, device_id: Some("did-7".into()),
    }).await.unwrap();

    let mut note = sample_note("n_csrf");
    NoteApi.set(&client, &note, true).await.unwrap();
    NoteApi.set_with_files(&client, &note, true, vec![("f_new".into(), "a.png".into(), b"img".to_vec())]).await.unwrap();
    let dl = NoteApi.download(&client, "n_csrf", "att1").await.unwrap();
    assert_eq!(dl, b"PNGDATA");
    note.title.clear();

    let log = seen.lock().unwrap();
    let auth_reqs: Vec<&String> = log
        .iter()
        .filter(|r| r.contains("SYNO.API.Auth") && r.contains("method=login"))
        .collect();
    assert_eq!(auth_reqs.len(), 3);
    assert!(
        auth_reqs[0].contains("version=6")
            && auth_reqs[0].contains("enable_syno_token=yes")
            && !auth_reqs[0].contains("enable_device_token"),
        "initial login must not send enable_device_token: {}",
        auth_reqs[0]
    );
    assert!(
        auth_reqs[1].contains("otp_code=123456")
            && auth_reqs[1].contains("enable_device_token=yes")
            && auth_reqs[1].contains("device_name=DS+Note+RS"),
        "OTP trusted login missing device_name/enable_device_token: {}",
        auth_reqs[1]
    );
    assert!(
        auth_reqs[2].contains("device_id=did-7")
            && auth_reqs[2].contains("device_name=DS+Note+RS"),
        "device_id login missing device_name: {}",
        auth_reqs[2]
    );
    for api_req in log.iter().filter(|r| r.contains("SYNO.NoteStation.Note")) {
        assert!(api_req.to_ascii_lowercase().contains("x-syno-token: csrf-tok-999"));
    }
}

#[tokio::test]
async fn incremental_attachment_upload_and_delete_protocol() {
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let req_clone = requests.clone();
    let url = spawn_compat_mock(move |req| {
        req_clone.lock().unwrap().push(req.to_owned());
        ("application/json", r#"{"success":true,"data":[{"object_id":"n1","ver":"5"}]}"#.as_bytes().to_vec())
    }).await;

    let client = new_client(&url);
    let mut note = sample_note("n1");
    note.attachments.insert("old_key".into(), Attachment {
        file_id: ObjectId::from("remote_old"), remote_file_id: Some(ObjectId::from("remote_old")),
        parent_id: ObjectId::from("n1"), md5: "m1".into(), path: String::new(),
        filename: "old.png".into(), size: 3, width: 10, height: 10, mime_type: "image/png".into(),
        ctime: 1, ref_id: Some("r_old".into()), pdf_ref: None, url: None, progress: 100, encrypt: false, extra: None,
    });
    note.attachments.insert("new_key".into(), Attachment {
        file_id: ObjectId::from("f_local_2"), remote_file_id: None,
        parent_id: ObjectId::from("n1"), md5: String::new(), path: String::new(),
        filename: "new.png".into(), size: 4, width: 20, height: 20, mime_type: "image/png".into(),
        ctime: 2, ref_id: Some("r_new".into()), pdf_ref: None, url: None, progress: 0, encrypt: false, extra: None,
    });

    let store = CompatStore::default();
    store.save_note(&note, false).unwrap();
    store.put_attachment(&ObjectId::from("remote_old"), b"OLD").unwrap();
    store.put_attachment(&ObjectId::from("f_local_2"), b"NEW!").unwrap();
    store.enqueue_sync(&SyncQueueItem {
        id: 1, action: SyncActionKind::SetNoteWithFile, source_id: ObjectId::from("n1"),
        payload_json: serde_json::json!({ "deleted_attachments": ["remote_del_9"] }).to_string(),
        ctime: 10, retry_count: 0, next_retry_at: 0, last_error: None,
    }).unwrap();

    let engine = SyncEngine::new(client.clone());
    assert!(matches!(engine.push_once_with_blobs(&store, &store, 20).await.unwrap(), PushStepOutcome::Pushed { .. }));

    // Delete-only SetNote (no files) must still include action=delete
    NoteApi.set_with_attachment_ops(&client, &sample_note("n1"), true, vec![], &["remote_del_10".into()]).await.unwrap();

    let log = requests.lock().unwrap();
    let mp = &log[0];
    assert!(mp.contains("name=\"new_key\""));
    assert!(!mp.contains("name=\"old_key\""));
    assert!(mp.contains("\"action\":\"create\"") && mp.contains("\"name\":\"new_key\""));
    assert!(mp.contains("\"action\":\"delete\"") && mp.contains("\"file_id\":\"remote_del_9\""));
    assert!(!mp.contains("\"name\":\"old_key\""));

    let del_only = &log[1];
    assert!(del_only.contains("attachment=") && del_only.contains("remote_del_10") && del_only.contains("delete"));
}

#[tokio::test]
async fn share_api_permission_user_group_and_paginated_pull_with_loop_guard() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let calls_clone = calls.clone();
    let url = spawn_compat_mock(move |req| {
        calls_clone.lock().unwrap().push(req.to_owned());
        if req.contains("SYNO.NoteStation.Permission.User")
            || req.contains("SYNO.NoteStation.Permission.Group")
        {
            return ("application/json", r#"{"success":true,"data":{}}"#.as_bytes().to_vec());
        }
        if req.contains("SYNO.NoteStation.Permission") {
            return ("application/json", serde_json::json!({
                "success": true,
                "data": { "public": {"perm":"ro"}, "dsm_user": {"alice":{"perm":"rw"}} }
            }).to_string().into_bytes());
        }
        if req.contains("SYNO.Entry.Request") {
            let body = serde_json::json!({
                "success": true,
                "data": { "result": [
                    {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":1,"notebooks":[{"object_id":"nb1","title":"NB"}]}},
                    {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":4,"notes":[
                        {"object_id":"n1","parent_id":"nb1","title":"One","ver":"1"},
                        {"object_id":"n2","parent_id":"nb1","title":"Two","ver":"1"}
                    ]}},
                    {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                    {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                    {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
                ]}
            });
            return ("application/json", body.to_string().into_bytes());
        }
        if req.contains("method=list") && req.contains("offset=2") {
            let body = serde_json::json!({
                "success": true,
                "data": { "total": 4, "notes": [
                    {"object_id":"n3","parent_id":"nb1","title":"Three","ver":"1"},
                    {"object_id":"n4","parent_id":"nb1","title":"Four","ver":"1"}
                ]}
            });
            return ("application/json", body.to_string().into_bytes());
        }
        if req.contains("method=get") {
            let id = ["n1", "n2", "n3", "n4"].into_iter().find(|i| req.contains(i)).unwrap_or("n1");
            return ("application/json", serde_json::json!({
                "success": true,
                "data": { "object_id": id, "parent_id": "nb1", "title": id, "content": "<p>ok</p>", "ver": "1" }
            }).to_string().into_bytes());
        }
        ("application/json", r#"{"success":true,"data":{}}"#.as_bytes().to_vec())
    }).await;

    let client = new_client(&url);
    let perm = ShareApi.get_permission(&client, "n1").await.unwrap();
    assert_eq!(perm["dsm_user"]["alice"]["perm"], "rw");
    ShareApi.set_user_perm(&client, "n1", "alice", PermissionLevel::Rw).await.unwrap();
    ShareApi.set_group_perm(&client, "n1", "admins", PermissionLevel::Ro).await.unwrap();
    ShareApi.delete_group_perm(&client, "n1", "admins").await.unwrap();

    let store = CompatStore::default();
    let engine = SyncEngine::new(client);
    let PullOutcome::Completed(stats) = engine.pull_snapshot(&store, &store).await.unwrap() else {
        panic!("expected completed pull");
    };
    assert_eq!(stats.notes_seen, 4);
    assert_eq!(stats.notes_fetched, 4);

    // Loop guard: server ignores offset and keeps returning same IDs -> terminates cleanly
    let guard_url = spawn_compat_mock(|req| {
        let v = if req.contains("SYNO.Entry.Request") {
            serde_json::json!({
                "success": true,
                "data": { "result": [
                    {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":1,"notebooks":[{"object_id":"nb1","title":"NB"}]}},
                    {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":50,"notes":[{"object_id":"n1","parent_id":"nb1","title":"One","ver":"1"}]}},
                    {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                    {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                    {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
                ]}
            })
        } else if req.contains("method=list") {
            serde_json::json!({ "success": true, "data": { "total": 50, "notes": [{"object_id":"n1","parent_id":"nb1","title":"One","ver":"1"}] } })
        } else {
            serde_json::json!({ "success": true, "data": { "object_id":"n1","parent_id":"nb1","title":"One","content":"<p>x</p>","ver":"1" } })
        };
        ("application/json", v.to_string().into_bytes())
    }).await;
    let guard_store = CompatStore::default();
    let guard_out = SyncEngine::new(new_client(&guard_url)).pull_snapshot(&guard_store, &guard_store).await.unwrap();
    assert!(matches!(guard_out, PullOutcome::Completed(s) if s.notes_seen == 1));
}

fn parse_form_body(req: &str) -> HashMap<String, String> {
    let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    let mut map = HashMap::new();
    for pair in body.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (from_hex(bytes[i + 1]), from_hex(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[tokio::test]
async fn shortcut_set_and_delete_send_synology_wire_params() {
    let requests = Arc::new(Mutex::new(Vec::<HashMap<String, String>>::new()));
    let req_clone = requests.clone();
    let req_count = Arc::new(Mutex::new(0usize));
    let count_clone = req_count.clone();
    let url = spawn_compat_mock(move |req| {
        let form = parse_form_body(req);
        req_clone.lock().unwrap().push(form);
        let mut idx = count_clone.lock().unwrap();
        *idx += 1;
        // Return DSM code 114 (NotFound) on the final delete to verify it is tolerated.
        if *idx == 6 {
            return (
                "application/json",
                br#"{"success":false,"error":{"code":114,"errors":{"synodrive":0}}}"#.to_vec(),
            );
        }
        ("application/json", br#"{"success":true,"data":{}}"#.to_vec())
    })
    .await;

    let store = CompatStore::default();
    let items = [
        (
            1,
            SyncActionKind::SetShortcut,
            "1036_NOTE1",
            serde_json::json!({
                "ref_object_id": "1036_NOTE1",
                "owner": 1036,
                "owner_name": "note",
                "category": "note",
                "title": "账号和密码"
            }),
        ),
        (
            2,
            SyncActionKind::SetShortcut,
            "work@1036",
            serde_json::json!({
                "ref_object_id": "work@1036",
                "owner": 1036,
                "owner_name": "note",
                "category": "tag",
                "title": "work"
            }),
        ),
        (
            3,
            SyncActionKind::SetShortcut,
            "proj#1036",
            serde_json::json!({
                "ref_object_id": "proj#1036",
                "owner": 1036,
                "owner_name": "note",
                "category": "stack",
                "title": "proj"
            }),
        ),
        (
            4,
            SyncActionKind::DeleteShortcut,
            "1036_NOTE1",
            serde_json::json!({
                "ref_object_id": "1036_NOTE1",
                "category": "note"
            }),
        ),
        (
            5,
            SyncActionKind::DeleteShortcut,
            "work@1036",
            serde_json::json!({
                "ref_object_id": "work@1036"
            }),
        ),
        (
            6,
            SyncActionKind::DeleteShortcut,
            "1036_GONE",
            serde_json::json!({
                "ref_object_id": "1036_GONE",
                "category": "note"
            }),
        ),
    ];
    for (id, action, src, payload) in items {
        store
            .enqueue_sync(&SyncQueueItem {
                id,
                action,
                source_id: ObjectId::from(src),
                payload_json: payload.to_string(),
                ctime: id,
                retry_count: 0,
                next_retry_at: 0,
                last_error: None,
            })
            .unwrap();
    }

    let engine = SyncEngine::new(new_client(&url));
    for _ in 0..6 {
        let out = engine.push_once(&store, 100).await.unwrap();
        assert!(
            matches!(out, PushStepOutcome::Pushed { .. }),
            "expected Pushed, got {out:?}"
        );
    }
    assert!(store.peek_sync_head(i64::MAX).unwrap().is_none());

    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 6);
    let expected = [
        ("set", "object_id", r#"["1036_NOTE1"]"#),
        ("set", "tag_id", r#"["work@1036"]"#),
        ("set", "stack_id", r#"["proj#1036"]"#),
        ("delete", "object_id", r#"["1036_NOTE1"]"#),
        ("delete", "tag_id", r#"["work@1036"]"#),
        ("delete", "object_id", r#"["1036_GONE"]"#),
    ];
    for (form, (method, key, val)) in log.iter().zip(expected.iter()) {
        assert_eq!(form.get("api").map(String::as_str), Some("SYNO.NoteStation.Shortcut"));
        assert_eq!(form.get("version").map(String::as_str), Some("1"));
        assert_eq!(form.get("method").map(String::as_str), Some(*method));
        assert_eq!(form.get(*key).map(String::as_str), Some(*val));
        assert!(!form.contains_key("id"), "unexpected id param: {form:?}");
        assert!(!form.contains_key("category"), "unexpected category param: {form:?}");
        assert!(!form.contains_key("title"), "unexpected title param: {form:?}");
    }
}

fn sample_note(id: &str) -> Note {
    Note {
        object_id: ObjectId::from(id), remote_object_id: Some(ObjectId::from(id)),
        parent_id: ObjectId::from("nb1"), title: "T".into(), brief: "B".into(), content: "<p>B</p>".into(),
        thumb: None, thumb_path: None, thumb_url: None, source_url: None, latitude: None, longitude: None,
        location: None, owner: OwnerInfo { uid: 1024, display_name: "scott".into() }, commit_msg: None,
        acl: None, perm: PermissionLevel::Rw, ver: "1".into(), mtime: 10, ctime: 10, recycle: false,
        encrypt: false, token: None, individual_joined: false, individual_shared: false,
        archive: false, empty: false, tags: vec![], attachments: BTreeMap::new(),
    }
}
