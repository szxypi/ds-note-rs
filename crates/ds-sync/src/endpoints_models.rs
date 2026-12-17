//! Synology Note Station JSON DTOs and domain-model parsers used by [`crate::endpoints`].

use ds_core::html_plain::extract_note_brief;
use ds_types::{
    Attachment, Note, NoteVersion, Notebook, ObjectId, OwnerInfo, PermissionLevel, Shortcut,
    SmartNotebook, Subtask, Tag, TagId, Todo, TodoPriority,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Server list snapshot returned by `SYNO.NoteStation.Notebook` `list`.
#[derive(Debug, Clone, Deserialize)]
pub struct NotebookListResp {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub notebooks: Vec<Value>,
}

/// Server list snapshot returned by `SYNO.NoteStation.Note` `list`.
#[derive(Debug, Clone, Deserialize)]
pub struct NoteListResp {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub notes: Vec<Value>,
}

/// Server list snapshot returned by `SYNO.NoteStation.Tag` `list`.
#[derive(Debug, Clone, Deserialize)]
pub struct TagListResp {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub tags: Vec<Value>,
}

/// Server list snapshot returned by `SYNO.NoteStation.Shortcut` `list`.
#[derive(Debug, Clone, Deserialize)]
pub struct ShortcutListResp {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub shortcuts: Vec<Value>,
}

/// Server list snapshot returned by `SYNO.NoteStation.Smart` `list`.
#[derive(Debug, Clone, Deserialize)]
pub struct SmartListResp {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub smarts: Vec<Value>,
}

/// Server list snapshot returned by `SYNO.NoteStation.Todo` `list`.
#[derive(Debug, Clone, Deserialize)]
pub struct TodoListResp {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub todos: Vec<Value>,
}

/// Server response for `SYNO.NoteStation.Note.Version` `list`.
#[derive(Debug, Clone, Deserialize)]
pub struct VersionListResp {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub versions: Vec<NoteVersion>,
}

/// Parses a Synology JSON permission string (`"ro"` / `"rw"`), defaulting omitted own-item perms to `Rw`.
#[must_use]
pub fn parse_perm(raw: Option<&str>) -> PermissionLevel {
    match raw.map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("ro") => PermissionLevel::Ro,
        _ => PermissionLevel::Rw,
    }
}

