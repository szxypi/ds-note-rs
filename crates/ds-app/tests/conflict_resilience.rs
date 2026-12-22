//! Integration tests for conflict avoidance, 3-way auto-merge, revision-guarded push
//! completion, non-blocking batch quarantine, post-push `ver` fallback, and sync lease.

#![forbid(unsafe_code)]

use ds_storage::{FsBlobStore, SqliteNoteStore};
use ds_sync::api::SynoClient;
use ds_sync::engine::{PullOutcome, SyncEngine};
use ds_sync::recovery::{SyncRunOptions, SyncRunOutcome, sync_with_recovery};
use ds_sync::tls::{MemoryPinStore, TofuCertVerifier};
use ds_types::{
    Note, NoteStore, NoteSyncBase, Notebook, ObjectId, OwnerInfo, PermissionLevel, ServerInfo,
    TlsPinRecord, VaultStore,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct MemoryVault {
    info: Mutex<Option<ServerInfo>>,
}

impl VaultStore for MemoryVault {
    fn save_server_info(&self, info: &ServerInfo) -> Result<(), ds_types::StorageError> {
        *self.info.lock().unwrap() = Some(info.clone());
        Ok(())
    }
    fn load_server_info(&self) -> Result<Option<ServerInfo>, ds_types::StorageError> {
        Ok(self.info.lock().unwrap().clone())
    }
    fn clear_session(&self) -> Result<(), ds_types::StorageError> {
        *self.info.lock().unwrap() = None;
        Ok(())
    }
    fn save_secret(&self, _: &str, _: &str) -> Result<(), ds_types::StorageError> {
        Ok(())
    }
    fn load_secret(&self, _: &str) -> Result<Option<String>, ds_types::StorageError> {
        Ok(None)
    }
    fn save_tls_pin(&self, _: &TlsPinRecord) -> Result<(), ds_types::StorageError> {
        Ok(())
    }
    fn load_tls_pin(&self, _: &str) -> Result<Option<TlsPinRecord>, ds_types::StorageError> {
        Ok(None)
    }
}

fn json_http(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
    .into_bytes()
}

fn empty_compound_pull() -> String {
    compound_pull_with_notes(&[])
}

fn compound_pull_with_notes(notes: &[(&str, &str, &str)]) -> String {
    let notes_json: Vec<serde_json::Value> = notes
        .iter()
        .map(|(id, title, ver)| {
            serde_json::json!({
                "object_id": id,
                "parent_id": "1026_NB_1",
                "title": title,
                "ver": ver,
            })
        })
        .collect();
    serde_json::json!({
        "success": true,
        "data": {
            "result": [
                {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":1,"notebooks":[{"object_id":"1026_NB_1","title":"Main"}]}},
                {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":notes_json.len(),"notes":notes_json}},
                {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
            ]
        }
    })
    .to_string()
}

async fn spawn_mock_nas<F>(handler: F) -> String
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
                let req = String::from_utf8_lossy(&buf).into_owned();
                let resp = h(&req);
                let _ = sock.write_all(&resp).await;
            });
        }
    });
    format!("http://{addr}")
}

fn req_has_ver(req: &str, ver: &str) -> bool {
    req.contains(&format!("ver=%22{ver}%22"))
        || req.contains(&format!("ver={ver}&"))
        || req.ends_with(&format!("ver={ver}"))
        || req.contains(&format!("\"ver\":\"{ver}\""))
}

fn sample_nb() -> Notebook {
    Notebook {
        object_id: ObjectId::from("1026_NB_1"),
        remote_object_id: Some(ObjectId::from("1026_NB_1")),
        title: "Main".to_owned(),
        owner: OwnerInfo {
            uid: 1024,
            display_name: "scott".to_owned(),
        },
        acl: None,
        ver: "1".to_owned(),
        mtime: 100,
        ctime: 100,
        preset: true,
        stack: None,
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    }
}

fn sample_note(id: &str, title: &str, content: &str, ver: &str) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: Some(ObjectId::from(id)),
        parent_id: ObjectId::from("1026_NB_1"),
        title: title.to_owned(),
        brief: String::new(),
        content: content.to_owned(),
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
        tags: Vec::new(),
        attachments: BTreeMap::new(),
    }
}

fn make_client(base_url: String) -> SynoClient {
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    SynoClient::new(base_url, verifier).unwrap()
}

