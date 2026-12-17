//! Share ACL response parser and remote DSM user/group ACL sync actions.

use crate::views::shell::DsNoteShell;
use ds_sync::endpoints::ShareApi;
use ds_types::id::ObjectId;
use ds_types::models::{PermissionLevel, SharePermissionEntry};
use gpui::{Context, WeakEntity};
use serde_json::Value;

/// Parses `SYNO.NoteStation.Permission` `get` response into `(public_perm, entries)`.
pub fn parse_permission_value(val: &Value) -> (Option<PermissionLevel>, Vec<SharePermissionEntry>) {
    let root = val.get("acl").unwrap_or(val);
    let public_perm = root
        .get("public")
        .and_then(|p| p.get("perm").or(Some(p)))
        .and_then(Value::as_str)
        .map(str_to_perm);

    let mut entries = Vec::new();
    collect_acl_entries(root.get("dsm_user"), false, &mut entries);
    collect_acl_entries(root.get("dsm_group"), true, &mut entries);
    (public_perm, entries)
}

fn collect_acl_entries(
    section: Option<&Value>,
    is_group: bool,
    out: &mut Vec<SharePermissionEntry>,
) {
    let Some(val) = section else {
        return;
    };
    match val {
        Value::Object(map) => {
            for (name, entry) in map {
                let perm_str = entry
                    .get("perm")
                    .and_then(Value::as_str)
                    .or_else(|| entry.as_str());
                let Some(perm_raw) = perm_str else {
                    continue;
                };
                out.push(SharePermissionEntry {
                    target_id: name.clone(),
                    name: name.clone(),
                    is_group,
                    perm: str_to_perm(perm_raw),
                });
            }
        }
        Value::Array(arr) => {
            for item in arr {
                let name = item
                    .get("username")
                    .or_else(|| item.get("groupname"))
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let perm_raw = item.get("perm").and_then(Value::as_str).unwrap_or("ro");
                if !name.is_empty() {
                    out.push(SharePermissionEntry {
                        target_id: name.to_owned(),
                        name: name.to_owned(),
                        is_group,
                        perm: str_to_perm(perm_raw),
                    });
                }
            }
        }
        _ => {}
    }
}

fn str_to_perm(raw: &str) -> PermissionLevel {
    if raw.eq_ignore_ascii_case("rw") {
        PermissionLevel::Rw
    } else {
        PermissionLevel::Ro
    }
}

impl DsNoteShell {
    /// Adds or updates a DSM user/group share ACL locally and pushes to NAS if connected.
    pub fn add_share_acl(
        &mut self,
        note_id: ObjectId,
        name: String,
        is_group: bool,
        perm: PermissionLevel,
        cx: &mut Context<Self>,
    ) {
        let trimmed = name.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let mut share = self
            .state
            .share_cache
            .get(&note_id)
            .cloned()
            .unwrap_or_default();
        share
            .entries
            .retain(|e| !(e.target_id == trimmed && e.is_group == is_group));
        share.entries.push(SharePermissionEntry {
            target_id: trimmed.clone(),
            name: trimmed.clone(),
            is_group,
            perm,
        });
        crate::state_nav::insert_bounded_aux(&mut self.state.share_cache, note_id.clone(), share);
        cx.notify();

        let Some(client) = self.ensure_sync_client() else {
            return;
        };
        let remote_id = self
            .state
            .note_store
            .get_note(&note_id)
            .ok()
            .and_then(|n| n.remote_object_id)
            .unwrap_or(note_id);
        let rt = self.state.tokio_rt.clone();
        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                if is_group {
                    ShareApi
                        .set_group_perm(&client, remote_id.as_str(), &trimmed, perm)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                } else {
                    ShareApi
                        .set_user_perm(&client, remote_id.as_str(), &trimmed, perm)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |shell, cx| {
                if let Err(err) = res {
                    let msg = crate::error_ui::localize_error_with_context(
                        "Share update failed",
                        "更新共享权限失败",
                        &err,
                        shell.state.locale,
                    );
                    shell.show_toast_with_detail(msg, true, Some(err), cx);
                }
            });
        })
        .detach();
    }

    /// Removes a DSM user/group share ACL locally and deletes on NAS if connected.
    pub fn remove_share_acl(
        &mut self,
        note_id: ObjectId,
        name: String,
        is_group: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.state.share_cache.get_mut(&note_id) {
            entry
                .entries
                .retain(|e| !(e.target_id == name && e.is_group == is_group));
        }
        cx.notify();

        let Some(client) = self.ensure_sync_client() else {
            return;
        };
        let remote_id = self
            .state
            .note_store
            .get_note(&note_id)
            .ok()
            .and_then(|n| n.remote_object_id)
            .unwrap_or(note_id);
        let rt = self.state.tokio_rt.clone();
        let bg = cx.background_executor().spawn(async move {
            rt.block_on(async move {
                if is_group {
                    ShareApi
                        .delete_group_perm(&client, remote_id.as_str(), &name)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                } else {
                    ShareApi
                        .delete_user_perm(&client, remote_id.as_str(), Some(&name))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let res = bg.await;
            let _ = this.update(cx, |shell, cx| {
                if let Err(err) = res {
                    let msg = crate::error_ui::localize_error_with_context(
                        "Remove share failed",
                        "移除共享权限失败",
                        &err,
                        shell.state.locale,
                    );
                    shell.show_toast_with_detail(msg, true, Some(err), cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::parse_permission_value;
    use ds_types::models::PermissionLevel;

    #[test]
    fn parses_dsm_user_and_group_acls() {
        let val = serde_json::json!({
            "public": { "perm": "rw" },
            "dsm_user": {
                "alice": { "perm": "rw", "inherit": false },
                "bob": { "perm": "ro", "inherit": true }
            },
            "dsm_group": {
                "administrators": { "perm": "rw" }
            }
        });
        let (pub_perm, entries) = parse_permission_value(&val);
        assert_eq!(pub_perm, Some(PermissionLevel::Rw));
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().any(|e| e.name == "alice" && !e.is_group && e.perm == PermissionLevel::Rw));
        assert!(entries.iter().any(|e| e.name == "bob" && !e.is_group && e.perm == PermissionLevel::Ro));
        assert!(entries.iter().any(|e| e.name == "administrators" && e.is_group && e.perm == PermissionLevel::Rw));
    }
}
