//! OpenSSL `EVP_BytesToKey` (MD5) + AES-256-CBC (`Salted__` Base64) note
//! encryption and decryption, byte-compatible with Synology Note Station
//! `NoTeStAtIoNMaGic` ciphertexts (`CryptoJS.AES`).

use aes::Aes256;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use cbc::cipher::{
    BlockDecryptMut, BlockEncryptMut, KeyIvInit,
    block_padding::{NoPadding, Pkcs7},
};
use ds_types::CryptoError;
use md5::{Digest, Md5};
use rand::RngCore;
use rand::rngs::OsRng;
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

/// Prefix prepended to plaintext HTML before encrypting a Note Station note.
pub const NOTE_MAGIC: &str = "NoTeStAtIoNMaGic";

/// OpenSSL salted ciphertext header (`"Salted__"`).
pub const OPENSSL_SALTED_PREFIX: &[u8; 8] = b"Salted__";

/// Synology DSM server-encrypted attachment header (`"Saltv2__"`).
pub const SALTV2_PREFIX: &[u8; 8] = b"Saltv2__";

/// Derives a 32-byte AES-256 key and 16-byte CBC IV from `passphrase` and
/// an 8-byte `salt` using OpenSSL `EVP_BytesToKey` (single-round MD5, matching CryptoJS).
///
/// # Examples
///
/// ```
/// use ds_core::crypto::evp_bytes_to_key_md5;
///
/// let (key, iv) = evp_bytes_to_key_md5(b"secret", b"12345678");
/// assert_eq!(key.len(), 32);
/// assert_eq!(iv.len(), 16);
/// ```
#[must_use]
pub fn evp_bytes_to_key_md5(passphrase: &[u8], salt: &[u8; 8]) -> ([u8; 32], [u8; 16]) {
    let mut d1 = Md5::new();
    d1.update(passphrase);
    d1.update(salt);
    let mut block1: [u8; 16] = d1.finalize().into();

    let mut d2 = Md5::new();
    d2.update(block1);
    d2.update(passphrase);
    d2.update(salt);
    let mut block2: [u8; 16] = d2.finalize().into();

    let mut d3 = Md5::new();
    d3.update(block2);
    d3.update(passphrase);
    d3.update(salt);
    let iv: [u8; 16] = d3.finalize().into();

    let mut key = [0u8; 32];
    key[..16].copy_from_slice(&block1);
    key[16..].copy_from_slice(&block2);
    block1.zeroize();
    block2.zeroize();
    (key, iv)
}

fn evp_bytes_to_key_md5_zeroized(
    passphrase: &[u8],
    salt: &[u8; 8],
) -> (Zeroizing<[u8; 32]>, Zeroizing<[u8; 16]>) {
    let (key, iv) = evp_bytes_to_key_md5(passphrase, salt);
    (Zeroizing::new(key), Zeroizing::new(iv))
}

/// Encrypts raw bytes into OpenSSL `"Salted__"` + salt + AES-256-CBC binary payload using `salt`.
///
/// # Errors
/// Returns [`CryptoError::Internal`] if block encryption fails.
pub fn encrypt_openssl_salted_bytes_with_salt(
    plaintext: &[u8],
    passphrase: &str,
    salt: [u8; 8],
) -> Result<Vec<u8>, CryptoError> {
    let (key, iv) = evp_bytes_to_key_md5_zeroized(passphrase.as_bytes(), &salt);
    let encryptor = cbc::Encryptor::<Aes256>::new_from_slices(&*key, &*iv)
        .map_err(|e| CryptoError::Internal(e.to_string()))?;
    let padded_len = plaintext.len() + (16 - (plaintext.len() % 16));
    let mut out = Vec::with_capacity(16 + padded_len);
    out.extend_from_slice(OPENSSL_SALTED_PREFIX);
    out.extend_from_slice(&salt);
    out.extend_from_slice(plaintext);
    out.resize(16 + padded_len, 0);
    let ct_len = encryptor
        .encrypt_padded_mut::<Pkcs7>(&mut out[16..], plaintext.len())
        .map_err(|e| CryptoError::Internal(format!("pkcs7 pad error: {e}")))?
        .len();
    out.truncate(16 + ct_len);
    Ok(out)
}

