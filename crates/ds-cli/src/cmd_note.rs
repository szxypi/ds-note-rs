//! Note CRUD, FTS5 search, tag, copy/move, and Recycle Bin CLI handlers.

use crate::{Args, CliCtx, CliError, CliOutput, require_non_empty_path};
use chrono::{NaiveDate, NaiveTime};
use ds_core::crypto::{is_encrypted_attachment_blob, is_salted_ciphertext};
use ds_core::export::html_to_markdown;
use ds_core::html::sanitize_note_html;
use ds_core::html_plain::{extract_note_brief, html_to_plain_text};
use ds_core::markdown::{markdown_to_note_html, plain_text_to_note_html};
use ds_types::StorageError;
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::{
    Attachment, DateField, Note, NoteSortBy, NoteSummary, PermissionLevel, SearchQuery,
    SortDirection,
};
use ds_types::traits::{BlobStore as _, NoteStore as _};
use serde_json::json;
use std::collections::BTreeMap;

pub(crate) fn handle_note(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "list" => cmd_list(ctx, args),
        "search" => cmd_search(ctx, args),
        "get" => cmd_get(ctx, args),
        "create" => cmd_create(ctx, args),
        "update" => cmd_update(ctx, args),
        "append" => cmd_append(ctx, args),
        "move" => cmd_move(ctx, args),
        "copy" => cmd_copy(ctx, args),
        "tag" => cmd_tag(ctx, args),
        "delete" => cmd_delete(ctx, args),
        "restore" => cmd_restore(ctx, args),
        "trash-empty" => cmd_trash_empty(ctx, args),
        other => Err(CliError::usage(format!("unknown note subcommand: {other}"))),
    }
}

fn cmd_list(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let notebook = args.take_opt("notebook")?;
    let tag = args.take_opt("tag")?;
    let include_subtags = args.take_bool("include-subtags");
    let include_archived = args.take_bool("include-archived");
    let trash = args.take_bool("trash");
    let sort_by = parse_sort_by(args.take_opt("sort")?.as_deref())?;
    let sort_dir = parse_sort_dir(args.take_opt("dir")?.as_deref())?;
    let limit = args.take_usize("limit")?;
    let offset = args.take_usize("offset")?.unwrap_or(0);
    args.finish(2)?;

    let mut notes: Vec<NoteSummary> = if let Some(ref nb_ref) = notebook {
        let nb = ctx.resolve_notebook(nb_ref)?;
        ctx.store.list_notes(Some(&nb.object_id), trash, sort_by, sort_dir)?
    } else {
        ctx.store.list_all_notes(include_archived, trash, sort_by, sort_dir)?
    };
    if notebook.is_none() && !include_archived {
        let archived_nbs = ctx.archived_notebook_ids()?;
        if !archived_nbs.is_empty() {
            notes.retain(|n| !archived_nbs.contains(&n.parent_id));
        }
    }
    let mut visible = ctx.filter_unencrypted_summaries(notes)?;
    if let Some(tag_filter) = tag {
        let prefix = format!("{tag_filter}/");
        visible.retain(|n| {
            n.tags
                .iter()
                .any(|t| t == &tag_filter || (include_subtags && t.starts_with(&prefix)))
        });
    }
    let total = visible.len();
    let iter = visible.into_iter().skip(offset);
    let paged: Vec<NoteSummary> = match limit {
        Some(n) => iter.take(n).collect(),
        None => iter.collect(),
    };
    Ok(CliOutput::Json(json!({ "total": total, "notes": paged })))
}

