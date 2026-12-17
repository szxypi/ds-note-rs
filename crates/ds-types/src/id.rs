//! Strongly typed identifiers for Synology Note Station entities.

use crate::error::StorageError;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static LOCAL_SEQ: AtomicU64 = AtomicU64::new(0);

/// Prefix category used when minting collision-free offline local identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalPrefix {
    /// Local note prefix (`note_`).
    Note,
    /// Local notebook prefix (`nb_`).
    Notebook,
    /// Local to-do task prefix (`todo_`).
    Todo,
    /// Local smart notebook prefix (`smart_`).
    SmartNotebook,
    /// Local attachment file prefix (`file_`).
    File,
}

impl LocalPrefix {
    /// Returns the canonical string prefix expected by Note Station sync remapping.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_types::id::LocalPrefix;
    ///
    /// assert_eq!(LocalPrefix::Note.as_str(), "note_");
    /// assert_eq!(LocalPrefix::Notebook.as_str(), "nb_");
    /// ```
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note_",
            Self::Notebook => "nb_",
            Self::Todo => "todo_",
            Self::SmartNotebook => "smart_",
            Self::File => "file_",
        }
    }
}

/// Maximum allowed byte length for an [`ObjectId`].
pub const MAX_OBJECT_ID_BYTES: usize = 128;

/// Returns `true` if `raw` is a safe, well-formed Note Station object identifier.
///
/// Preserves Synology IDs (e.g. `1026_#387283`, `note_abc`, `local_note_123`) while rejecting
/// path traversal (`..`, `/`, `\`), NUL/control bytes, `:`, whitespace-only values, and oversized IDs.
#[must_use]
pub fn is_valid_object_id(raw: &str) -> bool {
    if raw.is_empty()
        || raw.len() > MAX_OBJECT_ID_BYTES
        || raw.trim().is_empty()
        || raw.contains("..")
    {
        return false;
    }
    raw.bytes().all(|b| {
        b >= 0x20
            && b != 0x7f
            && !matches!(b, b'/' | b'\\' | b':' | b'<' | b'>' | b'"' | b'|' | b'?' | b'*')
    })
}

/// Canonical identifier for a Note Station object (note, notebook, todo, file, or smart notebook).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ObjectId(String);

impl ObjectId {
    /// Creates an [`ObjectId`] if `raw` is non-empty.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_types::id::ObjectId;
    ///
    /// assert!(ObjectId::new("note_abc").is_some());
    /// assert!(ObjectId::new("").is_none());
    /// ```
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Option<Self> {
        let s = raw.into();
        if s.trim().is_empty() {
            None
        } else {
            Some(Self(s))
        }
    }

    /// Creates a validated [`ObjectId`], rejecting path traversal, control chars, or oversized IDs.
    ///
    /// # Errors
    /// Returns [`StorageError::Io`] (`InvalidInput`) when the ID fails [`is_valid_object_id`].
    pub fn try_new(raw: impl Into<String>) -> Result<Self, StorageError> {
        let s = raw.into();
        if is_valid_object_id(&s) {
            Ok(Self(s))
        } else {
            Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid object identifier",
            )))
        }
    }

    /// Returns `true` if this identifier passes [`is_valid_object_id`].
    #[must_use]
    pub fn is_valid(&self) -> bool {
        is_valid_object_id(&self.0)
    }

    /// Generates a collision-free local identifier using CSPRNG entropy,
    /// millisecond epoch timestamp, and an atomic sequence counter.
    ///
    /// This eliminates the legacy millisecond-only `Date.now()` collision bug.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_types::id::{LocalPrefix, ObjectId};
    ///
    /// let a = ObjectId::mint_local(LocalPrefix::Note);
    /// let b = ObjectId::mint_local(LocalPrefix::Note);
    /// assert!(a.is_local());
    /// assert_ne!(a, b);
    /// ```
    #[must_use]
    pub fn mint_local(prefix: LocalPrefix) -> Self {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let seq = LOCAL_SEQ.fetch_add(1, Ordering::Relaxed);
        let rnd: u64 = rand::random();
        Self(format!("{}{:012x}{:04x}{:08x}", prefix.as_str(), millis, seq & 0xffff, rnd as u32))
    }

    /// Returns `true` if this identifier represents an unsynced offline local ID.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.0.starts_with("note_")
            || self.0.starts_with("nb_")
            || self.0.starts_with("todo_")
            || self.0.starts_with("smart_")
            || self.0.starts_with("file_")
    }

    /// Returns the underlying string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes the wrapper and returns the inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl From<&str> for ObjectId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for ObjectId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Tag identifier (`<title>@<owner_uid>`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TagId(pub String);

impl fmt::Display for TagId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Stack / shelf identifier (`<stack_name>#<owner_uid>`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StackId(pub String);

impl fmt::Display for StackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_OBJECT_ID_BYTES, ObjectId, is_valid_object_id};

    #[test]
    fn object_id_validation_preserves_synology_ids_and_rejects_traversal() {
        assert!(is_valid_object_id("1026_#387283"));
        assert!(is_valid_object_id("note_abc123"));
        assert!(is_valid_object_id("nb_1"));
        assert!(ObjectId::try_new("1026_#387283").is_ok());

        for bad in [
            "",
            "   ",
            "../secret",
            "a/b",
            r"a\b",
            "a:b",
            "a\0b",
            "a\nb",
            "..",
            &"x".repeat(MAX_OBJECT_ID_BYTES + 1),
        ] {
            assert!(!is_valid_object_id(bad), "expected invalid id: {bad:?}");
            assert!(ObjectId::try_new(bad).is_err(), "expected try_new err: {bad:?}");
        }
    }
}
