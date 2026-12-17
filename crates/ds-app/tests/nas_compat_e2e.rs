//! SQLite + `FsBlobStore` + `SyncEngine` end-to-end NAS compatibility tests.

#![forbid(unsafe_code)]

use ds_storage::{FsBlobStore, SqliteNoteStore};
use ds_sync::api::SynoClient;
use ds_sync::engine::{PushStepOutcome, SyncEngine};
use ds_sync::tls::{MemoryPinStore, TofuCertVerifier};
use ds_types::{
    Attachment, BlobStore, Note, NoteStore, Notebook, ObjectId, OwnerInfo, PermissionLevel,
    SyncActionKind, SyncQueueItem,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_recording_mock() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_clone = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let log = seen_clone.clone();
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
                log.lock().unwrap().push(req.clone());
                let body = if req.contains("method=archive_status") {
                    r#"{"success":true,"data":{"finish":true}}"#
                } else if req.contains("method=archive&") || req.contains("method=archive") && !req.contains("archive_stop") {
                    r#"{"success":true,"data":{"task_id":"task-1"}}"#
                } else if req.contains("SYNO.NoteStation.Note") {
                    r#"{"success":true,"data":[{"object_id":"note_r1","ver":"2"}]}"#
                } else {
                    r#"{"success":true,"data":{}}"#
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
    (format!("http://{addr}"), seen)
}

#[tokio::test]
async fn sqlite_and_sync_engine_push_attachment_delete_preset_archive_unstack_stack_tag() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let db = SqliteNoteStore::open(tmp.path().join("db.sqlite")).unwrap();
    let (url, seen) = spawn_recording_mock().await;
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::default()), None));
    let client = SynoClient::new(&url, verifier).unwrap();
    let engine = SyncEngine::new(client);

    // 1. Seed a synced note with 2 attachments, then remove remote_att_1 and add local_att_2
    let mut note = Note {
        object_id: ObjectId::from("note_r1"),
        remote_object_id: Some(ObjectId::from("note_r1")),
        parent_id: ObjectId::from("nb_r1"),
        title: "Synced".into(),
        brief: "b".into(),
        content: "<p>b</p>".into(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo { uid: 1024, display_name: "scott".into() },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".into(),
        mtime: 10,
        ctime: 10,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec![],
        attachments: BTreeMap::from([(
            "k1".into(),
            Attachment {
                file_id: ObjectId::from("remote_att_1"),
                remote_file_id: Some(ObjectId::from("remote_att_1")),
                parent_id: ObjectId::from("note_r1"),
                md5: "abc".into(),
                path: String::new(),
                filename: "old.png".into(),
                size: 3,
                width: 10,
                height: 10,
                mime_type: "image/png".into(),
                ctime: 1,
                ref_id: Some("r1".into()),
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        )]),
    };
    blobs.put_attachment(&ObjectId::from("remote_att_1"), b"OLD").unwrap();
    db.save_note(&note, false).unwrap();

    // Remove remote_att_1 and add local_att_2, then save with enqueue_sync=true
    note.attachments.clear();
    let local_f = ObjectId::from("att_local_2");
    blobs.put_attachment(&local_f, b"NEW").unwrap();
    note.attachments.insert("k2".into(), Attachment {
        file_id: local_f,
        remote_file_id: None,
        parent_id: ObjectId::from("note_r1"),
        md5: String::new(),
        path: String::new(),
        filename: "new.png".into(),
        size: 3,
        width: 10,
        height: 10,
        mime_type: "image/png".into(),
        ctime: 2,
        ref_id: Some("r2".into()),
        pdf_ref: None,
        url: None,
        progress: 0,
        encrypt: false,
        extra: None,
    });
    db.save_note(&note, true).unwrap();

    // 2. Queue SetAsPreset, ArchiveNotebook, SetNotebook (unstack stack=None), SetStack, DeleteStack, SetTag, DeleteTag
    let nb = Notebook {
        object_id: ObjectId::from("nb_r1"),
        remote_object_id: Some(ObjectId::from("nb_r1")),
        title: "NB".into(),
        owner: OwnerInfo { uid: 1024, display_name: "scott".into() },
        acl: None,
        ver: "1".into(),
        mtime: 10,
        ctime: 10,
        preset: false,
        stack: None,
        archive: false,
        perm: PermissionLevel::Rw,
        items: 1,
    };
    db.save_notebook(&nb, true).unwrap();
    for (action, src, payload) in [
        (SyncActionKind::SetAsPreset, "nb_r1", serde_json::json!({"object_id":"nb_r1"})),
        (SyncActionKind::ArchiveNotebook, "nb_r1", serde_json::json!({"object_id":"nb_r1","enable":true})),
        (SyncActionKind::SetStack, "Work#1024", serde_json::json!({"name":"WorkV2"})),
        (SyncActionKind::DeleteStack, "WorkV2#1024", serde_json::json!({})),
        (SyncActionKind::SetTag, "old@1024", serde_json::json!({"title":"new"})),
        (SyncActionKind::DeleteTag, "new@1024", serde_json::json!({})),
    ] {
        db.enqueue_sync(&SyncQueueItem {
            id: 0, action, source_id: ObjectId::from(src), payload_json: payload.to_string(),
            ctime: 20, retry_count: 0, next_retry_at: 0, last_error: None,
        }).unwrap();
    }

    for _ in 0..8 {
        match engine.push_once_with_blobs(&db, blobs.as_ref(), 100).await.unwrap() {
            PushStepOutcome::Pushed { .. } => {}
            other => panic!("expected pushed, got {other:?}"),
        }
    }
    assert!(matches!(engine.push_once_with_blobs(&db, blobs.as_ref(), 100).await.unwrap(), PushStepOutcome::Idle));

    let log = seen.lock().unwrap();
    assert!(log.iter().any(|r| r.contains("remote_att_1") && r.contains("delete") && r.contains("new.png")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Notebook") && r.contains("stack=%22%22")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Notebook.Preset") && r.contains("method=set")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Notebook.Polling") && r.contains("method=archive_stop")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Stack") && r.contains("method=set")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Stack") && r.contains("method=delete")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Tag") && r.contains("method=set")));
    assert!(log.iter().any(|r| r.contains("SYNO.NoteStation.Tag") && r.contains("method=delete")));
}

