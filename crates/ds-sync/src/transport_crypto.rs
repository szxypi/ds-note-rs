//! `SYNO.API.Encryption` HTTP payload encryption (RSA-PKCS1v1.5 + OpenSSL EVP_KDF AES-256-CBC).
//!
//! Used automatically when communicating with DSM over plain `http://` for sensitive
//! fields (`passwd`, `password`, `old_password`, `new_password`).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ds_core::crypto::encrypt_openssl_salted;
use ds_types::ProtocolError;
use rand::Rng;
use rand::rngs::OsRng;
use rsa::traits::PublicKeyParts as _;
use rsa::{BigUint, Pkcs1v15Encrypt, RsaPublicKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// Default RSA exponent (`0x10001` = 65537) returned by `SYNO.API.Encryption`.
const RSA_EXPONENT: u32 = 0x10001;
/// Passphrase length matching `synowebapi.js` (`V(501)`).
const PASSPHRASE_LEN: usize = 501;

/// Response from `SYNO.API.Encryption` `getinfo` (`format: "module"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SynoEncryptionInfo {
    /// Parameter key under which `{ "rsa": ..., "aes": ... }` must be sent.
    pub cipherkey: String,
    /// Hex-encoded RSA modulus.
    pub public_key: String,
    /// Timestamp token key embedded into the AES payload.
    pub ciphertoken: String,
    /// Server Unix epoch seconds used to compute clock bias.
    pub server_time: i64,
}

/// Encrypted envelope returned by [`encrypt_transport_fields`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedTransportEnvelope {
    /// Target parameter key (`cipherkey`).
    pub cipherkey: String,
    /// Base64-encoded RSA-PKCS1v1.5 encrypted random passphrase.
    pub rsa: String,
    /// Base64-encoded OpenSSL `Salted__` AES-256-CBC encrypted form parameters.
    pub aes: String,
}

impl EncryptedTransportEnvelope {
    /// Formats the `{ "rsa": ..., "aes": ... }` JSON object required by DSM.
    #[must_use]
    pub fn to_param_json(&self) -> String {
        serde_json::json!({
            "rsa": self.rsa,
            "aes": self.aes,
        })
        .to_string()
    }
}

/// Generates a CSPRNG alphanumeric passphrase of length `len` (`OsRng`).
#[must_use]
pub fn generate_csprng_passphrase(len: usize) -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut rng = OsRng;
    (0..len)
        .map(|_| {
            let idx = rng.gen_range(0..ALPHABET.len());
            ALPHABET[idx] as char
        })
        .collect()
}

/// Encrypts `plaintext` using RSA-PKCS1v1.5 against DSM's hex modulus `public_key_hex`
/// and exponent `0x10001`, returning Base64 output matching `synowebapi.js`.
///
/// # Errors
/// Returns [`ProtocolError::Transport`] if the hex modulus is invalid or RSA encryption fails.
pub fn rsa_encrypt_b64(public_key_hex: &str, plaintext: &[u8]) -> Result<String, ProtocolError> {
    let key = parse_dsm_rsa_key(public_key_hex)?;
    let mut rng = OsRng;
    let encrypted = key
        .encrypt(&mut rng, Pkcs1v15Encrypt, plaintext)
        .map_err(|err| ProtocolError::Transport(format!("RSA encrypt failed: {err}")))?;
    Ok(B64.encode(encrypted))
}

fn parse_dsm_rsa_key(public_key_hex: &str) -> Result<RsaPublicKey, ProtocolError> {
    let mod_bytes = hex::decode(public_key_hex.trim())
        .map_err(|e| ProtocolError::Transport(format!("invalid RSA modulus hex: {e}")))?;
    let n = BigUint::from_bytes_be(&mod_bytes);
    let bits = n.bits();
    if !(512..=8192).contains(&bits) {
        return Err(ProtocolError::Transport(format!(
            "unsupported RSA modulus bit length: {bits} (expected 512..=8192)"
        )));
    }
    let e = BigUint::from(RSA_EXPONENT);
    RsaPublicKey::new(n, e)
        .map_err(|err| ProtocolError::Transport(format!("invalid RSA public key: {err}")))
}

