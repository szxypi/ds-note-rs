//! Unified error hierarchy and Synology Note Station API error codes.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Known Synology API & Note Station numeric error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SynoErrorCode {
    /// Unknown server error (`100`).
    Unknown,
    /// Session invalid or expired (`105` / `119`).
    SessionExpired(i32),
    /// Item not found (`114`).
    NotFound,
    /// Insufficient privilege (`160`).
    InsufficientPrivilege,
    /// Invalid credentials (`400` / `402`).
    InvalidCredentials(i32),
    /// 2FA OTP required (`403`).
    OtpRequired,
    /// 2FA OTP failed (`404`).
    OtpFailed,
    /// Account blocked after max tries (`407`).
    AutoBlocked,
    /// Password expired (`408..=410`).
    PasswordExpired(i32),
    /// Account locked (`411`).
    AccountLocked,
    /// Note Station item missing (`1003`).
    ItemMissing,
    /// Object does not exist (`1008`).
    ObjectNotExist,
    /// User home service disabled (`1011` / `1040` / `1047`).
    UserHomeDisabled(i32),
    /// Note Station package disabled (`1012` / `1027`).
    PackageDisabled(i32),
    /// Permission denied (`1020` / `1023` / `1028`).
    PermissionDenied(i32),
    /// Parent notebook missing (`1048`).
    ParentNotebookMissing,
    /// Target note missing on `set` (`1049`).
    TargetNoteMissing,
    /// Insufficient quota (`1050`).
    InsufficientSpace,
    /// Note optimistic version conflict (`1064`).
    NoteConflict,
    /// Any other numeric code.
    Other(i32),
}

impl SynoErrorCode {
    /// Maps a numeric Synology JSON `error.code` to [`SynoErrorCode`].
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_types::error::SynoErrorCode;
    ///
    /// assert_eq!(SynoErrorCode::from_code(1064), SynoErrorCode::NoteConflict);
    /// assert_eq!(SynoErrorCode::from_code(403), SynoErrorCode::OtpRequired);
    /// ```
    #[must_use]
    pub const fn from_code(code: i32) -> Self {
        match code {
            100 => Self::Unknown,
            105 | 119 => Self::SessionExpired(code),
            114 => Self::NotFound,
            160 => Self::InsufficientPrivilege,
            400 | 402 => Self::InvalidCredentials(code),
            403 => Self::OtpRequired,
            404 => Self::OtpFailed,
            407 => Self::AutoBlocked,
            408..=410 => Self::PasswordExpired(code),
            411 => Self::AccountLocked,
            1003 => Self::ItemMissing,
            1008 => Self::ObjectNotExist,
            1011 | 1040 | 1047 => Self::UserHomeDisabled(code),
            1012 | 1027 => Self::PackageDisabled(code),
            1020 | 1023 | 1028 => Self::PermissionDenied(code),
            1048 => Self::ParentNotebookMissing,
            1049 => Self::TargetNoteMissing,
            1050 => Self::InsufficientSpace,
            1064 => Self::NoteConflict,
            other => Self::Other(other),
        }
    }

    /// Returns `true` if this error requires re-authentication.
    #[must_use]
    pub const fn requires_reauth(self) -> bool {
        matches!(
            self,
            Self::SessionExpired(_)
                | Self::InvalidCredentials(_)
                | Self::OtpRequired
                | Self::AutoBlocked
                | Self::PasswordExpired(_)
                | Self::AccountLocked
        )
    }
}

/// Errors returned by persistence and local vault operations.
#[derive(Debug, Error)]
pub enum StorageError {
    /// SQLite database operation failed.
    #[error("database error: {0}")]
    Database(String),
    /// Filesystem blob I/O failed.
    #[error("blob I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Requested entity or blob was not found.
    #[error("not found: {0}")]
    NotFound(String),
    /// Credential vault / keyring operation failed.
    #[error("vault error: {0}")]
    Vault(String),
    /// JSON serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serde(String),
}

/// Errors returned by note encryption, decryption, and hashing.
#[derive(Debug, Error)]
pub enum CryptoError {
    /// Invalid Base64 or missing OpenSSL `Salted__` header.
    #[error("invalid ciphertext format: {0}")]
    InvalidFormat(String),
    /// Decryption failed or `NoTeStAtIoNMaGic` prefix check did not match (wrong password).
    #[error("decryption failed or wrong passphrase")]
    BadPassphrase,
    /// Padding or key derivation error.
    #[error("cryptographic failure: {0}")]
    Internal(String),
}

/// Errors returned by `.nsx` archive parsing or creation.
#[derive(Debug, Error)]
pub enum NsxError {
    /// Archive is not a valid PKZIP container (e.g. rejected 7z magic).
    #[error("invalid NSX archive: {0}")]
    InvalidArchive(String),
    /// Missing required manifest or entry.
    #[error("missing NSX entry: {0}")]
    MissingEntry(String),
    /// Underlying I/O or ZIP error.
    #[error("NSX I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Errors returned by network, QuickConnect, TLS, and sync operations.
#[derive(Debug, Clone, Error)]
pub enum ProtocolError {
    /// Local SQLite or filesystem blob storage failure during sync.
    #[error("local storage error: {0}")]
    Storage(String),
    /// HTTP / transport failure.
    #[error("network transport error: {0}")]
    Transport(String),
    /// QuickConnect resolution failed across sites and tunnel.
    #[error("quickconnect resolution failed: {0}")]
    QuickConnect(String),
    /// Untrusted TLS certificate awaiting user TOFU confirmation.
    #[error("untrusted TLS certificate for {host_port} (sha256: {fingerprint})")]
    UntrustedCertificate {
        /// Target `host:port`.
        host_port: String,
        /// Leaf SHA-256 fingerprint.
        fingerprint: String,
    },
    /// Previously pinned TLS certificate changed on reconnect (possible MITM or cert rotation).
    #[error(
        "TLS certificate pin mismatch for {host_port}: expected {expected_fingerprint}, got {actual_fingerprint}"
    )]
    CertificatePinMismatch {
        /// Target `host:port`.
        host_port: String,
        /// Previously trusted leaf SHA-256 fingerprint.
        expected_fingerprint: String,
        /// Newly observed leaf SHA-256 fingerprint.
        actual_fingerprint: String,
    },
    /// Server returned an application-level Synology error.
    #[error("synology API error ({api} code {raw_code}): {message}")]
    Api {
        /// API namespace.
        api: String,
        /// Raw numeric code.
        raw_code: i32,
        /// Parsed error classification.
        code: SynoErrorCode,
        /// Human-readable message.
        message: String,
    },
    /// Package build version on NAS is below minimum supported (`< 207`).
    #[error("server Note Station build {0} is older than required minimum 207")]
    UnsupportedServerBuild(u32),
}

impl ProtocolError {
    /// Returns `true` when failure stems from unreachable NAS, timeout, DNS, or QuickConnect transport.
    #[must_use]
    pub const fn is_network_error(&self) -> bool {
        matches!(self, Self::Transport(_) | Self::QuickConnect(_))
    }

    /// Returns `true` when DSM rejected the request because authentication/session needs renewal.
    #[must_use]
    pub const fn requires_reauth(&self) -> bool {
        matches!(self, Self::Api { code, .. } if code.requires_reauth())
    }
}

/// Top-level application error across crates.
#[derive(Debug, Error)]
pub enum AppError {
    /// Storage layer error.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// Crypto layer error.
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    /// NSX import/export error.
    #[error(transparent)]
    Nsx(#[from] NsxError),
    /// Protocol / sync error.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}