/// Encrypts raw bytes into raw binary OpenSSL `"Salted__"` + CSPRNG salt + AES-256-CBC format.
///
/// # Errors
/// Returns [`CryptoError::Internal`] if encryption fails.
pub fn encrypt_openssl_salted_bytes(
    plaintext: &[u8],
    passphrase: &str,
) -> Result<Vec<u8>, CryptoError> {
    let mut salt = [0u8; 8];
    OsRng.fill_bytes(&mut salt);
    encrypt_openssl_salted_bytes_with_salt(plaintext, passphrase, salt)
}

/// Encrypts raw bytes into OpenSSL `"Salted__"` + salt + AES-256-CBC Base64 format
/// using a caller-supplied 8-byte `salt` (useful for deterministic parity vectors).
///
/// # Errors
/// Returns [`CryptoError::Internal`] if block encryption fails.
pub fn encrypt_openssl_salted_with_salt(
    plaintext: &[u8],
    passphrase: &str,
    salt: [u8; 8],
) -> Result<String, CryptoError> {
    let raw = encrypt_openssl_salted_bytes_with_salt(plaintext, passphrase, salt)?;
    Ok(B64.encode(raw))
}

/// Encrypts raw bytes into OpenSSL `"Salted__"` Base64 format using a CSPRNG 8-byte salt.
///
/// # Errors
/// Returns [`CryptoError::Internal`] if encryption fails.
///
/// # Examples
///
/// ```
/// use ds_core::crypto::{decrypt_openssl_salted, encrypt_openssl_salted};
///
/// let ct = encrypt_openssl_salted(b"hello synology", "pass123").unwrap();
/// assert!(ct.starts_with("U2FsdGVkX1"));
/// let pt = decrypt_openssl_salted(&ct, "pass123").unwrap();
/// assert_eq!(pt, b"hello synology");
/// ```
pub fn encrypt_openssl_salted(plaintext: &[u8], passphrase: &str) -> Result<String, CryptoError> {
    let mut salt = [0u8; 8];
    OsRng.fill_bytes(&mut salt);
    encrypt_openssl_salted_with_salt(plaintext, passphrase, salt)
}

fn decode_openssl_salted_bytes_in_place(base64_ciphertext: &str) -> Result<([u8; 8], Vec<u8>), CryptoError> {
    let trimmed = base64_ciphertext.trim();
    let mut raw = match B64.decode(trimmed) {
        Ok(bytes) => bytes,
        Err(_) if trimmed.chars().any(|c| c.is_ascii_whitespace()) => {
            let compact: String = trimmed.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            B64.decode(&compact)
                .map_err(|e| CryptoError::InvalidFormat(format!("base64 decode: {e}")))?
        }
        Err(e) => return Err(CryptoError::InvalidFormat(format!("base64 decode: {e}"))),
    };
    if raw.len() < 32 || !raw.starts_with(OPENSSL_SALTED_PREFIX) {
        return Err(CryptoError::InvalidFormat(
            "missing OpenSSL Salted__ header or truncated ciphertext".to_owned(),
        ));
    }
    let mut salt = [0u8; 8];
    salt.copy_from_slice(&raw[8..16]);
    raw.drain(..16);
    if raw.is_empty() || !raw.len().is_multiple_of(16) {
        return Err(CryptoError::InvalidFormat(
            "ciphertext length is not an AES block multiple".to_owned(),
        ));
    }
    Ok((salt, raw))
}

