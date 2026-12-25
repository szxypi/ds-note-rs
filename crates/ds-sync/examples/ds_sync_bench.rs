//! End-to-end sync benchmark against a latency-simulated local DSM mock server.
//! Uses isolated temporary directories only (never touches real NoteStation data).

#![forbid(unsafe_code)]

use ds_storage::{FsBlobStore, SqliteNoteStore};
use ds_sync::api::SynoClient;
use ds_sync::engine::{PullOutcome, SyncEngine};
use ds_sync::tls::{MemoryPinStore, TofuCertVerifier};
use ds_types::{Note, NoteStore, ObjectId, PermissionLevel};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const RTT_MS: u64 = 20;

struct MockState {
    notes: std::sync::RwLock<Vec<Value>>,
    requests: AtomicUsize,
    non_compound_posts: std::sync::atomic::AtomicUsize,
    next_remote: AtomicUsize,
}

fn html_body(i: usize) -> String {
    format!(
        "<div><h2>标题 {i}</h2><p>群晖 Note Station 同步基准测试内容 paragraph {i} with some latin words and entities &amp; more text.</p><ul><li>item one {i}</li><li>item two</li><li>item three 中文标签测试</li></ul>{}</div>",
        "<p>补充段落内容 repeated block for realistic note size.</p>".repeat(40)
    )
}

fn mock_note_json(id: &str, ver: &str, i: usize) -> Value {
    serde_json::json!({
        "object_id": id,
        "parent_id": "nb_1",
        "title": format!("Note {i}"),
        "content": html_body(i),
        "brief": format!("Brief {i}"),
        "ver": ver,
        "mtime": 1_700_000_000_i64 + i as i64,
        "ctime": 1_600_000_000_i64 + i as i64,
        "encrypt": false,
        "recycle": false
    })
}

async fn handle_conn(mut sock: TcpStream, state: Arc<MockState>) {
    loop {
        let mut buf = Vec::with_capacity(8192);
        let mut tmp = [0u8; 8192];
        let mut header_end = None;
        let mut content_len = 0usize;
        loop {
            let n = match sock.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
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
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            if let Some(hend) = header_end
                && buf.len() >= hend + content_len
            {
                break;
            }
        }
        state.requests.fetch_add(1, Ordering::SeqCst);
        if !buf.windows(18).any(|w| w == b"SYNO.Entry.Request") {
            state.non_compound_posts.fetch_add(1, Ordering::SeqCst);
        }
        let hend = header_end.unwrap();
        let headers = String::from_utf8_lossy(&buf[..hend]).to_string();
        let raw_body = &buf[hend..hend + content_len];
        let body_text = String::from_utf8_lossy(raw_body).into_owned();

        let (status, ct, payload) = route(&headers, &body_text, &state).await;
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        );
        if sock.write_all(resp.as_bytes()).await.is_err() {
            return;
        }
        if sock.write_all(&payload).await.is_err() {
            return;
        }
        if headers.to_ascii_lowercase().contains("connection: close") {
            return;
        }
    }
}

fn param_from_raw(raw_body: &[u8], key: &str) -> Option<String> {
    let (_, value) = url::form_urlencoded::parse(raw_body).find(|(k, _)| k == key)?;
    Some(serde_json::from_str::<String>(&value).unwrap_or_else(|_| value.into_owned()))
}

