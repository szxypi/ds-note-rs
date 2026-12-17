//! QuickConnect ID parsing, `Serv.php` server info resolution, concurrent
//! `pingpong.cgi` endpoint racing, and relay tunnel fallback.
//!
//! Fixes two legacy bugs in `js/application.js` and `js/background.js`:
//! 1. Off-by-one trailing slash truncation in `getQuickConnectId` (e.g.
//!    `https://quickconnect.to/myid/` now resolves `"myid"`, not `"myi"`).
//! 2. Premature timeout abort in `verifyConnection` (one timed-out candidate
//!    no longer cancels healthy LAN/WAN probes still in flight).

use crate::api::read_body_capped;
use crate::quickconnect_probe::{
    QcServerBlock, QcServiceBlock, collect_server_candidates_with_opts, normalize_authority,
    verify_single_pingpong,
};
use ds_core::md5::md5_hex;
use ds_types::ProtocolError;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::task::JoinSet;
use url::Url;

pub use crate::quickconnect_probe::{detect_cn_region, probe_direct_candidates, race_pingpong};

/// Classified host entry from login input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostInput {
    /// Direct URL or hostname/IP (e.g. `https://192.168.1.10:5001` or `nas.local`).
    DirectHost(String),
    /// Synology QuickConnect ID (e.g. `my_nas`).
    QuickConnectId(String),
}

/// Verified DSM endpoint returned by [`QuickConnectResolver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEndpoint {
    /// Verified base URL (e.g. `https://192.168.1.10:5001` or `https://id.tw2.quickconnect.to/direct`).
    pub base_url: String,
    /// True if resolved via QuickConnect relay tunnel fallback.
    pub via_tunnel: bool,
    /// Expected `MD5(serverID)` matched on `pingpong.cgi`.
    pub expected_ezid: Option<String>,
}

/// Extracts a QuickConnect ID from user input if it matches Synology QuickConnect patterns,
/// fixing the legacy trailing-slash off-by-one truncation bug.
///
/// # Examples
///
/// ```
/// use ds_sync::quickconnect::get_quickconnect_id;
///
/// assert_eq!(get_quickconnect_id("my_nas"), Some("my_nas".into()));
/// assert_eq!(get_quickconnect_id("https://quickconnect.to/my_nas/"), Some("my_nas".into()));
/// assert_eq!(get_quickconnect_id("my_nas.tw2.quickconnect.cn"), Some("my_nas".into()));
/// assert_eq!(get_quickconnect_id("192.168.1.10:5001"), None);
/// ```
#[must_use]
pub fn get_quickconnect_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_valid_qc_token(trimmed) {
        return Some(trimmed.to_owned());
    }

    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();

    if host == "quickconnect.to" || host == "quickconnect.cn" {
        let first_seg = parsed
            .path_segments()?
            .find(|s| !s.is_empty())?;
        if is_valid_qc_token(first_seg) {
            return Some(first_seg.to_owned());
        }
        return None;
    }

    for suffix in [".quickconnect.to", ".quickconnect.cn"] {
        if let Some(prefix) = host.strip_suffix(suffix) {
            let parts: Vec<&str> = prefix.split('.').collect();
            match parts.as_slice() {
                [id] | [id, _] if is_valid_qc_token(id) => return Some((*id).to_owned()),
                _ => return None,
            }
        }
    }
    None
}

/// Parses user server input into either [`HostInput::QuickConnectId`] or [`HostInput::DirectHost`].
#[must_use]
pub fn parse_host_input(raw: &str) -> HostInput {
    match get_quickconnect_id(raw) {
        Some(id) => HostInput::QuickConnectId(id),
        None => HostInput::DirectHost(raw.trim().trim_end_matches('/').to_owned()),
    }
}

