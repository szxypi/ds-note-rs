#![forbid(unsafe_code)]

use ds_cli::{CliOutput, run_cli};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn run_json(dir: &TempDir, args: &[&str], stdin: Option<&[u8]>) -> Value {
    let mut full = vec!["--data-dir", dir.path().to_str().expect("utf8 path")];
    full.extend_from_slice(args);
    let owning: Vec<String> = full.into_iter().map(str::to_owned).collect();
    let (out, _) = run_cli(&owning, stdin).expect("cli ok");
    match out {
        CliOutput::Json(v) => v,
        other => panic!("expected json output, got {other:?}"),
    }
}

fn spawn_test_server() -> (String, std::thread::JoinHandle<()>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = std::thread::spawn(move || {
        rt.block_on(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/");
                    let (ct, body) = if path.starts_with("/v1/chat/completions") {
                        let parsed = json!({
                            "title": "CLI Organized Rust Article",
                            "summary": "Core ownership and borrowing takeaways.",
                            "key_points": ["Zero-cost safety"],
                            "markdown": "## Summary\n\nOwnership prevents data races.",
                            "existing_tags": ["rust"],
                            "new_tags": ["web-clip"],
                            "suggested_notebook_id": null,
                            "suggested_notebook_title": "Engineering",
                            "rationale": "Matches Engineering notebook"
                        });
                        (
                            "application/json",
                            json!({
                                "model": "mock-model",
                                "choices": [{
                                    "finish_reason": "stop",
                                    "message": { "role": "assistant", "content": parsed.to_string() }
                                }]
                            })
                            .to_string(),
                        )
                    } else if path == "/rust" {
                        (
                            "text/html",
                            "<html><head><title>Rust Post</title></head><body><article><h1>Rust Post</h1><p>Ownership prevents data races in systems code.</p></article></body></html>".to_owned(),
                        )
                    } else {
                        (
                            "text/html",
                            "<html><head><title>Second Post</title></head><body><article><h1>Second Post</h1><p>Batch clipping saves multiple articles cleanly.</p></article></body></html>".to_owned(),
                        )
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn cli_web_clip_supports_auto_assign_batch_file_fixed_notebook_and_mcp() {
    let tmp = TempDir::new().expect("tempdir");
    let (base_url, _server) = spawn_test_server();

    let eng = run_json(&tmp, &["notebook", "create", "Engineering"], None);
    let eng_id = eng["object_id"].as_str().expect("eng id").to_owned();
    let inbox = run_json(&tmp, &["notebook", "create", "Inbox"], None);
    let inbox_id = inbox["object_id"].as_str().expect("inbox id").to_owned();

    // Extract-only mode without AI configured works cleanly.
    let no_ai_res = run_json(
        &tmp,
        &[
            "web",
            "clip",
            &format!("{base_url}/rust"),
            "--notebook",
            &inbox_id,
            "--no-ai",
        ],
        None,
    );
    assert_eq!(no_ai_res["summary"]["succeeded"], 1);
    assert_eq!(no_ai_res["results"][0]["notebook_id"], inbox_id);
    assert_eq!(no_ai_res["results"][0]["ai_used"], false);

    // Configure local mock OpenAI-compatible provider.
    run_json(
        &tmp,
        &[
            "ai",
            "config",
            "set-provider",
            "--id",
            "local-mock",
            "--kind",
            "openai",
            "--base-url",
            &format!("{base_url}/v1"),
            "--model",
            "mock-model",
            "--activate",
        ],
        None,
    );

    // Batch clip via stdin urls-file with auto-assign + deduplication.
    let urls_stdin = format!("{base_url}/rust\n{base_url}/second\n{base_url}/rust\n");
    let batch_res = run_json(
        &tmp,
        &["web", "clip", "--urls-file", "-", "--auto-assign"],
        Some(urls_stdin.as_bytes()),
    );
    assert_eq!(batch_res["summary"]["total"], 2);
    assert_eq!(batch_res["summary"]["succeeded"], 2);
    assert_eq!(batch_res["summary"]["duplicates_removed"], 1);
    assert_eq!(batch_res["results"][0]["notebook_id"], eng_id);
    assert_eq!(batch_res["results"][0]["auto_assigned"], true);
    assert_eq!(batch_res["results"][0]["ai_used"], true);
    assert_eq!(batch_res["results"][0]["title"], "CLI Organized Rust Article");

    // Verify note content & source_url persisted.
    let note_id = batch_res["results"][0]["note_id"].as_str().expect("note_id");
    let fetched_note = run_json(&tmp, &["note", "get", note_id, "--format", "md"], None);
    assert_eq!(fetched_note["source_url"], format!("{base_url}/rust"));
    assert!(
        fetched_note["content"]
            .as_str()
            .unwrap()
            .contains("Ownership prevents data races")
    );

    // MCP clip_web tool works end-to-end.
    let mcp_req = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "clip_web",
                "arguments": {
                    "urls": [format!("{base_url}/second")],
                    "notebook": "Inbox",
                    "no_ai": true
                }
            }
        })
    );
    let (mcp_out, _) = run_cli(
        &[
            "--data-dir".to_owned(),
            tmp.path().to_str().unwrap().to_owned(),
            "mcp".to_owned(),
        ],
        Some(mcp_req.as_bytes()),
    )
    .expect("mcp ok");
    let CliOutput::Raw(raw) = mcp_out else {
        panic!("expected raw mcp output");
    };
    let parsed: Value = serde_json::from_str(raw.trim()).expect("mcp json");
    let payload_str = parsed["result"]["content"][0]["text"]
        .as_str()
        .expect("tool text");
    let payload: Value = serde_json::from_str(payload_str).expect("payload json");
    assert_eq!(payload["summary"]["succeeded"], 1);
    assert_eq!(payload["results"][0]["notebook_id"], inbox_id);
}

#[test]
fn web_clip_all_failed_or_save_error_fails_process_while_partial_success_stays_ok() {
    let tmp = TempDir::new().expect("tempdir");
    run_json(&tmp, &["notebook", "create", "Inbox"], None);
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        listener.local_addr().unwrap().port()
    };
    let bad_url = format!("http://127.0.0.1:{closed_port}/unreachable");
    let args = [
        "--data-dir".to_owned(),
        tmp.path().to_str().unwrap().to_owned(),
        "web".to_owned(),
        "clip".to_owned(),
        bad_url.clone(),
        "--no-ai".to_owned(),
    ];
    let res = run_cli(&args, None);
    assert!(
        res.is_err(),
        "all URLs failed to clip: expected non-zero CliError, got {res:?}"
    );

    // MCP clip_web with all failed URLs must surface isError = true.
    let mcp_req = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "clip_web",
                "arguments": { "urls": [bad_url.clone()], "no_ai": true }
            }
        })
    );
    let (mcp_out, _) = run_cli(
        &[
            "--data-dir".to_owned(),
            tmp.path().to_str().unwrap().to_owned(),
            "mcp".to_owned(),
        ],
        Some(mcp_req.as_bytes()),
    )
    .expect("mcp transport ok");
    let CliOutput::Raw(raw) = mcp_out else {
        panic!("expected raw mcp output");
    };
    let parsed: Value = serde_json::from_str(raw.trim()).expect("mcp json");
    assert_eq!(parsed["result"]["isError"], true, "mcp result: {parsed}");

    // Partial success (one reachable page, one unreachable, no local save failures) still exits 0.
    let (base_url, _server) = spawn_test_server();
    let good_url = format!("{base_url}/rust");
    let partial_args = [
        "--data-dir".to_owned(),
        tmp.path().to_str().unwrap().to_owned(),
        "web".to_owned(),
        "clip".to_owned(),
        good_url,
        bad_url,
        "--no-ai".to_owned(),
    ];
    let (out, _) = run_cli(&partial_args, None).expect("partial success without save failure should stay Ok");
    let CliOutput::Json(val) = out else {
        panic!("expected json output");
    };
    assert_eq!(val["summary"]["succeeded"], 1);
    assert_eq!(val["summary"]["failed"], 1);
}
