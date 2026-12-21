#![forbid(unsafe_code)]

use ds_cli::{CliError, CliOutput, run_cli};
use ds_core::crypto::encrypt_note_html;
use ds_storage::{CredentialVault, FsBlobStore, SqliteNoteStore};
use ds_types::id::ObjectId;
use ds_types::models::{Note, OwnerInfo, PermissionLevel};
use ds_types::traits::NoteStore as _;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct RecordedRequest {
    path: String,
    auth: Option<String>,
    body: String,
}

struct MockAiServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl MockAiServer {
    fn start<F>(responder: F) -> Self
    where
        F: Fn(&RecordedRequest) -> String + Send + Sync + 'static,
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let reqs_bg = requests.clone();
        let responder = Arc::new(responder);
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();

        let join = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("mock server tokio runtime");
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock AI");
                let addr = listener.local_addr().unwrap();
                addr_tx.send(addr).unwrap();

                loop {
                    tokio::select! {
                        _ = &mut shutdown_rx => break,
                        accept_res = listener.accept() => {
                            let Ok((mut stream, _)) = accept_res else { break };
                            let reqs_clone = reqs_bg.clone();
                            let resp_fn = responder.clone();
                            tokio::spawn(async move {
                                let Some(req) = read_http_request(&mut stream).await else { return };
                                let reply_content = resp_fn(&req);
                                reqs_clone.lock().unwrap().push(req);
                                let payload = json!({
                                    "id": "chatcmpl-mock",
                                    "model": "mock-gpt",
                                    "choices": [{
                                        "index": 0,
                                        "message": { "role": "assistant", "content": reply_content },
                                        "finish_reason": "stop"
                                    }],
                                    "usage": {
                                        "prompt_tokens": 10,
                                        "completion_tokens": 20,
                                        "total_tokens": 30
                                    }
                                })
                                .to_string();
                                let http_resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    payload.len(),
                                    payload
                                );
                                let _ = stream.write_all(http_resp.as_bytes()).await;
                                let _ = stream.shutdown().await;
                            });
                        }
                    }
                }
            });
        });

        let addr = addr_rx.recv().expect("mock AI bind address");
        Self {
            base_url: format!("http://{addr}/v1"),
            requests,
            shutdown_tx: Some(shutdown_tx),
            join: Some(join),
        }
    }

    fn take_requests(&self) -> Vec<RecordedRequest> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

impl Drop for MockAiServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = headers_str.lines();
    let first = lines.next()?;
    let path = first.split_whitespace().nth(1)?.to_owned();
    let mut content_len = 0usize;
    let mut auth = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("authorization") {
                auth = Some(v.trim().to_owned());
            }
        }
    }
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..buf.len().min(header_end + content_len)])
        .into_owned();
    Some(RecordedRequest { path, auth, body })
}

