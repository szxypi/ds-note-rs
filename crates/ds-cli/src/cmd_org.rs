//! Notebook, stack, tag, smart notebook, shortcut, and to-do CLI handlers.

use crate::cmd_note::parse_timestamp;
use crate::{Args, CliCtx, CliError, CliOutput, parse_bool_str};
use ds_types::StorageError;
use ds_types::id::{LocalPrefix, ObjectId, TagId};
use ds_types::models::{
    NoteSortBy, PermissionLevel, SearchQuery, Shortcut, SmartNotebook, SortDirection, Subtask,
    Tag, Todo, TodoPriority,
};
use ds_types::sync_types::SyncActionKind;
use ds_types::traits::NoteStore as _;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn handle_notebook(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "list" => {
            let include_archived = args.take_bool("include-archived");
            args.finish(2)?;
            let mut nbs = ctx.store.list_notebooks()?;
            if !include_archived {
                nbs.retain(|n| !n.archive);
            }
            Ok(CliOutput::Json(json!({ "notebooks": nbs })))
        }
        "get" => {
            let id_or_title = args.req_pos(2, "id-or-title")?.to_owned();
            args.finish(3)?;
            Ok(CliOutput::Json(json!(ctx.resolve_notebook(&id_or_title)?)))
        }
        "create" => {
            let title = args.req_pos(2, "title")?.trim().to_owned();
            if title.is_empty() {
                return Err(CliError::usage("notebook title must not be empty"));
            }
            let stack = args.take_opt("stack")?.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
            args.finish(3)?;
            let now = chrono::Utc::now().timestamp();
            let nb = ds_types::models::Notebook {
                object_id: ObjectId::mint_local(LocalPrefix::Notebook),
                remote_object_id: None,
                title,
                owner: ctx.owner_info(),
                acl: None,
                ver: "1".to_owned(),
                mtime: now,
                ctime: now,
                preset: false,
                stack,
                archive: false,
                perm: PermissionLevel::Rw,
                items: 0,
            };
            ctx.store.save_notebook(&nb, ctx.enqueue_sync)?;
            Ok(CliOutput::Json(json!(nb)))
        }
        "update" => {
            let id_or_title = args.req_pos(2, "id-or-title")?.to_owned();
            let new_title = args.take_opt("title")?;
            let new_stack = args.take_opt("stack")?;
            let clear_stack = args.take_bool("clear-stack");
            let preset = args.take_bool("preset");
            let archive_opt = args
                .take_opt("archive")?
                .map(|v| parse_bool_str(&v, "archive"))
                .transpose()?;
            args.finish(3)?;
            if new_title.is_none()
                && new_stack.is_none()
                && !clear_stack
                && !preset
                && archive_opt.is_none()
            {
                return Err(CliError::usage("specify at least one field to update"));
            }
            if new_stack.is_some() && clear_stack {
                return Err(CliError::usage("cannot specify both --stack and --clear-stack"));
            }
            if preset && archive_opt == Some(true) {
                return Err(CliError::usage("cannot set an archived notebook as preset"));
            }

            let mut nb = ctx.resolve_notebook(&id_or_title)?;
            if nb.perm == PermissionLevel::Ro {
                return Err(CliError::read_only(format!(
                    "notebook '{}' ({}) is read-only",
                    nb.title, nb.object_id
                )));
            }
            let effective_archive = archive_opt.unwrap_or(nb.archive);
            if nb.archive
                && effective_archive
                && (new_title.is_some() || new_stack.is_some() || clear_stack || preset)
            {
                return Err(CliError::read_only(format!(
                    "notebook '{}' ({}) is archived; unarchive it first",
                    nb.title, nb.object_id
                )));
            }

            let mut basic_changed = false;
            if let Some(t) = new_title {
                let trimmed = t.trim().to_owned();
                if trimmed.is_empty() {
                    return Err(CliError::usage("notebook title must not be empty"));
                }
                nb.title = trimmed;
                basic_changed = true;
            }
            if clear_stack {
                nb.stack = None;
                basic_changed = true;
            } else if let Some(s) = new_stack {
                let trimmed = s.trim().to_owned();
                nb.stack = (!trimmed.is_empty()).then_some(trimmed);
                basic_changed = true;
            }
            if let Some(arch) = archive_opt {
                nb.archive = arch;
            }
            if basic_changed {
                nb.mtime = chrono::Utc::now().timestamp();
                ctx.store.save_notebook(&nb, ctx.enqueue_sync)?;
            }
            if preset {
                for mut other in ctx.store.list_notebooks()? {
                    let want = other.object_id == nb.object_id;
                    if other.preset != want {
                        other.preset = want;
                        ctx.store.save_notebook(&other, false)?;
                    }
                }
                nb.preset = true;
                let target_id = nb.remote_object_id.clone().unwrap_or_else(|| nb.object_id.clone());
                ctx.enqueue_action(
                    SyncActionKind::SetAsPreset,
                    target_id.clone(),
                    json!({ "object_id": target_id.as_str() }),
                )?;
            }
            if let Some(arch) = archive_opt {
                if !basic_changed {
                    ctx.store.save_notebook(&nb, false)?;
                }
                let target_id = nb.remote_object_id.clone().unwrap_or_else(|| nb.object_id.clone());
                ctx.enqueue_action(
                    SyncActionKind::ArchiveNotebook,
                    target_id.clone(),
                    json!({ "object_id": target_id.as_str(), "enable": arch }),
                )?;
                let encrypted_ids = ctx.store.encrypted_note_ids()?;
                for recycle in [false, true] {
                    for s in ctx.store.list_notes(
                        Some(&nb.object_id),
                        recycle,
                        NoteSortBy::Mtime,
                        SortDirection::Desc,
                    )? {
                        if s.encrypt || encrypted_ids.contains(&s.object_id) {
                            continue;
                        }
                        match ctx.store.get_note(&s.object_id) {
                            Ok(mut note) => {
                                if CliCtx::is_encrypted_note(&note) {
                                    continue;
                                }
                                if note.archive != arch {
                                    note.archive = arch;
                                    ctx.store.save_note(&note, false)?;
                                }
                            }
                            Err(StorageError::NotFound(_)) => {}
                            Err(e) => return Err(e.into()),
                        }
                    }
                }
            }
            Ok(CliOutput::Json(json!(nb)))
        }
        "delete" => {
            let id_or_title = args.req_pos(2, "id-or-title")?.to_owned();
            args.finish(3)?;
            let nb = ctx.resolve_notebook(&id_or_title)?;
            if nb.perm == PermissionLevel::Ro {
                return Err(CliError::read_only(format!(
                    "notebook '{}' ({}) is read-only",
                    nb.title, nb.object_id
                )));
            }
            let encrypted_ids = ctx.store.encrypted_note_ids()?;
            for recycle in [false, true] {
                for s in ctx.store.list_notes(Some(&nb.object_id), recycle, NoteSortBy::Mtime, SortDirection::Desc)? {
                    if s.encrypt || encrypted_ids.contains(&s.object_id) {
                        return Err(CliError::encrypted(format!(
                            "notebook '{}' contains encrypted note '{}' and cannot be deleted via CLI",
                            nb.title, s.object_id
                        )));
                    }
                }
            }
            ctx.store.delete_notebook(&nb.object_id, ctx.enqueue_sync)?;
            Ok(CliOutput::Json(json!({ "object_id": nb.object_id, "deleted": true })))
        }
        other => Err(CliError::usage(format!("unknown notebook subcommand: {other}"))),
    }
}

