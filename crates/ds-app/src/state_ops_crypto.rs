//! Encryption, decryption, and attachment helpers on [`AppState`].

use crate::rich_markdown::rich_doc_to_markdown;
use crate::rich_model::{BlockAlign, InlineRun, RichBlock};
use crate::state::{ActiveModal, AppState};
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::Attachment;
use std::collections::BTreeMap;

impl AppState {
    pub(crate) fn purge_unlocked_note_state(&mut self, note_id: &ObjectId) {
        self.unlocked_notes.remove(note_id);
        self.unlocked_passphrases.remove(note_id);
        self.unlocked_at.remove(note_id);
    }

    pub(crate) fn clone_note_attachments_for_copy(
        &self,
        source: &BTreeMap<String, Attachment>,
        new_note_id: &ObjectId,
    ) -> BTreeMap<String, Attachment> {
        let mut cloned = BTreeMap::new();
        for (key, att) in source {
            let old_file_id = att.file_id.clone();
            let new_file_id = ObjectId::mint_local(LocalPrefix::File);
            let mut next = att.clone();
            next.file_id = new_file_id.clone();
            next.remote_file_id = None;
            next.parent_id = new_note_id.clone();
            if next.ref_id.is_none() {
                next.ref_id = Some(old_file_id.as_str().to_owned());
            }
            if let Ok(bytes) = self.blob_store.get_attachment(&old_file_id)
                && let Ok(path) = self.blob_store.put_attachment(&new_file_id, &bytes)
            {
                next.path = path;
            }
            let next_key = if key == old_file_id.as_str() {
                new_file_id.as_str().to_owned()
            } else {
                key.clone()
            };
            cloned.insert(next_key, next);
        }
        cloned
    }
    /// Unlocks an encrypted note via `ds_core::crypto::decrypt_note_html` and remembers its passphrase.
    pub fn unlock_note(&mut self, note_id: &ObjectId, passphrase: &str) -> Result<(), String> {
        if passphrase.trim().is_empty() {
            return Err("Passphrase cannot be empty".to_owned());
        }
        let note = self.note_store.get_note(note_id).map_err(|e| e.to_string())?;
        if !ds_core::crypto::is_salted_ciphertext(&note.content) {
            return Err("Note content is not valid encrypted ciphertext".to_owned());
        }
        let html = ds_core::crypto::decrypt_note_html(&note.content, passphrase)
            .map_err(|e| e.to_string())?;
        self.unlocked_notes.insert(note_id.clone(), html);
        self.unlocked_passphrases
            .insert(note_id.clone(), zeroize::Zeroizing::new(passphrase.to_owned()));
        self.unlocked_at
            .insert(note_id.clone(), chrono::Utc::now().timestamp());
        self.open_note(note_id);
        Ok(())
    }

    /// Refreshes the unlock/activity timestamp for an already-unlocked encrypted note.
    pub fn touch_unlocked_note(&mut self, note_id: &ObjectId, now_ts: i64) {
        if self.unlocked_notes.contains_key(note_id) {
            self.unlocked_at.insert(note_id.clone(), now_ts);
        }
    }

    /// Refreshes the unlock/activity timestamp for every currently unlocked encrypted note.
    pub fn touch_all_unlocked_notes(&mut self, now_ts: i64) {
        for id in self.unlocked_notes.keys().cloned().collect::<Vec<_>>() {
            self.unlocked_at.insert(id, now_ts);
        }
    }

    /// Locks an unlocked encrypted note, saving dirty edits first and clearing decrypted state.
    pub fn lock_note(&mut self, note_id: &ObjectId) -> bool {
        if !self.unlocked_notes.contains_key(note_id)
            && !self.unlocked_passphrases.contains_key(note_id)
        {
            return false;
        }
        let is_active = self
            .active_note
            .as_ref()
            .is_some_and(|n| &n.object_id == note_id);
        if is_active && self.editor_dirty {
            let _ = self.save_active_note();
        }
        self.unlocked_notes.remove(note_id);
        self.unlocked_passphrases.remove(note_id);
        self.unlocked_at.remove(note_id);

        if let Some(note) = self
            .active_note
            .as_ref()
            .filter(|n| &n.object_id == note_id)
            .cloned()
            .or_else(|| self.note_store.get_note(note_id).ok())
        {
            self.invalidate_note_image_cache(&note);
        }

        if is_active {
            if matches!(
                self.active_modal,
                Some(
                    ActiveModal::ImageViewer { .. }
                        | ActiveModal::PdfViewer { .. }
                        | ActiveModal::InsertLink { .. }
                )
            ) {
                self.active_modal = None;
            }
            self.open_note(note_id);
        }
        true
    }