fn run_ok(dir: &Path, args: &[&str]) -> Value {
    let mut argv = vec!["--data-dir".to_owned(), dir.display().to_string()];
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    match run_cli(&argv, None).expect("CLI should succeed") {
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

fn seed_encrypted_note(dir: &Path, nb_id: &ObjectId, note_id: &str, title: &str, flag: bool) {
    let blobs = Arc::new(FsBlobStore::new(dir).unwrap());
    let store = SqliteNoteStore::open(dir.join("notestation.db"))
        .unwrap()
        .with_blob_store(blobs);
    let cipher = encrypt_note_html("<div>Top Secret Payload</div>", "secret-pass").unwrap();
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
        owner: OwnerInfo {
            uid: 1024,
            display_name: "local".into(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".into(),
        mtime: 1_700_000_000,
        ctime: 1_700_000_000,
        recycle: false,
        encrypt: flag,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec!["shared".to_owned()],
        attachments: BTreeMap::new(),
    };
    store.save_note(&note, false).unwrap();
}

#[test]
fn cli_ai_config_vault_isolation_local_only_and_prompts() {
    let server = MockAiServer::start(|_| "OK".to_owned());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // Schema must advertise `ai` subcommands
    let schema = run_ok(dir, &["schema"]);
    assert!(schema["commands"]["ai"]["subcommands"]["batch"].is_string());
    assert!(schema["commands"]["ai"]["subcommands"]["smart-query"].is_string());

    // Set provider with --api-key
    let secret = "sk-cli-vault-only-secret-987654";
    let set_out = run_ok(
        dir,
        &[
            "ai",
            "config",
            "set-provider",
            "--id",
            "local-openai",
            "--kind",
            "openai",
            "--base-url",
            &server.base_url,
            "--model",
            "gpt-4o-mini",
            "--name",
            "Local Mock",
            "--api-key",
            secret,
            "--activate",
        ],
    );
    assert_eq!(set_out["enabled"], true);
    assert_eq!(set_out["active_profile_id"], "local-openai");
    assert_eq!(set_out["profile"]["has_api_key"], true);
    assert_eq!(set_out["profile"]["api_key"], "[REDACTED]");
    assert!(!set_out.to_string().contains(secret));

    // `ai config show` must redact API key
    let shown = run_ok(dir, &["ai", "config", "show"]);
    assert!(!shown.to_string().contains(secret));
    assert_eq!(shown["profiles"][0]["has_api_key"], true);
    assert_eq!(shown["profiles"][0]["api_key"], "[REDACTED]");

    // Verify API key is stored ONLY in CredentialVault and NEVER in UserSetting JSON
    let store = SqliteNoteStore::open(dir.join("notestation.db")).unwrap();
    let settings = store.load_settings().unwrap();
    let settings_json = serde_json::to_string(&settings).unwrap();
    assert!(!settings_json.contains(secret));
    let vault = CredentialVault::open(dir).unwrap();
    assert_eq!(
        ds_ai::load_api_key(&vault, "local-openai").unwrap().as_deref(),
        Some(secret)
    );

    // `ai config test` hits mock server with Bearer token from vault
    let conn = run_ok(dir, &["ai", "config", "test"]);
    assert_eq!(conn["ok"], true);
    let reqs = server.take_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].path, "/v1/chat/completions");
    assert_eq!(reqs[0].auth.as_deref(), Some("Bearer sk-cli-vault-only-secret-987654"));

    // `--api-key-env` via compiled binary stores env secret into vault only
    let env_secret = "sk-env-var-secret-555555";
    let bin_out = Command::new(env!("CARGO_BIN_EXE_ds-note-cli"))
        .arg("--data-dir")
        .arg(dir)
        .args([
            "ai",
            "config",
            "set-provider",
            "--id",
            "remote-cloud",
            "--kind",
            "openai",
            "--base-url",
            "https://api.example.com/v1",
            "--model",
            "gpt-4o",
            "--api-key-env",
            "DS_TEST_AI_ENV_KEY",
            "--activate",
        ])
        .env("DS_TEST_AI_ENV_KEY", env_secret)
        .output()
        .expect("run ds-note-cli binary");
    assert!(bin_out.status.success(), "stderr: {}", String::from_utf8_lossy(&bin_out.stderr));
    let stdout_str = String::from_utf8_lossy(&bin_out.stdout);
    assert!(!stdout_str.contains(env_secret));
    assert_eq!(
        ds_ai::load_api_key(&vault, "remote-cloud").unwrap().as_deref(),
        Some(env_secret)
    );
    let settings_after = serde_json::to_string(&store.load_settings().unwrap()).unwrap();
    assert!(!settings_after.contains(env_secret));

    // `set-local-only true` blocks non-loopback endpoint
    let lo = run_ok(dir, &["ai", "config", "set-local-only", "true"]);
    assert_eq!(lo["local_only"], true);
    let blocked = run_err(dir, &["ai", "config", "test", "--profile", "remote-cloud"]);
    assert_eq!(blocked.code, "LOCAL_ONLY_BLOCKED");
    // Loopback profile still works under local_only=true
    let ok_local = run_ok(dir, &["ai", "config", "test", "--profile", "local-openai"]);
    assert_eq!(ok_local["ok"], true);

    // Custom prompt CRUD (`#10`)
    let before_prompts = run_ok(dir, &["ai", "prompt", "list"]);
    let builtin_count = before_prompts["prompts"].as_array().unwrap().len();
    assert!(builtin_count >= 10);

    let added = run_ok(
        dir,
        &[
            "ai",
            "prompt",
            "add",
            "weekly_digest",
            "--name",
            "Weekly Digest",
            "--description",
            "Turn note into weekly status bullets",
            "--system",
            "Return concise bullets only.",
            "--template",
            "Summarize for weekly standup:\n{{content}}",
            "--scope",
            "note",
        ],
    );
    assert_eq!(added["id"], "weekly_digest");
    assert_eq!(added["builtin"], false);

    let note_prompts = run_ok(dir, &["ai", "prompt", "list", "--scope", "note"]);
    assert!(
        note_prompts["prompts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "weekly_digest")
    );

    let del = run_ok(dir, &["ai", "prompt", "delete", "weekly_digest"]);
    assert_eq!(del["deleted"], true);
    let del_builtin = run_err(dir, &["ai", "prompt", "delete", "rewrite_polish"]);
    assert_eq!(del_builtin.code, "NOT_FOUND");
    assert_eq!(del_builtin.exit_code, 4);
}

#[test]
fn cli_ai_single_note_workflows_dry_run_and_apply() {
    let server = MockAiServer::start(|req| {
        if req.body.contains("Suggest a single concise title") {
            json!({ "title": "Rust Async Architecture Notes" }).to_string()
        } else if req.body.contains("TL;DR summary") {
            json!({
                "title": "Rust Async Architecture Notes",
                "summary": "Covers Tokio runtime setup and structured concurrency.",
                "key_points": ["Use bounded channels", "Avoid blocking on async threads"]
            })
            .to_string()
        } else if req.body.contains("personal knowledge organizer") {
            json!({
                "existing_tags": ["project/rust"],
                "new_tags": ["architecture"],
                "suggested_notebook_title": "Engineering",
                "rationale": "Matches Rust engineering notes."
            })
            .to_string()
        } else if req.body.contains("Extract actionable to-dos") {
            json!({
                "todos": [{
                    "title": "Add timeout guard to HTTP client",
                    "priority": "high",
                    "due_date": "2026-12-31",
                    "subtasks": ["Configure 30s timeout", "Add unit test"],
                    "comment": "From architecture review"
                }]
            })
            .to_string()
        } else if req.body.contains("Synthesize these") {
            json!({
                "title": "Combined Engineering Brief",
                "markdown": "# Combined Engineering Brief\n\nMerged insights from both notes.",
                "suggested_tags": ["project/rust", "brief"]
            })
            .to_string()
        } else if req.body.contains("natural-language note search requests") {
            if req.body.contains("encrypted notes") {
                json!({
                    "title": "Secret Search",
                    "explanation": "Requested encrypted notes",
                    "query": { "keyword": "", "encrypt": true }
                })
                .to_string()
            } else {
                json!({
                    "title": "Rust Engineering Notes",
                    "explanation": "Notes tagged project/rust in Engineering notebook",
                    "query": {
                        "keyword": "",
                        "tags": ["project/rust"],
                        "notebook_id": "Engineering",
                        "include_subtags": true
                    }
                })
                .to_string()
            }
        } else {
            // `ai run` rewrite / custom prompt
            "# Polished Note\n\n- Cleaner bullet one\n- Cleaner bullet two".to_owned()
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    run_ok(
        dir,
        &[
            "ai",
            "config",
            "set-provider",
            "--id",
            "mock",
            "--kind",
            "openai",
            "--base-url",
            &server.base_url,
            "--model",
            "mock-gpt",
            "--activate",
        ],
    );

    let nb_work = run_ok(dir, &["notebook", "create", "Work"]);
    let nb_work_id = nb_work["object_id"].as_str().unwrap().to_owned();
    run_ok(dir, &["notebook", "update", &nb_work_id, "--preset"]);
    let nb_eng = run_ok(dir, &["notebook", "create", "Engineering", "--stack", "Tech"]);
    let nb_eng_id = nb_eng["object_id"].as_str().unwrap().to_owned();

    let n1 = run_ok(
        dir,
        &[
            "note",
            "create",
            "Draft 1",
            "--notebook",
            &nb_work_id,
            "--md",
            "# Draft\n\nNeed timeout guard for Tokio HTTP client.",
            "--tag",
            "project/rust",
        ],
    );
    let n1_id = n1["object_id"].as_str().unwrap().to_owned();

    let n2 = run_ok(
        dir,
        &[
            "note",
            "create",
            "Draft 2",
            "--notebook",
            &nb_work_id,
            "--md",
            "Second note about CLI workflows and MCP.",
        ],
    );
    let n2_id = n2["object_id"].as_str().unwrap().to_owned();

    // 1. ai title dry-run vs --apply
    let title_dry = run_ok(dir, &["ai", "title", &n1_id]);
    assert_eq!(title_dry["applied"], false);
    assert_eq!(title_dry["suggested_title"], "Rust Async Architecture Notes");
    assert_eq!(run_ok(dir, &["note", "get", &n1_id])["title"], "Draft 1");

    let title_apply = run_ok(dir, &["ai", "title", &n1_id, "--apply"]);
    assert_eq!(title_apply["applied"], true);
    assert_eq!(
        run_ok(dir, &["note", "get", &n1_id])["title"],
        "Rust Async Architecture Notes"
    );

    // 2. ai summarize dry-run vs --prepend
    let sum_dry = run_ok(dir, &["ai", "summarize", &n1_id]);
    assert_eq!(sum_dry["prepended"], false);
    assert!(!run_ok(dir, &["note", "get", &n1_id])["content"].as_str().unwrap().contains("TL;DR"));

    let sum_pre = run_ok(dir, &["ai", "summarize", &n1_id, "--prepend"]);
    assert_eq!(sum_pre["prepended"], true);
    let after_pre = run_ok(dir, &["note", "get", &n1_id, "--format", "text"]);
    assert!(after_pre["content"].as_str().unwrap().contains("Tokio runtime setup"));

    // 3. ai tag dry-run, --move-notebook without --apply error, then --apply --move-notebook
    let tag_dry = run_ok(dir, &["ai", "tag", &n1_id]);
    assert_eq!(tag_dry["applied"], false);
    assert_eq!(tag_dry["suggested_notebook_id"], nb_eng_id);
    assert_eq!(run_ok(dir, &["note", "get", &n1_id])["parent_id"], nb_work_id);

    let move_err = run_err(dir, &["ai", "tag", &n1_id, "--move-notebook"]);
    assert_eq!(move_err.code, "INVALID_ARGS");

    let tag_apply = run_ok(dir, &["ai", "tag", &n1_id, "--apply", "--move-notebook"]);
    assert_eq!(tag_apply["applied"], true);
    assert_eq!(tag_apply["moved_notebook"], true);
    assert_eq!(tag_apply["parent_id"], nb_eng_id);
    let after_tag = run_ok(dir, &["note", "get", &n1_id]);
    assert_eq!(after_tag["parent_id"], nb_eng_id);
    assert!(
        after_tag["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "architecture")
    );

    // 4. ai todos dry-run vs --apply
    let todos_dry = run_ok(dir, &["ai", "todos", &n1_id]);
    assert_eq!(todos_dry["applied"], false);
    assert_eq!(todos_dry["extracted"].as_array().unwrap().len(), 1);
    assert!(run_ok(dir, &["todo", "list"])["todos"].as_array().unwrap().is_empty());

    let todos_apply = run_ok(dir, &["ai", "todos", &n1_id, "--apply"]);
    assert_eq!(todos_apply["applied"], true);
    assert_eq!(todos_apply["created_todos"].as_array().unwrap().len(), 1);
    let persisted_todos = run_ok(dir, &["todo", "list", "--note", &n1_id]);
    assert_eq!(persisted_todos["todos"].as_array().unwrap().len(), 1);
    assert_eq!(
        persisted_todos["todos"][0]["subtasks"].as_array().unwrap().len(),
        2
    );

    // 5. ai synthesize dry-run vs --apply
    let synth_dry = run_ok(
        dir,
        &[
            "ai",
            "synthesize",
            "--note",
            &n1_id,
            "--note",
            &n2_id,
            "--notebook",
            "Work",
            "--prompt",
            "synthesize_brief",
        ],
    );
    assert_eq!(synth_dry["applied"], false);
    assert!(synth_dry["created_note"].is_null());

    let synth_apply = run_ok(
        dir,
        &[
            "ai",
            "synthesize",
            "--note",
            &n1_id,
            "--note",
            &n2_id,
            "--notebook",
            "Work",
            "--title",
            "Override Brief Title",
            "--apply",
        ],
    );
    assert_eq!(synth_apply["applied"], true);
    assert_eq!(synth_apply["title"], "Override Brief Title");
    let synth_id = synth_apply["created_note"]["object_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        run_ok(dir, &["note", "get", &synth_id])["content"]
            .as_str()
            .unwrap()
            .contains("Merged insights")
    );

    // 6. ai smart-query dry-run, encrypted rejection, and --save
    let sq_dry = run_ok(dir, &["ai", "smart-query", "Rust notes in Engineering"]);
    assert_eq!(sq_dry["saved"], false);
    assert_eq!(sq_dry["matched_total"], 1);
    assert_eq!(sq_dry["matched_notes"][0]["object_id"], n1_id);
    assert!(run_ok(dir, &["smart", "list"])["smart_notebooks"].as_array().unwrap().is_empty());

    let sq_enc = run_err(dir, &["ai", "smart-query", "Show encrypted notes"]);
    assert_eq!(sq_enc.code, "ENCRYPTED_NOTE_FORBIDDEN");
    assert_eq!(sq_enc.exit_code, 3);

    let sq_save = run_ok(
        dir,
        &[
            "ai",
            "smart-query",
            "Rust notes in Engineering",
            "--title",
            "Saved Rust Smart",
            "--save",
        ],
    );
    assert_eq!(sq_save["saved"], true);
    let smart_id = sq_save["smart_notebook"]["object_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(run_ok(dir, &["smart", "eval", &smart_id])["total"], 1);

    // 7. ai run with custom prompt template (dry-run diff vs --apply) and ad-hoc instruction
    run_ok(
        dir,
        &[
            "ai",
            "prompt",
            "add",
            "polish_custom",
            "--name",
            "Polish Custom",
            "--template",
            "Polish:\n{{content}}",
        ],
    );
    let run_dry = run_ok(dir, &["ai", "run", &n2_id, "--prompt", "polish_custom"]);
    assert_eq!(run_dry["applied"], false);
    assert_eq!(run_dry["prompt"], "polish_custom");
    assert!(run_dry["unified_diff"].as_str().unwrap().contains("+ # Polished Note"));
    assert!(run_dry["diff_summary"]["added"].as_u64().unwrap() >= 1);
    assert!(
        run_ok(dir, &["note", "get", &n2_id])["content"]
            .as_str()
            .unwrap()
            .contains("Second note")
    );

    let run_apply = run_ok(
        dir,
        &[
            "ai",
            "run",
            &n2_id,
            "--prompt",
            "Rewrite as clean bullet points",
            "--apply",
        ],
    );
    assert_eq!(run_apply["applied"], true);
    assert_eq!(run_apply["prompt"], "adhoc");
    assert!(
        run_ok(dir, &["note", "get", &n2_id])["content"]
            .as_str()
            .unwrap()
            .contains("Cleaner bullet one")
    );
}

#[test]
fn cli_ai_batch_skips_encrypted_and_direct_commands_reject_with_exit_3() {
    let server = MockAiServer::start(|req| {
        if req.body.contains("Suggest a single concise title") {
            json!({ "title": "Batch Generated Title" }).to_string()
        } else if req.body.contains("personal knowledge organizer") {
            json!({
                "existing_tags": [],
                "new_tags": ["batch-tagged"],
                "suggested_notebook_id": null,
                "suggested_notebook_title": null,
                "rationale": "batch"
            })
            .to_string()
        } else if req.body.contains("TL;DR summary") {
            json!({
                "title": "Sum",
                "summary": "Batch summary",
                "key_points": ["kp1"]
            })
            .to_string()
        } else {
            json!({
                "todos": [{ "title": "Batch todo", "priority": "medium", "due_date": null, "subtasks": [], "comment": "" }]
            })
            .to_string()
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    run_ok(
        dir,
        &[
            "ai",
            "config",
            "set-provider",
            "--id",
            "mock",
            "--kind",
            "openai",
            "--base-url",
            &server.base_url,
            "--model",
            "mock-gpt",
            "--activate",
        ],
    );

    let nb = run_ok(dir, &["notebook", "create", "MixedVault"]);
    let nb_id = ObjectId::from(nb["object_id"].as_str().unwrap());

    let p1 = run_ok(
        dir,
        &[
            "note",
            "create",
            "Plain One",
            "--notebook",
            nb_id.as_str(),
            "--md",
            "Visible body one",
            "--tag",
            "shared",
        ],
    );
    let p1_id = p1["object_id"].as_str().unwrap().to_owned();

    let p2 = run_ok(
        dir,
        &[
            "note",
            "create",
            "Plain Two",
            "--notebook",
            nb_id.as_str(),
            "--md",
            "Visible body two",
            "--tag",
            "shared",
        ],
    );
    let p2_id = p2["object_id"].as_str().unwrap().to_owned();

    seed_encrypted_note(dir, &nb_id, "enc_flag_1", "Encrypted Flag", true);
    seed_encrypted_note(dir, &nb_id, "enc_cipher_2", "Encrypted Cipher", false);

    // Every single-note and multi-note AI command MUST reject encrypted notes with exit 3
    // WITHOUT making any HTTP call to the mock AI server!
    let _ = server.take_requests();
    for args in [
        vec!["ai", "title", "enc_flag_1"],
        vec!["ai", "title", "enc_cipher_2", "--apply"],
        vec!["ai", "summarize", "enc_flag_1"],
        vec!["ai", "tag", "enc_flag_1"],
        vec!["ai", "todos", "enc_flag_1"],
        vec!["ai", "run", "enc_flag_1", "--prompt", "rewrite_polish"],
        vec!["ai", "translate", "enc_flag_1", "--to", "ja"],
        vec!["ai", "synthesize", "--note", &p1_id, "--note", "enc_flag_1"],
    ] {
        let err = run_err(dir, &args);
        assert_eq!(
            err.code, "ENCRYPTED_NOTE_FORBIDDEN",
            "command {args:?} should reject encrypted note"
        );
        assert_eq!(err.exit_code, 3);
    }
    assert!(
        server.take_requests().is_empty(),
        "encrypted note rejections must happen before any AI HTTP call"
    );

    // Verify compiled binary returns exact process exit code 3
    let bin_enc = Command::new(env!("CARGO_BIN_EXE_ds-note-cli"))
        .arg("--data-dir")
        .arg(dir)
        .args(["ai", "title", "enc_flag_1"])
        .output()
        .expect("run ds-note-cli binary");
    assert_eq!(bin_enc.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&bin_enc.stderr).contains("ENCRYPTED_NOTE_FORBIDDEN"));

    // Batch dry-run skips both encrypted notes and processes both plain notes
    let batch_dry = run_ok(
        dir,
        &[
            "ai",
            "batch",
            "--action",
            "title",
            "--notebook",
            "MixedVault",
            "--tag",
            "shared",
        ],
    );
    assert_eq!(batch_dry["total_candidates"], 4);
    assert_eq!(batch_dry["processed"], 2);
    assert_eq!(batch_dry["failed"], 0);
    assert_eq!(batch_dry["skipped_encrypted"], 2);
    let batch_reqs = server.take_requests();
    assert_eq!(batch_reqs.len(), 2);
    for r in &batch_reqs {
        assert!(!r.body.contains("Top Secret Payload"));
        assert!(!r.body.contains("Salted__"));
    }
    assert_eq!(run_ok(dir, &["note", "get", &p1_id])["title"], "Plain One");
    assert_eq!(run_ok(dir, &["note", "get", &p2_id])["title"], "Plain Two");

    // Batch with --limit 1 --apply still accurately reports skipped_encrypted == 2
    let batch_tag = run_ok(
        dir,
        &[
            "ai",
            "batch",
            "--action",
            "tag",
            "--notebook",
            "MixedVault",
            "--limit",
            "1",
            "--apply",
        ],
    );
    assert_eq!(batch_tag["processed"], 1);
    assert_eq!(batch_tag["skipped_encrypted"], 2);
    let tagged_id = batch_tag["results"][0]["note_id"].as_str().unwrap();
    assert!(
        run_ok(dir, &["note", "get", tagged_id])["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "batch-tagged")
    );

    // Batch summarize & todos with --apply
    let batch_sum = run_ok(
        dir,
        &["ai", "batch", "--action", "summarize", "--limit", "1", "--apply"],
    );
    assert_eq!(batch_sum["processed"], 1);
    assert_eq!(batch_sum["skipped_encrypted"], 2);

    let batch_todos = run_ok(
        dir,
        &["ai", "batch", "--action", "todos", "--limit", "1", "--apply"],
    );
    assert_eq!(batch_todos["processed"], 1);
    assert_eq!(batch_todos["skipped_encrypted"], 2);
    assert_eq!(
        run_ok(dir, &["todo", "list"])["todos"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn cli_ai_batch_rewrite_loads_builtin_and_custom_templates() {
    let server = MockAiServer::start(|req| {
        if req.body.contains("CUSTOM_EXEC_MARKER") {
            "Executive rewritten content.".to_owned()
        } else {
            "Polished rewritten content.".to_owned()
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    run_ok(
        dir,
        &[
            "ai",
            "config",
            "set-provider",
            "--id",
            "mock-rw",
            "--kind",
            "openai",
            "--base-url",
            &server.base_url,
            "--model",
            "mock-gpt",
            "--api-key",
            "sk-rw-test",
            "--activate",
        ],
    );
    run_ok(dir, &["notebook", "create", "RewriteVault"]);
    let n1 = run_ok(
        dir,
        &[
            "note",
            "create",
            "Original One",
            "--notebook",
            "RewriteVault",
            "--md",
            "Rough draft one",
        ],
    );
    let n1_id = n1["object_id"].as_str().unwrap().to_owned();
    let _n2 = run_ok(
        dir,
        &[
            "note",
            "create",
            "Original Two",
            "--notebook",
            "RewriteVault",
            "--md",
            "Rough draft two",
        ],
    );

    // Register a custom prompt template.
    run_ok(
        dir,
        &[
            "ai",
            "prompt",
            "add",
            "exec_polish",
            "--name",
            "Executive Polish",
            "--template",
            "CUSTOM_EXEC_MARKER\n{{content}}",
            "--scope",
            "note",
        ],
    );

    // Default batch rewrite uses built-in rewrite_polish and saves new copies with --create-note.
    let res_builtin = run_ok(
        dir,
        &[
            "ai",
            "batch",
            "--action",
            "rewrite",
            "--notebook",
            "RewriteVault",
            "--limit",
            "1",
            "--create-note",
            "--apply",
        ],
    );
    assert_eq!(res_builtin["action"], "rewrite");
    assert_eq!(res_builtin["processed"], 1);
    assert_eq!(res_builtin["failed"], 0);
    let created_id = res_builtin["results"][0]["result"]["created_note"]["object_id"]
        .as_str()
        .unwrap();
    let created_note = run_ok(dir, &["note", "get", created_id]);
    assert!(created_note["title"].as_str().unwrap().contains("Polish & Rewrite"));
    assert!(created_note["content"].as_str().unwrap().contains("Polished rewritten content."));

    // Custom template batch rewrite updates target note in place with --apply.
    let res_custom = run_ok(
        dir,
        &[
            "ai",
            "batch",
            "--action",
            "rewrite",
            "--notebook",
            "RewriteVault",
            "--prompt",
            "exec_polish",
            "--limit",
            "1",
            "--apply",
        ],
    );
    assert_eq!(res_custom["processed"], 1);
    assert_eq!(res_custom["results"][0]["result"]["prompt"], "Executive Polish");
    let target_id = res_custom["results"][0]["note_id"].as_str().unwrap();
    let updated_note = run_ok(dir, &["note", "get", target_id]);
    assert!(updated_note["content"].as_str().unwrap().contains("Executive rewritten content."));
    assert_ne!(n1_id, created_id);
}

#[test]
fn cli_ai_multilingual_config_translate_and_privacy_controls() {
    let server = MockAiServer::start(|req| {
        if req.body.contains("Suggest a single concise title") {
            json!({ "title": "Architecture Tokio" }).to_string()
        } else if req.body.contains("TL;DR summary") {
            json!({
                "title": "异步架构",
                "summary": "总结并发模型与运行时配置。",
                "key_points": ["限制并发队列", "保护主线程"]
            })
            .to_string()
        } else if req.body.contains("editorial translator") {
            "# アーキテクチャノート\n\nNote Station の非同期処理設計。".to_owned()
        } else {
            "OK".to_owned()
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    run_ok(
        dir,
        &[
            "ai",
            "config",
            "set-provider",
            "--id",
            "mock-ml",
            "--kind",
            "openai",
            "--base-url",
            &server.base_url,
            "--model",
            "mock-gpt",
            "--activate",
        ],
    );

    // Output language policy configuration
    let lang_follow = run_ok(dir, &["ai", "config", "set-output-language", "follow"]);
    assert_eq!(lang_follow["output_language"]["mode"], "follow_app_locale");
    let lang_ja = run_ok(dir, &["ai", "config", "set-output-language", "ja"]);
    assert_eq!(lang_ja["output_language"]["mode"], "specific");
    assert_eq!(lang_ja["output_language"]["code"], "ja");
    let shown = run_ok(dir, &["ai", "config", "show"]);
    assert_eq!(shown["output_language"]["code"], "ja");
    run_ok(dir, &["ai", "config", "set-output-language", "match"]);

    // Localized built-in prompts
    let prompts_ja = run_ok(dir, &["ai", "prompt", "list", "--locale", "ja"]);
    assert_eq!(prompts_ja["locale"], "ja");
    let polish_ja = prompts_ja["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "rewrite_polish")
        .unwrap();
    assert_ne!(polish_ja["name"], "Polish & Clarity");

    // Notebooks & notes + privacy exclusion controls
    let nb = run_ok(dir, &["notebook", "create", "Multilingual"]);
    let nb_id = nb["object_id"].as_str().unwrap().to_owned();
    let note = run_ok(
        dir,
        &[
            "note",
            "create",
            "Async Architecture",
            "--notebook",
            &nb_id,
            "--md",
            "# Architecture Note\n\nAsync runtime design in Note Station.",
            "--tag",
            "Engineering/Rust",
        ],
    );
    let note_id = note["object_id"].as_str().unwrap().to_owned();

    // Exclude notebook -> blocks AI before hitting HTTP
    run_ok(dir, &["ai", "config", "exclude-notebook", "Multilingual"]);
    let _ = server.take_requests();
    let blocked_nb = run_err(dir, &["ai", "title", &note_id]);
    assert_eq!(blocked_nb.code, "AI_PRIVACY_EXCLUDED");
    assert!(server.take_requests().is_empty());
    run_ok(dir, &["ai", "config", "unexclude-notebook", "Multilingual"]);

    // Exclude tag (Unicode case-insensitive check) -> blocks AI before hitting HTTP
    run_ok(dir, &["ai", "config", "exclude-tag", "engineering/rust"]);
    let blocked_tag = run_err(dir, &["ai", "summarize", &note_id]);
    assert_eq!(blocked_tag.code, "AI_PRIVACY_EXCLUDED");
    assert!(server.take_requests().is_empty());
    run_ok(dir, &["ai", "config", "unexclude-tag", "Engineering/Rust"]);

    // `--lang fr` forwards French directive in system prompt
    let titled = run_ok(dir, &["ai", "title", &note_id, "--lang", "fr"]);
    assert_eq!(titled["suggested_title"], "Architecture Tokio");
    let title_reqs = server.take_requests();
    assert_eq!(title_reqs.len(), 1);
    assert!(title_reqs[0].body.contains("French"));

    // `--lang zh-CN` + `--prepend` inserts localized heading `**摘要**`
    let sum = run_ok(dir, &["ai", "summarize", &note_id, "--lang", "zh-CN", "--prepend"]);
    assert_eq!(sum["prepended"], true);
    let after_sum = run_ok(dir, &["note", "get", &note_id, "--format", "md"]);
    assert!(after_sum["content"].as_str().unwrap().contains("**摘要**"));
    let _ = server.take_requests();

    // `ai translate --to ja --bilingual --glossary ... --create-note`
    let tr_copy = run_ok(
        dir,
        &[
            "ai",
            "translate",
            &note_id,
            "--to",
            "ja",
            "--bilingual",
            "--glossary",
            "Note Station",
            "--create-note",
        ],
    );
    assert_eq!(tr_copy["target_language"], "ja");
    assert_eq!(tr_copy["bilingual"], true);
    assert_eq!(tr_copy["preserve_formatting"], true);
    assert!(tr_copy["proposed"].as_str().unwrap().contains("非同期処理設計"));
    assert!(tr_copy["created_note"]["object_id"].as_str().is_some());
    assert!(tr_copy["created_note"]["title"].as_str().unwrap().contains("日本語"));
    let tr_reqs = server.take_requests();
    assert_eq!(tr_reqs.len(), 1);
    assert!(tr_reqs[0].body.contains("Japanese"));
    assert!(tr_reqs[0].body.contains("bilingual") || tr_reqs[0].body.contains("Bilingual"));
    assert!(tr_reqs[0].body.contains("Note Station"));

    // `ai translate --to ja --plain --apply` updates original note in place
    let tr_apply = run_ok(
        dir,
        &["ai", "translate", &note_id, "--to", "ja", "--plain", "--apply"],
    );
    assert_eq!(tr_apply["preserve_formatting"], false);
    assert_eq!(tr_apply["applied"], true);
    let updated = run_ok(dir, &["note", "get", &note_id, "--format", "md"]);
    assert!(updated["content"].as_str().unwrap().contains("非同期処理設計"));

    // Encrypted notes blocked on translate too (exit 3)
    seed_encrypted_note(dir, &ObjectId::from(nb_id.as_str()), "enc_tr_1", "Encrypted", true);
    let _ = server.take_requests();
    let enc_err = run_err(dir, &["ai", "translate", "enc_tr_1", "--to", "ja"]);
    assert_eq!(enc_err.code, "ENCRYPTED_NOTE_FORBIDDEN");
    assert_eq!(enc_err.exit_code, 3);
    assert!(server.take_requests().is_empty());

    // Schema lists translate & output-language commands
    let schema = run_ok(dir, &["schema"]);
    let ai_cmds = &schema["commands"]["ai"]["subcommands"];
    assert!(ai_cmds["translate"].as_str().unwrap().contains("ai translate"));
    assert!(ai_cmds["config"].as_str().unwrap().contains("set-output-language"));
}

fn spawn_finish_reason_server(reply: &'static str, finish_reason: &'static str) -> MockAiServer {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let reqs_bg = requests.clone();
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let join = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("mock runtime");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            addr_tx.send(listener.local_addr().unwrap()).unwrap();
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accept_res = listener.accept() => {
                        let Ok((mut stream, _)) = accept_res else { break };
                        let reqs_clone = reqs_bg.clone();
                        tokio::spawn(async move {
                            let Some(req) = read_http_request(&mut stream).await else { return };
                            reqs_clone.lock().unwrap().push(req);
                            let payload = json!({
                                "id": "chatcmpl-trunc",
                                "model": "mock-gpt",
                                "choices": [{
                                    "index": 0,
                                    "message": { "role": "assistant", "content": reply },
                                    "finish_reason": finish_reason
                                }]
                            })
                            .to_string();
                            let http_resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                payload.len(),
                                payload
                            );
                            let _ = stream.write_all(http_resp.as_bytes()).await;
                        });
                    }
                }
            }
        });
    });

    let addr = addr_rx.recv().unwrap();
    MockAiServer {
        base_url: format!("http://{addr}/v1"),
        requests,
        shutdown_tx: Some(shutdown_tx),
        join: Some(join),
    }
}

#[test]
fn cli_blocks_truncated_apply_snapshots_local_only_and_clones_copy_attachments() {
    use ds_types::models::Attachment;
    use ds_types::traits::BlobStore as _;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let trunc_server = spawn_finish_reason_server("Partial output", "length");

    run_ok(
        dir,
        &[
            "ai",
            "config",
            "set-provider",
            "--id",
            "trunc-oa",
            "--name",
            "Trunc",
            "--kind",
            "openai",
            "--base-url",
            &trunc_server.base_url,
            "--model",
            "mock-gpt",
            "--activate",
        ],
    );
    let nb = run_ok(dir, &["notebook", "create", "Safety"]);
    let nb_id = nb["object_id"].as_str().unwrap().to_owned();
    let note = run_ok(
        dir,
        &[
            "note",
            "create",
            "Original Safe",
            "--notebook",
            &nb_id,
            "--md",
            "Full body that must never be truncated.",
        ],
    );
    let note_id = note["object_id"].as_str().unwrap().to_owned();

    // 1. Output-truncated translate --apply, --create-note, and run --apply must fail without mutating.
    let err_tr_apply = run_err(dir, &["ai", "translate", &note_id, "--to", "en", "--apply"]);
    assert_eq!(err_tr_apply.code, "AI_OUTPUT_TRUNCATED");
    let err_tr_copy = run_err(dir, &["ai", "translate", &note_id, "--to", "en", "--create-note"]);
    assert_eq!(err_tr_copy.code, "AI_OUTPUT_TRUNCATED");
    let err_run_apply = run_err(
        dir,
        &["ai", "run", &note_id, "--prompt", "rewrite_polish", "--apply"],
    );
    assert_eq!(err_run_apply.code, "AI_OUTPUT_TRUNCATED");
    let after_blocked = run_ok(dir, &["note", "get", &note_id, "--format", "md"]);
    assert!(
        after_blocked["content"]
            .as_str()
            .unwrap()
            .contains("Full body that must never be truncated.")
    );
    drop(trunc_server);

    // 2. Non-truncated server + huge >32,000-char note triggers input_truncated -> refused!
    let ok_server = spawn_finish_reason_server("Clean translated text", "stop");
    run_ok(
        dir,
        &[
            "ai",
            "config",
            "set-provider",
            "--id",
            "ok-oa",
            "--name",
            "Ok",
            "--kind",
            "openai",
            "--base-url",
            &ok_server.base_url,
            "--model",
            "mock-gpt",
            "--activate",
        ],
    );
    let huge_md = "Y".repeat(33_000);
    let huge_note = run_ok(
        dir,
        &["note", "create", "Huge CLI", "--notebook", &nb_id, "--md", &huge_md],
    );
    let huge_id = huge_note["object_id"].as_str().unwrap().to_owned();
    let err_huge = run_err(dir, &["ai", "translate", &huge_id, "--to", "en", "--apply"]);
    assert_eq!(err_huge.code, "AI_OUTPUT_TRUNCATED");

    // 3. --local-only apply creates a local version snapshot without enqueueing sync.
    let store = SqliteNoteStore::open(dir.join("notestation.db")).unwrap();
    let before_vers = store
        .list_local_note_versions(&ObjectId::from(note_id.as_str()), 10)
        .unwrap()
        .len();
    // Attach a blob to verify translate --create-note clones attachments & blobs too!
    let blobs = FsBlobStore::new(dir).unwrap();
    let att_id = ObjectId::from("loc_file_cli_img");
    let att_path = blobs.put_attachment(&att_id, b"CLI_IMG_BYTES").unwrap();
    let mut with_att = store.get_note(&ObjectId::from(note_id.as_str())).unwrap();
    with_att.attachments.insert(
        att_id.as_str().to_owned(),
        Attachment {
            file_id: att_id.clone(),
            remote_file_id: None,
            parent_id: with_att.object_id.clone(),
            md5: ds_core::md5::md5_hex(b"CLI_IMG_BYTES"),
            path: att_path,
            filename: "diagram.png".to_owned(),
            size: 13,
            width: 10,
            height: 10,
            mime_type: "image/png".to_owned(),
            ctime: 1,
            ref_id: Some("ref_cli_img".to_owned()),
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: false,
            extra: None,
        },
    );
    store.save_note(&with_att, false).unwrap();
    drop(store);

    let copy_out = run_ok(
        dir,
        &["ai", "translate", &note_id, "--to", "ja", "--create-note", "--local-only"],
    );
    let copy_id = copy_out["created_note"]["object_id"].as_str().unwrap().to_owned();
    let store = SqliteNoteStore::open(dir.join("notestation.db")).unwrap();
    let copy_note = store.get_note(&ObjectId::from(copy_id.as_str())).unwrap();
    assert_eq!(copy_note.attachments.len(), 1);
    let cloned_att = copy_note.attachments.values().next().unwrap();
    assert_ne!(cloned_att.file_id, att_id);
    assert_eq!(blobs.get_attachment(&cloned_att.file_id).unwrap(), b"CLI_IMG_BYTES");
    drop(store);

    run_ok(
        dir,
        &["ai", "translate", &note_id, "--to", "en", "--apply", "--local-only"],
    );
    let store = SqliteNoteStore::open(dir.join("notestation.db")).unwrap();
    let after_vers = store
        .list_local_note_versions(&ObjectId::from(note_id.as_str()), 10)
        .unwrap()
        .len();
    assert!(after_vers > before_vers, "local-only apply must record a local version snapshot");
}
