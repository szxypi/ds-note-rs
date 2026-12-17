//! TLS pin and `meta` key-value persistence methods on [`SqliteNoteStore`].

use crate::migrations::db_err;
use crate::sqlite_store::SqliteNoteStore;
use ds_types::{StorageError, TlsPinRecord};
use rusqlite::{OptionalExtension, params};

impl SqliteNoteStore {
    /// Persists a trusted TLS certificate pin in the SQLite `tls_pins` table.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if persistence fails.
    pub fn save_tls_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.prepare_cached(
            "INSERT INTO tls_pins (host_port, sha256_fingerprint, subject, trusted_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(host_port) DO UPDATE SET
                sha256_fingerprint = excluded.sha256_fingerprint,
                subject = excluded.subject,
                trusted_at = excluded.trusted_at",
        )
        .map_err(db_err)?
        .execute(params![
            pin.host_port,
            pin.sha256_fingerprint,
            pin.subject,
            pin.trusted_at
        ])
        .map_err(db_err)?;
        Ok(())
    }

    /// Loads a trusted TLS certificate pin by `host_port`.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if the query fails.
    pub fn load_tls_pin(&self, host_port: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        let conn = self.lock_conn()?;
        conn.prepare_cached(
            "SELECT host_port, sha256_fingerprint, subject, trusted_at
             FROM tls_pins WHERE host_port = ?1",
        )
        .map_err(db_err)?
        .query_row(params![host_port], |row| {
            Ok(TlsPinRecord {
                host_port: row.get(0)?,
                sha256_fingerprint: row.get(1)?,
                subject: row.get(2)?,
                trusted_at: row.get(3)?,
            })
        })
        .optional()
        .map_err(db_err)
    }

    /// Reads an arbitrary key from the `meta` table.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if the query fails.
    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StorageError> {
        let conn = self.lock_conn()?;
        conn.prepare_cached("SELECT value FROM meta WHERE key = ?1")
            .map_err(db_err)?
            .query_row(params![key], |row| row.get(0))
            .optional()
            .map_err(db_err)
    }

    /// Writes an arbitrary key-value entry into the `meta` table.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if persistence fails.
    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.prepare_cached(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .map_err(db_err)?
        .execute(params![key, value])
        .map_err(db_err)?;
        Ok(())
    }
}