/// Builds direct candidate base URLs mirroring `LoginDialog.getCandidateHost`.
///
/// Properly brackets bare IPv6 literals and includes the bare root host candidate
/// when a `/path` suffix is present.
#[must_use]
pub fn build_direct_candidates(raw_host: &str, https: bool) -> Vec<String> {
    let trimmed = raw_host.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let proto = if https { "https://" } else { "http://" };
    let default_port = if https { 5001 } else { 5000 };

    let (authority_raw, path_opt) = match stripped.split_once('/') {
        Some((auth, path)) if !path.is_empty() => (auth, Some(path)),
        Some((auth, _)) => (auth, None),
        None => (stripped, None),
    };

    let (authority, has_port) = normalize_authority(authority_raw);
    let mut out = Vec::new();
    let mut push_unique = |url: String| {
        if !out.contains(&url) {
            out.push(url);
        }
    };

    if let Some(path) = path_opt {
        push_unique(format!("{proto}{authority}/{path}"));
        if !has_port {
            push_unique(format!("{proto}{authority}:{default_port}/{path}"));
        }
        push_unique(format!("{proto}{authority}"));
        if !has_port {
            push_unique(format!("{proto}{authority}:{default_port}"));
        }
    } else {
        push_unique(format!("{proto}{authority}"));
        if !has_port {
            push_unique(format!("{proto}{authority}:{default_port}"));
        }
    }
    out
}

#[derive(Debug, Serialize)]
struct SiteListReq {
    version: u32,
    command: &'static str,
}

