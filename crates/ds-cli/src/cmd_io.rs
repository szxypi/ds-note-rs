//! Attachment, `.md`/`.html`/`.nsx` export/import, and DSM sync CLI handlers.

use crate::{Args, CliCtx, CliError, CliOutput, require_non_empty_path};
use ds_core::crypto::{is_encrypted_attachment_blob, is_salted_ciphertext};
use ds_core::export::{try_note_to_markdown, try_note_to_standalone_html};
use ds_core::nsx::{NsxExportBundle, export_nsx, import_nsx};
use ds_sync::api::SynoClient;
use ds_sync::engine::PullOutcome;
use ds_sync::recovery::{SyncRunOptions, SyncRunOutcome, SyncRunResult, sync_with_recovery};
use ds_sync::tls::{TofuCertVerifier, VaultPinStore};
use ds_types::StorageError;
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::{Attachment, NoteSortBy, SortDirection};
use ds_types::traits::{BlobStore as _, NoteStore as _, VaultStore as _};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

pub(crate) fn handle_attachment(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "list" => {
            let note_id = ObjectId::from(args.req_pos(2, "note-id")?);
            args.finish(3)?;
            let note = ctx.get_unencrypted_note(&note_id)?;
            let mut list = Vec::new();
            for a in note.attachments.values() {
                if !ctx.is_encrypted_attachment(a)? {
                    list.push(a);
                }
            }
            Ok(CliOutput::Json(
                json!({ "note_id": note.object_id, "attachments": list }),
            ))
        }
        "add" => {
            let note_id = ObjectId::from(args.req_pos(2, "note-id")?);
            let file_path = args.req_pos(3, "file-path")?.to_owned();
            let inline = args.take_bool("inline");
            args.finish(4)?;
            require_non_empty_path(&file_path, "<file-path>")?;

            let mut note = ctx.get_unencrypted_note(&note_id)?;
            ctx.ensure_editable_note(&note)?;
            let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());

            let src = Path::new(&file_path);
            let filename = src
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| CliError::usage(format!("invalid file name in path '{file_path}'")))?
                .to_owned();
            let lower = filename.to_ascii_lowercase();
            let ext = Path::new(&lower).extension().and_then(|s| s.to_str());
            let is_image = matches!(ext, Some("png" | "jpg" | "jpeg" | "gif" | "webp"));
            if inline && !is_image {
                return Err(CliError::usage(
                    "--inline is only supported for image attachments (png, jpg, jpeg, gif, webp)",
                ));
            }
            let sym_meta = std::fs::symlink_metadata(src)
                .map_err(|e| CliError::runtime(format!("inspect '{file_path}': {e}")))?;
            if sym_meta.file_type().is_symlink() {
                return Err(CliError::usage(format!(
                    "refusing symlink input path '{file_path}'"
                )));
            }
            if sym_meta.len() > crate::MAX_CLI_ATTACHMENT_BYTES {
                return Err(CliError::usage(format!(
                    "attachment '{file_path}' exceeds {}-byte limit",
                    crate::MAX_CLI_ATTACHMENT_BYTES
                )));
            }
            let file = File::open(src)
                .map_err(|e| CliError::runtime(format!("open '{file_path}': {e}")))?;
            let mut bytes = Vec::with_capacity(
                usize::try_from(sym_meta.len())
                    .unwrap_or(0)
                    .min(1024 * 1024),
            );
            file.take(crate::MAX_CLI_ATTACHMENT_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| CliError::runtime(format!("read '{file_path}': {e}")))?;
            if (bytes.len() as u64) > crate::MAX_CLI_ATTACHMENT_BYTES {
                return Err(CliError::usage(format!(
                    "attachment '{file_path}' exceeds {}-byte limit",
                    crate::MAX_CLI_ATTACHMENT_BYTES
                )));
            }
            if is_encrypted_attachment_blob(&bytes) {
                return Err(CliError::encrypted(
                    "encrypted attachment payload cannot be added via CLI",
                ));
            }

            let file_id = ObjectId::mint_local(LocalPrefix::File);
            let rel_path = ctx.blobs.put_attachment(&file_id, &bytes)?;
            let ref_id = is_image.then(|| file_id.as_str().to_owned());
            let (width, height) = if is_image {
                image::ImageReader::new(std::io::Cursor::new(&bytes))
                    .with_guessed_format()
                    .ok()
                    .and_then(|r| r.into_dimensions().ok())
                    .unwrap_or((800, 600))
            } else {
                (0, 0)
            };
            let mime_type = match ext {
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
                md5: ds_core::md5::md5_hex(&bytes),
                path: rel_path,
                filename: filename.clone(),
                size: bytes.len() as u64,
                width,
                height,
                mime_type: mime_type.to_owned(),
                ctime: chrono::Utc::now().timestamp(),
                ref_id: ref_id.clone(),
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            };
            note.attachments
                .insert(file_id.as_str().to_owned(), att.clone());
            if inline && let Some(ref key) = ref_id {
                let img_html = format!(
                    "<div><img class=\"syno-notestation-image-object\" ref=\"{}\" alt=\"{}\" /></div>",
                    escape_attr(key),
                    escape_attr(&filename)
                );
                if note.content.trim().is_empty() || note.content.trim() == "<div></div>" {
                    note.content = img_html;
                } else {
                    note.content.push_str(&img_html);
                }
                note.brief = ds_core::html_plain::extract_note_brief(&note.content, false);
            }
            note.mtime = chrono::Utc::now().timestamp();
            if let Err(e) = ctx.save_note_respecting_sync(&note, expected_ver.as_deref()) {
                let _ = ctx.blobs.delete_attachment(&file_id);
                return Err(e);
            }
            Ok(CliOutput::Json(json!(att)))
        }
        "get" => {
            let note_id = ObjectId::from(args.req_pos(2, "note-id")?);
            let fid_arg = args.req_pos(3, "file-id")?.to_owned();
            let out_path = args.take_req("out")?;
            args.finish(4)?;
            require_non_empty_path(&out_path, "--out")?;

            let note = ctx.get_unencrypted_note(&note_id)?;
            let att = note
                .attachments
                .values()
                .find(|a| {
                    a.file_id.as_str() == fid_arg
                        || a.remote_file_id.as_ref().map(ObjectId::as_str) == Some(fid_arg.as_str())
                })
                .ok_or_else(|| {
                    CliError::not_found(format!("attachment '{fid_arg}' on note '{note_id}'"))
                })?;
            if att.encrypt {
                return Err(CliError::encrypted(
                    "encrypted attachment cannot be exported via CLI",
                ));
            }
            let bytes = ctx.blobs.get_attachment(&att.file_id)?;
            if is_encrypted_attachment_blob(&bytes) {
                return Err(CliError::encrypted(
                    "encrypted attachment blob cannot be exported via CLI",
                ));
            }
            crate::reject_symlink_output(Path::new(&out_path))?;
            if let Some(parent) = Path::new(&out_path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
            {
                std::fs::create_dir_all(parent).map_err(|e| CliError::runtime(e.to_string()))?;
            }
            std::fs::write(&out_path, &bytes)
                .map_err(|e| CliError::runtime(format!("write '{out_path}': {e}")))?;
            Ok(CliOutput::Json(json!({
                "file_id": att.file_id,
                "filename": att.filename,
                "out": out_path,
                "bytes": bytes.len(),
            })))
        }
        "remove" => {
            let note_id = ObjectId::from(args.req_pos(2, "note-id")?);
            let fid_arg = args.req_pos(3, "file-id")?.to_owned();
            args.finish(4)?;

            let mut note = ctx.get_unencrypted_note(&note_id)?;
            ctx.ensure_editable_note(&note)?;
            let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
            let key = note
                .attachments
                .iter()
                .find(|(_, a)| {
                    a.file_id.as_str() == fid_arg
                        || a.remote_file_id.as_ref().map(ObjectId::as_str) == Some(fid_arg.as_str())
                })
                .map(|(k, _)| k.clone())
                .ok_or_else(|| {
                    CliError::not_found(format!("attachment '{fid_arg}' on note '{note_id}'"))
                })?;
            if ctx.is_encrypted_attachment(&note.attachments[&key])? {
                return Err(CliError::encrypted(
                    "encrypted attachment cannot be removed via CLI",
                ));
            }
            let removed = note.attachments.remove(&key).expect("found key");
            note.mtime = chrono::Utc::now().timestamp();
            ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
            let _ = ctx.blobs.delete_attachment(&removed.file_id);
            Ok(CliOutput::Json(
                json!({ "file_id": removed.file_id, "removed": true }),
            ))
        }
        other => Err(CliError::usage(format!(
            "unknown attachment subcommand: {other}"
        ))),
    }
}

