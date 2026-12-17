//! `SYNO.API.Auth` login, 2FA/OTP challenge, lost-phone mail OTP recovery,
//! Note Station version/privilege verification (`build >= 207`), and idle keepalive.

use crate::api::{CompoundCall, SynoClient, read_body_capped};
use crate::transport_crypto::{SynoEncryptionInfo, encrypt_transport_fields};
use ds_types::{ProtocolError, SynoErrorCode};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// Minimum required Synology Note Station server package build number.
pub const MIN_NOTESTATION_BUILD: u32 = 207;
/// Client device label registered with Synology 2FA trusted device tokens.
const DEVICE_NAME: &str = "DS Note RS";

/// Credentials submitted to [`AuthService::login`].
#[derive(Clone)]
pub struct LoginRequest {
    /// DSM account username.
    pub account: String,
    /// Account password (used in-memory only, never persisted in [`ds_types::ServerInfo`]).
    pub password: String,
    /// Optional 6- or 8-digit 2FA OTP code.
    pub otp_code: Option<String>,
    /// Request a trusted device token (`enable_device_token: "yes"`) when `loginVersion >= 6`.
    pub trust_device: bool,
    /// Previously persisted trusted device ID (`did`) to skip OTP.
    pub device_id: Option<String>,
}

impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("account", &self.account)
            .field("password", &"[REDACTED]")
            .field("has_otp", &self.otp_code.as_ref().is_some_and(|s| !s.is_empty()))
            .field("trust_device", &self.trust_device)
            .field("has_device_id", &self.device_id.is_some())
            .finish()
    }
}

/// Session tokens issued upon successful DSM authentication.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionTokens {
    /// Active session ID (`_sid`).
    pub sid: String,
    /// Optional trusted 2FA device token (`did`).
    pub did: Option<String>,
    /// Optional DSM 7 CSRF token (`synotoken`).
    pub syno_token: Option<String>,
    /// Negotiated `SYNO.API.Auth` version (`<= 6`).
    pub login_version: u32,
}

impl fmt::Debug for SessionTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionTokens")
            .field("sid", &"[REDACTED]")
            .field("has_did", &self.did.is_some())
            .field("has_syno_token", &self.syno_token.is_some())
            .field("login_version", &self.login_version)
            .finish()
    }
}

/// Outcome of [`AuthService::login`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthOutcome {
    /// Login succeeded and `_sid` is installed on [`SynoClient`].
    Authenticated(SessionTokens),
    /// Server returned error `403` requiring a 2FA OTP code.
    OtpRequired {
        /// True if server supports `enable_device_token` (`login_version >= 6`).
        supports_trust_device: bool,
    },
}

/// Verified Note Station server capabilities (`SYNO.NoteStation.Info`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCapabilities {
    /// Numeric DSM user ID.
    pub uid: i64,
    /// Authenticated username.
    pub username: String,
    /// Administrator privilege flag.
    pub is_admin: bool,
    /// Server Note Station build number (`>= 207`).
    pub build_version: u32,
    /// Whether server permits sharing.
    pub allow_share: bool,
    /// Whether server supports precise search.
    pub search_precisely: bool,
}

