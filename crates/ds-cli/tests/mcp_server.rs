#![forbid(unsafe_code)]

use ds_cli::{CliOutput, run_cli};
use ds_core::crypto::encrypt_note_html;
use ds_storage::{FsBlobStore, SqliteNoteStore};
use ds_types::id::ObjectId;
use ds_types::models::{Attachment, Note, OwnerInfo, PermissionLevel};
use ds_types::traits::NoteStore as _;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;

struct McpProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl McpProcess {
    fn spawn(data_dir: &Path, extra_args: &[&str]) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ds-note-cli"));
        cmd.arg("--data-dir").arg(data_dir);
        for arg in extra_args {
            cmd.arg(arg);
        }
        cmd.arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn ds-note-cli mcp");
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = BufReader::new(child.stdout.take().expect("child stdout"));
        Self {
            child,
            stdin: Some(stdin),
            stdout,
        }
    }

    fn send(&mut self, msg: &Value) {
        let line = serde_json::to_string(msg).unwrap();
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    fn send_raw_line(&mut self, raw: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{raw}").unwrap();
        stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).expect("read stdout line");
        assert!(n > 0, "unexpected EOF on MCP stdout");
        serde_json::from_str(line.trim()).expect("stdout line must be valid JSON-RPC")
    }

    fn request(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        let resp = self.recv();
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], id);
        resp
    }

    fn call_tool_ok(&mut self, id: i64, name: &str, arguments: Value) -> Value {
        let resp = self.request(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert!(
            resp.get("error").is_none(),
            "unexpected JSON-RPC error for tool '{name}': {resp}"
        );
        let result = &resp["result"];
        assert_eq!(result["isError"], false, "tool '{name}' returned error: {resp}");
        let content = result["content"].as_array().expect("content array");
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "text");
        serde_json::from_str(content[0]["text"].as_str().unwrap())
            .expect("tool text content should be JSON")
    }

    fn call_tool_err(&mut self, id: i64, name: &str, arguments: Value) -> Value {
        let resp = self.request(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert!(
            resp.get("error").is_none(),
            "expected MCP tool error result, got JSON-RPC error: {resp}"
        );
        let result = &resp["result"];
        assert_eq!(result["isError"], true, "expected isError=true: {resp}");
        let text = result["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).expect("tool error content should be JSON")
    }

    fn finish(mut self) {
        drop(self.stdin.take());
        let mut trailing = String::new();
        let n = self.stdout.read_line(&mut trailing).unwrap();
        assert_eq!(n, 0, "unexpected trailing output on MCP stdout: {trailing:?}");
        let status = self.child.wait().expect("wait child");
        assert!(status.success(), "ds-note-cli mcp exited with {status}");
    }
}

fn seed_note(dir: &Path, note: Note) {
    let blobs = Arc::new(FsBlobStore::new(dir).unwrap());
    let store = SqliteNoteStore::open(dir.join("notestation.db"))
        .unwrap()
        .with_blob_store(blobs);
    store.save_note(&note, false).unwrap();
}

#[test]
fn mcp_stdio_full_workflow_and_schema() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // Schema must advertise `mcp`
    let schema_args = vec![
        "--data-dir".to_owned(),
        dir.display().to_string(),
        "schema".to_owned(),
    ];
    let (CliOutput::Json(schema), _) = run_cli(&schema_args, None).unwrap() else {
        panic!("expected JSON schema");
    };
    assert_eq!(schema["commands"]["mcp"], "mcp");

    let mut proc = McpProcess::spawn(dir, &[]);

    // 1. initialize -> notifications/initialized -> ping
    let init = proc.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test-client", "version": "1.0" }
        }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "ds-note-cli");
    assert!(init["result"]["capabilities"]["tools"].is_object());

    // Notification must not produce any stdout response
    proc.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));
    let ping = proc.request(2, "ping", json!({}));
    assert_eq!(ping["result"], json!({}));

    // 2. tools/list must expose all 22 expected tools with JSON Schemas
    let list_resp = proc.request(3, "tools/list", json!({}));
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    let tool_names: HashSet<&str> = tools
        .iter()
        .map(|t| {
            assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
            assert_eq!(t["inputSchema"]["type"], "object");
            t["name"].as_str().unwrap()
        })
        .collect();
    for required in [
        "status",
        "list_notebooks",
        "create_notebook",
        "list_notes",
        "search_notes",
        "get_note",
        "create_note",
        "update_note",
        "append_note",
        "move_note",
        "tag_note",
        "delete_note",
        "list_tags",
        "list_todos",
        "create_todo",
        "update_todo",
        "delete_todo",
        "list_smart_notebooks",
        "create_smart_notebook",
        "eval_smart_notebook",
        "sync_status",
        "sync_run",
    ] {
        assert!(tool_names.contains(required), "missing MCP tool: {required}");
    }

    // 3. Notebooks
    let nb1 = proc.call_tool_ok(
        10,
        "create_notebook",
        json!({ "title": "Work", "stack": "Engineering" }),
    );
    let nb1_id = nb1["object_id"].as_str().unwrap().to_owned();
    let nb2 = proc.call_tool_ok(11, "create_notebook", json!({ "title": "Personal" }));
    let nb2_id = nb2["object_id"].as_str().unwrap().to_owned();
    let nbs = proc.call_tool_ok(12, "list_notebooks", json!({}));
    assert_eq!(nbs["notebooks"].as_array().unwrap().len(), 2);

    // 4. Notes (including edge cases: title starting with `--` and literal `-` markdown)
    let note1 = proc.call_tool_ok(
        13,
        "create_note",
        json!({
            "title": "--MCP Design Spec",
            "notebook": nb1_id,
            "markdown": "# Overview\n\nSynology Note Station MCP server.",
            "tags": ["rust/mcp", "work"]
        }),
    );
    let note1_id = note1["object_id"].as_str().unwrap().to_owned();

    let dash_note = proc.call_tool_ok(
        14,
        "create_note",
        json!({
            "title": "Dash Body",
            "notebook": nb1_id,
            "markdown": "-"
        }),
    );
    let dash_id = dash_note["object_id"].as_str().unwrap().to_owned();

    let listed = proc.call_tool_ok(15, "list_notes", json!({ "notebook": "Work" }));
    assert_eq!(listed["total"], 2);

    let searched = proc.call_tool_ok(
        16,
        "search_notes",
        json!({ "keyword": "Synology", "tags": ["rust"], "include_subtags": true }),
    );
    assert_eq!(searched["total"], 1);
    assert_eq!(searched["notes"][0]["object_id"], note1_id);

    let got = proc.call_tool_ok(17, "get_note", json!({ "note_id": note1_id, "format": "md" }));
    assert!(got["content"].as_str().unwrap().contains("MCP server"));

    proc.call_tool_ok(
        18,
        "append_note",
        json!({ "note_id": note1_id, "text": "Appended via MCP" }),
    );
    proc.call_tool_ok(
        19,
        "update_note",
        json!({ "note_id": note1_id, "title": "MCP Design Spec v2" }),
    );
    proc.call_tool_ok(
        20,
        "tag_note",
        json!({ "note_id": note1_id, "add": ["v2"], "remove": ["work"] }),
    );
    proc.call_tool_ok(
        21,
        "move_note",
        json!({ "note_id": note1_id, "notebook": nb2_id }),
    );
    let got2 = proc.call_tool_ok(22, "get_note", json!({ "note_id": note1_id, "format": "text" }));
    assert_eq!(got2["title"], "MCP Design Spec v2");
    assert_eq!(got2["parent_id"], nb2_id);
    assert!(got2["content"].as_str().unwrap().contains("Appended via MCP"));
    assert_eq!(got2["tags"], json!(["rust/mcp", "v2"]));

    let tags = proc.call_tool_ok(23, "list_tags", json!({}));
    assert!(
        tags["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["title"] == "rust/mcp")
    );

    // 5. To-dos
    let todo = proc.call_tool_ok(
        24,
        "create_todo",
        json!({
            "title": "Finish MCP tests",
            "due": "2026-12-31",
            "priority": "high",
            "note_id": note1_id,
            "star": true,
            "comment": "Phase 1"
        }),
    );
    let todo_id = todo["object_id"].as_str().unwrap().to_owned();
    let todo_upd = proc.call_tool_ok(
        25,
        "update_todo",
        json!({
            "todo_id": todo_id,
            "done": true,
            "add_subtasks": ["Check encrypted guard"]
        }),
    );
    assert_eq!(todo_upd["done"], true);
    let todos = proc.call_tool_ok(
        26,
        "list_todos",
        json!({ "done": true, "starred": true, "note_id": note1_id }),
    );
    assert_eq!(todos["todos"].as_array().unwrap().len(), 1);
    proc.call_tool_ok(27, "delete_todo", json!({ "todo_id": todo_id }));

    // 6. Smart notebooks
    let smart = proc.call_tool_ok(
        28,
        "create_smart_notebook",
        json!({
            "title": "Rust MCP Notes",
            "tags": ["rust"],
            "include_subtags": true
        }),
    );
    let smart_id = smart["object_id"].as_str().unwrap().to_owned();
    let smarts = proc.call_tool_ok(29, "list_smart_notebooks", json!({}));
    assert_eq!(smarts["smart_notebooks"].as_array().unwrap().len(), 1);
    let eval = proc.call_tool_ok(30, "eval_smart_notebook", json!({ "smart_id": smart_id }));
    assert_eq!(eval["total"], 1);
    assert_eq!(eval["notes"][0]["object_id"], note1_id);

    // 7. Status, sync_status, delete_note
    let st = proc.call_tool_ok(31, "status", json!({}));
    assert_eq!(st["encrypted_notes_allowed"], false);
    assert_eq!(st["counts"]["notes_active"], 2);

    let sync_st = proc.call_tool_ok(32, "sync_status", json!({}));
    assert_eq!(sync_st["linked"], false);

    proc.call_tool_ok(33, "delete_note", json!({ "note_id": dash_id, "permanent": true }));
    let after_del = proc.call_tool_ok(34, "list_notes", json!({}));
    assert_eq!(after_del["total"], 1);

    proc.finish();
}

