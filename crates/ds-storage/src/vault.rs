//! Secure credential, session, and TLS pin storage implementing [`ds_types::VaultStore`].
//!
//! Uses the OS keyring (`keyring` crate) when available and falls back to an
//! authenticated encrypted file store (`vault.enc.json`) protected by a random
//! 32-byte master key (stored in the OS keyring or a `0600` `vault.key` file),
//! `OsRng` salts/nonces, Argon2id key derivation, and AES-256-GCM encryption.

use crate::vault_crypto::{
    DerivedKeyCache, KeyMaterial, MAX_VAULT_FILE_BYTES, VaultPayload, decode_master_key,
    encode_master_key, generate_master_key, read_capped_private_string, read_encrypted_payload,
    read_pins_map, write_encrypted_payload, write_pins_map, write_private_atomic,
};
use ds_types::{ServerInfo, StorageError, TlsPinRecord, VaultStore};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::Zeroizing;

const DEFAULT_SERVICE: &str = "ds-note-rs";
const SERVER_INFO_ACCOUNT: &str = "__server_info__";
const MASTER_KEY_ACCOUNT: &str = "__vault_master_key__";
const TRACKED_ACCOUNTS_KEY: &str = "__vault_accounts__";
const VAULT_FILE: &str = "vault.enc.json";
const MASTER_KEY_FILE: &str = "vault.key";
const PINS_FILE: &str = "tls_pins.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendMode {
    KeyringWithFallback,
    FileOnly,
}

trait KeyringBackend: Send + Sync {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, keyring::Error>;
    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), keyring::Error>;
    fn delete(&self, service: &str, account: &str) -> Result<(), keyring::Error>;
}

struct OsKeyring;

impl KeyringBackend for OsKeyring {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, keyring::Error> {
        keyring_get(service, account)
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), keyring::Error> {
        keyring_set(service, account, secret)
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), keyring::Error> {
        keyring_delete(service, account)
    }
}

fn scoped_service_name(data_dir: &Path) -> String {
    let canonical = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in canonical.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{DEFAULT_SERVICE}:{hash:016x}")
}

/// Hybrid OS keyring + Argon2id/AES-256-GCM fallback credential vault.
pub struct CredentialVault {
    data_dir: PathBuf,
    service_name: String,
    key_material: KeyMaterial,
    mode: BackendMode,
    keyring: Box<dyn KeyringBackend>,
    lock: Mutex<()>,
    derived_cache: DerivedKeyCache,
}

impl CredentialVault {
    /// Opens a credential vault rooted at `data_dir`, preferring the OS keyring and
    /// falling back to Argon2id + AES-256-GCM encrypted local storage protected by a
    /// random 32-byte master key stored in the OS keyring or a `0600` `vault.key` file.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] or [`StorageError::Vault`] if directory creation or
    /// master-key loading fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_storage::vault::CredentialVault;
    /// use ds_types::VaultStore;
    ///
    /// let tmp = tempfile::tempdir().unwrap();
    /// let vault = CredentialVault::open_file_only(tmp.path(), "test-passphrase").unwrap();
    /// vault.save_secret("alice", "s3cr3t").unwrap();
    /// assert_eq!(vault.load_secret("alice").unwrap().as_deref(), Some("s3cr3t"));
    /// ```
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, StorageError> {
        let dir = data_dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let service_name = scoped_service_name(&dir);
        let backend = OsKeyring;
        let master_key = load_or_init_master_key(&service_name, &dir, &backend)?;
        Ok(Self {
            data_dir: dir,
            service_name,
            key_material: KeyMaterial::MasterKey(master_key),
            mode: BackendMode::KeyringWithFallback,
            keyring: Box::new(backend),
            lock: Mutex::new(()),
            derived_cache: Mutex::new(None),
        })
    }