pub(crate) fn handle_stack(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "list" => {
            args.finish(2)?;
            let mut stacks: BTreeMap<String, Vec<ObjectId>> = BTreeMap::new();
            for nb in ctx.store.list_notebooks()? {
                if !nb.archive
                    && let Some(st) = nb.stack
                    && !st.trim().is_empty()
                {
                    stacks.entry(st).or_default().push(nb.object_id);
                }
            }
            let list: Vec<_> = stacks
                .into_iter()
                .map(|(name, ids)| json!({ "name": name, "notebook_count": ids.len(), "notebook_ids": ids }))
                .collect();
            Ok(CliOutput::Json(json!({ "stacks": list })))
        }
        "rename" => {
            let old_name = args.req_pos(2, "old-name")?.to_owned();
            let new_name = args.req_pos(3, "new-name")?.trim().to_owned();
            args.finish(4)?;
            if new_name.is_empty() {
                return Err(CliError::usage("new stack name must not be empty"));
            }
            if old_name == new_name {
                return Err(CliError::usage("new stack name must differ from old stack name"));
            }
            let matching: Vec<_> = ctx
                .store
                .list_notebooks()?
                .into_iter()
                .filter(|nb| nb.stack.as_deref() == Some(old_name.as_str()))
                .collect();
            if matching.is_empty() {
                return Err(CliError::not_found(format!("stack '{old_name}'")));
            }
            if let Some(blocked_nb) = matching
                .iter()
                .find(|nb| nb.archive || nb.perm == PermissionLevel::Ro)
            {
                return Err(CliError::read_only(format!(
                    "notebook '{}' ({}) in stack '{}' is archived or read-only",
                    blocked_nb.title, blocked_nb.object_id, old_name
                )));
            }
            let uid = ctx.owner_info().uid;
            let now = chrono::Utc::now().timestamp();
            let updated = matching.len();
            let mut has_synced = false;
            for mut nb in matching {
                nb.stack = Some(new_name.clone());
                nb.mtime = now;
                let is_synced = nb.remote_object_id.is_some() || !nb.object_id.is_local();
                has_synced |= is_synced;
                ctx.store.save_notebook(&nb, !is_synced && ctx.enqueue_sync)?;
            }
            if has_synced {
                ctx.enqueue_action(
                    SyncActionKind::SetStack,
                    ObjectId::from(format!("{old_name}#{uid}")),
                    json!({ "name": new_name }),
                )?;
            }
            Ok(CliOutput::Json(json!({ "old": old_name, "new": new_name, "updated_notebooks": updated })))
        }
        "delete" => {
            let name = args.req_pos(2, "name")?.to_owned();
            args.finish(3)?;
            let matching: Vec<_> = ctx
                .store
                .list_notebooks()?
                .into_iter()
                .filter(|nb| nb.stack.as_deref() == Some(name.as_str()))
                .collect();
            if matching.is_empty() {
                return Err(CliError::not_found(format!("stack '{name}'")));
            }
            if let Some(blocked_nb) = matching
                .iter()
                .find(|nb| nb.archive || nb.perm == PermissionLevel::Ro)
            {
                return Err(CliError::read_only(format!(
                    "notebook '{}' ({}) in stack '{}' is archived or read-only",
                    blocked_nb.title, blocked_nb.object_id, name
                )));
            }
            let uid = ctx.owner_info().uid;
            let now = chrono::Utc::now().timestamp();
            let updated = matching.len();
            let mut has_synced = false;
            for mut nb in matching {
                nb.stack = None;
                nb.mtime = now;
                let is_synced = nb.remote_object_id.is_some() || !nb.object_id.is_local();
                has_synced |= is_synced;
                ctx.store.save_notebook(&nb, !is_synced && ctx.enqueue_sync)?;
            }
            if has_synced {
                ctx.enqueue_action(
                    SyncActionKind::DeleteStack,
                    ObjectId::from(format!("{name}#{uid}")),
                    json!({}),
                )?;
            }
            Ok(CliOutput::Json(json!({ "name": name, "dissolved_notebooks": updated })))
        }
        other => Err(CliError::usage(format!("unknown stack subcommand: {other}"))),
    }
}