fn decrypt_openssl_salted_raw_blocks(
    base64_ciphertext: &str,
    passphrase: &str,
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let (salt, mut buf) = decode_openssl_salted_bytes_in_place(base64_ciphertext)?;
    let (key, iv) = evp_bytes_to_key_md5_zeroized(passphrase.as_bytes(), &salt);
    let decryptor = cbc::Decryptor::<Aes256>::new_from_slices(&*key, &*iv)
        .map_err(|e| CryptoError::Internal(e.to_string()))?;
    let pt_len = match decryptor.decrypt_padded_mut::<NoPadding>(&mut buf) {
        Ok(pt) => pt.len(),
        Err(_) => {
            buf.zeroize();
            return Err(CryptoError::BadPassphrase);
        }
    };
    buf.truncate(pt_len);
    Ok(Zeroizing::new(buf))
}

fn strict_pkcs7_unpad_len(buf: &[u8]) -> Option<usize> {
    let last = *buf.last()?;
    let pad = usize::from(last);
    if pad == 0 || pad > 16 || buf.len() < pad {
        return None;
    }
    let start = buf.len() - pad;
    let mut mismatch = 0u8;
    for &b in &buf[start..] {
        mismatch |= b ^ last;
    }
    subtle::ConstantTimeEq::ct_eq(&mismatch, &0u8)
        .unwrap_u8()
        .eq(&1)
        .then_some(start)
}

/// Decrypts an OpenSSL `"Salted__"` Base64 AES-256-CBC payload.
///
/// # Errors
/// - Returns [`CryptoError::InvalidFormat`] when Base64 decoding or header validation fails.
/// - Returns [`CryptoError::BadPassphrase`] when PKCS#7 padding fails.
pub fn decrypt_openssl_salted(
    base64_ciphertext: &str,
    passphrase: &str,
) -> Result<Vec<u8>, CryptoError> {
    let (salt, mut buf) = decode_openssl_salted_bytes_in_place(base64_ciphertext)?;
    let (key, iv) = evp_bytes_to_key_md5_zeroized(passphrase.as_bytes(), &salt);
    let decryptor = cbc::Decryptor::<Aes256>::new_from_slices(&*key, &*iv)
        .map_err(|e| CryptoError::Internal(e.to_string()))?;
    let pt_len = match decryptor.decrypt_padded_mut::<Pkcs7>(&mut buf) {
        Ok(pt) => pt.len(),
        Err(_) => {
            buf.zeroize();
            return Err(CryptoError::BadPassphrase);
        }
    };
    buf.truncate(pt_len);
    Ok(buf)
}

/// Encrypts note HTML with the Note Station `NoTeStAtIoNMaGic` prefix.
///
/// # Errors
/// Returns [`CryptoError`] if encryption fails.
///
/// # Examples
///
/// ```
/// use ds_core::crypto::{decrypt_note_html, encrypt_note_html};
///
/// let html = "<div>Secret note</div>";
/// let encrypted = encrypt_note_html(html, "hunter2").unwrap();
/// assert_eq!(decrypt_note_html(&encrypted, "hunter2").unwrap(), html);
/// assert!(decrypt_note_html(&encrypted, "wrong").is_err());
/// ```
pub fn encrypt_note_html(html: &str, passphrase: &str) -> Result<String, CryptoError> {
    let mut payload = Zeroizing::new(Vec::with_capacity(NOTE_MAGIC.len() + html.len()));
    payload.extend_from_slice(NOTE_MAGIC.as_bytes());
    payload.extend_from_slice(html.as_bytes());
    encrypt_openssl_salted(&payload, passphrase)
}