#[test]
fn mcp_strictly_hides_and_forbids_encrypted_notes_and_attachments() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let mut proc = McpProcess::spawn(dir, &["--local-only"]);
    let _ = proc.request(1, "initialize", json!({}));

    let nb = proc.call_tool_ok(2, "create_notebook", json!({ "title": "Vault" }));
    let nb_id = ObjectId::from(nb["object_id"].as_str().unwrap());

    // Plain note with an encrypted attachment
    let mut plain_atts = BTreeMap::new();
    plain_atts.insert(
        "att_enc_1".to_owned(),
        Attachment {
            file_id: ObjectId::from("att_enc_1"),
            remote_file_id: None,
            parent_id: ObjectId::from("plain_1"),
            md5: "00".to_owned(),
            path: String::new(),
            filename: "secret.bin".to_owned(),
            size: 16,
            width: 0,
            height: 0,
            mime_type: "application/octet-stream".to_owned(),
            ctime: 1_700_000_000,
            ref_id: None,
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: true,
            extra: None,
        },
    );
    seed_note(
        dir,
        Note {
            object_id: ObjectId::from("plain_1"),
            remote_object_id: None,
            parent_id: nb_id.clone(),
            title: "Visible Note".to_owned(),
            brief: "Visible".to_owned(),
            content: "<div>Visible secret-tag content</div>".to_owned(),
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
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec!["shared".to_owned()],
            attachments: plain_atts,
        },
    );

    // Encrypted note #1 (encrypt flag = true + ciphertext)
    let cipher = encrypt_note_html("<div>Top Secret</div>", "pass123").unwrap();
    seed_note(
        dir,
        Note {
            object_id: ObjectId::from("enc_1"),
            remote_object_id: None,
            parent_id: nb_id.clone(),
            title: "Encrypted Flag Note".to_owned(),
            brief: String::new(),
            content: cipher.clone(),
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
            mtime: 1_700_000_001,
            ctime: 1_700_000_001,
            recycle: false,
            encrypt: true,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec!["shared".to_owned()],
            attachments: BTreeMap::new(),
        },
    );

    // Encrypted note #2 (encrypt flag false, but Salted__ ciphertext content)
    seed_note(
        dir,
        Note {
            object_id: ObjectId::from("enc_cipher_only"),
            remote_object_id: None,
            parent_id: nb_id.clone(),
            title: "Cipher Only Note".to_owned(),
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
            mtime: 1_700_000_002,
            ctime: 1_700_000_002,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec!["shared".to_owned()],
            attachments: BTreeMap::new(),
        },
    );

    // Hidden from list_notes, search_notes, eval_smart_notebook
    let listed = proc.call_tool_ok(10, "list_notes", json!({}));
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["notes"][0]["object_id"], "plain_1");

    let searched = proc.call_tool_ok(11, "search_notes", json!({ "tags": ["shared"] }));
    assert_eq!(searched["total"], 1);
    assert_eq!(searched["notes"][0]["object_id"], "plain_1");

    let smart = proc.call_tool_ok(
        12,
        "create_smart_notebook",
        json!({ "title": "SharedSmart", "tags": ["shared"] }),
    );
    let eval = proc.call_tool_ok(
        13,
        "eval_smart_notebook",
        json!({ "smart_id": smart["object_id"] }),
    );
    assert_eq!(eval["total"], 1);
    assert_eq!(eval["notes"][0]["object_id"], "plain_1");

    // Encrypted attachment hidden on plain note
    let got_plain = proc.call_tool_ok(14, "get_note", json!({ "note_id": "plain_1" }));
    assert!(got_plain["attachments"].as_array().unwrap().is_empty());

    // Create a plain todo to verify update_todo rejects linking to encrypted note
    let plain_todo = proc.call_tool_ok(15, "create_todo", json!({ "title": "Plain Task" }));
    let plain_todo_id = plain_todo["object_id"].as_str().unwrap().to_owned();

    // Direct operations on encrypted notes MUST fail with ENCRYPTED_NOTE_FORBIDDEN (exit 3)
    for (idx, (tool, args)) in [
        ("get_note", json!({ "note_id": "enc_1" })),
        ("get_note", json!({ "note_id": "enc_cipher_only" })),
        ("update_note", json!({ "note_id": "enc_1", "title": "Hacked" })),
        ("append_note", json!({ "note_id": "enc_1", "text": "Append" })),
        ("move_note", json!({ "note_id": "enc_1", "notebook": nb_id.as_str() })),
        ("tag_note", json!({ "note_id": "enc_1", "add": ["x"] })),
        ("delete_note", json!({ "note_id": "enc_1" })),
        ("create_todo", json!({ "title": "Leak", "note_id": "enc_1" })),
        ("update_todo", json!({ "todo_id": plain_todo_id, "note_id": "enc_1" })),
        ("list_todos", json!({ "note_id": "enc_1" })),
        (
            "create_smart_notebook",
            json!({ "title": "Bad", "query_json": "{\"encrypt\":true}" }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let err = proc.call_tool_err(100 + idx as i64, tool, args);
        assert_eq!(
            err["error"]["code"], "ENCRYPTED_NOTE_FORBIDDEN",
            "tool {tool} should reject encrypted note, got: {err}"
        );
        assert_eq!(err["error"]["exit_code"], 3);
    }

    // --local-only must have prevented enqueuing sync actions
    let sync_st = proc.call_tool_ok(200, "sync_status", json!({}));
    assert_eq!(sync_st["pending_count"], 0);

    proc.finish();
}

#[test]
fn mcp_jsonrpc_error_codes_for_invalid_methods_and_params() {
    let tmp = tempfile::tempdir().unwrap();
    let mut proc = McpProcess::spawn(tmp.path(), &[]);

    // Parse error (-32700)
    proc.send_raw_line("{not valid json");
    let parse_err = proc.recv();
    assert_eq!(parse_err["error"]["code"], -32700);
    assert_eq!(parse_err["id"], Value::Null);

    // Invalid request (-32600)
    proc.send(&json!({ "jsonrpc": "1.0", "id": 1, "method": "ping" }));
    let ver_err = proc.recv();
    assert_eq!(ver_err["error"]["code"], -32600);
    assert_eq!(ver_err["id"], 1);

    // Method not found (-32601)
    let unknown_method = proc.request(2, "resources/nonexistent", json!({}));
    assert_eq!(unknown_method["error"]["code"], -32601);

    // Invalid params (-32602): missing tool name
    let missing_name = proc.request(3, "tools/call", json!({}));
    assert_eq!(missing_name["error"]["code"], -32602);

    // Invalid params (-32602): unknown tool
    let unknown_tool = proc.request(4, "tools/call", json!({ "name": "no_such_tool", "arguments": {} }));
    assert_eq!(unknown_tool["error"]["code"], -32602);

    // Invalid params (-32602): arguments not an object
    let bad_args_type = proc.request(5, "tools/call", json!({ "name": "status", "arguments": "bad" }));
    assert_eq!(bad_args_type["error"]["code"], -32602);

    // Invalid params (-32602): missing required tool param
    let missing_param = proc.request(6, "tools/call", json!({ "name": "get_note", "arguments": {} }));
    assert_eq!(missing_param["error"]["code"], -32602);

    // Invalid params (-32602): unknown tool param
    let unknown_param = proc.request(7, "tools/call", json!({ "name": "status", "arguments": { "bogus": 1 } }));
    assert_eq!(unknown_param["error"]["code"], -32602);

    // Invalid params (-32602): wrong parameter value type
    let bad_limit = proc.request(8, "tools/call", json!({ "name": "list_notes", "arguments": { "limit": -5 } }));
    assert_eq!(bad_limit["error"]["code"], -32602);

    // Blank lines must be ignored cleanly
    proc.send_raw_line("   ");
    let ok = proc.request(9, "ping", json!({}));
    assert_eq!(ok["result"], json!({}));

    // JSON-RPC 2.0 batch request support (2025-03-26)
    proc.send(&json!([
        { "jsonrpc": "2.0", "id": 10, "method": "ping" },
        { "jsonrpc": "2.0", "method": "notifications/initialized" },
        { "jsonrpc": "2.0", "id": 11, "method": "unknown_batch_method" }
    ]));
    let batch_resp = proc.recv();
    let arr = batch_resp.as_array().expect("batch response array");
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["id"], 10);
    assert_eq!(arr[0]["result"], json!({}));
    assert_eq!(arr[1]["id"], 11);
    assert_eq!(arr[1]["error"]["code"], -32601);

    // Business validation inside tool returns isError=true tool result (not protocol -32602)
    let conflict_body = proc.call_tool_err(
        12,
        "create_note",
        json!({ "title": "Both", "markdown": "a", "html": "<p>b</p>" }),
    );
    assert_eq!(conflict_body["error"]["code"], "INVALID_ARGS");

    proc.finish();
}