async fn route(
    headers: &str,
    body: &str,
    state: &MockState,
) -> (&'static str, &'static str, Vec<u8>) {
    let combined = format!("{headers}\n{body}");
    tokio::time::sleep(Duration::from_millis(RTT_MS)).await;

    if combined.contains("SYNO.API.Info") {
        let data = serde_json::json!({
            "SYNO.NoteStation.Note": {"path":"entry.cgi","minVersion":1,"maxVersion":4},
            "SYNO.NoteStation.Notebook": {"path":"entry.cgi","minVersion":1,"maxVersion":2},
            "SYNO.NoteStation.Tag": {"path":"entry.cgi","minVersion":1,"maxVersion":2},
            "SYNO.NoteStation.Shortcut": {"path":"entry.cgi","minVersion":1,"maxVersion":1},
            "SYNO.NoteStation.Smart": {"path":"entry.cgi","minVersion":1,"maxVersion":1},
            "SYNO.NoteStation.Todo": {"path":"entry.cgi","minVersion":1,"maxVersion":2},
            "SYNO.Entry.Request": {"path":"entry.cgi","minVersion":1,"maxVersion":1}
        });
        return (
            "200 OK",
            "application/json",
            serde_json::json!({"success": true, "data": data})
                .to_string()
                .into_bytes(),
        );
    }

    if combined.contains("SYNO.Entry.Request") {
        let compound_str = param_from_raw(body.as_bytes(), "compound").unwrap_or_default();
        let calls: Vec<Value> = serde_json::from_str(&compound_str).unwrap_or_default();
        let mut results = Vec::new();
        let mut notes = state.notes.write().unwrap();
        for c in calls {
            let api = c.get("api").and_then(Value::as_str).unwrap_or("");
            let ver = c.get("version").and_then(Value::as_u64).unwrap_or(1);
            let method = c.get("method").and_then(Value::as_str).unwrap_or("");
            match (api, method) {
                ("SYNO.NoteStation.Notebook", "list") => {
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"total":1,"notebooks":[{"object_id":"nb_1","title":"NB","ver":"1"}]}}));
                }
                ("SYNO.NoteStation.Note", "list") if ver < 3 => {
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"total":notes.len(),"notes":notes.iter().map(|n| { let mut c = n.clone(); c.as_object_mut().unwrap().remove("content"); c }).collect::<Vec<_>>()}}));
                }
                ("SYNO.NoteStation.Note", "list") => {
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"total":0,"notes":[]}}));
                }
                ("SYNO.NoteStation.Tag", "list") => {
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"tags":[]}}));
                }
                ("SYNO.NoteStation.Shortcut", "list") => {
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"shortcuts":[]}}));
                }
                ("SYNO.NoteStation.Smart", "list") => {
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"smarts":[]}}));
                }
                ("SYNO.NoteStation.Todo", "list") => {
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"total":0,"todos":[]}}));
                }
                ("SYNO.NoteStation.Note", "get") => {
                    if let Some(oid) = c.get("object_id").and_then(Value::as_str)
                        && let Some(n) = notes
                            .iter()
                            .find(|n| n.get("object_id").and_then(Value::as_str) == Some(oid))
                    {
                        results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":n}));
                    } else {
                        results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":false,"error":{"code":1008}}));
                    }
                }
                ("SYNO.NoteStation.Note", "create") => {
                    let seq = state.next_remote.fetch_add(1, Ordering::SeqCst) + 10_000;
                    let remote_id = format!("{seq}_REMOTE");
                    let mut note_obj = c.clone();
                    note_obj["object_id"] = Value::String(remote_id.clone());
                    note_obj["ver"] = Value::String("1".into());
                    notes.push(note_obj.clone());
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"object_id":remote_id,"ver":"1"}}));
                }
                ("SYNO.NoteStation.Note", "set") => {
                    let oid = c.get("object_id").and_then(Value::as_str).unwrap_or("");
                    let mut found_ver = "2".to_string();
                    if let Some(existing) = notes
                        .iter_mut()
                        .find(|n| n.get("object_id").and_then(Value::as_str) == Some(oid))
                    {
                        let cur_v = existing
                            .get("ver")
                            .and_then(Value::as_str)
                            .unwrap_or("1")
                            .parse::<u64>()
                            .unwrap_or(1)
                            + 1;
                        found_ver = cur_v.to_string();
                        for (k, val) in c.as_object().into_iter().flatten() {
                            if !["api", "version", "method", "ver", "check_conflict"]
                                .contains(&k.as_str())
                            {
                                existing[k] = val.clone();
                            }
                        }
                        existing["ver"] = Value::String(found_ver.clone());
                    }
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{"object_id":oid,"ver":found_ver}}));
                }
                _ => {
                    results.push(serde_json::json!({"api":api,"version":ver,"method":method,"success":true,"data":{}}));
                }
            }
        }
        return (
            "200 OK",
            "application/json",
            serde_json::json!({"success":true,"data":{"result":results}})
                .to_string()
                .into_bytes(),
        );
    }

    {
        let notes = state.notes.read().unwrap();
        if combined.contains("SYNO.NoteStation.Note")
            && combined.contains("method=get")
            && let Some(oid) = param_from_raw(body.as_bytes(), "object_id")
            && let Some(n) = notes
                .iter()
                .find(|n| n.get("object_id").and_then(Value::as_str) == Some(oid.as_str()))
        {
            return (
                "200 OK",
                "application/json",
                serde_json::json!({"success":true,"data":n})
                    .to_string()
                    .into_bytes(),
            );
        }
    }

    if combined.contains("SYNO.NoteStation.Note") && combined.contains("method=create") {
        let seq = state.next_remote.fetch_add(1, Ordering::SeqCst) + 10_000;
        let remote_id = format!("{seq}_REMOTE");
        return (
            "200 OK",
            "application/json",
            serde_json::json!({"success":true,"data":{"object_id":remote_id,"ver":"1"}})
                .to_string()
                .into_bytes(),
        );
    }

    if combined.contains("SYNO.NoteStation.Note") && combined.contains("method=set") {
        return (
            "200 OK",
            "application/json",
            serde_json::json!({"success":true,"data":{"object_id":"remote","ver":"2"}})
                .to_string()
                .into_bytes(),
        );
    }

    (
        "200 OK",
        "application/json",
        r#"{"success":true,"data":{}}"#.as_bytes().to_vec(),
    )
}

