//! Typed async `reqwest` client for Synology DSM `webapi` endpoints
//! (`query.cgi`, `entry.cgi`, `auth.cgi`, `encryption.cgi`, and `SYNO.Entry.Request`).

use crate::retry::TransportFault;
use crate::tls::{TofuCertVerifier, build_tls_client_config};
use ds_types::{ApiEndpointInfo, ProtocolError, SynoErrorCode};
use reqwest::Client;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// Single sub-request inside a compound `SYNO.Entry.Request` batch.
#[derive(Debug, Clone)]
pub struct CompoundCall {
    /// Target API namespace (e.g. `"SYNO.NoteStation.Note"`).
    pub api: String,
    /// Target API version.
    pub version: u32,
    /// Method name (e.g. `"list"`).
    pub method: String,
    /// Parameter map (values JSON-encoded before embedding into `compound`).
    pub params: BTreeMap<String, Value>,
}

/// Decoded item inside `SYNO.Entry.Request` response `data.result`.
#[derive(Debug, Clone, Deserialize)]
pub struct CompoundCallResult {
    /// Target API namespace.
    pub api: String,
    /// Target API version.
    pub version: u32,
    /// Method name.
    pub method: String,
    /// True if this sub-call succeeded.
    pub success: bool,
    /// Sub-call data payload on success.
    pub data: Option<Value>,
    /// Sub-call error object on failure.
    pub error: Option<SynoApiErrorBody>,
}

/// Raw JSON `{ "code": ..., "errors": ... }` error payload returned by Synology DSM.
#[derive(Debug, Clone, Deserialize)]
pub struct SynoApiErrorBody {
    /// Numeric error code.
    pub code: i32,
    /// Optional nested error details (e.g. `{"synodrive": 1008}`).
    #[serde(default)]
    pub errors: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct SynoEnvelope<T> {
    success: bool,
    data: Option<T>,
    error: Option<SynoApiErrorBody>,
}

impl<T> SynoEnvelope<T> {
    fn into_result(self, api: &str) -> Result<T, ProtocolError>
    where
        T: DeserializeOwned,
    {
        if self.success {
            match self.data {
                Some(d) => Ok(d),
                None => serde_json::from_value::<T>(Value::Null).map_err(|_| {
                    ProtocolError::Transport(format!("{api} returned success=true without data"))
                }),
            }
        } else {
            let err_body = self.error.unwrap_or(SynoApiErrorBody {
                code: 100,
                errors: None,
            });
            Err(ProtocolError::Api {
                api: api.to_owned(),
                raw_code: err_body.code,
                code: SynoErrorCode::from_code(err_body.code),
                message: err_body
                    .errors
                    .map_or_else(|| format!("code {}", err_body.code), |v| v.to_string()),
            })
        }
    }
}

#[derive(Debug, Deserialize)]
struct ApiInfoEntryRaw {
    path: String,
    #[serde(rename = "minVersion")]
    min_version: u32,
    #[serde(rename = "maxVersion")]
    max_version: u32,
}

#[derive(Debug, Deserialize)]
struct CompoundData {
    #[serde(default)]
    result: Option<Vec<CompoundCallResult>>,
}

/// Default TCP/TLS connection timeout for DSM API requests so offline hosts fail fast.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
pub(crate) const MAX_API_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const ERROR_PREVIEW_MAX_CHARS: usize = 512;

/// Asynchronous Synology DSM WebAPI transport client backed by `reqwest` + `rustls` TOFU.
#[derive(Clone)]
pub struct SynoClient {
    http: Client,
    base_url: Arc<RwLock<String>>,
    username: Arc<RwLock<Option<String>>>,
    sid: Arc<RwLock<Option<String>>>,
    did: Arc<RwLock<Option<String>>>,
    syno_token: Arc<RwLock<Option<String>>>,
    api_directory: Arc<RwLock<HashMap<String, ApiEndpointInfo>>>,
    tls_verifier: Arc<TofuCertVerifier>,
}

impl std::fmt::Debug for SynoClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SynoClient")
            .field("base_url", &self.base_url())
            .field("has_sid", &self.sid().is_some())
            .field("has_did", &self.did().is_some())
            .field("has_syno_token", &self.syno_token().is_some())
            .finish_non_exhaustive()
    }
}

