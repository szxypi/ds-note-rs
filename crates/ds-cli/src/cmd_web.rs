//! Single and batch webpage clipping and AI auto-organization CLI handler.

use crate::cmd_ai::{
    block_on_ai, build_new_cli_note, build_task_context, collect_tag_and_notebook_catalog,
    load_ai_client, map_ai_err, markdown_to_checked_html,
};
use crate::cmd_note::validate_title;
use crate::{Args, CliCtx, CliError, CliOutput};
use ds_ai::{
    AiTaskContext, WebFetchConfig, WebOrganizeDestination, WebOrganizeOptions,
    build_web_http_client, build_web_note_markdown, fetch_webpage_with_client,
    organize_webpage_with_context, parse_web_urls,
};
use ds_core::i18n::Locale;
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::PermissionLevel;
use ds_types::traits::NoteStore as _;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

pub(crate) fn handle_web(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "clip" => cmd_clip(ctx, args),
        other => Err(CliError::usage(format!("unknown web subcommand: {other}"))),
    }
}

fn cmd_clip(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let urls_file = args.take_opt("urls-file")?;
    let notebook_opt = args.take_opt("notebook")?;
    let auto_assign_flag = args.take_bool("auto-assign");
    let no_ai = args.take_bool("no-ai");
    let no_summary = args.take_bool("no-summary");
    let no_tags = args.take_bool("no-tags");
    let prompt_opt = args.take_opt("prompt")?;
    let lang_opt = args.take_opt("lang")?;

    let mut raw_parts: Vec<String> = args.pos.iter().skip(2).cloned().collect();
    let used_pos = args.pos.len();
    args.finish(used_pos)?;

    if notebook_opt.is_some() && auto_assign_flag {
        return Err(CliError::usage(
            "specify at most one of --notebook or --auto-assign",
        ));
    }

    if let Some(ref path) = urls_file {
        let text = crate::cmd_note::read_text_source(ctx, path)?;
        raw_parts.push(text);
    }

    if raw_parts.is_empty() {
        return Err(CliError::usage(
            "web clip requires at least one <url> or --urls-file <path|->",
        ));
    }

    let combined = raw_parts.join("\n");
    let parsed = parse_web_urls(&combined);
    if parsed.urls.is_empty() {
        return Err(CliError::usage(
            "no valid http/https URLs found in input",
        ));
    }

    let mut settings = ctx.store.load_settings()?;
    settings.sanitize();

    let fixed_nb = match notebook_opt {
        Some(ref nb_ref) => {
            let nb = ctx.resolve_notebook(nb_ref)?;
            CliCtx::ensure_writable_notebook(&nb)?;
            Some(nb)
        }
        None => None,
    };

    let (ai_client, ai_settings, task_ctx) = if no_ai {
        (None, settings.ai.clone(), AiTaskContext::from_settings(&settings.ai, Locale::parse_exact(&settings.locale)))
    } else {
        match load_ai_client(ctx) {
            Ok((loaded_settings, client)) => {
                let task_ctx = build_task_context(&loaded_settings, lang_opt.as_deref())?;
                (Some(client), loaded_settings.ai, task_ctx)
            }
            Err(err) if matches!(err.code, "AI_DISABLED" | "AI_NO_PROFILE") => {
                let app_loc = Locale::parse_exact(&settings.locale);
                (None, settings.ai.clone(), AiTaskContext::from_settings(&settings.ai, app_loc))
            }
            Err(err) => return Err(err),
        }
    };

    let use_ai = ai_client.is_some();
    let catalog = collect_tag_and_notebook_catalog(ctx)?;
    let destination = match &fixed_nb {
        Some(nb) => WebOrganizeDestination::Fixed(nb.object_id.clone()),
        None => WebOrganizeDestination::AutoAssign,
    };
    let options = WebOrganizeOptions {
        destination,
        include_summary: !no_summary,
        auto_tag: !no_tags,
        custom_instruction: prompt_opt
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        use_ai,
    };

    let fetch_cfg = WebFetchConfig::default();
    let http_client = build_web_http_client(&fetch_cfg).map_err(map_ai_err)?;
    let default_nb_id = ctx.default_notebook_id()?;
    let writable_notebooks = ctx.store.list_notebooks()?;
    let fetched_date = chrono::Local::now().format("%Y-%m-%d").to_string();
    let ui_locale = task_ctx.app_locale.unwrap_or(Locale::En);

    let urls = parsed.urls;
    let fetched_and_organized = block_on_ai(async move {
        let mut out = Vec::with_capacity(urls.len());
        for url in urls {
            let page = match fetch_webpage_with_client(&http_client, &url, &fetch_cfg).await {
                Ok(p) => p,
                Err(err) => {
                    out.push((url, Err(err.to_string())));
                    continue;
                }
            };
            let org = organize_webpage_with_context(
                ai_client.as_ref(),
                &ai_settings,
                &page,
                &catalog.tags,
                &catalog.notebooks,
                &options,
                &task_ctx,
            )
            .await;
            out.push((url, org.map_err(|e| e.to_string())));
        }
        out
    })?;

    let mut results: Vec<Value> = Vec::with_capacity(fetched_and_organized.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut save_failed = 0usize;

    for (url, res) in fetched_and_organized {
        match res {
            Err(err_msg) => {
                failed += 1;
                results.push(json!({
                    "url": url,
                    "ok": false,
                    "error": err_msg,
                }));
            }
            Ok(organized) => {
                let (dest_nb_id, fallback_nb) = if let Some(ref nb) = fixed_nb {
                    (nb.object_id.clone(), false)
                } else if let Some(ref suggested_id) = organized.suggested_notebook_id
                    && writable_notebooks.iter().any(|nb| {
                        &nb.object_id == suggested_id
                            && !nb.archive
                            && nb.perm == PermissionLevel::Rw
                            && !settings
                                .ai
                                .excluded_notebook_ids
                                .iter()
                                .any(|ex| ex == suggested_id)
                    })
                {
                    (suggested_id.clone(), false)
                } else {
                    (default_nb_id.clone(), true)
                };
                let dest_nb_title = writable_notebooks
                    .iter()
                    .find(|nb| nb.object_id == dest_nb_id)
                    .map(|nb| nb.title.clone())
                    .unwrap_or_else(|| dest_nb_id.to_string());

                let mut tags = Vec::new();
                if !no_tags {
                    let mut seen = HashSet::new();
                    for raw in organized.existing_tags.iter().chain(&organized.new_tags) {
                        let t = raw.trim().trim_start_matches('#').trim();
                        if !t.is_empty() && seen.insert(t.to_lowercase()) {
                            tags.push(t.to_owned());
                        }
                    }
                }

                let mut render_note = organized.clone();
                if no_summary {
                    render_note.summary.clear();
                    render_note.key_points.clear();
                }
                let md = build_web_note_markdown(&render_note, ui_locale, &fetched_date);
                let html = match markdown_to_checked_html(
                    &md,
                    "organized webpage forms encrypted ciphertext, which is forbidden via CLI",
                ) {
                    Ok(h) => h,
                    Err(err) => {
                        failed += 1;
                        results.push(json!({
                            "url": url,
                            "ok": false,
                            "error": err.message,
                        }));
                        continue;
                    }
                };
                let title = match validate_title(&organized.title) {
                    Ok(t) => t,
                    Err(_) => "Web Clip".to_owned(),
                };
                let note_id = ObjectId::mint_local(LocalPrefix::Note);
                let mut note = build_new_cli_note(
                    ctx,
                    note_id.clone(),
                    dest_nb_id.clone(),
                    title.clone(),
                    html,
                    tags.clone(),
                    BTreeMap::new(),
                );
                note.source_url = Some(organized.source_url.clone());

                match ctx.store.save_note(&note, ctx.enqueue_sync) {
                    Ok(()) => {
                        succeeded += 1;
                        results.push(json!({
                            "url": url,
                            "ok": true,
                            "note_id": note_id,
                            "title": title,
                            "source_url": organized.source_url,
                            "notebook_id": dest_nb_id,
                            "notebook_title": dest_nb_title,
                            "auto_assigned": fixed_nb.is_none(),
                            "used_fallback_notebook": fallback_nb,
                            "tags": tags,
                            "rationale": organized.rationale,
                            "ai_used": organized.ai_used,
                            "truncated": organized.truncated,
                        }));
                    }
                    Err(err) => {
                        failed += 1;
                        save_failed += 1;
                        results.push(json!({
                            "url": url,
                            "ok": false,
                            "error": err.to_string(),
                        }));
                    }
                }
            }
        }
    }

    if save_failed > 0 || (succeeded == 0 && failed > 0) {
        let mut reasons: Vec<String> = Vec::new();
        for r in &results {
            if let Some(msg) = r.get("error").and_then(Value::as_str) {
                reasons.push(msg.chars().take(200).collect());
            }
            if reasons.len() >= 5 {
                break;
            }
        }
        let detail = if reasons.is_empty() {
            String::new()
        } else {
            format!(" ({})", reasons.join("; "))
        };
        return Err(CliError {
            code: "WEB_CLIP_FAILED",
            message: format!(
                "web clip failed: {succeeded}/{} saved, {failed} failed{detail}",
                results.len()
            ),
            exit_code: 1,
        });
    }

    Ok(CliOutput::Json(json!({
        "results": results,
        "summary": {
            "total": results.len(),
            "succeeded": succeeded,
            "failed": failed,
            "duplicates_removed": parsed.duplicates_removed,
            "invalid_inputs": parsed.invalid,
        }
    })))
}