/// Parses an [`OwnerInfo`] from a DSM JSON object.
#[must_use]
pub fn parse_owner(val: &Value) -> OwnerInfo {
    OwnerInfo {
        uid: val.get("uid").and_then(Value::as_i64).unwrap_or(0),
        display_name: val
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
}

/// Parses a [`Notebook`] from `SYNO.NoteStation.Notebook` JSON.
#[must_use]
pub fn parse_notebook_value(v: &Value) -> Notebook {
    let id = ObjectId::from(str_field(v, "object_id"));
    Notebook {
        object_id: id.clone(),
        remote_object_id: Some(id),
        title: str_field(v, "title"),
        owner: v.get("owner").map_or_else(OwnerInfo::default, parse_owner),
        acl: v.get("acl").map(Value::to_string),
        ver: ver_field(v, "ver"),
        mtime: v.get("mtime").and_then(Value::as_i64).unwrap_or(0),
        ctime: v.get("ctime").and_then(Value::as_i64).unwrap_or(0),
        preset: v.get("preset").and_then(Value::as_bool).unwrap_or(false),
        stack: v.get("stack").and_then(Value::as_str).map(ToOwned::to_owned),
        archive: v.get("archive").and_then(Value::as_bool).unwrap_or(false),
        perm: parse_perm(v.get("perm").and_then(Value::as_str)),
        items: v.get("items").and_then(Value::as_u64).unwrap_or(0) as usize,
    }
}

/// Parses a [`Note`] from `SYNO.NoteStation.Note` (`get` or `list`) JSON.
#[must_use]
pub fn parse_note_value(v: &Value) -> Note {
    parse_note_value_with_user(v, None)
}

/// Parses a [`Note`] from `SYNO.NoteStation.Note` JSON, using `current_username`
/// to accurately resolve `individual_joined` from `acl`.
#[must_use]
pub fn parse_note_value_with_user(v: &Value, current_username: Option<&str>) -> Note {
    let id = ObjectId::from(str_field(v, "object_id"));
    let encrypt = v.get("encrypt").and_then(Value::as_bool).unwrap_or(false);
    let content = str_field(v, "content");
    let raw_brief = str_field(v, "brief");
    let brief = if encrypt {
        String::new()
    } else if !raw_brief.is_empty() {
        raw_brief
    } else {
        extract_note_brief(&content, false)
    };

    let tags = v
        .get("tag")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut attachments = BTreeMap::new();
    if let Some(att_obj) = v.get("attachment").and_then(Value::as_object) {
        for (k, av) in att_obj {
            attachments.insert(
                k.clone(),
                Attachment {
                    file_id: ObjectId::from(k.as_str()),
                    remote_file_id: Some(ObjectId::from(k.as_str())),
                    parent_id: id.clone(),
                    md5: str_field(av, "md5"),
                    path: String::new(),
                    filename: str_field(av, "name"),
                    size: av.get("size").and_then(Value::as_u64).unwrap_or(0),
                    width: av.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
                    height: av.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
                    mime_type: str_field(av, "type"),
                    ctime: av.get("ctime").and_then(Value::as_i64).unwrap_or(0),
                    ref_id: av.get("ref").and_then(Value::as_str).map(ToOwned::to_owned),
                    pdf_ref: av
                        .get("pdf_ref")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    url: None,
                    progress: 0,
                    encrypt,
                    extra: av.get("extra").and_then(value_to_opt_string),
                },
            );
        }
    }

    let acl_val = v.get("acl");
    let individual_shared = v
        .get("individual_shared")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| is_individual_shared_acl(acl_val));
    let individual_joined = v
        .get("individual_joined")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| is_individual_joined_acl(acl_val, current_username));

    Note {
        object_id: id.clone(),
        remote_object_id: Some(id),
        parent_id: ObjectId::from(str_field(v, "parent_id")),
        title: str_field(v, "title"),
        brief,
        content,
        thumb: v.get("thumb").and_then(value_to_opt_string),
        thumb_path: None,
        thumb_url: None,
        source_url: v
            .get("source_url")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        latitude: v.get("latitude").and_then(Value::as_f64),
        longitude: v.get("longitude").and_then(Value::as_f64),
        location: v
            .get("location")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        owner: v.get("owner").map_or_else(OwnerInfo::default, parse_owner),
        commit_msg: v.get("commit_msg").and_then(value_to_opt_string),
        acl: acl_val.map(Value::to_string),
        perm: parse_perm(v.get("perm").and_then(Value::as_str)),
        ver: ver_field(v, "ver"),
        mtime: v.get("mtime").and_then(Value::as_i64).unwrap_or(0),
        ctime: v.get("ctime").and_then(Value::as_i64).unwrap_or(0),
        recycle: v.get("recycle").and_then(Value::as_bool).unwrap_or(false),
        encrypt,
        token: v.get("token").and_then(Value::as_str).map(ToOwned::to_owned),
        individual_joined,
        individual_shared,
        archive: v.get("archive").and_then(Value::as_bool).unwrap_or(false),
        empty: v.get("empty").and_then(Value::as_bool).unwrap_or(false),
        tags,
        attachments,
    }
}

/// Checks whether `acl` defines any non-inherited individual/public share entry
/// (mirroring `SYNO.SDS.NoteStation.Utils.isIndividualSharedAcl`).
#[must_use]
pub fn is_individual_shared_acl(acl: Option<&Value>) -> bool {
    let Some(obj) = acl.and_then(Value::as_object) else {
        return false;
    };
    if obj.get("enabled").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    if let Some(pub_obj) = obj.get("public").and_then(Value::as_object)
        && pub_obj.get("perm").and_then(Value::as_str).is_some()
        && pub_obj.get("inherit").and_then(Value::as_bool) == Some(false)
    {
        return true;
    }
    for key in ["dsm_user", "dsm_group"] {
        if let Some(map) = obj.get(key).and_then(Value::as_object)
            && map.values().any(|entry| {
                entry.get("perm").and_then(Value::as_str).is_some()
                    && entry.get("inherit").and_then(Value::as_bool) == Some(false)
            })
        {
            return true;
        }
    }
    false
}

/// Checks whether `acl` grants a non-inherited individual or group share to the user
/// (mirroring `SYNO.SDS.NoteStation.Utils.isIndividualJoined`).
#[must_use]
pub fn is_individual_joined_acl(acl: Option<&Value>, current_username: Option<&str>) -> bool {
    let Some(obj) = acl.and_then(Value::as_object) else {
        return false;
    };
    if obj.get("enabled").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    if let Some(user_map) = obj.get("dsm_user").and_then(Value::as_object) {
        if let Some(uname) = current_username {
            if let Some(entry) = user_map.get(uname)
                && entry.get("inherit").and_then(Value::as_bool) == Some(false)
            {
                return true;
            }
        } else if user_map
            .values()
            .any(|entry| entry.get("inherit").and_then(Value::as_bool) == Some(false))
        {
            return true;
        }
    }
    if let Some(group_map) = obj.get("dsm_group").and_then(Value::as_object)
        && group_map
            .values()
            .any(|entry| entry.get("inherit").and_then(Value::as_bool) == Some(false))
    {
        return true;
    }
    false
}

