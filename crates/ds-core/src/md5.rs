//! Fast native MD5 digest helpers compatible with Synology Note Station
//! attachment checksums and QuickConnect `serverID` verification.

use md5::{Digest, Md5};
use subtle::ConstantTimeEq;

/// Computes the raw 16-byte MD5 digest of `data`.
///
/// # Examples
///
/// ```
/// use ds_core::md5::md5_bytes;
///
/// let digest = md5_bytes(b"abc");
/// assert_eq!(
///     hex::encode(digest),
///     "900150983cd24fb0d6963f7d28e17f72"
/// );
/// ```
#[must_use]
pub fn md5_bytes(data: &[u8]) -> [u8; 16] {
    let mut hasher = Md5::new();
    hasher.update(data);
    hasher.finalize().into()
}

/// Computes the 32-character lowercase hexadecimal MD5 digest of `data`.
///
/// # Examples
///
/// ```
/// use ds_core::md5::md5_hex;
///
/// assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
/// assert_eq!(md5_hex(b"NoteStation"), "0202774b073161bd1de3d2707b52cfb4");
/// ```
#[must_use]
pub fn md5_hex(data: &[u8]) -> String {
    hex::encode(md5_bytes(data))
}

/// Verifies that `data` matches `expected_hex` (case-insensitive 32-char hex MD5).
///
/// # Examples
///
/// ```
/// use ds_core::md5::verify_md5_hex;
///
/// assert!(verify_md5_hex(b"abc", "900150983CD24FB0D6963F7D28E17F72"));
/// assert!(!verify_md5_hex(b"abc", "00000000000000000000000000000000"));
/// ```
#[must_use]
pub fn verify_md5_hex(data: &[u8], expected_hex: &str) -> bool {
    let mut expected = [0u8; 16];
    if hex::decode_to_slice(expected_hex.trim(), &mut expected).is_err() {
        return false;
    }
    md5_bytes(data).ct_eq(&expected).unwrap_u8() == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
    }

    #[test]
    fn verify_rejects_malformed_hex() {
        assert!(!verify_md5_hex(b"abc", "not-hex"));
        assert!(!verify_md5_hex(b"abc", "9001"));
    }
}