fn make_local_note(id: &ObjectId, nb: &ObjectId, title: &str, i: usize) -> Note {
    Note {
        object_id: id.clone(),
        remote_object_id: if id.is_local() {
            None
        } else {
            Some(id.clone())
        },
        parent_id: nb.clone(),
        title: title.to_owned(),
        brief: format!("Brief {i}"),
        content: html_body(i),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: Default::default(),
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: if id.is_local() {
            String::new()
        } else {
            "1".into()
        },
        mtime: 1_700_000_000 + i as i64,
        ctime: 1_600_000_000 + i as i64,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec!["同步".into(), format!("tag{}", i % 7)],
        attachments: Default::default(),
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let scenario = args.get(1).map(String::as_str).unwrap_or("all");
    let scale: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1000);

    if scenario == "all" || scenario == "pull" {
        bench_initial_pull(scale).await;
    }
    if scenario == "all" || scenario == "incremental" {
        bench_incremental_pull(scale).await;
    }
    if scenario == "all" || scenario == "push" {
        bench_offline_push(scale).await;
    }
    if scenario == "all" || scenario == "noop" {
        bench_noop_pull(scale).await;
    }
}

async fn start_server(notes: Vec<Value>) -> (String, Arc<MockState>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(MockState {
        notes: std::sync::RwLock::new(notes),
        requests: AtomicUsize::new(0),
        non_compound_posts: std::sync::atomic::AtomicUsize::new(0),
        next_remote: AtomicUsize::new(0),
    });
    let st = state.clone();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            tokio::spawn(handle_conn(sock, st.clone()));
        }
    });
    (format!("http://{addr}"), state)
}

fn make_client(url: &str) -> SynoClient {
    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let c = SynoClient::new(url, verifier).unwrap();
    c.set_sid(Some("bench-sid".into()));
    c
}

