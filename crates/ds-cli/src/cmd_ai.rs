//! AI configuration, prompt management, single-note AI actions, and batch CLI handlers (`#16`).

use crate::cmd_note::{note_created_json, validate_title};
use crate::{Args, CliCtx, CliError, CliOutput, parse_bool_str};
use ds_ai::{
    AiClient, AiError, AiSmartQueryCatalog, AiTitleSummary, all_prompts, ensure_content_not_encrypted,
    ensure_note_ai_allowed, extract_todos, find_prompt, format_unified_diff, generate_title,
    has_api_key, natural_language_to_smart_query, prompts_for_scope, rewrite_text, run_note_prompt,
    save_api_key, suggest_tags_and_notebook, summarize_note, synthesize_notes,
    validate_endpoint_url,
};
use ds_core::crypto::is_salted_ciphertext;
use ds_core::export::html_to_markdown;
use ds_core::html_plain::{extract_note_brief, html_to_plain_text};
use ds_core::markdown::markdown_to_note_html;
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::{
    Note, NoteSortBy, PermissionLevel, SmartNotebook, SortDirection, Subtask, Todo,
};
use ds_types::traits::NoteStore as _;
use ds_types::{AiPromptScope, AiPromptTemplate, AiProviderKind, AiProviderProfile};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

pub(crate) fn handle_ai(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let sub = args.req_pos(1, "subcommand")?.to_owned();
    match sub.as_str() {
        "config" => handle_config(ctx, args),
        "prompt" => handle_prompt(ctx, args),
        "title" => cmd_title(ctx, args),
        "summarize" => cmd_summarize(ctx, args),
        "tag" => cmd_tag(ctx, args),
        "todos" => cmd_todos(ctx, args),
        "synthesize" => cmd_synthesize(ctx, args),
        "smart-query" => cmd_smart_query(ctx, args),
        "batch" => cmd_batch(ctx, args),
        "run" => cmd_run(ctx, args),
        other => Err(CliError::usage(format!("unknown ai subcommand: {other}"))),
    }
}