pub(crate) fn handle_export(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "note" => {
            let id = ObjectId::from(args.req_pos(2, "note-id")?);
            let format = args.take_req("format")?;
            let out_opt = args.take_opt("out")?;
            args.finish(3)?;
            if !matches!(format.as_str(), "md" | "html") {
                return Err(CliError::usage(format!(
                    "invalid --format: {format} (expected md|html)"
                )));
            }
            if let Some(ref p) = out_opt {
                require_non_empty_path(p, "--out")?;
            }

            let note = ctx.get_unencrypted_note(&id)?;
            let rendered = match format.as_str() {
                "md" => {
                    try_note_to_markdown(&note).map_err(|e| CliError::encrypted(e.to_string()))?
                }
                "html" => {
                    let mut embedded = BTreeMap::new();
                    for att in note.attachments.values() {
                        if let Some(ref_id) = &att.ref_id
                            && !att.encrypt
                        {
                            match ctx.blobs.get_attachment(&att.file_id) {
                                Ok(bytes) if !is_encrypted_attachment_blob(&bytes) => {
                                    embedded.insert(ref_id.clone(), (att.mime_type.clone(), bytes));
                                }
                                Ok(_) | Err(StorageError::NotFound(_)) => {}
                                Err(e) => return Err(e.into()),
                            }
                        }
                    }
                    try_note_to_standalone_html(&note, &embedded)
                        .map_err(|e| CliError::encrypted(e.to_string()))?
                }
                _ => unreachable!(),
            };
            if let Some(out_path) = out_opt {
                crate::reject_symlink_output(Path::new(&out_path))?;
                if let Some(parent) = Path::new(&out_path)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| CliError::runtime(e.to_string()))?;
                }
                std::fs::write(&out_path, rendered.as_bytes())
                    .map_err(|e| CliError::runtime(format!("write '{out_path}': {e}")))?;
                Ok(CliOutput::Json(
                    json!({ "path": out_path, "bytes": rendered.len() }),
                ))
            } else {
                Ok(CliOutput::Raw(rendered))
            }
        }
        "nsx" => {
            let out_path = args.take_req("out")?;
            let include_todos = args.take_bool("include-todos");
            args.finish(2)?;
            require_non_empty_path(&out_path, "--out")?;
            crate::reject_symlink_output(Path::new(&out_path))?;
            let pre_encrypted_ids = ctx.store.encrypted_note_ids()?;
            let summaries =
                ctx.store
                    .list_notes(None, false, NoteSortBy::Mtime, SortDirection::Desc)?;
            let mut notes = Vec::new();
            let mut encrypted_note_ids = pre_encrypted_ids;
            let mut pre_skipped_encrypted = 0usize;
            for s in summaries {
                if s.encrypt
                    || encrypted_note_ids.contains(&s.object_id)
                    || is_salted_ciphertext(&s.brief)
                {
                    encrypted_note_ids.insert(s.object_id);
                    pre_skipped_encrypted += 1;
                    continue;
                }
                match ctx.store.get_note(&s.object_id) {
                    Ok(mut n) => {
                        if CliCtx::is_encrypted_note(&n) {
                            encrypted_note_ids.insert(n.object_id);
                            pre_skipped_encrypted += 1;
                        } else {
                            let mut clean_atts = BTreeMap::new();
                            for (k, att) in n.attachments {
                                if !ctx.is_encrypted_attachment(&att)? {
                                    clean_atts.insert(k, att);
                                }
                            }
                            n.attachments = clean_atts;
                            notes.push(n);
                        }
                    }
                    Err(StorageError::NotFound(_)) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let todos = if include_todos {
                let mut list = ctx.store.list_todos()?;
                for t in &mut list {
                    if let Some(ref nid) = t.note_id
                        && encrypted_note_ids.contains(nid)
                    {
                        t.note_id = None;
                    }
                }
                list
            } else {
                Vec::new()
            };
            let bundle = NsxExportBundle {
                notebooks: ctx.store.list_notebooks()?,
                notes,
                todos,
            };
            if let Some(parent) = Path::new(&out_path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
            {
                std::fs::create_dir_all(parent).map_err(|e| CliError::runtime(e.to_string()))?;
            }
            let file = File::create(&out_path)
                .map_err(|e| CliError::runtime(format!("create '{out_path}': {e}")))?;
            let blobs = ctx.blobs.clone();
            let stats = export_nsx(
                file,
                &bundle,
                &|fid| {
                    let bytes = blobs.get_attachment(fid)?;
                    if is_encrypted_attachment_blob(&bytes) {
                        return Err(StorageError::NotFound(
                            "encrypted attachment skipped".into(),
                        ));
                    }
                    Ok(bytes)
                },
                &mut |_| None,
            )
            .map_err(|e| {
                let _ = std::fs::remove_file(&out_path);
                CliError::runtime(e.to_string())
            })?;
            Ok(CliOutput::Json(json!({
                "path": out_path,
                "notebooks": stats.notebooks,
                "notes": stats.notes,
                "todos": stats.todos,
                "attachments": stats.attachments,
                "skipped_encrypted": stats.skipped_encrypted + pre_skipped_encrypted,
                "skipped_missing_blobs": stats.skipped_missing_blobs,
            })))
        }
        other => Err(CliError::usage(format!(
            "unknown export subcommand: {other}"
        ))),
    }
}

pub(crate) fn handle_import(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    if sub != "nsx" {
        return Err(CliError::usage(format!("unknown import subcommand: {sub}")));
    }
    let path = args.req_pos(2, "path")?.to_owned();
    args.finish(3)?;
    require_non_empty_path(&path, "<path>")?;

    let file = File::open(&path).map_err(|e| CliError::runtime(format!("open '{path}': {e}")))?;
    let mut imported = import_nsx(file).map_err(|e| CliError::runtime(e.to_string()))?;
    if imported.notes.iter().any(CliCtx::is_encrypted_note) {
        return Err(CliError::encrypted(
            "NSX archive contains encrypted notes, which cannot be imported via CLI",
        ));
    }
    if imported
        .notes
        .iter()
        .any(|n| n.attachments.values().any(|a| a.encrypt))
        || imported
            .file_blobs
            .values()
            .any(|bytes| is_encrypted_attachment_blob(bytes))
    {
        return Err(CliError::encrypted(
            "NSX archive contains encrypted attachments, which cannot be imported via CLI",
        ));
    }
    for note in &mut imported.notes {
        let sanitized = ds_core::html::sanitize_note_html(&note.content);
        if is_salted_ciphertext(&sanitized) {
            return Err(CliError::encrypted(
                "NSX archive contains encrypted notes, which cannot be imported via CLI",
            ));
        }
        note.content = if sanitized.trim().is_empty() {
            "<div></div>".to_owned()
        } else {
            sanitized
        };
        note.brief = ds_core::html_plain::extract_note_brief(&note.content, false);
    }

    let owner = ctx.owner_info();
    for nb in &mut imported.notebooks {
        if nb.owner.uid == 0 && nb.owner.display_name.is_empty() {
            nb.owner = owner.clone();
        }
    }
    for note in &mut imported.notes {
        if note.owner.uid == 0 && note.owner.display_name.is_empty() {
            note.owner = owner.clone();
        }
    }

    let mut written_fids: Vec<ObjectId> = Vec::new();
    let mut rel_paths: BTreeMap<ObjectId, String> = BTreeMap::new();
    for (file_id, bytes) in &imported.file_blobs {
        match ctx.blobs.put_attachment(file_id, bytes) {
            Ok(rel_path) => {
                written_fids.push(file_id.clone());
                rel_paths.insert(file_id.clone(), rel_path);
            }
            Err(e) => {
                for fid in &written_fids {
                    let _ = ctx.blobs.delete_attachment(fid);
                }
                return Err(e.into());
            }
        }
    }
    for note in &mut imported.notes {
        for att in note.attachments.values_mut() {
            if let Some(rel) = rel_paths.get(&att.file_id) {
                att.path = rel.clone();
            } else {
                att.path.clear();
            }
        }
    }

    let persist = || -> Result<(), CliError> {
        for nb in &imported.notebooks {
            ctx.store.save_notebook(nb, ctx.enqueue_sync)?;
        }
        for note in &imported.notes {
            ctx.store.save_note(note, ctx.enqueue_sync)?;
        }
        for todo in &imported.todos {
            ctx.store.save_todo(todo, ctx.enqueue_sync)?;
        }
        Ok(())
    };
    if let Err(e) = persist() {
        for fid in &written_fids {
            let _ = ctx.blobs.delete_attachment(fid);
        }
        return Err(e);
    }
    Ok(CliOutput::Json(json!({
        "notebooks": imported.notebooks.len(),
        "notes": imported.notes.len(),
        "todos": imported.todos.len(),
        "warnings": imported.warnings,
    })))
}

pub(crate) fn handle_sync(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "status" => {
            args.finish(2)?;
            let server = ctx.vault.load_server_info()?;
            let pending = ctx.store.list_pending_sync()?;
            Ok(CliOutput::Json(json!({
                "linked": server.is_some(),
                "server": server.map(|s| json!({
                    "host": s.host,
                    "username": s.username,
                    "uid": s.uid,
                    "quickconnect": s.quickconnect,
                })),
                "pending_count": pending.len(),
                "pending": pending,
            })))
        }
        "run" => {
            let force = args.take_bool("force");
            let max_push = args.take_usize("max-push")?.unwrap_or(1_000).min(10_000);
            args.finish(2)?;

            let info = ctx.vault.load_server_info()?.ok_or_else(|| {
                CliError::runtime("no Synology account linked; sign in using the desktop app first")
            })?;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| CliError::runtime(format!("tokio runtime: {e}")))?;

            let verifier = Arc::new(TofuCertVerifier::new(
                Arc::new(VaultPinStore(ctx.vault.clone())),
                None,
            ));
            let client = SynoClient::new(&info.host, verifier)
                .map_err(|e| CliError::runtime(e.to_string()))?;
            client.set_sid(Some(info.sid.clone()));
            client.set_did(info.did.clone());
            client.set_syno_token(info.syno_token.clone());
            if !info.username.is_empty() {
                client.set_username(Some(info.username.clone()));
            }

            if force {
                let _ = ctx.store.reset_sync_backoff();
            }
            let now = chrono::Utc::now().timestamp();
            let res = rt
                .block_on(sync_with_recovery(
                    &client,
                    &ctx.store,
                    ctx.blobs.as_ref(),
                    ctx.vault.as_ref(),
                    &info,
                    SyncRunOptions {
                        now_epoch: now,
                        max_push_steps: max_push,
                        force_retry: force,
                    },
                ))
                .map_err(|e| CliError::runtime(e.to_string()))?;

            Ok(CliOutput::Json(sync_run_result_json(ctx, &res)))
        }
        other => Err(CliError::usage(format!("unknown sync subcommand: {other}"))),
    }
}