/// Encrypts sensitive HTTP form fields according to `SYNO.API.Encryption` (`synowebapi.js`).
///
/// # Errors
/// Returns [`ProtocolError::Transport`] if RSA or AES encryption fails.
///
/// # Examples
///
/// ```
/// use ds_sync::transport_crypto::{SynoEncryptionInfo, encrypt_transport_fields};
/// use rsa::{RsaPrivateKey, traits::PublicKeyParts};
/// use rand::rngs::OsRng;
/// use std::collections::BTreeMap;
///
/// let priv_key = RsaPrivateKey::new(&mut OsRng, 512).unwrap();
/// let mod_hex = hex::encode(priv_key.n().to_bytes_be());
/// let info = SynoEncryptionInfo {
///     cipherkey: "__c".into(),
///     public_key: mod_hex,
///     ciphertoken: "__t".into(),
///     server_time: 1700000000,
/// };
/// let mut fields = BTreeMap::new();
/// fields.insert("passwd".into(), "hunter2".into());
/// let env = encrypt_transport_fields(&info, &fields, 0).unwrap();
/// assert!(env.aes.starts_with("U2FsdGVkX1"));
/// ```
pub fn encrypt_transport_fields(
    info: &SynoEncryptionInfo,
    fields: &BTreeMap<String, String>,
    time_bias_secs: i64,
) -> Result<EncryptedTransportEnvelope, ProtocolError> {
    let key = parse_dsm_rsa_key(&info.public_key)?;
    let max_pkcs1 = key.size().saturating_sub(11);
    let pass_len = PASSPHRASE_LEN.min(max_pkcs1);
    if pass_len < 16 {
        return Err(ProtocolError::Transport(
            "RSA modulus too small for PKCS1v1.5 transport passphrase".into(),
        ));
    }
    let passphrase = Zeroizing::new(generate_csprng_passphrase(pass_len));
    let mut rng = OsRng;
    let encrypted = key
        .encrypt(&mut rng, Pkcs1v15Encrypt, passphrase.as_bytes())
        .map_err(|err| ProtocolError::Transport(format!("RSA encrypt failed: {err}")))?;
    let rsa_b64 = B64.encode(encrypted);

    let client_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(info.server_time);
    let token_ts = client_epoch.saturating_add(time_bias_secs).to_string();

    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair(&info.ciphertoken, &token_ts);
    for (k, v) in fields {
        form.append_pair(k, v);
    }
    let encoded_query = Zeroizing::new(form.finish());

    let aes_b64 = encrypt_openssl_salted(encoded_query.as_bytes(), &passphrase)
        .map_err(|err| ProtocolError::Transport(format!("AES transport encrypt failed: {err}")))?;

    Ok(EncryptedTransportEnvelope {
        cipherkey: info.cipherkey.clone(),
        rsa: rsa_b64,
        aes: aes_b64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_core::crypto::decrypt_openssl_salted;
    use rsa::RsaPrivateKey;
    use rsa::traits::PublicKeyParts;

    #[test]
    fn rsa_and_aes_envelope_decrypts_cleanly() {
        let priv_key = RsaPrivateKey::new(&mut OsRng, 512).unwrap();
        let mod_hex = hex::encode(priv_key.n().to_bytes_be());
        let info = SynoEncryptionInfo {
            cipherkey: "cipher_key".to_owned(),
            public_key: mod_hex,
            ciphertoken: "cipher_token".to_owned(),
            server_time: 1_700_000_000,
        };
        let mut fields = BTreeMap::new();
        fields.insert("passwd".to_owned(), "p@ss=1&2".to_owned());

        let env = encrypt_transport_fields(&info, &fields, 5).unwrap();
        let rsa_raw = B64.decode(&env.rsa).unwrap();
        let pass_bytes = priv_key.decrypt(Pkcs1v15Encrypt, &rsa_raw).unwrap();
        let pass = String::from_utf8(pass_bytes).unwrap();
        assert_eq!(pass.len(), 53);

        let pt = decrypt_openssl_salted(&env.aes, &pass).unwrap();
        let decoded = String::from_utf8(pt).unwrap();
        assert!(decoded.contains("passwd=p%40ss%3D1%262"));
        assert!(decoded.contains("cipher_token="));
    }
}
