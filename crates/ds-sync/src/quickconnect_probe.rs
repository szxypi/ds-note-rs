//! Concurrent `pingpong.cgi` racing and QuickConnect candidate URL helpers.

use crate::api::{SynoClient, read_body_capped};
use crate::tls::{TofuCertVerifier, build_tls_client_config};
use ds_types::ProtocolError;
use reqwest::Client;
use serde::Deserialize;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;

#[derive(Debug, Deserialize)]
pub(crate) struct QcServerBlock {
    #[serde(default, rename = "serverID")]
    pub(crate) server_id: String,
    #[serde(default)]
    pub(crate) interface: Vec<QcInterface>,
    pub(crate) external: Option<QcExternal>,
    #[serde(default)]
    pub(crate) fqdn: Option<String>,
    #[serde(default)]
    pub(crate) ddns: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct QcInterface {
    #[serde(default)]
    pub(crate) ip: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct QcExternal {
    #[serde(default)]
    pub(crate) ip: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct QcServiceBlock {
    #[serde(default)]
    pub(crate) port: u16,
    #[serde(default)]
    pub(crate) ext_port: u16,
}

#[derive(Debug, Deserialize)]
struct PingPongResp {
    #[serde(default)]
    ezid: String,
}

/// Concurrently probes all `candidates` with `/webman/pingpong.cgi`, returning the first
/// candidate whose `ezid` matches `expected_ezid`. A single timed-out or failing candidate
/// never cancels other probes still in flight.
pub async fn race_pingpong(
    client: &Client,
    candidates: &[String],
    expected_ezid: &str,
    per_host_timeout: Duration,
) -> Option<String> {
    if candidates.is_empty() {
        return None;
    }
    let mut set = JoinSet::new();
    for candidate in candidates {
        let c = client.clone();
        let host = candidate.trim_end_matches('/').to_owned();
        let ezid = expected_ezid.to_owned();
        set.spawn(async move {
            if verify_single_pingpong(&c, &host, &ezid, per_host_timeout).await {
                Some(host)
            } else {
                None
            }
        });
    }
    while let Some(res) = set.join_next().await {
        if let Ok(Some(winner)) = res {
            set.abort_all();
            return Some(winner);
        }
    }
    None
}

pub(crate) async fn verify_single_pingpong(
    client: &Client,
    base_url: &str,
    expected_ezid: &str,
    timeout: Duration,
) -> bool {
    let url = format!("{}/webman/pingpong.cgi", base_url.trim_end_matches('/'));
    let Ok(resp) = client.get(&url).timeout(timeout).send().await else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(bytes) = read_body_capped(resp, 64 * 1024, |e| ProtocolError::Transport(e.to_string())).await else {
        return false;
    };
    let Ok(body) = serde_json::from_slice::<PingPongResp>(&bytes) else {
        return false;
    };
    body.ezid.eq_ignore_ascii_case(expected_ezid)
}

#[allow(dead_code)]
pub(crate) fn collect_server_candidates(
    server: &QcServerBlock,
    service: Option<&QcServiceBlock>,
    https: bool,
) -> Vec<String> {
    collect_server_candidates_with_opts(server, service, https, false)
}

fn is_safe_candidate_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    if ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    if ip.is_loopback() && !allow_loopback {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => !v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) != 0xfe80,
    }
}

fn is_safe_candidate_host(raw: &str, allow_loopback: bool) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "NULL"
        || trimmed.len() > 253
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('@')
        || trimmed.contains('?')
        || trimmed.contains('#')
    {
        return false;
    }
    let unbracketed = trimmed.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return is_safe_candidate_ip(ip, allow_loopback);
    }
    if trimmed.contains(':') {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("localhost") && !allow_loopback {
        return false;
    }
    true
}