/// Parses a [`Tag`] from `SYNO.NoteStation.Tag` JSON.
#[must_use]
pub fn parse_tag_value(v: &Value) -> Tag {
    Tag {
        tag_id: TagId(str_field(v, "tag_id")),
        category: str_field(v, "category"),
        title: str_field(v, "title"),
        item_count: v.get("items").and_then(Value::as_u64).unwrap_or(0) as usize,
    }
}

/// Parses a [`Shortcut`] from `SYNO.NoteStation.Shortcut` JSON.
#[must_use]
pub fn parse_shortcut_value(v: &Value) -> Shortcut {
    let owner_obj = v.get("owner");
    Shortcut {
        ref_object_id: str_field(v, "id"),
        owner: owner_obj
            .and_then(|o| o.get("uid").or(Some(o)))
            .and_then(Value::as_i64)
            .unwrap_or(0),
        owner_name: owner_obj
            .and_then(|o| o.get("display_name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        category: str_field(v, "category"),
        title: str_field(v, "title"),
    }
}

/// Parses a [`SmartNotebook`] from `SYNO.NoteStation.Smart` JSON.
#[must_use]
pub fn parse_smart_value(v: &Value) -> SmartNotebook {
    let id = ObjectId::from(str_field(v, "object_id"));
    SmartNotebook {
        object_id: id.clone(),
        remote_object_id: Some(id),
        title: str_field(v, "title"),
        owner: v.get("owner").map_or_else(OwnerInfo::default, parse_owner),
        acl: v.get("acl").map(Value::to_string),
        mtime: v.get("mtime").and_then(Value::as_i64).unwrap_or(0),
        ctime: v.get("ctime").and_then(Value::as_i64).unwrap_or(0),
        link_id: v
            .get("link_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        query: v.get("query").map_or_else(String::new, Value::to_string),
        category: str_field(v, "category"),
        perm: parse_perm(v.get("perm").and_then(Value::as_str)),
    }
}

/// Parses a [`Todo`] from `SYNO.NoteStation.Todo` JSON.
#[must_use]
pub fn parse_todo_value(v: &Value) -> Todo {
    let id = ObjectId::from(str_field(v, "object_id"));
    let subtasks = v
        .get("items")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|s| Subtask {
                    id: str_field(s, "id"),
                    title: str_field(s, "title"),
                    done: s.get("done").and_then(Value::as_bool).unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();

    Todo {
        object_id: id.clone(),
        remote_object_id: Some(id),
        title: str_field(v, "title"),
        done: v.get("done").and_then(Value::as_bool).unwrap_or(false),
        due_date: v.get("due_date").and_then(Value::as_i64).filter(|&d| d > 0),
        priority: match v.get("priority").and_then(Value::as_i64) {
            Some(1 | 100) => TodoPriority::Low,
            Some(2 | 200) => TodoPriority::Medium,
            Some(3 | 300) => TodoPriority::High,
            _ => TodoPriority::None,
        },
        reminder_offset: v.get("reminder_offset").and_then(Value::as_i64).filter(|&r| r >= 0),
        note_id: v
            .get("note_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ObjectId::from),
        new_add: v.get("new_add").and_then(Value::as_bool).unwrap_or(false),
        star: v.get("star").and_then(Value::as_bool).unwrap_or(false),
        parent_id: v
            .get("parent_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        comment: str_field(v, "comment"),
        subtasks,
    }
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn ver_field(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn value_to_opt_string(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        other if !other.is_null() => Some(other.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_perm, parse_todo_value};
    use ds_types::{PermissionLevel, TodoPriority};
    use serde_json::json;

    #[test]
    fn parse_perm_defaults_omitted_to_rw() {
        assert_eq!(parse_perm(None), PermissionLevel::Rw);
        assert_eq!(parse_perm(Some("rw")), PermissionLevel::Rw);
        assert_eq!(parse_perm(Some("ro")), PermissionLevel::Ro);
        assert_eq!(parse_perm(Some(" RO ")), PermissionLevel::Ro);
    }

    #[test]
    fn parse_todo_normalizes_sentinels_and_wire_priority() {
        let v = json!({
            "object_id": "1036_T1",
            "title": "Test",
            "due_date": -1,
            "reminder_offset": -1,
            "priority": 200,
            "parent_id": "",
            "done": false
        });
        let td = parse_todo_value(&v);
        assert_eq!(td.due_date, None);
        assert_eq!(td.reminder_offset, None);
        assert_eq!(td.priority, TodoPriority::Medium);
        assert_eq!(td.parent_id, None);
    }
}
