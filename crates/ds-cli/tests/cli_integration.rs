#![forbid(unsafe_code)]

use ds_cli::{CliError, CliOutput, run_cli};
use ds_core::crypto::encrypt_note_html;
use ds_storage::{CredentialVault, FsBlobStore, SqliteNoteStore};
use ds_types::ServerInfo;
use ds_types::id::ObjectId;
use ds_types::models::{Note, OwnerInfo, PermissionLevel};
use ds_types::traits::{NoteStore as _, VaultStore as _};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

fn run_ok(dir: &Path, args: &[&str]) -> Value {
    run_ok_stdin(dir, args, None)
}

fn run_ok_stdin(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> Value {
    let mut argv = vec!["--data-dir".to_owned(), dir.display().to_string()];
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    match run_cli(&argv, stdin).expect("CLI should succeed") {
        (CliOutput::Json(v), _) => v,
        (CliOutput::Raw(s), _) => Value::String(s),
        (CliOutput::Silent, _) => Value::Null,
    }
}

fn run_err(dir: &Path, args: &[&str]) -> CliError {
    let mut argv = vec!["--data-dir".to_owned(), dir.display().to_string()];
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    run_cli(&argv, None).expect_err("CLI should fail")
}

fn seed_encrypted_note(dir: &Path, nb_id: &ObjectId, note_id: &str, title: &str, tag: &str, recycle: bool) {
    let blobs = Arc::new(FsBlobStore::new(dir).unwrap());
    let store = SqliteNoteStore::open(dir.join("notestation.db")).unwrap().with_blob_store(blobs);
    let cipher = encrypt_note_html("<div>Secret</div>", "pass123").unwrap();
    let note = Note {
        object_id: ObjectId::from(note_id),
        remote_object_id: None,
        parent_id: nb_id.clone(),
        title: title.to_owned(),
        brief: String::new(),
        content: cipher,
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo { uid: 1024, display_name: "local".into() },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".into(),
        mtime: 1_700_000_000,
        ctime: 1_700_000_000,
        recycle,
        encrypt: true,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec![tag.to_owned()],
        attachments: BTreeMap::new(),
    };
    store.save_note(&note, false).unwrap();
}

#[test]
fn full_note_notebook_stack_tag_smart_shortcut_attachment_todo_and_io_workflow() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let schema = run_ok(dir, &["schema"]);
    assert_eq!(schema["encrypted_notes_allowed"], false);
    assert!(schema["commands"]["note"].is_object());

    // Notebooks & stacks
    let nb1 = run_ok(dir, &["notebook", "create", "Work", "--stack", "Projects"]);
    let nb1_id = nb1["object_id"].as_str().unwrap().to_owned();
    let nb2 = run_ok(dir, &["notebook", "create", "ArchiveBox"]);
    let nb2_id = nb2["object_id"].as_str().unwrap().to_owned();

    run_ok(dir, &["notebook", "update", "Work", "--preset"]);
    let stacks = run_ok(dir, &["stack", "list"]);
    assert_eq!(stacks["stacks"][0]["name"], "Projects");
    run_ok(dir, &["stack", "rename", "Projects", "Engineering"]);
    let nb1_get = run_ok(dir, &["notebook", "get", &nb1_id]);
    assert_eq!(nb1_get["stack"], "Engineering");

    // Create note from stdin Markdown + tags
    let created = run_ok_stdin(
        dir,
        &[
            "note", "create", "设计评审", "--md", "-", "--tag", "rust/cli", "--tag", "work",
            "--source-url", "https://example.com/spec", "--location", "Hangzhou",
        ],
        Some(b"# Summary\n\n- [x] Done task\n- [ ] Open task\n\n\xE4\xB8\xAD\xE6\x96\x87\xE5\x86\x85\xE5\xAE\xB9"),
    );
    let note_id = created["object_id"].as_str().unwrap().to_owned();
    assert_eq!(created["parent_id"], nb1_id);

    // Get in md/html/text and --raw
    let got_md = run_ok(dir, &["note", "get", &note_id]);
    assert!(got_md["content"].as_str().unwrap().contains("- [x] Done task"));
    let got_raw = run_ok(dir, &["note", "get", &note_id, "--format", "text", "--raw"]);
    assert!(got_raw.as_str().unwrap().contains("中文内容"));

    // Append & update & tag
    run_ok(dir, &["note", "append", &note_id, "--text", "Appended line"]);
    run_ok(dir, &["note", "tag", &note_id, "--add", "v2", "--remove", "work"]);
    let got_after = run_ok(dir, &["note", "get", &note_id, "--format", "text"]);
    assert!(got_after["content"].as_str().unwrap().contains("Appended line"));
    assert_eq!(got_after["tags"], serde_json::json!(["rust/cli", "v2"]));

    // Search (CJK + subtag)
    let search_cjk = run_ok(dir, &["note", "search", "中文", "--tag", "rust", "--include-subtags"]);
    assert_eq!(search_cjk["total"], 1);

    // Smart notebook
    let smart = run_ok(dir, &["smart", "create", "RustNotes", "--tag", "rust", "--include-subtags"]);
    let smart_id = smart["object_id"].as_str().unwrap().to_owned();
    let eval = run_ok(dir, &["smart", "eval", &smart_id]);
    assert_eq!(eval["total"], 1);

    // Shortcut
    run_ok(dir, &["shortcut", "add", &note_id, "--category", "note"]);
    assert_eq!(run_ok(dir, &["shortcut", "list"])["shortcuts"].as_array().unwrap().len(), 1);

    // Attachment add (image inline) -> copy note -> verify original attachment intact -> get & remove
    let img_path = tmp.path().join("pixel.png");
    let png_bytes: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
        0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
        0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
        0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    std::fs::write(&img_path, png_bytes).unwrap();
    let att = run_ok(dir, &["attachment", "add", &note_id, img_path.to_str().unwrap(), "--inline"]);
    let fid = att["file_id"].as_str().unwrap().to_owned();
    let copied = run_ok(dir, &["note", "copy", &note_id, "--notebook", &nb2_id, "--title", "Copy Note"]);
    let copy_id = copied["object_id"].as_str().unwrap().to_owned();
    assert_ne!(copy_id, note_id);
    assert_eq!(run_ok(dir, &["attachment", "list", &note_id])["attachments"].as_array().unwrap().len(), 1);
    let copy_atts = run_ok(dir, &["attachment", "list", &copy_id]);
    let copy_fid = copy_atts["attachments"][0]["file_id"].as_str().unwrap().to_owned();
    assert_ne!(copy_fid, fid);
    run_ok(dir, &["attachment", "remove", &copy_id, &copy_fid]);
    assert_eq!(run_ok(dir, &["attachment", "list", &copy_id])["attachments"].as_array().unwrap().len(), 0);
    let dl_path = tmp.path().join("downloaded.png");
    run_ok(dir, &["attachment", "get", &note_id, &fid, "--out", dl_path.to_str().unwrap()]);
    assert_eq!(std::fs::read(&dl_path).unwrap(), png_bytes);

    // Move, delete (soft), restore
    run_ok(dir, &["note", "move", &copy_id, "--notebook", &nb1_id]);
    run_ok(dir, &["note", "delete", &copy_id]);
    assert_eq!(run_ok(dir, &["note", "list", "--trash"])["total"], 1);
    run_ok(dir, &["note", "restore", &copy_id]);
    assert_eq!(run_ok(dir, &["note", "list", "--trash"])["total"], 0);

    // Tag rename & delete
    run_ok(dir, &["tag", "rename", "v2", "v3"]);
    assert!(run_ok(dir, &["tag", "list"])["tags"].as_array().unwrap().iter().any(|t| t["title"] == "v3"));
    run_ok(dir, &["tag", "delete", "v3"]);

    // To-Do CRUD + subtasks
    let todo = run_ok(dir, &[
        "todo", "create", "Ship CLI", "--due", "2026-12-31", "--priority", "high",
        "--note", &note_id, "--star", "--comment", "MVP",
    ]);
    let todo_id = todo["object_id"].as_str().unwrap().to_owned();
    let todo_upd = run_ok(dir, &[
        "todo", "update", &todo_id, "--done", "true", "--add-subtask", "Write tests",
    ]);
    let sub_id = todo_upd["subtasks"][0]["id"].as_str().unwrap().to_owned();
    let todo_tog = run_ok(dir, &["todo", "update", &todo_id, "--toggle-subtask", &sub_id]);
    assert_eq!(todo_tog["subtasks"][0]["done"], true);
    assert_eq!(run_ok(dir, &["todo", "list", "--done", "true", "--starred"])["todos"].as_array().unwrap().len(), 1);
    run_ok(dir, &["todo", "delete", &todo_id]);

    // Export note (md + html) & NSX round-trip into fresh profile
    let md_out = tmp.path().join("export.md");
    let html_out = tmp.path().join("export.html");
    let nsx_out = tmp.path().join("backup.nsx");
    run_ok(dir, &["export", "note", &note_id, "--format", "md", "--out", md_out.to_str().unwrap()]);
    run_ok(dir, &["export", "note", &note_id, "--format", "html", "--out", html_out.to_str().unwrap()]);
    assert!(std::fs::read_to_string(&html_out).unwrap().contains("data:image/png;base64,"));
    let nsx_stats = run_ok(dir, &["export", "nsx", "--out", nsx_out.to_str().unwrap(), "--include-todos"]);
    assert_eq!(nsx_stats["notes"], 2);

    let tmp2 = tempfile::tempdir().unwrap();
    let imp = run_ok(tmp2.path(), &["import", "nsx", nsx_out.to_str().unwrap()]);
    assert_eq!(imp["notes"], 2);

    // Sync status & local-only flag
    let sync_st = run_ok(dir, &["sync", "status"]);
    assert_eq!(sync_st["linked"], false);
    let before_pending = sync_st["pending_count"].as_u64().unwrap();
    run_ok(dir, &["--local-only", "notebook", "create", "LocalOnly"]);
    let after_pending = run_ok(dir, &["sync", "status"])["pending_count"].as_u64().unwrap();
    assert_eq!(before_pending, after_pending);

    // Stack dissolve & archive notebook guard
    run_ok(dir, &["stack", "delete", "Engineering"]);
    run_ok(dir, &["notebook", "update", &nb2_id, "--archive", "true"]);
    let ro_err = run_err(dir, &["note", "create", "Blocked", "--notebook", &nb2_id]);
    assert_eq!(ro_err.code, "READ_ONLY");
}

