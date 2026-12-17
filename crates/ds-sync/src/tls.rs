//! `rustls` Trust-On-First-Use (TOFU) SHA-256 certificate fingerprint verifier
//! for self-signed Synology DSM HTTPS endpoints.

use ds_types::{ProtocolError, StorageError, TlsPinRecord, VaultStore};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static RING_PROVIDER: LazyLock<Arc<CryptoProvider>> =
    LazyLock::new(|| Arc::new(ring_provider()));
static STANDARD_ROOTS: LazyLock<Arc<RootCertStore>> =
    LazyLock::new(|| Arc::new(standard_root_store()));
static STANDARD_WEBPKI: LazyLock<Arc<WebPkiServerVerifier>> = LazyLock::new(|| {
    WebPkiServerVerifier::builder_with_provider(STANDARD_ROOTS.clone(), RING_PROVIDER.clone())
        .build()
        .expect("standard webpki verifier")
});

/// Persistence interface for trusted TOFU TLS certificate fingerprints.
pub trait TofuPinStore: Send + Sync {
    /// Loads a previously trusted pin for `host`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if pin storage cannot be read.
    fn load_pin(&self, host: &str) -> Result<Option<TlsPinRecord>, StorageError>;

    /// Saves a trusted pin for `pin.host_port`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if pin storage cannot be written.
    fn save_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError>;
}

/// Adapter bridging any [`VaultStore`] into [`TofuPinStore`].
#[derive(Debug, Clone)]
pub struct VaultPinStore<V: VaultStore>(pub Arc<V>);

impl<V: VaultStore> TofuPinStore for VaultPinStore<V> {
    fn load_pin(&self, host: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        self.0.load_tls_pin(host)
    }

    fn save_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError> {
        self.0.save_tls_pin(pin)
    }
}

/// In-memory [`TofuPinStore`] useful for unit tests and ephemeral sessions.
#[derive(Debug, Default)]
pub struct MemoryPinStore {
    pins: RwLock<HashMap<String, TlsPinRecord>>,
}

impl MemoryPinStore {
    /// Creates an empty in-memory pin store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl TofuPinStore for MemoryPinStore {
    fn load_pin(&self, host: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        Ok(self.pins.read().expect("pin lock").get(host).cloned())
    }

    fn save_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError> {
        self.pins
            .write()
            .expect("pin lock")
            .insert(pin.host_port.clone(), pin.clone());
        Ok(())
    }
}

/// Callback invoked when encountering an unpinned server certificate.
pub type TofuPromptCallback = Arc<dyn Fn(&TlsPinRecord) -> bool + Send + Sync>;

/// Computes the lowercase hex SHA-256 fingerprint of a DER-encoded X.509 certificate.
///
/// # Examples
///
/// ```
/// use ds_sync::tls::cert_sha256_hex;
///
/// let fp = cert_sha256_hex(b"demo-der-cert");
/// assert_eq!(fp.len(), 64);
/// ```
#[must_use]
pub fn cert_sha256_hex(der: &[u8]) -> String {
    hex::encode(Sha256::digest(der))
}

/// Custom `rustls` certificate verifier that verifies standard root CAs (`webpki-roots`)
/// first and falls back to SHA-256 TOFU pinning only when standard CA verification fails.
///
/// Unlike the legacy NW.js app (which opened an external Chromium window to click
/// through certificate errors), `TofuCertVerifier` checks the leaf certificate
/// fingerprint against [`TofuPinStore`] and surfaces untrusted certificates as
/// [`ds_types::ProtocolError::UntrustedCertificate`].
#[derive(Clone)]
pub struct TofuCertVerifier {
    store: Arc<dyn TofuPinStore>,
    prompt: Option<TofuPromptCallback>,
    pin_cache: Arc<RwLock<HashMap<String, TlsPinRecord>>>,
    last_untrusted: Arc<Mutex<Option<TlsPinRecord>>>,
    untrusted_by_host: Arc<Mutex<HashMap<String, TlsPinRecord>>>,
    provider: Arc<CryptoProvider>,
    webpki: Arc<WebPkiServerVerifier>,
}

impl std::fmt::Debug for TofuCertVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TofuCertVerifier").finish_non_exhaustive()
    }
}

impl TofuCertVerifier {
    /// Creates a new [`TofuCertVerifier`] backed by `store`.
    #[must_use]
    pub fn new(store: Arc<dyn TofuPinStore>, prompt: Option<TofuPromptCallback>) -> Self {
        Self {
            store,
            prompt,
            pin_cache: Arc::new(RwLock::new(HashMap::new())),
            last_untrusted: Arc::new(Mutex::new(None)),
            untrusted_by_host: Arc::new(Mutex::new(HashMap::new())),
            provider: RING_PROVIDER.clone(),
            webpki: STANDARD_WEBPKI.clone(),
        }
    }