pub(crate) fn handle_tag(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "list" => {
            args.finish(2)?;
            Ok(CliOutput::Json(json!({ "tags": ctx.store.list_tags()? })))
        }
        "rename" => {
            let old_tag = args.req_pos(2, "old")?.to_owned();
            let new_tag = args.req_pos(3, "new")?.trim().to_owned();
            args.finish(4)?;
            if new_tag.is_empty() || old_tag == new_tag {
                return Err(CliError::usage("new tag name must be non-empty and different from old tag"));
            }
            let targets = collect_notes_with_tag_checking_encrypted(ctx, &old_tag)?;
            let uid = ctx.owner_info().uid;
            let matching_tags: Vec<Tag> = ctx
                .store
                .list_tags()?
                .into_iter()
                .filter(|t| t.title == old_tag)
                .collect();
            if targets.is_empty() && matching_tags.is_empty() {
                return Err(CliError::not_found(format!("tag '{old_tag}'")));
            }
            let preferred_id = format!("{old_tag}@{uid}");
            let sync_tag_id = matching_tags
                .iter()
                .find(|t| t.tag_id.0 == preferred_id)
                .or_else(|| matching_tags.first())
                .map(|t| t.tag_id.0.clone())
                .unwrap_or_else(|| preferred_id.clone());

            let had_targets = !targets.is_empty();
            for mut note in targets {
                let mut next = Vec::with_capacity(note.tags.len());
                for t in note.tags {
                    let mapped = if t == old_tag { new_tag.clone() } else { t };
                    if !next.contains(&mapped) {
                        next.push(mapped);
                    }
                }
                note.tags = next;
                let is_synced = note.remote_object_id.is_some() || !note.object_id.is_local();
                ctx.store.save_note(&note, !is_synced && ctx.enqueue_sync)?;
            }
            if !had_targets {
                ctx.store.save_tag(&Tag {
                    tag_id: TagId(format!("{new_tag}@{uid}")),
                    category: "tag".to_owned(),
                    title: new_tag.clone(),
                    item_count: 0,
                })?;
            }
            let mut del_ids: BTreeSet<String> = matching_tags.into_iter().map(|t| t.tag_id.0).collect();
            del_ids.insert(preferred_id);
            for tid in del_ids {
                ctx.store.delete_tag(&tid)?;
            }
            ctx.enqueue_action(
                SyncActionKind::SetTag,
                ObjectId::from(sync_tag_id.as_str()),
                json!({ "title": new_tag }),
            )?;
            Ok(CliOutput::Json(json!({ "old": old_tag, "new": new_tag })))
        }
        "delete" => {
            let tag_title = args.req_pos(2, "name")?.to_owned();
            args.finish(3)?;
            let targets = collect_notes_with_tag_checking_encrypted(ctx, &tag_title)?;
            let uid = ctx.owner_info().uid;
            let matching_tags: Vec<Tag> = ctx
                .store
                .list_tags()?
                .into_iter()
                .filter(|t| t.title == tag_title)
                .collect();
            if targets.is_empty() && matching_tags.is_empty() {
                return Err(CliError::not_found(format!("tag '{tag_title}'")));
            }
            let preferred_id = format!("{tag_title}@{uid}");
            let sync_tag_id = matching_tags
                .iter()
                .find(|t| t.tag_id.0 == preferred_id)
                .or_else(|| matching_tags.first())
                .map(|t| t.tag_id.0.clone())
                .unwrap_or_else(|| preferred_id.clone());

            for mut note in targets {
                note.tags.retain(|t| t != &tag_title);
                let is_synced = note.remote_object_id.is_some() || !note.object_id.is_local();
                ctx.store.save_note(&note, !is_synced && ctx.enqueue_sync)?;
            }
            let mut del_ids: BTreeSet<String> = matching_tags.into_iter().map(|t| t.tag_id.0).collect();
            del_ids.insert(preferred_id);
            for tid in del_ids {
                ctx.store.delete_tag(&tid)?;
            }
            ctx.enqueue_action(
                SyncActionKind::DeleteTag,
                ObjectId::from(sync_tag_id.as_str()),
                json!({}),
            )?;
            Ok(CliOutput::Json(json!({ "name": tag_title, "deleted": true })))
        }
        other => Err(CliError::usage(format!("unknown tag subcommand: {other}"))),
    }
}