#[tokio::test]
async fn idempotent_1064_identical_note_auto_adopts_server_ver_without_conflict() {
    let base = spawn_mock_nas(|req| {
        if req.contains("method=set") {
            json_http(r#"{"success":false,"error":{"code":1064}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_EQ","parent_id":"1026_NB_1","title":"Same","content":"<p>Body</p>","ver":"12","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_EQ", "Same", "12")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("eq.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();
    let note = sample_note("1026_EQ", "Same", "<p>Body</p>\r\n", "11");
    store.save_note(&note, false).unwrap();
    store.save_note(&note, true).unwrap();

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    assert_eq!(report.pushed_count, 1);
    assert!(report.conflicts.is_empty());
    assert_eq!(store.sync_queue_len().unwrap(), 0);
    assert_eq!(store.get_note(&note.object_id).unwrap().ver, "12");
}

#[tokio::test]
async fn three_way_auto_merge_batch_tags_vs_server_body_edit_succeeds_without_conflict() {
    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let merged_reqs = Arc::new(Mutex::new(Vec::<String>::new()));
    let mr = merged_reqs.clone();
    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return json_http(r#"{"success":false,"error":{"code":1064}}"#);
            }
            mr.lock().unwrap().push(req.to_owned());
            json_http(r#"{"success":true,"data":{"object_id":"1026_MERGE","ver":"13"}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_MERGE","parent_id":"1026_NB_1","title":"Doc","content":"<p>Server Edited</p>","tag":["srv-tag"],"ver":"12","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_MERGE", "Doc", "13")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("merge.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let mut base_note = sample_note("1026_MERGE", "Doc", "<p>Original</p>", "11");
    base_note.tags = vec!["old".to_owned()];
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();

    let mut local_note = base_note.clone();
    local_note.tags.push("ai-tag".to_owned());
    store.save_note(&local_note, true).unwrap();

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    assert_eq!(report.pushed_count, 1);
    assert!(report.conflicts.is_empty());
    assert_eq!(report.auto_merged_notes, vec![ObjectId::from("1026_MERGE")]);
    assert_eq!(set_calls.load(Ordering::SeqCst), 2);
    let reqs = merged_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].contains("Server+Edited") || reqs[0].contains("Server%20Edited"));
    assert!(reqs[0].contains("ai-tag"));

    let saved = store.get_note(&local_note.object_id).unwrap();
    assert_eq!(saved.ver, "13");
    assert_eq!(saved.content, "<p>Server Edited</p>");
    assert!(saved.tags.contains(&"srv-tag".to_owned()));
    assert!(saved.tags.contains(&"ai-tag".to_owned()));
}

#[tokio::test]
async fn encrypted_note_1064_never_auto_merges_and_quarantines() {
    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            sc.fetch_add(1, Ordering::SeqCst);
            json_http(r#"{"success":false,"error":{"code":1064}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_ENC","parent_id":"1026_NB_1","title":"Secret","content":"U2FsdGVkX1servercipher","ver":"5","mtime":200,"ctime":100,"recycle":false,"encrypt":true}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_ENC", "Secret", "5")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("enc.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let mut base_note = sample_note("1026_ENC", "Secret", "U2FsdGVkX1basecipher", "4");
    base_note.encrypt = true;
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();

    let mut local_note = base_note.clone();
    local_note.tags.push("tag-local".to_owned());
    store.save_note(&local_note, true).unwrap();

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    assert_eq!(set_calls.load(Ordering::SeqCst), 1);
    assert!(report.auto_merged_notes.is_empty());
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(store.sync_conflict_count().unwrap(), 1);
    assert!(matches!(report.pull, PullOutcome::Completed(_)));
    let kept = store.get_note(&local_note.object_id).unwrap();
    assert_eq!(kept.content, "U2FsdGVkX1basecipher");
    assert!(kept.tags.contains(&"tag-local".to_owned()));
}

#[tokio::test]
async fn batch_push_quarantines_single_conflict_and_finishes_remaining_notes_and_pull() {
    let base = spawn_mock_nas(|req| {
        if req.contains("method=set") {
            if req.contains("1026_BAD") {
                return json_http(r#"{"success":false,"error":{"code":1064}}"#);
            }
            json_http(r#"{"success":true,"data":{"object_id":"1026_OK","ver":"2"}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_BAD","parent_id":"1026_NB_1","title":"Server Bad","content":"<p>server</p>","ver":"9","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_OK", "Local OK", "2")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("batch_q.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let bad = sample_note("1026_BAD", "Local Bad", "<p>mine</p>", "1");
    let ok = sample_note("1026_OK", "Local OK", "<p>ok</p>", "1");
    store.save_note(&bad, true).unwrap();
    store.save_note(&ok, true).unwrap();

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    assert_eq!(report.pushed_count, 1);
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(report.conflicts[0].note_id, ObjectId::from("1026_BAD"));
    assert_eq!(report.remaining_pending, 0);
    assert!(matches!(report.pull, PullOutcome::Completed(_)));
    assert_eq!(store.get_note(&ok.object_id).unwrap().ver, "2");
    assert_eq!(store.sync_conflict_count().unwrap(), 1);
}

#[tokio::test]
async fn post_push_missing_ver_falls_back_to_note_get_and_updates_db() {
    let base = spawn_mock_nas(|req| {
        if req.contains("method=set") {
            json_http(r#"{"success":true,"data":{"object_id":"1026_NOVER"}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_NOVER","parent_id":"1026_NB_1","title":"NoVer","content":"<p>x</p>","ver":"44","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_NOVER", "NoVer", "44")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("nover.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let note = sample_note("1026_NOVER", "NoVer", "<p>x</p>", "43");
    store.save_note(&note, true).unwrap();

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    assert_eq!(report.pushed_count, 1);
    assert_eq!(
        report.updated_note_vers,
        vec![(note.object_id.clone(), "44".to_owned())]
    );
    assert!(matches!(
        report.pull,
        PullOutcome::Completed(ref stats) if stats.notes_fetched == 0
    ));
    assert_eq!(store.get_note(&note.object_id).unwrap().ver, "44");
    assert_eq!(store.get_note_sync_base(&note.object_id).unwrap().unwrap().ver, "44");
}

#[tokio::test]
async fn concurrent_sync_with_recovery_respects_sync_lease() {
    let http_calls = Arc::new(AtomicUsize::new(0));
    let hc = http_calls.clone();
    let base = spawn_mock_nas(move |req| {
        hc.fetch_add(1, Ordering::SeqCst);
        if req.contains("SYNO.API.Info") {
            json_http(r#"{"success":true,"data":{"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4},"SYNO.Entry.Request":{"path":"entry.cgi","minVersion":1,"maxVersion":1}}}"#)
        } else {
            json_http(&empty_compound_pull())
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("lease_sync.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    let vault = MemoryVault::default();
    let info = ServerInfo {
        host: base.clone(),
        server_input: base.clone(),
        username: "scott".to_owned(),
        sid: "sid_1".to_owned(),
        did: None,
        syno_token: None,
        quickconnect: false,
        quick_id: None,
        uid: 1024,
        is_admin: false,
        build_version: 813,
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!(store.try_acquire_sync_lease("other-process", now, 60).unwrap());

    let res = sync_with_recovery(
        &make_client(base.clone()),
        &store,
        blobs.as_ref(),
        &vault,
        &info,
        SyncRunOptions {
            now_epoch: now,
            max_push_steps: 8,
            force_retry: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(res.outcome, SyncRunOutcome::Busy);
    assert_eq!(http_calls.load(Ordering::SeqCst), 0);

    store.release_sync_lease("other-process").unwrap();
    let res_after = sync_with_recovery(
        &make_client(base),
        &store,
        blobs.as_ref(),
        &vault,
        &info,
        SyncRunOptions {
            now_epoch: now,
            max_push_steps: 8,
            force_retry: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(res_after.outcome, SyncRunOutcome::Completed);
    assert!(http_calls.load(Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn three_way_auto_merge_server_ver_bump_only_rebases_cleanly() {
    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return json_http(r#"{"success":false,"error":{"code":1064}}"#);
            }
            json_http(r#"{"success":true,"data":{"object_id":"1026_BUMP","ver":"21"}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_BUMP","parent_id":"1026_NB_1","title":"Doc","content":"<p>Base Body</p>","ver":"20","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_BUMP", "Doc", "21")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("bump.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let base_note = sample_note("1026_BUMP", "Doc", "<p>Base Body</p>", "19");
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();
    let mut local_note = base_note.clone();
    local_note.content = "<p>Local Edit</p>".to_owned();
    store.save_note(&local_note, true).unwrap();

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    assert_eq!(report.pushed_count, 1);
    assert!(report.conflicts.is_empty());
    assert_eq!(report.auto_merged_notes, vec![ObjectId::from("1026_BUMP")]);
    assert_eq!(set_calls.load(Ordering::SeqCst), 2);
    let saved = store.get_note(&local_note.object_id).unwrap();
    assert_eq!(saved.ver, "21");
    assert_eq!(saved.content, "<p>Local Edit</p>");
}

#[tokio::test]
async fn concurrent_edit_during_inflight_push_is_not_lost_and_pushes_with_new_ver() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = Arc::new(
        SqliteNoteStore::open(tmp.path().join("inflight.db"))
            .unwrap()
            .with_blob_store(blobs.clone()),
    );
    store.save_notebook(&sample_nb(), false).unwrap();
    let note = sample_note("1026_RACE", "C1", "<p>C1</p>", "10");
    store.save_note(&note, false).unwrap();
    store.save_note(&note, true).unwrap();

    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let store_hook = store.clone();
    let note_c2 = {
        let mut n = note.clone();
        n.title = "C2".to_owned();
        n.content = "<p>C2</p>".to_owned();
        n
    };
    let captured_second_ver = Arc::new(Mutex::new(String::new()));
    let cap_v = captured_second_ver.clone();

    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Simulate UI autosaving C2 with stale ver="10" while C1 HTTP push is in flight.
                store_hook.save_note(&note_c2, true).unwrap();
                json_http(r#"{"success":true,"data":{"object_id":"1026_RACE","ver":"11"}}"#)
            } else {
                *cap_v.lock().unwrap() = req.to_owned();
                json_http(r#"{"success":true,"data":{"object_id":"1026_RACE","ver":"12"}}"#)
            }
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_RACE", "C2", "12")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let engine = SyncEngine::new(make_client(base));
    let report = engine
        .sync_cycle(store.as_ref(), blobs.as_ref(), 1_000, 16)
        .await
        .unwrap();
    assert_eq!(report.pushed_count, 2);
    assert!(report.conflicts.is_empty());
    assert_eq!(store.sync_queue_len().unwrap(), 0);
    assert_eq!(set_calls.load(Ordering::SeqCst), 2);
    let second_req = captured_second_ver.lock().unwrap().clone();
    assert!(
        second_req.contains("ver=%2211%22")
            || second_req.contains("ver=11")
            || second_req.contains("\"ver\":\"11\""),
        "expected second push to carry ver=11, got: {second_req}"
    );
    assert!(second_req.contains("C2"), "expected second push to carry C2");
    assert_eq!(store.get_note(&note.object_id).unwrap().ver, "12");
    assert_eq!(store.get_note(&note.object_id).unwrap().title, "C2");
}

#[tokio::test]
async fn concurrent_edit_during_auto_merge_push_is_preserved_atomically() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = Arc::new(
        SqliteNoteStore::open(tmp.path().join("automerge_race.db"))
            .unwrap()
            .with_blob_store(blobs.clone()),
    );
    store.save_notebook(&sample_nb(), false).unwrap();

    let base_note = sample_note("1026_AMRACE", "Doc", "<p>Base</p>", "10");
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();

    let mut local_tag = base_note.clone();
    local_tag.tags = vec!["ai-tag".to_owned()];
    store.save_note(&local_tag, true).unwrap();

    let mut c3_note = local_tag.clone();
    c3_note.content = "<p>C3 Concurrent Edit</p>".to_owned();
    c3_note.tags = vec!["ai-tag".to_owned(), "c3-tag".to_owned()];

    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let store_hook = store.clone();
    let c3_for_hook = c3_note.clone();
    let captured_third_req = Arc::new(Mutex::new(String::new()));
    let cap3 = captured_third_req.clone();
    let server_state = Arc::new(Mutex::new((
        "12".to_owned(),
        "<p>Server Edited</p>".to_owned(),
        vec!["srv-tag".to_owned()],
    )));
    let srv_st = server_state.clone();

    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            let mut st = srv_st.lock().unwrap();
            if n == 2 {
                *cap3.lock().unwrap() = req.to_owned();
            }
            if req.contains("check_conflict=true") && !req_has_ver(req, &st.0) {
                return json_http(r#"{"success":false,"error":{"code":1064}}"#);
            }
            if n == 1 {
                // Inject conflicting body edit C3 while the 3-way auto-merge HTTP request is in flight.
                store_hook.save_note(&c3_for_hook, true).unwrap();
                st.0 = "13".to_owned();
                st.2 = vec!["srv-tag".to_owned(), "ai-tag".to_owned()];
                json_http(r#"{"success":true,"data":{"object_id":"1026_AMRACE","ver":"13"}}"#)
            } else {
                json_http(r#"{"success":false,"error":{"code":1064}}"#)
            }
        } else if req.contains("method=get") {
            let st = srv_st.lock().unwrap();
            let body = serde_json::json!({
                "success": true,
                "data": {
                    "object_id": "1026_AMRACE",
                    "parent_id": "1026_NB_1",
                    "title": "Doc",
                    "content": st.1,
                    "tag": st.2,
                    "ver": st.0,
                    "mtime": 200,
                    "ctime": 100,
                    "recycle": false,
                    "encrypt": false
                }
            })
            .to_string();
            json_http(&body)
        } else if req.contains("SYNO.Entry.Request") {
            let ver = srv_st.lock().unwrap().0.clone();
            json_http(&compound_pull_with_notes(&[("1026_AMRACE", "Doc", &ver)]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let engine = SyncEngine::new(make_client(base));
    let report = engine
        .sync_cycle(store.as_ref(), blobs.as_ref(), 1_000, 16)
        .await
        .unwrap();
    // Because C3 modified `content` while the server also modified `content`, preserving pre-merge
    // `ver="10"` forces C3 to hit 1064 against merged `ver="13"` and quarantine safely.
    assert_eq!(report.pushed_count, 0);
    assert!(report.auto_merged_notes.is_empty());
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(report.conflicts[0].server_ver, "13");
    assert_eq!(report.conflicts[0].server_content, "<p>Server Edited</p>");
    assert_eq!(report.conflicts[0].local_content, "<p>C3 Concurrent Edit</p>");
    assert_eq!(store.sync_conflict_count().unwrap(), 1);
    assert_eq!(set_calls.load(Ordering::SeqCst), 3);

    let third_req = captured_third_req.lock().unwrap().clone();
    assert!(
        req_has_ver(&third_req, "10"),
        "expected C3 follow-up push to keep pre-merge ver=10, got: {third_req}"
    );
    assert!(
        third_req.contains("C3"),
        "expected C3 follow-up push to carry C3 content, got: {third_req}"
    );
    let saved = store.get_note(&base_note.object_id).unwrap();
    assert_eq!(saved.ver, "10");
    assert_eq!(saved.content, "<p>C3 Concurrent Edit</p>");

    // Also verify commit_auto_merged_note directly returns Ok(false) and preserves pre-merge ver/base.
    let mut direct_base = sample_note("1026_AMDIRECT", "Doc", "<p>Base</p>", "20");
    store.save_note(&direct_base, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&direct_base, 100))
        .unwrap();
    store.save_note(&direct_base, true).unwrap();
    let (q, rev) = store
        .peek_sync_head_with_revision(i64::MAX)
        .unwrap()
        .unwrap();
    direct_base.content = "<p>C3 Direct</p>".to_owned();
    store.save_note(&direct_base, true).unwrap();

    let mut merged = sample_note("1026_AMDIRECT", "Doc", "<p>Merged Server</p>", "22");
    merged.tags = vec!["srv".to_owned()];
    let wrote_merged = store
        .commit_auto_merged_note(q.id, rev, &merged, &[], 2_000)
        .unwrap();
    assert!(!wrote_merged);
    let kept = store.get_note(&direct_base.object_id).unwrap();
    assert_eq!(kept.content, "<p>C3 Direct</p>");
    assert_eq!(kept.ver, "20");
    let sync_base = store
        .get_note_sync_base(&direct_base.object_id)
        .unwrap()
        .unwrap();
    assert_eq!(sync_base.ver, "20");
    assert_eq!(sync_base.content, "<p>Base</p>");
    let (pending, _) = store
        .peek_sync_head_with_revision(i64::MAX)
        .unwrap()
        .unwrap();
    assert!(
        pending.payload_json.contains("\"ver\":\"20\""),
        "expected queued C3 payload to retain pre-merge ver 20, got: {}",
        pending.payload_json
    );
}

#[tokio::test]
async fn tag_rename_on_pending_edit_does_not_poison_sync_base_and_auto_merge_keeps_local_edit() {
    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let merged_reqs = Arc::new(Mutex::new(Vec::<String>::new()));
    let mr = merged_reqs.clone();
    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return json_http(r#"{"success":false,"error":{"code":1064}}"#);
            }
            mr.lock().unwrap().push(req.to_owned());
            json_http(r#"{"success":true,"data":{"object_id":"1026_TAGPOISON","ver":"13"}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_TAGPOISON","parent_id":"1026_NB_1","title":"Doc","content":"<p>Base</p>","tag":["old"],"ver":"12","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_TAGPOISON", "Doc", "13")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("tag_poison.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let mut base_note = sample_note("1026_TAGPOISON", "Doc", "<p>Base</p>", "11");
    base_note.tags = vec!["old".to_owned()];
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();

    // Offline local edit queues SetNote.
    let mut local_note = base_note.clone();
    local_note.content = "<p>Local Edit</p>".to_owned();
    store.save_note_revision(&local_note, Some("11")).unwrap();

    // `AppState::rename_tag` rewrites synced notes through `save_note(note, false)`; that generic
    // local write must NOT overwrite the server-confirmed baseline with the unpushed edit.
    let mut renamed = local_note.clone();
    renamed.tags = vec!["renamed".to_owned()];
    store.save_note(&renamed, false).unwrap();
    let base_snapshot = store
        .get_note_sync_base(&local_note.object_id)
        .unwrap()
        .expect("baseline must stay at the confirmed server snapshot");
    assert_eq!(base_snapshot.content, "<p>Base</p>");
    assert_eq!(base_snapshot.tags, vec!["old".to_owned()]);

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    assert_eq!(report.pushed_count, 1);
    assert!(report.conflicts.is_empty());
    assert_eq!(
        report.auto_merged_notes,
        vec![ObjectId::from("1026_TAGPOISON")]
    );
    assert_eq!(set_calls.load(Ordering::SeqCst), 2);
    let reqs = merged_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(
        reqs[0].contains("Local+Edit")
            || reqs[0].contains("Local%20Edit")
            || reqs[0].contains("Local Edit"),
        "expected merged push to keep local body, got: {}",
        reqs[0]
    );

    let saved = store.get_note(&local_note.object_id).unwrap();
    assert_eq!(saved.ver, "13");
    assert_eq!(
        saved.content, "<p>Local Edit</p>",
        "local unpushed edit must survive the 3-way auto-merge"
    );
    assert_eq!(saved.tags, vec!["renamed".to_owned()]);
}

#[tokio::test]
async fn sync_cycle_with_bound_lease_renews_lease_before_push_steps() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = Arc::new(
        SqliteNoteStore::open(tmp.path().join("lease_renew.db"))
            .unwrap()
            .with_blob_store(blobs.clone()),
    );
    store.save_notebook(&sample_nb(), false).unwrap();
    let note = sample_note("1026_LEASE", "Lease", "<p>x</p>", "1");
    store.save_note(&note, true).unwrap();

    // Simulate a lease left over from a crashed/expired previous run owned by the same runner.
    assert!(
        store
            .try_acquire_sync_lease("runner-a", now - 1_000, 1)
            .unwrap()
    );

    let stolen_during_push = Arc::new(Mutex::new(None));
    let capture = stolen_during_push.clone();
    let store_hook = store.clone();
    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            let stolen = store_hook
                .try_acquire_sync_lease("runner-b", now, 60)
                .unwrap();
            *capture.lock().unwrap() = Some(stolen);
            json_http(r#"{"success":true,"data":{"object_id":"1026_LEASE","ver":"2"}}"#)
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_LEASE", "Lease", "2")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let engine = SyncEngine::new(make_client(base)).with_sync_lease("runner-a", 60);
    let report = engine
        .sync_cycle(store.as_ref(), blobs.as_ref(), now, 16)
        .await
        .unwrap();
    assert_eq!(report.pushed_count, 1);
    assert_eq!(
        *stolen_during_push.lock().unwrap(),
        Some(false),
        "lease must be renewed before the in-flight push so another runner cannot steal it"
    );
    assert!(!store.try_acquire_sync_lease("runner-b", now, 60).unwrap());
    store.release_sync_lease("runner-a").unwrap();
    assert!(store.try_acquire_sync_lease("runner-b", now, 60).unwrap());
}

#[tokio::test]
async fn concurrent_disjoint_edit_during_auto_merge_remerges_losslessly() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = Arc::new(
        SqliteNoteStore::open(tmp.path().join("automerge_disjoint.db"))
            .unwrap()
            .with_blob_store(blobs.clone()),
    );
    store.save_notebook(&sample_nb(), false).unwrap();

    let base_note = sample_note("1026_AMDISJ", "Doc", "<p>Base</p>", "10");
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();

    let mut local_tag = base_note.clone();
    local_tag.tags = vec!["ai-tag".to_owned()];
    store.save_note(&local_tag, true).unwrap();

    // Disjoint C3 edit touches title and tags only; body remains `<p>Base</p>`.
    let mut c3_note = local_tag.clone();
    c3_note.title = "C3 Title".to_owned();
    c3_note.tags = vec!["ai-tag".to_owned(), "c3-tag".to_owned()];

    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let store_hook = store.clone();
    let c3_for_hook = c3_note.clone();
    let server_state = Arc::new(Mutex::new((
        "12".to_owned(),
        "Doc".to_owned(),
        "<p>Server Edited</p>".to_owned(),
        vec!["srv-tag".to_owned()],
    )));
    let srv_st = server_state.clone();

    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            let mut st = srv_st.lock().unwrap();
            if req.contains("check_conflict=true") && !req_has_ver(req, &st.0) {
                return json_http(r#"{"success":false,"error":{"code":1064}}"#);
            }
            if n == 1 {
                store_hook.save_note(&c3_for_hook, true).unwrap();
                st.0 = "13".to_owned();
                st.3 = vec!["srv-tag".to_owned(), "ai-tag".to_owned()];
                json_http(r#"{"success":true,"data":{"object_id":"1026_AMDISJ","ver":"13"}}"#)
            } else if n == 3 {
                st.0 = "14".to_owned();
                st.1 = "C3 Title".to_owned();
                st.3 = vec!["srv-tag".to_owned(), "ai-tag".to_owned(), "c3-tag".to_owned()];
                json_http(r#"{"success":true,"data":{"object_id":"1026_AMDISJ","ver":"14"}}"#)
            } else {
                json_http(r#"{"success":false,"error":{"code":1064}}"#)
            }
        } else if req.contains("method=get") {
            let st = srv_st.lock().unwrap();
            let body = serde_json::json!({
                "success": true,
                "data": {
                    "object_id": "1026_AMDISJ",
                    "parent_id": "1026_NB_1",
                    "title": st.1,
                    "content": st.2,
                    "tag": st.3,
                    "ver": st.0,
                    "mtime": 200,
                    "ctime": 100,
                    "recycle": false,
                    "encrypt": false
                }
            })
            .to_string();
            json_http(&body)
        } else if req.contains("SYNO.Entry.Request") {
            let st = srv_st.lock().unwrap();
            json_http(&compound_pull_with_notes(&[("1026_AMDISJ", &st.1, &st.0)]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let engine = SyncEngine::new(make_client(base));
    let report = engine
        .sync_cycle(store.as_ref(), blobs.as_ref(), 1_000, 16)
        .await
        .unwrap();
    assert_eq!(report.pushed_count, 1);
    assert!(report.conflicts.is_empty());
    assert_eq!(report.auto_merged_notes, vec![ObjectId::from("1026_AMDISJ")]);
    assert_eq!(set_calls.load(Ordering::SeqCst), 4);
    assert_eq!(store.sync_queue_len().unwrap(), 0);

    let saved = store.get_note(&base_note.object_id).unwrap();
    assert_eq!(saved.ver, "14");
    assert_eq!(saved.title, "C3 Title");
    assert_eq!(saved.content, "<p>Server Edited</p>");
    for tag in ["srv-tag", "ai-tag", "c3-tag"] {
        assert!(saved.tags.contains(&tag.to_owned()), "missing tag {tag}: {:?}", saved.tags);
    }
}

#[tokio::test]
async fn overlapping_same_field_edit_with_sync_base_quarantines_without_auto_merge() {
    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            sc.fetch_add(1, Ordering::SeqCst);
            json_http(r#"{"success":false,"error":{"code":1064}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_OVLP","parent_id":"1026_NB_1","title":"Doc","content":"<p>Server Edit</p>","ver":"12","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_OVLP", "Doc", "12")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("ovlp.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let base_note = sample_note("1026_OVLP", "Doc", "<p>Base</p>", "11");
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();

    let mut local_note = base_note.clone();
    local_note.content = "<p>Local Edit</p>".to_owned();
    store.save_note(&local_note, true).unwrap();

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    assert_eq!(set_calls.load(Ordering::SeqCst), 1);
    assert!(report.auto_merged_notes.is_empty());
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(store.sync_conflict_count().unwrap(), 1);
}

#[tokio::test]
async fn stale_revision_during_mark_conflict_retries_against_newer_edit() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = Arc::new(
        SqliteNoteStore::open(tmp.path().join("stale_rev.db"))
            .unwrap()
            .with_blob_store(blobs.clone()),
    );
    store.save_notebook(&sample_nb(), false).unwrap();

    let base_note = sample_note("1026_STALE", "Doc", "<p>Base</p>", "10");
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();

    let mut local1 = base_note.clone();
    local1.content = "<p>Local 1</p>".to_owned();
    store.save_note(&local1, true).unwrap();

    let mut local2 = base_note.clone();
    local2.title = "Local 2".to_owned();
    local2.content = "<p>Local 2</p>".to_owned();

    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let second_set_reqs = Arc::new(Mutex::new(Vec::<String>::new()));
    let s2 = second_set_reqs.clone();
    let store_hook = store.clone();
    let local2_hook = local2.clone();
    let injected = Arc::new(AtomicUsize::new(0));
    let inj = injected.clone();

    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                json_http(r#"{"success":false,"error":{"code":1064}}"#)
            } else {
                s2.lock().unwrap().push(req.to_owned());
                json_http(r#"{"success":true,"data":{"object_id":"1026_STALE","ver":"12"}}"#)
            }
        } else if req.contains("method=get") {
            if inj.fetch_add(1, Ordering::SeqCst) == 0 {
                // Bump sync.revision before mark_sync_conflict runs so SQLite reports StaleRevision.
                store_hook.save_note(&local2_hook, true).unwrap();
            }
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_STALE","parent_id":"1026_NB_1","title":"Doc","content":"<p>Server 1</p>","ver":"11","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_STALE", "Local 2", "12")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let engine = SyncEngine::new(make_client(base));
    let report = engine
        .sync_cycle(store.as_ref(), blobs.as_ref(), 1_000, 16)
        .await
        .unwrap();
    assert_eq!(report.pushed_count, 1);
    assert!(report.conflicts.is_empty());
    assert_eq!(store.sync_conflict_count().unwrap(), 0);
    assert_eq!(set_calls.load(Ordering::SeqCst), 2);
    let reqs = second_set_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].contains("Local+2") || reqs[0].contains("Local%202"));
    let saved = store.get_note(&base_note.object_id).unwrap();
    assert_eq!(saved.ver, "12");
    assert_eq!(saved.content, "<p>Local 2</p>");
}

struct LeaseDropStore<'a> {
    inner: &'a SqliteNoteStore,
    drop_renew: Arc<std::sync::atomic::AtomicBool>,
}

impl ds_types::NoteStore for LeaseDropStore<'_> {
    fn list_notebooks(&self) -> Result<Vec<Notebook>, ds_types::StorageError> {
        self.inner.list_notebooks()
    }
    fn list_notes(
        &self,
        notebook_id: Option<&ObjectId>,
        recycle: bool,
        sort_by: ds_types::NoteSortBy,
        direction: ds_types::SortDirection,
    ) -> Result<Vec<ds_types::NoteSummary>, ds_types::StorageError> {
        self.inner.list_notes(notebook_id, recycle, sort_by, direction)
    }
    fn get_note(&self, note_id: &ObjectId) -> Result<Note, ds_types::StorageError> {
        self.inner.get_note(note_id)
    }
    fn save_note(&self, note: &Note, enqueue_sync: bool) -> Result<(), ds_types::StorageError> {
        self.inner.save_note(note, enqueue_sync)
    }
    fn delete_note(
        &self,
        note_id: &ObjectId,
        permanent: bool,
        enqueue_sync: bool,
    ) -> Result<(), ds_types::StorageError> {
        self.inner.delete_note(note_id, permanent, enqueue_sync)
    }
    fn restore_note(&self, note_id: &ObjectId, enqueue_sync: bool) -> Result<(), ds_types::StorageError> {
        self.inner.restore_note(note_id, enqueue_sync)
    }
    fn search_notes(
        &self,
        query: &ds_types::SearchQuery,
    ) -> Result<Vec<ds_types::NoteSummary>, ds_types::StorageError> {
        self.inner.search_notes(query)
    }
    fn list_tags(&self) -> Result<Vec<ds_types::Tag>, ds_types::StorageError> {
        self.inner.list_tags()
    }
    fn list_shortcuts(&self) -> Result<Vec<ds_types::Shortcut>, ds_types::StorageError> {
        self.inner.list_shortcuts()
    }
    fn list_smart_notebooks(&self) -> Result<Vec<ds_types::SmartNotebook>, ds_types::StorageError> {
        self.inner.list_smart_notebooks()
    }
    fn list_todos(&self) -> Result<Vec<ds_types::Todo>, ds_types::StorageError> {
        self.inner.list_todos()
    }
    fn save_todo(&self, todo: &ds_types::Todo, enqueue_sync: bool) -> Result<(), ds_types::StorageError> {
        self.inner.save_todo(todo, enqueue_sync)
    }
    fn save_attachment(&self, attachment: &ds_types::Attachment) -> Result<(), ds_types::StorageError> {
        self.inner.save_attachment(attachment)
    }
    fn peek_sync_head(&self, now_epoch: i64) -> Result<Option<ds_types::SyncQueueItem>, ds_types::StorageError> {
        self.inner.peek_sync_head(now_epoch)
    }
    fn enqueue_sync(&self, item: &ds_types::SyncQueueItem) -> Result<i64, ds_types::StorageError> {
        self.inner.enqueue_sync(item)
    }
    fn mark_sync_retry(
        &self,
        queue_id: i64,
        next_retry_at: i64,
        error_msg: &str,
    ) -> Result<(), ds_types::StorageError> {
        self.inner.mark_sync_retry(queue_id, next_retry_at, error_msg)
    }
    fn complete_sync_item(&self, queue_id: i64) -> Result<(), ds_types::StorageError> {
        self.inner.complete_sync_item(queue_id)
    }
    fn remap_local_id(
        &self,
        local_id: &ObjectId,
        remote_id: &ObjectId,
    ) -> Result<usize, ds_types::StorageError> {
        self.inner.remap_local_id(local_id, remote_id)
    }
    fn load_settings(&self) -> Result<ds_types::UserSetting, ds_types::StorageError> {
        self.inner.load_settings()
    }
    fn save_settings(&self, settings: &ds_types::UserSetting) -> Result<(), ds_types::StorageError> {
        self.inner.save_settings(settings)
    }
    fn update_note_remote_ver(&self, note_id: &ObjectId, ver: &str) -> Result<(), ds_types::StorageError> {
        self.inner.update_note_remote_ver(note_id, ver)
    }
    fn apply_pull_snapshot_batch(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        tags: &[ds_types::Tag],
        shortcuts: &[ds_types::Shortcut],
        smarts: &[ds_types::SmartNotebook],
        todos: &[ds_types::Todo],
        pruned_note_ids: &[ObjectId],
    ) -> Result<(), ds_types::StorageError> {
        self.inner.apply_pull_snapshot_batch(
            notebooks,
            notes,
            tags,
            shortcuts,
            smarts,
            todos,
            pruned_note_ids,
        )
    }
    fn apply_pull_snapshot_batch_guarded(
        &self,
        notebooks: &[Notebook],
        notes: &[Note],
        tags: &[ds_types::Tag],
        shortcuts: &[ds_types::Shortcut],
        smarts: &[ds_types::SmartNotebook],
        todos: &[ds_types::Todo],
        pruned_note_ids: &[ObjectId],
    ) -> Result<(), ds_types::StorageError> {
        self.inner.apply_pull_snapshot_batch_guarded(
            notebooks,
            notes,
            tags,
            shortcuts,
            smarts,
            todos,
            pruned_note_ids,
        )
    }
    fn peek_sync_head_with_revision(
        &self,
        now_epoch: i64,
    ) -> Result<Option<(ds_types::SyncQueueItem, i64)>, ds_types::StorageError> {
        self.inner.peek_sync_head_with_revision(now_epoch)
    }
    fn complete_sync_item_checked(
        &self,
        queue_id: i64,
        expected_revision: i64,
        sent_deleted_attachments: &[String],
        remapped_from_create: bool,
    ) -> Result<bool, ds_types::StorageError> {
        self.inner.complete_sync_item_checked(
            queue_id,
            expected_revision,
            sent_deleted_attachments,
            remapped_from_create,
        )
    }
    fn mark_sync_conflict(
        &self,
        queue_id: i64,
        expected_revision: i64,
        record: &ds_types::SyncConflictRecord,
    ) -> Result<ds_types::ConflictMarkResult, ds_types::StorageError> {
        self.inner.mark_sync_conflict(queue_id, expected_revision, record)
    }
    fn list_sync_conflicts(&self) -> Result<Vec<ds_types::SyncConflictRecord>, ds_types::StorageError> {
        self.inner.list_sync_conflicts()
    }
    fn get_sync_conflict_for_note(
        &self,
        note_id: &ObjectId,
    ) -> Result<Option<ds_types::SyncConflictRecord>, ds_types::StorageError> {
        self.inner.get_sync_conflict_for_note(note_id)
    }
    fn clear_sync_conflict_for_note(&self, note_id: &ObjectId) -> Result<usize, ds_types::StorageError> {
        self.inner.clear_sync_conflict_for_note(note_id)
    }
    fn pending_non_conflict_sync_len(&self) -> Result<usize, ds_types::StorageError> {
        self.inner.pending_non_conflict_sync_len()
    }
    fn sync_conflict_count(&self) -> Result<usize, ds_types::StorageError> {
        self.inner.sync_conflict_count()
    }
    fn get_note_sync_base(
        &self,
        note_id: &ObjectId,
    ) -> Result<Option<NoteSyncBase>, ds_types::StorageError> {
        self.inner.get_note_sync_base(note_id)
    }
    fn save_note_sync_base(&self, base: &NoteSyncBase) -> Result<(), ds_types::StorageError> {
        self.inner.save_note_sync_base(base)
    }
    fn sync_queue_len(&self) -> Result<usize, ds_types::StorageError> {
        self.inner.sync_queue_len()
    }
    fn reset_sync_backoff(&self) -> Result<usize, ds_types::StorageError> {
        self.inner.reset_sync_backoff()
    }
    fn list_note_sync_meta(
        &self,
    ) -> Result<std::collections::HashMap<ObjectId, (String, Option<String>)>, ds_types::StorageError> {
        self.inner.list_note_sync_meta()
    }
    fn try_acquire_sync_lease(
        &self,
        owner: &str,
        now_epoch: i64,
        ttl_secs: i64,
    ) -> Result<bool, ds_types::StorageError> {
        self.inner.try_acquire_sync_lease(owner, now_epoch, ttl_secs)
    }
    fn renew_sync_lease(
        &self,
        owner: &str,
        now_epoch: i64,
        ttl_secs: i64,
    ) -> Result<bool, ds_types::StorageError> {
        if self.drop_renew.load(Ordering::Acquire) {
            return Ok(false);
        }
        self.inner.renew_sync_lease(owner, now_epoch, ttl_secs)
    }
    fn release_sync_lease(&self, owner: &str) -> Result<(), ds_types::StorageError> {
        self.inner.release_sync_lease(owner)
    }
}

#[tokio::test]
async fn mid_sync_lease_theft_aborts_sync_with_busy() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    // (a) Direct SyncEngine::sync_cycle returns lease-lost storage error when lease is stolen.
    let tmp_a = tempfile::tempdir().unwrap();
    let blobs_a = Arc::new(FsBlobStore::new(tmp_a.path()).unwrap());
    let store_a = Arc::new(
        SqliteNoteStore::open(tmp_a.path().join("lease_theft_a.db"))
            .unwrap()
            .with_blob_store(blobs_a.clone()),
    );
    store_a.save_notebook(&sample_nb(), false).unwrap();
    store_a.save_note(&sample_note("1026_LT1", "One", "<p>1</p>", "1"), true).unwrap();
    store_a.save_note(&sample_note("1026_LT2", "Two", "<p>2</p>", "1"), true).unwrap();
    assert!(store_a.try_acquire_sync_lease("runner-a", now, 60).unwrap());

    let store_hook = store_a.clone();
    let base_a = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            store_hook.release_sync_lease("runner-a").unwrap();
            let _ = store_hook.try_acquire_sync_lease("runner-b", now, 60).unwrap();
            json_http(r#"{"success":true,"data":{"object_id":"1026_LT1","ver":"2"}}"#)
        } else {
            json_http(&empty_compound_pull())
        }
    })
    .await;

    let engine_a = SyncEngine::new(make_client(base_a)).with_sync_lease("runner-a", 60);
    let err = engine_a
        .sync_cycle(store_a.as_ref(), blobs_a.as_ref(), now, 16)
        .await
        .unwrap_err();
    match err {
        ds_types::ProtocolError::Storage(msg) => {
            assert!(msg.contains("sync lease expired"), "unexpected storage error: {msg}");
        }
        other => panic!("expected lease-lost Storage error, got: {other:?}"),
    }

    // (b) sync_with_recovery converts lease loss into SyncRunOutcome::Busy preserving pushed_count.
    let tmp_b = tempfile::tempdir().unwrap();
    let blobs_b = Arc::new(FsBlobStore::new(tmp_b.path()).unwrap());
    let store_b = SqliteNoteStore::open(tmp_b.path().join("lease_theft_b.db"))
        .unwrap()
        .with_blob_store(blobs_b.clone());
    store_b.save_notebook(&sample_nb(), false).unwrap();
    store_b.save_note(&sample_note("1026_LB1", "One", "<p>1</p>", "1"), true).unwrap();
    store_b.save_note(&sample_note("1026_LB2", "Two", "<p>2</p>", "1"), true).unwrap();

    let drop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let drop_hook = drop_flag.clone();
    let base_b = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            drop_hook.store(true, Ordering::Release);
            json_http(r#"{"success":true,"data":{"object_id":"1026_LB1","ver":"2"}}"#)
        } else if req.contains("SYNO.API.Info") {
            json_http(r#"{"success":true,"data":{"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4},"SYNO.Entry.Request":{"path":"entry.cgi","minVersion":1,"maxVersion":1}}}"#)
        } else {
            json_http(&empty_compound_pull())
        }
    })
    .await;

    let vault = MemoryVault::default();
    let info = ServerInfo {
        host: base_b.clone(),
        server_input: base_b.clone(),
        username: "scott".to_owned(),
        sid: "sid_1".to_owned(),
        did: None,
        syno_token: None,
        quickconnect: false,
        quick_id: None,
        uid: 1024,
        is_admin: false,
        build_version: 813,
    };
    let wrapped = LeaseDropStore {
        inner: &store_b,
        drop_renew: drop_flag,
    };
    let res = sync_with_recovery(
        &make_client(base_b),
        &wrapped,
        blobs_b.as_ref(),
        &vault,
        &info,
        SyncRunOptions {
            now_epoch: now,
            max_push_steps: 8,
            force_retry: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(res.outcome, SyncRunOutcome::Busy);
    assert_eq!(res.pushed_count, 1);
}

#[tokio::test]
async fn repeated_1064_during_auto_merge_exhausts_retries_and_quarantines() {
    let set_calls = Arc::new(AtomicUsize::new(0));
    let sc = set_calls.clone();
    let base = spawn_mock_nas(move |req| {
        if req.contains("method=set") {
            sc.fetch_add(1, Ordering::SeqCst);
            json_http(r#"{"success":false,"error":{"code":1064}}"#)
        } else if req.contains("method=get") {
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_EXH","parent_id":"1026_NB_1","title":"Doc","content":"<p>Server Edit</p>","tag":["srv-tag"],"ver":"12","mtime":200,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_EXH", "Doc", "12")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("exhaust.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let mut base_note = sample_note("1026_EXH", "Doc", "<p>Base</p>", "11");
    base_note.tags = vec!["old".to_owned()];
    store.save_note(&base_note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&base_note, 100))
        .unwrap();

    let mut local_note = base_note.clone();
    local_note.tags.push("ai-tag".to_owned());
    store.save_note(&local_note, true).unwrap();

    let engine = SyncEngine::new(make_client(base));
    let report = engine.sync_cycle(&store, blobs.as_ref(), 1_000, 16).await.unwrap();
    // Initial set + 2 auto-merge retries (MAX_AUTO_MERGE_RETRIES = 2) before quarantine.
    assert_eq!(set_calls.load(Ordering::SeqCst), 3);
    assert!(report.auto_merged_notes.is_empty());
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(store.sync_conflict_count().unwrap(), 1);
}

#[tokio::test]
async fn pull_snapshot_skips_quarantined_conflict_notes() {
    let get_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let gc = get_calls.clone();
    let base = spawn_mock_nas(move |req| {
        if req.contains("method=get") {
            gc.lock().unwrap().push(req.to_owned());
            json_http(
                r#"{"success":true,"data":{"object_id":"1026_Q_UPD","parent_id":"1026_NB_1","title":"Server Overwrite","content":"<p>server</p>","ver":"99","mtime":999,"ctime":100,"recycle":false,"encrypt":false}}"#,
            )
        } else if req.contains("SYNO.Entry.Request") {
            json_http(&compound_pull_with_notes(&[("1026_Q_UPD", "Server Overwrite", "99")]))
        } else {
            json_http(r#"{"success":true,"data":{}}"#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("pull_skip_q.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.save_notebook(&sample_nb(), false).unwrap();

    let n_upd = sample_note("1026_Q_UPD", "Local Keep", "<p>local upd</p>", "1");
    let n_gone = sample_note("1026_Q_GONE", "Local Gone", "<p>local gone</p>", "2");
    for note in [&n_upd, &n_gone] {
        store.save_note(note, true).unwrap();
        let (q, rev) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
        assert_eq!(q.source_id, note.object_id);
        let rec = ds_types::SyncConflictRecord {
            queue_id: q.id,
            info: ds_types::ConflictInfo {
                note_id: note.object_id.clone(),
                local_title: note.title.clone(),
                server_title: "Server".to_owned(),
                local_content: note.content.clone(),
                server_content: "<p>server</p>".to_owned(),
                local_mtime: 100,
                server_mtime: 200,
                server_ver: "99".to_owned(),
            },
            server_note: None,
            deleted_attachments: Vec::new(),
        };
        assert_eq!(
            store.mark_sync_conflict(q.id, rev, &rec).unwrap(),
            ds_types::ConflictMarkResult::Quarantined
        );
    }

    let engine = SyncEngine::new(make_client(base));
    let pull = engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap();
    assert!(matches!(pull, PullOutcome::Completed(ref stats) if stats.notes_fetched == 0));
    assert!(get_calls.lock().unwrap().is_empty());

    let kept_upd = store.get_note(&n_upd.object_id).unwrap();
    assert_eq!(kept_upd.title, "Local Keep");
    assert_eq!(kept_upd.content, "<p>local upd</p>");
    assert_eq!(kept_upd.ver, "1");

    let kept_gone = store.get_note(&n_gone.object_id).unwrap();
    assert_eq!(kept_gone.title, "Local Gone");
    assert_eq!(kept_gone.content, "<p>local gone</p>");
    assert_eq!(kept_gone.ver, "2");
}