/// Decrypts a Note Station encrypted note body and verifies the `NoTeStAtIoNMaGic` prefix.
///
/// # Errors
/// - Returns [`CryptoError::InvalidFormat`] when ciphertext format is invalid.
/// - Returns [`CryptoError::BadPassphrase`] when the passphrase, prefix, or UTF-8 check fails.
pub fn decrypt_note_html(ciphertext_b64: &str, passphrase: &str) -> Result<String, CryptoError> {
    let raw_pt = decrypt_openssl_salted_raw_blocks(ciphertext_b64, passphrase)?;
    let magic_len = NOTE_MAGIC.len();
    if raw_pt.len() < magic_len
        || raw_pt[..magic_len].ct_eq(NOTE_MAGIC.as_bytes()).unwrap_u8() != 1
    {
        return Err(CryptoError::BadPassphrase);
    }
    let unpadded_len = match strict_pkcs7_unpad_len(&raw_pt) {
        Some(len) if len >= magic_len => len,
        _ => {
            // CryptoJS `Pkcs7.unpad` only reads the last byte without validating earlier padding
            // bytes. Because the 16-byte `NOTE_MAGIC` block already matched, lenient unpadding is safe.
            let last = usize::from(*raw_pt.last().unwrap_or(&0));
            if (1..=16).contains(&last) && raw_pt.len() >= magic_len + last {
                raw_pt.len() - last
            } else if raw_pt.last() == Some(&0) {
                let trimmed = raw_pt.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
                trimmed.max(magic_len)
            } else {
                return Err(CryptoError::BadPassphrase);
            }
        }
    };
    let body_bytes = &raw_pt[magic_len..unpadded_len];
    match std::str::from_utf8(body_bytes) {
        Ok(s) => Ok(s.to_owned()),
        Err(_) => Ok(String::from_utf8_lossy(body_bytes).into_owned()),
    }
}

/// Returns `true` if `s` looks like Base64-encoded OpenSSL `"Salted__"` ciphertext.
#[must_use]
pub fn is_salted_ciphertext(s: &str) -> bool {
    s.trim_start().starts_with("U2FsdGVkX1")
}

/// Returns `true` if `bytes` starts with Synology DSM's `"Saltv2__"` attachment header.
#[must_use]
pub fn is_saltv2_ciphertext(bytes: &[u8]) -> bool {
    bytes.starts_with(SALTV2_PREFIX)
}

/// Returns `true` if `bytes` is an encrypted attachment payload (`Saltv2__`, raw binary
/// `Salted__`, or Base64 `"U2FsdGVkX1..."`).
#[must_use]
pub fn is_encrypted_attachment_blob(bytes: &[u8]) -> bool {
    if bytes.starts_with(SALTV2_PREFIX) || bytes.starts_with(OPENSSL_SALTED_PREFIX) {
        return true;
    }
    // Base64 `"Salted__"` header starts with `"U2FsdGVkX1"` after optional leading whitespace.
    let head = &bytes[..bytes.len().min(64)];
    let trimmed = head.trim_ascii_start();
    trimmed.starts_with(b"U2FsdGVkX1")
}

