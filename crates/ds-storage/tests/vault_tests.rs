//! Integration tests for `CredentialVault` Argon2id/AES-GCM encryption,
//! private `0600` keyfile fallback, decrypt error propagation, and session clearing.

#![forbid(unsafe_code)]

use ds_storage::vault::CredentialVault;
use ds_types::{ServerInfo, TlsPinRecord, VaultStore};
use std::fs;

#[test]
fn credential_vault_encrypts_with_argon2id_aes_gcm_and_random_salt_nonce() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = CredentialVault::open_file_only(tmp.path(), "master-pass-123").unwrap();

    vault.save_secret("alice", "my-super-secret-password").unwrap();
    let raw1 = fs::read_to_string(tmp.path().join("vault.enc.json")).unwrap();
    assert!(!raw1.contains("my-super-secret-password"));

    // Saving again rotates salt and nonce via OsRng
    vault.save_secret("alice", "my-super-secret-password").unwrap();
    let raw2 = fs::read_to_string(tmp.path().join("vault.enc.json")).unwrap();
    assert_ne!(raw1, raw2);

    assert_eq!(
        vault.load_secret("alice").unwrap().as_deref(),
        Some("my-super-secret-password")
    );

    // Wrong passphrase fails cleanly
    let wrong = CredentialVault::open_file_only(tmp.path(), "wrong-pass").unwrap();
    assert!(wrong.load_secret("alice").is_err());

    let info = ServerInfo {
        host: "https://nas.local:5001".to_owned(),
        server_input: "nas.local".to_owned(),
        username: "alice".to_owned(),
        sid: "sid-xyz".to_owned(),
        did: Some("did-123".to_owned()),
        syno_token: None,
        quickconnect: false,
        quick_id: None,
        uid: 1026,
        is_admin: true,
        build_version: 813,
    };
    vault.save_server_info(&info).unwrap();
    assert_eq!(vault.load_server_info().unwrap().as_ref(), Some(&info));

    let pin = TlsPinRecord {
        host_port: "nas.local:5001".to_owned(),
        sha256_fingerprint: "aa:bb:cc".to_owned(),
        subject: "CN=nas.local".to_owned(),
        trusted_at: 1_700_000_000,
    };
    vault.save_tls_pin(&pin).unwrap();
    assert_eq!(vault.load_tls_pin("nas.local:5001").unwrap(), Some(pin));

    vault.clear_session().unwrap();
    assert!(vault.load_secret("alice").unwrap().is_none());
    assert!(vault.load_server_info().unwrap().is_none());
    assert!(vault.load_tls_pin("nas.local:5001").unwrap().is_some());
}

#[test]
fn vault_uses_private_keyfile_and_propagates_decrypt_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = CredentialVault::open(tmp.path()).unwrap();
    let keyfile = tmp.path().join("vault.key");
    if keyfile.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&keyfile).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    let info = ServerInfo {
        host: "https://nas.local:5001".to_owned(),
        server_input: "nas.local".to_owned(),
        username: "scott".to_owned(),
        sid: "sid-1".to_owned(),
        did: Some("did-1".to_owned()),
        syno_token: None,
        quickconnect: false,
        quick_id: None,
        uid: 1026,
        is_admin: false,
        build_version: 813,
    };
    vault.save_server_info(&info).unwrap();
    vault.save_secret("scott", "pw-secret").unwrap();

    let reopened = CredentialVault::open(tmp.path()).unwrap();
    assert_eq!(reopened.load_server_info().unwrap(), Some(info.clone()));
    assert_eq!(reopened.load_secret("scott").unwrap().as_deref(), Some("pw-secret"));

    if tmp.path().join("vault.enc.json").exists() {
        let wrong = CredentialVault::open_file_only(tmp.path(), "wrong-pass").unwrap();
        assert!(wrong.load_secret("scott").is_err());
        assert!(wrong.save_secret("bob", "pw2").is_err());
        assert!(wrong.save_server_info(&info).is_err());
        assert!(wrong.clear_session().is_err());

        // Original vault still intact because failed operations never overwrote vault.enc.json
        assert_eq!(reopened.load_secret("scott").unwrap().as_deref(), Some("pw-secret"));
    } else {
        // OS keyring persisted entries natively (e.g. Windows Credential Manager); clean up scoped entry.
        reopened.clear_session().unwrap();
    }
}
