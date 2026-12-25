//! Typed wrappers for all `SYNO.NoteStation.*` API endpoints:
//! Notebook, Stack, Note, Tag, Shortcut, Smart, Todo, Permission/Share, Version, and Setting.

use crate::api::SynoClient;
use crate::endpoints_models::{
    NoteListResp, NotebookListResp, VersionListResp, parse_note_value_with_user,
    parse_notebook_value,
};
use crate::endpoints_note_params::{
    build_attachment_upload_meta, build_note_create_params, build_note_set_params,
    params_to_json_strings,
};
use crate::transport_crypto::{SynoEncryptionInfo, encrypt_transport_fields};
use ds_types::{Note, Notebook, ProtocolError, SynoErrorCode};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub use crate::endpoints_misc::{SettingApi, ShareApi, ShortcutApi, SmartApi, TagApi, TodoApi};

/// Treats API errors whose [`SynoErrorCode`] is listed in `codes` as success (`Ok(())`).
pub(crate) fn ok_ignoring<T>(
    res: Result<T, ProtocolError>,
    codes: &[SynoErrorCode],
) -> Result<(), ProtocolError> {
    match res {
        Ok(_) => Ok(()),
        Err(ProtocolError::Api { code, .. }) if codes.contains(&code) => Ok(()),
        Err(e) => Err(e),
    }
}

pub(crate) fn object_id_params(object_id: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([(
        "object_id".into(),
        Value::String(object_id.to_owned()),
    )])
}

pub(crate) fn notebook_create_params(
    title: &str,
    stack: Option<&str>,
) -> BTreeMap<String, Value> {
    let mut p = BTreeMap::from([("title".into(), Value::String(title.to_owned()))]);
    if let Some(s) = stack {
        p.insert("stack".into(), Value::String(s.to_owned()));
    }
    p
}

pub(crate) fn notebook_set_params(
    object_id: &str,
    title: Option<&str>,
    stack: Option<&str>,
) -> BTreeMap<String, Value> {
    let mut p = object_id_params(object_id);
    if let Some(t) = title {
        p.insert("title".into(), Value::String(t.to_owned()));
    }
    if let Some(s) = stack {
        p.insert("stack".into(), Value::String(s.to_owned()));
    }
    p
}

pub(crate) fn notebook_delete_params(
    object_id: &str,
    recursive: bool,
) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("object_id".into(), Value::String(object_id.to_owned())),
        ("recursive".into(), Value::Bool(recursive)),
    ])
}

pub(crate) fn stack_set_params(stack_id: &str, name: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("stack_id".into(), Value::String(stack_id.to_owned())),
        ("name".into(), Value::String(name.to_owned())),
    ])
}

pub(crate) fn stack_delete_params(stack_id: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([("stack_id".into(), Value::String(stack_id.to_owned()))])
}

pub(crate) fn note_delete_params(
    object_id: &str,
    recycle: bool,
) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("object_id".into(), Value::String(object_id.to_owned())),
        ("recycle".into(), Value::Bool(recycle)),
    ])
}

#[derive(Debug, Deserialize)]
struct EncryptTokenResp {
    token: String,
}

/// `SYNO.NoteStation.Notebook`, `Notebook.Preset`, and `Notebook.Polling` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotebookApi;

impl NotebookApi {
    /// Lists all notebooks (`SYNO.NoteStation.Notebook` v2 `list`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the RPC fails.
    pub async fn list(&self, client: &SynoClient) -> Result<Vec<Notebook>, ProtocolError> {
        let resp: NotebookListResp = client
            .call_entry("SYNO.NoteStation.Notebook", 2, "list", &BTreeMap::new())
            .await?;
        Ok(resp.notebooks.iter().map(parse_notebook_value).collect())
    }

    /// Creates a notebook and returns `{ object_id, ver, ctime }` JSON.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if creation fails.
    pub async fn create(
        &self,
        client: &SynoClient,
        title: &str,
        stack: Option<&str>,
    ) -> Result<Value, ProtocolError> {
        let p = notebook_create_params(title, stack);
        client
            .call_entry("SYNO.NoteStation.Notebook", 2, "create", &p)
            .await
    }