#[derive(Debug, Deserialize)]
struct SiteListResp {
    #[serde(default)]
    sites: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ServerInfoReq {
    version: u32,
    command: &'static str,
    id: String,
    #[serde(rename = "serverID")]
    server_id: String,
}

#[derive(Debug, Deserialize)]
struct ServerInfoResp {
    #[serde(default)]
    errno: i32,
    server: Option<QcServerBlock>,
    service: Option<QcServiceBlock>,
    env: Option<QcEnvBlock>,
}

#[derive(Debug, Deserialize)]
struct QcEnvBlock {
    #[serde(default)]
    relay_region: String,
}

/// Concurrent QuickConnect and direct-host probe resolver.
#[derive(Debug, Clone)]
pub struct QuickConnectResolver {
    client: Client,
    probe_client: Client,
    global_cn_url: String,
    global_to_url: String,
    probe_timeout: Duration,
}

impl QuickConnectResolver {
    /// Creates a new [`QuickConnectResolver`] using the provided HTTP client.
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            probe_client: client.clone(),
            client,
            global_cn_url: "https://global.quickconnect.cn/Serv.php".to_owned(),
            global_to_url: "https://global.quickconnect.to/Serv.php".to_owned(),
            probe_timeout: Duration::from_secs(10),
        }
    }

    /// Overrides the HTTP client used for direct LAN/WAN `pingpong.cgi` probes
    /// (allowing TOFU TLS verification while keeping `Serv.php` on standard CA roots).
    #[must_use]
    pub fn with_probe_client(mut self, probe_client: Client) -> Self {
        self.probe_client = probe_client;
        self
    }

    /// Overrides global directory URLs and probe timeout (useful for tests/mocking).
    #[must_use]
    pub fn with_endpoints(
        mut self,
        global_cn_url: impl Into<String>,
        global_to_url: impl Into<String>,
        probe_timeout: Duration,
    ) -> Self {
        self.global_cn_url = global_cn_url.into();
        self.global_to_url = global_to_url.into();
        self.probe_timeout = probe_timeout;
        self
    }

    /// Resolves a QuickConnect ID into the fastest reachable DSM endpoint, falling back
    /// to a QuickConnect relay tunnel only after all direct candidates fail or time out.
    ///
    /// # Errors
    /// Returns [`ProtocolError::QuickConnect`] if global discovery, server lookup,
    /// direct probing, and tunnel relay all fail.
    pub async fn resolve(
        &self,
        qc_id: &str,
        https: bool,
        cn_region: bool,
    ) -> Result<ResolvedEndpoint, ProtocolError> {
        let allow_loopback = is_loopback_endpoint(&self.global_cn_url)
            || is_loopback_endpoint(&self.global_to_url);
        let sites = self.fetch_site_list(cn_region, allow_loopback).await?;
        let portal_id = if https { "dsm_portal_https" } else { "dsm_portal" };
        let req = ServerInfoReq {
            version: 1,
            command: "get_server_info",
            id: portal_id.to_owned(),
            server_id: qc_id.to_owned(),
        };

        let (site_url, info) = self
            .fetch_server_info_concurrent(&sites, &req, allow_loopback)
            .await
            .ok_or_else(|| {
                ProtocolError::QuickConnect(format!(
                    "could not reach server info for QuickConnect ID '{qc_id}'"
                ))
            })?;

        let server = info.server.as_ref().expect("checked above");
        let expected_ezid = md5_hex(server.server_id.as_bytes());
        let candidates =
            collect_server_candidates_with_opts(server, info.service.as_ref(), https, allow_loopback);

        if let Some(winning_host) =
            race_pingpong(&self.probe_client, &candidates, &expected_ezid, self.probe_timeout).await
        {
            return Ok(ResolvedEndpoint {
                base_url: winning_host,
                via_tunnel: false,
                expected_ezid: Some(expected_ezid),
            });
        }

        self.request_tunnel_and_verify(&site_url, qc_id, portal_id, &expected_ezid)
            .await
    }

    async fn fetch_server_info_concurrent(
        &self,
        sites: &[String],
        req: &ServerInfoReq,
        allow_loopback: bool,
    ) -> Option<(String, ServerInfoResp)> {
        let mut set = JoinSet::new();
        for site in sites {
            let Some(site_url) = build_safe_site_url(site, allow_loopback) else {
                continue;
            };
            let client = self.client.clone();
            let req_body = req.clone();
            let timeout = self.probe_timeout;
            set.spawn(async move {
                let resp = client
                    .post(&site_url)
                    .timeout(timeout)
                    .json(&req_body)
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let bytes = read_body_capped(resp, 1024 * 1024, |e| {
                    ProtocolError::QuickConnect(e.to_string())
                })
                .await
                .ok()?;
                let parsed = serde_json::from_slice::<ServerInfoResp>(&bytes).ok()?;
                if parsed.errno == 0 && parsed.server.is_some() {
                    Some((site_url, parsed))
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

    async fn fetch_site_list(
        &self,
        cn_region: bool,
        allow_loopback: bool,
    ) -> Result<Vec<String>, ProtocolError> {
        let req = SiteListReq {
            version: 1,
            command: "get_site_list",
        };
        let urls: [&str; 2] = if cn_region {
            [&self.global_cn_url, &self.global_to_url]
        } else {
            [&self.global_to_url, &self.global_cn_url]
        };

        for url in urls {
            if let Ok(resp) = self
                .client
                .post(url)
                .timeout(self.probe_timeout.min(Duration::from_secs(8)))
                .json(&req)
                .send()
                .await
                && resp.status().is_success()
                && let Ok(bytes) = read_body_capped(resp, 1024 * 1024, |e| {
                    ProtocolError::QuickConnect(e.to_string())
                })
                .await
                && let Ok(parsed) = serde_json::from_slice::<SiteListResp>(&bytes)
            {
                let valid_sites: Vec<String> = parsed
                    .sites
                    .into_iter()
                    .filter(|s| build_safe_site_url(s, allow_loopback).is_some())
                    .collect();
                if !valid_sites.is_empty() {
                    return Ok(valid_sites);
                }
            }
        }
        Err(ProtocolError::QuickConnect(
            "failed to fetch QuickConnect site list".to_owned(),
        ))
    }

    async fn request_tunnel_and_verify(
        &self,
        site_url: &str,
        qc_id: &str,
        portal_id: &str,
        expected_ezid: &str,
    ) -> Result<ResolvedEndpoint, ProtocolError> {
        let req = ServerInfoReq {
            version: 1,
            command: "request_tunnel",
            id: portal_id.to_owned(),
            server_id: qc_id.to_owned(),
        };
        let resp = self
            .client
            .post(site_url)
            .timeout(self.probe_timeout.min(Duration::from_secs(10)))
            .json(&req)
            .send()
            .await
            .map_err(|e| ProtocolError::QuickConnect(format!("tunnel request failed: {e}")))?;
        let status = resp.status();
        let bytes = read_body_capped(resp, 1024 * 1024, |e| {
            ProtocolError::QuickConnect(format!("tunnel read failed: {e}"))
        })
        .await?;
        if !status.is_success() {
            return Err(ProtocolError::QuickConnect(format!(
                "request_tunnel HTTP {status}"
            )));
        }
        let parsed: ServerInfoResp = serde_json::from_slice(&bytes)
            .map_err(|e| ProtocolError::QuickConnect(format!("tunnel json decode: {e}")))?;
        if parsed.errno != 0 {
            return Err(ProtocolError::QuickConnect(format!(
                "request_tunnel returned errno {}",
                parsed.errno
            )));
        }
        let region = parsed
            .env
            .map(|e| e.relay_region)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !is_valid_relay_region(&region) {
            return Err(ProtocolError::QuickConnect(
                "missing or invalid relay_region in tunnel response".to_owned(),
            ));
        }
        let is_cn_relay = region.starts_with("cn") && region[2..].bytes().all(|b| b.is_ascii_digit());
        let tld = if is_cn_relay { "cn" } else { "to" };
        let tunnel_base = format!("https://{qc_id}.{region}.quickconnect.{tld}/direct");

        if verify_single_pingpong(&self.client, &tunnel_base, expected_ezid, self.probe_timeout)
            .await
        {
            Ok(ResolvedEndpoint {
                base_url: tunnel_base,
                via_tunnel: true,
                expected_ezid: Some(expected_ezid.to_owned()),
            })
        } else {
            Err(ProtocolError::QuickConnect(format!(
                "tunnel endpoint {tunnel_base} failed pingpong verification"
            )))
        }
    }
}

fn is_valid_qc_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_valid_relay_region(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_loopback_endpoint(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

fn build_safe_site_url(site: &str, allow_loopback: bool) -> Option<String> {
    let trimmed = site.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return (allow_loopback && is_loopback_endpoint(trimmed)).then(|| trimmed.to_owned());
    }
    if trimmed.contains('/') || trimmed.contains('?') || trimmed.contains('#') || trimmed.contains('@') {
        return None;
    }
    let host_only = trimmed.split(':').next().unwrap_or("").to_ascii_lowercase();
    if (host_only.ends_with(".quickconnect.to") || host_only.ends_with(".quickconnect.cn"))
        && trimmed.len() <= 253
    {
        return Some(format!("https://{trimmed}/Serv.php"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qc_token_relay_and_site_url_validation() {
        assert!(is_valid_qc_token("mynas_12-ab"));
        assert!(!is_valid_qc_token(""));
        assert!(!is_valid_qc_token("-bad"));
        assert!(!is_valid_qc_token("bad/path"));
        assert!(is_valid_relay_region("cnc2"));
        assert!(!is_valid_relay_region("us.evil.com#"));
        assert_eq!(
            build_safe_site_url("global.quickconnect.to", false).as_deref(),
            Some("https://global.quickconnect.to/Serv.php")
        );
        assert!(build_safe_site_url("http://169.254.169.254/latest", false).is_none());
        assert!(build_safe_site_url("127.0.0.1:8080", false).is_none());
        assert_eq!(
            build_safe_site_url("http://127.0.0.1:8080/Serv.php", true).as_deref(),
            Some("http://127.0.0.1:8080/Serv.php")
        );
    }
}
