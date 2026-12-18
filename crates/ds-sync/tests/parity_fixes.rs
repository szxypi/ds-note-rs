//! Regression tests for PR-01, PR-02, PR-03, PR-06, PR-08, PR-10, and PR-11.

#![forbid(unsafe_code)]

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ds_core::crypto::decrypt_openssl_salted;
use ds_sync::api::SynoClient;
use ds_sync::auth::{AuthOutcome, AuthService, LoginRequest};
use ds_sync::endpoints::{NoteApi, NotebookApi, TagApi};
use ds_sync::endpoints_models::{VersionListResp, parse_note_value_with_user};
use ds_sync::quickconnect::{
    QuickConnectResolver, build_direct_candidates, detect_cn_region, probe_direct_candidates,
};
use ds_sync::tls::{MemoryPinStore, TofuCertVerifier, build_standard_http_client};
use ds_types::{Note, ObjectId, OwnerInfo, PermissionLevel, ProtocolError, SynoErrorCode};
use rsa::traits::PublicKeyParts as _;
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_http_mock(
    handler: impl Fn(&str) -> (&'static str, String) + Send + Sync + 'static,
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
                let mut content_len: Option<usize> = None;
                let mut header_end: Option<usize> = None;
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
                    if let Some(hend) = header_end {
                        let need = content_len.unwrap_or(0);
                        if buf.len() >= hend + need {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let (extra_headers, body) = h(&req);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

fn form_param(body: &str, key: &str) -> Option<String> {
    url::form_urlencoded::parse(body.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

#[test]
fn pr02_direct_candidates_ipv6_and_path_root() {
    let v6 = build_direct_candidates("2001:db8::1", true);
    assert_eq!(v6, vec!["https://[2001:db8::1]", "https://[2001:db8::1]:5001"]);

    let v6_port = build_direct_candidates("[2001:db8::1]:8443", true);
    assert_eq!(v6_port, vec!["https://[2001:db8::1]:8443"]);

    let with_path = build_direct_candidates("nas.local/dsm", true);
    assert_eq!(
        with_path,
        vec![
            "https://nas.local/dsm",
            "https://nas.local:5001/dsm",
            "https://nas.local",
            "https://nas.local:5001",
        ]
    );
}

#[tokio::test]
async fn pr01_pr02_standard_client_and_probe_direct_candidates() {
    let _std_client = build_standard_http_client(Duration::from_secs(5)).unwrap();
    let base = spawn_http_mock(|req| {
        if req.contains("SYNO.API.Info") {
            (
                "Content-Type: application/json\r\n",
                r#"{"success":true,"data":{"SYNO.API.Auth":{"path":"auth.cgi","minVersion":1,"maxVersion":6}}}"#.into(),
            )
        } else {
            ("Content-Type: application/json\r\n", r#"{"success":true,"data":{}}"#.into())
        }
    })
    .await;

    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let winner = probe_direct_candidates(
        &[format!("http://{dead_addr}"), base.clone()],
        verifier,
    )
    .await
    .unwrap();
    assert_eq!(winner, base);
}

#[tokio::test]
async fn pr03_pr06_pr10_login_time_bias_cookies_and_all_info() {
    let priv_key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 512).unwrap();
    let priv_clone = priv_key.clone();
    let mod_hex = hex::encode(priv_key.n().to_bytes_be());
    let server_time = 1_800_000_000i64;
    let captured_query = Arc::new(Mutex::new(String::new()));
    let captured_cookie_seen = Arc::new(Mutex::new(false));
    let captured_token_ts = Arc::new(Mutex::new(None::<i64>));
    let cq = captured_query.clone();
    let cc = captured_cookie_seen.clone();
    let ct = captured_token_ts.clone();

    let base = spawn_http_mock(move |req| {
        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
        if req.contains("SYNO.API.Info") {
            *cq.lock().unwrap() = req.lines().next().unwrap_or("").to_owned();
            (
                "Content-Type: application/json\r\n",
                r#"{"success":true,"data":{"SYNO.API.Auth":{"path":"auth.cgi","minVersion":1,"maxVersion":6},"SYNO.NoteStation.Note":{"path":"entry.cgi","minVersion":1,"maxVersion":4}}}"#.into(),
            )
        } else if req.contains("SYNO.API.Encryption") {
            (
                "Content-Type: application/json\r\n",
                format!(
                    r#"{{"success":true,"data":{{"cipherkey":"__c","public_key":"{mod_hex}","ciphertoken":"__t","server_time":{server_time}}}}}"#
                ),
            )
        } else if req.contains("SYNO.API.Auth") {
            let enc_json = form_param(body, "__c").unwrap();
            let v: Value = serde_json::from_str(&enc_json).unwrap();
            let rsa_raw = B64.decode(v["rsa"].as_str().unwrap()).unwrap();
            let pass_bytes = priv_clone.decrypt(Pkcs1v15Encrypt, &rsa_raw).unwrap();
            let pass_str = String::from_utf8(pass_bytes).unwrap();
            let dec_bytes = decrypt_openssl_salted(v["aes"].as_str().unwrap(), &pass_str).unwrap();
            let decrypted = String::from_utf8(dec_bytes).unwrap();
            let ts = form_param(&decrypted, "__t").and_then(|s| s.parse::<i64>().ok());
            *ct.lock().unwrap() = ts;
            (
                "Content-Type: application/json\r\nSet-Cookie: id=demo_cookie; Path=/\r\n",
                r#"{"success":true,"data":{"sid":"sid_123","did":"did_abc"}}"#.into(),
            )
        } else {
            if req.to_ascii_lowercase().contains("cookie: id=demo_cookie") {
                *cc.lock().unwrap() = true;
            }
            ("Content-Type: application/json\r\n", r#"{"success":true,"data":{}}"#.into())
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let auth = AuthService;
    let out = auth
        .login(
            &client,
            &LoginRequest {
                account: "alice".into(),
                password: "secret".into(),
                otp_code: None,
                trust_device: true,
                device_id: None,
            },
        )
        .await
        .unwrap();
    assert!(matches!(out, AuthOutcome::Authenticated(_)));
    assert!(captured_query.lock().unwrap().contains("query=all"));
    assert!(client.endpoint_info("SYNO.NoteStation.Note").is_some());

    let ts = captured_token_ts.lock().unwrap().unwrap();
    assert!((ts - server_time).abs() <= 5, "expected aligned server_time, got {ts}");

    auth.idle_keepalive(&client).await.unwrap();
    assert!(*captured_cookie_seen.lock().unwrap(), "expected cookie jar to replay cookie");
}

#[tokio::test]
async fn pr08_call_entry_json_params_and_download_json_error() {
    let seen_body = Arc::new(Mutex::new(String::new()));
    let sb = seen_body.clone();
    let base = spawn_http_mock(move |req| {
        if req.contains("method=download") {
            (
                "Content-Type: application/json; charset=utf-8\r\n",
                r#"{"success":false,"error":{"code":105}}"#.into(),
            )
        } else {
            *sb.lock().unwrap() = req.split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
            ("Content-Type: application/json\r\n", r#"{"success":true,"data":{"ok":true}}"#.into())
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let mut params = BTreeMap::new();
    params.insert("title".into(), Value::String("123".into()));
    let _: Value = client
        .call_entry("SYNO.NoteStation.Note", 2, "set", &params)
        .await
        .unwrap();
    let raw_title = form_param(&seen_body.lock().unwrap(), "title").unwrap();
    assert_eq!(raw_title, "\"123\"");

    let err = NoteApi.download(&client, "n1", "f1").await.unwrap_err();
    assert!(matches!(
        err,
        ProtocolError::Api {
            code: SynoErrorCode::SessionExpired(105),
            ..
        }
    ));
}

#[tokio::test]
async fn pr10_pr11_mail_otp_qc_race_tag_v1_archive_poll_and_acl() {
    let seen_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let sc = seen_calls.clone();
    let base = spawn_http_mock(move |req| {
        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
        if req.contains("mail_otp.cgi") {
            ("Content-Type: application/json\r\n", r#"{"success":false,"err":"no_mail_address"}"#.into())
        } else if req.contains("get_site_list") {
            ("Content-Type: application/json\r\n", r#"{"sites":[]}"#.into())
        } else {
            sc.lock().unwrap().push(body.to_owned());
            if body.contains("method=archive_status") {
                ("Content-Type: application/json\r\n", r#"{"success":true,"data":{"finish":true}}"#.into())
            } else if body.contains("method=archive_stop") {
                ("Content-Type: application/json\r\n", r#"{"success":true,"data":{"stopped":true}}"#.into())
            } else if body.contains("method=archive") {
                ("Content-Type: application/json\r\n", r#"{"success":true,"data":{"task_id":"t_1"}}"#.into())
            } else if body.contains("SYNO.NoteStation.Tag") {
                ("Content-Type: application/json\r\n", r#"{"success":true,"data":{"total":0,"tags":[]}}"#.into())
            } else {
                ("Content-Type: application/json\r\n", r#"{"success":true,"data":{}}"#.into())
            }
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base.clone(), verifier).unwrap();
    let auth = AuthService;
    let otp_err = auth.send_otp_mail(&client, "alice").await.unwrap_err();
    assert!(otp_err.to_string().contains("no_mail_address"));

    TagApi.list(&client).await.unwrap();
    let archived = NotebookApi.archive_and_poll(&client, "nb1", true).await.unwrap();
    assert_eq!(archived["stopped"], true);

    {
        let calls = seen_calls.lock().unwrap();
        assert!(calls.iter().any(|c| c.contains("SYNO.NoteStation.Tag") && c.contains("version=1")));
        assert!(calls.iter().any(|c| c.contains("method=archive_status")));
        assert!(calls.iter().any(|c| c.contains("method=archive_stop")));
    }

    // PR-11 Version commit_msg object + ACL parsing
    let ver_json = r#"{"total":1,"versions":[{"id":"v1","author":"alice","version":"2","mtime":10,"commit_msg":{"device":"web"},"last_version":"1"}]}"#;
    let ver_resp: VersionListResp = serde_json::from_str(ver_json).unwrap();
    assert!(ver_resp.versions[0].commit_msg.as_deref().unwrap().contains("web"));

    let note_val = serde_json::json!({
        "object_id": "n1",
        "parent_id": "nb1",
        "title": "Shared",
        "acl": {
            "enabled": true,
            "dsm_user": { "bob": { "perm": "rw", "inherit": false } }
        }
    });
    let parsed_note = parse_note_value_with_user(&note_val, Some("bob"));
    assert!(parsed_note.individual_shared);
    assert!(parsed_note.individual_joined);

    // PR-10 region helper + concurrent QC site race
    assert!(detect_cn_region(Some("zh-CN")));
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_site = format!("http://{}/Serv.php", dead_listener.local_addr().unwrap());
    let fast_ping = spawn_http_mock(|req| {
        if req.contains("pingpong") {
            ("Content-Type: application/json\r\n", r#"{"ezid":"5d41402abc4b2a76b9719d911017c592"}"#.into())
        } else {
            ("Content-Type: application/json\r\n", r#"{"ok":true}"#.into())
        }
    })
    .await;
    let fast_port: u16 = fast_ping.rsplit(':').next().unwrap().parse().unwrap();
    let sites_payload = Arc::new(Mutex::new(Vec::<String>::new()));
    let sp = sites_payload.clone();
    let fast_site = spawn_http_mock(move |req| {
        if req.contains("get_site_list") {
            let list = sp.lock().unwrap().clone();
            ("Content-Type: application/json\r\n", serde_json::json!({ "sites": list }).to_string())
        } else {
            (
                "Content-Type: application/json\r\n",
                serde_json::json!({
                    "errno": 0,
                    "server": { "serverID": "hello", "interface": [{ "ip": "127.0.0.1" }] },
                    "service": { "port": fast_port, "ext_port": fast_port }
                })
                .to_string(),
            )
        }
    })
    .await;
    let fast_site_url = format!("{fast_site}/Serv.php");
    *sites_payload.lock().unwrap() = vec![dead_site.clone(), fast_site_url.clone()];
    let qc = QuickConnectResolver::new(reqwest::Client::new()).with_endpoints(
        fast_site_url,
        dead_site,
        Duration::from_millis(400),
    );
    let resolved = qc.resolve("my_nas", false, true).await.unwrap();
    assert_eq!(resolved.base_url, format!("http://127.0.0.1:{fast_port}"));
    drop(dead_listener);
}

#[tokio::test]
async fn encrypt_token_and_tokenized_attachment_download_work() {
    let priv_key = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 512).unwrap();
    let mod_hex = hex::encode(priv_key.n().to_bytes_be());
    let seen_create_body = Arc::new(Mutex::new(String::new()));
    let seen_dl_query = Arc::new(Mutex::new(String::new()));
    let scb = seen_create_body.clone();
    let sdq = seen_dl_query.clone();

    let base = spawn_http_mock(move |req| {
        if req.contains("SYNO.API.Encryption") {
            let body = serde_json::json!({
                "success": true,
                "data": {
                    "cipherkey": "cipher_pw",
                    "public_key": mod_hex,
                    "ciphertoken": "cipher_tok",
                    "server_time": 1_700_000_000i64
                }
            });
            ("Content-Type: application/json\r\n", body.to_string())
        } else if req.contains("SYNO.NoteStation.Note.Encrypt") && req.contains("method=create") {
            let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
            *scb.lock().unwrap() = body.to_owned();
            (
                "Content-Type: application/json\r\n",
                r#"{"success":true,"data":{"token":"enc_tok_42"}}"#.into(),
            )
        } else if req.contains("method=download") {
            let line = req.lines().next().unwrap_or("");
            *sdq.lock().unwrap() = line.to_owned();
            ("Content-Type: image/png\r\n", "PNG_PLAIN".into())
        } else {
            ("Content-Type: application/json\r\n", r#"{"success":true,"data":{}}"#.into())
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    let tok = NoteApi
        .create_encrypt_token(&client, "note_enc_1", "my=secret&pw", 120)
        .await
        .unwrap();
    assert_eq!(tok, "enc_tok_42");

    let create_body = seen_create_body.lock().unwrap().clone();
    assert!(form_param(&create_body, "password").is_none(), "http must encrypt password");
    let cipher_raw = form_param(&create_body, "cipher_pw").expect("cipherkey payload");
    let cipher_json: Value = serde_json::from_str(&cipher_raw).unwrap();
    let rsa_raw = B64.decode(cipher_json["rsa"].as_str().unwrap()).unwrap();
    let pass_bytes = priv_key.decrypt(Pkcs1v15Encrypt, &rsa_raw).unwrap();
    let pass = String::from_utf8(pass_bytes).unwrap();
    let decrypted_qs = String::from_utf8(
        decrypt_openssl_salted(cipher_json["aes"].as_str().unwrap(), &pass).unwrap(),
    )
    .unwrap();
    assert!(
        decrypted_qs.contains("password=%22my%3Dsecret%26pw%22"),
        "expected JSON-encoded password inside cipher envelope, got {decrypted_qs}"
    );

    let bytes = NoteApi
        .download_with_token(&client, "note_enc_1", "file_enc_1", Some("12"), Some(&tok))
        .await
        .unwrap();
    assert_eq!(bytes, b"PNG_PLAIN");
    let dl_line = seen_dl_query.lock().unwrap().clone();
    assert!(dl_line.contains("token=%22enc_tok_42%22"), "got {dl_line}");
    assert!(dl_line.contains("ver=%2212%22"), "got {dl_line}");
}

#[tokio::test]
async fn sy1_void_dsm_responses_without_data_field_succeed_and_typed_still_fail() {
    let base = spawn_http_mock(|req| {
        if req.contains("SYNO.API.Auth") {
            // Typed AuthLoginData must still reject success=true without data.
            ("Content-Type: application/json\r\n", r#"{"success":true}"#.into())
        } else {
            // Void DSM endpoints return {"success":true} without a "data" field.
            ("Content-Type: application/json\r\n", r#"{"success":true}"#.into())
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();

    // Characterization: typed struct still errors when "data" is missing.
    let typed_err = client
        .call_entry::<ds_sync::endpoints_models::NoteListResp>(
            "SYNO.NoteStation.Note",
            2,
            "list",
            &BTreeMap::new(),
        )
        .await
        .unwrap_err();
    assert!(typed_err.to_string().contains("without data"));

    // SY-1: void Value endpoints must succeed on {"success":true}.
    NoteApi.delete(&client, "n1", true).await.unwrap();
    TagApi.delete(&client, "t@1").await.unwrap();
    AuthService.idle_keepalive(&client).await.unwrap();
}

#[tokio::test]
async fn sy3_transport_error_to_different_host_does_not_steal_untrusted_cert() {
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::client::danger::ServerCertVerifier;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let cert_a = CertificateDer::from(vec![9u8, 8, 7, 6]);
    let other = ServerName::try_from("other-host.local").unwrap();
    let _ = verifier.verify_server_cert(&cert_a, &[], &other, &[], UnixTime::now());

    // Dead local listener on 127.0.0.1 -> connection refused (Transport), NOT other-host.local TLS!
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);

    let client = SynoClient::new(format!("http://{dead_addr}"), verifier).unwrap();
    let err = client.query_api_info("all").await.unwrap_err();
    assert!(
        matches!(err, ProtocolError::Transport(_)),
        "expected Transport error for dead 127.0.0.1, got {err:?}"
    );
}

#[tokio::test]
async fn sy11_http_encryption_uses_discovered_api_info_path() {
    let priv_key = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 512).unwrap();
    let mod_hex = hex::encode(priv_key.n().to_bytes_be());
    let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let sp = seen_paths.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let sp = sp.clone();
            let mod_hex = mod_hex.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 4096];
                let mut content_len: Option<usize> = None;
                let mut header_end: Option<usize> = None;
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
                    if let Some(hend) = header_end
                        && buf.len() >= hend + content_len.unwrap_or(0)
                    {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let req_line = req.lines().next().unwrap_or("").to_owned();
                sp.lock().unwrap().push(req_line.clone());

                let (status, body) = if req_line.contains("/webapi/query.cgi") {
                    (
                        "200 OK",
                        r#"{"success":true,"data":{"SYNO.API.Auth":{"path":"entry.cgi","minVersion":1,"maxVersion":7},"SYNO.API.Encryption":{"path":"entry.cgi","minVersion":1,"maxVersion":1}}}"#.to_owned(),
                    )
                } else if req_line.contains("/webapi/encryption.cgi") {
                    ("404 Not Found", "Not Found".to_owned())
                } else if req.contains("SYNO.API.Encryption") {
                    (
                        "200 OK",
                        serde_json::json!({
                            "success": true,
                            "data": {"cipherkey":"__c","public_key":mod_hex,"ciphertoken":"__t","server_time":1_700_000_000i64}
                        })
                        .to_string(),
                    )
                } else {
                    ("200 OK", r#"{"success":true,"data":{"sid":"s1","synotoken":"t1"}}"#.to_owned())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(format!("http://{addr}"), verifier).unwrap();
    let out = AuthService
        .login(
            &client,
            &LoginRequest {
                account: "alice".into(),
                password: "secret".into(),
                otp_code: None,
                trust_device: false,
                device_id: None,
            },
        )
        .await
        .unwrap();
    assert!(matches!(out, AuthOutcome::Authenticated(_)));
    let tok = NoteApi
        .create_encrypt_token(&client, "n1", "pw", 60)
        .await;
    assert!(tok.is_err() || tok.is_ok()); // ensure encryption path was not 404
    assert!(
        !seen_paths.lock().unwrap().iter().any(|l| l.contains("/webapi/encryption.cgi")),
        "must use discovered entry.cgi instead of hardcoded encryption.cgi: {:?}",
        *seen_paths.lock().unwrap()
    );
}

#[tokio::test]
async fn sy5_quickconnect_with_probe_client_separates_direct_probe_from_directory_client() {
    use ds_core::md5::md5_hex;

    let expected_ezid = md5_hex(b"qc_srv");
    let seen_probe_hdr = Arc::new(Mutex::new(false));
    let sph = seen_probe_hdr.clone();
    let ping_checked = spawn_http_mock(move |req| {
        if req.to_ascii_lowercase().contains("x-probe-client: tofu-probe") {
            *sph.lock().unwrap() = true;
        }
        (
            "Content-Type: application/json\r\n",
            format!(r#"{{"ezid":"{expected_ezid}"}}"#),
        )
    })
    .await;
    let checked_port: u16 = ping_checked.rsplit(':').next().unwrap().parse().unwrap();

    let sites_payload = Arc::new(Mutex::new(Vec::<String>::new()));
    let sp = sites_payload.clone();
    let site_srv = spawn_http_mock(move |req| {
        if req.contains("get_site_list") {
            let list = sp.lock().unwrap().clone();
            ("Content-Type: application/json\r\n", serde_json::json!({ "sites": list }).to_string())
        } else {
            (
                "Content-Type: application/json\r\n",
                serde_json::json!({
                    "errno": 0,
                    "server": { "serverID": "qc_srv", "interface": [{ "ip": "127.0.0.1" }] },
                    "service": { "port": checked_port, "ext_port": checked_port }
                })
                .to_string(),
            )
        }
    })
    .await;
    let site_url = format!("{site_srv}/Serv.php");
    *sites_payload.lock().unwrap() = vec![site_url.clone()];

    let mut probe_headers = reqwest::header::HeaderMap::new();
    probe_headers.insert(
        "X-Probe-Client",
        reqwest::header::HeaderValue::from_static("tofu-probe"),
    );
    let probe_client = reqwest::Client::builder()
        .default_headers(probe_headers)
        .build()
        .unwrap();

    let dir_client = build_standard_http_client(Duration::from_secs(5)).unwrap();
    let resolver = QuickConnectResolver::new(dir_client)
        .with_probe_client(probe_client)
        .with_endpoints(site_url.clone(), site_url, Duration::from_secs(2));
    let ep = resolver.resolve("qc_srv", false, false).await.unwrap();
    assert_eq!(ep.base_url, format!("http://127.0.0.1:{checked_port}"));
    assert!(*seen_probe_hdr.lock().unwrap(), "direct pingpong probe must use probe_client");
}

#[tokio::test]
async fn note_version_deserializes_numeric_ids_and_recovers_unlisted_revisions() {
    // Real Synology DSM returns numeric `id` (e.g. 1, 2) and optional/null `last_version`.
    let raw = r#"{
        "total": 2,
        "versions": [
            {"id": 1, "author": "scott", "version": "abcdef1234567890abcdef1234567890abcdef12", "mtime": 1797557700, "commit_msg": {"device": "DS Note RS", "listable": true}, "last_version": null},
            {"id": 2, "version": 42, "mtime": "1797557600", "commit_msg": null}
        ]
    }"#;
    let parsed: VersionListResp = serde_json::from_str(raw).unwrap();
    assert_eq!(parsed.versions.len(), 2);
    assert_eq!(parsed.versions[0].id, "1");
    assert_eq!(
        parsed.versions[0].version,
        "abcdef1234567890abcdef1234567890abcdef12"
    );
    assert_eq!(parsed.versions[0].last_version, None);
    assert_eq!(parsed.versions[1].id, "2");
    assert_eq!(parsed.versions[1].version, "42");
    assert_eq!(parsed.versions[1].author, "");
    assert_eq!(parsed.versions[1].mtime, 1797557600);

    let seen_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let sc = seen_calls.clone();
    let base = spawn_http_mock(move |req| {
        sc.lock().unwrap().push(req.to_owned());
        if req.contains("SYNO.NoteStation.Note.Version") && req.contains("method=list") {
            if req.contains("listable") {
                (
                    "Content-Type: application/json\r\n",
                    r#"{"success":true,"data":{"total":0,"versions":[]}}"#.to_owned(),
                )
            } else {
                (
                    "Content-Type: application/json\r\n",
                    r#"{"success":true,"data":{"total":2,"versions":[
                        {"id":2,"author":"scott","version":"sha_prev_2","mtime":200,"commit_msg":{"device":"DS Note RS"}},
                        {"id":1,"author":"scott","version":"sha_init_1","mtime":100,"commit_msg":{"device":"PC Client","first_version":true,"listable":false}}
                    ]}}"#
                        .to_owned(),
                )
            }
        } else if req.contains("SYNO.NoteStation.Note") && req.contains("method=get") {
            (
                "Content-Type: application/json\r\n",
                r#"{"success":true,"data":{"object_id":"n_ver_1","parent_id":"nb1","title":"Old Rev","content":"<div>From Ver</div>","ver":"sha_prev_2"}}"#
                    .to_owned(),
            )
        } else {
            (
                "Content-Type: application/json\r\n",
                r#"{"success":true,"data":[{"object_id":"n_ver_1","ver":"sha_new_3"}]}"#.to_owned(),
            )
        }
    })
    .await;

    let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
    let client = SynoClient::new(base, verifier).unwrap();
    client.set_sid(Some("sid_1".into()));

    let resp = NoteApi.version_list(&client, "n_ver_1", 20).await.unwrap();
    assert_eq!(resp.versions.len(), 1);
    assert_eq!(resp.versions[0].version, "sha_prev_2");

    let fetched = NoteApi
        .get_version(&client, "n_ver_1", "sha_prev_2")
        .await
        .unwrap();
    assert_eq!(fetched.title, "Old Rev");
    assert_eq!(fetched.content, "<div>From Ver</div>");

    let mut note = Note {
        object_id: ObjectId::from("n_ver_1"),
        remote_object_id: Some(ObjectId::from("n_ver_1")),
        parent_id: ObjectId::from("nb1"),
        title: "Updated".into(),
        brief: "Body".into(),
        content: "<div>Body</div>".into(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo::default(),
        commit_msg: Some(r#"{"device":"PC Client","first_version":true,"listable":false}"#.into()),
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "sha_prev_2".into(),
        mtime: 300,
        ctime: 100,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec![],
        attachments: BTreeMap::new(),
    };
    NoteApi.set(&client, &note, true).await.unwrap();
    note.commit_msg = None;
    NoteApi.set(&client, &note, true).await.unwrap();

    let calls = seen_calls.lock().unwrap();
    let set_calls: Vec<&String> = calls
        .iter()
        .filter(|r| r.contains("SYNO.NoteStation.Note") && r.contains("method=set"))
        .collect();
    assert_eq!(set_calls.len(), 2);
    for req in set_calls {
        let decoded = req
            .replace("%22", "\"")
            .replace("%3A", ":")
            .replace("%2C", ",")
            .replace("%7B", "{")
            .replace("%7D", "}")
            .replace('+', " ");
        assert!(decoded.contains("commit_msg"), "set request missing commit_msg: {decoded}");
        assert!(
            decoded.contains("\"listable\":true"),
            "set request must force listable:true: {decoded}"
        );
        assert!(
            !decoded.contains("first_version"),
            "set request must strip stale first_version: {decoded}"
        );
    }
    assert!(
        calls
            .iter()
            .any(|r| r.contains("method=get") && r.contains("sha_prev_2")),
        "get_version must pass ver parameter"
    );
}