    /// Updates notebook title or stack (`SYNO.NoteStation.Notebook` v2 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the update fails.
    pub async fn set(
        &self,
        client: &SynoClient,
        object_id: &str,
        title: Option<&str>,
        stack: Option<&str>,
    ) -> Result<Value, ProtocolError> {
        let p = notebook_set_params(object_id, title, stack);
        client
            .call_entry("SYNO.NoteStation.Notebook", 2, "set", &p)
            .await
    }

    /// Deletes a notebook (`SYNO.NoteStation.Notebook` v2 `delete`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if deletion fails.
    pub async fn delete(
        &self,
        client: &SynoClient,
        object_id: &str,
        recursive: bool,
    ) -> Result<Value, ProtocolError> {
        let p = notebook_delete_params(object_id, recursive);
        client
            .call_entry("SYNO.NoteStation.Notebook", 2, "delete", &p)
            .await
    }

    /// Marks `object_id` as the default preset notebook (`SYNO.NoteStation.Notebook.Preset` v1 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if setting preset fails.
    pub async fn set_preset(
        &self,
        client: &SynoClient,
        object_id: &str,
    ) -> Result<Value, ProtocolError> {
        let p = object_id_params(object_id);
        client
            .call_entry("SYNO.NoteStation.Notebook.Preset", 1, "set", &p)
            .await
    }

    /// Starts an archive/unarchive polling job (`SYNO.NoteStation.Notebook.Polling` v1 `archive`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the request fails.
    pub async fn archive(
        &self,
        client: &SynoClient,
        object_id: &str,
        enable: bool,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("enable".into(), Value::Bool(enable));
        client
            .call_entry("SYNO.NoteStation.Notebook.Polling", 1, "archive", &p)
            .await
    }

    /// Queries archive polling job progress (`SYNO.NoteStation.Notebook.Polling` v1 `archive_status`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the request fails.
    pub async fn archive_status(
        &self,
        client: &SynoClient,
        task_id: &str,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("task_id".into(), Value::String(task_id.to_owned()));
        client
            .call_entry("SYNO.NoteStation.Notebook.Polling", 1, "archive_status", &p)
            .await
    }

    /// Stops/finalizes a completed archive polling job (`SYNO.NoteStation.Notebook.Polling` v1 `archive_stop`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the request fails.
    pub async fn archive_stop(
        &self,
        client: &SynoClient,
        task_id: &str,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("task_id".into(), Value::String(task_id.to_owned()));
        client
            .call_entry("SYNO.NoteStation.Notebook.Polling", 1, "archive_stop", &p)
            .await
    }

    /// Archives or unarchives a notebook and polls `archive_status` until finished,
    /// finalizing with `archive_stop`.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if any polling RPC fails.
    pub async fn archive_and_poll(
        &self,
        client: &SynoClient,
        object_id: &str,
        enable: bool,
    ) -> Result<Value, ProtocolError> {
        let start_resp = self.archive(client, object_id, enable).await?;
        let Some(task_id) = start_resp.get("task_id").and_then(Value::as_str) else {
            return Ok(start_resp);
        };
        let mut delay_ms = 200_u64;
        for _ in 0..20 {
            let status = self.archive_status(client, task_id).await?;
            if status.get("finish").and_then(Value::as_bool) == Some(true) {
                return self.archive_stop(client, task_id).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            delay_ms = (delay_ms.saturating_mul(2)).min(2000);
        }
        let _ = self.archive_stop(client, task_id).await;
        Err(ProtocolError::Transport(format!(
            "notebook archive polling timed out for task '{task_id}'"
        )))
    }
}

/// `SYNO.NoteStation.Stack` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct StackApi;

impl StackApi {
    /// Renames a stack (`stack_id` format `<name>#<uid>`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on API error.
    pub async fn set(
        &self,
        client: &SynoClient,
        stack_id: &str,
        name: &str,
    ) -> Result<Value, ProtocolError> {
        let p = stack_set_params(stack_id, name);
        client
            .call_entry("SYNO.NoteStation.Stack", 1, "set", &p)
            .await
    }