impl SynoClient {
    /// Constructs a new [`SynoClient`] wired with [`TofuCertVerifier`].
    ///
    /// # Errors
    /// Returns [`ProtocolError::Transport`] if the underlying `reqwest::Client` fails to build.
    pub fn new(
        base_url: impl Into<String>,
        tls_verifier: Arc<TofuCertVerifier>,
    ) -> Result<Self, ProtocolError> {
        let tls_cfg = build_tls_client_config(tls_verifier.clone());
        let http = Client::builder()
            .use_preconfigured_tls(tls_cfg)
            .redirect(reqwest::redirect::Policy::none())
            .cookie_store(true)
            .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
            .timeout(Duration::from_secs(60))
            .pool_max_idle_per_host(64)
            .tcp_nodelay(true)
            .build()
            .map_err(|e| ProtocolError::Transport(format!("build reqwest client: {e}")))?;
        Ok(Self::with_http_client(base_url, http, tls_verifier))
    }

    /// Constructs a [`SynoClient`] using a caller-supplied `reqwest::Client`.
    #[must_use]
    pub fn with_http_client(
        base_url: impl Into<String>,
        http: Client,
        tls_verifier: Arc<TofuCertVerifier>,
    ) -> Self {
        let normalized = base_url.into().trim().trim_end_matches('/').to_owned();
        Self {
            http,
            base_url: Arc::new(RwLock::new(normalized)),
            username: Arc::new(RwLock::new(None)),
            sid: Arc::new(RwLock::new(None)),
            did: Arc::new(RwLock::new(None)),
            syno_token: Arc::new(RwLock::new(None)),
            api_directory: Arc::new(RwLock::new(HashMap::new())),
            tls_verifier,
        }
    }

    /// Returns a reference to the underlying `reqwest::Client`.
    #[must_use]
    pub fn http(&self) -> &Client {
        &self.http
    }

    /// Returns the active base URL (e.g. `https://192.168.1.10:5001`).
    #[must_use]
    pub fn base_url(&self) -> String {
        self.base_url.read().expect("base_url lock").clone()
    }

    /// Updates the active base URL (e.g. after QuickConnect roaming refresh).
    pub fn set_base_url(&self, url: impl Into<String>) {
        *self.base_url.write().expect("base_url lock") =
            url.into().trim().trim_end_matches('/').to_owned();
    }

    /// Returns `true` if the current base URL uses `https://`.
    #[must_use]
    pub fn is_https(&self) -> bool {
        self.base_url().starts_with("https://")
    }

    /// Sets the authenticated DSM username for ACL classification.
    pub fn set_username(&self, username: Option<String>) {
        *self.username.write().expect("username lock") = username;
    }

    /// Returns the authenticated DSM username if known.
    #[must_use]
    pub fn username(&self) -> Option<String> {
        self.username.read().expect("username lock").clone()
    }

    /// Sets the active `_sid` session token.
    pub fn set_sid(&self, sid: Option<String>) {
        *self.sid.write().expect("sid lock") = sid;
    }

    /// Returns the active `_sid` session token if authenticated.
    #[must_use]
    pub fn sid(&self) -> Option<String> {
        self.sid.read().expect("sid lock").clone()
    }

    /// Sets the trusted 2FA device token (`did`).
    pub fn set_did(&self, did: Option<String>) {
        *self.did.write().expect("did lock") = did;
    }

    /// Returns the stored 2FA device token (`did`).
    #[must_use]
    pub fn did(&self) -> Option<String> {
        self.did.read().expect("did lock").clone()
    }

    /// Sets the DSM 7 CSRF token (`synotoken`).
    pub fn set_syno_token(&self, token: Option<String>) {
        *self.syno_token.write().expect("syno_token lock") = token;
    }

    /// Returns the stored DSM 7 CSRF token (`synotoken`), if any.
    #[must_use]
    pub fn syno_token(&self) -> Option<String> {
        self.syno_token.read().expect("syno_token lock").clone()
    }

    /// Returns the underlying TOFU certificate verifier used by this client.
    #[must_use]
    pub fn tls_verifier(&self) -> Arc<TofuCertVerifier> {
        self.tls_verifier.clone()
    }

    pub(crate) fn apply_syno_token(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(tok) = self.syno_token()
            && !tok.is_empty()
        {
            req.header("X-SYNO-TOKEN", tok)
        } else {
            req
        }
    }

    /// Looks up a discovered API endpoint entry by namespace.
    #[must_use]
    pub fn endpoint_info(&self, api: &str) -> Option<ApiEndpointInfo> {
        self.api_directory
            .read()
            .expect("api_dir lock")
            .get(api)
            .cloned()
    }