    fn load_cached_pin(&self, host: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        let key = normalize_host_key(host);
        if let Some(pin) = self.pin_cache.read().expect("pin cache lock").get(&key).cloned() {
            return Ok(Some(pin));
        }
        let loaded = match self.store.load_pin(&key)? {
            Some(pin) => Some(pin),
            None if key != host => self.store.load_pin(host)?,
            None => None,
        };
        if let Some(ref pin) = loaded {
            self.pin_cache
                .write()
                .expect("pin cache lock")
                .insert(key, pin.clone());
        }
        Ok(loaded)
    }

    fn cache_pin(&self, record: &TlsPinRecord) {
        self.pin_cache
            .write()
            .expect("pin cache lock")
            .insert(normalize_host_key(&record.host_port), record.clone());
    }

    fn record_untrusted(&self, record: TlsPinRecord) {
        self.untrusted_by_host
            .lock()
            .expect("untrusted map lock")
            .insert(normalize_host_key(&record.host_port), record.clone());
        *self.last_untrusted.lock().expect("untrusted lock") = Some(record);
    }

    /// Returns and clears the most recent untrusted certificate observed during a failed handshake.
    #[must_use]
    pub fn take_last_untrusted(&self) -> Option<TlsPinRecord> {
        let record = self.last_untrusted.lock().expect("untrusted lock").take();
        if let Some(ref r) = record {
            self.untrusted_by_host
                .lock()
                .expect("untrusted map lock")
                .remove(&normalize_host_key(&r.host_port));
        }
        record
    }

    /// Returns and clears the untrusted certificate observed for `host` (if any).
    #[must_use]
    pub fn take_last_untrusted_for_host(&self, host: &str) -> Option<TlsPinRecord> {
        let key = normalize_host_key(host);
        let record = self
            .untrusted_by_host
            .lock()
            .expect("untrusted map lock")
            .remove(&key);
        if record.is_some() {
            let mut last = self.last_untrusted.lock().expect("untrusted lock");
            if last
                .as_ref()
                .is_some_and(|r| normalize_host_key(&r.host_port) == key)
            {
                *last = None;
            }
        }
        record
    }

    /// Explicitly trusts a certificate record in the backing pin store.
    ///
    /// # Errors
    /// Returns [`StorageError`] if persistence fails.
    pub fn trust_certificate(&self, record: &TlsPinRecord) -> Result<(), StorageError> {
        self.store.save_pin(record)?;
        self.cache_pin(record);
        Ok(())
    }
}