fn handle_config(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let action = args.req_pos(2, "action")?.to_owned();
    match action.as_str() {
        "show" => {
            args.finish(3)?;
            let mut settings = ctx.store.load_settings()?;
            settings.sanitize();
            let mut profiles = Vec::with_capacity(settings.ai.profiles.len());
            for p in &settings.ai.profiles {
                let stored_in_vault = has_api_key(ctx.vault.as_ref(), &p.id).map_err(map_ai_err)?;
                profiles.push(json!({
                    "id": p.id,
                    "name": p.name,
                    "kind": p.kind,
                    "base_url": p.base_url,
                    "model": p.model,
                    "temperature": p.temperature,
                    "max_tokens": p.max_tokens,
                    "timeout_secs": p.timeout_secs,
                    "local_only_compatible": p.local_only_compatible(),
                    "has_api_key": stored_in_vault,
                    "api_key": if stored_in_vault { Value::String("[REDACTED]".to_owned()) } else { Value::Null },
                }));
            }
            Ok(CliOutput::Json(json!({
                "enabled": settings.ai.enabled,
                "local_only": settings.ai.local_only,
                "active_profile_id": settings.ai.active_profile_id,
                "profiles": profiles,
                "excluded_notebook_ids": settings.ai.excluded_notebook_ids,
                "excluded_tags": settings.ai.excluded_tags,
                "custom_prompts_count": settings.ai.custom_prompts.len(),
            })))
        }
        "set-provider" => {
            let id = args.take_req("id")?.trim().to_owned();
            if id.is_empty() {
                return Err(CliError::usage("--id must not be empty"));
            }
            let kind_raw = args.take_req("kind")?;
            let kind = AiProviderKind::parse_loose(&kind_raw).ok_or_else(|| {
                CliError::usage(format!(
                    "invalid --kind '{kind_raw}' (expected openai|anthropic|gemini|ollama)"
                ))
            })?;
            let base_url = args.take_req("base-url")?.trim().to_owned();
            validate_endpoint_url(&base_url, false).map_err(map_ai_err)?;
            let model = args.take_req("model")?.trim().to_owned();
            if model.is_empty() {
                return Err(CliError::usage("--model must not be empty"));
            }
            let name = args
                .take_opt("name")?
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| id.clone());
            let api_key_direct = args.take_opt("api-key")?;
            let api_key_env = args.take_opt("api-key-env")?;
            let temperature = args
                .take_opt("temperature")?
                .map(|v| {
                    v.parse::<f32>()
                        .map_err(|_| CliError::usage(format!("invalid --temperature: {v}")))
                })
                .transpose()?;
            let max_tokens = args
                .take_opt("max-tokens")?
                .map(|v| {
                    v.parse::<u32>()
                        .map_err(|_| CliError::usage(format!("invalid --max-tokens: {v}")))
                })
                .transpose()?;
            let timeout_secs = args
                .take_opt("timeout-secs")?
                .map(|v| {
                    v.parse::<u64>()
                        .map_err(|_| CliError::usage(format!("invalid --timeout-secs: {v}")))
                })
                .transpose()?;
            let activate = args.take_bool("activate");
            args.finish(3)?;

            if api_key_direct.is_some() && api_key_env.is_some() {
                return Err(CliError::usage(
                    "specify at most one of --api-key or --api-key-env",
                ));
            }

            let resolved_secret = if let Some(key) = api_key_direct {
                let trimmed = key.trim().to_owned();
                if trimmed.is_empty() {
                    return Err(CliError::usage("--api-key must not be empty"));
                }
                Some(trimmed)
            } else if let Some(var_name) = api_key_env {
                let trimmed_var = var_name.trim();
                if trimmed_var.is_empty() {
                    return Err(CliError::usage("--api-key-env must not be empty"));
                }
                let val = std::env::var(trimmed_var).map_err(|_| {
                    CliError::usage(format!(
                        "environment variable '{trimmed_var}' is not set for --api-key-env"
                    ))
                })?;
                let trimmed = val.trim().to_owned();
                if trimmed.is_empty() {
                    return Err(CliError::usage(format!(
                        "environment variable '{trimmed_var}' is empty"
                    )));
                }
                Some(trimmed)
            } else {
                None
            };

            let mut settings = ctx.store.load_settings()?;
            settings.sanitize();

            let mut profile = settings
                .ai
                .find_profile(&id)
                .cloned()
                .unwrap_or_else(|| AiProviderProfile::default_for_kind(&id, &name, kind));
            profile.id = id.clone();
            profile.name = name;
            profile.kind = kind;
            profile.base_url = base_url;
            profile.model = model;
            if let Some(t) = temperature {
                profile.temperature = Some(t);
            }
            if let Some(m) = max_tokens {
                profile.max_tokens = Some(m);
            }
            if let Some(secs) = timeout_secs {
                profile.timeout_secs = secs;
            }
            profile.sanitize();

            if let Some(secret) = resolved_secret {
                save_api_key(ctx.vault.as_ref(), &profile.id, &secret).map_err(map_ai_err)?;
            }

            settings.ai.upsert_profile(profile.clone(), activate);
            settings.ai.enabled = true;
            settings.sanitize();
            ctx.store.save_settings(&settings)?;

            let stored_in_vault =
                has_api_key(ctx.vault.as_ref(), &profile.id).map_err(map_ai_err)?;
            Ok(CliOutput::Json(json!({
                "enabled": settings.ai.enabled,
                "local_only": settings.ai.local_only,
                "active_profile_id": settings.ai.active_profile_id,
                "profile": {
                    "id": profile.id,
                    "name": profile.name,
                    "kind": profile.kind,
                    "base_url": profile.base_url,
                    "model": profile.model,
                    "temperature": profile.temperature,
                    "max_tokens": profile.max_tokens,
                    "timeout_secs": profile.timeout_secs,
                    "local_only_compatible": profile.local_only_compatible(),
                    "has_api_key": stored_in_vault,
                    "api_key": if stored_in_vault { Value::String("[REDACTED]".to_owned()) } else { Value::Null },
                }
            })))
        }
        "set-local-only" => {
            let raw = args.req_pos(3, "true|false")?.to_owned();
            args.finish(4)?;
            let value = parse_bool_str(&raw, "local-only")?;
            let mut settings = ctx.store.load_settings()?;
            settings.sanitize();
            settings.ai.local_only = value;
            ctx.store.save_settings(&settings)?;
            Ok(CliOutput::Json(json!({ "local_only": settings.ai.local_only })))
        }
        "test" => {
            let profile_opt = args.take_opt("profile")?;
            args.finish(3)?;
            let mut settings = ctx.store.load_settings()?;
            settings.sanitize();
            let profile = match profile_opt {
                Some(ref pid) => settings
                    .ai
                    .find_profile(pid)
                    .cloned()
                    .ok_or_else(|| CliError::not_found(format!("AI profile '{pid}'")))?,
                None => settings
                    .ai
                    .active_profile()
                    .cloned()
                    .ok_or_else(|| map_ai_err(AiError::NoActiveProfile))?,
            };
            let client = AiClient::from_profile_with_vault(
                profile,
                settings.ai.local_only,
                Some(ctx.vault.as_ref()),
            )
            .map_err(map_ai_err)?;
            let res = block_on_ai(client.test_connection())?.map_err(map_ai_err)?;
            Ok(CliOutput::Json(json!(res)))
        }
        other => Err(CliError::usage(format!("unknown ai config action: {other}"))),
    }
}