#[derive(Debug, Deserialize)]
struct AuthLoginData {
    sid: String,
    #[serde(default)]
    did: Option<String>,
    #[serde(default)]
    synotoken: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MailOtpResp {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    err: Option<String>,
}

/// Authentication & session lifecycle service for Synology DSM.
#[derive(Debug, Default, Clone, Copy)]
pub struct AuthService;

impl AuthService {
    /// Authenticates against `SYNO.API.Auth`, automatically encrypting `passwd`
    /// via `SYNO.API.Encryption` when the transport scheme is `http://`.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on transport, TLS TOFU, or non-OTP authentication errors
    /// (`400`, `404`, `407` AutoBlock, `411` AccountLocked, etc.).
    pub async fn login(
        &self,
        client: &SynoClient,
        req: &LoginRequest,
    ) -> Result<AuthOutcome, ProtocolError> {
        let login_version = match client.query_api_info("all").await {
            Ok(dir) => dir
                .get("SYNO.API.Auth")
                .map_or(3, |info| info.max_version.min(6)),
            Err(
                err @ (ProtocolError::UntrustedCertificate { .. }
                | ProtocolError::CertificatePinMismatch { .. }),
            ) => return Err(err),
            Err(_) => 3,
        };

        let mut params = BTreeMap::new();
        params.insert("format".into(), "sid".into());
        params.insert("session".into(), "notestation".into());
        params.insert("account".into(), req.account.clone());
        params.insert("passwd".into(), req.password.clone());
        if login_version >= 6 {
            params.insert("enable_syno_token".into(), "yes".into());
        }
        let otp_trimmed = req
            .otp_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(otp) = otp_trimmed {
            params.insert("otp_code".into(), otp.to_owned());
            if login_version >= 6 {
                params.insert(
                    "enable_device_token".into(),
                    if req.trust_device { "yes" } else { "no" }.into(),
                );
                if req.trust_device {
                    params.insert("device_name".into(), DEVICE_NAME.into());
                }
            }
        }
        if let Some(did) = &req.device_id
            && !did.is_empty()
        {
            params.insert("device_id".into(), did.clone());
            params.insert("device_name".into(), DEVICE_NAME.into());
        }

        if !client.is_https() {
            let enc_path = client
                .endpoint_info("SYNO.API.Encryption")
                .map_or_else(|| "encryption.cgi".to_owned(), |i| i.path);
            let enc_info: SynoEncryptionInfo = client
                .call_raw_form(
                    &enc_path,
                    "SYNO.API.Encryption",
                    1,
                    "getinfo",
                    &BTreeMap::from([("format".into(), "module".into())]),
                )
                .await?;
            let mut sensitive = BTreeMap::new();
            if let Some(pw) = params.remove("passwd") {
                sensitive.insert("passwd".into(), pw);
            }
            let client_epoch = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let time_bias_secs = enc_info.server_time.saturating_sub(client_epoch);
            let envelope = encrypt_transport_fields(&enc_info, &sensitive, time_bias_secs)?;
            params.insert(envelope.cipherkey.clone(), envelope.to_param_json());
        }

        let auth_path = client
            .endpoint_info("SYNO.API.Auth")
            .map_or_else(|| "auth.cgi".to_owned(), |i| i.path);
        match client
            .call_raw_form::<AuthLoginData>(&auth_path, "SYNO.API.Auth", login_version, "login", &params)
            .await
        {
            Ok(data) => {
                client.set_username(Some(req.account.clone()));
                client.set_sid(Some(data.sid.clone()));
                if data.did.is_some() {
                    client.set_did(data.did.clone());
                }
                client.set_syno_token(data.synotoken.clone());
                Ok(AuthOutcome::Authenticated(SessionTokens {
                    sid: data.sid,
                    did: data.did,
                    syno_token: data.synotoken,
                    login_version,
                }))
            }
            Err(ProtocolError::Api {
                code: SynoErrorCode::OtpRequired,
                ..
            }) => Ok(AuthOutcome::OtpRequired {
                supports_trust_device: login_version >= 6,
            }),
            Err(other) => Err(other),
        }
    }

    /// Requests an emergency OTP email (`/webman/mail_otp.cgi`) when the user lost their phone.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the HTTP request fails or DSM returns an error.
    pub async fn send_otp_mail(
        &self,
        client: &SynoClient,
        username: &str,
    ) -> Result<(), ProtocolError> {
        let url = format!("{}/webman/mail_otp.cgi", client.base_url());
        let resp = client
            .http()
            .post(&url)
            .form(&[("username", username)])
            .send()
            .await
            .map_err(|e| client.map_reqwest_err(e))?;
        let status = resp.status();
        let bytes = read_body_capped(resp, 64 * 1024, |e| client.map_reqwest_err(e)).await?;
        if !status.is_success() {
            return Err(ProtocolError::Transport(format!("mail_otp HTTP {status}")));
        }
        let parsed: MailOtpResp = serde_json::from_slice(&bytes)
            .map_err(|e| ProtocolError::Transport(format!("mail_otp decode: {e}")))?;
        if parsed.success {
            Ok(())
        } else {
            Err(ProtocolError::Api {
                api: "mail_otp".into(),
                raw_code: 404,
                code: SynoErrorCode::OtpFailed,
                message: parsed.err.unwrap_or_else(|| "mail_otp failed".into()),
            })
        }
    }

