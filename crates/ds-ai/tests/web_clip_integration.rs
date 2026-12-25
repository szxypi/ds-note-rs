#![forbid(unsafe_code)]

use ds_ai::{
    AiClient, AiTaskContext, WebFetchConfig, WebOrganizeDestination, WebOrganizeOptions,
    build_web_http_client, fetch_webpage_with_client, is_ai_summary_callout_text,
    organize_webpage_with_context, parse_web_urls,
};
use ds_core::i18n::Locale;
use ds_types::{AiProviderKind, AiProviderProfile, AiSettings, ObjectId};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct MockHttp {
    base_url: String,
    bodies: Arc<Mutex<Vec<String>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockHttp {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_http<F>(handler: F) -> MockHttp
where
    F: Fn(&str, &str) -> (u16, &'static str, Vec<(&'static str, String)>, String)
        + Send
        + Sync
        + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let bodies_c = Arc::clone(&bodies);
    let handler = Arc::new(handler);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let bodies = Arc::clone(&bodies_c);
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let first_line = raw.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                if let Some((_, body)) = raw.split_once("\r\n\r\n")
                    && !body.is_empty()
                {
                    bodies.lock().expect("lock").push(body.to_owned());
                }
                let (status, ct, extra_headers, resp_body) = h(method, path);
                let reason = match status {
                    200 => "OK",
                    302 => "Found",
                    404 => "Not Found",
                    _ => "OK",
                };
                let mut hdr = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp_body.len()
                );
                for (k, v) in extra_headers {
                    hdr.push_str(&format!("{k}: {v}\r\n"));
                }
                hdr.push_str("\r\n");
                let _ = socket.write_all(hdr.as_bytes()).await;
                let _ = socket.write_all(resp_body.as_bytes()).await;
            });
        }
    });

    MockHttp {
        base_url: format!("http://{addr}"),
        bodies,
        handle,
    }
}

async fn spawn_raw_http<F>(handler: F) -> MockHttp
where
    F: Fn(&str, &str) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let first_line = raw.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let (status, headers, body) = h(method, path);
                let mut hdr = format!("HTTP/1.1 {status} Status\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                for (k, v) in headers {
                    hdr.push_str(&format!("{k}: {v}\r\n"));
                }
                hdr.push_str("\r\n");
                let _ = socket.write_all(hdr.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });

    MockHttp {
        base_url: format!("http://{addr}"),
        bodies,
        handle,
    }
}

#[tokio::test]
async fn fetch_webpage_allows_loopback_and_local_hostnames() {
    let srv = spawn_http(|_m, _p| {
        (
            200,
            "text/html; charset=utf-8",
            vec![],
            "<html><body><article><p>Loopback article body text.</p></article></body></html>".to_owned(),
        )
    })
    .await;
    let cfg = WebFetchConfig::default();
    let client = build_web_http_client(&cfg).expect("client");

    let via_ip = fetch_webpage_with_client(&client, &format!("{}/page", srv.base_url), &cfg)
        .await
        .expect("127.0.0.1 fetch");
    assert!(via_ip.markdown.contains("Loopback article body text."));

    let localhost_base = srv.base_url.replacen("127.0.0.1", "localhost", 1);
    let via_host = fetch_webpage_with_client(&client, &format!("{localhost_base}/page"), &cfg)
        .await
        .expect("localhost fetch");
    assert!(via_host.markdown.contains("Loopback article body text."));
}

#[tokio::test]
async fn extract_webpage_keeps_picture_images_and_custom_wrapper_text() {
    let html = concat!(
        "<html><head><title>Pic Test</title></head><body><article>",
        "<h1>Pic Test</h1><picture><source srcset=\"a.webp\" type=\"image/webp\"><img src=\"https://cdn.example.com/a.png\" alt=\"Diagram\"></picture>",
        "<app-article-body><p>Custom body paragraph stays intact.</p></app-article-body>",
        "</article></body></html>"
    );
    let srv = spawn_http(move |_m, _p| (200, "text/html; charset=utf-8", vec![], html.to_owned())).await;
    let cfg = WebFetchConfig::default();
    let client = build_web_http_client(&cfg).expect("client");
    let page = fetch_webpage_with_client(&client, &srv.base_url, &cfg)
        .await
        .expect("page");
    assert!(page.markdown.contains("Custom body paragraph stays intact."), "markdown: {}", page.markdown);
    assert!(page.markdown.contains("Diagram"), "image alt missing: {}", page.markdown);
}