fn handle_prompt(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let action = args.req_pos(2, "action")?.to_owned();
    match action.as_str() {
        "list" => {
            let scope_opt = args
                .take_opt("scope")?
                .as_deref()
                .map(parse_prompt_scope)
                .transpose()?;
            args.finish(3)?;
            let mut settings = ctx.store.load_settings()?;
            settings.sanitize();
            let prompts = match scope_opt {
                Some(scope) => prompts_for_scope(&settings.ai, scope),
                None => all_prompts(&settings.ai),
            };
            Ok(CliOutput::Json(json!({ "prompts": prompts })))
        }
        "add" => {
            let (id, used_pos) = if let Some(pos_id) = args.pos.get(3).cloned() {
                if args.take_opt("id")?.is_some() {
                    return Err(CliError::usage("specify prompt id either positionally or via --id, not both"));
                }
                (pos_id, 4)
            } else {
                (args.take_req("id")?, 3)
            };
            let id = id.trim().to_owned();
            if id.is_empty() {
                return Err(CliError::usage("prompt id must not be empty"));
            }
            let template = args.take_req("template")?;
            if template.trim().is_empty() {
                return Err(CliError::usage("--template must not be empty"));
            }
            ensure_content_not_encrypted(&template).map_err(map_ai_err)?;
            let name = args
                .take_opt("name")?
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| id.clone());
            let system_prompt = args.take_opt("system")?.unwrap_or_default();
            ensure_content_not_encrypted(&system_prompt).map_err(map_ai_err)?;
            let description = args.take_opt("description")?.unwrap_or_default();
            let scope = args
                .take_opt("scope")?
                .as_deref()
                .map(parse_prompt_scope)
                .transpose()?
                .unwrap_or_default();
            args.finish(used_pos)?;

            let mut prompt = AiPromptTemplate {
                id,
                name,
                description,
                system_prompt,
                user_template: template,
                scope,
                builtin: false,
            };
            prompt.sanitize();

            let mut settings = ctx.store.load_settings()?;
            settings.sanitize();
            settings.ai.upsert_custom_prompt(prompt.clone());
            settings.sanitize();
            ctx.store.save_settings(&settings)?;
            Ok(CliOutput::Json(json!(prompt)))
        }
        "delete" => {
            let (id, used_pos) = if let Some(pos_id) = args.pos.get(3).cloned() {
                if args.take_opt("id")?.is_some() {
                    return Err(CliError::usage("specify prompt id either positionally or via --id, not both"));
                }
                (pos_id, 4)
            } else {
                (args.take_req("id")?, 3)
            };
            args.finish(used_pos)?;
            let mut settings = ctx.store.load_settings()?;
            settings.sanitize();
            if !settings.ai.remove_custom_prompt(id.trim()) {
                return Err(CliError::not_found(format!(
                    "custom prompt '{}' (built-in prompts cannot be deleted)",
                    id.trim()
                )));
            }
            ctx.store.save_settings(&settings)?;
            Ok(CliOutput::Json(json!({ "id": id.trim(), "deleted": true })))
        }
        other => Err(CliError::usage(format!("unknown ai prompt action: {other}"))),
    }
}

fn cmd_title(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let apply = args.take_bool("apply");
    args.finish(3)?;

    let mut note = ctx.get_unencrypted_note(&id)?;
    if apply {
        ctx.ensure_editable_note(&note)?;
    }
    let (settings, client) = load_ai_client(ctx)?;
    ensure_note_ai_allowed(&note, &settings.ai).map_err(map_ai_err)?;

    let previous_title = note.title.clone();
    let suggested = block_on_ai(generate_title(&client, &settings.ai, &note))?.map_err(map_ai_err)?;
    let validated = validate_title(&suggested)?;

    if apply {
        let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
        note.title = validated.clone();
        note.mtime = chrono::Utc::now().timestamp();
        ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
    }

    Ok(CliOutput::Json(json!({
        "note_id": note.object_id,
        "previous_title": previous_title,
        "suggested_title": validated,
        "applied": apply,
    })))
}

fn cmd_summarize(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let prepend = args.take_bool("prepend");
    args.finish(3)?;

    let mut note = ctx.get_unencrypted_note(&id)?;
    if prepend {
        ctx.ensure_editable_note(&note)?;
    }
    let (settings, client) = load_ai_client(ctx)?;
    ensure_note_ai_allowed(&note, &settings.ai).map_err(map_ai_err)?;

    let summary = block_on_ai(summarize_note(&client, &settings.ai, &note))?.map_err(map_ai_err)?;
    if prepend {
        apply_prepended_summary(ctx, &mut note, &summary)?;
    }

    Ok(CliOutput::Json(json!({
        "note_id": note.object_id,
        "title": summary.title,
        "summary": summary.summary,
        "key_points": summary.key_points,
        "prepended": prepend,
    })))
}