    /// Deletes a stack, ignoring `114` (`NotFound`) per Note Station protocol.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on non-114 errors.
    pub async fn delete(&self, client: &SynoClient, stack_id: &str) -> Result<(), ProtocolError> {
        let p = stack_delete_params(stack_id);
        ok_ignoring(
            client
                .call_entry::<Value>("SYNO.NoteStation.Stack", 1, "delete", &p)
                .await,
            &[SynoErrorCode::NotFound],
        )
    }
}

/// `SYNO.NoteStation.Note`, `Note.Version`, and `Note.Encrypt` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoteApi;

impl NoteApi {
    /// Lists note metadata (`SYNO.NoteStation.Note` v2 `list`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if listing fails.
    pub async fn list(&self, client: &SynoClient) -> Result<Vec<Note>, ProtocolError> {
        let resp: NoteListResp = client
            .call_entry("SYNO.NoteStation.Note", 2, "list", &BTreeMap::new())
            .await?;
        let username = client.username();
        Ok(resp
            .notes
            .iter()
            .map(|v| parse_note_value_with_user(v, username.as_deref()))
            .collect())
    }

    /// Fetches a full note record including `content` and `attachment` map.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if fetching fails.
    pub async fn get(&self, client: &SynoClient, object_id: &str) -> Result<Note, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        let raw: Value = client
            .call_entry("SYNO.NoteStation.Note", 2, "get", &p)
            .await?;
        Ok(parse_note_value_with_user(
            &raw,
            client.username().as_deref(),
        ))
    }