#[test]
fn encrypted_notes_are_strictly_forbidden_across_all_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let nb = run_ok(dir, &["notebook", "create", "Vault"]);
    let nb_id = ObjectId::from(nb["object_id"].as_str().unwrap());
    let plain = run_ok(dir, &["note", "create", "Plain Note", "--notebook", nb_id.as_str(), "--md", "Visible", "--tag", "shared-tag"]);
    let plain_id = plain["object_id"].as_str().unwrap().to_owned();
    let trash_plain = run_ok(dir, &["note", "create", "Trash Plain", "--notebook", nb_id.as_str(), "--md", "Bye"]);
    let trash_plain_id = trash_plain["object_id"].as_str().unwrap().to_owned();
    run_ok(dir, &["note", "delete", &trash_plain_id]);

    seed_encrypted_note(dir, &nb_id, "enc_active_1", "Secret Active", "shared-tag", false);
    seed_encrypted_note(dir, &nb_id, "enc_trash_1", "Secret Trash", "secret-only", true);

    // Hidden from list, search, smart eval, and shortcut list
    let list = run_ok(dir, &["note", "list"]);
    assert_eq!(list["total"], 1);
    assert_eq!(list["notes"][0]["object_id"], plain_id);

    let search = run_ok(dir, &["note", "search", "--tag", "shared-tag"]);
    assert_eq!(search["total"], 1);
    assert_eq!(search["notes"][0]["object_id"], plain_id);

    let smart = run_ok(dir, &["smart", "create", "AllShared", "--tag", "shared-tag"]);
    let eval = run_ok(dir, &["smart", "eval", smart["object_id"].as_str().unwrap()]);
    assert_eq!(eval["total"], 1);

    // Direct operations must all return ENCRYPTED_NOTE_FORBIDDEN (exit 3)
    for args in [
        vec!["note", "get", "enc_active_1"],
        vec!["note", "update", "enc_active_1", "--title", "Hacked"],
        vec!["note", "append", "enc_active_1", "--text", "Hacked"],
        vec!["note", "move", "enc_active_1", "--notebook", nb_id.as_str()],
        vec!["note", "copy", "enc_active_1"],
        vec!["note", "tag", "enc_active_1", "--add", "x"],
        vec!["note", "delete", "enc_active_1"],
        vec!["note", "delete", "enc_active_1", "--permanent"],
        vec!["note", "restore", "enc_trash_1"],
        vec!["attachment", "list", "enc_active_1"],
        vec!["attachment", "add", "enc_active_1", "/tmp/nonexistent"],
        vec!["attachment", "get", "enc_active_1", "f1", "--out", "/tmp/out"],
        vec!["attachment", "remove", "enc_active_1", "f1"],
        vec!["shortcut", "add", "enc_active_1", "--category", "note"],
        vec!["todo", "create", "Linked", "--note", "enc_active_1"],
        vec!["export", "note", "enc_active_1", "--format", "md"],
    ] {
        let err = run_err(dir, &args);
        assert_eq!(err.exit_code, 3, "expected exit 3 for {args:?}, got {err:?}");
        assert_eq!(err.code, "ENCRYPTED_NOTE_FORBIDDEN");
    }

    // Indirect: notebook delete blocked when notebook holds encrypted note
    let nb_del = run_err(dir, &["notebook", "delete", nb_id.as_str()]);
    assert_eq!(nb_del.exit_code, 3);

    // Indirect: tag rename & delete blocked when any encrypted note carries the tag
    assert_eq!(run_err(dir, &["tag", "rename", "shared-tag", "renamed"]).exit_code, 3);
    assert_eq!(run_err(dir, &["tag", "delete", "shared-tag"]).exit_code, 3);

    // Indirect: trash-empty deletes plain trashed note and skips encrypted trashed note
    let emptied = run_ok(dir, &["note", "trash-empty"]);
    assert_eq!(emptied["deleted"], 1);
    assert_eq!(emptied["skipped_encrypted"], 1);
    let check_store = SqliteNoteStore::open(dir.join("notestation.db")).unwrap();
    assert!(check_store.get_note(&ObjectId::from("enc_trash_1")).is_ok());

    // Indirect: export nsx skips encrypted notes; import nsx rejects encrypted archives
    let nsx_out = tmp.path().join("clean.nsx");
    let exp = run_ok(dir, &["export", "nsx", "--out", nsx_out.to_str().unwrap()]);
    assert_eq!(exp["notes"], 1);
    assert_eq!(exp["skipped_encrypted"], 1);

    let dir_clean = tempfile::tempdir().unwrap();
    let raw_enc_nsx = tmp.path().join("raw_enc.nsx");
    {
        let mut zip = zip::ZipWriter::new(File::create(&raw_enc_nsx).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("config.json", opts).unwrap();
        std::io::Write::write_all(&mut zip, br#"{"notebook":["nb1"],"note":["n1"],"todo":[]}"#).unwrap();
        zip.start_file("nb1", opts).unwrap();
        std::io::Write::write_all(&mut zip, br#"{"category":"notebook","title":"N","ctime":1,"mtime":1}"#).unwrap();
        zip.start_file("n1", opts).unwrap();
        let note_json = serde_json::json!({
            "category": "note",
            "parent_id": "nb1",
            "title": "Encrypted",
            "content": encrypt_note_html("<div>Secret</div>", "pw").unwrap(),
            "ctime": 1,
            "mtime": 1,
            "encrypt": true,
            "tag": []
        });
        std::io::Write::write_all(&mut zip, note_json.to_string().as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    let imp_err = run_err(dir_clean.path(), &["import", "nsx", raw_enc_nsx.to_str().unwrap()]);
    assert_eq!(imp_err.exit_code, 3);
    assert_eq!(run_ok(dir_clean.path(), &["status"])["counts"]["notebooks"], 0);
}

#[test]
fn compiled_binary_reports_json_envelopes_and_exact_exit_codes() {
    let bin = env!("CARGO_BIN_EXE_ds-note-cli");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();

    // Exit 0: status
    let ok = Command::new(bin)
        .args(["--data-dir", dir, "--compact", "status"])
        .output()
        .unwrap();
    assert_eq!(ok.status.code(), Some(0));
    let ok_json: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(ok_json["ok"], true);
    assert_eq!(ok_json["data"]["encrypted_notes_allowed"], false);

    // Exit 2: unknown flag
    let bad = Command::new(bin)
        .args(["--data-dir", dir, "note", "list", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    let bad_json: Value = serde_json::from_slice(&bad.stderr).unwrap();
    assert_eq!(bad_json["ok"], false);
    assert_eq!(bad_json["error"]["code"], "INVALID_ARGS");

    // Exit 4: not found
    let missing = Command::new(bin)
        .args(["--data-dir", dir, "note", "get", "nonexistent_note"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(4));
    let missing_json: Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(missing_json["error"]["code"], "NOT_FOUND");

    // Exit 3: encrypted note forbidden
    let nb = run_ok(tmp.path(), &["notebook", "create", "B"]);
    seed_encrypted_note(tmp.path(), &ObjectId::from(nb["object_id"].as_str().unwrap()), "enc_bin_1", "Enc", "t", false);
    let enc = Command::new(bin)
        .args(["--data-dir", dir, "note", "get", "enc_bin_1"])
        .output()
        .unwrap();
    assert_eq!(enc.status.code(), Some(3));
    let enc_json: Value = serde_json::from_slice(&enc.stderr).unwrap();
    assert_eq!(enc_json["error"]["code"], "ENCRYPTED_NOTE_FORBIDDEN");
}

fn spawn_sync_mock_server<F>(handler: F) -> (String, std::thread::JoinHandle<()>)
where
    F: Fn(&str, &str) -> String + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = stop.clone();

    let handle = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let start = std::time::Instant::now();
        while !stop_bg.load(std::sync::atomic::Ordering::Relaxed)
            && start.elapsed() < std::time::Duration::from_secs(10)
        {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    while let Ok(n) = stream.read(&mut chunk) {
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if header_end.is_none()
                            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&buf[..pos]);
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':')
                                    && k.trim().eq_ignore_ascii_case("content-length")
                                {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                        if let Some(end) = header_end
                            && buf.len() >= end + content_len
                        {
                            break;
                        }
                    }
                    let req = String::from_utf8_lossy(&buf).into_owned();
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                    let body_json = handler(path, &req);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body_json.len(),
                        body_json
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    (format!("http://{addr}"), handle)
}

fn mock_compound_empty_snapshot() -> String {
    serde_json::json!({
        "success": true,
        "data": {
            "result": [
                { "api": "SYNO.NoteStation.Notebook", "version": 2, "method": "list", "success": true, "data": { "notebooks": [], "total": 0 } },
                { "api": "SYNO.NoteStation.Note", "version": 2, "method": "list", "success": true, "data": { "notes": [], "total": 0 } },
                { "api": "SYNO.NoteStation.Tag", "version": 1, "method": "list", "success": true, "data": { "tags": [] } },
                { "api": "SYNO.NoteStation.Shortcut", "version": 1, "method": "list", "success": true, "data": { "shortcuts": [] } },
                { "api": "SYNO.NoteStation.Todo", "version": 2, "method": "list", "success": true, "data": { "todos": [], "total": 0 } },
                { "api": "SYNO.NoteStation.Smart", "version": 1, "method": "list", "success": true, "data": { "smart_notebooks": [] } },
                { "api": "SYNO.NoteStation.Note", "version": 3, "method": "list", "success": true, "data": { "notes": [], "total": 0 } }
            ]
        }
    })
    .to_string()
}

#[test]
fn sync_run_completes_pull_against_mock_server() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let (base_url, _server) = spawn_sync_mock_server(|_path, req| {
        if req.contains("SYNO.API.Info") {
            serde_json::json!({
                "success": true,
                "data": {
                    "SYNO.NoteStation.Notebook": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 2 },
                    "SYNO.NoteStation.Note": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 4 },
                    "SYNO.NoteStation.Tag": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Shortcut": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Todo": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 2 },
                    "SYNO.NoteStation.Smart": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 }
                }
            })
            .to_string()
        } else if req.contains("SYNO.Entry.Request") {
            mock_compound_empty_snapshot()
        } else {
            r#"{"success":true,"data":{}}"#.to_owned()
        }
    });

    let vault = CredentialVault::open(dir).unwrap();
    vault
        .save_server_info(&ServerInfo {
            host: base_url.clone(),
            server_input: base_url,
            username: "scott".into(),
            sid: "valid_sid".into(),
            did: None,
            syno_token: None,
            quickconnect: false,
            quick_id: None,
            uid: 1024,
            is_admin: false,
            build_version: 813,
        })
        .unwrap();

    let res = run_ok(dir, &["sync", "run"]);
    assert_eq!(res["pushed_count"], 0);
    assert_eq!(res["pull"]["status"], "completed");
}

#[test]
fn sync_run_queries_api_info_before_push_to_use_discovered_cgi_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    run_ok(dir, &["notebook", "create", "LocalNB"]);

    let seen_paths = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_bg = seen_paths.clone();

    let (base_url, _server) = spawn_sync_mock_server(move |path, req| {
        seen_bg.lock().unwrap().push(format!("{path} :: {}", req.lines().last().unwrap_or("")));
        if req.contains("SYNO.API.Info") {
            serde_json::json!({
                "success": true,
                "data": {
                    "SYNO.NoteStation.Notebook": { "path": "custom_nb.cgi", "minVersion": 1, "maxVersion": 2 },
                    "SYNO.NoteStation.Note": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 4 },
                    "SYNO.NoteStation.Tag": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Shortcut": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Todo": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 2 },
                    "SYNO.NoteStation.Smart": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 }
                }
            })
            .to_string()
        } else if path.contains("custom_nb.cgi") && req.contains("method=create") {
            r#"{"success":true,"data":{"object_id":"nb_remote_custom"}}"#.to_owned()
        } else if req.contains("SYNO.Entry.Request") {
            mock_compound_empty_snapshot()
        } else {
            r#"{"success":true,"data":{}}"#.to_owned()
        }
    });

    let vault = CredentialVault::open(dir).unwrap();
    vault
        .save_server_info(&ServerInfo {
            host: base_url.clone(),
            server_input: base_url,
            username: "scott".into(),
            sid: "valid_sid".into(),
            did: None,
            syno_token: None,
            quickconnect: false,
            quick_id: None,
            uid: 1024,
            is_admin: false,
            build_version: 813,
        })
        .unwrap();

    let res = run_ok(dir, &["sync", "run"]);
    assert_eq!(res["pushed_count"], 1);
    let paths = seen_paths.lock().unwrap();
    assert!(
        paths.iter().any(|p| p.starts_with("/webapi/custom_nb.cgi")),
        "expected CreateNotebook push to hit discovered /webapi/custom_nb.cgi, got: {:?}",
        *paths
    );
}