    /// Auto-locks any unlocked encrypted notes whose inactivity duration reached `encrypt_auto_lock_mins`.
    pub fn expire_unlocked_notes(&mut self, now_ts: i64) -> Vec<ObjectId> {
        let Some(mins) = self.settings.encrypt_auto_lock_mins.filter(|&m| m > 0) else {
            return Vec::new();
        };
        let ttl_secs = i64::from(mins).saturating_mul(60);
        let expired: Vec<ObjectId> = self
            .unlocked_notes
            .keys()
            .filter(|id| {
                let last_ts = self.unlocked_at.get(*id).copied().unwrap_or(0);
                now_ts.saturating_sub(last_ts) >= ttl_secs
            })
            .cloned()
            .collect();
        let mut locked = Vec::with_capacity(expired.len());
        for id in expired {
            if self.lock_note(&id) {
                locked.push(id);
            }
        }
        locked
    }

    /// Encrypts or permanently decrypts a note via `ds_core::crypto`, strictly verifying passphrase first.
    pub fn set_note_encrypted(
        &mut self,
        note_id: &ObjectId,
        encrypt: bool,
        passphrase: &str,
    ) -> Result<(), String> {
        if passphrase.trim().is_empty() {
            return Err("Passphrase cannot be empty".to_owned());
        }
        let mut note = self.note_store.get_note(note_id).map_err(|e| e.to_string())?;
        if encrypt {
            let html = if self.active_note.as_ref().is_some_and(|a| &a.object_id == note_id) {
                self.flush_markdown_to_doc();
                self.editor_doc.to_html()
            } else {
                self.blob_store
                    .get_note_content(note_id)
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .unwrap_or_else(|| note.content.clone())
            };
            let cipher =
                ds_core::crypto::encrypt_note_html(&html, passphrase).map_err(|e| e.to_string())?;
            if self.settings.copy_delete_orig {
                note.encrypt = true;
                note.brief.clear();
                note.content = cipher;
                for att in note.attachments.values_mut() {
                    if let Ok(bytes) = self.blob_store.get_attachment(&att.file_id)
                        && !ds_core::crypto::is_encrypted_attachment_blob(&bytes)
                        && let Ok(enc_bytes) =
                            ds_core::crypto::encrypt_openssl_salted_bytes(&bytes, passphrase)
                    {
                        att.md5 = ds_core::md5::md5_hex(&enc_bytes);
                        if let Ok(path) = self.blob_store.put_attachment(&att.file_id, &enc_bytes) {
                            att.path = path;
                        }
                    }
                    att.encrypt = true;
                }
                self.unlocked_notes.insert(note_id.clone(), html);
                self.unlocked_passphrases
                    .insert(note_id.clone(), zeroize::Zeroizing::new(passphrase.to_owned()));
                self.unlocked_at
                    .insert(note_id.clone(), chrono::Utc::now().timestamp());
                self.invalidate_note_image_cache(&note);
                self.note_store.save_note(&note, true).map_err(|e| e.to_string())?;
                self.refresh_all();
                self.open_note(note_id);
            } else {
                let mut copy = note;
                let copy_id = ObjectId::mint_local(LocalPrefix::Note);
                copy.object_id = copy_id.clone();
                copy.remote_object_id = None;
                copy.title = format!("{} (Encrypted)", copy.title);
                copy.encrypt = true;
                copy.brief.clear();
                copy.content = cipher;
                copy.attachments =
                    self.clone_note_attachments_for_copy(&copy.attachments, &copy_id);
                for att in copy.attachments.values_mut() {
                    if let Ok(bytes) = self.blob_store.get_attachment(&att.file_id)
                        && !ds_core::crypto::is_encrypted_attachment_blob(&bytes)
                        && let Ok(enc_bytes) =
                            ds_core::crypto::encrypt_openssl_salted_bytes(&bytes, passphrase)
                    {
                        att.md5 = ds_core::md5::md5_hex(&enc_bytes);
                        if let Ok(path) = self.blob_store.put_attachment(&att.file_id, &enc_bytes) {
                            att.path = path;
                        }
                    }
                    att.encrypt = true;
                }
                self.unlocked_notes.insert(copy_id.clone(), html);
                self.unlocked_passphrases
                    .insert(copy_id.clone(), zeroize::Zeroizing::new(passphrase.to_owned()));
                self.unlocked_at
                    .insert(copy_id.clone(), chrono::Utc::now().timestamp());
                self.note_store.save_note(&copy, true).map_err(|e| e.to_string())?;
                self.refresh_all();
                self.open_note(&copy_id);
            }
            Ok(())
        } else {
            let mut html = if ds_core::crypto::is_salted_ciphertext(&note.content) {
                ds_core::crypto::decrypt_note_html(&note.content, passphrase)
                    .map_err(|_| "Incorrect passphrase".to_owned())?
            } else {
                return Err("Note content is not valid encrypted ciphertext".to_owned());
            };
            let is_active = self
                .active_note
                .as_ref()
                .is_some_and(|a| &a.object_id == note_id);
            if is_active && self.editor_dirty {
                self.flush_markdown_to_doc();
                html = self.editor_doc.to_html();
                let trimmed = self.editor_title.trim();
                note.title = if trimmed.is_empty() {
                    crate::i18n_ui::tr(self.locale, "untitled_note").to_owned()
                } else {
                    trimmed.chars().take(256).collect()
                };
                note.mtime = chrono::Utc::now().timestamp();
                self.editor_dirty = false;
            }
            self.purge_unlocked_note_state(note_id);
            note.encrypt = false;
            note.content = html.clone();
            note.brief =
                ds_core::html_plain::extract_brief(&html, ds_core::html_plain::BRIEF_MAX_CHARS);
            for att in note.attachments.values_mut() {
                if let Ok(bytes) = self.blob_store.get_attachment(&att.file_id)
                    && !ds_core::crypto::is_saltv2_ciphertext(&bytes)
                    && ds_core::crypto::is_encrypted_attachment_blob(&bytes)
                    && let Ok(pt_bytes) =
                        ds_core::crypto::decrypt_openssl_salted_bytes(&bytes, passphrase)
                {
                    att.md5 = ds_core::md5::md5_hex(&pt_bytes);
                    if let Ok(path) = self.blob_store.put_attachment(&att.file_id, &pt_bytes) {
                        att.path = path;
                    }
                }
                att.encrypt = false;
            }
            self.invalidate_note_image_cache(&note);
            let _ = self.blob_store.put_note_content(note_id, html.as_bytes());
            self.note_store.save_note(&note, true).map_err(|e| e.to_string())?;
            self.refresh_all();
            self.open_note(note_id);
            Ok(())
        }
    }