pub(crate) fn collect_server_candidates_with_opts(
    server: &QcServerBlock,
    service: Option<&QcServiceBlock>,
    https: bool,
    allow_loopback: bool,
) -> Vec<String> {
    let proto = if https { "https://" } else { "http://" };
    let default_port = if https { 5001 } else { 5000 };
    let port = service
        .map(|s| s.port)
        .filter(|&p| p != 0)
        .unwrap_or(default_port);
    let ext_port = service
        .map(|s| s.ext_port)
        .filter(|&p| p != 0)
        .unwrap_or(port);
    let mut list = Vec::new();
    for iface in &server.interface {
        if is_safe_candidate_host(&iface.ip, allow_loopback) {
            list.push(format!("{proto}{}:{port}", format_candidate_host(iface.ip.trim())));
        }
    }
    if let Some(ext) = &server.external
        && is_safe_candidate_host(&ext.ip, allow_loopback)
    {
        list.push(format!("{proto}{}:{ext_port}", format_candidate_host(ext.ip.trim())));
    }
    for host in [&server.fqdn, &server.ddns].into_iter().flatten() {
        if is_safe_candidate_host(host, allow_loopback) {
            list.push(format!("{proto}{}:{ext_port}", format_candidate_host(host.trim())));
        }
    }
    list
}

fn format_candidate_host(raw: &str) -> String {
    if raw.contains(':') && !raw.starts_with('[') {
        format!("[{raw}]")
    } else {
        raw.to_owned()
    }
}

pub(crate) fn normalize_authority(raw: &str) -> (String, bool) {
    if raw.starts_with('[') {
        if let Some(close) = raw.find(']') {
            let after = &raw[close + 1..];
            let has_port = after.starts_with(':') && after[1..].bytes().all(|b| b.is_ascii_digit());
            return (raw.to_owned(), has_port);
        }
        return (raw.to_owned(), false);
    }
    let colon_count = raw.bytes().filter(|&b| b == b':').count();
    if colon_count > 1 {
        return (format!("[{raw}]"), false);
    }
    if let Some((_, port_str)) = raw.split_once(':')
        && !port_str.is_empty()
        && port_str.bytes().all(|b| b.is_ascii_digit())
    {
        return (raw.to_owned(), true);
    }
    (raw.to_owned(), false)
}

/// Concurrently probes all direct host `candidates` via `SYNO.API.Info`, returning the
/// first reachable DSM base URL. Preserves [`ProtocolError::UntrustedCertificate`] when
/// all reachable HTTPS endpoints require TOFU pinning.
///
/// # Errors
/// Returns [`ProtocolError::UntrustedCertificate`] if an untrusted self-signed cert blocks
/// connection, or [`ProtocolError::QuickConnect`] / [`ProtocolError::Transport`] if none respond.
pub async fn probe_direct_candidates(
    candidates: &[String],
    verifier: Arc<TofuCertVerifier>,
) -> Result<String, ProtocolError> {
    if candidates.is_empty() {
        return Err(ProtocolError::QuickConnect(
            "no direct host candidates provided".to_owned(),
        ));
    }
    let tls_cfg = build_tls_client_config(verifier.clone());
    let shared_http = Client::builder()
        .use_preconfigured_tls(tls_cfg)
        .redirect(reqwest::redirect::Policy::none())
        .cookie_store(true)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| ProtocolError::Transport(e.to_string()))?;

    let mut set = JoinSet::new();
    for candidate in candidates {
        let base = candidate.trim().trim_end_matches('/').to_owned();
        let http = shared_http.clone();
        let v = verifier.clone();
        set.spawn(async move {
            let client = SynoClient::with_http_client(&base, http, v);
            client.query_api_info("SYNO.API.Info").await?;
            Ok::<String, ProtocolError>(base)
        });
    }

    let mut pin_mismatch: Option<ProtocolError> = None;
    let mut untrusted: Option<ProtocolError> = None;
    let mut last_err: Option<ProtocolError> = None;
    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok(winning)) => {
                set.abort_all();
                return Ok(winning);
            }
            Ok(Err(err @ ProtocolError::CertificatePinMismatch { .. })) => {
                if pin_mismatch.is_none() {
                    pin_mismatch = Some(err);
                }
            }
            Ok(Err(err @ ProtocolError::UntrustedCertificate { .. })) => {
                if untrusted.is_none() {
                    untrusted = Some(err);
                }
            }
            Ok(Err(err)) => last_err = Some(err),
            Err(join_err) => {
                last_err = Some(ProtocolError::Transport(join_err.to_string()));
            }
        }
    }
    Err(pin_mismatch.or(untrusted).or(last_err).unwrap_or_else(|| {
        ProtocolError::QuickConnect("all direct host candidates failed".to_owned())
    }))
}

