//! Unit tests for AI privacy guards and single-step-undo write-back operations.

use super::*;
use crate::ai_state::{AiSession, AiTask, AiTodoPick};
use ds_ai::{TextDiffSummary, AiRewriteResult};
use ds_types::models::TodoPriority;
use ds_types::{AiProviderKind, AiProviderProfile};

fn ai_ready_state() -> AppState {
    let mut s = AppState::with_demo_store();
    s.ai_update_settings(|ai| {
        ai.enabled = true;
        ai.upsert_profile(AiProviderProfile::default_ollama(), true);
    });
    s
}

fn set_doc(s: &mut AppState, md: &str) {
    s.editor_doc = markdown_to_rich_doc(md);
    s.editor_undo.clear();
}

#[test]
fn guards_block_disabled_ai_and_encrypted_notes_even_when_unlocked() {
    let mut s = AppState::with_demo_store();
    s.create_new_note(false);
    assert_eq!(s.ai_readiness(), Err(AiBlock::Disabled));
    s.ai_update_settings(|ai| ai.enabled = true);
    assert_eq!(s.ai_readiness(), Err(AiBlock::NoProfile));

    let mut s = ai_ready_state();
    assert!(s.ai_readiness().is_ok());
    let enc = s.create_encrypted_note("pw123").unwrap();
    assert!(s.unlocked_notes.contains_key(&enc));
    assert_eq!(s.ai_note_guard(false).err(), Some(AiBlock::Encrypted));
    assert_eq!(s.ai_active_note_snapshot().err(), Some(AiBlock::Encrypted));
    assert_eq!(s.ai_load_note(&enc, &s.settings.ai.clone()).err(), Some(AiBlock::Encrypted));
    assert!(s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, "leak", AiApplyMode::Replace).is_none());
    assert!(AiBlock::Encrypted.message(UiLocale::ZhCn).contains("加密"));
    assert!(AiBlock::Encrypted.message(UiLocale::En).contains("encrypted"));
}

#[test]
fn excluded_notebook_is_refused_by_guard() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    let nb = s.active_note.as_ref().unwrap().parent_id.clone();
    s.ai_update_settings(|ai| ai.excluded_notebook_ids = vec![nb]);
    assert!(matches!(s.ai_note_guard(false), Err(AiBlock::Excluded(_))));
}

#[test]
fn whole_note_rewrite_and_insert_below_each_undo_in_one_step() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    set_doc(&mut s, "alpha\n\nbeta");
    let original = s.editor_doc.blocks.clone();

    assert_eq!(s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, "# New\n\n- one\n- two", AiApplyMode::Replace), Some(0));
    assert_eq!(s.editor_doc.blocks[0].plain_text(), "New");
    assert!(s.editor_dirty);
    assert_eq!(s.editor_undo.undo_len(), 1);
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks, original);

    let focus = s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, "gamma", AiApplyMode::InsertBelow);
    assert_eq!(focus, Some(original.len()));
    assert_eq!(s.editor_doc.blocks.last().unwrap().plain_text(), "gamma");
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks, original);
}

#[test]
fn selection_rewrite_splices_inline_or_splits_block_with_single_undo() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    set_doc(&mut s, "Hello brave world");
    let target = RewriteTarget::RichSelection { block_idx: 0, range: 6..11 };
    assert_eq!(s.ai_apply_rewrite_rich(&target, "kind", AiApplyMode::Replace), Some(0));
    assert_eq!(s.editor_doc.blocks[0].plain_text(), "Hello kind world");
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks[0].plain_text(), "Hello brave world");

    assert!(s.ai_apply_rewrite_rich(&target, "line one\nline two", AiApplyMode::Replace).is_some());
    let texts: Vec<String> = s.editor_doc.blocks.iter().map(|b| b.plain_text()).collect();
    assert_eq!(texts.first().map(String::as_str), Some("Hello "));
    assert_eq!(texts.last().map(String::as_str), Some(" world"));
    assert!(texts.iter().any(|t| t.contains("line one")));
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks.len(), 1);

    assert_eq!(s.ai_apply_rewrite_rich(&target, "Appended", AiApplyMode::InsertBelow), Some(1));
    assert_eq!(s.editor_doc.blocks[1].plain_text(), "Appended");
}

#[test]
fn markdown_rewrite_replaces_selection_or_appends() {
    let (out, sel) = apply_rewrite_markdown("one two three", Some(4..7), "2", AiApplyMode::Replace);
    assert_eq!(out, "one 2 three");
    assert_eq!(&out[sel], "2");
    let (out, sel) = apply_rewrite_markdown("one two", Some(0..3), "extra\n", AiApplyMode::InsertBelow);
    assert_eq!(out, "one\n\nextra two");
    assert_eq!(&out[sel], "extra");
    assert_eq!(apply_rewrite_markdown("body\n", None, "new", AiApplyMode::Replace).0, "new");
    assert_eq!(apply_rewrite_markdown("body\n", None, "tail", AiApplyMode::InsertBelow).0, "body\n\ntail");
    // Mid-codepoint byte ranges are clamped instead of panicking.
    let (out, _) = apply_rewrite_markdown("中文笔记", Some(1..5), "X", AiApplyMode::Replace);
    assert!(out.contains('X'));
}