fn collect_notes_with_tag_checking_encrypted(
    ctx: &CliCtx,
    tag_title: &str,
) -> Result<Vec<ds_types::models::Note>, CliError> {
    let mut out = Vec::new();
    for recycle in [false, true] {
        for s in ctx.store.list_all_notes(true, recycle, NoteSortBy::Mtime, SortDirection::Desc)? {
            if s.tags.iter().any(|t| t == tag_title) {
                let note = ctx.get_unencrypted_note(&s.object_id)?;
                ctx.ensure_writable_note_permission(&note)?;
                out.push(note);
            }
        }
    }
    Ok(out)
}

pub(crate) fn handle_smart(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "list" => {
            args.finish(2)?;
            Ok(CliOutput::Json(json!({ "smart_notebooks": ctx.store.list_smart_notebooks()? })))
        }
        "create" => {
            let title = args.req_pos(2, "title")?.trim().to_owned();
            if title.is_empty() {
                return Err(CliError::usage("smart notebook title must not be empty"));
            }
            let query_json = if let Some(raw) = args.take_opt("query-json")? {
                let val = serde_json::from_str::<Value>(&raw)
                    .map_err(|e| CliError::usage(format!("invalid --query-json: {e}")))?;
                let obj = val
                    .as_object()
                    .ok_or_else(|| CliError::usage("--query-json must be a JSON object"))?;
                if is_truthy_json_encrypt(obj.get("encrypt")) {
                    return Err(CliError::encrypted(
                        "encrypted notes cannot be queried via smart notebooks in CLI",
                    ));
                }
                val.to_string()
            } else {
                let keyword = args.take_opt("keyword")?.unwrap_or_default();
                let title_filter = args.take_opt("title")?;
                let tags = args.take_multi("tag");
                let intersect_tags = args.take_bool("all-tags");
                let include_subtags = args.take_bool("include-subtags");
                let notebook_id = args
                    .take_opt("notebook")?
                    .map(|r| ctx.resolve_notebook(&r).map(|n| n.object_id))
                    .transpose()?;
                let stack = args.take_opt("stack")?;
                let include_archive = args.take_bool("include-archived");
                let q = SearchQuery {
                    keyword,
                    title: title_filter,
                    tags,
                    intersect_tags,
                    notebook_id,
                    include_archive,
                    include_subtags,
                    stack,
                    encrypt: Some(false),
                    ..SearchQuery::default()
                };
                serde_json::to_string(&q).map_err(|e| CliError::runtime(e.to_string()))?
            };
            args.finish(3)?;

            let now = chrono::Utc::now().timestamp();
            let smart = SmartNotebook {
                object_id: ObjectId::mint_local(LocalPrefix::SmartNotebook),
                remote_object_id: None,
                title,
                owner: ctx.owner_info(),
                acl: None,
                mtime: now,
                ctime: now,
                link_id: None,
                query: query_json,
                category: "smart".to_owned(),
                perm: PermissionLevel::Rw,
            };
            ctx.store.save_smart_notebook(&smart, ctx.enqueue_sync)?;
            Ok(CliOutput::Json(json!(smart)))
        }
        "eval" => {
            let id = ObjectId::from(args.req_pos(2, "smart-id")?);
            args.finish(3)?;
            let raw_notes = ctx.store.evaluate_smart_notebook(&id)?;
            let mut notes = Vec::with_capacity(raw_notes.len());
            for n in raw_notes {
                if !ctx.is_note_summary_encrypted(&n)? {
                    notes.push(n);
                }
            }
            Ok(CliOutput::Json(json!({ "total": notes.len(), "notes": notes })))
        }
        "delete" => {
            let id = ObjectId::from(args.req_pos(2, "smart-id")?);
            args.finish(3)?;
            ctx.store.delete_smart_notebook(&id, ctx.enqueue_sync)?;
            Ok(CliOutput::Json(json!({ "object_id": id, "deleted": true })))
        }
        other => Err(CliError::usage(format!("unknown smart subcommand: {other}"))),
    }
}