fn cmd_search(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let (keyword, used_pos) = match args.pos.get(2) {
        Some(kw) => (kw.clone(), 3),
        None => (String::new(), 2),
    };
    let title = args.take_opt("title")?;
    let tags = args.take_multi("tag");
    let intersect_tags = args.take_bool("all-tags");
    let include_subtags = args.take_bool("include-subtags");
    let notebook = args.take_opt("notebook")?;
    let stack = args.take_opt("stack")?;
    let include_archived = args.take_bool("include-archived");
    let trash = args.take_bool("trash");
    let from = args.take_opt("from")?;
    let to = args.take_opt("to")?;
    let date_field = match args.take_opt("date-field")?.as_deref() {
        None | Some("mtime") => Some(DateField::Mtime),
        Some("ctime") => Some(DateField::Ctime),
        Some(other) => return Err(CliError::usage(format!("invalid --date-field: {other} (expected mtime|ctime)"))),
    };
    let limit = args.take_usize("limit")?;
    args.finish(used_pos)?;

    let notebook_id = notebook
        .map(|nb_ref| ctx.resolve_notebook(&nb_ref).map(|nb| nb.object_id))
        .transpose()?;
    let date_from = from.as_deref().map(|s| parse_timestamp(s, false)).transpose()?;
    let date_to = to.as_deref().map(|s| parse_timestamp(s, true)).transpose()?;

    let query = SearchQuery {
        keyword,
        title,
        tags,
        intersect_tags,
        notebook_id,
        include_archive: include_archived,
        include_subtags,
        date_field,
        date_from,
        date_to,
        stack,
        encrypt: Some(false),
        recycle: Some(trash),
        ..SearchQuery::default()
    };
    let mut raw_results = ctx.store.search_notes(&query)?;
    let archived_nbs = if !include_archived {
        ctx.archived_notebook_ids()?
    } else {
        Default::default()
    };
    if !archived_nbs.is_empty() {
        raw_results.retain(|n| !archived_nbs.contains(&n.parent_id));
    }
    let mut results = ctx.filter_unencrypted_summaries(raw_results)?;
    let total = results.len();
    if let Some(n) = limit {
        results.truncate(n);
    }
    Ok(CliOutput::Json(json!({ "total": total, "notes": results })))
}

fn cmd_get(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let format = args.take_opt("format")?.unwrap_or_else(|| "md".to_owned());
    let raw = args.take_bool("raw");
    args.finish(3)?;

    if !matches!(format.as_str(), "md" | "html" | "text") {
        return Err(CliError::usage(format!("invalid --format: {format} (expected md|html|text)")));
    }

    let note = ctx.get_unencrypted_note(&id)?;
    let body = match format.as_str() {
        "md" => html_to_markdown(&note.content),
        "html" => note.content.clone(),
        "text" => html_to_plain_text(&note.content),
        _ => unreachable!(),
    };
    if raw {
        return Ok(CliOutput::Raw(body));
    }
    let mut attachments = Vec::new();
    for a in note.attachments.values() {
        if ctx.is_encrypted_attachment(a)? {
            continue;
        }
        attachments.push(json!({
            "file_id": a.file_id,
            "remote_file_id": a.remote_file_id,
            "filename": a.filename,
            "size": a.size,
            "mime_type": a.mime_type,
            "md5": a.md5,
            "ref_id": a.ref_id,
            "width": a.width,
            "height": a.height,
        }));
    }
    Ok(CliOutput::Json(json!({
        "object_id": note.object_id,
        "remote_object_id": note.remote_object_id,
        "parent_id": note.parent_id,
        "title": note.title,
        "brief": note.brief,
        "tags": note.tags,
        "source_url": note.source_url,
        "location": note.location,
        "ctime": note.ctime,
        "mtime": note.mtime,
        "ver": note.ver,
        "recycle": note.recycle,
        "archive": note.archive,
        "perm": note.perm,
        "format": format,
        "content": body,
        "attachments": attachments,
    })))
}

