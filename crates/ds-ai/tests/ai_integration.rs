#![forbid(unsafe_code)]

use ds_ai::{
    AiClient, AiError, AiSmartQueryCatalog, ChatMessage, ChatRequest, PromptVariables,
    TextDiffKind, TextDiffSummary, all_prompts, builtin_prompts, clear_api_key, diff_text_lines,
    ensure_note_ai_allowed, extract_json_value, extract_todos, find_prompt, format_unified_diff,
    generate_title, generate_title_and_summary, has_api_key, load_api_key, merge_conflict,
    natural_language_to_smart_query, render_prompt_template, resolve_api_key_with_env,
    rewrite_text, run_note_prompt, run_text_prompt, save_api_key, suggest_tags_and_notebook,
    summarize_diff, summarize_note, synthesize_notes, vault_api_key_account,
};
use ds_core::crypto::encrypt_note_html;
use ds_types::{
    AiPromptScope, AiPromptTemplate, AiProviderKind, AiProviderProfile, AiSettings, ConflictInfo,
    DateField, Note, ObjectId, OwnerInfo, PermissionLevel, ServerInfo, StorageError, TlsPinRecord,
    TodoPriority, VaultStore,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct CapturedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct MockServer {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
    hit_count: Arc<AtomicUsize>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_mock_server<F>(handler: F) -> MockServer
where
    F: Fn(&CapturedRequest) -> (u16, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock listener");
    let addr = listener.local_addr().expect("local addr");
    let captured = Arc::new(Mutex::new(Vec::new()));
    let hit_count = Arc::new(AtomicUsize::new(0));
    let cap_clone = Arc::clone(&captured);
    let hits_clone = Arc::clone(&hit_count);
    let handler = Arc::new(handler);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let cap = Arc::clone(&cap_clone);
            let hits = Arc::clone(&hits_clone);
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let Some(req) = read_http_request(&mut socket).await else {
                    return;
                };
                hits.fetch_add(1, Ordering::SeqCst);
                let (status, resp_body) = h(&req);
                cap.lock().expect("lock captured").push(req);

                let reason = match status {
                    200 => "OK",
                    401 => "Unauthorized",
                    400 => "Bad Request",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                let http_resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = socket.write_all(http_resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });

    MockServer {
        base_url: format!("http://{addr}"),
        captured,
        hit_count,
        handle,
    }
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<CapturedRequest> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_crlf_crlf(&buf) {
            break pos;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();

    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    let body_start = header_end + 4;
    while buf.len() < body_start + content_length {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_end = (body_start + content_length).min(buf.len());
    let body = String::from_utf8_lossy(&buf[body_start..body_end]).into_owned();

    Some(CapturedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_crlf_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

#[derive(Default)]
struct InMemoryVault {
    secrets: Mutex<HashMap<String, String>>,
}

impl VaultStore for InMemoryVault {
    fn save_server_info(&self, _info: &ServerInfo) -> Result<(), StorageError> {
        Ok(())
    }
    fn load_server_info(&self) -> Result<Option<ServerInfo>, StorageError> {
        Ok(None)
    }
    fn clear_session(&self) -> Result<(), StorageError> {
        self.secrets.lock().expect("lock").clear();
        Ok(())
    }
    fn save_secret(&self, account: &str, secret: &str) -> Result<(), StorageError> {
        self.secrets
            .lock()
            .expect("lock")
            .insert(account.to_owned(), secret.to_owned());
        Ok(())
    }
    fn load_secret(&self, account: &str) -> Result<Option<String>, StorageError> {
        Ok(self.secrets.lock().expect("lock").get(account).cloned())
    }
    fn save_tls_pin(&self, _pin: &TlsPinRecord) -> Result<(), StorageError> {
        Ok(())
    }
    fn load_tls_pin(&self, _host_port: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        Ok(None)
    }
}

fn make_note(id: &str, nb_id: &str, title: &str, html: &str, tags: &[&str]) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        parent_id: ObjectId::from(nb_id),
        title: title.to_owned(),
        brief: String::new(),
        content: html.to_owned(),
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
        ver: "1".to_owned(),
        mtime: 1_765_000_000,
        ctime: 1_765_000_000,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: tags.iter().map(|s| (*s).to_owned()).collect(),
        attachments: BTreeMap::new(),
    }
}

fn openai_profile(base_url: &str) -> AiProviderProfile {
    AiProviderProfile {
        id: "openai-test".to_owned(),
        name: "OpenAI Mock".to_owned(),
        kind: AiProviderKind::OpenAiCompatible,
        base_url: format!("{base_url}/v1"),
        model: "gpt-4o-mini".to_owned(),
        temperature: Some(0.2),
        max_tokens: Some(1024),
        timeout_secs: 15,
    }
}

#[tokio::test]
async fn all_four_provider_protocols_and_test_connection() {
    let server = spawn_mock_server(|req| match req.path.as_str() {
        "/v1/chat/completions" => {
            assert_eq!(req.method, "POST");
            assert_eq!(
                req.headers.get("authorization").map(String::as_str),
                Some("Bearer sk-openai-test-secret-999")
            );
            let body: Value = serde_json::from_str(&req.body).expect("openai body json");
            assert_eq!(body["model"], "gpt-4o-mini");
            assert_eq!(body["stream"], false);
            (
                200,
                json!({
                    "model": "gpt-4o-mini",
                    "choices": [{"message": {"role": "assistant", "content": "OK from OpenAI"}}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}
                })
                .to_string(),
            )
        }
        "/api/chat" => {
            assert_eq!(req.method, "POST");
            let body: Value = serde_json::from_str(&req.body).expect("ollama body json");
            assert_eq!(body["model"], "qwen2.5:7b");
            assert_eq!(body["stream"], false);
            (
                200,
                json!({
                    "model": "qwen2.5:7b",
                    "message": {"role": "assistant", "content": "OK from Ollama"},
                    "prompt_eval_count": 8,
                    "eval_count": 3
                })
                .to_string(),
            )
        }
        "/v1/messages" => {
            assert_eq!(req.method, "POST");
            assert_eq!(
                req.headers.get("x-api-key").map(String::as_str),
                Some("anth-secret-123456")
            );
            assert_eq!(
                req.headers.get("anthropic-version").map(String::as_str),
                Some("2023-06-01")
            );
            let body: Value = serde_json::from_str(&req.body).expect("anthropic body json");
            assert!(body["system"].as_str().is_some());
            assert_eq!(body["messages"][0]["role"], "user");
            (
                200,
                json!({
                    "model": "claude-3-5-sonnet-latest",
                    "content": [{"type": "text", "text": "OK from Anthropic"}],
                    "usage": {"input_tokens": 12, "output_tokens": 5}
                })
                .to_string(),
            )
        }
        "/v1beta/models/gemini-2.5-flash:generateContent" => {
            assert_eq!(req.method, "POST");
            assert!(!req.path.contains("key="));
            assert_eq!(
                req.headers.get("x-goog-api-key").map(String::as_str),
                Some("AIzaSyGeminiTestSecret12345")
            );
            let body: Value = serde_json::from_str(&req.body).expect("gemini body json");
            assert!(body["systemInstruction"]["parts"][0]["text"].is_string());
            assert_eq!(body["contents"][0]["role"], "user");
            (
                200,
                json!({
                    "modelVersion": "gemini-2.5-flash",
                    "candidates": [{"content": {"parts": [{"text": "OK from Gemini"}]}}],
                    "usageMetadata": {"promptTokenCount": 9, "candidatesTokenCount": 4, "totalTokenCount": 13}
                })
                .to_string(),
            )
        }
        other => (404, json!({"error": format!("unexpected path {other}")}).to_string()),
    })
    .await;

    // 1. OpenAI-compatible
    let openai = AiClient::new(
        openai_profile(&server.base_url),
        Some("sk-openai-test-secret-999".to_owned()),
        true,
    )
    .expect("openai client");
    let ping = openai.test_connection().await.expect("openai ping");
    assert!(ping.ok);
    assert_eq!(ping.reply_preview, "OK from OpenAI");

    // 2. Ollama (no API key required, local_only compatible)
    let mut ollama_prof = AiProviderProfile::default_ollama();
    ollama_prof.base_url = server.base_url.clone();
    let ollama = AiClient::new(ollama_prof, None, true).expect("ollama client");
    let resp = ollama
        .chat(&ChatRequest {
            messages: vec![ChatMessage::user("hi")],
            ..ChatRequest::default()
        })
        .await
        .expect("ollama chat");
    assert_eq!(resp.content, "OK from Ollama");
    assert_eq!(resp.usage.expect("usage").total_tokens, Some(11));

    // 3. Anthropic
    let anth_prof = AiProviderProfile {
        id: "anth".to_owned(),
        name: "Anthropic".to_owned(),
        kind: AiProviderKind::Anthropic,
        base_url: server.base_url.clone(),
        model: "claude-3-5-sonnet-latest".to_owned(),
        temperature: Some(0.2),
        max_tokens: Some(512),
        timeout_secs: 15,
    };
    let anth = AiClient::new(anth_prof, Some("anth-secret-123456".to_owned()), true)
        .expect("anthropic client");
    let resp = anth
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system("Be brief"), ChatMessage::user("Ping")],
            ..ChatRequest::default()
        })
        .await
        .expect("anthropic chat");
    assert_eq!(resp.content, "OK from Anthropic");
    assert_eq!(resp.usage.expect("usage").total_tokens, Some(17));

    // 4. Gemini
    let gem_prof = AiProviderProfile {
        id: "gem".to_owned(),
        name: "Gemini".to_owned(),
        kind: AiProviderKind::Gemini,
        base_url: server.base_url.clone(),
        model: "gemini-2.5-flash".to_owned(),
        temperature: Some(0.1),
        max_tokens: Some(256),
        timeout_secs: 15,
    };
    let gem = AiClient::new(
        gem_prof,
        Some("AIzaSyGeminiTestSecret12345".to_owned()),
        true,
    )
    .expect("gemini client");
    let resp = gem
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system("Be brief"), ChatMessage::user("Ping")],
            ..ChatRequest::default()
        })
        .await
        .expect("gemini chat");
    assert_eq!(resp.content, "OK from Gemini");
    assert_eq!(resp.usage.expect("usage").total_tokens, Some(13));
    assert_eq!(server.captured.lock().expect("lock").len(), 4);
}