fn normalize_host_key(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

pub(crate) fn extract_tls_cert_error(
    mut err: &(dyn std::error::Error + 'static),
) -> Option<ProtocolError> {
    loop {
        let msg = err.to_string();
        if let Some((_, rest)) = msg.split_once("TOFU_PIN_MISMATCH:") {
            let mut parts = rest.rsplitn(3, ':');
            if let (Some(actual_raw), Some(expected_raw), Some(host)) =
                (parts.next(), parts.next(), parts.next())
            {
                let actual = actual_raw
                    .split(|c: char| !c.is_ascii_hexdigit())
                    .next()
                    .unwrap_or_default();
                let expected = expected_raw
                    .split(|c: char| !c.is_ascii_hexdigit())
                    .next()
                    .unwrap_or_default();
                if !host.is_empty() && !expected.is_empty() && !actual.is_empty() {
                    return Some(ProtocolError::CertificatePinMismatch {
                        host_port: host.to_owned(),
                        expected_fingerprint: expected.to_owned(),
                        actual_fingerprint: actual.to_owned(),
                    });
                }
            }
        }
        if let Some((_, rest)) = msg.split_once("UNTRUSTED_CERT:") {
            let mut parts = rest.rsplitn(2, ':');
            if let (Some(fp_raw), Some(host)) = (parts.next(), parts.next()) {
                let fp = fp_raw
                    .split(|c: char| !c.is_ascii_hexdigit())
                    .next()
                    .unwrap_or_default();
                if !host.is_empty() && !fp.is_empty() {
                    return Some(ProtocolError::UntrustedCertificate {
                        host_port: host.to_owned(),
                        fingerprint: fp.to_owned(),
                    });
                }
            }
        }
        err = err.source()?;
    }
}

impl ServerCertVerifier for TofuCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if self
            .webpki
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .is_ok()
        {
            return Ok(ServerCertVerified::assertion());
        }

        let host = server_name.to_str().into_owned();
        let fingerprint = cert_sha256_hex(end_entity.as_ref());
        let existing = self
            .load_cached_pin(&host)
            .map_err(|e| TlsError::General(format!("pin store load failed: {e}")))?;

        if let Some(pin) = existing {
            if pin.sha256_fingerprint.eq_ignore_ascii_case(&fingerprint) {
                return Ok(ServerCertVerified::assertion());
            }
            let mismatch = TlsPinRecord {
                host_port: host.clone(),
                sha256_fingerprint: fingerprint.clone(),
                subject: format!("PIN MISMATCH (expected {})", pin.sha256_fingerprint),
                trusted_at: now_epoch(),
            };
            self.record_untrusted(mismatch);
            return Err(TlsError::General(format!(
                "TOFU_PIN_MISMATCH:{host}:{}:{fingerprint}",
                pin.sha256_fingerprint
            )));
        }

        let candidate = TlsPinRecord {
            host_port: host.clone(),
            sha256_fingerprint: fingerprint.clone(),
            subject: host.clone(),
            trusted_at: now_epoch(),
        };

        if let Some(cb) = &self.prompt
            && cb(&candidate)
        {
            self.store
                .save_pin(&candidate)
                .map_err(|e| TlsError::General(format!("pin store save failed: {e}")))?;
            self.cache_pin(&candidate);
            return Ok(ServerCertVerified::assertion());
        }

        self.record_untrusted(candidate);
        Err(TlsError::General(format!(
            "UNTRUSTED_CERT:{host}:{fingerprint}"
        )))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Builds a `rustls::ClientConfig` wired with [`TofuCertVerifier`].
#[must_use]
pub fn build_tls_client_config(verifier: Arc<TofuCertVerifier>) -> ClientConfig {
    ClientConfig::builder_with_provider(RING_PROVIDER.clone())
        .with_safe_default_protocol_versions()
        .expect("safe TLS protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth()
}

/// Builds a standard CA-verifying `rustls::ClientConfig` using `webpki-roots`.
#[must_use]
pub fn build_standard_tls_client_config() -> ClientConfig {
    ClientConfig::builder_with_provider(RING_PROVIDER.clone())
        .with_safe_default_protocol_versions()
        .expect("safe TLS protocol versions")
        .with_root_certificates((*STANDARD_ROOTS).clone())
        .with_no_client_auth()
}

/// Builds a standard CA-verifying `reqwest::Client` for QuickConnect directory/relay calls.
///
/// # Errors
/// Returns [`ProtocolError::Transport`] if the underlying `reqwest::Client` fails to build.
pub fn build_standard_http_client(timeout: Duration) -> Result<reqwest::Client, ProtocolError> {
    reqwest::Client::builder()
        .use_preconfigured_tls(build_standard_tls_client_config())
        .redirect(reqwest::redirect::Policy::none())
        .cookie_store(true)
        .connect_timeout(timeout.min(Duration::from_secs(6)))
        .timeout(timeout)
        .build()
        .map_err(|e| ProtocolError::Transport(format!("build standard http client: {e}")))
}

fn standard_root_store() -> RootCertStore {
    RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
}

// Workspace Cargo.toml configures rustls with `ring` rather than `aws-lc-rs`.
#[allow(deprecated)]
fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tofu_pin_allows_matching_and_blocks_untrusted_or_mismatched() {
        let store = Arc::new(MemoryPinStore::new());
        let verifier = TofuCertVerifier::new(store.clone(), None);
        let cert_a = CertificateDer::from(vec![1u8, 2, 3, 4]);
        let cert_b = CertificateDer::from(vec![5u8, 6, 7, 8]);
        let server = ServerName::try_from("nas.local").unwrap();

        let err = verifier
            .verify_server_cert(&cert_a, &[], &server, &[], UnixTime::now())
            .unwrap_err();
        assert!(err.to_string().contains("UNTRUSTED_CERT"));
        let untrusted = verifier.take_last_untrusted().expect("recorded");
        assert_eq!(untrusted.sha256_fingerprint, cert_sha256_hex(b"\x01\x02\x03\x04"));

        verifier.trust_certificate(&untrusted).unwrap();
        assert!(
            verifier
                .verify_server_cert(&cert_a, &[], &server, &[], UnixTime::now())
                .is_ok()
        );
        let mismatch = verifier
            .verify_server_cert(&cert_b, &[], &server, &[], UnixTime::now())
            .unwrap_err();
        assert!(mismatch.to_string().contains("TOFU_PIN_MISMATCH"));
    }

    #[test]
    fn extract_tls_cert_error_parses_wrapped_pin_mismatch() {
        let io_err = std::io::Error::other("TOFU_PIN_MISMATCH:nas.local:5001:deadbeef:cafebabe");
        let parsed = extract_tls_cert_error(&io_err).expect("parsed pin mismatch");
        match parsed {
            ProtocolError::CertificatePinMismatch {
                host_port,
                expected_fingerprint,
                actual_fingerprint,
            } => {
                assert_eq!(host_port, "nas.local:5001");
                assert_eq!(expected_fingerprint, "deadbeef");
                assert_eq!(actual_fingerprint, "cafebabe");
            }
            other => panic!("expected pin mismatch, got {other:?}"),
        }
    }
}