    /// Opens a credential vault in encrypted-file-only mode using an explicit passphrase
    /// (bypassing the OS keyring, useful for deterministic tests and portable profiles).
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] or [`StorageError::Vault`] if `data_dir` creation fails
    /// or `passphrase` is empty.
    pub fn open_file_only(
        data_dir: impl AsRef<Path>,
        passphrase: impl Into<String>,
    ) -> Result<Self, StorageError> {
        let pass = passphrase.into();
        if pass.is_empty() {
            return Err(StorageError::Vault(
                "vault passphrase must not be empty".to_owned(),
            ));
        }
        let dir = data_dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            data_dir: dir.clone(),
            service_name: scoped_service_name(&dir),
            key_material: KeyMaterial::Passphrase(Zeroizing::new(pass)),
            mode: BackendMode::FileOnly,
            keyring: Box::new(OsKeyring),
            lock: Mutex::new(()),
            derived_cache: Mutex::new(None),
        })
    }

    /// Returns the vault storage directory.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Returns all trusted TLS certificate pins currently persisted.
    ///
    /// # Errors
    /// Returns [`StorageError::Vault`] or [`StorageError::Io`] if reading fails.
    pub fn list_tls_pins(&self) -> Result<Vec<TlsPinRecord>, StorageError> {
        let _guard = self.lock_vault()?;
        let map = read_pins_map(&self.pins_path())?;
        Ok(map.into_values().collect())
    }

    /// Removes a trusted TLS pin for `host_port`.
    ///
    /// # Errors
    /// Returns [`StorageError`] if updating the pin store fails.
    pub fn remove_tls_pin(&self, host_port: &str) -> Result<bool, StorageError> {
        let _guard = self.lock_vault()?;
        let path = self.pins_path();
        let mut map = read_pins_map(&path)?;
        let removed = map.remove(host_port).is_some();
        if removed {
            write_pins_map(&path, &map)?;
        }
        Ok(removed)
    }

    fn lock_vault(&self) -> Result<std::sync::MutexGuard<'_, ()>, StorageError> {
        self.lock
            .lock()
            .map_err(|e| StorageError::Vault(format!("vault lock poisoned: {e}")))
    }

    fn vault_path(&self) -> PathBuf {
        self.data_dir.join(VAULT_FILE)
    }

    fn pins_path(&self) -> PathBuf {
        self.data_dir.join(PINS_FILE)
    }

    fn read_fallback_payload(&self) -> Result<VaultPayload, StorageError> {
        read_encrypted_payload(
            &self.vault_path(),
            &self.key_material,
            Some(&self.derived_cache),
        )
    }

    fn write_fallback_payload(&self, payload: &VaultPayload) -> Result<(), StorageError> {
        write_encrypted_payload(
            &self.vault_path(),
            &self.key_material,
            payload,
            Some(&self.derived_cache),
        )
    }

    fn record_keyring_account(&self, account: &str) {
        let mut accounts = self.load_tracked_keyring_accounts();
        if accounts.insert(account.to_owned())
            && let Ok(json) = serde_json::to_string(&accounts)
        {
            let _ = self.keyring.set(&self.service_name, TRACKED_ACCOUNTS_KEY, &json);
        }
    }

    fn load_tracked_keyring_accounts(&self) -> BTreeSet<String> {
        match self.keyring.get(&self.service_name, TRACKED_ACCOUNTS_KEY) {
            Ok(Some(json)) => serde_json::from_str(&json).unwrap_or_default(),
            _ => BTreeSet::new(),
        }
    }
}

impl VaultStore for CredentialVault {
    fn save_server_info(&self, info: &ServerInfo) -> Result<(), StorageError> {
        let _guard = self.lock_vault()?;
        let json = serde_json::to_string(info).map_err(|e| StorageError::Vault(e.to_string()))?;
        if self.mode == BackendMode::KeyringWithFallback {
            if self.keyring.set(&self.service_name, SERVER_INFO_ACCOUNT, &json).is_ok() {
                if self.vault_path().exists() {
                    let mut payload = self.read_fallback_payload()?;
                    if payload.server_info.take().is_some() {
                        self.write_fallback_payload(&payload)?;
                    }
                }
                return Ok(());
            }
            let _ = self.keyring.delete(&self.service_name, SERVER_INFO_ACCOUNT);
        }
        let mut payload = self.read_fallback_payload()?;
        payload.server_info = Some(info.clone());
        self.write_fallback_payload(&payload)
    }

    fn load_server_info(&self) -> Result<Option<ServerInfo>, StorageError> {
        let _guard = self.lock_vault()?;
        if self.mode == BackendMode::KeyringWithFallback
            && let Ok(Some(json)) = self.keyring.get(&self.service_name, SERVER_INFO_ACCOUNT)
        {
            let info: ServerInfo =
                serde_json::from_str(&json).map_err(|e| StorageError::Vault(e.to_string()))?;
            return Ok(Some(info));
        }
        let payload = self.read_fallback_payload()?;
        Ok(payload.server_info)
    }