fn cmd_tag(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let apply = args.take_bool("apply");
    let move_notebook = args.take_bool("move-notebook");
    args.finish(3)?;
    if move_notebook && !apply {
        return Err(CliError::usage("--move-notebook requires --apply"));
    }

    let mut note = ctx.get_unencrypted_note(&id)?;
    if apply {
        ctx.ensure_editable_note(&note)?;
    }
    let (settings, client) = load_ai_client(ctx)?;
    ensure_note_ai_allowed(&note, &settings.ai).map_err(map_ai_err)?;

    let catalog = collect_tag_and_notebook_catalog(ctx)?;
    let suggestion = block_on_ai(suggest_tags_and_notebook(
        &client,
        &settings.ai,
        &note,
        &catalog.tags,
        &catalog.notebooks,
    ))?
    .map_err(map_ai_err)?;

    let mut moved_notebook = false;
    if apply {
        let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
        merge_suggested_tags(&mut note, &suggestion.existing_tags, &suggestion.new_tags);
        if move_notebook
            && let Some(ref target_nb_id) = suggestion.suggested_notebook_id
            && target_nb_id != &note.parent_id
        {
            let target_nb = ctx.resolve_notebook(target_nb_id.as_str())?;
            CliCtx::ensure_writable_notebook(&target_nb)?;
            note.parent_id = target_nb.object_id;
            moved_notebook = true;
        }
        note.mtime = chrono::Utc::now().timestamp();
        ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
    }

    Ok(CliOutput::Json(json!({
        "note_id": note.object_id,
        "existing_tags": suggestion.existing_tags,
        "new_tags": suggestion.new_tags,
        "suggested_notebook_id": suggestion.suggested_notebook_id,
        "suggested_notebook_title": suggestion.suggested_notebook_title,
        "rationale": suggestion.rationale,
        "applied": apply,
        "moved_notebook": moved_notebook,
        "tags": note.tags,
        "parent_id": note.parent_id,
    })))
}

fn cmd_todos(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let apply = args.take_bool("apply");
    args.finish(3)?;

    let note = ctx.get_unencrypted_note(&id)?;
    let (settings, client) = load_ai_client(ctx)?;
    ensure_note_ai_allowed(&note, &settings.ai).map_err(map_ai_err)?;

    let today_utc = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let extracted =
        block_on_ai(extract_todos(&client, &settings.ai, &note, &today_utc))?.map_err(map_ai_err)?;

    let created_todos = if apply {
        persist_extracted_todos(ctx, &note.object_id, &extracted)?
    } else {
        Vec::new()
    };

    Ok(CliOutput::Json(json!({
        "note_id": note.object_id,
        "extracted": extracted,
        "applied": apply,
        "created_todos": created_todos,
    })))
}

fn cmd_synthesize(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let note_ids = args.take_multi("note");
    let notebook_opt = args.take_opt("notebook")?;
    let prompt_opt = args.take_opt("prompt")?;
    let title_override = args.take_opt("title")?;
    let apply = args.take_bool("apply");
    args.finish(2)?;

    if note_ids.is_empty() {
        return Err(CliError::usage(
            "synthesize requires at least one --note <id>",
        ));
    }

    let mut notes = Vec::with_capacity(note_ids.len());
    for raw_id in &note_ids {
        notes.push(ctx.get_unencrypted_note(&ObjectId::from(raw_id.as_str()))?);
    }
    let (settings, client) = load_ai_client(ctx)?;
    for note in &notes {
        ensure_note_ai_allowed(note, &settings.ai).map_err(map_ai_err)?;
    }

    let dest_nb_id = match notebook_opt {
        Some(ref nb_ref) => {
            let nb = ctx.resolve_notebook(nb_ref)?;
            if apply {
                CliCtx::ensure_writable_notebook(&nb)?;
            }
            Some(nb.object_id)
        }
        None if apply => Some(ctx.default_notebook_id()?),
        None => None,
    };

    let custom_instruction = prompt_opt.map(|raw| {
        if let Some(tpl) = find_prompt(&settings.ai, &raw) {
            if tpl.system_prompt.is_empty() {
                tpl.user_template
            } else {
                format!("{}\n\n{}", tpl.system_prompt, tpl.user_template)
            }
        } else {
            raw
        }
    });

    let draft = block_on_ai(synthesize_notes(
        &client,
        &settings.ai,
        &notes,
        custom_instruction.as_deref(),
    ))?
    .map_err(map_ai_err)?;

    let final_title = match title_override {
        Some(t) => validate_title(&t)?,
        None => validate_title(&draft.title)?,
    };

    let created_note = if apply {
        let html = markdown_to_note_html(&draft.markdown);
        if is_salted_ciphertext(&html) {
            return Err(CliError::encrypted(
                "synthesized content forms encrypted ciphertext, which is forbidden via CLI",
            ));
        }
        let now = chrono::Utc::now().timestamp();
        let new_note = Note {
            object_id: ObjectId::mint_local(LocalPrefix::Note),
            remote_object_id: None,
            parent_id: dest_nb_id.expect("resolved when apply=true"),
            title: final_title.clone(),
            brief: extract_note_brief(&html, false),
            content: html,
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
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
            tags: draft.suggested_tags.clone(),
            attachments: BTreeMap::new(),
        };
        ctx.store.save_note(&new_note, ctx.enqueue_sync)?;
        Some(note_created_json(&new_note))
    } else {
        None
    };

    Ok(CliOutput::Json(json!({
        "source_note_ids": note_ids,
        "title": final_title,
        "markdown": draft.markdown,
        "suggested_tags": draft.suggested_tags,
        "applied": apply,
        "created_note": created_note,
    })))
}