#[tokio::test]
async fn local_only_guard_blocks_remote_endpoints_and_redacts_api_keys() {
    let remote = AiProviderProfile::default_for_kind(
        "remote-openai",
        "OpenAI Cloud",
        AiProviderKind::OpenAiCompatible,
    );
    let err = AiClient::new(remote.clone(), Some("sk-secret-key-999999".to_owned()), true)
        .expect_err("local_only must reject remote OpenAI URL");
    assert!(matches!(err, AiError::LocalOnlyBlocked { .. }));
    assert!(err.is_privacy_block());

    let lan_ollama = AiProviderProfile {
        id: "lan-ollama".to_owned(),
        name: "LAN Ollama".to_owned(),
        kind: AiProviderKind::Ollama,
        base_url: "http://192.168.1.50:11434".to_owned(),
        model: "qwen2.5:7b".to_owned(),
        temperature: None,
        max_tokens: None,
        timeout_secs: 30,
    };
    let err = AiClient::new(lan_ollama, None, true).expect_err("local_only must reject LAN IP");
    assert!(matches!(err, AiError::LocalOnlyBlocked { .. }));

    // Verify Debug and HTTP error redaction never leak raw API keys.
    let secret = "sk-ultra-secret-token-778899";
    let server = spawn_mock_server(move |_req| {
        (
            401,
            format!(r#"{{"error": "invalid key sk-ultra-secret-token-778899 with Bearer {secret}"}}"#),
        )
    })
    .await;

    let client = AiClient::new(
        openai_profile(&server.base_url),
        Some(secret.to_owned()),
        true,
    )
    .expect("client");
    let dbg = format!("{client:?}");
    assert!(!dbg.contains(secret));
    assert!(dbg.contains("[REDACTED]"));

    let http_err = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::user("hello")],
            ..ChatRequest::default()
        })
        .await
        .expect_err("401 must fail");
    let err_str = format!("{http_err}");
    assert!(!err_str.contains(secret));
    assert!(err_str.contains("[REDACTED]"));
}

#[test]
fn vault_api_key_lifecycle_and_env_fallback() {
    let vault = InMemoryVault::default();
    assert_eq!(vault_api_key_account("prod"), "ai_api_key:prod");
    assert!(!has_api_key(&vault, "prod").expect("has"));

    save_api_key(&vault, "prod", "  sk-vault-secret-123  ").expect("save");
    assert!(has_api_key(&vault, "prod").expect("has"));
    assert_eq!(
        load_api_key(&vault, "prod").expect("load").as_deref(),
        Some("sk-vault-secret-123")
    );

    let prof = AiProviderProfile::default_for_kind("prod", "Prod", AiProviderKind::Anthropic);
    let resolved = resolve_api_key_with_env(Some(&vault), &prof, |var| {
        if var == "ANTHROPIC_API_KEY" {
            Some("env-should-not-override-vault".to_owned())
        } else {
            None
        }
    })
    .expect("resolve");
    assert_eq!(resolved.as_deref().map(String::as_str), Some("sk-vault-secret-123"));

    clear_api_key(&vault, "prod").expect("clear");
    assert!(!has_api_key(&vault, "prod").expect("has after clear"));
    assert_eq!(load_api_key(&vault, "prod").expect("load after clear"), None);

    // Falls back to provider env var, then generic DS_AI_API_KEY.
    let from_provider_env = resolve_api_key_with_env(Some(&vault), &prof, |var| match var {
        "ANTHROPIC_API_KEY" => Some("anth-env-key".to_owned()),
        "DS_AI_API_KEY" => Some("generic-key".to_owned()),
        _ => None,
    })
    .expect("resolve env");
    assert_eq!(
        from_provider_env.as_deref().map(String::as_str),
        Some("anth-env-key")
    );

    let from_generic_env = resolve_api_key_with_env(Some(&vault), &prof, |var| match var {
        "DS_AI_API_KEY" => Some("generic-key".to_owned()),
        _ => None,
    })
    .expect("resolve generic");
    assert_eq!(
        from_generic_env.as_deref().map(String::as_str),
        Some("generic-key")
    );
}