    fn clear_session(&self) -> Result<(), StorageError> {
        let _guard = self.lock_vault()?;
        let mut accounts_to_delete = BTreeSet::new();

        if self.mode == BackendMode::KeyringWithFallback {
            if let Ok(Some(json)) = self.keyring.get(&self.service_name, SERVER_INFO_ACCOUNT)
                && let Ok(info) = serde_json::from_str::<ServerInfo>(&json)
            {
                accounts_to_delete.insert(info.username);
            }
            accounts_to_delete.extend(self.load_tracked_keyring_accounts());
        }

        let mut payload = self.read_fallback_payload()?;
        accounts_to_delete.extend(payload.secrets.keys().cloned());
        if let Some(ref info) = payload.server_info {
            accounts_to_delete.insert(info.username.clone());
        }

        if self.mode == BackendMode::KeyringWithFallback {
            for acc in &accounts_to_delete {
                if acc != MASTER_KEY_ACCOUNT {
                    let _ = self.keyring.delete(&self.service_name, acc);
                }
            }
            let _ = self.keyring.delete(&self.service_name, SERVER_INFO_ACCOUNT);
            let _ = self.keyring.delete(&self.service_name, TRACKED_ACCOUNTS_KEY);
        }

        payload.server_info = None;
        payload.secrets.clear();
        if let Ok(mut cache) = self.derived_cache.lock() {
            *cache = None;
        }
        let vault_path = self.vault_path();
        if vault_path.exists() {
            match fs::remove_file(&vault_path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(StorageError::Io(e)),
            }
        }
        Ok(())
    }

    fn save_secret(&self, account: &str, secret: &str) -> Result<(), StorageError> {
        validate_secret_account(account)?;
        let _guard = self.lock_vault()?;
        if self.mode == BackendMode::KeyringWithFallback {
            if self.keyring.set(&self.service_name, account, secret).is_ok() {
                self.record_keyring_account(account);
                if self.vault_path().exists() {
                    let mut payload = self.read_fallback_payload()?;
                    if payload.secrets.remove(account).is_some() {
                        self.write_fallback_payload(&payload)?;
                    }
                }
                return Ok(());
            }
            let _ = self.keyring.delete(&self.service_name, account);
        }
        tracing::debug!(
            account,
            "OS keyring unavailable; persisting secret in encrypted fallback vault"
        );
        let mut payload = self.read_fallback_payload()?;
        payload.secrets.insert(account.to_owned(), secret.to_owned());
        self.write_fallback_payload(&payload)
    }

    fn load_secret(&self, account: &str) -> Result<Option<String>, StorageError> {
        validate_secret_account(account)?;
        let _guard = self.lock_vault()?;
        if self.mode == BackendMode::KeyringWithFallback
            && let Ok(Some(secret)) = self.keyring.get(&self.service_name, account)
        {
            return Ok(Some(secret));
        }
        let payload = self.read_fallback_payload()?;
        Ok(payload.secrets.get(account).cloned())
    }

    fn save_tls_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError> {
        let _guard = self.lock_vault()?;
        let path = self.pins_path();
        let mut map = read_pins_map(&path)?;
        map.insert(pin.host_port.clone(), pin.clone());
        write_pins_map(&path, &map)
    }

    fn load_tls_pin(&self, host_port: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        let _guard = self.lock_vault()?;
        let map = read_pins_map(&self.pins_path())?;
        Ok(map.get(host_port).cloned())
    }
}

fn validate_secret_account(account: &str) -> Result<(), StorageError> {
    if account.trim().is_empty()
        || account == SERVER_INFO_ACCOUNT
        || account == MASTER_KEY_ACCOUNT
        || account == TRACKED_ACCOUNTS_KEY
        || account.starts_with("__vault_")
    {
        return Err(StorageError::Vault(format!(
            "reserved or invalid vault account name: '{account}'"
        )));
    }
    Ok(())
}

fn load_or_init_master_key(
    service: &str,
    data_dir: &Path,
    keyring: &dyn KeyringBackend,
) -> Result<Zeroizing<[u8; 32]>, StorageError> {
    let keyring_err = match keyring.get(service, MASTER_KEY_ACCOUNT) {
        Ok(Some(encoded)) => return decode_master_key(&encoded),
        Ok(None) => None,
        Err(keyring::Error::NoEntry) => None,
        Err(err) => Some(err),
    };

    let keyfile = data_dir.join(MASTER_KEY_FILE);
    if keyfile.exists() {
        let raw = read_capped_private_string(&keyfile, MAX_VAULT_FILE_BYTES, "vault master key")?;
        return decode_master_key(&raw);
    }

    let vault_exists = data_dir.join(VAULT_FILE).exists();
    if vault_exists {
        let reason = keyring_err
            .map(|e| format!("keyring unavailable while vault exists: {e}"))
            .unwrap_or_else(|| "vault master key missing while encrypted vault exists".to_owned());
        return Err(StorageError::Vault(reason));
    }
    if let Some(err) = keyring_err {
        tracing::warn!(error = %err, "OS keyring unavailable when initializing vault master key; using private keyfile");
    }

    let key = generate_master_key();
    let encoded = encode_master_key(&key);
    if keyring.set(service, MASTER_KEY_ACCOUNT, &encoded).is_err() {
        write_private_atomic(&keyfile, encoded.as_bytes())?;
    }
    Ok(key)
}