fn cmd_smart_query(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let nl = args.req_pos(2, "natural-language")?.to_owned();
    let title_override = args.take_opt("title")?;
    let save = args.take_bool("save");
    args.finish(3)?;

    ensure_content_not_encrypted(&nl).map_err(map_ai_err)?;
    let (_, client) = load_ai_client(ctx)?;

    let notebooks = ctx.store.list_notebooks()?;
    let mut stack_set = BTreeSet::new();
    let mut nb_pairs = Vec::with_capacity(notebooks.len());
    for nb in notebooks {
        if let Some(ref st) = nb.stack {
            let trimmed = st.trim();
            if !trimmed.is_empty() {
                stack_set.insert(trimmed.to_owned());
            }
        }
        nb_pairs.push((nb.object_id, nb.title));
    }
    let tags = ctx
        .store
        .list_tags()?
        .into_iter()
        .map(|t| t.title)
        .collect();
    let catalog = AiSmartQueryCatalog {
        notebooks: nb_pairs,
        tags,
        stacks: stack_set.into_iter().collect(),
    };

    let now = chrono::Utc::now().timestamp();
    let mut draft =
        block_on_ai(natural_language_to_smart_query(&client, &nl, now, &catalog))?
            .map_err(map_ai_err)?;

    if draft.query.encrypt == Some(true) {
        return Err(CliError::encrypted(
            "encrypted notes cannot be queried via smart notebooks in CLI",
        ));
    }
    draft.query.encrypt = Some(false);

    let mut raw_matches = ctx.store.search_notes(&draft.query)?;
    if !draft.query.include_archive {
        let archived_nbs = ctx.archived_notebook_ids()?;
        if !archived_nbs.is_empty() {
            raw_matches.retain(|n| !archived_nbs.contains(&n.parent_id));
        }
    }
    let matched_notes = ctx.filter_unencrypted_summaries(raw_matches)?;

    let final_title = match title_override {
        Some(t) => validate_title(&t)?,
        None => validate_title(&draft.title)?,
    };

    let saved_smart = if save {
        let query_json =
            serde_json::to_string(&draft.query).map_err(|e| CliError::runtime(e.to_string()))?;
        let smart = SmartNotebook {
            object_id: ObjectId::mint_local(LocalPrefix::SmartNotebook),
            remote_object_id: None,
            title: final_title.clone(),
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
        Some(smart)
    } else {
        None
    };

    Ok(CliOutput::Json(json!({
        "title": final_title,
        "explanation": draft.explanation,
        "query": draft.query,
        "matched_total": matched_notes.len(),
        "matched_notes": matched_notes,
        "saved": save,
        "smart_notebook": saved_smart,
    })))
}

fn cmd_batch(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let action = args.take_req("action")?;
    if !matches!(action.as_str(), "title" | "summarize" | "tag" | "todos") {
        return Err(CliError::usage(format!(
            "invalid --action '{action}' (expected title|summarize|tag|todos)"
        )));
    }
    let notebook = args.take_opt("notebook")?;
    let tag = args.take_opt("tag")?;
    let include_subtags = args.take_bool("include-subtags");
    let limit = args.take_usize("limit")?;
    let apply = args.take_bool("apply");
    args.finish(2)?;

    let (settings, client) = load_ai_client(ctx)?;

    let mut summaries = if let Some(ref nb_ref) = notebook {
        let nb = ctx.resolve_notebook(nb_ref)?;
        ctx.store
            .list_notes(Some(&nb.object_id), false, NoteSortBy::Mtime, SortDirection::Desc)?
    } else {
        let mut all = ctx
            .store
            .list_all_notes(false, false, NoteSortBy::Mtime, SortDirection::Desc)?;
        let archived_nbs = ctx.archived_notebook_ids()?;
        if !archived_nbs.is_empty() {
            all.retain(|n| !archived_nbs.contains(&n.parent_id));
        }
        all
    };

    if let Some(ref tag_filter) = tag {
        let prefix = format!("{tag_filter}/");
        summaries.retain(|n| {
            n.tags
                .iter()
                .any(|t| t == tag_filter || (include_subtags && t.starts_with(&prefix)))
        });
    }

    let encrypted_ids = ctx.store.encrypted_note_ids()?;
    let total_candidates = summaries.len();
    let mut skipped_encrypted = 0usize;
    let mut skipped_excluded = 0usize;
    let mut processed = 0usize;
    let mut failed = 0usize;
    let mut results = Vec::new();

    let tag_catalog = if action == "tag" {
        collect_tag_and_notebook_catalog(ctx)?
    } else {
        TagNotebookCatalog::default()
    };
    let today_utc = chrono::Utc::now().format("%Y-%m-%d").to_string();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CliError::runtime(format!("tokio runtime: {e}")))?;

    let mut eligible_notes = Vec::new();
    for summary in summaries {
        if summary.encrypt
            || is_salted_ciphertext(&summary.brief)
            || encrypted_ids.contains(&summary.object_id)
        {
            skipped_encrypted += 1;
            continue;
        }
        let note = match ctx.store.get_note(&summary.object_id) {
            Ok(n) => n,
            Err(ds_types::StorageError::NotFound(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        if CliCtx::is_encrypted_note(&note) {
            skipped_encrypted += 1;
            continue;
        }
        if let Err(err) = ensure_note_ai_allowed(&note, &settings.ai) {
            if matches!(err, AiError::EncryptedNoteForbidden) {
                skipped_encrypted += 1;
            } else {
                skipped_excluded += 1;
                results.push(json!({
                    "note_id": note.object_id,
                    "title": note.title,
                    "status": "skipped_excluded",
                    "reason": err.to_string(),
                }));
            }
            continue;
        }
        eligible_notes.push(note);
    }

    if let Some(max_n) = limit {
        eligible_notes.truncate(max_n);
    }

    for mut note in eligible_notes {
        if apply && action != "todos"
            && let Err(e) = ctx.ensure_editable_note(&note)
        {
            failed += 1;
            results.push(json!({
                "note_id": note.object_id,
                "title": note.title,
                "status": "error",
                "error": { "code": e.code, "message": e.message },
            }));
            continue;
        }

        let item_res: Result<Value, CliError> = match action.as_str() {
            "title" => {
                let prev = note.title.clone();
                rt.block_on(generate_title(&client, &settings.ai, &note))
                    .map_err(map_ai_err)
                    .and_then(|suggested| {
                        let validated = validate_title(&suggested)?;
                        if apply {
                            let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
                            note.title = validated.clone();
                            note.mtime = chrono::Utc::now().timestamp();
                            ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
                        }
                        Ok(json!({
                            "previous_title": prev,
                            "suggested_title": validated,
                            "applied": apply,
                        }))
                    })
            }
            "summarize" => rt
                .block_on(summarize_note(&client, &settings.ai, &note))
                .map_err(map_ai_err)
                .and_then(|summary| {
                    if apply {
                        apply_prepended_summary(ctx, &mut note, &summary)?;
                    }
                    Ok(json!({
                        "title": summary.title,
                        "summary": summary.summary,
                        "key_points": summary.key_points,
                        "applied": apply,
                    }))
                }),
            "tag" => rt
                .block_on(suggest_tags_and_notebook(
                    &client,
                    &settings.ai,
                    &note,
                    &tag_catalog.tags,
                    &tag_catalog.notebooks,
                ))
                .map_err(map_ai_err)
                .and_then(|suggestion| {
                    if apply {
                        let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
                        merge_suggested_tags(
                            &mut note,
                            &suggestion.existing_tags,
                            &suggestion.new_tags,
                        );
                        note.mtime = chrono::Utc::now().timestamp();
                        ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
                    }
                    Ok(json!({
                        "existing_tags": suggestion.existing_tags,
                        "new_tags": suggestion.new_tags,
                        "suggested_notebook_id": suggestion.suggested_notebook_id,
                        "suggested_notebook_title": suggestion.suggested_notebook_title,
                        "tags": note.tags,
                        "applied": apply,
                    }))
                }),
            "todos" => rt
                .block_on(extract_todos(&client, &settings.ai, &note, &today_utc))
                .map_err(map_ai_err)
                .and_then(|extracted| {
                    let created = if apply {
                        persist_extracted_todos(ctx, &note.object_id, &extracted)?
                    } else {
                        Vec::new()
                    };
                    Ok(json!({
                        "extracted": extracted,
                        "created_count": created.len(),
                        "applied": apply,
                    }))
                }),
            _ => unreachable!(),
        };

        match item_res {
            Ok(payload) => {
                processed += 1;
                results.push(json!({
                    "note_id": note.object_id,
                    "title": note.title,
                    "status": "ok",
                    "result": payload,
                }));
            }
            Err(e) => {
                failed += 1;
                results.push(json!({
                    "note_id": note.object_id,
                    "title": note.title,
                    "status": "error",
                    "error": { "code": e.code, "message": e.message },
                }));
            }
        }
    }

    Ok(CliOutput::Json(json!({
        "action": action,
        "apply": apply,
        "total_candidates": total_candidates,
        "processed": processed,
        "failed": failed,
        "skipped_encrypted": skipped_encrypted,
        "skipped_excluded": skipped_excluded,
        "results": results,
    })))
}

fn cmd_run(ctx: &CliCtx, args: &mut Args) -> Result<CliOutput, CliError> {
    let id = ObjectId::from(args.req_pos(2, "note-id")?);
    let prompt_arg = args.take_req("prompt")?;
    let apply = args.take_bool("apply");
    args.finish(3)?;

    ensure_content_not_encrypted(&prompt_arg).map_err(map_ai_err)?;
    let mut note = ctx.get_unencrypted_note(&id)?;
    if apply {
        ctx.ensure_editable_note(&note)?;
    }
    let (settings, client) = load_ai_client(ctx)?;
    ensure_note_ai_allowed(&note, &settings.ai).map_err(map_ai_err)?;

    let (prompt_label, rewrite) = if let Some(tpl) = find_prompt(&settings.ai, &prompt_arg) {
        let label = tpl.id.clone();
        let res = block_on_ai(run_note_prompt(&client, &settings.ai, &note, &tpl))?
            .map_err(map_ai_err)?;
        (label, res)
    } else {
        let md = {
            let converted = html_to_markdown(&note.content);
            if converted.trim().is_empty() {
                html_to_plain_text(&note.content)
            } else {
                converted
            }
        };
        let res = block_on_ai(rewrite_text(
            &client,
            &prompt_arg,
            md.trim(),
            Some(&note.title),
        ))?
        .map_err(map_ai_err)?;
        ("adhoc".to_owned(), res)
    };

    let unified_diff = format_unified_diff(&rewrite.diff);

    if apply {
        let html = markdown_to_note_html(&rewrite.proposed);
        if is_salted_ciphertext(&html) {
            return Err(CliError::encrypted(
                "AI output forms encrypted ciphertext, which is forbidden via CLI",
            ));
        }
        let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
        note.content = html;
        note.brief = extract_note_brief(&note.content, false);
        note.empty = false;
        note.mtime = chrono::Utc::now().timestamp();
        ctx.save_note_respecting_sync(&note, expected_ver.as_deref())?;
    }

    Ok(CliOutput::Json(json!({
        "note_id": note.object_id,
        "prompt": prompt_label,
        "original": rewrite.original,
        "proposed": rewrite.proposed,
        "diff": rewrite.diff,
        "diff_summary": rewrite.summary,
        "unified_diff": unified_diff,
        "applied": apply,
    })))
}

fn load_ai_client(ctx: &CliCtx) -> Result<(ds_types::UserSetting, AiClient), CliError> {
    let mut settings = ctx.store.load_settings()?;
    settings.sanitize();
    let client = AiClient::from_settings(&settings.ai, Some(ctx.vault.as_ref()))
        .map_err(map_ai_err)?;
    Ok((settings, client))
}

fn block_on_ai<F: std::future::Future>(fut: F) -> Result<F::Output, CliError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CliError::runtime(format!("tokio runtime: {e}")))?;
    Ok(rt.block_on(fut))
}

fn apply_prepended_summary(
    ctx: &CliCtx,
    note: &mut Note,
    summary: &AiTitleSummary,
) -> Result<(), CliError> {
    let mut md = format!("> **TL;DR**: {}", summary.summary.trim());
    if !summary.key_points.is_empty() {
        md.push_str("\n>");
        for point in &summary.key_points {
            let trimmed = point.trim();
            if !trimmed.is_empty() {
                let _ = write!(md, "\n> - {trimmed}");
            }
        }
    }
    md.push_str("\n\n---\n");
    let prefix_html = markdown_to_note_html(&md);
    if is_salted_ciphertext(&prefix_html) {
        return Err(CliError::encrypted(
            "AI summary forms encrypted ciphertext, which is forbidden via CLI",
        ));
    }

    let expected_ver = (!note.ver.is_empty()).then(|| note.ver.clone());
    let cur = note.content.trim();
    if cur.is_empty() || cur == "<div></div>" {
        note.content = prefix_html;
    } else {
        note.content = format!("{prefix_html}{}", note.content);
    }
    if CliCtx::is_encrypted_note(note) {
        return Err(CliError::encrypted(
            "prepended summary forms encrypted ciphertext, which is forbidden via CLI",
        ));
    }
    note.brief = extract_note_brief(&note.content, false);
    note.empty = false;
    note.mtime = chrono::Utc::now().timestamp();
    ctx.save_note_respecting_sync(note, expected_ver.as_deref())
}

#[derive(Default)]
struct TagNotebookCatalog {
    tags: Vec<String>,
    notebooks: Vec<(ObjectId, String)>,
}

fn collect_tag_and_notebook_catalog(ctx: &CliCtx) -> Result<TagNotebookCatalog, CliError> {
    let tags = ctx
        .store
        .list_tags()?
        .into_iter()
        .map(|t| t.title)
        .collect();
    let notebooks = ctx
        .store
        .list_notebooks()?
        .into_iter()
        .filter(|nb| !nb.archive && nb.perm == PermissionLevel::Rw)
        .map(|nb| (nb.object_id, nb.title))
        .collect();
    Ok(TagNotebookCatalog { tags, notebooks })
}

fn merge_suggested_tags(note: &mut Note, existing: &[String], new_tags: &[String]) {
    for t in existing.iter().chain(new_tags.iter()) {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !note.tags.iter().any(|cur| cur == trimmed) {
            note.tags.push(trimmed.to_owned());
        }
    }
}

fn persist_extracted_todos(
    ctx: &CliCtx,
    note_id: &ObjectId,
    extracted: &[ds_ai::AiExtractedTodo],
) -> Result<Vec<Todo>, CliError> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut created = Vec::with_capacity(extracted.len());
    for (idx, item) in extracted.iter().enumerate() {
        let subtasks: Vec<Subtask> = item
            .subtasks
            .iter()
            .enumerate()
            .filter_map(|(sidx, raw)| {
                let title = raw.trim();
                (!title.is_empty()).then(|| Subtask {
                    id: format!("sub_{}_{}_{}", idx + 1, sidx + 1, now_ms),
                    title: title.to_owned(),
                    done: false,
                })
            })
            .collect();
        let todo = Todo {
            object_id: ObjectId::mint_local(LocalPrefix::Todo),
            remote_object_id: None,
            title: item.title.clone(),
            done: false,
            due_date: item.due_date.filter(|&ts| ts > 0),
            priority: item.priority,
            reminder_offset: None,
            note_id: Some(note_id.clone()),
            new_add: true,
            star: false,
            parent_id: None,
            comment: item.comment.clone(),
            subtasks,
        };
        ctx.store.save_todo(&todo, ctx.enqueue_sync)?;
        created.push(todo);
    }
    Ok(created)
}

