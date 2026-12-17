//! AES-256-GCM + Argon2id envelope encryption and private atomic file I/O for [`crate::vault`].

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ds_types::{ServerInfo, StorageError, TlsPinRecord};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;
use zeroize::Zeroizing;

pub(crate) const MAX_VAULT_FILE_BYTES: u64 = 4 * 1024 * 1024;
const VAULT_V2_AAD: &[u8] = b"ds-note-rs-vault-v2";
pub(crate) type DerivedKeyCache = Mutex<Option<(Vec<u8>, Zeroizing<[u8; 32]>)>>;

#[derive(Clone, Serialize, Deserialize, Default)]
pub(crate) struct VaultPayload {
    pub(crate) server_info: Option<ServerInfo>,
    pub(crate) secrets: BTreeMap<String, String>,
}

impl fmt::Debug for VaultPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultPayload")
            .field("has_server_info", &self.server_info.is_some())
            .field("secret_accounts", &self.secrets.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EncryptedEnvelope {
    version: u8,
    salt_b64: String,
    nonce_b64: String,
    ciphertext_b64: String,
}

#[derive(Clone)]
pub(crate) enum KeyMaterial {
    Passphrase(Zeroizing<String>),
    MasterKey(Zeroizing<[u8; 32]>),
}

impl KeyMaterial {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Passphrase(p) => p.as_bytes(),
            Self::MasterKey(k) => k.as_slice(),
        }
    }
}

pub(crate) fn decode_master_key(encoded: &str) -> Result<Zeroizing<[u8; 32]>, StorageError> {
    let bytes = Zeroizing::new(
        B64.decode(encoded.trim())
            .map_err(|e| StorageError::Vault(format!("invalid vault master key encoding: {e}")))?,
    );
    let arr: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| StorageError::Vault("invalid vault master key length (expected 32 bytes)".to_owned()))?;
    Ok(Zeroizing::new(arr))
}

pub(crate) fn encode_master_key(key: &[u8; 32]) -> Zeroizing<String> {
    Zeroizing::new(B64.encode(key))
}

pub(crate) fn generate_master_key() -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0_u8; 32]);
    OsRng.fill_bytes(&mut *key);
    key
}

fn derive_aes_key(ikm: &[u8], salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, StorageError> {
    let params = Params::new(19 * 1024, 2, 1, Some(32))
        .map_err(|e| StorageError::Vault(format!("invalid Argon2id params: {e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0_u8; 32]);
    argon2
        .hash_password_into(ikm, salt, &mut *key)
        .map_err(|e| StorageError::Vault(format!("Argon2id derivation failed: {e}")))?;
    Ok(key)
}

pub(crate) fn derive_or_cached_aes_key(
    ikm: &[u8],
    salt: &[u8],
    cache: Option<&DerivedKeyCache>,
) -> Result<Zeroizing<[u8; 32]>, StorageError> {
    if let Some(m) = cache
        && let Ok(guard) = m.lock()
        && let Some((cached_salt, cached_key)) = guard.as_ref()
        && cached_salt.as_slice() == salt
    {
        return Ok(cached_key.clone());
    }
    let key = derive_aes_key(ikm, salt)?;
    if let Some(m) = cache
        && let Ok(mut guard) = m.lock()
    {
        *guard = Some((salt.to_vec(), key.clone()));
    }
    Ok(key)
}

pub(crate) fn read_capped_private_string(
    path: &Path,
    max_bytes: u64,
    kind: &str,
) -> Result<Zeroizing<String>, StorageError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(StorageError::Vault(format!(
            "refusing to read symlink at {}",
            path.display()
        )));
    }
    if meta.len() > max_bytes {
        return Err(StorageError::Vault(format!(
            "{kind} file exceeds maximum allowed size ({} > {max_bytes})",
            meta.len()
        )));
    }
    let file = File::open(path)?;
    let mut buf = Zeroizing::new(Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0)));
    (&file).take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(StorageError::Vault(format!(
            "{kind} file exceeds maximum allowed size"
        )));
    }
    let s = String::from_utf8(std::mem::take(&mut *buf))
        .map_err(|e| StorageError::Vault(format!("invalid UTF-8 in {kind} file: {e}")))?;
    Ok(Zeroizing::new(s))
}