fn cmd_create(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let raw_title = args.req_pos(2, "title")?.to_owned();
    let nb_arg = args.take_opt("notebook")?;
    let body_opt = read_body_input(ctx, args)?;
    let tags = normalize_tags(args.take_multi("tag"))?;
    let source_url = args.take_opt("source-url")?;
    let location = args.take_opt("location")?;
    args.finish(3)?;

    let title = validate_title(&raw_title)?;
    let parent_id = match nb_arg {
        Some(r) => {
            let nb = ctx.resolve_notebook(&r)?;
            CliCtx::ensure_writable_notebook(&nb)?;
            nb.object_id
        }
        None => ctx.default_notebook_id()?,
    };
    let now = chrono::Utc::now().timestamp();
    let content = body_opt.unwrap_or_else(|| "<div></div>".to_owned());
    if is_salted_ciphertext(&content) {
        return Err(CliError::encrypted("encrypted note content cannot be created via CLI"));
    }
    let id = ObjectId::mint_local(LocalPrefix::Note);
    let note = Note {
        object_id: id.clone(),
        remote_object_id: None,
        parent_id,
        title,
        brief: extract_note_brief(&content, false),
        content,
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: source_url.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        latitude: None,
        longitude: None,
        location: location.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        owner: ctx.owner_info(),
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".to_owned(),
        mtime: now,
        ctime: now,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags,
        attachments: BTreeMap::new(),
    };
    ctx.store.save_note(&note, ctx.enqueue_sync)?;
    Ok(CliOutput::Json(note_created_json(&note)))
}

