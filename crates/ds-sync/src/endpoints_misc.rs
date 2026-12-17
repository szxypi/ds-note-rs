//! Typed wrappers for `SYNO.NoteStation.*` Tag, Shortcut, Smart, Todo, and Share APIs.

use crate::api::SynoClient;
use crate::endpoints_models::{ShortcutListResp, SmartListResp, TagListResp, TodoListResp};
use ds_types::{ProtocolError, SynoErrorCode, Todo, TodoPriority};
use serde_json::Value;
use std::collections::BTreeMap;

pub use crate::endpoints_share::{SettingApi, ShareApi};

/// `SYNO.NoteStation.Tag` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct TagApi;

impl TagApi {
    /// Lists all tags (`SYNO.NoteStation.Tag` v1 `list`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn list(&self, client: &SynoClient) -> Result<TagListResp, ProtocolError> {
        client
            .call_entry("SYNO.NoteStation.Tag", 1, "list", &BTreeMap::new())
            .await
    }

    /// Lists smart/shared tags (`SYNO.NoteStation.Tag` v2 `list`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn list_smart(
        &self,
        client: &SynoClient,
        not_owner: Option<&str>,
    ) -> Result<TagListResp, ProtocolError> {
        let mut p = BTreeMap::new();
        if let Some(owner) = not_owner {
            p.insert("filter".into(), serde_json::json!({ "not_owner": owner }));
        }
        p.insert("smart_id".into(), Value::String("*".into()));
        p.insert("perm_from".into(), Value::String("smart".into()));
        client.call_entry("SYNO.NoteStation.Tag", 2, "list", &p).await
    }

    /// Renames a tag (`SYNO.NoteStation.Tag` v1 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn set(
        &self,
        client: &SynoClient,
        tag_id: &str,
        title: &str,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("tag_id".into(), Value::String(tag_id.to_owned()));
        p.insert("title".into(), Value::String(title.to_owned()));
        client
            .call_entry("SYNO.NoteStation.Tag", 1, "set", &p)
            .await
    }

    /// Deletes a tag (`SYNO.NoteStation.Tag` v1 `delete`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn delete(&self, client: &SynoClient, tag_id: &str) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("tag_id".into(), Value::String(tag_id.to_owned()));
        client
            .call_entry("SYNO.NoteStation.Tag", 1, "delete", &p)
            .await
    }
}

/// `SYNO.NoteStation.Shortcut` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShortcutApi;