fn sync_run_result_json(ctx: &CliCtx, res: &SyncRunResult) -> serde_json::Value {
    let pull = match &res.outcome {
        SyncRunOutcome::AuthRequired | SyncRunOutcome::OtpRequired => {
            json!({ "status": "auth_required" })
        }
        SyncRunOutcome::Busy => json!({ "status": "busy" }),
        _ => match &res.pull {
            PullOutcome::DeferredPendingPush => json!({ "status": "deferred_pending_push" }),
            PullOutcome::AuthRequired => json!({ "status": "auth_required" }),
            PullOutcome::Completed(stats) => json!({
                "status": "completed",
                "notebooks_seen": stats.notebooks_seen,
                "notes_seen": stats.notes_seen,
                "notes_fetched": stats.notes_fetched,
                "notes_skipped": stats.notes_skipped,
                "notes_deleted": stats.notes_deleted,
            }),
        },
    };
    let redact_conflict = |c: &ds_types::ConflictInfo| {
        let mut copy = c.clone();
        let redact = ctx.store.is_note_encrypted(&copy.note_id).unwrap_or(true)
            || is_salted_ciphertext(&copy.local_content)
            || is_salted_ciphertext(&copy.server_content);
        if redact {
            copy.local_content = "[REDACTED_ENCRYPTED]".to_owned();
            copy.server_content = "[REDACTED_ENCRYPTED]".to_owned();
        }
        copy
    };
    let conflicts: Vec<_> = res.conflicts.iter().map(redact_conflict).collect();
    let conflict = match &res.outcome {
        SyncRunOutcome::Conflict(c) => Some(redact_conflict(c)),
        _ => conflicts.first().cloned(),
    };
    let push_error = match &res.outcome {
        SyncRunOutcome::PushDeferred { error } | SyncRunOutcome::Offline { error } => {
            Some(error.as_str())
        }
        _ => None,
    };
    json!({
        "pushed_count": res.pushed_count,
        "remapped_count": res.remapped_ids.len(),
        "auto_merged_count": res.auto_merged_notes.len(),
        "remaining_pending": res.remaining_pending,
        "roamed_host": res.roamed_host,
        "busy": matches!(res.outcome, SyncRunOutcome::Busy),
        "offline": matches!(res.outcome, SyncRunOutcome::Offline { .. }),
        "otp_required": matches!(res.outcome, SyncRunOutcome::OtpRequired),
        "conflict": conflict,
        "conflicts": conflicts,
        "push_error": push_error,
        "pull": pull,
    })
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