#[tokio::test]
async fn demo_seed_purge_unblocks_nas_pull_and_prunes_stale_synced_notebooks() {
    use ds_app::demo_seed::{
        DEMO_NOTE_IDS, DEMO_NOTEBOOK_IDS, DEMO_SMART_IDS, DEMO_TODO_IDS, build_seed_bundle,
    };
    use ds_sync::engine::PullOutcome;
    use ds_types::id::LocalPrefix;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let db = SqliteNoteStore::open(tmp.path().join("purge.db")).unwrap().with_blob_store(blobs.clone());
    db.set_meta("account_linked", "1").unwrap();

    // 1. Seed demo data and enqueue offline demo mutations (reproducing user's blocked queue)
    let seed = build_seed_bundle();
    for nb in &seed.notebooks { db.save_notebook(nb, false).unwrap(); }
    for n in &seed.notes { db.save_note(n, false).unwrap(); }
    for sc in &seed.shortcuts { db.save_shortcut(sc, false).unwrap(); }
    for sm in &seed.smart_notebooks { db.save_smart_notebook(sm, false).unwrap(); }
    for td in &seed.todos { db.save_todo(td, false).unwrap(); }
    db.save_note(&seed.notes[0], true).unwrap(); // queues set_note for note_welcome_rust

    let mut untitled_in_demo_nb = seed.notes[0].clone();
    untitled_in_demo_nb.object_id = ObjectId::mint_local(LocalPrefix::Note);
    untitled_in_demo_nb.title = "无标题便签".into();
    db.save_note(&untitled_in_demo_nb, true).unwrap();

    // Also add an unsynced user-created local notebook outside demo seed
    let user_local_nb = Notebook {
        object_id: ObjectId::mint_local(LocalPrefix::Notebook),
        remote_object_id: None,
        title: "KeepLocal".into(),
        owner: OwnerInfo { uid: 1024, display_name: "scott".into() },
        acl: None,
        ver: "1".into(),
        mtime: 10,
        ctime: 10,
        preset: false,
        stack: None,
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    };
    db.save_notebook(&user_local_nb, false).unwrap();

    assert!(db.sync_queue_len().unwrap() > 0);
    assert!(db.purge_demo_seed_data(DEMO_NOTEBOOK_IDS, DEMO_NOTE_IDS, DEMO_SMART_IDS, DEMO_TODO_IDS).unwrap());
    assert_eq!(db.sync_queue_len().unwrap(), 0);
    assert_eq!(db.list_notebooks().unwrap().len(), 1);
    assert!(db.list_smart_notebooks().unwrap().is_empty());
    assert!(db.list_todos().unwrap().is_empty());

    // 2. Pull real NAS notebooks/notes cleanly; second pull removes 1026_#nb2 on server
    let phase = Arc::new(AtomicUsize::new(0));
    let phase_c = phase.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let p = phase_c.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 4096];
                let mut content_len = None;
                let mut header_end = None;
                loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        for line in String::from_utf8_lossy(&buf[..pos]).lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let Some(hend) = header_end && buf.len() >= hend + content_len.unwrap_or(0) { break; }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let body = if req.contains("SYNO.Entry.Request") {
                    let cur = p.load(Ordering::Relaxed);
                    let nbs = if cur == 0 {
                        serde_json::json!([
                            {"object_id":"1026_#nb1","title":"NAS Work","ver":"1"},
                            {"object_id":"1026_#nb2","title":"NAS Old","ver":"1"}
                        ])
                    } else {
                        serde_json::json!([{"object_id":"1026_#nb1","title":"NAS Work","ver":"1"}])
                    };
                    serde_json::json!({
                        "success": true,
                        "data": { "result": [
                            {"api":"SYNO.NoteStation.Notebook","version":2,"method":"list","success":true,"data":{"total":2,"notebooks":nbs}},
                            {"api":"SYNO.NoteStation.Note","version":2,"method":"list","success":true,"data":{"total":1,"notes":[{"object_id":"1026_#n1","parent_id":"1026_#nb1","title":"Real NAS Note","ver":"1"}]}},
                            {"api":"SYNO.NoteStation.Tag","version":1,"method":"list","success":true,"data":{"tags":[]}},
                            {"api":"SYNO.NoteStation.Shortcut","version":1,"method":"list","success":true,"data":{"shortcuts":[]}},
                            {"api":"SYNO.NoteStation.Todo","version":2,"method":"list","success":true,"data":{"total":0,"todos":[]}}
                        ]}
                    }).to_string()
                } else {
                    serde_json::json!({
                        "success": true,
                        "data": {"object_id":"1026_#n1","parent_id":"1026_#nb1","title":"Real NAS Note","content":"<p>NAS</p>","ver":"1"}
                    }).to_string()
                };
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::default()), None));
    let client = SynoClient::new(format!("http://{addr}"), verifier).unwrap();
    let engine = SyncEngine::new(client);

    let rep1 = engine.sync_cycle(&db, blobs.as_ref(), 200, 16).await.unwrap();
    assert!(matches!(rep1.pull, PullOutcome::Completed(ref s) if s.notebooks_seen == 2 && s.notes_fetched == 1));
    assert!(db.list_notebooks().unwrap().iter().any(|n| n.title == "NAS Work"));
    assert!(db.list_notebooks().unwrap().iter().any(|n| n.title == "NAS Old"));

    phase.store(1, Ordering::Relaxed);
    let rep2 = engine.sync_cycle(&db, blobs.as_ref(), 300, 16).await.unwrap();
    assert!(matches!(rep2.pull, PullOutcome::Completed(_)));
    let nbs_after = db.list_notebooks().unwrap();
    assert!(nbs_after.iter().any(|n| n.title == "NAS Work"));
    assert!(!nbs_after.iter().any(|n| n.title == "NAS Old"));
    assert!(nbs_after.iter().any(|n| n.object_id == user_local_nb.object_id));

    db.clear_account_data().unwrap();
    assert!(db.list_notebooks().unwrap().is_empty());
    assert_eq!(db.get_meta("account_linked").unwrap().as_deref(), Some("1"));
}
