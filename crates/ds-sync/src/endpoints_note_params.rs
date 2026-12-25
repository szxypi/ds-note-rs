//! Parameter builders for `SYNO.NoteStation.Note` create/set/copy/multipart endpoints.

use ds_types::Note;
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) fn build_note_create_params(note: &Note) -> BTreeMap<String, Value> {
    let mut p = BTreeMap::new();
    p.insert("title".into(), Value::String(note.title.clone()));
    p.insert(
        "parent_id".into(),
        Value::String(note.parent_id.as_str().to_owned()),
    );
    p.insert("content".into(), Value::String(note.content.clone()));
    p.insert("brief".into(), Value::String(note.brief.clone()));
    p.insert("encrypt".into(), Value::Bool(note.encrypt));
    p.insert(
        "tag".into(),
        Value::Array(note.tags.iter().map(|t| Value::String(t.clone())).collect()),
    );
    p.insert("mtime".into(), Value::from(note.mtime));
    p.insert("ctime".into(), Value::from(note.ctime));
    p.insert("commit_msg".into(), build_create_commit_msg(note));
    insert_optional_note_meta(&mut p, note);
    p
}

pub(crate) fn build_note_set_params(note: &Note, check_conflict: bool) -> BTreeMap<String, Value> {
    let target_id = note
        .remote_object_id
        .as_ref()
        .unwrap_or(&note.object_id)
        .as_str()
        .to_owned();
    let mut p = BTreeMap::new();
    p.insert("object_id".into(), Value::String(target_id));
    if !note.ver.is_empty() {
        p.insert("ver".into(), Value::String(note.ver.clone()));
    }
    p.insert("check_conflict".into(), Value::Bool(check_conflict));
    p.insert("title".into(), Value::String(note.title.clone()));
    p.insert("content".into(), Value::String(note.content.clone()));
    p.insert("brief".into(), Value::String(note.brief.clone()));
    p.insert(
        "parent_id".into(),
        Value::String(note.parent_id.as_str().to_owned()),
    );
    p.insert("recycle".into(), Value::Bool(note.recycle));
    p.insert("encrypt".into(), Value::Bool(note.encrypt));
    p.insert(
        "tag".into(),
        Value::Array(note.tags.iter().map(|t| Value::String(t.clone())).collect()),
    );
    p.insert("mtime".into(), Value::from(note.mtime));
    p.insert(
        "commit_msg".into(),
        build_set_commit_msg(note.commit_msg.as_deref()),
    );
    insert_optional_note_meta(&mut p, note);
    p
}

pub(crate) fn insert_optional_note_meta(p: &mut BTreeMap<String, Value>, note: &Note) {
    if let Some(url) = note.source_url.as_ref().filter(|s| !s.is_empty()) {
        p.insert("source_url".into(), Value::String(url.clone()));
    }
    if let Some(lat) = note.latitude
        && let Some(lng) = note.longitude
    {
        p.insert("latitude".into(), Value::from(lat));
        p.insert("longitude".into(), Value::from(lng));
    }
    if let Some(loc) = note.location.as_ref().filter(|s| !s.is_empty()) {
        p.insert("location".into(), Value::String(loc.clone()));
    }
    if let Some(tok) = note.token.as_ref().filter(|s| !s.is_empty()) {
        p.insert("token".into(), Value::String(tok.clone()));
    }
}

fn parse_commit_msg_object(raw: Option<&str>) -> serde_json::Map<String, Value> {
    raw.and_then(|cm| serde_json::from_str::<Value>(cm).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn ensure_commit_device(map: &mut serde_json::Map<String, Value>) {
    let has_device = map
        .get("device")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !has_device {
        map.insert("device".into(), Value::String("DS Note RS".to_owned()));
    }
}

fn build_create_commit_msg(note: &Note) -> Value {
    let mut map = parse_commit_msg_object(note.commit_msg.as_deref());
    ensure_commit_device(&mut map);
    if !map.contains_key("listable") {
        let trimmed = note.content.trim();
        let is_blank = trimmed.is_empty() || trimmed == "<div></div>";
        if is_blank {
            map.entry("first_version")
                .or_insert_with(|| Value::Bool(true));
            map.insert("listable".into(), Value::Bool(false));
        } else {
            map.insert("listable".into(), Value::Bool(true));
        }
    }
    Value::Object(map)
}

fn build_set_commit_msg(existing: Option<&str>) -> Value {
    let mut map = parse_commit_msg_object(existing);
    map.remove("first_version");
    map.insert("listable".into(), Value::Bool(true));
    ensure_commit_device(&mut map);
    Value::Object(map)
}

pub(crate) fn build_attachment_upload_meta(
    note: &Note,
    only_unlinked: bool,
    uploaded_files: &[(String, String, Vec<u8>)],
    deleted_remote_ids: &[String],
) -> Option<Value> {
    let mut items: Vec<Value> = note
        .attachments
        .iter()
        .filter(|(key, att)| {
            (!only_unlinked || att.remote_file_id.is_none())
                && uploaded_files.iter().any(|(k, _, _)| k == *key)
        })
        .map(|(key, att)| {
            let mut obj = serde_json::Map::new();
            obj.insert("action".into(), Value::String("create".into()));
            obj.insert("name".into(), Value::String(key.clone()));
            obj.insert("format".into(), Value::String("raw".into()));
            if let Some(r) = &att.ref_id {
                obj.insert("ref".into(), Value::String(r.clone()));
                obj.insert("rotate".into(), Value::Bool(true));
            }
            Value::Object(obj)
        })
        .collect();
    for fid in deleted_remote_ids {
        items.push(serde_json::json!({
            "action": "delete",
            "file_id": fid,
        }));
    }
    (!items.is_empty()).then_some(Value::Array(items))
}

pub(crate) fn params_to_json_strings(p: &BTreeMap<String, Value>) -> BTreeMap<String, String> {
    p.iter().map(|(k, v)| (k.clone(), v.to_string())).collect()
}
