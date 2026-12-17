//! Seeded sample Note Station data used on first-run local-first launch and in tests.

use ds_types::id::ObjectId;
use ds_types::models::{
    Note, Notebook, OwnerInfo, PermissionLevel, Shortcut, SmartNotebook, Subtask, Todo,
    TodoPriority,
};
use std::collections::BTreeMap;

/// Canonical demo seed notebook IDs seeded on first-run offline launch.
pub const DEMO_NOTEBOOK_IDS: &[&str] = &[
    "nb_default_my",
    "nb_work_arch",
    "nb_archive_2025",
    "nb_joined_team",
];
/// Canonical demo seed note IDs seeded on first-run offline launch.
pub const DEMO_NOTE_IDS: &[&str] = &[
    "note_welcome_rust",
    "note_design_tokens",
    "note_locked_vault",
    "note_archived_q4",
    "note_joined_ops",
];
/// Canonical demo seed smart notebook IDs seeded on first-run offline launch.
pub const DEMO_SMART_IDS: &[&str] = &["smart_rust_work"];
/// Canonical demo seed to-do IDs seeded on first-run offline launch.
pub const DEMO_TODO_IDS: &[&str] = &["todo_sync_nas", "todo_export_nsx"];

/// Seed dataset for offline-first first launch or demo tests.
pub struct SeedBundle {
    pub notebooks: Vec<Notebook>,
    pub notes: Vec<Note>,
    pub shortcuts: Vec<Shortcut>,
    pub smart_notebooks: Vec<SmartNotebook>,
    pub todos: Vec<Todo>,
}