pub(crate) fn read_encrypted_payload(
    path: &Path,
    key_material: &KeyMaterial,
    key_cache: Option<&DerivedKeyCache>,
) -> Result<VaultPayload, StorageError> {
    if !path.exists() {
        return Ok(VaultPayload::default());
    }
    let raw = read_capped_private_string(path, MAX_VAULT_FILE_BYTES, "vault")?;
    let env: EncryptedEnvelope =
        serde_json::from_str(&raw).map_err(|e| StorageError::Vault(e.to_string()))?;
    let aad: &[u8] = match env.version {
        1 => &[],
        2 => VAULT_V2_AAD,
        other => {
            return Err(StorageError::Vault(format!(
                "unsupported vault version {other}"
            )));
        }
    };
    let salt = B64
        .decode(env.salt_b64)
        .map_err(|e| StorageError::Vault(format!("invalid salt: {e}")))?;
    let nonce_bytes = B64
        .decode(env.nonce_b64)
        .map_err(|e| StorageError::Vault(format!("invalid nonce: {e}")))?;
    let ciphertext = B64
        .decode(env.ciphertext_b64)
        .map_err(|e| StorageError::Vault(format!("invalid ciphertext: {e}")))?;
    if nonce_bytes.len() != 12 {
        return Err(StorageError::Vault("invalid AES-GCM nonce length".to_owned()));
    }

    let key = derive_or_cached_aes_key(key_material.as_bytes(), &salt, key_cache)?;
    let cipher = Aes256Gcm::new_from_slice(&*key)
        .map_err(|e| StorageError::Vault(format!("cipher init failed: {e}")))?;
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: ciphertext.as_slice(),
                    aad,
                },
            )
            .map_err(|_| StorageError::Vault("vault decryption failed".to_owned()))?,
    );

    serde_json::from_slice(&plaintext).map_err(|e| StorageError::Vault(e.to_string()))
}

pub(crate) fn write_encrypted_payload(
    path: &Path,
    key_material: &KeyMaterial,
    payload: &VaultPayload,
    key_cache: Option<&DerivedKeyCache>,
) -> Result<(), StorageError> {
    let plaintext = Zeroizing::new(
        serde_json::to_vec(payload).map_err(|e| StorageError::Vault(e.to_string()))?,
    );
    let mut salt = [0_u8; 16];
    let mut nonce_bytes = [0_u8; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce_bytes);

    let key = derive_or_cached_aes_key(key_material.as_bytes(), &salt, key_cache)?;
    let cipher = Aes256Gcm::new_from_slice(&*key)
        .map_err(|e| StorageError::Vault(format!("cipher init failed: {e}")))?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext.as_slice(),
                aad: VAULT_V2_AAD,
            },
        )
        .map_err(|e| StorageError::Vault(format!("vault encryption failed: {e}")))?;

    let env = EncryptedEnvelope {
        version: 2,
        salt_b64: B64.encode(salt),
        nonce_b64: B64.encode(nonce_bytes),
        ciphertext_b64: B64.encode(ciphertext),
    };
    let json = Zeroizing::new(
        serde_json::to_vec_pretty(&env).map_err(|e| StorageError::Vault(e.to_string()))?,
    );
    write_private_atomic(path, &json)
}

pub(crate) fn read_pins_map(path: &Path) -> Result<BTreeMap<String, TlsPinRecord>, StorageError> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = read_capped_private_string(path, MAX_VAULT_FILE_BYTES, "tls pins")?;
    serde_json::from_str(&raw).map_err(|e| StorageError::Vault(e.to_string()))
}

pub(crate) fn write_pins_map(
    path: &Path,
    map: &BTreeMap<String, TlsPinRecord>,
) -> Result<(), StorageError> {
    let json = serde_json::to_vec_pretty(map).map_err(|e| StorageError::Vault(e.to_string()))?;
    write_private_atomic(path, &json)
}

fn ensure_private_parent_dir(parent: &Path) -> Result<(), StorageError> {
    match fs::symlink_metadata(parent) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(StorageError::Vault(format!(
                "refusing symlink vault directory at {}",
                parent.display()
            )));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir_all(parent)?,
        Err(e) => return Err(StorageError::Io(e)),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn write_private_atomic(target: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    ensure_private_parent_dir(parent)?;
    if matches!(fs::symlink_metadata(target), Ok(m) if m.file_type().is_symlink()) {
        return Err(StorageError::Vault(format!(
            "refusing to overwrite symlink at {}",
            target.display()
        )));
    }
    let mut rnd = [0_u8; 16];
    OsRng.fill_bytes(&mut rnd);
    let tmp_path = parent.join(format!(
        ".{}.tmp.{}",
        target.file_name().and_then(|s| s.to_str()).unwrap_or("vault"),
        hex::encode(rnd)
    ));

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(StorageError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(StorageError::Io(err));
    }
    Ok(())
}