    /// Verifies Note Station installation, user privileges, and build version (`>= 207`).
    ///
    /// # Errors
    /// Returns [`ProtocolError::UnsupportedServerBuild`] if build `< 207`, or
    /// [`ProtocolError::Api`] on privilege/home errors (`160`, `1011`, `1047`).
    pub async fn verify_notestation_server(
        &self,
        client: &SynoClient,
    ) -> Result<ServerCapabilities, ProtocolError> {
        let results = client
            .call_compound(
                &[
                    CompoundCall {
                        api: "SYNO.NoteStation.Info".into(),
                        version: 1,
                        method: "get".into(),
                        params: BTreeMap::new(),
                    },
                    CompoundCall {
                        api: "SYNO.NoteStation.Setting".into(),
                        version: 1,
                        method: "init".into(),
                        params: BTreeMap::new(),
                    },
                ],
                false,
                true,
            )
            .await?;

        let info_res = results
            .first()
            .ok_or_else(|| ProtocolError::Transport("missing Info compound result".into()))?;
        if !info_res.success {
            let code = info_res.error.as_ref().map_or(100, |e| e.code);
            return Err(ProtocolError::Api {
                api: "SYNO.NoteStation.Info".into(),
                raw_code: code,
                code: SynoErrorCode::from_code(code),
                message: format!("Info.get failed ({code})"),
            });
        }
        let data = info_res
            .data
            .as_ref()
            .ok_or_else(|| ProtocolError::Transport("empty Info.get data".into()))?;
        let build = extract_build_version(data);
        if build < MIN_NOTESTATION_BUILD {
            return Err(ProtocolError::UnsupportedServerBuild(build));
        }
        let username = data
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !username.is_empty() {
            client.set_username(Some(username.clone()));
        }
        Ok(ServerCapabilities {
            uid: data.get("uid").and_then(Value::as_i64).unwrap_or(0),
            username,
            is_admin: data
                .get("is_admin")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            build_version: build,
            allow_share: data
                .get("allow_share")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            search_precisely: data
                .get("search_precisely")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// Sends the 50s idle keepalive (`SYNO.NoteStation.Note` v1 `idle`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] (notably `105`/`119` [`SynoErrorCode::SessionExpired`])
    /// if the session has expired.
    pub async fn idle_keepalive(&self, client: &SynoClient) -> Result<(), ProtocolError> {
        let _: Value = client
            .call_entry("SYNO.NoteStation.Note", 1, "idle", &BTreeMap::new())
            .await?;
        Ok(())
    }

    /// Attempts silent re-authentication using stored credentials and optional trusted `did`
    /// after `105`/`119` session expiration.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if re-authentication fails or requires interactive OTP/login.
    pub async fn silent_reauth(
        &self,
        client: &SynoClient,
        account: &str,
        password: &str,
        device_id: Option<String>,
    ) -> Result<AuthOutcome, ProtocolError> {
        client.set_sid(None);
        client.set_syno_token(None);
        let req = LoginRequest {
            account: account.to_owned(),
            password: password.to_owned(),
            otp_code: None,
            trust_device: device_id.is_some(),
            device_id,
        };
        self.login(client, &req).await
    }
}

fn extract_build_version(data: &Value) -> u32 {
    if let Some(v) = data.get("version").and_then(|v| v.get("build")) {
        if let Some(n) = v.as_u64() {
            return n as u32;
        }
        if let Some(s) = v.as_str() {
            return s.parse::<u32>().unwrap_or(0);
        }
    }
    0
}