/// Builds a realistic, self-contained Note Station seed dataset (using real `ds_core::crypto`
/// encryption for the locked sample note).
#[must_use]
pub fn build_seed_bundle() -> SeedBundle {
    let now = chrono::Utc::now().timestamp();
    let owner = OwnerInfo {
        uid: 1024,
        display_name: "scott".to_owned(),
    };
    let nb_my = ObjectId::from("nb_default_my");
    let nb_work = ObjectId::from("nb_work_arch");
    let nb_archive = ObjectId::from("nb_archive_2025");
    let nb_joined = ObjectId::from("nb_joined_team");

    let notebooks = vec![
        Notebook {
            object_id: nb_my.clone(),
            remote_object_id: None,
            title: "My Notebook".to_owned(),
            owner: owner.clone(),
            acl: None,
            ver: "1".to_owned(),
            mtime: now - 300,
            ctime: now - 86_400 * 30,
            preset: true,
            stack: None,
            archive: false,
            perm: PermissionLevel::Rw,
            items: 2,
        },
        Notebook {
            object_id: nb_work.clone(),
            remote_object_id: None,
            title: "Rust Migration".to_owned(),
            owner: owner.clone(),
            acl: None,
            ver: "2".to_owned(),
            mtime: now - 1200,
            ctime: now - 86_400 * 14,
            preset: false,
            stack: Some("Engineering".to_owned()),
            archive: false,
            perm: PermissionLevel::Rw,
            items: 1,
        },
        Notebook {
            object_id: nb_archive.clone(),
            remote_object_id: None,
            title: "2025 Archive".to_owned(),
            owner: owner.clone(),
            acl: None,
            ver: "1".to_owned(),
            mtime: now - 86_400 * 40,
            ctime: now - 86_400 * 180,
            preset: false,
            stack: None,
            archive: true,
            perm: PermissionLevel::Ro,
            items: 1,
        },
        Notebook {
            object_id: nb_joined.clone(),
            remote_object_id: Some(ObjectId::from("remote_nb_team")),
            title: "Team Runbook".to_owned(),
            owner: OwnerInfo {
                uid: 1025,
                display_name: "alice".to_owned(),
            },
            acl: Some(r#"{"alice":"rw","scott":"ro"}"#.to_owned()),
            ver: "4".to_owned(),
            mtime: now - 7200,
            ctime: now - 86_400 * 10,
            preset: false,
            stack: Some("Engineering".to_owned()),
            archive: false,
            perm: PermissionLevel::Ro,
            items: 1,
        },
    ];

    let n1 = ObjectId::from("note_welcome_rust");
    let n1_html = "<h1>Synology Note Station in Safe Rust + GPUI</h1>\
        <div>Welcome to <b>ds-note-rs</b> — 100% Safe Rust with zero Chromium overhead.</div>\
        <div><input type=\"checkbox\" class=\"syno-notestation-editor-checkbox\" checked=\"checked\" /> Local SQLite WAL & FTS5 offline-first store</div>\
        <div><input type=\"checkbox\" class=\"syno-notestation-editor-checkbox\" /> Connect your Synology NAS via IP or QuickConnect</div>\
        <pre><code>env -u RUSTUP_TOOLCHAIN cargo check -p ds-app</code></pre>\
        <table border=\"1\"><tbody><tr><td>Module</td><td>Status</td></tr><tr><td>GPUI Shell</td><td>Ready</td></tr></tbody></table>";

    let n2 = ObjectId::from("note_design_tokens");
    let n3 = ObjectId::from("note_locked_vault");
    let encrypted_demo = ds_core::crypto::encrypt_note_html(
        "<h2>Locked Vault Note</h2><div>Demo passphrase is <b>1234</b>.</div>",
        "1234",
    )
    .unwrap_or_default();

    let notes = vec![
        Note {
            object_id: n1.clone(),
            remote_object_id: None,
            parent_id: nb_my.clone(),
            title: "Welcome to ds-note-rs".to_owned(),
            brief: ds_core::html_plain::extract_brief(n1_html, ds_core::html_plain::BRIEF_MAX_CHARS),
            content: n1_html.to_owned(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: Some("https://www.synology.com".to_owned()),
            latitude: None,
            longitude: None,
            location: None,
            owner: owner.clone(),
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".to_owned(),
            mtime: now - 120,
            ctime: now - 86_400 * 5,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec!["work/rust".to_owned(), "pinned".to_owned()],
            attachments: BTreeMap::new(),
        },
        Note {
            object_id: n2.clone(),
            remote_object_id: None,
            parent_id: nb_work,
            title: "UI & Sync Architecture Notes".to_owned(),
            brief: "Pull-after-push sync with versioned conflict checks and TOFU TLS pinning.".to_owned(),
            content: "<h2>Sync Pipeline</h2><div>Pull-after-push sync with versioned conflict checks (1064) and TOFU TLS pinning.</div><ul><li>Favorites & Stacks</li><li>Nested Tags a/b/c</li></ul>".to_owned(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: owner.clone(),
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "3".to_owned(),
            mtime: now - 1800,
            ctime: now - 86_400 * 3,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: true,
            archive: false,
            empty: false,
            tags: vec!["work/architecture".to_owned()],
            attachments: BTreeMap::new(),
        },
        Note {
            object_id: n3,
            remote_object_id: None,
            parent_id: nb_my,
            title: "Encrypted Server Credentials (pass: 1234)".to_owned(),
            brief: String::new(),
            content: encrypted_demo,
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: owner.clone(),
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".to_owned(),
            mtime: now - 5400,
            ctime: now - 86_400 * 2,
            recycle: false,
            encrypt: true,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec!["security".to_owned()],
            attachments: BTreeMap::new(),
        },
        Note {
            object_id: ObjectId::from("note_archived_q4"),
            remote_object_id: None,
            parent_id: nb_archive,
            title: "2025 Q4 Retro (Read-Only)".to_owned(),
            brief: "Archived retrospective notes from Q4.".to_owned(),
            content: "<p>Archived retrospective notes from Q4.</p>".to_owned(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: owner.clone(),
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Ro,
            ver: "2".to_owned(),
            mtime: now - 86_400 * 40,
            ctime: now - 86_400 * 50,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: true,
            empty: false,
            tags: vec![],
            attachments: BTreeMap::new(),
        },
        Note {
            object_id: ObjectId::from("note_joined_ops"),
            remote_object_id: Some(ObjectId::from("remote_note_ops")),
            parent_id: nb_joined,
            title: "NAS Backup Schedule (Shared by alice)".to_owned(),
            brief: "Weekly Hyper Backup snapshot schedule.".to_owned(),
            content: "<p>Weekly Hyper Backup snapshot schedule every Sunday at 02:00.</p>".to_owned(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo {
                uid: 1025,
                display_name: "alice".to_owned(),
            },
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Ro,
            ver: "5".to_owned(),
            mtime: now - 7200,
            ctime: now - 86_400 * 10,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: true,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec!["ops".to_owned()],
            attachments: BTreeMap::new(),
        },
    ];

    let shortcuts = vec![Shortcut {
        ref_object_id: n1.as_str().to_owned(),
        owner: 1024,
        owner_name: "scott".to_owned(),
        category: "note".to_owned(),
        title: "Welcome to ds-note-rs".to_owned(),
    }];

    let smart_notebooks = vec![SmartNotebook {
        object_id: ObjectId::from("smart_rust_work"),
        remote_object_id: None,
        title: "Rust & Sync".to_owned(),
        owner,
        acl: None,
        mtime: now - 600,
        ctime: now - 86_400,
        link_id: None,
        query: r#"{"keyword":"Rust"}"#.to_owned(),
        category: "smart".to_owned(),
        perm: PermissionLevel::Rw,
    }];

    let todos = vec![
        Todo {
            object_id: ObjectId::from("todo_sync_nas"),
            remote_object_id: None,
            title: "Sign in to Synology DSM NAS".to_owned(),
            done: false,
            due_date: Some(now + 3600),
            priority: TodoPriority::High,
            reminder_offset: Some(900),
            note_id: Some(n1),
            new_add: false,
            star: true,
            parent_id: None,
            comment: "Supports QuickConnect ID, LAN IP, and 2FA OTP.".to_owned(),
            subtasks: vec![
                Subtask {
                    id: "sub_1".to_owned(),
                    title: "Verify TLS certificate fingerprint".to_owned(),
                    done: true,
                },
                Subtask {
                    id: "sub_2".to_owned(),
                    title: "Run initial pull-after-push sync".to_owned(),
                    done: false,
                },
            ],
        },
        Todo {
            object_id: ObjectId::from("todo_export_nsx"),
            remote_object_id: None,
            title: "Export quarterly backup to .nsx".to_owned(),
            done: false,
            due_date: Some(now + 86_400 * 3),
            priority: TodoPriority::Medium,
            reminder_offset: None,
            note_id: Some(n2),
            new_add: false,
            star: false,
            parent_id: None,
            comment: String::new(),
            subtasks: Vec::new(),
        },
    ];

    SeedBundle {
        notebooks,
        notes,
        shortcuts,
        smart_notebooks,
        todos,
    }
}