#[test]
fn sync_run_accumulates_pushed_count_and_respects_max_push_across_silent_reauth() {
    let mod_hex = format!("b{}f", "a".repeat(254));

    // Case A: --max-push 3, item 1 succeeds, item 2 hits 105 -> silent_reauth -> item 2 succeeds.
    // Total pushed_count must be 2 (not overwritten to 1).
    let tmp_a = tempfile::tempdir().unwrap();
    let dir_a = tmp_a.path();
    run_ok(dir_a, &["notebook", "create", "NB1"]);
    run_ok(dir_a, &["notebook", "create", "NB2"]);

    let stale_creates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stale_bg = stale_creates.clone();
    let mod_a = mod_hex.clone();

    let (base_a, _srv_a) = spawn_sync_mock_server(move |_path, req| {
        if req.contains("SYNO.API.Info") {
            serde_json::json!({
                "success": true,
                "data": {
                    "SYNO.API.Auth": { "path": "auth.cgi", "minVersion": 1, "maxVersion": 6 },
                    "SYNO.API.Encryption": { "path": "encryption.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Notebook": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 2 },
                    "SYNO.NoteStation.Note": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 4 },
                    "SYNO.NoteStation.Tag": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Shortcut": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Todo": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 2 },
                    "SYNO.NoteStation.Smart": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 }
                }
            })
            .to_string()
        } else if req.contains("SYNO.API.Encryption") {
            serde_json::json!({
                "success": true,
                "data": { "cipherkey": "__c", "public_key": mod_a, "ciphertoken": "__t", "server_time": 1_700_000_000i64 }
            })
            .to_string()
        } else if req.contains("SYNO.API.Auth") {
            r#"{"success":true,"data":{"sid":"fresh_sid"}}"#.to_owned()
        } else if req.contains("SYNO.NoteStation.Notebook") && req.contains("method=create") {
            if req.contains("_sid=stale_sid") {
                let n = stale_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    r#"{"success":true,"data":{"object_id":"nb_r1"}}"#.to_owned()
                } else {
                    r#"{"success":false,"error":{"code":105}}"#.to_owned()
                }
            } else {
                r#"{"success":true,"data":{"object_id":"nb_r2"}}"#.to_owned()
            }
        } else if req.contains("SYNO.Entry.Request") {
            mock_compound_empty_snapshot()
        } else {
            r#"{"success":true,"data":{}}"#.to_owned()
        }
    });

    let vault_a = CredentialVault::open(dir_a).unwrap();
    vault_a
        .save_server_info(&ServerInfo {
            host: base_a.clone(),
            server_input: base_a,
            username: "scott".into(),
            sid: "stale_sid".into(),
            did: None,
            syno_token: None,
            quickconnect: false,
            quick_id: None,
            uid: 1024,
            is_admin: false,
            build_version: 813,
        })
        .unwrap();
    vault_a.save_secret("scott", "pw123").unwrap();

    let res_a = run_ok(dir_a, &["sync", "run", "--max-push", "3"]);
    assert_eq!(res_a["pushed_count"], 2, "must accumulate pushes across reauth: {res_a}");
    assert_eq!(res_a["pull"]["status"], "completed");

    // Case B: --max-push 1 with 2 pending items; Cycle 1 pushes 1 item then pull hits 105 ->
    // silent_reauth -> Cycle 2 must have remaining_push = 0 and leave the 2nd item pending.
    let tmp_b = tempfile::tempdir().unwrap();
    let dir_b = tmp_b.path();
    run_ok(dir_b, &["notebook", "create", "NB3"]);
    run_ok(dir_b, &["notebook", "create", "NB4"]);

    let mod_b = mod_hex;
    let (base_b, _srv_b) = spawn_sync_mock_server(move |_path, req| {
        if req.contains("SYNO.API.Info") {
            serde_json::json!({
                "success": true,
                "data": {
                    "SYNO.API.Auth": { "path": "auth.cgi", "minVersion": 1, "maxVersion": 6 },
                    "SYNO.API.Encryption": { "path": "encryption.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Notebook": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 2 },
                    "SYNO.NoteStation.Note": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 4 },
                    "SYNO.NoteStation.Tag": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Shortcut": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 },
                    "SYNO.NoteStation.Todo": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 2 },
                    "SYNO.NoteStation.Smart": { "path": "entry.cgi", "minVersion": 1, "maxVersion": 1 }
                }
            })
            .to_string()
        } else if req.contains("SYNO.API.Encryption") {
            serde_json::json!({
                "success": true,
                "data": { "cipherkey": "__c", "public_key": mod_b, "ciphertoken": "__t", "server_time": 1_700_000_000i64 }
            })
            .to_string()
        } else if req.contains("SYNO.API.Auth") {
            r#"{"success":true,"data":{"sid":"fresh_sid_b"}}"#.to_owned()
        } else if req.contains("SYNO.NoteStation.Notebook") && req.contains("method=create") {
            r#"{"success":true,"data":{"object_id":"nb_r3"}}"#.to_owned()
        } else if req.contains("SYNO.Entry.Request") {
            if req.contains("_sid=stale_sid") {
                r#"{"success":false,"error":{"code":105}}"#.to_owned()
            } else {
                mock_compound_empty_snapshot()
            }
        } else {
            r#"{"success":true,"data":{}}"#.to_owned()
        }
    });

    let vault_b = CredentialVault::open(dir_b).unwrap();
    vault_b
        .save_server_info(&ServerInfo {
            host: base_b.clone(),
            server_input: base_b,
            username: "scott".into(),
            sid: "stale_sid".into(),
            did: None,
            syno_token: None,
            quickconnect: false,
            quick_id: None,
            uid: 1024,
            is_admin: false,
            build_version: 813,
        })
        .unwrap();
    vault_b.save_secret("scott", "pw123").unwrap();

    let res_b = run_ok(dir_b, &["sync", "run", "--max-push", "1"]);
    assert_eq!(res_b["pushed_count"], 1, "must not exceed --max-push 1 across retry: {res_b}");
    assert_eq!(res_b["pull"]["status"], "deferred_pending_push");
    assert_eq!(run_ok(dir_b, &["sync", "status"])["pending_count"], 1);
}

