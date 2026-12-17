//! `BlobStore`, `VaultStore`, and search helpers for [`MemoryDemoStore`].

use crate::demo_store::MemoryDemoStore;
use ds_types::error::StorageError;
use ds_types::id::ObjectId;
use ds_types::models::{Note, NoteSortBy, NoteSummary, SearchQuery, SortDirection};
use ds_types::sync_types::{ServerInfo, TlsPinRecord};
use ds_types::traits::{BlobStore, VaultStore};

impl BlobStore for MemoryDemoStore {
    fn put_note_content(&self, note_id: &ObjectId, html: &[u8]) -> Result<String, StorageError> {
        self.note_blobs
            .write()
            .insert(note_id.clone(), html.to_vec());
        Ok(format!("notes/{note_id}.html"))
    }

    fn get_note_content(&self, note_id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        self.note_blobs
            .read()
            .get(note_id)
            .cloned()
            .ok_or_else(|| StorageError::NotFound(note_id.to_string()))
    }

    fn delete_note_blobs(&self, note_id: &ObjectId) -> Result<(), StorageError> {
        self.note_blobs.write().remove(note_id);
        self.thumb_blobs.write().remove(note_id);
        Ok(())
    }

    fn put_attachment(&self, file_id: &ObjectId, bytes: &[u8]) -> Result<String, StorageError> {
        self.attachment_blobs
            .write()
            .insert(file_id.clone(), bytes.to_vec());
        Ok(format!("attachments/{file_id}"))
    }

    fn get_attachment(&self, file_id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        self.attachment_blobs
            .read()
            .get(file_id)
            .cloned()
            .ok_or_else(|| StorageError::NotFound(file_id.to_string()))
    }

    fn put_thumb(&self, note_id: &ObjectId, png_bytes: &[u8]) -> Result<String, StorageError> {
        self.thumb_blobs
            .write()
            .insert(note_id.clone(), png_bytes.to_vec());
        Ok(format!("thumbs/{note_id}.png"))
    }

    fn get_thumb(&self, note_id: &ObjectId) -> Result<Vec<u8>, StorageError> {
        self.thumb_blobs
            .read()
            .get(note_id)
            .cloned()
            .ok_or_else(|| StorageError::NotFound(note_id.to_string()))
    }
}

impl VaultStore for MemoryDemoStore {
    fn save_server_info(&self, info: &ServerInfo) -> Result<(), StorageError> {
        *self.server_info.write() = Some(info.clone());
        Ok(())
    }

    fn load_server_info(&self) -> Result<Option<ServerInfo>, StorageError> {
        Ok(self.server_info.read().clone())
    }

    fn clear_session(&self) -> Result<(), StorageError> {
        *self.server_info.write() = None;
        self.secrets.write().clear();
        Ok(())
    }

    fn save_secret(&self, account: &str, secret: &str) -> Result<(), StorageError> {
        self.secrets
            .write()
            .insert(account.to_owned(), secret.to_owned());
        Ok(())
    }

    fn load_secret(&self, account: &str) -> Result<Option<String>, StorageError> {
        Ok(self.secrets.read().get(account).cloned())
    }

    fn save_tls_pin(&self, pin: &TlsPinRecord) -> Result<(), StorageError> {
        self.tls_pins
            .write()
            .insert(pin.host_port.clone(), pin.clone());
        Ok(())
    }

    fn load_tls_pin(&self, host_port: &str) -> Result<Option<TlsPinRecord>, StorageError> {
        Ok(self.tls_pins.read().get(host_port).cloned())
    }
}

fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        if hb.len() < nb.len() {
            return false;
        }
        let first = nb[0];
        let first_upper = first.to_ascii_uppercase();
        let limit = hb.len() - nb.len();
        let mut pos = 0;
        while pos <= limit {
            let rel = if first == first_upper {
                memchr::memchr(first, &hb[pos..=limit])
            } else {
                memchr::memchr2(first, first_upper, &hb[pos..=limit])
            };
            let Some(offset) = rel else {
                return false;
            };
            let idx = pos + offset;
            if hb[idx..idx + nb.len()].eq_ignore_ascii_case(nb) {
                return true;
            }
            pos = idx + 1;
        }
        return false;
    }
    haystack.to_lowercase().contains(needle_lower)
}

pub(crate) fn search_demo_notes(
    store: &MemoryDemoStore,
    query: &SearchQuery,
    to_summary: fn(&Note) -> NoteSummary,
    sort_summaries: fn(&mut [NoteSummary], NoteSortBy, SortDirection),
) -> Result<Vec<NoteSummary>, StorageError> {
    let kw = query.keyword.trim().to_lowercase();
    let title_kw = query.title.as_deref().map(str::to_lowercase);
    let wanted_recycle = query.recycle.unwrap_or(false);
    let mut out: Vec<NoteSummary> = store
        .notes
        .read()
        .values()
        .filter(|n| n.recycle == wanted_recycle)
        .filter(|n| match query.archive_filter {
            Some(true) => n.archive,
            Some(false) => !n.archive,
            None => query.include_archive || !n.archive,
        })
        .filter(|n| query.notebook_id.as_ref().is_none_or(|nb| &n.parent_id == nb))
        .filter(|n| query.notebook_ids.is_empty() || query.notebook_ids.contains(&n.parent_id))
        .filter(|n| query.mtime_from.is_none_or(|t| n.mtime >= t))
        .filter(|n| query.mtime_to.is_none_or(|t| n.mtime <= t))
        .filter(|n| query.ctime_from.is_none_or(|t| n.ctime >= t))
        .filter(|n| query.ctime_to.is_none_or(|t| n.ctime <= t))
        .filter(|n| {
            if query.tags.is_empty() {
                return true;
            }
            let matches_tag = |wanted: &str| {
                n.tags.iter().any(|t| {
                    t == wanted
                        || (query.include_subtags
                            && t.len() > wanted.len()
                            && t.starts_with(wanted)
                            && t.as_bytes()[wanted.len()] == b'/')
                })
            };
            if query.intersect_tags {
                query.tags.iter().all(|t| matches_tag(t))
            } else {
                query.tags.iter().any(|t| matches_tag(t))
            }
        })
        .filter(|n| {
            title_kw
                .as_deref()
                .is_none_or(|tk| contains_case_insensitive(&n.title, tk))
        })
        .filter(|n| {
            if kw.is_empty() {
                true
            } else {
                contains_case_insensitive(&n.title, &kw)
                    || contains_case_insensitive(&n.brief, &kw)
                    || (!n.encrypt && contains_case_insensitive(&n.content, &kw))
                    || n.tags.iter().any(|t| contains_case_insensitive(t, &kw))
            }
        })
        .map(to_summary)
        .collect();
    sort_summaries(&mut out, NoteSortBy::Mtime, SortDirection::Desc);
    Ok(out)
}