#[test]
fn summary_insert_and_title_apply_are_single_undo_steps() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    set_doc(&mut s, "body text");
    let ts = AiTitleSummary { title: "T".into(), summary: "Short".into(), key_points: vec!["k1".into(), "k2".into()] };
    assert!(summary_markdown(&ts).contains("- k2"));
    assert!(s.ai_insert_summary_rich(&ts));
    assert!(s.editor_doc.blocks[0].plain_text().contains("Short"));
    assert!(s.editor_doc.blocks.iter().any(|b| b.plain_text() == "body text"));
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks.len(), 1);
}

#[test]
fn extracted_todos_are_created_linked_with_priority_due_and_subtasks() {
    let mut s = ai_ready_state();
    let nid = s.create_new_note(false);
    let mut session = AiSession {
        todos: AiTask::Ready(vec![
            AiTodoPick {
                item: AiExtractedTodo {
                    title: "Ship release".into(),
                    priority: TodoPriority::High,
                    due_date: Some(1_800_000_000),
                    subtasks: vec!["tag".into(), " ".into(), "notes".into()],
                    comment: "from meeting".into(),
                },
                selected: true,
            },
            AiTodoPick {
                item: AiExtractedTodo { title: "Skip me".into(), priority: TodoPriority::None, due_date: None, subtasks: vec![], comment: String::new() },
                selected: true,
            },
        ]),
        ..AiSession::default()
    };
    session.toggle_todo(1);
    let picked = session.selected_todos();
    assert_eq!(picked.len(), 1);
    assert_eq!(s.ai_create_todos(&picked, Some(nid.clone())), 1);
    let todo = s.todos.iter().find(|t| t.title == "Ship release").expect("todo created");
    assert_eq!(todo.note_id.as_ref(), Some(&nid));
    assert_eq!(todo.priority, TodoPriority::High);
    assert_eq!(todo.due_date, Some(1_800_000_000));
    assert_eq!(todo.subtasks.len(), 2);
    assert!(!s.todos.iter().any(|t| t.title == "Skip me"));
}

#[test]
fn smart_query_preview_and_save_create_navigable_smart_notebook() {
    let mut s = ai_ready_state();
    let nid = s.create_new_note(false);
    s.set_editor_title("Quarterly planning zebra".into());
    s.save_active_note().unwrap();
    let query = SearchQuery { keyword: "zebra".into(), ..SearchQuery::default() };
    let preview = s.ai_smart_preview(&query);
    assert!(preview.iter().any(|n| n.object_id == nid));
    assert!(s.ai_save_smart_notebook("  ", &query).is_none());
    let sid = s.ai_save_smart_notebook("Zebra notes", &query).expect("saved");
    assert_eq!(s.nav, SidebarNav::SmartNotebook(sid.clone()));
    let saved = s.smart_notebooks.iter().find(|n| n.object_id == sid).unwrap();
    assert_eq!(serde_json::from_str::<SearchQuery>(&saved.query).unwrap(), query);
    let catalog = s.ai_smart_catalog();
    assert!(!catalog.notebooks.is_empty());
}

#[test]
fn conflict_merge_applies_server_ver_and_refuses_encrypted() {
    let mut s = ai_ready_state();
    let nid = s.create_new_note(false);
    s.set_editor_title("Dirty".into());
    let info = ConflictInfo {
        note_id: nid.clone(),
        local_title: "Local".into(),
        local_content: "<div>local</div>".into(),
        local_mtime: 1,
        server_title: "Server".into(),
        server_content: "<div>server</div>".into(),
        server_mtime: 2,
        server_ver: "v42".into(),
    };
    let merge = AiConflictMerge {
        merged_title: "Merged".into(),
        merged_markdown: "local and server".into(),
        merged_html: "<div>local and server</div>".into(),
        summary: String::new(),
        diff_vs_local: vec![],
        diff_vs_server: vec![],
    };
    s.ai_apply_conflict_merge(&info, &merge).unwrap();
    let saved = s.note_store.get_note(&nid).unwrap();
    assert_eq!(saved.ver, "v42");
    assert_eq!(saved.title, "Merged");
    assert!(s.editor_doc.plain_text().contains("local and server"));
    assert!(!s.editor_dirty);

    let enc = s.create_encrypted_note("pw").unwrap();
    let enc_info = ConflictInfo { note_id: enc, ..info };
    assert_eq!(s.ai_apply_conflict_merge(&enc_info, &merge), Err(AiBlock::Encrypted));
}