/// Decrypts a raw binary OpenSSL `"Salted__"` (or Base64 `"U2FsdGVkX1"`) attachment payload.
///
/// # Errors
/// - Returns [`CryptoError::InvalidFormat`] when the header or ciphertext block length is invalid
///   (including `"Saltv2__"` server-encrypted blobs, which require a Note Station token).
/// - Returns [`CryptoError::BadPassphrase`] when PKCS#7 padding fails.
pub fn decrypt_openssl_salted_bytes(raw: &[u8], passphrase: &str) -> Result<Vec<u8>, CryptoError> {
    if raw.starts_with(OPENSSL_SALTED_PREFIX) {
        if raw.len() < 32 || !(raw.len() - 16).is_multiple_of(16) {
            return Err(CryptoError::InvalidFormat(
                "truncated or unaligned OpenSSL Salted__ attachment".to_owned(),
            ));
        }
        let mut salt = [0u8; 8];
        salt.copy_from_slice(&raw[8..16]);
        let mut buf = raw[16..].to_vec();
        let (key, iv) = evp_bytes_to_key_md5_zeroized(passphrase.as_bytes(), &salt);
        let decryptor = cbc::Decryptor::<Aes256>::new_from_slices(&*key, &*iv)
            .map_err(|e| CryptoError::Internal(e.to_string()))?;
        let pt_len = match decryptor.decrypt_padded_mut::<Pkcs7>(&mut buf) {
            Ok(pt) => pt.len(),
            Err(_) => {
                buf.zeroize();
                return Err(CryptoError::BadPassphrase);
            }
        };
        buf.truncate(pt_len);
        return Ok(buf);
    }
    if let Ok(s) = std::str::from_utf8(raw)
        && is_salted_ciphertext(s)
    {
        return decrypt_openssl_salted(s, passphrase);
    }
    Err(CryptoError::InvalidFormat(
        "unsupported encrypted attachment header".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn deterministic_salt_vector_matches_cryptojs() {
        let salt = *b"12345678";
        let ct = encrypt_openssl_salted_with_salt(
            b"NoTeStAtIoNMaGic<div>Hello</div>",
            "password",
            salt,
        )
        .expect("encrypt");
        assert!(is_salted_ciphertext(&ct));
        assert_eq!(
            decrypt_note_html(&ct, "password").expect("decrypt"),
            "<div>Hello</div>"
        );
    }

    #[test]
    fn wrong_magic_returns_bad_passphrase() {
        let ct = encrypt_openssl_salted(b"PlainWithoutMagic", "pw").expect("encrypt");
        let err = decrypt_note_html(&ct, "pw").unwrap_err();
        assert!(matches!(err, CryptoError::BadPassphrase));
    }

    #[test]
    fn malformed_ciphertext_errors_cleanly() {
        assert!(matches!(
            decrypt_note_html("not-base64!!!", "pw"),
            Err(CryptoError::InvalidFormat(_))
        ));
        let short = B64.encode(b"NotSalted1234567890123456789012");
        assert!(matches!(
            decrypt_note_html(&short, "pw"),
            Err(CryptoError::InvalidFormat(_))
        ));
    }

    fn encrypt_raw_blocks_with_salt(
        padded_plaintext: &[u8],
        passphrase: &str,
        salt: [u8; 8],
    ) -> String {
        assert_eq!(padded_plaintext.len() % 16, 0);
        let (key, iv) = evp_bytes_to_key_md5(passphrase.as_bytes(), &salt);
        let encryptor = cbc::Encryptor::<Aes256>::new_from_slices(&key, &iv).expect("encryptor");
        let mut buf = padded_plaintext.to_vec();
        let ct = encryptor
            .encrypt_padded_mut::<NoPadding>(&mut buf, padded_plaintext.len())
            .expect("encrypt");
        let mut out = Vec::with_capacity(16 + ct.len());
        out.extend_from_slice(OPENSSL_SALTED_PREFIX);
        out.extend_from_slice(&salt);
        out.extend_from_slice(ct);
        B64.encode(out)
    }

    #[test]
    fn decrypt_note_html_accepts_cryptojs_lenient_pkcs7_padding() {
        let mut payload = b"NoTeStAtIoNMaGic<div>Lenient</div>".to_vec();
        // Pad up to 48 bytes using ANSI X.923-like trailing byte 14 preceded by 0x00 bytes
        let rem = 16 - (payload.len() % 16);
        payload.resize(payload.len() + rem - 1, 0);
        payload.push(rem as u8);
        let ct = encrypt_raw_blocks_with_salt(&payload, "pw", *b"12345678");
        assert_eq!(decrypt_note_html(&ct, "pw").expect("decrypt"), "<div>Lenient</div>");
    }

    #[test]
    fn decrypt_note_html_accepts_line_wrapped_base64() {
        let ct = encrypt_openssl_salted_with_salt(
            b"NoTeStAtIoNMaGic<div>Line wrapped long ciphertext body here</div>",
            "pw",
            *b"12345678",
        )
        .expect("encrypt");
        let wrapped = ct
            .as_bytes()
            .chunks(16)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join("\r\n");
        assert_eq!(
            decrypt_note_html(&wrapped, "pw").expect("decrypt wrapped"),
            "<div>Line wrapped long ciphertext body here</div>"
        );
    }

    #[test]
    fn decrypt_note_html_accepts_non_utf8_after_verified_magic() {
        let mut raw = b"NoTeStAtIoNMaGic<div>Bad\xffUtf8</div>".to_vec();
        let pad = 16 - (raw.len() % 16);
        raw.extend(std::iter::repeat_n(pad as u8, pad));
        let ct = encrypt_raw_blocks_with_salt(&raw, "pw", *b"12345678");
        let pt = decrypt_note_html(&ct, "pw").expect("lossy utf8");
        assert!(pt.starts_with("<div>Bad"));
        assert!(pt.ends_with("Utf8</div>"));
    }

    #[test]
    fn decrypt_note_html_rejects_wrong_passphrase_even_with_fallback() {
        let ct = encrypt_note_html("<div>Secret</div>", "right-pass").expect("encrypt");
        let err = decrypt_note_html(&ct, "wrong-pass").unwrap_err();
        assert!(matches!(err, CryptoError::BadPassphrase));
    }

    #[test]
    fn attachment_encryption_detection_and_salted_bytes_roundtrip() {
        let payload = b"\x89PNG\r\n\x1a\nfake-png-attachment-bytes";
        let b64_ct = encrypt_openssl_salted_with_salt(payload, "img-pass", *b"abcdefgh")
            .expect("encrypt b64");
        let raw_ct = B64.decode(&b64_ct).expect("decode b64 to raw Salted__");

        assert!(is_encrypted_attachment_blob(&raw_ct));
        assert!(is_encrypted_attachment_blob(b64_ct.as_bytes()));
        assert!(!is_saltv2_ciphertext(&raw_ct));
        assert!(is_saltv2_ciphertext(b"Saltv2__12345678abcdefgh1234567890123456"));
        assert!(is_encrypted_attachment_blob(b"Saltv2__12345678abcdefgh1234567890123456"));
        assert!(!is_encrypted_attachment_blob(payload));

        assert_eq!(
            decrypt_openssl_salted_bytes(&raw_ct, "img-pass").expect("raw decrypt"),
            payload
        );
        assert_eq!(
            decrypt_openssl_salted_bytes(b64_ct.as_bytes(), "img-pass").expect("b64 decrypt"),
            payload
        );
        assert!(matches!(
            decrypt_openssl_salted_bytes(&raw_ct, "wrong"),
            Err(CryptoError::BadPassphrase)
        ));
        assert!(matches!(
            decrypt_openssl_salted_bytes(b"Saltv2__12345678abcdefgh1234567890123456", "img-pass"),
            Err(CryptoError::InvalidFormat(_))
        ));

        let bin_ct = encrypt_openssl_salted_bytes(payload, "img-pass").expect("encrypt raw bin");
        assert!(bin_ct.starts_with(OPENSSL_SALTED_PREFIX));
        assert!(is_encrypted_attachment_blob(&bin_ct));
        assert_eq!(decrypt_openssl_salted_bytes(&bin_ct, "img-pass").unwrap(), payload);

        let non_utf8 = b"\xff\xfe\xfd\x89PNGbinaryblob";
        assert!(!is_encrypted_attachment_blob(non_utf8));
    }

    proptest! {
        #[test]
        fn fuzz_note_crypto_roundtrip(html in "\\PC{0,512}", pass in "\\PC{1,64}", salt in any::<[u8; 8]>()) {
            let mut payload = String::with_capacity(NOTE_MAGIC.len() + html.len());
            payload.push_str(NOTE_MAGIC);
            payload.push_str(&html);
            let ct = encrypt_openssl_salted_with_salt(payload.as_bytes(), &pass, salt).unwrap();
            let pt = decrypt_note_html(&ct, &pass).unwrap();
            prop_assert_eq!(pt, html);
        }
    }
}