fn cmd_update(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let new_title = args.take_opt("title")?;
    let nb_arg = args.take_opt("notebook")?;
    let body_opt = read_body_input(ctx, args)?;
    let clear_tags = args.take_bool("clear-tags");
    let new_tags = normalize_tags(args.take_multi("tag"))?;
    let source_url = args.take_opt("source-url")?;
    let location = args.take_opt("location")?;
    args.finish(3)?;

    if new_title.is_none()
        && nb_arg.is_none()
        && body_opt.is_none()
        && !clear_tags
        && new_tags.is_empty()
        && source_url.is_none()
        && location.is_none()
    {
        return Err(CliError::usage("specify at least one field to update"));
    }

    let mut note = ctx.get_unencrypted_note(&id)?;
    ctx.ensure_editable_note(&note)?;
    let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());

    if let Some(t) = new_title {
        note.title = validate_title(&t)?;
    }
    if let Some(nb_ref) = nb_arg {
        let nb = ctx.resolve_notebook(&nb_ref)?;
        CliCtx::ensure_writable_notebook(&nb)?;
        note.parent_id = nb.object_id;
    }
    if let Some(html) = body_opt {
        note.brief = extract_note_brief(&html, false);
        note.content = html;
        note.empty = false;
    }
    if clear_tags {
        note.tags.clear();
    }
    for t in new_tags {
        if !note.tags.contains(&t) {
            note.tags.push(t);
        }
    }
    if let Some(u) = source_url {
        let trimmed = u.trim();
        note.source_url = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(loc) = location {
        let trimmed = loc.trim();
        note.location = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if is_salted_ciphertext(&note.content) {
        return Err(CliError::encrypted("encrypted note content cannot be written via CLI"));
    }
    note.mtime = chrono::Utc::now().timestamp();
    ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
    Ok(CliOutput::Json(note_created_json(&note)))
}

fn cmd_append(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let added = read_body_input(ctx, args)?
        .ok_or_else(|| CliError::usage("append requires one of --md, --md-file, --html, --html-file, --text"))?;
    args.finish(3)?;

    let mut note = ctx.get_unencrypted_note(&id)?;
    ctx.ensure_editable_note(&note)?;
    let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
    let cur = note.content.trim();
    if cur.is_empty() || cur == "<div></div>" {
        note.content = added;
    } else {
        note.content.push_str(&added);
    }
    if CliCtx::is_encrypted_note(&note) {
        return Err(CliError::encrypted(
            "appended content forms encrypted ciphertext, which is forbidden via CLI",
        ));
    }
    note.brief = extract_note_brief(&note.content, false);
    note.empty = false;
    note.mtime = chrono::Utc::now().timestamp();
    ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
    Ok(CliOutput::Json(note_created_json(&note)))
}

fn cmd_move(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let nb_ref = args.take_req("notebook")?;
    args.finish(3)?;

    let mut note = ctx.get_unencrypted_note(&id)?;
    ctx.ensure_editable_note(&note)?;
    let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
    let nb = ctx.resolve_notebook(&nb_ref)?;
    CliCtx::ensure_writable_notebook(&nb)?;
    note.parent_id = nb.object_id;
    note.mtime = chrono::Utc::now().timestamp();
    ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
    Ok(CliOutput::Json(note_created_json(&note)))
}

fn cmd_copy(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let nb_opt = args.take_opt("notebook")?;
    let title_opt = args.take_opt("title")?;
    args.finish(3)?;

    let src = ctx.get_unencrypted_note(&id)?;
    let title = match title_opt {
        Some(t) => validate_title(&t)?,
        None => format!("{} (Copy)", src.title).chars().take(256).collect(),
    };
    let dest_nb_id = match nb_opt {
        Some(r) => {
            let nb = ctx.resolve_notebook(&r)?;
            CliCtx::ensure_writable_notebook(&nb)?;
            nb.object_id
        }
        None => {
            let nb = ctx.resolve_notebook(src.parent_id.as_str())?;
            CliCtx::ensure_writable_notebook(&nb)?;
            nb.object_id
        }
    };

    let mut staged_atts: Vec<(Attachment, Option<Vec<u8>>)> = Vec::with_capacity(src.attachments.len());
    for att in src.attachments.values() {
        if att.encrypt {
            return Err(CliError::encrypted("note contains encrypted attachment"));
        }
        let payload = match ctx.blobs.get_attachment(&att.file_id) {
            Ok(bytes) => {
                if is_encrypted_attachment_blob(&bytes) {
                    return Err(CliError::encrypted("note contains encrypted attachment blob"));
                }
                Some(bytes)
            }
            Err(StorageError::NotFound(_)) => None,
            Err(e) => return Err(e.into()),
        };
        staged_atts.push((att.clone(), payload));
    }

    let now = chrono::Utc::now().timestamp();
    let new_id = ObjectId::mint_local(LocalPrefix::Note);
    let mut new_content = src.content.clone();
    let mut new_attachments: BTreeMap<String, Attachment> = BTreeMap::new();
    let mut written_fids: Vec<ObjectId> = Vec::new();

    for (mut cloned, payload) in staged_atts {
        let new_fid = ObjectId::mint_local(LocalPrefix::File);
        cloned.file_id = new_fid.clone();
        cloned.remote_file_id = None;
        cloned.parent_id = new_id.clone();
        cloned.ctime = now;
        if let Some(bytes) = payload {
            match ctx.blobs.put_attachment(&new_fid, &bytes) {
                Ok(path) => {
                    written_fids.push(new_fid.clone());
                    cloned.path = path;
                }
                Err(e) => {
                    for fid in &written_fids {
                        let _ = ctx.blobs.delete_attachment(fid);
                    }
                    return Err(e.into());
                }
            }
        } else {
            cloned.path.clear();
        }
        if let Some(old_ref) = &cloned.ref_id {
            let new_ref = new_fid.as_str().to_owned();
            new_content = new_content.replace(&format!("ref=\"{old_ref}\""), &format!("ref=\"{new_ref}\""));
            cloned.ref_id = Some(new_ref);
        }
        new_attachments.insert(new_fid.as_str().to_owned(), cloned);
    }

    let copy = Note {
        object_id: new_id,
        remote_object_id: None,
        parent_id: dest_nb_id,
        title,
        brief: extract_note_brief(&new_content, false),
        content: new_content,
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: src.source_url,
        latitude: src.latitude,
        longitude: src.longitude,
        location: src.location,
        owner: ctx.owner_info(),
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".to_owned(),
        mtime: now,
        ctime: now,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: src.empty,
        tags: src.tags,
        attachments: new_attachments,
    };
    if let Err(e) = ctx.store.save_note(&copy, ctx.enqueue_sync) {
        for fid in &written_fids {
            let _ = ctx.blobs.delete_attachment(fid);
        }
        return Err(e.into());
    }
    Ok(CliOutput::Json(note_created_json(&copy)))
}

fn cmd_tag(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let add = normalize_tags(args.take_multi("add"))?;
    let remove = normalize_tags(args.take_multi("remove"))?;
    args.finish(3)?;
    if add.is_empty() && remove.is_empty() {
        return Err(CliError::usage("specify at least one --add or --remove tag"));
    }

    let mut note = ctx.get_unencrypted_note(&id)?;
    ctx.ensure_editable_note(&note)?;
    let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
    note.tags.retain(|t| !remove.contains(t));
    for t in add {
        if !note.tags.contains(&t) {
            note.tags.push(t);
        }
    }
    note.mtime = chrono::Utc::now().timestamp();
    ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
    Ok(CliOutput::Json(json!({ "object_id": note.object_id, "tags": note.tags })))
}

fn cmd_delete(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let permanent = args.take_bool("permanent");
    args.finish(3)?;
    let note = ctx.get_unencrypted_note(&id)?;
    ctx.ensure_writable_note_permission(&note)?;
    if !permanent && note.recycle {
        return Err(CliError::note_in_trash(format!(
            "note '{}' is already in Recycle Bin; pass --permanent to delete permanently",
            note.object_id
        )));
    }
    ctx.store.delete_note(&id, permanent, ctx.enqueue_sync)?;
    Ok(CliOutput::Json(json!({ "object_id": id, "permanent": permanent, "deleted": true })))
}

fn cmd_restore(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    args.finish(3)?;
    let note = ctx.get_unencrypted_note(&id)?;
    ctx.ensure_writable_note_permission(&note)?;
    if !note.recycle {
        return Err(CliError::runtime(format!(
            "note '{}' is not in Recycle Bin",
            note.object_id
        )));
    }
    ctx.store.restore_note(&id, ctx.enqueue_sync)?;
    Ok(CliOutput::Json(json!({ "object_id": id, "restored": true })))
}

fn cmd_trash_empty(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    args.finish(2)?;
    let encrypted_ids = ctx.store.encrypted_note_ids()?;
    let trashed = ctx.store.list_notes(None, true, NoteSortBy::Mtime, SortDirection::Desc)?;
    let mut deleted = 0usize;
    let mut skipped_encrypted = 0usize;
    for s in trashed {
        if s.encrypt
            || encrypted_ids.contains(&s.object_id)
            || is_salted_ciphertext(&s.brief)
        {
            skipped_encrypted += 1;
            continue;
        }
        match ctx.store.delete_note(&s.object_id, true, ctx.enqueue_sync) {
            Ok(()) => deleted += 1,
            Err(StorageError::NotFound(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(CliOutput::Json(json!({ "deleted": deleted, "skipped_encrypted": skipped_encrypted })))
}

fn read_body_input(ctx: &CliCtx, args: &mut Args) -> Result<Option<String>, CliError> {
    let md = args.take_opt("md")?;
    let md_file = args.take_opt("md-file")?;
    let html = args.take_opt("html")?;
    let html_file = args.take_opt("html-file")?;
    let text = args.take_opt("text")?;
    let count = [&md, &md_file, &html, &html_file, &text].iter().filter(|o| o.is_some()).count();
    if count > 1 {
        return Err(CliError::usage(
            "specify at most one body flag (--md, --md-file, --html, --html-file, --text)",
        ));
    }
    if let Some(val) = md {
        let raw = if ctx.allow_stdin_dash && val == "-" { ctx.read_stdin_string()? } else { val };
        return Ok(Some(markdown_to_note_html(&raw)));
    }
    if let Some(path) = md_file {
        require_non_empty_path(&path, "--md-file")?;
        let raw = read_text_source(ctx, &path)?;
        return Ok(Some(markdown_to_note_html(&raw)));
    }
    if let Some(val) = html {
        let raw = if ctx.allow_stdin_dash && val == "-" { ctx.read_stdin_string()? } else { val };
        return Ok(Some(sanitize_and_guard_html(&raw)?));
    }
    if let Some(path) = html_file {
        require_non_empty_path(&path, "--html-file")?;
        let raw = read_text_source(ctx, &path)?;
        return Ok(Some(sanitize_and_guard_html(&raw)?));
    }
    if let Some(val) = text {
        let raw = if ctx.allow_stdin_dash && val == "-" { ctx.read_stdin_string()? } else { val };
        return Ok(Some(plain_text_to_note_html(&raw)));
    }
    Ok(None)
}

fn sanitize_and_guard_html(raw: &str) -> Result<String, CliError> {
    if is_salted_ciphertext(raw) {
        return Err(CliError::encrypted(
            "encrypted note ciphertext cannot be written via CLI",
        ));
    }
    let sanitized = sanitize_note_html(raw);
    if is_salted_ciphertext(&sanitized) {
        return Err(CliError::encrypted(
            "encrypted note ciphertext cannot be written via CLI",
        ));
    }
    if sanitized.trim().is_empty() {
        Ok("<div></div>".to_owned())
    } else {
        Ok(sanitized)
    }
}

pub(crate) fn read_text_source(ctx: &CliCtx, path: &str) -> Result<String, CliError> {
    use std::io::Read as _;
    if path == "-" {
        ctx.read_stdin_string()
    } else {
        let f = std::fs::File::open(path)
            .map_err(|e| CliError::runtime(format!("read '{path}': {e}")))?;
        let mut bytes = Vec::new();
        f.take((crate::MAX_CLI_TEXT_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| CliError::runtime(format!("read '{path}': {e}")))?;
        if bytes.len() > crate::MAX_CLI_TEXT_INPUT_BYTES {
            return Err(CliError::usage(format!(
                "file '{path}' exceeds {}-byte limit",
                crate::MAX_CLI_TEXT_INPUT_BYTES
            )));
        }
        String::from_utf8(bytes)
            .map_err(|e| CliError::runtime(format!("read '{path}': invalid UTF-8 ({e})")))
    }
}

pub(crate) fn validate_title(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("note title must not be empty"));
    }
    Ok(trimmed.chars().take(256).collect())
}

fn normalize_tags(raw: Vec<String>) -> Result<Vec<String>, CliError> {
    let mut out = Vec::new();
    for item in raw {
        let t = item.trim();
        if t.is_empty() {
            return Err(CliError::usage("tag must not be empty"));
        }
        if !out.iter().any(|x| x == t) {
            out.push(t.to_owned());
        }
    }
    Ok(out)
}

pub(crate) fn note_created_json(note: &Note) -> serde_json::Value {
    json!({
        "object_id": note.object_id,
        "parent_id": note.parent_id,
        "title": note.title,
        "brief": note.brief,
        "tags": note.tags,
        "ctime": note.ctime,
        "mtime": note.mtime,
        "ver": note.ver,
    })
}

fn parse_sort_by(raw: Option<&str>) -> Result<NoteSortBy, CliError> {
    match raw {
        None | Some("mtime") => Ok(NoteSortBy::Mtime),
        Some("ctime") => Ok(NoteSortBy::Ctime),
        Some("title") => Ok(NoteSortBy::Title),
        Some(other) => Err(CliError::usage(format!("invalid --sort: {other} (expected mtime|ctime|title)"))),
    }
}

fn parse_sort_dir(raw: Option<&str>) -> Result<SortDirection, CliError> {
    match raw {
        None | Some("desc") => Ok(SortDirection::Desc),
        Some("asc") => Ok(SortDirection::Asc),
        Some(other) => Err(CliError::usage(format!("invalid --dir: {other} (expected asc|desc)"))),
    }
}

pub(crate) fn parse_timestamp(raw: &str, end_of_day: bool) -> Result<i64, CliError> {
    let trimmed = raw.trim();
    if let Ok(epoch) = trimmed.parse::<i64>() {
        return Ok(epoch);
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.timestamp());
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        let time = if end_of_day {
            NaiveTime::from_hms_opt(23, 59, 59)
        } else {
            NaiveTime::from_hms_opt(0, 0, 0)
        }
        .expect("valid HMS");
        return Ok(date.and_time(time).and_utc().timestamp());
    }
    Err(CliError::usage(format!(
        "invalid date/timestamp '{raw}' (expected Unix epoch, YYYY-MM-DD, or RFC3339)"
    )))
}