    /// Lightweight connectivity check against `/webapi/query.cgi` bounded by `timeout`.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the host is unreachable, untrusted, or returns an unexpected response.
    pub async fn probe_reachable(&self, timeout: Duration) -> Result<(), ProtocolError> {
        let url = format!("{}/webapi/query.cgi", self.base_url());
        let resp = self
            .http
            .get(&url)
            .timeout(timeout)
            .query(&[
                ("api", "SYNO.API.Info"),
                ("version", "1"),
                ("method", "query"),
                ("query", "SYNO.API.Info"),
            ])
            .send()
            .await
            .map_err(|e| self.map_reqwest_err(e))?;
        let _: HashMap<String, ApiInfoEntryRaw> =
            self.decode_envelope(resp, "SYNO.API.Info").await?;
        Ok(())
    }

    /// Queries `SYNO.API.Info` on `/webapi/query.cgi` (`query = "all"` or specific APIs)
    /// and caches the discovered paths and version bounds.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on transport, TLS, or API failure.
    pub async fn query_api_info(
        &self,
        query: &str,
    ) -> Result<HashMap<String, ApiEndpointInfo>, ProtocolError> {
        let url = format!("{}/webapi/query.cgi", self.base_url());
        let resp = self
            .http
            .get(&url)
            .query(&[
                ("api", "SYNO.API.Info"),
                ("version", "1"),
                ("method", "query"),
                ("query", query),
            ])
            .send()
            .await
            .map_err(|e| self.map_reqwest_err(e))?;

        let raw: HashMap<String, ApiInfoEntryRaw> =
            self.decode_envelope(resp, "SYNO.API.Info").await?;
        let mut dir = self.api_directory.write().expect("api_dir lock");
        let mut out = HashMap::with_capacity(raw.len());
        for (k, v) in raw {
            if !is_valid_api_path(&v.path) {
                tracing::warn!(api = %k, path = %v.path, "ignoring unsafe endpoint path from SYNO.API.Info");
                continue;
            }
            let info = ApiEndpointInfo {
                path: v.path,
                min_version: v.min_version,
                max_version: v.max_version,
            };
            dir.insert(k.clone(), info.clone());
            out.insert(k, info);
        }
        Ok(out)
    }

    /// Calls a DSM WebAPI endpoint with JSON-encoded parameters (standard `entry.cgi` mode).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on network, TLS TOFU, or Synology API error.
    pub async fn call_entry<T: DeserializeOwned>(
        &self,
        api: &str,
        version: u32,
        method: &str,
        params: &BTreeMap<String, Value>,
    ) -> Result<T, ProtocolError> {
        let mut form: Vec<(String, String)> = Vec::with_capacity(params.len() + 4);
        form.push(("api".into(), api.to_owned()));
        form.push(("version".into(), version.to_string()));
        form.push(("method".into(), method.to_owned()));
        if let Some(sid) = self.sid() {
            form.push(("_sid".into(), sid));
        }
        for (k, v) in params {
            if !is_reserved_param_key(k) {
                form.push((k.clone(), v.to_string()));
            }
        }
        let path = self
            .endpoint_info(api)
            .filter(|i| is_valid_api_path(&i.path))
            .map_or_else(|| "entry.cgi".to_owned(), |i| i.path);
        let url = format!("{}/webapi/{path}", self.base_url());
        let req = self.apply_syno_token(
            self.http
                .post(&url)
                .header(reqwest::header::ACCEPT_ENCODING, "gzip")
                .form(&form),
        );
        let resp = req.send().await.map_err(|e| self.map_reqwest_err(e))?;
        self.decode_envelope(resp, api).await
    }

    /// Calls a raw form-urlencoded endpoint (e.g. `auth.cgi` or `encryption.cgi`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on network, TLS, or Synology API error.
    pub async fn call_raw_form<T: DeserializeOwned>(
        &self,
        relative_path: &str,
        api: &str,
        version: u32,
        method: &str,
        params: &BTreeMap<String, String>,
    ) -> Result<T, ProtocolError> {
        let rel = relative_path.trim_start_matches('/');
        if !is_valid_api_path(rel) {
            return Err(ProtocolError::Transport(format!(
                "invalid webapi relative path: {relative_path}"
            )));
        }
        let mut form: Vec<(String, String)> = Vec::with_capacity(params.len() + 4);
        form.push(("api".into(), api.to_owned()));
        form.push(("version".into(), version.to_string()));
        form.push(("method".into(), method.to_owned()));
        if let Some(sid) = self.sid() {
            form.push(("_sid".into(), sid));
        }
        for (k, v) in params {
            if !is_reserved_param_key(k) {
                form.push((k.clone(), v.clone()));
            }
        }
        let url = format!("{}/webapi/{rel}", self.base_url());
        let req = self.apply_syno_token(
            self.http
                .post(&url)
                .header(reqwest::header::ACCEPT_ENCODING, "gzip")
                .form(&form),
        );
        let resp = req.send().await.map_err(|e| self.map_reqwest_err(e))?;
        self.decode_envelope(resp, api).await
    }