impl ShortcutApi {
    /// Lists pinned shortcuts (`SYNO.NoteStation.Shortcut` v1 `list`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn list(&self, client: &SynoClient) -> Result<ShortcutListResp, ProtocolError> {
        client
            .call_entry("SYNO.NoteStation.Shortcut", 1, "list", &BTreeMap::new())
            .await
    }

    /// Adds or updates a pinned shortcut (`SYNO.NoteStation.Shortcut` v1 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on non-1003 API error.
    pub async fn set(
        &self,
        client: &SynoClient,
        id: &str,
        category: &str,
        title: Option<&str>,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("id".into(), Value::String(id.to_owned()));
        p.insert("category".into(), Value::String(category.to_owned()));
        if let Some(t) = title {
            p.insert("title".into(), Value::String(t.to_owned()));
        }
        match client
            .call_entry("SYNO.NoteStation.Shortcut", 1, "set", &p)
            .await
        {
            Ok(v) => Ok(v),
            Err(ProtocolError::Api {
                code: SynoErrorCode::ItemMissing,
                ..
            }) => Ok(Value::Null),
            Err(e) => Err(e),
        }
    }

    /// Removes a pinned shortcut (`SYNO.NoteStation.Shortcut` v1 `delete`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on non-1003 API error.
    pub async fn delete(
        &self,
        client: &SynoClient,
        id: &str,
        category: &str,
    ) -> Result<(), ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("id".into(), Value::String(id.to_owned()));
        if !category.is_empty() {
            p.insert("category".into(), Value::String(category.to_owned()));
        }
        match client
            .call_entry::<Value>("SYNO.NoteStation.Shortcut", 1, "delete", &p)
            .await
        {
            Ok(_) => Ok(()),
            Err(ProtocolError::Api {
                code: SynoErrorCode::ItemMissing,
                ..
            }) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// `SYNO.NoteStation.Smart` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct SmartApi;

impl SmartApi {
    /// Lists smart notebooks (`SYNO.NoteStation.Smart` v1 `list`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn list(&self, client: &SynoClient) -> Result<SmartListResp, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("field".into(), serde_json::json!({ "query": true }));
        client
            .call_entry("SYNO.NoteStation.Smart", 1, "list", &p)
            .await
    }

    /// Creates a smart notebook (`SYNO.NoteStation.Smart` v1 `create`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn create(
        &self,
        client: &SynoClient,
        title: &str,
        query: &Value,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("title".into(), Value::String(title.to_owned()));
        p.insert("query".into(), query.clone());
        client
            .call_entry("SYNO.NoteStation.Smart", 1, "create", &p)
            .await
    }

    /// Updates a smart notebook (`SYNO.NoteStation.Smart` v1 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn set(
        &self,
        client: &SynoClient,
        object_id: &str,
        title: Option<&str>,
        query: Option<&Value>,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        if let Some(t) = title {
            p.insert("title".into(), Value::String(t.to_owned()));
        }
        if let Some(q) = query {
            p.insert("query".into(), q.clone());
        }
        client
            .call_entry("SYNO.NoteStation.Smart", 1, "set", &p)
            .await
    }

    /// Deletes a smart notebook (`SYNO.NoteStation.Smart` v1 `delete`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on non-1003/114 API error.
    pub async fn delete(&self, client: &SynoClient, object_id: &str) -> Result<(), ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("object_id".into(), Value::String(object_id.to_owned()));
        match client
            .call_entry::<Value>("SYNO.NoteStation.Smart", 1, "delete", &p)
            .await
        {
            Ok(_) => Ok(()),
            Err(ProtocolError::Api {
                code: SynoErrorCode::ItemMissing | SynoErrorCode::NotFound,
                ..
            }) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// `SYNO.NoteStation.Todo` APIs.
#[derive(Debug, Default, Clone, Copy)]
pub struct TodoApi;

impl TodoApi {
    /// Lists to-do tasks including subtasks (`SYNO.NoteStation.Todo` v2 `list`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn list(&self, client: &SynoClient) -> Result<TodoListResp, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("field".into(), serde_json::json!({ "items": true }));
        client
            .call_entry("SYNO.NoteStation.Todo", 2, "list", &p)
            .await
    }

    /// Creates a to-do task (`SYNO.NoteStation.Todo` v2 `create`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn create(
        &self,
        client: &SynoClient,
        title: &str,
        due_date: Option<i64>,
        priority: u8,
        note_id: Option<&str>,
    ) -> Result<Value, ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert("title".into(), Value::String(title.to_owned()));
        let prio_wire = match priority {
            1 => 100_i64,
            2 => 200,
            3 => 300,
            _ => -1,
        };
        let due_wire = due_date.filter(|&d| d > 0).unwrap_or(-1);
        p.insert("priority".into(), Value::from(prio_wire));
        p.insert("due_date".into(), Value::from(due_wire));
        p.insert("reminder_offset".into(), Value::from(-1_i64));
        if let Some(nid) = note_id.filter(|s| !s.is_empty()) {
            p.insert("note_id".into(), Value::String(nid.to_owned()));
        }
        client
            .call_entry("SYNO.NoteStation.Todo", 2, "create", &p)
            .await
    }

    /// Creates a full [`Todo`] via `SYNO.NoteStation.Todo` v2 `create`.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn create_todo(&self, client: &SynoClient, todo: &Todo) -> Result<Value, ProtocolError> {
        let p = todo_create_params(todo);
        client
            .call_entry("SYNO.NoteStation.Todo", 2, "create", &p)
            .await
    }

    /// Updates a to-do task (`SYNO.NoteStation.Todo` v2 `set`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on failure.
    pub async fn set(&self, client: &SynoClient, todo: &Todo) -> Result<Value, ProtocolError> {
        let p = todo_set_params(todo);
        client
            .call_entry("SYNO.NoteStation.Todo", 2, "set", &p)
            .await
    }

    /// Deletes a to-do task (`SYNO.NoteStation.Todo` v1 `delete`).
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on non-1003/114 API error.
    pub async fn delete(&self, client: &SynoClient, object_id: &str) -> Result<(), ProtocolError> {
        let mut p = BTreeMap::new();
        p.insert(
            "object_id".into(),
            Value::Array(vec![Value::String(object_id.to_owned())]),
        );
        match client
            .call_entry::<Value>("SYNO.NoteStation.Todo", 1, "delete", &p)
            .await
        {
            Ok(_) => Ok(()),
            Err(ProtocolError::Api {
                code: SynoErrorCode::ItemMissing | SynoErrorCode::NotFound,
                ..
            }) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn todo_priority_to_wire(p: TodoPriority) -> i64 {
    match p {
        TodoPriority::None => -1,
        TodoPriority::Low => 100,
        TodoPriority::Medium => 200,
        TodoPriority::High => 300,
    }
}

fn todo_create_params(todo: &Todo) -> BTreeMap<String, Value> {
    let mut p = BTreeMap::new();
    let due_wire = todo.due_date.filter(|&d| d > 0).unwrap_or(-1);
    let rem_wire = if due_wire > 0 {
        todo.reminder_offset.filter(|&r| r >= 0).unwrap_or(-1)
    } else {
        -1
    };
    p.insert("title".into(), Value::String(todo.title.clone()));
    p.insert("done".into(), Value::Bool(todo.done));
    p.insert("due_date".into(), Value::from(due_wire));
    p.insert("priority".into(), Value::from(todo_priority_to_wire(todo.priority)));
    p.insert("reminder_offset".into(), Value::from(rem_wire));
    p.insert("star".into(), Value::Bool(todo.star));
    if !todo.comment.is_empty() {
        p.insert("comment".into(), Value::String(todo.comment.clone()));
    }
    if let Some(nid) = todo.note_id.as_ref().filter(|n| !n.as_str().is_empty()) {
        p.insert("note_id".into(), Value::String(nid.as_str().to_owned()));
    }
    if let Some(pid) = todo.parent_id.as_ref().filter(|s| !s.is_empty()) {
        p.insert("parent_id".into(), Value::String(pid.clone()));
    }
    p
}

fn todo_set_params(todo: &Todo) -> BTreeMap<String, Value> {
    let target_id = todo
        .remote_object_id
        .as_ref()
        .unwrap_or(&todo.object_id)
        .as_str()
        .to_owned();
    let due_wire = todo.due_date.filter(|&d| d > 0).unwrap_or(-1);
    let rem_wire = if due_wire > 0 {
        todo.reminder_offset.filter(|&r| r >= 0).unwrap_or(-1)
    } else {
        -1
    };
    let mut p = BTreeMap::new();
    p.insert("object_id".into(), Value::Array(vec![Value::String(target_id)]));
    p.insert("title".into(), Value::String(todo.title.clone()));
    p.insert("done".into(), Value::Bool(todo.done));
    p.insert("due_date".into(), Value::from(due_wire));
    p.insert("priority".into(), Value::from(todo_priority_to_wire(todo.priority)));
    p.insert("reminder_offset".into(), Value::from(rem_wire));
    p.insert("star".into(), Value::Bool(todo.star));
    p.insert("comment".into(), Value::String(todo.comment.clone()));
    if let Some(nid) = todo.note_id.as_ref().filter(|n| !n.as_str().is_empty()) {
        p.insert("note_id".into(), Value::String(nid.as_str().to_owned()));
    }
    p
}

#[cfg(test)]
mod tests {
    use super::{todo_create_params, todo_set_params};
    use ds_types::{ObjectId, Subtask, Todo, TodoPriority};
    use serde_json::Value;

    #[test]
    fn todo_set_params_matches_synology_wire_format() {
        let todo = Todo {
            object_id: ObjectId::from("1036_ABC"),
            remote_object_id: Some(ObjectId::from("1036_ABC")),
            title: "Task".into(),
            done: true,
            due_date: Some(-1),
            priority: TodoPriority::None,
            reminder_offset: Some(-1),
            note_id: None,
            new_add: false,
            star: false,
            parent_id: Some(String::new()),
            comment: String::new(),
            subtasks: vec![Subtask {
                id: "s1".into(),
                title: "Sub".into(),
                done: false,
            }],
        };
        let p = todo_set_params(&todo);
        assert_eq!(p.get("object_id"), Some(&Value::Array(vec![Value::String("1036_ABC".into())])));
        assert_eq!(p.get("due_date"), Some(&Value::from(-1)));
        assert_eq!(p.get("reminder_offset"), Some(&Value::from(-1)));
        assert_eq!(p.get("priority"), Some(&Value::from(-1)));
        assert!(!p.contains_key("parent_id"));
        assert!(!p.contains_key("items"));

        let mut p_high = todo.clone();
        p_high.priority = TodoPriority::High;
        p_high.due_date = Some(1_765_000_000);
        p_high.reminder_offset = Some(300);
        p_high.parent_id = Some("1036_PARENT".into());
        let pc = todo_create_params(&p_high);
        assert_eq!(pc.get("priority"), Some(&Value::from(300)));
        assert_eq!(pc.get("due_date"), Some(&Value::from(1_765_000_000)));
        assert_eq!(pc.get("reminder_offset"), Some(&Value::from(300)));
        assert_eq!(pc.get("parent_id"), Some(&Value::String("1036_PARENT".into())));
        assert!(!pc.contains_key("object_id"));
    }
}