fn keyring_set(service: &str, account: &str, secret: &str) -> Result<(), keyring::Error> {
    let entry = keyring::Entry::new(service, account)?;
    entry.set_password(secret)?;
    // Verify persistence across a fresh Entry handle (rejects keyring's in-memory mock backend).
    let probe = keyring::Entry::new(service, account)?;
    match probe.get_password() {
        Ok(read_back) if read_back == secret => Ok(()),
        Ok(_) => Err(keyring::Error::PlatformFailure(
            "keyring read-back mismatch".into(),
        )),
        Err(err) => Err(err),
    }
}

fn keyring_get(service: &str, account: &str) -> Result<Option<String>, keyring::Error> {
    let entry = keyring::Entry::new(service, account)?;
    match entry.get_password() {
        Ok(val) => Ok(Some(val)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(err),
    }
}

fn keyring_delete(service: &str, account: &str) -> Result<(), keyring::Error> {
    let entry = keyring::Entry::new(service, account)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BackendMode, CredentialVault, KeyringBackend, MASTER_KEY_ACCOUNT, SERVER_INFO_ACCOUNT,
        VAULT_FILE, load_or_init_master_key, scoped_service_name,
    };
    use crate::vault_crypto::{KeyMaterial, generate_master_key, write_private_atomic};
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    use argon2::Argon2;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;
    use ds_types::{ServerInfo, VaultStore};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MockKeyringState {
        entries: HashMap<(String, String), String>,
        fail_set: bool,
        fail_get: bool,
    }

    #[derive(Clone, Default)]
    struct MockKeyring(Arc<Mutex<MockKeyringState>>);

    impl KeyringBackend for MockKeyring {
        fn get(&self, service: &str, account: &str) -> Result<Option<String>, keyring::Error> {
            let guard = self.0.lock().unwrap();
            if guard.fail_get {
                return Err(keyring::Error::PlatformFailure("simulated get failure".into()));
            }
            Ok(guard
                .entries
                .get(&(service.to_owned(), account.to_owned()))
                .cloned())
        }

        fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), keyring::Error> {
            let mut guard = self.0.lock().unwrap();
            if guard.fail_set {
                return Err(keyring::Error::PlatformFailure("simulated failure".into()));
            }
            guard
                .entries
                .insert((service.to_owned(), account.to_owned()), secret.to_owned());
            Ok(())
        }

        fn delete(&self, service: &str, account: &str) -> Result<(), keyring::Error> {
            let mut guard = self.0.lock().unwrap();
            guard
                .entries
                .remove(&(service.to_owned(), account.to_owned()));
            Ok(())
        }
    }

    #[test]
    fn scoped_service_name_isolates_distinct_data_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_a = tmp.path().join("profile_a");
        let dir_b = tmp.path().join("profile_b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        assert_ne!(scoped_service_name(&dir_a), scoped_service_name(&dir_b));
        assert_eq!(scoped_service_name(&dir_a), scoped_service_name(&dir_a));
    }

    #[test]
    fn fallback_save_deletes_stale_keyring_entry_for_secret_and_server_info() {
        let tmp = tempfile::tempdir().unwrap();
        let mock = MockKeyring::default();
        let vault = CredentialVault {
            data_dir: tmp.path().to_path_buf(),
            service_name: scoped_service_name(tmp.path()),
            key_material: KeyMaterial::MasterKey(generate_master_key()),
            mode: BackendMode::KeyringWithFallback,
            keyring: Box::new(mock.clone()),
            lock: Mutex::new(()),
            derived_cache: Mutex::new(None),
        };

        let info1 = ServerInfo {
            host: "https://old.local:5001".to_owned(),
            server_input: "old.local".to_owned(),
            username: "alice".to_owned(),
            sid: "sid-old".to_owned(),
            did: None,
            syno_token: None,
            quickconnect: false,
            quick_id: None,
            uid: 1,
            is_admin: false,
            build_version: 813,
        };
        vault.save_server_info(&info1).unwrap();
        vault.save_secret("alice", "old-pw").unwrap();

        // Simulate keyring write failure (e.g. CredMan blob size limit or transient error)
        mock.0.lock().unwrap().fail_set = true;

        let mut info2 = info1.clone();
        info2.sid = "sid-new".to_owned();
        vault.save_server_info(&info2).unwrap();
        vault.save_secret("alice", "new-pw").unwrap();

        assert_eq!(vault.load_secret("alice").unwrap().as_deref(), Some("new-pw"));
        assert_eq!(
            vault.load_server_info().unwrap().map(|i| i.sid),
            Some("sid-new".to_owned())
        );
        assert!(
            mock.get(&vault.service_name, SERVER_INFO_ACCOUNT)
                .unwrap()
                .is_none()
        );
        assert!(mock.get(&vault.service_name, "alice").unwrap().is_none());

        // When keyring recovers, writing to keyring clears stale fallback copy too
        mock.0.lock().unwrap().fail_set = false;
        vault.save_secret("alice", "keyring-again").unwrap();
        assert_eq!(
            vault.load_secret("alice").unwrap().as_deref(),
            Some("keyring-again")
        );
    }

    #[test]
    fn rejects_reserved_vault_accounts_and_preserves_master_key_on_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let mock = MockKeyring::default();
        let master = generate_master_key();
        let svc = scoped_service_name(tmp.path());
        mock.set(
            &svc,
            MASTER_KEY_ACCOUNT,
            &crate::vault_crypto::encode_master_key(&master),
        )
        .unwrap();
        let vault = CredentialVault {
            data_dir: tmp.path().to_path_buf(),
            service_name: svc.clone(),
            key_material: KeyMaterial::MasterKey(master.clone()),
            mode: BackendMode::KeyringWithFallback,
            keyring: Box::new(mock.clone()),
            lock: Mutex::new(()),
            derived_cache: Mutex::new(None),
        };

        for bad in ["", "   ", "__server_info__", "__vault_master_key__", "__vault_accounts__", "__vault_custom"] {
            assert!(vault.save_secret(bad, "pw").is_err(), "expected save_secret('{bad}') to fail");
            assert!(vault.load_secret(bad).is_err(), "expected load_secret('{bad}') to fail");
        }

        vault.save_secret("alice", "pw").unwrap();
        vault.clear_session().unwrap();
        assert!(mock.get(&svc, MASTER_KEY_ACCOUNT).unwrap().is_some());
        assert!(!tmp.path().join(VAULT_FILE).exists());
    }

    #[test]
    fn refuses_new_master_key_when_vault_exists_and_keyring_errors() {
        let tmp = tempfile::tempdir().unwrap();
        write_private_atomic(&tmp.path().join(VAULT_FILE), b"{}").unwrap();
        let mock = MockKeyring::default();
        mock.0.lock().unwrap().fail_get = true;

        let err = load_or_init_master_key("svc", tmp.path(), &mock).unwrap_err();
        assert!(err.to_string().contains("keyring unavailable while vault exists"));
    }

    #[test]
    fn v1_vault_envelope_decrypts_and_upgrades_to_v2() {
        let tmp = tempfile::tempdir().unwrap();
        let pass = "v1-passphrase";
        let salt = [7_u8; 16];
        let nonce = [9_u8; 12];
        let mut derived = [0_u8; 32];
        Argon2::default()
            .hash_password_into(pass.as_bytes(), &salt, &mut derived)
            .unwrap();
        let cipher = Aes256Gcm::new_from_slice(&derived).unwrap();
        let payload_json = br#"{"server_info":null,"secrets":{"alice":"legacy-secret"}}"#;
        let ct = cipher.encrypt(Nonce::from_slice(&nonce), payload_json.as_slice()).unwrap();
        let env_v1 = serde_json::json!({
            "version": 1,
            "salt_b64": B64.encode(salt),
            "nonce_b64": B64.encode(nonce),
            "ciphertext_b64": B64.encode(ct),
        });
        write_private_atomic(&tmp.path().join(VAULT_FILE), env_v1.to_string().as_bytes()).unwrap();

        let vault = CredentialVault::open_file_only(tmp.path(), pass).unwrap();
        assert_eq!(vault.load_secret("alice").unwrap().as_deref(), Some("legacy-secret"));

        vault.save_secret("alice", "upgraded-secret").unwrap();
        let raw_v2 = std::fs::read_to_string(tmp.path().join(VAULT_FILE)).unwrap();
        let v2_json: serde_json::Value = serde_json::from_str(&raw_v2).unwrap();
        assert_eq!(v2_json["version"], 2);
        assert_eq!(vault.load_secret("alice").unwrap().as_deref(), Some("upgraded-secret"));
    }
}