async fn bench_initial_pull(n: usize) {
    let server_notes: Vec<Value> = (0..n)
        .map(|i| mock_note_json(&format!("{}_NOTE", i + 1000), "1", i))
        .collect();
    let (url, state) = start_server(server_notes).await;
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("pull.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.warm_search_index().unwrap();
    let client = make_client(&url);
    let engine = SyncEngine::new(client.clone());

    let t0 = Instant::now();
    let res = engine.pull_snapshot(&store, blobs.as_ref()).await;
    if let Err(ref _e) = res {}
    let res = res.unwrap();
    let elapsed = t0.elapsed();
    let reqs = state.requests.load(Ordering::SeqCst);
    match res {
        PullOutcome::Completed(s) => {
            println!(
                "[initial_pull n={n}] time={:.1}ms rtt_equiv={:.1}x notes_fetched={} http_reqs={reqs}",
                elapsed.as_secs_f64() * 1000.0,
                elapsed.as_secs_f64() * 1000.0 / RTT_MS as f64,
                s.notes_fetched,
            );
        }
        other => panic!("unexpected pull outcome: {other:?}"),
    }
}

async fn bench_incremental_pull(n: usize) {
    let server_notes: Vec<Value> = (0..n)
        .map(|i| mock_note_json(&format!("{}_NOTE", i + 1000), "1", i))
        .collect();
    let (url, _state) = start_server(server_notes.clone()).await;
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("inc.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.warm_search_index().unwrap();
    let client = make_client(&url);
    let engine = SyncEngine::new(client.clone());
    engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap();

    // Mutate 1% of remote notes (at least 10).
    let changed = (n / 100).max(10).min(n);
    let mut updated_notes = server_notes;
    for item in updated_notes.iter_mut().take(changed) {
        item["ver"] = Value::String("2".into());
    }
    let (url2, state2) = start_server(updated_notes).await;
    client.set_base_url(&url2);
    let t0 = Instant::now();
    let res = engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap();
    let elapsed = t0.elapsed();
    match res {
        PullOutcome::Completed(s) => {
            println!(
                "[incremental_pull n={n} changed={changed}] time={:.1}ms notes_fetched={} http_reqs={}",
                elapsed.as_secs_f64() * 1000.0,
                s.notes_fetched,
                state2.requests.load(Ordering::SeqCst)
            );
        }
        other => panic!("unexpected pull outcome: {other:?}"),
    }
}

async fn bench_noop_pull(n: usize) {
    let server_notes: Vec<Value> = (0..n)
        .map(|i| mock_note_json(&format!("{}_NOTE", i + 1000), "1", i))
        .collect();
    let (url, state) = start_server(server_notes).await;
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("noop.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.warm_search_index().unwrap();
    let client = make_client(&url);
    client.query_api_info("all").await.unwrap();
    let engine = SyncEngine::new(client);
    engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap();

    let reqs_before = state.requests.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let iters = 10;
    for _ in 0..iters {
        engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap();
    }
    let avg = t0.elapsed().as_secs_f64() * 1000.0 / iters as f64;
    let reqs_after = state.requests.load(Ordering::SeqCst);
    println!(
        "[noop_pull n={n}] avg_time={avg:.1}ms reqs_per_cycle={:.1}",
        (reqs_after - reqs_before) as f64 / iters as f64
    );
}

async fn bench_offline_push(n: usize) {
    let (url, state) = start_server(Vec::new()).await;
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("push.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    store.warm_search_index().unwrap();

    let nb = ObjectId::from("nb_1");
    store
        .save_notebook(
            &ds_types::Notebook {
                object_id: nb.clone(),
                remote_object_id: Some(nb.clone()),
                title: "NB".into(),
                owner: Default::default(),
                acl: None,
                ver: "1".into(),
                mtime: 1,
                ctime: 1,
                preset: false,
                stack: None,
                archive: false,
                perm: PermissionLevel::Rw,
                items: 0,
            },
            false,
        )
        .unwrap();

    for i in 0..n {
        let id = ObjectId::mint_local(ds_types::LocalPrefix::Note);
        let note = make_local_note(&id, &nb, &format!("Offline {i}"), i);
        store.save_note(&note, true).unwrap();
    }
    // Also enqueue SetNote on remote notes and DeleteNote.
    let remote_n: usize = n / 2;
    for i in 0..remote_n {
        let id = ObjectId::from(format!("{}_RNOTE", i + 50_000));
        let mut note = make_local_note(&id, &nb, &format!("Remote {i}"), i);
        store.save_note(&note, false).unwrap();
        note.title = format!("Edited {i}");
        store.save_note(&note, true).unwrap();
    }

    let client = make_client(&url);
    let engine = SyncEngine::new(client.clone());
    let queued = store.pending_non_conflict_sync_len().unwrap();
    let t0 = Instant::now();
    let rep = engine
        .sync_cycle(&store, blobs.as_ref(), i64::MAX, 10_000)
        .await
        .unwrap();
    let push_elapsed = t0.elapsed();
    let pushed = rep.pushed_count;
    // Pull after queue drained.
    let t1 = Instant::now();
    let _ = engine.pull_snapshot(&store, blobs.as_ref()).await.unwrap();
    let pull_after = t1.elapsed();
    println!(
        "[offline_push queued={queued}] push_time={:.1}ms pushed={pushed} pull_after={:.1}ms push_http_reqs={}",
        push_elapsed.as_secs_f64() * 1000.0,
        pull_after.as_secs_f64() * 1000.0,
        state.non_compound_posts.load(Ordering::SeqCst)
    );
}