#[test]
fn preset_notebook_delete_rejected_and_stack_ops_use_notebook_set() {
    use ds_types::sync_types::SyncActionKind;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let a = run_ok(dir, &["notebook", "create", "NbA", "--stack", "StackOne"]);
    let b = run_ok(dir, &["notebook", "create", "NbB", "--stack", "StackOne"]);
    let a_id = a["object_id"].as_str().unwrap().to_owned();
    let b_id = b["object_id"].as_str().unwrap().to_owned();

    run_ok(dir, &["notebook", "update", &a_id, "--preset"]);
    let err = run_err(dir, &["notebook", "delete", &a_id]);
    assert_eq!(err.code, "READ_ONLY");
    let list = run_ok(dir, &["notebook", "list"]);
    assert!(list["notebooks"].as_array().unwrap().iter().any(|n| n["object_id"] == a_id));

    run_ok(dir, &["stack", "rename", "StackOne", "StackTwo"]);
    let store = SqliteNoteStore::open(dir.join("notestation.db")).unwrap();
    let pending = store.list_pending_sync().unwrap();
    assert!(!pending.iter().any(|i| i.action == SyncActionKind::SetStack || i.action == SyncActionKind::DeleteStack));
    for id in [&a_id, &b_id] {
        let item = pending.iter().find(|i| i.source_id.as_str() == id).unwrap();
        let v: Value = serde_json::from_str(&item.payload_json).unwrap();
        assert_eq!(v["stack"], "StackTwo", "renamed stack must be in queued notebook payload");
    }

    run_ok(dir, &["stack", "delete", "StackTwo"]);
    let pending = store.list_pending_sync().unwrap();
    assert!(!pending.iter().any(|i| i.action == SyncActionKind::DeleteStack));
    for id in [&a_id, &b_id] {
        let item = pending.iter().find(|i| i.source_id.as_str() == id).unwrap();
        let v: Value = serde_json::from_str(&item.payload_json).unwrap();
        assert!(v["stack"].is_null(), "dissolved stack must be cleared in queued notebook payload");
    }
}