    /// Executes a compound `SYNO.Entry.Request` batch (`sequential` or `parallel`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the outer envelope fails.
    pub async fn call_compound(
        &self,
        calls: &[CompoundCall],
        sequential: bool,
        stop_when_error: bool,
    ) -> Result<Vec<CompoundCallResult>, ProtocolError> {
        Ok(self
            .call_compound_optional(calls, sequential, stop_when_error)
            .await?
            .unwrap_or_default())
    }

    /// Executes a compound request and returns `None` when the response lacks `data.result`
    /// (indicating the endpoint or intermediary did not execute a compound batch).
    pub async fn call_compound_optional(
        &self,
        calls: &[CompoundCall],
        sequential: bool,
        stop_when_error: bool,
    ) -> Result<Option<Vec<CompoundCallResult>>, ProtocolError> {
        let compound_json: Vec<Value> = calls
            .iter()
            .map(|c| {
                let mut obj = serde_json::Map::new();
                obj.insert("api".into(), Value::String(c.api.clone()));
                obj.insert("version".into(), Value::from(c.version));
                obj.insert("method".into(), Value::String(c.method.clone()));
                for (k, v) in &c.params {
                    obj.insert(k.clone(), v.clone());
                }
                Value::Object(obj)
            })
            .collect();

        let mut params = BTreeMap::new();
        params.insert("stop_when_error".into(), Value::Bool(stop_when_error));
        params.insert(
            "mode".into(),
            Value::String(if sequential { "sequential" } else { "parallel" }.into()),
        );
        params.insert("compound".into(), Value::Array(compound_json));

        let data: CompoundData = self
            .call_entry("SYNO.Entry.Request", 1, "request", &params)
            .await?;
        Ok(data.result)
    }

    pub(crate) async fn decode_envelope<T: DeserializeOwned>(
        &self,
        resp: reqwest::Response,
        api: &str,
    ) -> Result<T, ProtocolError> {
        let env: SynoEnvelope<T> = self.decode_envelope_raw(resp, api).await?;
        env.into_result(api)
    }

    async fn decode_envelope_raw<T: DeserializeOwned>(
        &self,
        resp: reqwest::Response,
        api: &str,
    ) -> Result<SynoEnvelope<T>, ProtocolError> {
        let status = resp.status();
        let bytes =
            read_response_body(resp, MAX_API_RESPONSE_BYTES, |e| self.map_reqwest_err(e)).await?;
        let text = String::from_utf8(bytes)
            .map_err(|e| ProtocolError::Transport(format!("{api} invalid UTF-8 response: {e}")))?;
        if !status.is_success() {
            return Err(TransportFault::Http(status.as_u16())
                .into_error(&format!("{api} HTTP {status}: {}", truncate_preview(&text))));
        }
        serde_json::from_str(&text).map_err(|e| {
            ProtocolError::Transport(format!(
                "{api} invalid json ({e}): {}",
                truncate_preview(&text)
            ))
        })
    }

    pub(crate) fn map_reqwest_err(&self, err: reqwest::Error) -> ProtocolError {
        if let Some(cert_err) = crate::tls::extract_tls_cert_error(&err) {
            let _ = self.tls_verifier.take_last_untrusted();
            return cert_err;
        }
        if !err.is_timeout() && !err.is_decode() && !err.is_status() {
            let pin = match err.url().and_then(|u| u.host_str()) {
                Some(host) => self.tls_verifier.take_last_untrusted_for_host(host),
                None => self.tls_verifier.take_last_untrusted(),
            };
            if let Some(pin) = pin {
                return ProtocolError::UntrustedCertificate {
                    host_port: pin.host_port,
                    fingerprint: pin.sha256_fingerprint,
                };
            }
        }
        let detail = sanitize_reqwest_error(&err);
        match TransportFault::from_reqwest(&err) {
            Some(fault) => fault.into_error(&detail),
            None => ProtocolError::Transport(detail),
        }
    }
}

pub(crate) fn is_reserved_param_key(k: &str) -> bool {
    matches!(k, "api" | "version" | "method" | "_sid")
}