/// Detects whether the client runs in the China QuickConnect region, matching
/// legacy `background.js:isCnRegion()`.
#[must_use]
pub fn detect_cn_region(locale_hint: Option<&str>) -> bool {
    let tz_env = std::env::var("TZ").unwrap_or_default();
    if matches!(
        tz_env.as_str(),
        "Asia/Shanghai" | "Asia/Urumqi" | "Asia/Chongqing" | "Asia/Harbin"
    ) {
        return true;
    }
    let norm_locale = locale_hint
        .map(|l| l.trim().replace('-', "_").to_ascii_lowercase())
        .or_else(|| {
            ["LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .find_map(|k| std::env::var(k).ok())
                .map(|v| v.split('.').next().unwrap_or("").replace('-', "_").to_ascii_lowercase())
        })
        .unwrap_or_default();
    if norm_locale == "zh_cn" {
        return true;
    }
    if norm_locale.is_empty()
        && let Ok(sys_tz) = std::fs::read_to_string("/etc/timezone")
    {
        let tz = sys_tz.trim();
        return matches!(
            tz,
            "Asia/Shanghai" | "Asia/Urumqi" | "Asia/Chongqing" | "Asia/Harbin"
        );
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quickconnect::get_quickconnect_id;
    use ds_core::md5::md5_hex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn trailing_slash_does_not_truncate_quickconnect_id() {
        assert_eq!(
            get_quickconnect_id("https://quickconnect.to/my_nas/"),
            Some("my_nas".to_owned())
        );
        assert_eq!(
            get_quickconnect_id("quickconnect.cn/office1/"),
            Some("office1".to_owned())
        );
        assert_eq!(
            get_quickconnect_id("alpha.tw2.quickconnect.to"),
            Some("alpha".to_owned())
        );
    }

    #[tokio::test]
    async fn slow_candidate_timeout_does_not_abort_healthy_candidate() {
        let listener_slow = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_addr = listener_slow.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener_slow.accept().await {
                tokio::time::sleep(Duration::from_millis(600)).await;
                let _ = sock.shutdown().await;
            }
        });

        let expected_ezid = md5_hex(b"server_123");
        let ezid_copy = expected_ezid.clone();
        let listener_fast = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fast_addr = listener_fast.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener_fast.accept().await {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                tokio::time::sleep(Duration::from_millis(120)).await;
                let body = format!(r#"{{"ezid":"{ezid_copy}"}}"#);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let client = Client::new();
        let candidates = vec![
            format!("http://{slow_addr}"),
            format!("http://{fast_addr}"),
        ];
        let winner = race_pingpong(
            &client,
            &candidates,
            &expected_ezid,
            Duration::from_millis(250),
        )
        .await;
        assert_eq!(winner, Some(format!("http://{fast_addr}")));
    }

    #[test]
    fn collect_server_candidates_uses_explicit_ports() {
        let server = QcServerBlock {
            server_id: "s1".into(),
            interface: vec![QcInterface {
                ip: "192.168.1.10".into(),
            }],
            external: Some(QcExternal {
                ip: "203.0.113.5".into(),
            }),
            fqdn: Some("nas.example.com".into()),
            ddns: None,
        };
        let service = QcServiceBlock {
            port: 5443,
            ext_port: 8443,
        };
        let candidates = collect_server_candidates(&server, Some(&service), true);
        assert_eq!(
            candidates,
            vec![
                "https://192.168.1.10:5443",
                "https://203.0.113.5:8443",
                "https://nas.example.com:8443",
            ]
        );
    }

    #[test]
    fn sy4_collect_server_candidates_guards_zero_ports_and_brackets_ipv6_external() {
        let server = QcServerBlock {
            server_id: "s1".into(),
            interface: vec![QcInterface {
                ip: "192.168.1.10".into(),
            }],
            external: Some(QcExternal {
                ip: "2001:db8::9".into(),
            }),
            fqdn: None,
            ddns: None,
        };
        let service = QcServiceBlock {
            port: 0,
            ext_port: 0,
        };
        let candidates = collect_server_candidates(&server, Some(&service), true);
        assert_eq!(
            candidates,
            vec![
                "https://192.168.1.10:5001",
                "https://[2001:db8::9]:5001",
            ]
        );
    }
}