fn parse_prompt_scope(raw: &str) -> Result<AiPromptScope, CliError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "selection" => Ok(AiPromptScope::Selection),
        "note" => Ok(AiPromptScope::Note),
        "multi_note" | "multi-note" | "multinote" => Ok(AiPromptScope::MultiNote),
        "any" => Ok(AiPromptScope::Any),
        _ => Err(CliError::usage(format!(
            "invalid --scope '{raw}' (expected selection|note|multi_note|any)"
        ))),
    }
}

fn map_ai_err(err: AiError) -> CliError {
    match err {
        AiError::EncryptedNoteForbidden => CliError::encrypted(err.to_string()),
        AiError::PromptNotFound(id) => CliError::not_found(format!("prompt template '{id}'")),
        AiError::InvalidConfig(msg) | AiError::InvalidInput(msg) => CliError::usage(msg),
        AiError::LocalOnlyBlocked { .. } => CliError {
            code: "LOCAL_ONLY_BLOCKED",
            message: err.to_string(),
            exit_code: 1,
        },
        AiError::Disabled => CliError {
            code: "AI_DISABLED",
            message: err.to_string(),
            exit_code: 1,
        },
        AiError::NoActiveProfile => CliError {
            code: "AI_NO_PROFILE",
            message: err.to_string(),
            exit_code: 1,
        },
        AiError::MissingApiKey { .. } => CliError {
            code: "AI_MISSING_API_KEY",
            message: err.to_string(),
            exit_code: 1,
        },
        AiError::ExcludedByPrivacyPolicy(_) => CliError {
            code: "AI_PRIVACY_EXCLUDED",
            message: err.to_string(),
            exit_code: 1,
        },
        AiError::Vault(e) => CliError::from(e),
        AiError::Http { .. }
        | AiError::ProviderResponse(_)
        | AiError::ParseStructuredOutput(_) => CliError::runtime(err.to_string()),
    }
}