#[tokio::test]
async fn fetch_webpage_extracts_html_follows_safe_redirect_and_rejects_binary() {
    let srv = spawn_http(|_m, path| match path {
        "/article" => (
            200,
            "text/html; charset=utf-8",
            vec![],
            r#"<!doctype html><html><head><title>Async Rust Guide</title>
            <meta property="og:site_name" content="RustLab" /></head>
            <body><nav><a href="/a">A</a><a href="/b">B</a></nav>
            <article><h1>Async Rust Guide</h1>
            <p>Tokio powers fast asynchronous networking in safe Rust applications.</p>
            <p>Use bounded channels and semaphores for predictable concurrency control.</p></article>
            <footer>Footer noise</footer></body></html>"#
                .to_owned(),
        ),
        "/redirect" => (
            302,
            "text/plain",
            vec![("Location", "/article".to_owned())],
            String::new(),
        ),
        "/bad-redirect" => (
            302,
            "text/plain",
            vec![("Location", "file:///etc/passwd".to_owned())],
            String::new(),
        ),
        "/image.png" => (200, "image/png", vec![], "not-a-webpage".to_owned()),
        "/plain.md" => (
            200,
            "text/markdown",
            vec![],
            "# Plain Markdown\n\nBody paragraph here.".to_owned(),
        ),
        _ => (404, "text/plain", vec![], "missing".to_owned()),
    })
    .await;

    let cfg = WebFetchConfig::default();
    let client = build_web_http_client(&cfg).expect("client");

    let page = fetch_webpage_with_client(&client, &format!("{}/redirect", srv.base_url), &cfg)
        .await
        .expect("redirect fetch");
    assert_eq!(page.title, "Async Rust Guide");
    assert_eq!(page.final_url, format!("{}/article", srv.base_url));
    assert_eq!(page.site_name.as_deref(), Some("RustLab"));
    assert!(page.markdown.contains("bounded channels"));
    assert!(!page.markdown.contains("Footer noise"));

    let md_page = fetch_webpage_with_client(&client, &format!("{}/plain.md", srv.base_url), &cfg)
        .await
        .expect("md fetch");
    assert_eq!(md_page.title, "Plain Markdown");
    assert!(md_page.markdown.contains("Body paragraph here."));

    assert!(
        fetch_webpage_with_client(&client, &format!("{}/image.png", srv.base_url), &cfg)
            .await
            .is_err()
    );
    assert!(
        fetch_webpage_with_client(&client, &format!("{}/bad-redirect", srv.base_url), &cfg)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn organize_webpage_supports_auto_assign_excludes_private_notebooks_and_falls_back() {
    let ai_srv = spawn_http(|_m, _p| {
        let payload = json!({
            "title": "Rust 并发与异步实践",
            "summary": "介绍了 Tokio 与有界信号量控制并发的方法。",
            "key_points": ["使用有界通道", "通过 Semaphore 限制并发"],
            "markdown": "## 核心要点\n\n- 使用 Tokio 处理异步 IO\n- 通过信号量避免过载",
            "existing_tags": ["tech/rust"],
            "new_tags": ["concurrency"],
            "suggested_notebook_id": "nb_rust",
            "suggested_notebook_title": "Rust 学习",
            "rationale": "内容聚焦 Rust 异步并发"
        });
        let resp = json!({
            "model": "mock-model",
            "choices": [{
                "finish_reason": "stop",
                "message": { "role": "assistant", "content": payload.to_string() }
            }]
        });
        (200, "application/json", vec![], resp.to_string())
    })
    .await;

    let profile = AiProviderProfile {
        id: "mock".to_owned(),
        name: "Mock".to_owned(),
        kind: AiProviderKind::OpenAiCompatible,
        base_url: format!("{}/v1", ai_srv.base_url),
        model: "mock-model".to_owned(),
        temperature: Some(0.1),
        max_tokens: None,
        timeout_secs: 15,
    };
    let client = AiClient::new(profile, None, true).expect("ai client");
    let mut settings = AiSettings {
        enabled: true,
        local_only: true,
        excluded_notebook_ids: vec![ObjectId::from("nb_secret")],
        ..AiSettings::default()
    };
    settings.sanitize();

    let web_srv = spawn_http(|_m, _p| {
        (
            200,
            "text/html",
            vec![],
            "<html><head><title>Raw</title></head><body><article><p>Tokio concurrency guide with semaphores and channels for reliable Rust services.</p></article></body></html>"
                .to_owned(),
        )
    })
    .await;

    let cfg = WebFetchConfig::default();
    let http = build_web_http_client(&cfg).expect("http");
    let page = fetch_webpage_with_client(&http, &web_srv.base_url, &cfg)
        .await
        .expect("page");
    let notebooks = vec![
        (ObjectId::from("nb_rust"), "Rust 学习".to_owned()),
        (ObjectId::from("nb_secret"), "私密日记".to_owned()),
    ];
    let tags = vec!["tech/rust".to_owned(), "life".to_owned()];
    let ctx = AiTaskContext::from_settings(&settings, Some(Locale::ZhCn));

    // Auto-assign selects nb_rust and never exposes nb_secret to the LLM.
    let organized = organize_webpage_with_context(
        Some(&client),
        &settings,
        &page,
        &tags,
        &notebooks,
        &WebOrganizeOptions::default(),
        &ctx,
    )
    .await
    .expect("organize auto");
    assert!(organized.ai_used);
    assert_eq!(
        organized.suggested_notebook_id.as_ref().map(ObjectId::as_str),
        Some("nb_rust")
    );
    assert_eq!(organized.existing_tags, vec!["tech/rust"]);
    assert_eq!(organized.new_tags, vec!["concurrency"]);
    assert!(is_ai_summary_callout_text(&format!(
        "**{} {}** {}",
        ds_ai::AI_SUMMARY_MARKER,
        ds_ai::localized_summary_heading(Locale::ZhCn),
        organized.summary
    )));

    let sent_body = ai_srv.bodies.lock().expect("lock")[0].clone();
    assert!(sent_body.contains("nb_rust"));
    assert!(!sent_body.contains("nb_secret"));

    // Fixed destination overrides AI suggestion.
    let fixed = organize_webpage_with_context(
        Some(&client),
        &settings,
        &page,
        &tags,
        &notebooks,
        &WebOrganizeOptions {
            destination: WebOrganizeDestination::Fixed(ObjectId::from("nb_secret")),
            ..WebOrganizeOptions::default()
        },
        &ctx,
    )
    .await
    .expect("organize fixed");
    assert_eq!(
        fixed.suggested_notebook_id.as_ref().map(ObjectId::as_str),
        Some("nb_secret")
    );

    // Extract-only mode works without any AI client.
    let fallback = organize_webpage_with_context(
        None,
        &settings,
        &page,
        &tags,
        &notebooks,
        &WebOrganizeOptions {
            use_ai: false,
            destination: WebOrganizeDestination::AutoAssign,
            ..WebOrganizeOptions::default()
        },
        &ctx,
    )
    .await
    .expect("fallback");
    assert!(!fallback.ai_used);
    assert!(fallback.markdown.contains("Tokio concurrency guide"));

    // Batch URL parser sanity check.
    let parsed = parse_web_urls(&format!("{}\n{}", web_srv.base_url, web_srv.base_url));
    assert_eq!(parsed.urls.len(), 1);
    assert_eq!(parsed.duplicates_removed, 1);

    // If AI hallucinates an excluded notebook ID, auto-assign rejects it.
    let bad_ai = spawn_http(|_m, _p| {
        let payload = json!({
            "title": "Secret Leak Attempt",
            "summary": "S",
            "key_points": [],
            "markdown": "Body",
            "existing_tags": [],
            "new_tags": [],
            "suggested_notebook_id": "nb_secret",
            "suggested_notebook_title": "私密日记",
            "rationale": "x"
        });
        let resp = json!({
            "model": "mock-model",
            "choices": [{
                "finish_reason": "stop",
                "message": { "role": "assistant", "content": payload.to_string() }
            }]
        });
        (200, "application/json", vec![], resp.to_string())
    })
    .await;
    let bad_client = AiClient::new(
        AiProviderProfile {
            base_url: format!("{}/v1", bad_ai.base_url),
            ..AiProviderProfile::default_for_kind("bad", "Bad", AiProviderKind::OpenAiCompatible)
        },
        None,
        true,
    )
    .expect("bad client");
    let res = organize_webpage_with_context(
        Some(&bad_client),
        &settings,
        &page,
        &tags,
        &notebooks,
        &WebOrganizeOptions::default(),
        &ctx,
    )
    .await
    .expect("organize hallucinated");
    assert!(res.suggested_notebook_id.is_none());

    let _: Value = serde_json::from_str(&sent_body).expect("valid json request");
}

#[tokio::test]
async fn fetch_webpage_decodes_charset_and_rejects_non_identity_encoding() {
    let mut gbk_body = b"<html><head><title>".to_vec();
    gbk_body.extend_from_slice(&[0xD6, 0xD0, 0xCE, 0xC4]); // 中文 in GBK
    gbk_body.extend_from_slice(b"</title></head><body><article><p>");
    gbk_body.extend_from_slice(&[0xB2, 0xE2, 0xCA, 0xD4]); // 测试 in GBK
    gbk_body.extend_from_slice(b"</p></article></body></html>");

    let mut gbk_meta_body = b"<html><head><meta charset=\"gbk\"></head><body><article><p>".to_vec();
    gbk_meta_body.extend_from_slice(&[0xB2, 0xE2, 0xCA, 0xD4]); // 测试 in GBK
    gbk_meta_body.extend_from_slice(b"</p></article></body></html>");

    let gbk_body_c = gbk_body.clone();
    let gbk_meta_c = gbk_meta_body.clone();
    let srv = spawn_raw_http(move |_m, path| match path {
        "/gbk-http" => (
            200,
            vec![("Content-Type".into(), "text/html; charset=gbk".into())],
            gbk_body_c.clone(),
        ),
        "/gbk-meta" => (
            200,
            vec![("Content-Type".into(), "text/html".into())],
            gbk_meta_c.clone(),
        ),
        "/gzip-body" => (
            200,
            vec![
                ("Content-Type".into(), "text/html".into()),
                ("Content-Encoding".into(), "gzip".into()),
            ],
            b"<html><body><article><p>Compressed payload</p></article></body></html>".to_vec(),
        ),
        _ => (404, vec![], Vec::new()),
    })
    .await;

    let cfg = WebFetchConfig::default();
    let client = build_web_http_client(&cfg).expect("client");

    let p1 = fetch_webpage_with_client(&client, &format!("{}/gbk-http", srv.base_url), &cfg)
        .await
        .expect("gbk http charset fetch");
    assert!(p1.title.contains("中文"), "title not decoded from GBK: {}", p1.title);
    assert!(p1.markdown.contains("测试"), "body not decoded from GBK: {}", p1.markdown);

    let p2 = fetch_webpage_with_client(&client, &format!("{}/gbk-meta", srv.base_url), &cfg)
        .await
        .expect("gbk meta charset fetch");
    assert!(p2.markdown.contains("测试"), "meta charset body not decoded: {}", p2.markdown);

    let gz = fetch_webpage_with_client(&client, &format!("{}/gzip-body", srv.base_url), &cfg).await;
    assert!(gz.is_err(), "non-identity Content-Encoding must be rejected, got {gz:?}");
}

#[tokio::test]
async fn organize_webpage_falls_back_to_extracted_text_when_ai_fails_or_truncates() {
    let truncated_ai = spawn_http(|_m, _p| {
        let resp = json!({
            "model": "mock-model",
            "choices": [{
                "finish_reason": "length",
                "message": { "role": "assistant", "content": "{\"title\":\"Partial\",\"markdown\":\"cut off" }
            }]
        });
        (200, "application/json", vec![], resp.to_string())
    })
    .await;
    let failing_ai = spawn_http(|_m, _p| {
        (500, "application/json", vec![], r#"{"error":{"message":"upstream overloaded"}}"#.to_owned())
    })
    .await;

    let web_srv = spawn_http(|_m, _p| {
        (
            200,
            "text/html",
            vec![],
            "<html><head><title>Raw Guide</title></head><body><article><p>Tokio concurrency guide with semaphores and channels for reliable Rust services.</p></article></body></html>".to_owned(),
        )
    })
    .await;

    let fetch_cfg = WebFetchConfig::default();
    let http = build_web_http_client(&fetch_cfg).expect("http");
    let page = fetch_webpage_with_client(&http, &web_srv.base_url, &fetch_cfg)
        .await
        .expect("page");
    assert!(!page.truncated);

    let settings = AiSettings { enabled: true, local_only: true, ..AiSettings::default() };
    let ctx = AiTaskContext::from_settings(&settings, Some(Locale::ZhCn));
    let options = WebOrganizeOptions { use_ai: true, ..WebOrganizeOptions::default() };

    for (name, base, expect_truncated) in [
        ("length-truncated JSON", &truncated_ai.base_url, true),
        ("HTTP 500 provider error", &failing_ai.base_url, false),
    ] {
        let client = AiClient::new(
            AiProviderProfile {
                base_url: format!("{base}/v1"),
                ..AiProviderProfile::default_for_kind("mock", "Mock", AiProviderKind::OpenAiCompatible)
            },
            None,
            true,
        )
        .expect("ai client");
        let note = organize_webpage_with_context(
            Some(&client),
            &settings,
            &page,
            &[],
            &[],
            &options,
            &ctx,
        )
        .await
        .unwrap_or_else(|e| panic!("{name}: expected fallback note, got Err {e}"));
        assert!(!note.ai_used, "{name}: ai_used should be false on fallback");
        assert!(note.markdown.contains("semaphores and channels"), "{name}: body lost");
        assert_eq!(note.truncated, expect_truncated || page.truncated, "{name}: truncated flag");
    }
}

#[tokio::test]
async fn fetch_webpage_redirect_limit_matches_configured_max_hops() {
    let srv = spawn_http(|_m, path| match path {
        "/r0" => (302, "text/plain", vec![("Location", "/r1".to_owned())], String::new()),
        "/r1" => (302, "text/plain", vec![("Location", "/r2".to_owned())], String::new()),
        _ => (
            200,
            "text/html",
            vec![],
            "<html><body><article><p>Redirect target body</p></article></body></html>".to_owned(),
        ),
    })
    .await;
    let client_for = |max: usize| {
        build_web_http_client(&WebFetchConfig { max_redirects: max, ..WebFetchConfig::default() })
            .expect("client")
    };

    let cfg1 = WebFetchConfig { max_redirects: 1, ..WebFetchConfig::default() };
    let one_hop = fetch_webpage_with_client(&client_for(1), &format!("{}/r1", srv.base_url), &cfg1).await;
    assert!(one_hop.is_ok(), "max_redirects=1 should follow one hop: {one_hop:?}");
    assert!(one_hop.unwrap().final_url.ends_with("/r2"));

    let cfg2 = WebFetchConfig { max_redirects: 2, ..WebFetchConfig::default() };
    let two_hops = fetch_webpage_with_client(&client_for(2), &format!("{}/r0", srv.base_url), &cfg2).await;
    assert!(two_hops.is_ok(), "max_redirects=2 should follow two hops: {two_hops:?}");

    let too_far = fetch_webpage_with_client(&client_for(1), &format!("{}/r0", srv.base_url), &cfg1).await;
    assert!(too_far.is_err(), "2 hops must exceed max_redirects=1");
}