    /// Attaches a file to the active note using `ds_core::md5::md5_hex`.
    pub fn attach_file_to_active_note(&mut self, filename: &str, bytes: &[u8]) -> Option<Attachment> {
        if !self.is_active_note_editable() {
            return None;
        }
        let mut note = self.active_note.clone()?;
        let stored_bytes: std::borrow::Cow<'_, [u8]> = if note.encrypt {
            let pass = self.unlocked_passphrases.get(&note.object_id)?;
            let enc = ds_core::crypto::encrypt_openssl_salted_bytes(bytes, pass).ok()?;
            std::borrow::Cow::Owned(enc)
        } else {
            std::borrow::Cow::Borrowed(bytes)
        };
        let file_id = ObjectId::mint_local(LocalPrefix::File);
        let rel_path = self.blob_store.put_attachment(&file_id, &stored_bytes).ok()?;
        let lower = filename.to_ascii_lowercase();
        let is_image = lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".gif")
            || lower.ends_with(".webp");
        let ref_id = is_image.then(|| file_id.as_str().to_owned());
        let (width, height) = if is_image {
            image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok())
                .unwrap_or((800, 600))
        } else {
            (0, 0)
        };
        let mime_type = match lower.rsplit('.').next() {
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("pdf") => "application/pdf",
            _ => "application/octet-stream",
        };
        let att = Attachment {
            file_id: file_id.clone(),
            remote_file_id: None,
            parent_id: note.object_id.clone(),
            md5: ds_core::md5::md5_hex(&stored_bytes),
            path: rel_path,
            filename: filename.to_owned(),
            size: bytes.len() as u64,
            width,
            height,
            mime_type: mime_type.to_owned(),
            ctime: chrono::Utc::now().timestamp(),
            ref_id: ref_id.clone(),
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: note.encrypt,
            extra: None,
        };
        note.attachments.insert(file_id.as_str().to_owned(), att.clone());
        if let Some(ref_key) = ref_id {
            self.flush_markdown_to_doc();
            self.remove_image_cache_key(&ref_key);
            self.image_dims_cache.remove(&ref_key);
            self.image_dims_cache_order.retain(|k| k != &ref_key);
            let idx = self.editor_doc.blocks.len();
            self.insert_editor_block(
                idx,
                RichBlock::InlineImage {
                    ref_id: ref_key,
                    alt: filename.to_owned(),
                    width_px: Some(width.clamp(160, 540)),
                },
            );
        }
        self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
        self.editor_markdown_revision = self.editor_markdown_revision.wrapping_add(1);
        self.editor_markdown_ahead = false;
        self.active_note = Some(note);
        if self.save_active_note().is_err() {
            return None;
        }
        Some(att)
    }

    /// Removes `file_id` from the active note, deletes orphaned inline image blocks, and persists.
    pub fn remove_attachment_from_active_note(&mut self, file_id: &ObjectId) -> bool {
        if !self.is_active_note_editable() {
            return false;
        }
        let Some(mut note) = self.active_note.clone() else {
            return false;
        };
        let Some(removed) = note.attachments.remove(file_id.as_str()) else {
            return false;
        };
        let ref_key = removed
            .ref_id
            .unwrap_or_else(|| file_id.as_str().to_owned());
        let pdf_ref_key = removed.pdf_ref.clone();
        let remote_id_key = removed
            .remote_file_id
            .as_ref()
            .map(|id| id.as_str().to_owned());
        self.flush_markdown_to_doc();
        self.remove_image_cache_key(&ref_key);
        self.remove_image_cache_key(file_id.as_str());
        self.image_dims_cache.remove(&ref_key);
        self.image_dims_cache.remove(file_id.as_str());
        self.image_dims_cache_order
            .retain(|k| k != &ref_key && k != file_id.as_str());
        self.editor_doc.blocks.retain(|b| match b.as_ref() {
            RichBlock::InlineImage { ref_id, .. } => {
                ref_id != &ref_key && ref_id != file_id.as_str()
            }
            RichBlock::InlinePdf { pdf_ref, .. } => {
                pdf_ref != file_id.as_str()
                    && pdf_ref != ref_key.as_str()
                    && pdf_ref_key.as_deref() != Some(pdf_ref.as_str())
                    && remote_id_key.as_deref() != Some(pdf_ref.as_str())
            }
            _ => true,
        });
        if self.editor_doc.blocks.is_empty() {
            self.editor_doc.push_block(RichBlock::Paragraph {
                runs: vec![InlineRun::plain("")],
                align: BlockAlign::Left,
                indent: 0,
            });
        }
        self.editor_markdown = rich_doc_to_markdown(&self.editor_doc);
        self.editor_doc_revision = self.editor_doc_revision.wrapping_add(1);
        self.editor_markdown_revision = self.editor_markdown_revision.wrapping_add(1);
        self.editor_markdown_ahead = false;
        let _ = self.blob_store.delete_attachment(file_id);
        self.active_note = Some(note);
        let _ = self.save_active_note();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::RichDocument;
    use ds_types::NoteStore;

    #[test]
    fn auto_lock_disabled_does_not_expire_unlocked_notes() {
        let mut state = AppState::with_demo_store();
        state.settings.encrypt_auto_lock_mins = None;
        let id = state
            .create_encrypted_note("secret-pass")
            .expect("create encrypted note");
        let unlocked_ts = state.unlocked_at[&id];

        let locked = state.expire_unlocked_notes(unlocked_ts + 86_400);
        assert!(locked.is_empty());
        assert!(state.unlocked_notes.contains_key(&id));
        assert!(state.unlocked_passphrases.contains_key(&id));
    }

    #[test]
    fn auto_lock_saves_dirty_edits_and_relocks_after_timeout() {
        let mut state = AppState::with_demo_store();
        state.settings.encrypt_auto_lock_mins = Some(5);
        let id = state
            .create_encrypted_note("secret-pass")
            .expect("create encrypted note");
        let base_ts = 1_700_000_000;
        state.touch_unlocked_note(&id, base_ts);

        state.mutate_editor_block(0, |b| {
            *b = RichBlock::Paragraph {
                runs: vec![InlineRun::plain("Edited confidential secret")],
                align: BlockAlign::Left,
                indent: 0,
            };
        });
        assert!(state.editor_dirty);
        let after_edit_ts = state.unlocked_at[&id];

        assert!(state.expire_unlocked_notes(after_edit_ts + 299).is_empty());
        assert!(state.unlocked_notes.contains_key(&id));

        let locked = state.expire_unlocked_notes(after_edit_ts + 300);
        assert_eq!(locked, vec![id.clone()]);
        assert!(!state.unlocked_notes.contains_key(&id));
        assert!(!state.unlocked_passphrases.contains_key(&id));
        assert!(!state.unlocked_at.contains_key(&id));
        assert!(!state.is_active_note_editable());
        assert_eq!(state.editor_doc, RichDocument::empty());
        assert!(state.editor_doc.plain_text().is_empty());
        assert!(!state.editor_dirty);

        state
            .unlock_note(&id, "secret-pass")
            .expect("re-unlock after auto-lock");
        assert!(state.unlocked_notes.contains_key(&id));
        assert_eq!(
            state.editor_doc.plain_text().trim(),
            "Edited confidential secret"
        );
    }

    #[test]
    fn manual_lock_note_relocks_immediately_and_is_idempotent() {
        let mut state = AppState::with_demo_store();
        let id = state
            .create_encrypted_note("secret-pass")
            .expect("create encrypted note");
        assert!(state.unlocked_notes.contains_key(&id));
        assert!(state.lock_note(&id));
        assert!(!state.unlocked_notes.contains_key(&id));
        assert!(!state.unlocked_passphrases.contains_key(&id));
        assert!(!state.unlocked_at.contains_key(&id));
        assert!(!state.lock_note(&id));
    }

    #[test]
    fn touch_unlocked_note_extends_inactivity_deadline() {
        let mut state = AppState::with_demo_store();
        state.settings.encrypt_auto_lock_mins = Some(1);
        let id = state
            .create_encrypted_note("secret-pass")
            .expect("create encrypted note");
        let t0 = 1_700_000_000;
        state.touch_unlocked_note(&id, t0);
        state.touch_unlocked_note(&id, t0 + 45);

        assert!(state.expire_unlocked_notes(t0 + 60).is_empty());
        assert!(state.expire_unlocked_notes(t0 + 104).is_empty());
        assert_eq!(state.expire_unlocked_notes(t0 + 105), vec![id]);
    }

    #[test]
    fn permanent_decrypt_preserves_unsaved_edits_on_dirty_active_note() {
        let mut state = AppState::with_demo_store();
        let id = state
            .create_encrypted_note("pass123")
            .expect("create encrypted note");
        state.mutate_editor_block(0, |b| {
            *b = RichBlock::Paragraph {
                runs: vec![InlineRun::plain("Unsaved live edit")],
                align: BlockAlign::Left,
                indent: 0,
            };
        });
        assert!(state.editor_dirty);

        state
            .set_note_encrypted(&id, false, "pass123")
            .expect("permanent decrypt");
        let saved = state.note_store.get_note(&id).unwrap();
        assert!(!saved.encrypt);
        assert_eq!(state.editor_doc.plain_text().trim(), "Unsaved live edit");
        assert!(saved.content.contains("Unsaved live edit"));
    }

    #[test]
    fn encrypt_copy_clones_attachments_with_fresh_ids_and_isolated_blobs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = AppState::open_local(tmp.path()).unwrap();
        state.settings.copy_delete_orig = false;
        let orig_id = state.create_new_note(false);
        let orig_att = state
            .attach_file_to_active_note("pic.png", b"PNGDATA")
            .expect("attach");

        state
            .set_note_encrypted(&orig_id, true, "pw123")
            .expect("encrypt copy");
        let copy_id = state.active_note.as_ref().unwrap().object_id.clone();
        assert_ne!(copy_id, orig_id);

        let copy_note = state.note_store.get_note(&copy_id).unwrap();
        let copy_att = copy_note.attachments.values().next().expect("cloned attachment");
        assert_ne!(copy_att.file_id, orig_att.file_id);
        assert_eq!(copy_att.parent_id, copy_id);
        assert!(copy_att.remote_file_id.is_none());

        state.note_store.delete_note(&orig_id, true, false).unwrap();
        let stored_blob = state.blob_store.get_attachment(&copy_att.file_id).unwrap();
        assert!(ds_core::crypto::is_encrypted_attachment_blob(&stored_blob));
        assert_eq!(
            ds_core::crypto::decrypt_openssl_salted_bytes(&stored_blob, "pw123").unwrap(),
            b"PNGDATA"
        );
    }

    #[test]
    fn attach_and_remove_reject_locked_note_and_enqueue_single_sync_per_op() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = AppState::open_local(tmp.path()).unwrap();
        let enc_id = state.create_encrypted_note("pw123").unwrap();
        assert!(state.lock_note(&enc_id));
        assert!(state.attach_file_to_active_note("secret.txt", b"abc").is_none());
        assert!(state.note_store.get_note(&enc_id).unwrap().attachments.is_empty());

        let note_id = state.create_new_note(false);
        let sqlite = state.sqlite_store.as_ref().unwrap().clone();
        for item in sqlite.list_pending_sync().unwrap() {
            sqlite.complete_sync_item(item.id).unwrap();
        }

        let att = state
            .attach_file_to_active_note("doc.txt", b"hello")
            .expect("attach to editable note");
        assert_eq!(sqlite.sync_queue_len().unwrap(), 1);
        for item in sqlite.list_pending_sync().unwrap() {
            sqlite.complete_sync_item(item.id).unwrap();
        }

        assert!(state.remove_attachment_from_active_note(&att.file_id));
        assert_eq!(sqlite.sync_queue_len().unwrap(), 1);
        assert!(state.note_store.get_note(&note_id).unwrap().attachments.is_empty());
    }

    #[test]
    fn attaching_file_to_encrypted_unlocked_note_stores_ciphertext_at_rest() {
        use image::{ImageFormat as ImgFmt, Rgba, RgbaImage};
        use std::io::Cursor;

        let mut img = RgbaImage::new(2, 2);
        img.put_pixel(0, 0, Rgba([5, 6, 7, 255]));
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), ImgFmt::Png)
            .expect("encode png");

        let tmp = tempfile::tempdir().unwrap();
        let mut state = AppState::open_local(tmp.path()).unwrap();
        let _enc_id = state.create_encrypted_note("pw_secret").unwrap();
        let att = state
            .attach_file_to_active_note("secret.png", &png)
            .expect("attach to unlocked encrypted note");
        assert!(att.encrypt);

        let disk_bytes = state.blob_store.get_attachment(&att.file_id).unwrap();
        assert!(ds_core::crypto::is_encrypted_attachment_blob(&disk_bytes));
        assert_ne!(disk_bytes, png);
        assert!(state.cached_image(att.ref_id.as_deref().unwrap()).is_some());
    }
}