#[test]
fn synth_note_creation_and_ai_settings_keep_api_keys_out_of_settings_json() {
    let mut s = ai_ready_state();
    let id = s.ai_create_synth_note(&AiSynthesizedNote {
        title: "Weekly brief".into(),
        markdown: "# Summary\n\nAll good".into(),
        suggested_tags: vec!["brief".into()],
    });
    let note = s.note_store.get_note(&id).unwrap();
    assert_eq!(note.title, "Weekly brief");
    assert!(note.tags.contains(&"brief".to_owned()));
    assert!(note.content.contains("All good"));

    let profile = AiProviderProfile::default_for_kind("oa", "OpenAI", AiProviderKind::OpenAiCompatible);
    s.ai_update_settings(|ai| ai.upsert_profile(profile, true));
    ds_ai::save_api_key(s.vault_store.as_ref(), "oa", "sk-secret-value-123456").unwrap();
    assert!(ds_ai::has_api_key(s.vault_store.as_ref(), "oa").unwrap());
    let json = serde_json::to_string(&s.settings).unwrap();
    assert!(!json.contains("sk-secret-value-123456"));
    assert_eq!(s.settings.ai.active_profile_id.as_deref(), Some("oa"));

    let rewrite = AiRewriteResult {
        original: "a".into(),
        proposed: "b".into(),
        diff: vec![],
        summary: TextDiffSummary::default(),
        truncated: false,
        finish_reason: None,
    };
    assert_eq!(rewrite.proposed, "b");
}

#[test]
fn empty_ai_proposals_never_blank_notes_or_conflicts() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    set_doc(&mut s, "# 1. 账号\n\n| 说明 | 账号 | 密码 |\n| --- | --- | --- |\n| 窗口 | 33000011 | pw |\n\n保留段落");
    let before = s.editor_doc.blocks.clone();

    for empty in ["", "   \n\n  ", "\t\r\n"] {
        assert_eq!(
            s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, empty, AiApplyMode::Replace),
            None
        );
        assert_eq!(s.editor_doc.blocks, before);
        assert_eq!(
            apply_rewrite_markdown("原 Markdown 内容", None, empty, AiApplyMode::Replace),
            ("原 Markdown 内容".to_owned(), 0..0)
        );
    }
    assert_eq!(
        s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, "```markdown\n```", AiApplyMode::Replace),
        None
    );
    assert_eq!(s.editor_doc.blocks, before);

    let nid = s.active_note.as_ref().unwrap().object_id.clone();
    let info = ConflictInfo {
        note_id: nid.clone(),
        local_title: "Local".into(),
        local_content: "<div>keep local</div>".into(),
        local_mtime: 1,
        server_title: "Server".into(),
        server_content: "<div>keep server</div>".into(),
        server_mtime: 2,
        server_ver: "v9".into(),
    };
    let empty_merge = AiConflictMerge {
        merged_title: "Merged".into(),
        merged_markdown: "   ".into(),
        merged_html: "<div>   </div>".into(),
        summary: String::new(),
        diff_vs_local: vec![],
        diff_vs_server: vec![],
    };
    assert_eq!(s.ai_apply_conflict_merge(&info, &empty_merge), Err(AiBlock::EmptyOutput));
    assert_eq!(s.editor_doc.blocks, before);
}

#[test]
fn complex_multi_table_note_round_trips_through_ai_rewrite_and_single_undo() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    let mut md = String::from("# 1. 账号\n\n| 说明 | 账号 | 密码 | 昵称 | 手机号 |\n| --- | --- | --- | --- | --- |\n");
    for i in 0..40 {
        md.push_str(&format!("| 部门{i} | 3300{i:04} | x4%2T4G9#x | 用户{i} | 1380000{i:04} |\n"));
    }
    md.push_str("\n## 2. 监管部门\n\n| 单位 | 编号 | 备注 |\n| --- | --- | --- |\n");
    for i in 0..40 {
        md.push_str(&format!("| 单位{i} | J330{i:04} | 测试备注 |\n"));
    }
    for i in 0..80 {
        md.push_str(&format!("\n\n说明行 {i}"));
    }

    set_doc(&mut s, &md);
    assert!(s.editor_doc.blocks.len() > 80);
    let original_blocks = s.editor_doc.blocks.clone();
    let exported = rich_doc_to_markdown(&s.editor_doc);
    let updated_md = exported.replace("测试备注", "已核对");

    let focus = s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, &updated_md, AiApplyMode::Replace);
    assert_eq!(focus, Some(0));
    assert!(!s.editor_markdown_ahead);
    assert!(s.editor_doc.blocks.len() > 80);
    assert!(s.editor_doc.plain_text().contains("已核对"));
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks, original_blocks);
}