    /// Fetches a specific historical revision of a note (`SYNO.NoteStation.Note` v2 `get` with `ver`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if fetching fails.
    pub async fn get_version(
        &self,
        client: &SynoClient,
        object_id: &str,
        ver: &str,
    ) -> Result<Note, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("ver".into(), Value::String(ver.to_owned()));
        let raw: Value = client
            .call_entry("SYNO.NoteStation.Note", 2, "get", &p)
            .await?;
        Ok(parse_note_value_with_user(
            &raw,
            client.username().as_deref(),
        ))
    }

    /// Creates a new note (`SYNO.NoteStation.Note` v2 `create`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if creation fails.
    pub async fn create(&self, client: &SynoClient, note: &Note) -> Result<Value, ProtocolError> {
        let p = build_note_create_params(note);
        client
            .call_entry("SYNO.NoteStation.Note", 2, "create", &p)
            .await
    }

    /// Creates a note with multipart attachment payloads (`SYNO.NoteStation.Note` v2 `create`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if upload or creation fails.
    pub async fn create_with_files(
        &self,
        client: &SynoClient,
        note: &Note,
        files: Vec<(String, String, Vec<u8>)>,
    ) -> Result<Value, ProtocolError> {
        let mut p = build_note_create_params(note);
        if !files.is_empty()
            && let Some(meta) = build_attachment_upload_meta(note, false, &files, &[])
        {
            p.insert("attachment".into(), meta);
        }
        let fields = params_to_json_strings(&p);
        client
            .upload_multipart("SYNO.NoteStation.Note", 2, "create", &fields, files)
            .await
    }

    pub(crate) fn build_set_entry_params(
        note: &Note,
        check_conflict: bool,
        files: &[(String, String, Vec<u8>)],
        deleted_remote_ids: &[String],
    ) -> BTreeMap<String, Value> {
        let mut p = build_note_set_params(note, check_conflict);
        if let Some(meta) = build_attachment_upload_meta(note, true, files, deleted_remote_ids) {
            p.insert("attachment".into(), meta);
        }
        p
    }

    /// Updates an existing note, explicitly passing `ver` and `check_conflict`
    /// so optimistic `1064` conflict detection is never bypassed accidentally.
    ///
    /// # Errors
    /// Returns [`ProtocolError::Api`] with [`SynoErrorCode::NoteConflict`] (`1064`)
    /// when `check_conflict == true` and the server version has advanced.
    pub async fn set(
        &self,
        client: &SynoClient,
        note: &Note,
        check_conflict: bool,
    ) -> Result<Value, ProtocolError> {
        self.set_with_attachment_ops(client, note, check_conflict, Vec::new(), &[])
            .await
    }

    /// Updates an existing note with multipart attachment payloads (`SYNO.NoteStation.Note` v2 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if upload or update fails.
    pub async fn set_with_files(
        &self,
        client: &SynoClient,
        note: &Note,
        check_conflict: bool,
        files: Vec<(String, String, Vec<u8>)>,
    ) -> Result<Value, ProtocolError> {
        self.set_with_attachment_ops(client, note, check_conflict, files, &[])
            .await
    }

    /// Updates an existing note with incremental multipart uploads and remote attachment deletions.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if upload or update fails.
    pub async fn set_with_attachment_ops(
        &self,
        client: &SynoClient,
        note: &Note,
        check_conflict: bool,
        files: Vec<(String, String, Vec<u8>)>,
        deleted_remote_ids: &[String],
    ) -> Result<Value, ProtocolError> {
        let p = Self::build_set_entry_params(note, check_conflict, &files, deleted_remote_ids);
        if files.is_empty() {
            client
                .call_entry("SYNO.NoteStation.Note", 2, "set", &p)
                .await
        } else {
            let fields = params_to_json_strings(&p);
            client
                .upload_multipart("SYNO.NoteStation.Note", 2, "set", &fields, files)
                .await
        }
    }

    /// Copies a note (`SYNO.NoteStation.Note` v2 `copy`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if copying fails.
    pub async fn copy(
        &self,
        client: &SynoClient,
        note: &Note,
        title_postfix: Option<&str>,
    ) -> Result<Value, ProtocolError> {
        let mut p = build_note_create_params(note);
        let target_id = note
            .remote_object_id
            .as_ref()
            .unwrap_or(&note.object_id)
            .as_str()
            .to_owned();
        p.insert("object_id".into(), Value::String(target_id));
        if !note.ver.is_empty() {
            p.insert("ver".into(), Value::String(note.ver.clone()));
        }
        p.insert("recycle".into(), Value::Bool(note.recycle));
        if let Some(postfix) = title_postfix {
            p.insert("title_postfix".into(), Value::String(postfix.to_owned()));
        }
        client
            .call_entry("SYNO.NoteStation.Note", 2, "copy", &p)
            .await
    }

    /// Fetches extracted attachment text for search indexing (`SYNO.NoteStation.Note` v4 `get_attachment_text`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the RPC fails.
    pub async fn get_attachment_text(
        &self,
        client: &SynoClient,
        object_id: &str,
        file_id: &str,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("file_id".into(), Value::String(file_id.to_owned()));
        client
            .call_entry("SYNO.NoteStation.Note", 4, "get_attachment_text", &p)
            .await
    }

    /// Soft-deletes (`recycle = true`) or permanently deletes (`recycle = false`) a note.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on non-1003 API errors.
    pub async fn delete(
        &self,
        client: &SynoClient,
        object_id: &str,
        recycle: bool,
    ) -> Result<(), ProtocolError> {
        let p = note_delete_params(object_id, recycle);
        ok_ignoring(
            client
                .call_entry::<Value>("SYNO.NoteStation.Note", 2, "delete", &p)
                .await,
            &[SynoErrorCode::ItemMissing],
        )
    }

    /// Restores a note from Recycle Bin (`SYNO.NoteStation.Note` v2 `restore`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn restore(
        &self,
        client: &SynoClient,
        object_id: &str,
    ) -> Result<Value, ProtocolError> {
        let p = object_id_params(object_id);
        client
            .call_entry("SYNO.NoteStation.Note", 2, "restore", &p)
            .await
    }

    /// Downloads raw attachment or thumbnail (`file_id = "thumb"`) bytes.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn download(
        &self,
        client: &SynoClient,
        object_id: &str,
        file_id: &str,
    ) -> Result<Vec<u8>, ProtocolError> {
        self.download_with_token(client, object_id, file_id, None, None)
            .await
    }

    /// Creates a short-lived server decryption token (`SYNO.NoteStation.Note.Encrypt` v1 `create`)
    /// so encrypted attachments (`Saltv2__`) can be downloaded decrypted via `download_with_token`.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on transport or API failure (including bad passphrase errors).
    pub async fn create_encrypt_token(
        &self,
        client: &SynoClient,
        object_id: &str,
        password: &str,
        duration_secs: u32,
    ) -> Result<String, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("duration".into(), Value::from(duration_secs));
        if client.is_https() {
            p.insert("password".into(), Value::String(password.to_owned()));
        } else {
            if client.endpoint_info("SYNO.API.Encryption").is_none() {
                let _ = client.query_api_info("SYNO.API.Encryption").await;
            }
            let enc_path = client
                .endpoint_info("SYNO.API.Encryption")
                .map_or_else(|| "encryption.cgi".to_owned(), |i| i.path);
            let enc_info: SynoEncryptionInfo = client
                .call_raw_form(
                    &enc_path,
                    "SYNO.API.Encryption",
                    1,
                    "getinfo",
                    &BTreeMap::from([("format".into(), "module".into())]),
                )
                .await?;
            let client_epoch = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let time_bias_secs = enc_info.server_time.saturating_sub(client_epoch);
            let mut sensitive = BTreeMap::new();
            // `entry.cgi` expects JSON-encoded parameter values even inside the encrypted envelope.
            sensitive.insert(
                "password".into(),
                Value::String(password.to_owned()).to_string(),
            );
            let envelope = encrypt_transport_fields(&enc_info, &sensitive, time_bias_secs)?;
            p.insert(
                envelope.cipherkey,
                serde_json::json!({ "rsa": envelope.rsa, "aes": envelope.aes }),
            );
        }
        let resp: EncryptTokenResp = client
            .call_entry("SYNO.NoteStation.Note.Encrypt", 1, "create", &p)
            .await?;
        Ok(resp.token)
    }

    /// Downloads raw attachment or thumbnail bytes, optionally passing note `ver` and an
    /// encrypt `token` from [`Self::create_encrypt_token`] so DSM returns decrypted bytes.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn download_with_token(
        &self,
        client: &SynoClient,
        object_id: &str,
        file_id: &str,
        ver: Option<&str>,
        token: Option<&str>,
    ) -> Result<Vec<u8>, ProtocolError> {
        let mut p = BTreeMap::new();
        if ver.is_some() || token.is_some() {
            let quote = |s: &str| Value::String(s.to_owned()).to_string();
            p.insert("object_id".into(), quote(object_id));
            p.insert("file_id".into(), quote(file_id));
            p.insert("format".into(), quote("raw"));
            if let Some(v) = ver.filter(|v| !v.is_empty()) {
                p.insert("ver".into(), quote(v));
            }
            if let Some(t) = token.filter(|t| !t.is_empty()) {
                p.insert("token".into(), quote(t));
            }
        } else {
            p.insert("object_id".into(), file_id_str(object_id));
            p.insert("file_id".into(), file_id_str(file_id));
            p.insert("format".into(), "raw".into());
        }
        client
            .download_bytes("SYNO.NoteStation.Note", 1, "download", &p)
            .await
    }

    /// Lists historical versions for `object_id` (`SYNO.NoteStation.Note.Version` v2 `list`).
    ///
    /// Queries with `filter: { "listable": true }` first and falls back to an unfiltered
    /// query if that returns empty so commits saved by clients omitting `listable` remain recoverable.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn version_list(
        &self,
        client: &SynoClient,
        object_id: &str,
        limit: u32,
    ) -> Result<VersionListResp, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("limit".into(), Value::from(limit));
        p.insert("filter".into(), serde_json::json!({ "listable": true }));
        let resp: VersionListResp = client
            .call_entry("SYNO.NoteStation.Note.Version", 2, "list", &p)
            .await?;
        if !resp.versions.is_empty() {
            return Ok(resp);
        }
        p.remove("filter");
        let mut fallback: VersionListResp = client
            .call_entry("SYNO.NoteStation.Note.Version", 2, "list", &p)
            .await?;
        if fallback.versions.is_empty() {
            return Ok(fallback);
        }
        let non_hidden: Vec<_> = fallback
            .versions
            .iter()
            .filter(|v| !commit_msg_marked_non_listable(v.commit_msg.as_deref()))
            .cloned()
            .collect();
        if !non_hidden.is_empty() {
            fallback.total = non_hidden.len();
            fallback.versions = non_hidden;
        }
        Ok(fallback)
    }

    /// Restores a note to version `ver` (`SYNO.NoteStation.Note.Version` v2 `restore`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn version_restore(
        &self,
        client: &SynoClient,
        object_id: &str,
        ver: &str,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("ver".into(), Value::String(ver.to_owned()));
        client
            .call_entry("SYNO.NoteStation.Note.Version", 2, "restore", &p)
            .await
    }
}

fn file_id_str(s: &str) -> String {
    s.to_owned()
}

fn commit_msg_marked_non_listable(commit_msg: Option<&str>) -> bool {
    commit_msg
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.get("listable").and_then(Value::as_bool))
        == Some(false)
}