pub(crate) fn is_valid_api_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains("..")
        && !path.contains('\\')
        && !path.contains('?')
        && !path.contains('#')
        && !path.contains("://")
        && !path.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub(crate) async fn read_body_capped(
    mut resp: reqwest::Response,
    max_bytes: usize,
    map_err: impl Fn(reqwest::Error) -> ProtocolError,
) -> Result<Vec<u8>, ProtocolError> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(ProtocolError::Transport(format!(
            "HTTP response body ({len} bytes) exceeds {max_bytes}-byte limit"
        )));
    }
    let init = usize::try_from(resp.content_length().unwrap_or(0))
        .unwrap_or(0)
        .min(max_bytes)
        .min(64 * 1024);
    let mut out = Vec::with_capacity(init);
    while let Some(chunk) = resp.chunk().await.map_err(&map_err)? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ProtocolError::Transport(format!(
                "HTTP response body exceeded {max_bytes}-byte limit"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Reads an HTTP response body, transparently decompressing `Content-Encoding: gzip` when present
/// while enforcing `max_bytes` against both the wire body and the decompressed output.
pub(crate) async fn read_response_body(
    resp: reqwest::Response,
    max_bytes: usize,
    map_err: impl Fn(reqwest::Error) -> ProtocolError,
) -> Result<Vec<u8>, ProtocolError> {
    let is_gzip = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.to_ascii_lowercase()
                .split(',')
                .any(|part| part.trim() == "gzip")
        });
    if !is_gzip {
        return read_body_capped(resp, max_bytes, map_err).await;
    }

    // Collect the compressed stream first (capped by max_bytes), then decompress on a blocking
    // worker thread in bounded chunks so CPU work neither starves async IO nor allocates unbounded
    // memory. MultiGzDecoder handles multi-member gzip streams.
    let compressed = read_body_capped(resp, max_bytes, map_err).await?;
    tokio::task::spawn_blocking(move || {
        let mut decoder = flate2::read::MultiGzDecoder::new(std::io::Cursor::new(compressed));
        let mut out = Vec::with_capacity(64 * 1024);
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = std::io::Read::read(&mut decoder, &mut buf).map_err(|e| {
                ProtocolError::Transport(format!("gzip response decompression failed: {e}"))
            })?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > max_bytes {
                return Err(ProtocolError::Transport(format!(
                    "decompressed HTTP response body exceeded {max_bytes}-byte limit"
                )));
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    })
    .await
    .map_err(|e| ProtocolError::Transport(format!("gzip decompression task failed: {e}")))?
}

fn sanitize_reqwest_error(err: &reqwest::Error) -> String {
    match err.url() {
        Some(url) => {
            let mut stripped = url.clone();
            stripped.set_query(None);
            stripped.set_fragment(None);
            let msg = format!("{err}");
            if url.query().is_some() || url.fragment().is_some() {
                msg.replace(url.as_str(), stripped.as_str())
            } else {
                msg
            }
        }
        None => err.to_string(),
    }
}

fn truncate_preview(s: &str) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(ERROR_PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}...(truncated)")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::{MemoryPinStore, TofuCertVerifier};
    use std::sync::Arc;

    #[test]
    fn api_path_and_reserved_param_validation() {
        assert!(is_valid_api_path("entry.cgi"));
        assert!(is_valid_api_path("NoteStation/note.cgi"));
        assert!(!is_valid_api_path(""));
        assert!(!is_valid_api_path("/abs.cgi"));
        assert!(!is_valid_api_path("../etc/passwd"));
        assert!(!is_valid_api_path("entry.cgi?api=foo"));
        assert!(!is_valid_api_path("https://evil.test/cgi"));
        assert!(is_reserved_param_key("_sid"));
        assert!(is_reserved_param_key("api"));
        assert!(!is_reserved_param_key("title"));
    }

    #[tokio::test]
    async fn map_reqwest_err_strips_sid_query_from_transport_error() {
        let verifier = Arc::new(TofuCertVerifier::new(Arc::new(MemoryPinStore::new()), None));
        let client = SynoClient::new("http://127.0.0.1:1", verifier).unwrap();
        client.set_sid(Some("SUPER_SECRET_SID_VALUE".into()));
        let err = client
            .call_entry::<serde_json::Value>("SYNO.NoteStation.Note", 2, "list", &BTreeMap::new())
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            !msg.contains("SUPER_SECRET_SID_VALUE"),
            "unexpected SID leak in {msg}"
        );
        assert_eq!(TransportFault::of(&err), Some(TransportFault::Connect));
    }

    #[test]
    fn transport_fault_survives_message_roundtrip() {
        for fault in [
            TransportFault::Connect,
            TransportFault::Timeout,
            TransportFault::Interrupted,
            TransportFault::Http(503),
        ] {
            assert_eq!(TransportFault::of(&fault.into_error("x")), Some(fault));
        }
        let spoofed = ProtocolError::Transport("SYNO.X invalid json: [http:503] x".into());
        assert_eq!(TransportFault::of(&spoofed), None);
    }
}
