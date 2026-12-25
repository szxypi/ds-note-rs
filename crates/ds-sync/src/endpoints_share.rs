//! Share ACL (`SYNO.NoteStation.Permission.*`) and Setting (`SYNO.NoteStation.Setting`) APIs.

use crate::api::{CompoundCall, CompoundCallResult, SynoClient};
use ds_types::{PermissionLevel, ProtocolError, ShareSettings};
use serde_json::Value;
use std::collections::BTreeMap;

/// `SYNO.NoteStation.Permission.*` & `SYNO.NoteStation.Shard.Link` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShareApi;

impl ShareApi {
    /// Generates or fetches a public share link (`SYNO.NoteStation.Shard.Link` v1 `get`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn public_link(
        &self,
        client: &SynoClient,
        object_id: &str,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("mode".into(), Value::String("public".into()));
        client
            .call_entry("SYNO.NoteStation.Shard.Link", 1, "get", &p)
            .await
    }

    /// Reads share permissions (`SYNO.NoteStation.Permission` v1 `get`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn get_permission(
        &self,
        client: &SynoClient,
        object_id: &str,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        client
            .call_entry("SYNO.NoteStation.Permission", 1, "get", &p)
            .await
    }

    /// Sets share permissions via `SYNO.NoteStation.Permission.{Public,User,Group}` batch.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn set_permission(
        &self,
        client: &SynoClient,
        object_id: &str,
        settings: &ShareSettings,
    ) -> Result<Vec<CompoundCallResult>, ProtocolError> {
        let mut calls = Vec::new();
        if settings.public_link.is_some() {
            let mut p = BTreeMap::new();
            p.insert("object_id".into(), Value::String(object_id.to_owned()));
            p.insert("perm".into(), Value::String(perm_str(settings.public_perm).into()));
            calls.push(CompoundCall {
                api: "SYNO.NoteStation.Permission.Public".into(),
                version: 1,
                method: "set".into(),
                params: p,
            });
        }
        for entry in &settings.entries {
            let mut p = BTreeMap::new();
            p.insert("object_id".into(), Value::String(object_id.to_owned()));
            p.insert("perm".into(), Value::String(perm_str(entry.perm).into()));
            if entry.is_group {
                p.insert("groupname".into(), Value::String(entry.name.clone()));
                calls.push(CompoundCall {
                    api: "SYNO.NoteStation.Permission.Group".into(),
                    version: 1,
                    method: "set".into(),
                    params: p,
                });
            } else {
                p.insert("username".into(), Value::String(entry.name.clone()));
                calls.push(CompoundCall {
                    api: "SYNO.NoteStation.Permission.User".into(),
                    version: 1,
                    method: "set".into(),
                    params: p,
                });
            }
        }
        if calls.is_empty() {
            return Ok(Vec::new());
        }
        client.call_compound(&calls, false, false).await
    }

    /// Sets public permission (`ro` / `rw`) on a note or notebook.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn set_public_perm(
        &self,
        client: &SynoClient,
        object_id: &str,
        perm: PermissionLevel,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("perm".into(), Value::String(perm_str(perm).into()));
        client
            .call_entry("SYNO.NoteStation.Permission.Public", 1, "set", &p)
            .await
    }

    /// Sets a DSM user's permission (`SYNO.NoteStation.Permission.User` v1 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn set_user_perm(
        &self,
        client: &SynoClient,
        object_id: &str,
        username: &str,
        perm: PermissionLevel,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("username".into(), Value::String(username.to_owned()));
        p.insert("perm".into(), Value::String(perm_str(perm).into()));
        client
            .call_entry("SYNO.NoteStation.Permission.User", 1, "set", &p)
            .await
    }

    /// Deletes a DSM user's share permission (`SYNO.NoteStation.Permission.User` v1 `delete`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn delete_user_perm(
        &self,
        client: &SynoClient,
        object_id: &str,
        username: Option<&str>,
    ) -> Result<Value, ProtocolError> {
        let p = delete_user_perm_params(object_id, username);
        client
            .call_entry("SYNO.NoteStation.Permission.User", 1, "delete", &p)
            .await
    }

    /// Sets a DSM group's permission (`SYNO.NoteStation.Permission.Group` v1 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn set_group_perm(
        &self,
        client: &SynoClient,
        object_id: &str,
        groupname: &str,
        perm: PermissionLevel,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("groupname".into(), Value::String(groupname.to_owned()));
        p.insert("perm".into(), Value::String(perm_str(perm).into()));
        client
            .call_entry("SYNO.NoteStation.Permission.Group", 1, "set", &p)
            .await
    }

    /// Deletes a DSM group's share permission (`SYNO.NoteStation.Permission.Group` v1 `delete`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn delete_group_perm(
        &self,
        client: &SynoClient,
        object_id: &str,
        groupname: &str,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        p.insert("groupname".into(), Value::String(groupname.to_owned()));
        client
            .call_entry("SYNO.NoteStation.Permission.Group", 1, "delete", &p)
            .await
    }
}

/// `SYNO.NoteStation.Setting` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct SettingApi;

impl SettingApi {
    /// Updates Note Station presentation/user settings (`SYNO.NoteStation.Setting` v2 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn set_presentation(
        &self,
        client: &SynoClient,
        params: &BTreeMap<String, Value>,
    ) -> Result<Value, ProtocolError> {
        client
            .call_entry("SYNO.NoteStation.Setting", 2, "set", params)
            .await
    }
}

pub(crate) fn delete_user_perm_params(
    object_id: &str,
    username: Option<&str>,
) -> BTreeMap<String, Value> {
    let mut p = crate::endpoints::object_id_params(object_id);
    if let Some(u) = username {
        p.insert("username".into(), Value::String(u.to_owned()));
    }
    p
}

const fn perm_str(perm: PermissionLevel) -> &'static str {
    match perm {
        PermissionLevel::Ro => "ro",
        PermissionLevel::Rw => "rw",
    }
}
