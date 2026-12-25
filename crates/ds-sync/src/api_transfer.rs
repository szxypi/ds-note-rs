//! Multipart attachment upload and raw binary download helpers for [`crate::api::SynoClient`].

use crate::api::{SynoClient, is_reserved_param_key, read_response_body};
use crate::retry::TransportFault;
use ds_types::{ProtocolError, SynoErrorCode};
use reqwest::header::CONTENT_TYPE;
use reqwest::multipart::{Form, Part};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

const MAX_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;
const MAX_ERROR_JSON_PROBE_BYTES: usize = 64 * 1024;

impl SynoClient {
    /// Uploads a note or attachment via `multipart/form-data` with a 3600s timeout.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on network or Synology API failure.
    pub async fn upload_multipart<T: DeserializeOwned>(
        &self,
        api: &str,
        version: u32,
        method: &str,
        fields: &BTreeMap<String, String>,
        files: Vec<(String, String, Vec<u8>)>,
    ) -> Result<T, ProtocolError> {
        let mut form = Form::new()
            .text("api", api.to_owned())
            .text("version", version.to_string())
            .text("method", method.to_owned());
        if let Some(sid) = self.sid() {
            form = form.text("_sid", sid);
        }
        for (k, v) in fields {
            if !is_reserved_param_key(k) {
                form = form.text(k.clone(), v.clone());
            }
        }
        for (field_name, filename, bytes) in files {
            let part = Part::bytes(bytes).file_name(filename);
            form = form.part(field_name, part);
        }
        let url = format!("{}/webapi/entry.cgi", self.base_url());
        let req = self.apply_syno_token(
            self.http()
                .post(&url)
                .timeout(Duration::from_secs(3600))
                .multipart(form),
        );
        let resp = req.send().await.map_err(|e| self.map_reqwest_err(e))?;
        self.decode_envelope(resp, api).await
    }

    /// Downloads raw attachment or thumbnail bytes via GET `/webapi/entry.cgi`.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on HTTP or transport failure.
    pub async fn download_bytes(
        &self,
        api: &str,
        version: u32,
        method: &str,
        params: &BTreeMap<String, String>,
    ) -> Result<Vec<u8>, ProtocolError> {
        let mut query: Vec<(String, String)> = Vec::with_capacity(params.len() + 4);
        query.push(("api".into(), api.to_owned()));
        query.push(("version".into(), version.to_string()));
        query.push(("method".into(), method.to_owned()));
        if let Some(sid) = self.sid() {
            query.push(("_sid".into(), sid));
        }
        for (k, v) in params {
            if !is_reserved_param_key(k) {
                query.push((k.clone(), v.clone()));
            }
        }
        let url = format!("{}/webapi/entry.cgi", self.base_url());
        let req = self.apply_syno_token(
            self.http()
                .get(&url)
                .timeout(Duration::from_secs(300))
                .query(&query),
        );
        let resp = req.send().await.map_err(|e| self.map_reqwest_err(e))?;
        if matches!(
            resp.status(),
            reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
        ) {
            return Err(ProtocolError::Api {
                api: api.to_owned(),
                raw_code: 1008,
                code: SynoErrorCode::ObjectNotExist,
                message: format!("download HTTP {}", resp.status()),
            });
        }
        if !resp.status().is_success() {
            return Err(TransportFault::Http(resp.status().as_u16())
                .into_error(&format!("download HTTP {}", resp.status())));
        }
        let is_json_ct = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));
        let bytes =
            read_response_body(resp, MAX_DOWNLOAD_BYTES, |e| self.map_reqwest_err(e)).await?;
        if bytes.len() <= MAX_ERROR_JSON_PROBE_BYTES
            && (is_json_ct || bytes.starts_with(b"{"))
            && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
            && val.get("success").and_then(Value::as_bool) == Some(false)
        {
            let raw_code = val
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_i64)
                .unwrap_or(100) as i32;
            let msg = val
                .get("error")
                .and_then(|e| e.get("errors"))
                .map_or_else(|| format!("code {raw_code}"), Value::to_string);
            return Err(ProtocolError::Api {
                api: api.to_owned(),
                raw_code,
                code: SynoErrorCode::from_code(raw_code),
                message: msg,
            });
        }
        Ok(bytes)
    }
}