pub(crate) fn handle_shortcut(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "list" => {
            args.finish(2)?;
            let shortcuts = ctx.store.list_shortcuts()?;
            let mut visible = Vec::with_capacity(shortcuts.len());
            for s in shortcuts {
                if s.category == "note"
                    && ctx.store.is_note_encrypted(&ObjectId::from(s.ref_object_id.as_str()))?
                {
                    continue;
                }
                visible.push(s);
            }
            Ok(CliOutput::Json(json!({ "shortcuts": visible })))
        }
        "add" => {
            let ref_id = args.req_pos(2, "ref-id")?.trim().to_owned();
            let category = args.take_req("category")?;
            let title_opt = args.take_opt("title")?;
            args.finish(3)?;
            if ref_id.is_empty() {
                return Err(CliError::usage("shortcut ref-id must not be empty"));
            }
            if !matches!(category.as_str(), "note" | "notebook" | "tag" | "stack" | "smart") {
                return Err(CliError::usage(format!("invalid --category: {category}")));
            }
            let explicit_title = match title_opt {
                Some(t) => {
                    let trimmed = t.trim().to_owned();
                    if trimmed.is_empty() {
                        return Err(CliError::usage("shortcut title must not be empty"));
                    }
                    Some(trimmed)
                }
                None => None,
            };
            let (stored_ref_id, derived_title) = match category.as_str() {
                "note" => {
                    let note = ctx.get_unencrypted_note(&ObjectId::from(ref_id.as_str()))?;
                    (note.object_id.as_str().to_owned(), note.title)
                }
                "notebook" => {
                    let nb = ctx.resolve_notebook(&ref_id)?;
                    (nb.object_id.as_str().to_owned(), nb.title)
                }
                "smart" => {
                    let smart = ctx
                        .store
                        .list_smart_notebooks()?
                        .into_iter()
                        .find(|s| s.object_id.as_str() == ref_id)
                        .ok_or_else(|| CliError::not_found(format!("smart notebook '{ref_id}'")))?;
                    (smart.object_id.as_str().to_owned(), smart.title)
                }
                "tag" => {
                    let tag = ctx
                        .store
                        .list_tags()?
                        .into_iter()
                        .find(|t| t.tag_id.0 == ref_id || t.title == ref_id)
                        .ok_or_else(|| CliError::not_found(format!("tag '{ref_id}'")))?;
                    (tag.tag_id.0, tag.title)
                }
                "stack" => {
                    let exists = ctx.store.list_notebooks()?.into_iter().any(|nb| {
                        !nb.archive
                            && nb.stack.as_deref().is_some_and(|st| {
                                st == ref_id
                                    || ref_id.rsplit_once('#').is_some_and(|(name, uid_part)| {
                                        !uid_part.is_empty()
                                            && uid_part.chars().all(|c| c.is_ascii_digit())
                                            && st == name
                                    })
                            })
                    });
                    if !exists {
                        return Err(CliError::not_found(format!("stack '{ref_id}'")));
                    }
                    (ref_id.clone(), ref_id.clone())
                }
                _ => unreachable!(),
            };
            let owner = ctx.owner_info();
            let sc = Shortcut {
                ref_object_id: stored_ref_id,
                owner: owner.uid,
                owner_name: owner.display_name,
                category,
                title: explicit_title.unwrap_or(derived_title),
            };
            ctx.store.save_shortcut(&sc, ctx.enqueue_sync)?;
            Ok(CliOutput::Json(json!(sc)))
        }
        "remove" => {
            let ref_id = args.req_pos(2, "ref-id")?.to_owned();
            let category_opt = args.take_opt("category")?;
            args.finish(3)?;
            if let Some(ref cat) = category_opt
                && !matches!(cat.as_str(), "note" | "notebook" | "tag" | "stack" | "smart")
            {
                return Err(CliError::usage(format!("invalid --category: {cat}")));
            }
            if category_opt.is_none() || category_opt.as_deref() == Some("note") {
                match ctx.store.get_note(&ObjectId::from(ref_id.as_str())) {
                    Ok(n) if CliCtx::is_encrypted_note(&n) => {
                        return Err(CliError::encrypted(format!(
                            "encrypted note '{}' cannot be accessed or modified via CLI",
                            n.object_id
                        )));
                    }
                    Ok(_) | Err(StorageError::NotFound(_)) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let exists = ctx.store.list_shortcuts()?.into_iter().any(|s| {
                s.ref_object_id == ref_id && category_opt.as_deref().is_none_or(|c| s.category == c)
            });
            if !exists {
                return Err(CliError::not_found(format!("shortcut '{ref_id}'")));
            }
            <_ as ds_types::traits::NoteStore>::delete_shortcut(
                &ctx.store,
                &ref_id,
                category_opt.as_deref().unwrap_or(""),
                ctx.enqueue_sync,
            )?;
            Ok(CliOutput::Json(json!({ "ref_object_id": ref_id, "removed": true })))
        }
        other => Err(CliError::usage(format!("unknown shortcut subcommand: {other}"))),
    }
}

pub(crate) fn handle_todo(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "list" => {
            let done_opt = args.take_opt("done")?.map(|v| parse_bool_str(&v, "done")).transpose()?;
            let starred = args.take_bool("starred");
            let prio_opt = args.take_opt("priority")?.as_deref().map(parse_priority).transpose()?;
            let note_opt = args.take_opt("note")?;
            args.finish(2)?;

            let mut todos = ctx.store.list_todos()?;
            if let Some(done) = done_opt {
                todos.retain(|t| t.done == done);
            }
            if starred {
                todos.retain(|t| t.star);
            }
            if let Some(prio) = prio_opt {
                todos.retain(|t| t.priority == prio);
            }
            if let Some(nid) = note_opt {
                if ctx.store.is_note_encrypted(&ObjectId::from(nid.as_str()))? {
                    return Err(CliError::encrypted(format!(
                        "encrypted note '{nid}' cannot be accessed via CLI"
                    )));
                }
                todos.retain(|t| t.note_id.as_ref().map(ObjectId::as_str) == Some(nid.as_str()));
            }
            Ok(CliOutput::Json(json!({ "todos": todos })))
        }
        "create" => {
            let title = args.req_pos(2, "title")?.trim().to_owned();
            if title.is_empty() {
                return Err(CliError::usage("todo title must not be empty"));
            }
            let due_date = args.take_opt("due")?.as_deref().map(|d| parse_timestamp(d, false)).transpose()?;
            if let Some(ts) = due_date
                && ts <= 0
            {
                return Err(CliError::usage("due date must be a positive timestamp"));
            }
            let priority = args.take_opt("priority")?.as_deref().map(parse_priority).transpose()?.unwrap_or_default();
            let note_id = args.take_opt("note")?.map(ObjectId::from);
            let star = args.take_star_opt()?.unwrap_or(false);
            let comment = args.take_opt("comment")?.unwrap_or_default();
            args.finish(3)?;

            if let Some(ref nid) = note_id {
                let _ = ctx.get_unencrypted_note(nid)?;
            }
            let todo = Todo {
                object_id: ObjectId::mint_local(LocalPrefix::Todo),
                remote_object_id: None,
                title,
                done: false,
                due_date,
                priority,
                reminder_offset: None,
                note_id,
                new_add: true,
                star,
                parent_id: None,
                comment,
                subtasks: Vec::new(),
            };
            ctx.store.save_todo(&todo, ctx.enqueue_sync)?;
            Ok(CliOutput::Json(json!(todo)))
        }
        "update" => {
            let id = ObjectId::from(args.req_pos(2, "todo-id")?);
            let title_opt = args.take_opt("title")?;
            let done_opt = args.take_opt("done")?.map(|v| parse_bool_str(&v, "done")).transpose()?;
            let due_opt = args.take_opt("due")?;
            let prio_opt = args.take_opt("priority")?.as_deref().map(parse_priority).transpose()?;
            let note_opt = args.take_opt("note")?;
            let star_opt = args.take_star_opt()?;
            let comment_opt = args.take_opt("comment")?;
            let add_subs = args.take_multi("add-subtask");
            let toggle_subs = args.take_multi("toggle-subtask");
            let remove_subs = args.take_multi("remove-subtask");
            args.finish(3)?;

            if title_opt.is_none()
                && done_opt.is_none()
                && due_opt.is_none()
                && prio_opt.is_none()
                && note_opt.is_none()
                && star_opt.is_none()
                && comment_opt.is_none()
                && add_subs.is_empty()
                && toggle_subs.is_empty()
                && remove_subs.is_empty()
            {
                return Err(CliError::usage("specify at least one field to update"));
            }

            let mut todo = ctx
                .store
                .get_todo(&id)?
                .ok_or_else(|| CliError::not_found(format!("todo '{id}'")))?;
            if let Some(t) = title_opt {
                let trimmed = t.trim().to_owned();
                if trimmed.is_empty() {
                    return Err(CliError::usage("todo title must not be empty"));
                }
                todo.title = trimmed;
            }
            if let Some(d) = done_opt {
                todo.done = d;
            }
            if let Some(raw_due) = due_opt {
                if raw_due == "clear" {
                    todo.due_date = None;
                } else {
                    let ts = parse_timestamp(&raw_due, false)?;
                    if ts <= 0 {
                        return Err(CliError::usage("due date must be a positive timestamp"));
                    }
                    todo.due_date = Some(ts);
                }
            }
            if let Some(p) = prio_opt {
                todo.priority = p;
            }
            if let Some(raw_note) = note_opt {
                if raw_note == "clear" {
                    todo.note_id = None;
                } else {
                    let nid = ObjectId::from(raw_note);
                    let _ = ctx.get_unencrypted_note(&nid)?;
                    todo.note_id = Some(nid);
                }
            }
            if let Some(s) = star_opt {
                todo.star = s;
            }
            if let Some(c) = comment_opt {
                todo.comment = c;
            }
            for sub_title in add_subs {
                let trimmed = sub_title.trim();
                if trimmed.is_empty() {
                    return Err(CliError::usage("subtask title must not be empty"));
                }
                let now_ms = chrono::Utc::now().timestamp_millis();
                let mut seq = todo.subtasks.len() + 1;
                let sub_id = loop {
                    let candidate = format!("sub_{seq}_{now_ms}");
                    if !todo.subtasks.iter().any(|s| s.id == candidate) {
                        break candidate;
                    }
                    seq += 1;
                };
                todo.subtasks.push(Subtask {
                    id: sub_id,
                    title: trimmed.to_owned(),
                    done: false,
                });
            }
            for sub_id in toggle_subs {
                let sub = todo
                    .subtasks
                    .iter_mut()
                    .find(|s| s.id == sub_id)
                    .ok_or_else(|| CliError::not_found(format!("subtask '{sub_id}' on todo '{id}'")))?;
                sub.done = !sub.done;
            }
            for sub_id in &remove_subs {
                if !todo.subtasks.iter().any(|s| &s.id == sub_id) {
                    return Err(CliError::not_found(format!("subtask '{sub_id}' on todo '{id}'")));
                }
            }
            todo.subtasks.retain(|s| !remove_subs.contains(&s.id));

            ctx.store.save_todo(&todo, ctx.enqueue_sync)?;
            Ok(CliOutput::Json(json!(todo)))
        }
        "delete" => {
            let id = ObjectId::from(args.req_pos(2, "todo-id")?);
            args.finish(3)?;
            ctx.store.delete_todo(&id, ctx.enqueue_sync)?;
            Ok(CliOutput::Json(json!({ "object_id": id, "deleted": true })))
        }
        other => Err(CliError::usage(format!("unknown todo subcommand: {other}"))),
    }
}

fn parse_priority(raw: &str) -> Result<TodoPriority, CliError> {
    match raw.to_ascii_lowercase().as_str() {
        "none" | "0" => Ok(TodoPriority::None),
        "low" | "1" => Ok(TodoPriority::Low),
        "medium" | "2" => Ok(TodoPriority::Medium),
        "high" | "3" => Ok(TodoPriority::High),
        _ => Err(CliError::usage(format!("invalid --priority: {raw} (expected none|low|medium|high)"))),
    }
}

fn is_truthy_json_encrypt(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            trimmed.eq_ignore_ascii_case("true") || trimmed == "1"
        }
        _ => false,
    }
}