#[tokio::test]
async fn encrypted_notes_and_privacy_exclusions_never_hit_provider() {
    let server = spawn_mock_server(|_req| {
        panic!("provider MUST NOT be called for encrypted or excluded notes");
    })
    .await;
    let client = AiClient::new(openai_profile(&server.base_url), None, true).expect("client");

    let mut settings = AiSettings {
        enabled: true,
        local_only: true,
        excluded_notebook_ids: vec![ObjectId::from("nb_secret")],
        excluded_tags: vec!["private".to_owned()],
        ..AiSettings::default()
    };
    settings.upsert_profile(openai_profile(&server.base_url), true);

    // 1. Flagged encrypted note
    let mut enc_flag_note = make_note("n1", "nb_pub", "Vault", "<div>plain</div>", &[]);
    enc_flag_note.encrypt = true;
    assert!(matches!(
        ensure_note_ai_allowed(&enc_flag_note, &settings),
        Err(AiError::EncryptedNoteForbidden)
    ));
    assert!(matches!(
        generate_title_and_summary(&client, &settings, &enc_flag_note).await,
        Err(AiError::EncryptedNoteForbidden)
    ));
    assert!(matches!(
        extract_todos(&client, &settings, &enc_flag_note, "2026-12-17").await,
        Err(AiError::EncryptedNoteForbidden)
    ));
    assert!(matches!(
        suggest_tags_and_notebook(&client, &settings, &enc_flag_note, &[], &[]).await,
        Err(AiError::EncryptedNoteForbidden)
    ));

    // 2. Unflagged note whose content is OpenSSL Salted__ ciphertext
    let ct = encrypt_note_html("<div>top secret</div>", "hunter2").expect("encrypt");
    let ct_note = make_note("n2", "nb_pub", "Sneaky", &ct, &[]);
    assert!(matches!(
        generate_title(&client, &settings, &ct_note).await,
        Err(AiError::EncryptedNoteForbidden)
    ));
    assert!(matches!(
        rewrite_text(&client, "polish", &ct, None).await,
        Err(AiError::EncryptedNoteForbidden)
    ));

    // 3. Synthesize batch containing one normal note + one encrypted note must reject entirely
    let ok_note = make_note("n_ok", "nb_pub", "Public", "<div>Hello world</div>", &[]);
    assert!(matches!(
        synthesize_notes(&client, &settings, &[ok_note.clone(), ct_note], None).await,
        Err(AiError::EncryptedNoteForbidden)
    ));

    // 4. Conflict containing ciphertext must reject
    let enc_conflict = ConflictInfo {
        note_id: ObjectId::from("n2"),
        local_title: "T".to_owned(),
        server_title: "T".to_owned(),
        local_content: "<div>local</div>".to_owned(),
        server_content: ct,
        local_mtime: 100,
        server_mtime: 200,
        server_ver: "2".to_owned(),
    };
    assert!(matches!(
        merge_conflict(&client, &enc_conflict).await,
        Err(AiError::EncryptedNoteForbidden)
    ));

    // 5. Excluded notebook & excluded nested tag
    let nb_excluded = make_note("n3", "nb_secret", "Diary", "<div>hi</div>", &[]);
    assert!(matches!(
        ensure_note_ai_allowed(&nb_excluded, &settings),
        Err(AiError::ExcludedByPrivacyPolicy(_))
    ));
    let tag_excluded = make_note("n4", "nb_pub", "Tax", "<div>hi</div>", &["Private/2026"]);
    assert!(matches!(
        ensure_note_ai_allowed(&tag_excluded, &settings),
        Err(AiError::ExcludedByPrivacyPolicy(_))
    ));

    assert_eq!(server.hit_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn all_seven_structured_ai_tasks_end_to_end() {
    let server = spawn_mock_server(|req| {
        let body: Value = serde_json::from_str(&req.body).expect("json body");
        let user_text = body["messages"]
            .as_array()
            .and_then(|arr| arr.last())
            .and_then(|m| m["content"].as_str())
            .unwrap_or_default();

        let reply = if user_text.contains("Polish and rewrite") {
            "```markdown\nLine 1 polished\nLine 2 kept\nLine 3 added\n```".to_owned()
        } else if user_text.contains("Suggest a single concise title") {
            r#"```json
{"title": "  Q4 Architecture Roadmap  "}
```"#
                .to_owned()
        } else if user_text.contains("TL;DR summary") {
            r#"Here is the JSON:
```json
{
  "title": "Rust Migration Plan",
  "summary": "Migrates core indexing to Rust for 10x faster local search.",
  "key_points": ["Zero unsafe code", "Offline SQLite FTS5", "Cross-platform builds"]
}
```"#
                .to_owned()
        } else if user_text.contains("Existing tag catalog") {
            r#"```json
{
  "existing_tags": ["Work/Backend/Rust", "brand-new-topic"],
  "new_tags": ["work/backend/rust", "ai-workflow"],
  "suggested_notebook_id": "nb_hallucinated",
  "suggested_notebook_title": "Engineering",
  "rationale": "Matches backend Rust engineering notes."
}
```"#
                .to_owned()
        } else if user_text.contains("Extract actionable to-dos") {
            r#"{"todos": [
                {
                    "title": "Ship ds-ai crate",
                    "priority": "high",
                    "due_date": "2026-12-20",
                    "subtasks": ["Add provider tests", "Run clippy"],
                    "comment": "Needed before CLI wiring"
                },
                {
                    "title": "Update docs",
                    "priority": 1,
                    "due_date": 1798000000,
                    "subtasks": [],
                    "comment": ""
                }
            ]}"#
                .to_owned()
        } else if user_text.contains("Synthesize these") {
            r##"```json
{
  "title": "Unified Sprint Brief",
  "markdown": "# Sprint Brief\n\nCombined findings from both notes.",
  "suggested_tags": ["sprint", "Sprint", "engineering"]
}
```"##
                .to_owned()
        } else if user_text.contains("Produce a lossless merged note") {
            r##"```json
{
  "merged_title": "Release Checklist (Merged)",
  "merged_markdown": "# Checklist\n\n- Local item\n- Server item",
  "summary": "Preserved both local and server checklist items."
}
```"##
                .to_owned()
        } else if user_text.contains("User request:") {
            r#"```json
{
  "title": "Recent Rust Work Notes",
  "explanation": "Matches notes tagged work/rust in Engineering stack modified recently.",
  "query": {
    "keyword": "async",
    "title": null,
    "tags": ["WORK/RUST", "work/rust"],
    "intersect_tags": true,
    "notebook_id": "Engineering",
    "notebook_ids": ["nb_eng", "nb_fake", "Engineering"],
    "stack": "work stack",
    "include_archive": false,
    "archive_filter": false,
    "include_subtags": true,
    "date_field": "mtime",
    "date_from": "2026-12-17",
    "date_to": "2026-12-10",
    "recycle": false
  }
}
```"#
                .to_owned()
        } else {
            "Unexpected prompt".to_owned()
        };

        (
            200,
            json!({
                "model": "gpt-4o-mini",
                "choices": [{"message": {"role": "assistant", "content": reply}}]
            })
            .to_string(),
        )
    })
    .await;

    let client = AiClient::new(openai_profile(&server.base_url), None, true).expect("client");
    let settings = AiSettings {
        enabled: true,
        local_only: true,
        ..AiSettings::default()
    };

    // Task 1: run_text_prompt & run_note_prompt (#8/#10)
    let polish_tpl = find_prompt(&settings, "rewrite_polish").expect("builtin rewrite_polish");
    let rewrite = run_text_prompt(&client, &polish_tpl, "Line 1 raw\nLine 2 kept", Some("Draft"))
        .await
        .expect("rewrite");
    assert_eq!(rewrite.proposed, "Line 1 polished\nLine 2 kept\nLine 3 added");
    assert_eq!(
        rewrite.summary,
        TextDiffSummary {
            added: 2,
            removed: 1,
            unchanged: 1
        }
    );

    let note = make_note(
        "n1",
        "nb_inbox",
        "Draft",
        "<div>Line 1 raw</div><div>Line 2 kept</div>",
        &["draft"],
    );
    let note_rewrite = run_note_prompt(&client, &settings, &note, &polish_tpl)
        .await
        .expect("run_note_prompt");
    assert!(note_rewrite.proposed.contains("Line 1 polished"));

    // Task 2: generate_title_and_summary, generate_title, summarize_note (#13)
    let ts = generate_title_and_summary(&client, &settings, &note)
        .await
        .expect("title+summary");
    assert_eq!(ts.title, "Rust Migration Plan");
    assert_eq!(ts.key_points.len(), 3);

    let only_title = generate_title(&client, &settings, &note)
        .await
        .expect("generate_title");
    assert_eq!(only_title, "Q4 Architecture Roadmap");

    let summary_only = summarize_note(&client, &settings, &note)
        .await
        .expect("summarize_note");
    assert_eq!(summary_only.title, "Rust Migration Plan");

    // Task 3: suggest_tags_and_notebook (#12)
    let existing_tags = vec![
        "work/backend/rust".to_owned(),
        "personal/reading".to_owned(),
    ];
    let existing_notebooks = vec![
        (ObjectId::from("nb_inbox"), "Inbox".to_owned()),
        (ObjectId::from("nb_eng"), "Engineering".to_owned()),
    ];
    let tag_sugg = suggest_tags_and_notebook(
        &client,
        &settings,
        &note,
        &existing_tags,
        &existing_notebooks,
    )
    .await
    .expect("suggest tags");
    assert_eq!(tag_sugg.existing_tags, vec!["work/backend/rust".to_owned()]);
    assert_eq!(
        tag_sugg.new_tags,
        vec!["brand-new-topic".to_owned(), "ai-workflow".to_owned()]
    );
    // Hallucinated notebook ID fell back to matching canonical title "Engineering" -> nb_eng!
    assert_eq!(tag_sugg.suggested_notebook_id, Some(ObjectId::from("nb_eng")));
    assert_eq!(tag_sugg.suggested_notebook_title.as_deref(), Some("Engineering"));

    // Task 4: extract_todos (#11)
    let todos = extract_todos(&client, &settings, &note, "2026-12-17")
        .await
        .expect("extract todos");
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[0].title, "Ship ds-ai crate");
    assert_eq!(todos[0].priority, TodoPriority::High);
    assert_eq!(todos[0].due_date, Some(1_797_724_800)); // 2026-12-20T00:00:00Z
    assert_eq!(todos[0].subtasks, vec!["Add provider tests", "Run clippy"]);
    assert_eq!(todos[1].priority, TodoPriority::Low);
    assert_eq!(todos[1].due_date, Some(1_798_000_000));

    // Task 5: synthesize_notes (#9)
    let note2 = make_note("n2", "nb_eng", "Note 2", "<div>Second source body</div>", &[]);
    let synth = synthesize_notes(&client, &settings, &[note.clone(), note2], Some("Keep brief"))
        .await
        .expect("synthesize");
    assert_eq!(synth.title, "Unified Sprint Brief");
    assert!(synth.markdown.contains("Combined findings"));
    assert_eq!(synth.suggested_tags, vec!["sprint", "engineering"]);

    // Reject empty note in synthesis batch
    let empty_note = make_note("n_empty", "nb_eng", "Empty", "<div></div>", &[]);
    assert!(matches!(
        synthesize_notes(&client, &settings, &[note, empty_note], None).await,
        Err(AiError::InvalidInput(_))
    ));

    // Task 6: merge_conflict (#14)
    let conflict = ConflictInfo {
        note_id: ObjectId::from("n_conf"),
        local_title: "Release Checklist".to_owned(),
        server_title: "Release Checklist".to_owned(),
        local_content: "<h1>Checklist</h1><ul><li>Local item</li></ul>".to_owned(),
        server_content: "<h1>Checklist</h1><ul><li>Server item</li></ul>".to_owned(),
        local_mtime: 1000,
        server_mtime: 1010,
        server_ver: "42".to_owned(),
    };
    let merged = merge_conflict(&client, &conflict)
        .await
        .expect("merge conflict");
    assert_eq!(merged.merged_title, "Release Checklist (Merged)");
    assert!(merged.merged_html.contains("Local item"));
    assert!(merged.merged_html.contains("Server item"));
    assert!(merged
        .diff_vs_local
        .iter()
        .any(|l| l.kind == TextDiffKind::Added && l.text.contains("Server item")));
    assert!(merged
        .diff_vs_server
        .iter()
        .any(|l| l.kind == TextDiffKind::Added && l.text.contains("Local item")));

    // Task 7: natural_language_to_smart_query (#6)
    let catalog = AiSmartQueryCatalog {
        notebooks: existing_notebooks,
        tags: vec!["work/rust".to_owned(), "personal".to_owned()],
        stacks: vec!["Work Stack".to_owned()],
    };
    let draft = natural_language_to_smart_query(
        &client,
        "Rust async notes in Engineering updated last week",
        1_797_465_600,
        &catalog,
    )
    .await
    .expect("smart query");
    assert_eq!(draft.title, "Recent Rust Work Notes");
    assert_eq!(draft.query.keyword, "async");
    assert_eq!(draft.query.tags, vec!["work/rust".to_owned()]);
    assert!(draft.query.intersect_tags);
    assert_eq!(draft.query.notebook_id, Some(ObjectId::from("nb_eng")));
    // Hallucinated nb_fake dropped, duplicate Engineering/nb_eng deduplicated!
    assert_eq!(draft.query.notebook_ids, vec![ObjectId::from("nb_eng")]);
    assert_eq!(draft.query.stack.as_deref(), Some("Work Stack"));
    assert_eq!(draft.query.date_field, Some(DateField::Mtime));
    // Inverted date_from/date_to normalized so date_from <= date_to!
    assert!(draft.query.date_from < draft.query.date_to);
}

#[test]
fn prompts_diff_and_json_extractor_edge_cases() {
    // Built-in catalog and custom override
    let builtins = builtin_prompts();
    assert!(builtins.len() >= 9);
    let mut settings = AiSettings::default();
    settings.upsert_custom_prompt(AiPromptTemplate {
        id: "custom_exec".to_owned(),
        name: "Exec Summary".to_owned(),
        description: "Exec".to_owned(),
        system_prompt: "Sys".to_owned(),
        user_template: "Title: {{title}} | Sel: {{selection}}".to_owned(),
        scope: AiPromptScope::Note,
        builtin: false,
    });
    assert!(find_prompt(&settings, "custom_exec").is_some());
    assert_eq!(all_prompts(&settings).len(), builtins.len() + 1);

    let rendered = render_prompt_template(
        "{{title}} :: {{selection}} :: {{unknown}}",
        &PromptVariables {
            title: "T".to_owned(),
            selection: "contains {{title}} literally".to_owned(),
            ..PromptVariables::default()
        },
    );
    assert_eq!(rendered, "T :: contains {{title}} literally :: {{unknown}}");

    // Diff edge cases (CRLF, empty, unified preview)
    let diff = diff_text_lines("a\r\nb", "a\nc");
    assert_eq!(
        summarize_diff(&diff),
        TextDiffSummary {
            added: 1,
            removed: 1,
            unchanged: 1
        }
    );
    let unified = format_unified_diff(&diff);
    assert_eq!(unified, "  a\n- b\n+ c");

    // JSON extraction with prose & nested braces in strings
    let messy = r#"Sure! Here is your output: {"msg": "brace } inside string", "n": 42} Hope that helps!"#;
    let val = extract_json_value(messy).expect("extract messy json");
    assert_eq!(val["n"], 42);
    assert_eq!(val["msg"], "brace } inside string");
}

#[tokio::test]
async fn rejects_empty_filtered_or_reasoning_exhausted_responses_and_flags_truncation() {
    let server = spawn_mock_server(|req| {
        let body: Value = serde_json::from_str(&req.body).expect("json body");
        let user_text = body["messages"]
            .as_array()
            .and_then(|arr| arr.last())
            .and_then(|m| m["content"].as_str())
            .or_else(|| body["contents"][0]["parts"][0]["text"].as_str())
            .unwrap_or_default();

        match req.path.as_str() {
            "/v1/chat/completions" if user_text.contains("case:content_filter") => (
                200,
                json!({
                    "model": "gpt-4o-mini",
                    "choices": [{"finish_reason": "content_filter", "message": {"role": "assistant", "content": ""}}]
                })
                .to_string(),
            ),
            "/v1/chat/completions" if user_text.contains("case:reasoning_exhausted") => (
                200,
                json!({
                    "model": "deepseek-reasoner",
                    "choices": [{"finish_reason": "length", "message": {"role": "assistant", "content": null, "reasoning_content": "thinking..."}}]
                })
                .to_string(),
            ),
            "/v1/chat/completions" if user_text.contains("case:empty_fence") => (
                200,
                json!({
                    "model": "gpt-4o-mini",
                    "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "```markdown\n   \n```"}}]
                })
                .to_string(),
            ),
            "/v1/chat/completions" => (
                200,
                json!({
                    "model": "gpt-4o-mini",
                    "choices": [{"finish_reason": "length", "message": {"role": "assistant", "content": "Partial rewritten text"}}]
                })
                .to_string(),
            ),
            "/api/chat" => (
                200,
                json!({
                    "model": "qwen3:8b",
                    "done_reason": "length",
                    "message": {"role": "assistant", "content": "   ", "thinking": "long chain"}
                })
                .to_string(),
            ),
            "/v1beta/models/gemini-2.5-flash:generateContent" if user_text.contains("case:thought_only") => (
                200,
                json!({
                    "modelVersion": "gemini-2.5-flash",
                    "candidates": [{
                        "finishReason": "MAX_TOKENS",
                        "content": {"parts": [{"thought": true, "text": "internal thought"}]}
                    }]
                })
                .to_string(),
            ),
            "/v1beta/models/gemini-2.5-flash:generateContent" => (
                200,
                json!({
                    "modelVersion": "gemini-2.5-flash",
                    "candidates": [{
                        "finishReason": "STOP",
                        "content": {"parts": [
                            {"thought": true, "text": "hidden reasoning"},
                            {"text": "Visible answer"}
                        ]}
                    }]
                })
                .to_string(),
            ),
            other => (404, json!({"error": other}).to_string()),
        }
    })
    .await;

    let oa = AiClient::new(openai_profile(&server.base_url), None, true).expect("oa");
    let err = rewrite_text(&oa, "case:content_filter", "original text", None)
        .await
        .expect_err("content_filter empty must fail");
    assert!(matches!(err, AiError::ProviderResponse(_)));
    assert!(err.to_string().contains("content_filter"));

    let err = rewrite_text(&oa, "case:reasoning_exhausted", "original text", None)
        .await
        .expect_err("null content with reasoning must fail");
    assert!(matches!(err, AiError::ProviderResponse(_)));
    assert!(err.to_string().contains("length"));

    let err = rewrite_text(&oa, "case:empty_fence", "original text", None)
        .await
        .expect_err("empty markdown fence must fail");
    assert!(matches!(err, AiError::ProviderResponse(_)));

    let ok_trunc = rewrite_text(&oa, "case:truncated_ok", "original text", None)
        .await
        .expect("non-empty truncated reply should succeed with flag");
    assert_eq!(ok_trunc.proposed, "Partial rewritten text");
    assert!(ok_trunc.truncated);
    assert_eq!(ok_trunc.finish_reason.as_deref(), Some("length"));

    let mut ollama_prof = AiProviderProfile::default_ollama();
    ollama_prof.base_url = server.base_url.clone();
    let ollama = AiClient::new(ollama_prof, None, true).expect("ollama");
    let err = ollama
        .chat(&ChatRequest {
            messages: vec![ChatMessage::user("hi")],
            ..ChatRequest::default()
        })
        .await
        .expect_err("ollama empty content must fail");
    assert!(matches!(err, AiError::ProviderResponse(_)));
    assert!(err.to_string().contains("reasoning"));

    let gem_prof = AiProviderProfile {
        id: "gem-t".to_owned(),
        name: "Gemini".to_owned(),
        kind: AiProviderKind::Gemini,
        base_url: server.base_url.clone(),
        model: "gemini-2.5-flash".to_owned(),
        temperature: None,
        max_tokens: None,
        timeout_secs: 15,
    };
    let gem = AiClient::new(gem_prof, Some("gem-key".to_owned()), true).expect("gem");
    let err = gem
        .chat(&ChatRequest {
            messages: vec![ChatMessage::user("case:thought_only")],
            ..ChatRequest::default()
        })
        .await
        .expect_err("thought-only gemini response must fail");
    assert!(matches!(err, AiError::ProviderResponse(_)));
    assert!(err.to_string().contains("MAX_TOKENS"));

    let vis = gem
        .chat(&ChatRequest {
            messages: vec![ChatMessage::user("case:thought_plus_text")],
            ..ChatRequest::default()
        })
        .await
        .expect("visible gemini reply");
    assert_eq!(vis.content, "Visible answer");
    assert!(!vis.truncated);
}

mod multilingual_tests {
    use super::{make_note, spawn_mock_server};
    use ds_ai::{
        AiClient, AiError, AiLanguageSpec, AiSmartQueryCatalog, AiTaskContext, AiTranslateOptions,
        PromptVariables, builtin_prompts_for_locale, extract_todos_with_context,
        localized_summary_heading, natural_language_to_smart_query_with_context,
        render_user_prompt, run_text_prompt_with_context, suggest_tags_and_notebook_with_context,
        synthesize_notes_with_context, translate_note, translate_text,
    };
    use ds_core::i18n::Locale;
    use ds_types::{
        AiOutputLanguage, AiPromptScope, AiPromptTemplate, AiProviderKind, AiProviderProfile,
        AiSettings, ConflictInfo, ObjectId,
    };
    use serde_json::Value;

    #[test]
    fn all_21_locales_have_localized_prompts_and_summary_headings() {
        for loc in Locale::all() {
            let prompts = builtin_prompts_for_locale(*loc);
            assert_eq!(prompts.len(), 10);
            for p in &prompts {
                assert!(!p.name.trim().is_empty());
                assert!(!p.description.trim().is_empty());
            }
            assert!(!localized_summary_heading(*loc).trim().is_empty());
        }
        let zh_cn = builtin_prompts_for_locale(Locale::ZhCn);
        let zh_tw = builtin_prompts_for_locale(Locale::ZhTw);
        assert_ne!(zh_cn[0].name, zh_tw[0].name);
    }

    #[test]
    fn template_language_variable_does_not_suppress_body_fallback() {
        let vars = PromptVariables {
            content: "Original paragraph".to_owned(),
            selection: "Original paragraph".to_owned(),
            title: "Spec".to_owned(),
            notes: String::new(),
            language: "Japanese (ja)".to_owned(),
        };
        let rendered = render_user_prompt("Translate clearly into {{language}}:", &vars);
        assert!(rendered.contains("Translate clearly into Japanese (ja):"));
        assert!(rendered.contains("Original paragraph"));
    }

    #[tokio::test]
    async fn multilingual_translation_context_unicode_matching_and_synthesis_budget() {
        let server = spawn_mock_server(|req| {
            let body: Value = serde_json::from_str(&req.body).expect("json body");
            let messages = body["messages"].as_array().expect("messages array");
            let sys = messages[0]["content"].as_str().unwrap_or("");
            let usr = messages[1]["content"].as_str().unwrap_or("");

            let content = if sys.contains("translator") && usr.contains("Target language: Traditional Chinese (zh-TW)") {
                assert!(sys.contains("Terminology guidance: keep PostgreSQL verbatim"));
                assert!(sys.contains("bilingual"));
                "Source text.\n\n來源文字。".to_owned()
            } else if sys.contains("translator") && usr.contains("Target language: Japanese (ja)") {
                "これは日本語に翻訳されたノートです。".to_owned()
            } else if sys.contains("personal knowledge organizer") {
                assert!(sys.contains("German (de)"));
                serde_json::json!({
                    "existing_tags": ["étude/rust", "résumé"],
                    "new_tags": ["architektur"],
                    "suggested_notebook_id": "nb-jp",
                    "suggested_notebook_title": "日本語ノート",
                    "rationale": "Passt zur Architektur-Notiz."
                })
                .to_string()
            } else if sys.contains("extract concrete action items") {
                assert!(usr.contains("Reference local date: 2026-12-18 (timezone: +09:00)"));
                serde_json::json!({
                    "todos": [{
                        "title": "ドキュメント翻訳を完了する",
                        "priority": "high",
                        "due_date": "2026/12/20",
                        "subtasks": ["レビュー依頼"],
                        "comment": "年内に公開"
                    }]
                })
                .to_string()
            } else if sys.contains("structured Note Station SearchQuery") {
                assert!(usr.contains("Current local date: 2026-12-18 (timezone: +08:00)"));
                assert!(sys.contains("Simplified Chinese (zh-CN)"));
                serde_json::json!({
                    "title": "日本語ノート検索",
                    "explanation": "筛选日语笔记本中的 Étude 标签笔记",
                    "query": {
                        "keyword": "PostgreSQL",
                        "notebook_id": "日本語ノート",
                        "tags": ["ÉTUDE/RUST"],
                        "stack": "ÄRBEIT",
                        "date_field": "mtime",
                        "date_from": "2026-12-10 00:00:00"
                    }
                })
                .to_string()
            } else if sys.contains("synthesize multiple personal notes") {
                assert!(usr.contains("[... truncated "));
                serde_json::json!({
                    "title": "Synthesized Brief",
                    "markdown": "## Combined\n\nBalanced context across notes.",
                    "suggested_tags": ["Überblick", "überblick"]
                })
                .to_string()
            } else if sys.contains("resolve note sync conflicts") {
                assert!(sys.contains("French (fr)"));
                serde_json::json!({
                    "merged_title": "Fusion",
                    "merged_markdown": "Local + Serveur",
                    "summary": "Fusion sans perte."
                })
                .to_string()
            } else {
                assert!(sys.contains("Korean (ko)"));
                "정리된 한국어 결과".to_owned()
            };

            let resp = serde_json::json!({
                "id": "chatcmpl-ml",
                "model": "mock-ml",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": content }
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 8, "total_tokens": 18 }
            })
            .to_string();
            (200, resp)
        })
        .await;

        let mut profile = AiProviderProfile::default_for_kind(
            "ml-test",
            "Mock ML",
            AiProviderKind::OpenAiCompatible,
        );
        profile.base_url = format!("{}/v1", server.base_url);
        profile.model = "mock-ml".to_owned();
        let client = AiClient::new(profile, Some("ml-key".to_owned()), true).expect("client");

        // 1. Generalized translation + bilingual + glossary
        let zh_tw = AiLanguageSpec::from_locale(Locale::ZhTw);
        let translated = translate_text(
            &client,
            "Source text.",
            &zh_tw,
            Some("Doc"),
            &AiTranslateOptions {
                preserve_formatting: true,
                bilingual: true,
                glossary_hint: Some("keep PostgreSQL verbatim".to_owned()),
                tone: Some("technical".to_owned()),
            },
        )
        .await
        .expect("bilingual translate");
        assert!(translated.proposed.contains("來源文字"));

        // 2. Unicode exclusion & tag/notebook lookup
        let mut settings = AiSettings {
            enabled: true,
            output_language: AiOutputLanguage::specific("ja"),
            ..AiSettings::default()
        };
        assert!(settings.add_excluded_tag("Étude"));
        assert!(!settings.add_excluded_tag("étude")); // Unicode dedup!
        let excluded_note = make_note("n-ex", "nb-1", "Secret", "<p>Body</p>", &["ÉTUDE/sub"]);
        let err = translate_note(
            &client,
            &settings,
            &excluded_note,
            &AiLanguageSpec::from_locale(Locale::Ja),
            &AiTranslateOptions::default(),
        )
        .await
        .expect_err("Unicode excluded tag must block translation");
        assert!(matches!(err, AiError::ExcludedByPrivacyPolicy(_)));

        let allowed_note = make_note(
            "n-ok",
            "nb-jp",
            "Engineering",
            "<p>PostgreSQL migration checklist next week.</p>",
            &["Résumé"],
        );
        let tr_note = translate_note(
            &client,
            &settings,
            &allowed_note,
            &AiLanguageSpec::from_locale(Locale::Ja),
            &AiTranslateOptions::default(),
        )
        .await
        .expect("note translate");
        assert_eq!(tr_note.proposed, "これは日本語に翻訳されたノートです。");

        // 3. Language directive override with FollowAppLocale -> German
        settings.output_language = AiOutputLanguage::FollowAppLocale;
        let de_ctx = AiTaskContext::from_settings(&settings, Some(Locale::De));
        let tag_sug = suggest_tags_and_notebook_with_context(
            &client,
            &settings,
            &allowed_note,
            &["Étude/Rust".to_owned(), "Résumé".to_owned()],
            &[(ObjectId::from("nb-jp"), "日本語ノート".to_owned())],
            &de_ctx,
        )
        .await
        .expect("tag suggestion");
        assert_eq!(
            tag_sug.existing_tags,
            vec!["Étude/Rust".to_owned(), "Résumé".to_owned()]
        );

        // 4. Local timezone todos + YYYY/MM/DD date parsing
        let jp_ctx = AiTaskContext::default()
            .with_output_language(Some(AiLanguageSpec::from_locale(Locale::Ja)))
            .with_clock("2026-12-18", 1_797_580_000, Some("+09:00".to_owned()));
        let todos = extract_todos_with_context(&client, &settings, &allowed_note, &jp_ctx)
            .await
            .expect("extract todos with local clock");
        assert_eq!(todos.len(), 1);
        assert!(todos[0].due_date.is_some());

        // 5. Smart query Unicode matching & YYYY-MM-DD HH:MM:SS date parsing
        let catalog = AiSmartQueryCatalog {
            notebooks: vec![(ObjectId::from("nb-jp"), "日本語ノート".to_owned())],
            tags: vec!["Étude/Rust".to_owned()],
            stacks: vec!["Ärbeit".to_owned()],
        };
        let zh_ctx = AiTaskContext::default()
            .with_output_language(Some(AiLanguageSpec::from_locale(Locale::ZhCn)))
            .with_clock("2026-12-18", 1_797_580_000, Some("+08:00".to_owned()));
        let sq = natural_language_to_smart_query_with_context(
            &client,
            "找一下最近修改的 PostgreSQL 笔记",
            &catalog,
            &zh_ctx,
        )
        .await
        .expect("smart query");
        assert_eq!(sq.query.notebook_id, Some(ObjectId::from("nb-jp")));
        assert_eq!(sq.query.tags, vec!["Étude/Rust".to_owned()]);
        assert_eq!(sq.query.stack.as_deref(), Some("Ärbeit"));
        assert!(sq.query.date_from.is_some());

        // 6. Custom prompt with {{language}} variable and output_language override -> Korean
        let custom = AiPromptTemplate {
            id: "custom_summarize".to_owned(),
            name: "Summary".to_owned(),
            description: String::new(),
            system_prompt: String::new(),
            user_template: "Summarize in {{language}}: {{content}}".to_owned(),
            scope: AiPromptScope::Any,
            builtin: false,
        };
        let ko_ctx =
            AiTaskContext::default().with_output_language(Some(AiLanguageSpec::from_locale(Locale::Ko)));
        let custom_res =
            run_text_prompt_with_context(&client, &custom, "Hello world", None, &ko_ctx)
                .await
                .expect("korean custom rewrite");
        assert_eq!(custom_res.proposed, "정리된 한국어 결과");

        // 7. Synthesis budget cap & Unicode tag dedup
        let huge_body = format!("<p>{}</p>", "A".repeat(30_000));
        let n1 = make_note("s1", "nb-jp", "Big 1", &huge_body, &[]);
        let n2 = make_note("s2", "nb-jp", "Big 2", &huge_body, &[]);
        let synth = synthesize_notes_with_context(&client, &settings, &[n1, n2], None, &zh_ctx)
            .await
            .expect("synthesized with budget");
        assert_eq!(synth.suggested_tags, vec!["Überblick".to_owned()]);

        // 8. Conflict merge with French summary context
        let fr_ctx =
            AiTaskContext::default().with_output_language(Some(AiLanguageSpec::from_locale(Locale::Fr)));
        let conflict = ConflictInfo {
            note_id: ObjectId::from("c1"),
            local_title: "T".to_owned(),
            local_content: "<p>Local</p>".to_owned(),
            local_mtime: 100,
            server_title: "T".to_owned(),
            server_content: "<p>Serveur</p>".to_owned(),
            server_mtime: 200,
            server_ver: "2".to_owned(),
        };
        let merged = ds_ai::merge_conflict_with_context(&client, &conflict, &fr_ctx)
            .await
            .expect("conflict merge");
        assert_eq!(merged.summary, "Fusion sans perte.");
    }
}

#[tokio::test]
async fn input_truncation_prompt_language_scoping_and_outer_fence_unwrapping() {
    use ds_ai::{
        AiLanguageSpec, AiTaskContext, AiTranslateOptions, build_translation_prompt,
        generate_title_and_summary_with_context, rewrite_note_with_context,
        rewrite_text_with_context, run_note_prompt_with_context, run_text_prompt_with_context,
        translate_note,
    };
    use ds_core::i18n::Locale;

    let server = spawn_mock_server(|req| {
        let content = if req.body.contains("FENCE_4") {
            "````markdown\n# Title\n\n```rust\nfn main() {}\n```\n````"
        } else if req.body.contains("FENCE_3_MD") {
            "```markdown\n# Title\n\n```rust\nlet x = 1;\n```\n```"
        } else if req.body.contains("MULTI_MD_BLOCK") {
            "```markdown\nBlock 1\n```\n\nmiddle\n\n```\nBlock 2\n```"
        } else if req.body.contains("MULTI_BLOCK") {
            "```rust\nlet a = 1;\n```\n\nmiddle\n\n```rust\nlet b = 2;\n```"
        } else if req.body.contains("Return JSON") || req.body.contains("title") && req.body.contains("summary") {
            r#"{"title":"T","summary":"S","key_points":[]}"#
        } else {
            "translated output"
        };
        (
            200,
            json!({
                "id": "cmpl-reg",
                "model": "mock-model",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": content },
                    "finish_reason": "stop"
                }]
            })
            .to_string(),
        )
    })
    .await;

    let profile = AiProviderProfile {
        id: "reg".to_owned(),
        name: "Reg".to_owned(),
        kind: AiProviderKind::OpenAiCompatible,
        base_url: server.base_url.clone(),
        model: "mock-model".to_owned(),
        temperature: None,
        max_tokens: None,
        timeout_secs: 30,
    };
    let settings = AiSettings {
        enabled: true,
        local_only: true,
        active_profile_id: Some("reg".to_owned()),
        profiles: vec![profile.clone()],
        ..AiSettings::default()
    };
    let client = AiClient::new(profile, None, true).expect("client");

    // 1. Input > 32,000 chars sets input_truncated = true and truncated = true on translate_note & run_note_prompt_with_context.
    let huge_html = format!("<p>{}</p>", "X".repeat(33_500));
    let huge_note = make_note("huge1", "nb1", "Huge", &huge_html, &[]);
    let opts = AiTranslateOptions::default();
    let tr_res = translate_note(
        &client,
        &settings,
        &huge_note,
        &AiLanguageSpec::from_locale(Locale::Ja),
        &opts,
    )
    .await
    .expect("translate huge note");
    assert!(tr_res.input_truncated);
    assert!(tr_res.truncated);
    assert!(tr_res.is_truncated());

    let polish = find_prompt(&settings, "rewrite_polish").expect("builtin polish");
    let np_res = run_note_prompt_with_context(
        &client,
        &settings,
        &huge_note,
        &polish,
        &AiTaskContext::default(),
    )
    .await
    .expect("note prompt huge note");
    assert!(np_res.input_truncated);
    assert!(np_res.truncated);
    assert!(np_res.is_truncated());

    let rn_res = rewrite_note_with_context(
        &client,
        &settings,
        &huge_note,
        "Polish clarity",
        &AiTaskContext::default(),
    )
    .await
    .expect("rewrite note huge note");
    assert!(rn_res.input_truncated);
    assert!(rn_res.truncated);
    assert!(rn_res.is_truncated());

    let mut enc_note = make_note("enc_rn", "nb1", "Enc", "<p>secret</p>", &[]);
    enc_note.encrypt = true;
    assert!(matches!(
        rewrite_note_with_context(&client, &settings, &enc_note, "Polish", &AiTaskContext::default()).await,
        Err(AiError::EncryptedNoteForbidden)
    ));

    // 2. Output language directive must NOT override built-in polish/grammar or ad-hoc rewrite,
    //    but MUST apply to summary and custom prompts.
    let ko_ctx =
        AiTaskContext::default().with_output_language(Some(AiLanguageSpec::from_locale(Locale::Ko)));
    server.captured.lock().unwrap().clear();
    let _ = run_text_prompt_with_context(&client, &polish, "Hello", None, &ko_ctx)
        .await
        .expect("polish");
    let grammar = find_prompt(&settings, "fix_grammar").expect("builtin grammar");
    let _ = run_text_prompt_with_context(&client, &grammar, "Hello", None, &ko_ctx)
        .await
        .expect("grammar");
    let _ = rewrite_text_with_context(&client, "Tighten phrasing", "Hello", None, &ko_ctx)
        .await
        .expect("adhoc rewrite");
    let small_note = make_note("sm1", "nb1", "Small", "<p>Hello</p>", &[]);
    let _ = generate_title_and_summary_with_context(&client, &settings, &small_note, &ko_ctx)
        .await
        .expect("summary");
    let reqs = server.captured.lock().unwrap().clone();
    assert_eq!(reqs.len(), 4);
    assert!(!reqs[0].body.contains("Korean (ko)"), "polish must not inject output_language");
    assert!(!reqs[1].body.contains("Korean (ko)"), "grammar must not inject output_language");
    assert!(!reqs[2].body.contains("Korean (ko)"), "adhoc rewrite must not inject output_language");
    assert!(reqs[3].body.contains("Korean (ko)"), "summary must inject output_language");

    // 3. Nested code fence unwrapping & multi-block preservation.
    let r4 = rewrite_text_with_context(&client, "go", "FENCE_4", None, &AiTaskContext::default())
        .await
        .unwrap();
    assert_eq!(r4.proposed, "# Title\n\n```rust\nfn main() {}\n```");

    let r3 = rewrite_text_with_context(&client, "go", "FENCE_3_MD", None, &AiTaskContext::default())
        .await
        .unwrap();
    assert_eq!(r3.proposed, "# Title\n\n```rust\nlet x = 1;\n```");

    let rm = rewrite_text_with_context(&client, "go", "MULTI_BLOCK", None, &AiTaskContext::default())
        .await
        .unwrap();
    assert_eq!(
        rm.proposed,
        "```rust\nlet a = 1;\n```\n\nmiddle\n\n```rust\nlet b = 2;\n```"
    );

    let rmm = rewrite_text_with_context(
        &client,
        "go",
        "MULTI_MD_BLOCK",
        None,
        &AiTaskContext::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        rmm.proposed,
        "```markdown\nBlock 1\n```\n\nmiddle\n\n```\nBlock 2\n```"
    );

    // 4. Bilingual translation prompt also forbids wrapping the entire response in an outer fence.
    let bi_prompt = build_translation_prompt(
        &AiLanguageSpec::from_locale(Locale::En),
        &AiTranslateOptions {
            bilingual: true,
            ..AiTranslateOptions::default()
        },
    );
    assert!(bi_prompt.system_prompt.to_lowercase().contains("code fence"));
}
