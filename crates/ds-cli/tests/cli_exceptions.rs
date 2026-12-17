#![forbid(unsafe_code)]

use ds_cli::{CliError, CliOutput, run_cli};
use ds_core::crypto::encrypt_note_html;
use ds_storage::{FsBlobStore, SqliteNoteStore};
use ds_types::id::{ObjectId, TagId};
use ds_types::models::{
    Attachment, Note, Notebook, OwnerInfo, PermissionLevel, Shortcut, SmartNotebook, Tag, Todo,
    TodoPriority,
};
use ds_types::traits::{BlobStore as _, NoteStore as _};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

fn run_ok(dir: &Path, args: &[&str]) -> Value {
    run_ok_stdin(dir, args, None)
}

fn run_ok_stdin(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> Value {
    let mut argv = vec!["--data-dir".to_owned(), dir.display().to_string()];
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    match run_cli(&argv, stdin).expect("CLI should succeed") {
        (CliOutput::Json(v), _) => v,
        (CliOutput::Raw(s), _) => Value::String(s),
        (CliOutput::Silent, _) => Value::Null,
    }
}

fn run_err(dir: &Path, args: &[&str]) -> CliError {
    run_err_stdin(dir, args, None)
}

fn run_err_stdin(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> CliError {
    let mut argv = vec!["--data-dir".to_owned(), dir.display().to_string()];
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    run_cli(&argv, stdin).expect_err("CLI should fail")
}

fn run_raw_args(args: &[&str]) -> Result<(CliOutput, bool), CliError> {
    let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    run_cli(&argv, None)
}

fn open_store(dir: &Path) -> (SqliteNoteStore, Arc<FsBlobStore>) {
    let blobs = Arc::new(FsBlobStore::new(dir).unwrap());
    let store = SqliteNoteStore::open(dir.join("notestation.db"))
        .unwrap()
        .with_blob_store(blobs.clone());
    (store, blobs)
}

fn count_attachment_blobs(dir: &Path) -> usize {
    let att_dir = dir.join("blobs").join("attachments");
    if !att_dir.exists() {
        return 0;
    }
    std::fs::read_dir(att_dir)
        .unwrap()
        .filter_map(Result::ok)
        .count()
}

fn seed_note(dir: &Path, note: Note) {
    let (store, _) = open_store(dir);
    store.save_note(&note, false).unwrap();
}

fn base_note(nb_id: &ObjectId, note_id: &str, title: &str, content: &str) -> Note {
    Note {
        object_id: ObjectId::from(note_id),
        remote_object_id: None,
        parent_id: nb_id.clone(),
        title: title.to_owned(),
        brief: ds_core::html_plain::extract_note_brief(content, false),
        content: content.to_owned(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo {
            uid: 1024,
            display_name: "local".into(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".into(),
        mtime: 1_700_000_000,
        ctime: 1_700_000_000,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: Vec::new(),
        attachments: BTreeMap::new(),
    }
}

fn write_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn arg_parser_and_global_flag_exceptions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // Unknown command must NOT create --data-dir
    let missing_dir = dir.join("should_not_exist");
    let err = run_err(&missing_dir, &["bogus-cmd"]);
    assert_eq!(err.exit_code, 2);
    assert_eq!(err.code, "INVALID_ARGS");
    assert!(!missing_dir.exists());

    // Missing subcommands across all command groups
    for group in [
        "notebook",
        "nb",
        "stack",
        "note",
        "tag",
        "smart",
        "shortcut",
        "attachment",
        "att",
        "todo",
        "export",
        "import",
        "sync",
    ] {
        let e = run_err(dir, &[group]);
        assert_eq!(e.exit_code, 2, "missing subcommand for {group}");
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // Unknown subcommands across all 11 command groups
    for args in [
        vec!["notebook", "nope"],
        vec!["stack", "nope"],
        vec!["note", "nope"],
        vec!["tag", "nope"],
        vec!["smart", "nope"],
        vec!["shortcut", "nope"],
        vec!["attachment", "nope"],
        vec!["todo", "nope"],
        vec!["export", "nope"],
        vec!["import", "nope"],
        vec!["sync", "nope"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 2, "unknown subcommand for {args:?}");
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // Unknown flags, malformed --=, ---x
    for bad_flag in ["--bogus", "--=x", "---x", "--bogus=1"] {
        let e = run_err(dir, &["status", bad_flag]);
        assert_eq!(e.exit_code, 2, "bad flag {bad_flag}");
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // Unsupported valid flags for a command
    for args in [
        vec!["schema", "--trash"],
        vec!["status", "--limit", "1"],
        vec!["note", "list", "--star"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 2, "unsupported flag in {args:?}");
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // Missing flag values
    for args in [
        vec!["note", "create", "T", "--md"],
        vec!["note", "get", "n1", "--format"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 2);
        assert_eq!(e.code, "INVALID_ARGS");
    }
    let e_data_dir_missing = run_raw_args(&["status", "--data-dir"]).unwrap_err();
    assert_eq!(e_data_dir_missing.exit_code, 2);

    // Duplicate single flags
    for args in [
        vec!["note", "list", "--limit", "1", "--limit", "2"],
        vec!["note", "get", "n1", "--format", "md", "--format", "html"],
        vec!["note", "create", "T", "--md", "a", "--md", "b"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 2);
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // Extra positionals
    for args in [
        vec!["status", "extra"],
        vec!["schema", "extra"],
        vec!["notebook", "list", "extra"],
        vec!["note", "get", "n1", "extra"],
        vec!["stack", "list", "extra"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 2);
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // Empty paths
    for raw in [
        vec!["--data-dir", "", "status"],
        vec!["--data-dir", "   ", "status"],
    ] {
        let e = run_raw_args(&raw).unwrap_err();
        assert_eq!(e.exit_code, 2);
        assert_eq!(e.code, "INVALID_ARGS");
    }
    for args in [
        vec!["export", "nsx", "--out", ""],
        vec!["export", "note", "n1", "--format", "md", "--out", "  "],
        vec!["note", "create", "T", "--md-file", ""],
        vec!["note", "create", "T", "--html-file", "   "],
        vec!["import", "nsx", ""],
        vec!["attachment", "add", "n1", ""],
        vec!["attachment", "get", "n1", "f1", "--out", ""],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 2, "empty path for {args:?}");
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // Bad integers
    for args in [
        vec!["note", "list", "--limit", "-1"],
        vec!["note", "list", "--limit", "abc"],
        vec!["note", "list", "--limit", "99999999999999999999999999"],
        vec!["note", "list", "--offset", "-1"],
        vec!["sync", "run", "--max-push", "x"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 2);
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // Bad booleans
    for args in [
        vec!["notebook", "update", "nb", "--archive", "maybe"],
        vec!["todo", "list", "--done", "2"],
        vec!["todo", "update", "t1", "--star=invalid"],
        vec!["status", "--compact=bad"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 2);
        assert_eq!(e.code, "INVALID_ARGS");
    }

    // `--` separator allows flag-like titles & `--star` case-insensitive + duplicate rejection
    run_ok(dir, &["notebook", "create", "Default"]);
    let created = run_ok(dir, &["note", "create", "--", "--not-a-flag"]);
    assert_eq!(created["title"], "--not-a-flag");

    let t = run_ok(dir, &["todo", "create", "StarTest"]);
    let tid = t["object_id"].as_str().unwrap();
    let t_up1 = run_ok(dir, &["todo", "update", tid, "--star", "TRUE"]);
    assert_eq!(t_up1["star"], true);
    let t_up2 = run_ok(dir, &["todo", "update", tid, "--star", "FALSE"]);
    assert_eq!(t_up2["star"], false);
    let t_up3 = run_ok(dir, &["todo", "update", tid, "--star=Yes"]);
    assert_eq!(t_up3["star"], true);

    assert_eq!(
        run_err(dir, &["todo", "create", "Dup", "--star", "--star=false"]).exit_code,
        2
    );
    assert_eq!(
        run_err(dir, &["todo", "update", tid, "--star", "true", "--star", "false"]).exit_code,
        2
    );
}

#[test]
fn note_crud_body_sanitization_and_state_exceptions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // Empty profile create fails with NOT_FOUND (exit 4)
    let no_nb = run_err(dir, &["note", "create", "Orphan"]);
    assert_eq!(no_nb.exit_code, 4);
    assert_eq!(no_nb.code, "NOT_FOUND");

    let nb = run_ok(dir, &["notebook", "create", "Main"]);
    let nb_id = ObjectId::from(nb["object_id"].as_str().unwrap());

    // Empty / whitespace titles
    assert_eq!(run_err(dir, &["note", "create", ""]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "create", "   \t\n  "]).exit_code, 2);

    // >256-char CJK title truncation preserves valid UTF-8 and caps at 256 chars
    let long_title = "测".repeat(300);
    let long_note = run_ok(dir, &["note", "create", &long_title]);
    assert_eq!(long_note["title"].as_str().unwrap().chars().count(), 256);
    let long_id = long_note["object_id"].as_str().unwrap().to_owned();

    // Conflicting body flags
    assert_eq!(
        run_err(dir, &["note", "create", "T", "--md", "a", "--html", "b"]).exit_code,
        2
    );
    assert_eq!(
        run_err(dir, &["note", "create", "T", "--text", "a", "--md-file", "x.md"]).exit_code,
        2
    );

    // Update with no fields & append without body
    assert_eq!(run_err(dir, &["note", "update", &long_id]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "append", &long_id]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "update", &long_id, "--title", "   "]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "copy", &long_id, "--title", "  "]).exit_code, 2);

    // Clearing body via --html "" or --html "<script>alert(1)</script>" must NOT resurrect old blob
    let n = run_ok(dir, &["note", "create", "ClearBody", "--md", "Previous content"]);
    let nid = n["object_id"].as_str().unwrap().to_owned();
    run_ok(dir, &["note", "update", &nid, "--html", ""]);
    let got_empty = run_ok(dir, &["note", "get", &nid, "--format", "text"]);
    assert_eq!(got_empty["content"], "");

    run_ok(dir, &["note", "update", &nid, "--md", "Old again"]);
    run_ok(
        dir,
        &["note", "update", &nid, "--html", "<script>alert(1)</script>"],
    );
    let got_stripped = run_ok(dir, &["note", "get", &nid, "--format", "text"]);
    assert_eq!(got_stripped["content"], "");

    // XSS sanitization in stored HTML
    run_ok(
        dir,
        &[
            "note",
            "update",
            &nid,
            "--html",
            r#"<script>alert(1)</script><p onclick="evil()">Safe</p><a href="javascript:alert(1)">Link</a>"#,
        ],
    );
    let got_html = run_ok(dir, &["note", "get", &nid, "--format", "html"]);
    let html_str = got_html["content"].as_str().unwrap();
    assert!(!html_str.contains("<script"));
    assert!(!html_str.contains("onclick"));
    assert!(!html_str.contains("javascript:"));
    assert!(html_str.contains("Safe"));

    // Invalid UTF-8 on stdin_override
    let bad_utf8 = run_err_stdin(dir, &["note", "create", "BadUtf8", "--md", "-"], Some(&[0xff, 0xfe]));
    assert_eq!(bad_utf8.exit_code, 2);
    assert_eq!(bad_utf8.code, "INVALID_ARGS");

    // Missing and directory file paths for --md-file / --html-file
    let sub_dir = dir.join("subdir");
    std::fs::create_dir_all(&sub_dir).unwrap();
    assert_eq!(
        run_err(dir, &["note", "create", "T", "--md-file", dir.join("nope.md").to_str().unwrap()]).exit_code,
        1
    );
    assert_eq!(
        run_err(dir, &["note", "create", "T", "--html-file", sub_dir.to_str().unwrap()]).exit_code,
        1
    );

    // Invalid --format rejected before lookup even on missing note
    assert_eq!(
        run_err(dir, &["note", "get", &nid, "--format", "xml"]).exit_code,
        2
    );
    assert_eq!(
        run_err(dir, &["note", "get", "nonexistent_id", "--format", "xml"]).exit_code,
        2
    );

    // Search & list validation + edge-case characters
    assert_eq!(run_err(dir, &["note", "list", "--sort", "bad"]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "list", "--dir", "side"]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "search", "--date-field", "atime"]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "search", "--from", "not-a-date"]).exit_code, 2);

    let inverted = run_ok(
        dir,
        &["note", "search", "--from", "2026-12-31", "--to", "2026-01-01"],
    );
    assert_eq!(inverted["total"], 0);

    // FTS5 metacharacters and LIKE wildcards do not error
    let fts_weird = run_ok(dir, &["note", "search", r#"AND OR NOT * ( ) "unclosed"#]);
    assert_eq!(fts_weird["total"], 0);
    run_ok(dir, &["note", "create", "100%_literal"]);
    let like_search = run_ok(dir, &["note", "search", "--title", "100%_"]);
    assert_eq!(like_search["total"], 1);
    assert_eq!(like_search["notes"][0]["title"], "100%_literal");

    // Tag validation
    assert_eq!(run_err(dir, &["note", "tag", &nid]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "tag", &nid, "--add", ""]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "tag", &nid, "--remove", "  "]).exit_code, 2);
    assert_eq!(run_err(dir, &["note", "create", "T", "--tag", "   "]).exit_code, 2);

    // Recycle Bin state guards
    let active_restore = run_err(dir, &["note", "restore", &nid]);
    assert_eq!(active_restore.exit_code, 1);
    assert_eq!(run_err(dir, &["note", "restore", "missing_note"]).exit_code, 4);

    run_ok(dir, &["note", "delete", &nid]);
    let dup_soft_del = run_err(dir, &["note", "delete", &nid]);
    assert_eq!(dup_soft_del.exit_code, 1);
    assert_eq!(dup_soft_del.code, "NOTE_IN_TRASH");

    for args in [
        vec!["note", "update", &nid, "--title", "X"],
        vec!["note", "append", &nid, "--text", "X"],
        vec!["note", "move", &nid, "--notebook", nb_id.as_str()],
        vec!["note", "tag", &nid, "--add", "x"],
        vec!["attachment", "add", &nid, dir.join("any.txt").to_str().unwrap()],
        vec!["attachment", "remove", &nid, "f1"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 1, "expected NOTE_IN_TRASH for {args:?}");
        assert_eq!(e.code, "NOTE_IN_TRASH");
    }
    // Permanent delete on trashed note succeeds
    run_ok(dir, &["note", "delete", &nid, "--permanent"]);
    assert_eq!(run_err(dir, &["note", "get", &nid]).exit_code, 4);

    // Read-only note guards
    let mut ro_note = base_note(&nb_id, "ro_note_1", "RO Note", "<div>RO</div>");
    ro_note.perm = PermissionLevel::Ro;
    seed_note(dir, ro_note);
    for args in [
        vec!["note", "update", "ro_note_1", "--title", "X"],
        vec!["note", "append", "ro_note_1", "--text", "X"],
        vec!["note", "move", "ro_note_1", "--notebook", nb_id.as_str()],
        vec!["note", "tag", "ro_note_1", "--add", "x"],
        vec!["note", "delete", "ro_note_1"],
        vec!["note", "delete", "ro_note_1", "--permanent"],
        vec!["attachment", "add", "ro_note_1", dir.join("any.txt").to_str().unwrap()],
        vec!["attachment", "remove", "ro_note_1", "f1"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 1, "expected READ_ONLY for {args:?}");
        assert_eq!(e.code, "READ_ONLY");
    }

    // note copy orphan-blob cleanup & missing blob path clearing
    let n_copy_src = run_ok(dir, &["note", "create", "CopySrc"]);
    let copy_src_id = n_copy_src["object_id"].as_str().unwrap().to_owned();
    let sample_file = dir.join("a.txt");
    std::fs::write(&sample_file, b"hello-blob").unwrap();
    let att1 = run_ok(
        dir,
        &["attachment", "add", &copy_src_id, sample_file.to_str().unwrap()],
    );
    let fid1 = att1["file_id"].as_str().unwrap().to_owned();
    let blobs_before = count_attachment_blobs(dir);

    // Fail due to empty --title: no orphan blob written
    assert_eq!(
        run_err(dir, &["note", "copy", &copy_src_id, "--title", ""]).exit_code,
        2
    );
    assert_eq!(count_attachment_blobs(dir), blobs_before);

    // Add an encrypted 2nd attachment directly in store/blobs: copy must fail with exit 3 and leave 0 orphan blobs
    {
        let (store, blobs) = open_store(dir);
        let mut note = store.get_note(&ObjectId::from(copy_src_id.as_str())).unwrap();
        let enc_fid = ObjectId::from("file_enc_second");
        blobs.put_attachment(&enc_fid, b"Saltv2__12345678abcdefgh12345678").unwrap();
        note.attachments.insert(
            enc_fid.as_str().to_owned(),
            Attachment {
                file_id: enc_fid,
                remote_file_id: None,
                parent_id: note.object_id.clone(),
                md5: "00".into(),
                path: "blobs/attachments/file_enc_second.bin".into(),
                filename: "secret.bin".into(),
                size: 32,
                width: 0,
                height: 0,
                mime_type: "application/octet-stream".into(),
                ctime: 1,
                ref_id: None,
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
        store.save_note(&note, false).unwrap();
    }
    let blobs_with_two = count_attachment_blobs(dir);
    let copy_enc_err = run_err(dir, &["note", "copy", &copy_src_id]);
    assert_eq!(copy_enc_err.exit_code, 3);
    assert_eq!(count_attachment_blobs(dir), blobs_with_two);

    // Missing source blob: copy succeeds and clears stale `path`
    let missing_blob_note = {
        let mut n = base_note(&nb_id, "missing_blob_note", "MissingBlob", "<div>hi</div>");
        n.attachments.insert(
            "f_missing".into(),
            Attachment {
                file_id: ObjectId::from("f_missing"),
                remote_file_id: None,
                parent_id: ObjectId::from("missing_blob_note"),
                md5: "ab".into(),
                path: "blobs/attachments/f_missing.bin".into(),
                filename: "ghost.txt".into(),
                size: 5,
                width: 0,
                height: 0,
                mime_type: "text/plain".into(),
                ctime: 1,
                ref_id: None,
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
        n
    };
    seed_note(dir, missing_blob_note);
    let copied_missing = run_ok(dir, &["note", "copy", "missing_blob_note"]);
    let copied_missing_id = copied_missing["object_id"].as_str().unwrap();
    let copied_atts = run_ok(dir, &["attachment", "list", copied_missing_id]);
    assert_eq!(copied_atts["attachments"][0]["path"], "");
    let _ = fid1;
}

#[test]
fn notebook_archive_stack_tag_smart_shortcut_todo_exceptions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // Ambiguous notebook title & ID disambiguation
    let d1 = run_ok(dir, &["notebook", "create", "Dup"]);
    let d1_id = d1["object_id"].as_str().unwrap().to_owned();
    let d2 = run_ok(dir, &["notebook", "create", "Dup"]);
    let _d2_id = d2["object_id"].as_str().unwrap().to_owned();
    let amb = run_err(dir, &["notebook", "get", "Dup"]);
    assert_eq!(amb.exit_code, 2);
    assert_eq!(amb.code, "AMBIGUOUS_MATCH");
    assert_eq!(run_ok(dir, &["notebook", "get", &d1_id])["object_id"], d1_id);

    // notebook update validation
    assert_eq!(run_err(dir, &["notebook", "update", &d1_id]).exit_code, 2);
    assert_eq!(
        run_err(dir, &["notebook", "update", &d1_id, "--stack", "S", "--clear-stack"]).exit_code,
        2
    );
    assert_eq!(
        run_err(dir, &["notebook", "update", &d1_id, "--preset", "--archive", "true"]).exit_code,
        2
    );

    // Archiving notebook hides child notes & blocks mutations; unarchiving restores editability
    let work_nb = run_ok(dir, &["notebook", "create", "WorkNB", "--stack", "S1"]);
    let work_id = work_nb["object_id"].as_str().unwrap().to_owned();
    let child = run_ok(
        dir,
        &["note", "create", "ChildNote", "--notebook", &work_id, "--md", "needle", "--tag", "t1"],
    );
    let child_id = child["object_id"].as_str().unwrap().to_owned();
    run_ok(dir, &["notebook", "update", &work_id, "--archive", "true"]);

    assert_eq!(run_ok(dir, &["note", "list"])["total"], 0);
    assert_eq!(run_ok(dir, &["note", "list", "--include-archived"])["total"], 1);
    assert_eq!(run_ok(dir, &["note", "search", "needle"])["total"], 0);
    assert_eq!(run_ok(dir, &["note", "search", "needle", "--include-archived"])["total"], 1);

    for args in [
        vec!["note", "update", &child_id, "--title", "X"],
        vec!["note", "append", &child_id, "--text", "X"],
        vec!["note", "move", &child_id, "--notebook", &d1_id],
        vec!["note", "tag", &child_id, "--add", "x"],
        vec!["note", "delete", &child_id],
        vec!["notebook", "update", &work_id, "--title", "Renamed"],
        vec!["notebook", "update", &work_id, "--preset"],
        vec!["stack", "rename", "S1", "S1Renamed"],
        vec!["stack", "delete", "S1"],
        vec!["tag", "rename", "t1", "t1Renamed"],
        vec!["tag", "delete", "t1"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 1, "expected READ_ONLY for {args:?}");
        assert_eq!(e.code, "READ_ONLY");
    }
    // Unarchive + rename in one command works and re-enables child note editing
    run_ok(dir, &["notebook", "update", &work_id, "--archive", "false", "--title", "WorkActive"]);
    run_ok(dir, &["note", "update", &child_id, "--title", "ChildUpdated"]);

    // RO notebook guards
    {
        let (store, _) = open_store(dir);
        store
            .save_notebook(
                &Notebook {
                    object_id: ObjectId::from("nb_ro_1"),
                    remote_object_id: None,
                    title: "ReadOnlyNB".into(),
                    owner: OwnerInfo { uid: 1024, display_name: "local".into() },
                    acl: None,
                    ver: "1".into(),
                    mtime: 10,
                    ctime: 10,
                    preset: false,
                    stack: Some("ROStack".into()),
                    archive: false,
                    perm: PermissionLevel::Ro,
                    items: 0,
                },
                false,
            )
            .unwrap();
    }
    assert_eq!(run_err(dir, &["notebook", "update", "nb_ro_1", "--title", "X"]).code, "READ_ONLY");
    assert_eq!(run_err(dir, &["notebook", "delete", "nb_ro_1"]).code, "READ_ONLY");
    assert_eq!(run_err(dir, &["stack", "rename", "ROStack", "ROStack2"]).code, "READ_ONLY");
    assert_eq!(run_err(dir, &["stack", "delete", "ROStack"]).code, "READ_ONLY");

    // Stack rename/delete errors
    assert_eq!(run_err(dir, &["stack", "rename", "S1", "S1"]).exit_code, 2);
    assert_eq!(run_err(dir, &["stack", "rename", "S1", "   "]).exit_code, 2);
    assert_eq!(run_err(dir, &["stack", "rename", "NoSuchStack", "S2"]).exit_code, 4);
    assert_eq!(run_err(dir, &["stack", "delete", "NoSuchStack"]).exit_code, 4);

    // Merging stack returns moved count, not destination total
    run_ok(dir, &["notebook", "create", "MergeDstNB", "--stack", "MergeDst"]);
    run_ok(dir, &["notebook", "create", "MergeSrcNB", "--stack", "MergeSrc"]);
    let merged = run_ok(dir, &["stack", "rename", "MergeSrc", "MergeDst"]);
    assert_eq!(merged["updated_notebooks"], 1);

    // Tag rename/delete: missing, blank, same, RO note, multi-UID (uid=0) & orphan non-matching UID
    assert_eq!(run_err(dir, &["tag", "rename", "nope", "new"]).exit_code, 4);
    assert_eq!(run_err(dir, &["tag", "delete", "nope"]).exit_code, 4);
    assert_eq!(run_err(dir, &["tag", "rename", "t1", ""]).exit_code, 2);
    assert_eq!(run_err(dir, &["tag", "rename", "t1", "t1"]).exit_code, 2);

    let mut uid0_note = base_note(&ObjectId::from(work_id.as_str()), "uid0_note", "Uid0", "<div>U0</div>");
    uid0_note.owner = OwnerInfo { uid: 0, display_name: String::new() };
    uid0_note.tags = vec!["legacy-tag".to_owned()];
    seed_note(dir, uid0_note);
    run_ok(dir, &["tag", "rename", "legacy-tag", "modern-tag"]);
    let tags_after_rename = run_ok(dir, &["tag", "list"])["tags"].as_array().unwrap().clone();
    assert_eq!(
        tags_after_rename.iter().filter(|t| t["title"] == "modern-tag").count(),
        1
    );
    assert!(!tags_after_rename.iter().any(|t| t["title"] == "legacy-tag"));

    {
        let (store, _) = open_store(dir);
        store
            .save_tag(&Tag {
                tag_id: TagId("orphan@999".into()),
                category: "tag".into(),
                title: "orphan".into(),
                item_count: 0,
            })
            .unwrap();
    }
    run_ok(dir, &["tag", "delete", "orphan"]);
    assert!(
        !run_ok(dir, &["tag", "list"])["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["title"] == "orphan")
    );

    let mut ro_tag_note = base_note(&ObjectId::from(work_id.as_str()), "ro_tag_note", "ROTag", "<div>RO</div>");
    ro_tag_note.perm = PermissionLevel::Ro;
    ro_tag_note.tags = vec!["locked-tag".to_owned()];
    seed_note(dir, ro_tag_note);
    assert_eq!(run_err(dir, &["tag", "rename", "locked-tag", "unlocked"]).code, "READ_ONLY");
    assert_eq!(run_err(dir, &["tag", "delete", "locked-tag"]).code, "READ_ONLY");

    // Smart notebook: --keyword works, invalid/non-object/mixed flags fail, eval/delete missing -> 4
    let sm = run_ok(dir, &["smart", "create", "KwSmart", "--keyword", "ChildUpdated"]);
    let sm_id = sm["object_id"].as_str().unwrap().to_owned();
    assert_eq!(run_ok(dir, &["smart", "eval", &sm_id])["total"], 1);
    assert_eq!(run_err(dir, &["smart", "create", "Bad1", "--query-json", "{" ]).exit_code, 2);
    assert_eq!(run_err(dir, &["smart", "create", "Bad2", "--query-json", "[1,2]"]).exit_code, 2);
    assert_eq!(
        run_err(dir, &["smart", "create", "Bad3", "--query-json", "{}", "--keyword", "x"]).exit_code,
        2
    );
    assert_eq!(run_err(dir, &["smart", "eval", "missing_smart"]).exit_code, 4);
    assert_eq!(run_err(dir, &["smart", "delete", "missing_smart"]).exit_code, 4);

    // Shortcut exceptions
    assert_eq!(run_err(dir, &["shortcut", "add", " ", "--category", "note"]).exit_code, 2);
    assert_eq!(
        run_err(dir, &["shortcut", "add", &child_id, "--category", "note", "--title", "  "]).exit_code,
        2
    );
    assert_eq!(
        run_err(dir, &["shortcut", "add", "x", "--category", "invalid"]).exit_code,
        2
    );
    for (cat, missing) in [
        ("note", "missing_n"),
        ("notebook", "missing_nb"),
        ("tag", "missing_t"),
        ("stack", "missing_st"),
        ("smart", "missing_sm"),
    ] {
        let e = run_err(dir, &["shortcut", "add", missing, "--category", cat]);
        assert_eq!(e.exit_code, 4, "missing {cat} shortcut target");
    }

    let pending_before_rm = run_ok(dir, &["sync", "status"])["pending_count"].as_u64().unwrap();
    assert_eq!(
        run_err(dir, &["shortcut", "remove", "nonexistent_ref", "--category", "bogus"]).exit_code,
        2
    );
    let sc_rm_missing = run_err(dir, &["shortcut", "remove", "nonexistent_ref"]);
    assert_eq!(sc_rm_missing.exit_code, 4);
    assert_eq!(
        run_ok(dir, &["sync", "status"])["pending_count"].as_u64().unwrap(),
        pending_before_rm
    );

    // To-do exceptions
    assert_eq!(run_err(dir, &["todo", "create", "  "]).exit_code, 2);
    assert_eq!(run_err(dir, &["todo", "create", "T", "--priority", "urgent"]).exit_code, 2);
    for bad_due in ["0", "-10", "1969-12-31"] {
        assert_eq!(
            run_err(dir, &["todo", "create", "T", "--due", bad_due]).exit_code,
            2
        );
    }
    assert_eq!(run_err(dir, &["todo", "create", "T", "--note", "no_note"]).exit_code, 4);

    let td = run_ok(dir, &["todo", "create", "Task"]);
    let td_id = td["object_id"].as_str().unwrap().to_owned();
    assert_eq!(run_err(dir, &["todo", "update", &td_id]).exit_code, 2);
    assert_eq!(run_err(dir, &["todo", "update", &td_id, "--due", "0"]).exit_code, 2);
    assert_eq!(run_err(dir, &["todo", "update", &td_id, "--add-subtask", "   "]).exit_code, 2);
    assert_eq!(
        run_err(dir, &["todo", "update", &td_id, "--toggle-subtask", "missing_sub"]).exit_code,
        4
    );
    assert_eq!(
        run_err(dir, &["todo", "update", &td_id, "--remove-subtask", "missing_sub"]).exit_code,
        4
    );
    assert_eq!(run_err(dir, &["todo", "delete", "missing_todo"]).exit_code, 4);

    // Subtask ID uniqueness across remove + add cycles
    let td1 = run_ok(
        dir,
        &["todo", "update", &td_id, "--add-subtask", "S1", "--add-subtask", "S2"],
    );
    let sub1 = td1["subtasks"][0]["id"].as_str().unwrap().to_owned();
    let sub2 = td1["subtasks"][1]["id"].as_str().unwrap().to_owned();
    assert_ne!(sub1, sub2);
    let td2 = run_ok(
        dir,
        &["todo", "update", &td_id, "--remove-subtask", &sub1, "--add-subtask", "S3"],
    );
    let sub3 = td2["subtasks"][1]["id"].as_str().unwrap().to_owned();
    assert_ne!(sub3, sub2);
}

#[test]
fn encrypted_note_and_attachment_security_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let nb = run_ok(dir, &["notebook", "create", "EncBoundary"]);
    let nb_id = ObjectId::from(nb["object_id"].as_str().unwrap());
    let plain = run_ok(dir, &["note", "create", "Visible", "--notebook", nb_id.as_str(), "--md", "Plain"]);
    let plain_id = plain["object_id"].as_str().unwrap().to_owned();

    // Ciphertext-only note: `encrypt = false` in DB, `content = "U2FsdGVkX1..."`
    let cipher = encrypt_note_html("<div>Top Secret</div>", "pw123").unwrap();
    let mut c_active = base_note(&nb_id, "cipher_only_active", "CipherActive", &cipher);
    c_active.brief = String::new();
    c_active.tags = vec!["cipher-tag".into()];
    seed_note(dir, c_active);

    let mut c_trash = base_note(&nb_id, "cipher_only_trash", "CipherTrash", &cipher);
    c_trash.brief = String::new();
    c_trash.recycle = true;
    seed_note(dir, c_trash);

    // Seed a shortcut & smart notebook touching encrypted notes
    {
        let (store, _) = open_store(dir);
        store
            .save_shortcut(
                &Shortcut {
                    ref_object_id: "cipher_only_active".into(),
                    owner: 1024,
                    owner_name: "local".into(),
                    category: "note".into(),
                    title: "SecretSC".into(),
                },
                false,
            )
            .unwrap();
        store
            .save_smart_notebook(
                &SmartNotebook {
                    object_id: ObjectId::from("sm_enc_seeded"),
                    remote_object_id: None,
                    title: "EncQuery".into(),
                    owner: OwnerInfo { uid: 1024, display_name: "local".into() },
                    acl: None,
                    mtime: 10,
                    ctime: 10,
                    link_id: None,
                    query: r#"{"encrypt":true}"#.into(),
                    category: "smart".into(),
                    perm: PermissionLevel::Rw,
                },
                false,
            )
            .unwrap();
    }

    // Hidden from list, search, smart eval, shortcut list; counted in status
    assert_eq!(run_ok(dir, &["note", "list"])["total"], 1);
    assert_eq!(run_ok(dir, &["note", "search", "--tag", "cipher-tag"])["total"], 0);
    assert_eq!(run_ok(dir, &["smart", "eval", "sm_enc_seeded"])["total"], 0);
    assert_eq!(run_ok(dir, &["shortcut", "list"])["shortcuts"].as_array().unwrap().len(), 0);
    let st = run_ok(dir, &["status"]);
    assert_eq!(st["counts"]["notes_active"], 1);
    assert_eq!(st["counts"]["notes_trash"], 0);
    assert_eq!(st["counts"]["notes_encrypted_hidden"], 2);

    // Direct commands on ciphertext-only note rejected with exit 3
    for args in [
        vec!["note", "get", "cipher_only_active"],
        vec!["note", "update", "cipher_only_active", "--title", "X"],
        vec!["note", "append", "cipher_only_active", "--text", "X"],
        vec!["note", "move", "cipher_only_active", "--notebook", nb_id.as_str()],
        vec!["note", "copy", "cipher_only_active"],
        vec!["note", "tag", "cipher_only_active", "--add", "x"],
        vec!["note", "delete", "cipher_only_active"],
        vec!["note", "restore", "cipher_only_trash"],
        vec!["attachment", "list", "cipher_only_active"],
        vec!["attachment", "add", "cipher_only_active", "/tmp/none"],
        vec!["attachment", "get", "cipher_only_active", "f1", "--out", "/tmp/out"],
        vec!["attachment", "remove", "cipher_only_active", "f1"],
        vec!["shortcut", "add", "cipher_only_active", "--category", "note"],
        vec!["shortcut", "remove", "cipher_only_active"],
        vec!["todo", "create", "T", "--note", "cipher_only_active"],
        vec!["todo", "list", "--note", "cipher_only_active"],
        vec!["export", "note", "cipher_only_active", "--format", "md"],
    ] {
        let e = run_err(dir, &args);
        assert_eq!(e.exit_code, 3, "expected exit 3 for {args:?}, got {e:?}");
        assert_eq!(e.code, "ENCRYPTED_NOTE_FORBIDDEN");
    }

    // Indirect: notebook delete, tag rename/delete, trash-empty, export nsx
    assert_eq!(run_err(dir, &["notebook", "delete", nb_id.as_str()]).exit_code, 3);
    assert_eq!(run_err(dir, &["tag", "rename", "cipher-tag", "x"]).exit_code, 3);
    assert_eq!(run_err(dir, &["tag", "delete", "cipher-tag"]).exit_code, 3);
    let emptied = run_ok(dir, &["note", "trash-empty"]);
    assert_eq!(emptied["skipped_encrypted"], 1);
    let nsx_out = dir.join("filtered.nsx");
    let exp = run_ok(dir, &["export", "nsx", "--out", nsx_out.to_str().unwrap()]);
    assert_eq!(exp["notes"], 1);
    assert_eq!(exp["skipped_encrypted"], 1);

    // Todo referencing a trashed encrypted note must have its note_id scrubbed on export nsx
    {
        let (store, _) = open_store(dir);
        store
            .save_todo(
                &Todo {
                    object_id: ObjectId::from("todo_cipher_trash"),
                    remote_object_id: None,
                    title: "LinkedToTrashedCipher".into(),
                    done: false,
                    due_date: None,
                    priority: TodoPriority::None,
                    reminder_offset: None,
                    note_id: Some(ObjectId::from("cipher_only_trash")),
                    new_add: true,
                    star: false,
                    parent_id: None,
                    comment: String::new(),
                    subtasks: Vec::new(),
                },
                false,
            )
            .unwrap();
    }
    let nsx_todos_out = dir.join("filtered_todos.nsx");
    let exp_todos = run_ok(
        dir,
        &["export", "nsx", "--out", nsx_todos_out.to_str().unwrap(), "--include-todos"],
    );
    assert_eq!(exp_todos["todos"], 1);
    {
        let mut archive = zip::ZipArchive::new(File::open(&nsx_todos_out).unwrap()).unwrap();
        let entry = archive.by_name("todo_cipher_trash").unwrap();
        let todo_json: Value = serde_json::from_reader(entry).unwrap();
        assert!(todo_json.get("note_id").is_none_or(Value::is_null));
    }

    // Writing ciphertext directly via --html, comment-obfuscated --html, or split-append
    assert_eq!(
        run_err(dir, &["note", "create", "T", "--html", &cipher]).exit_code,
        3
    );
    assert_eq!(
        run_err(dir, &["note", "update", &plain_id, "--html", &format!("<!--hide-->{cipher}")]).exit_code,
        3
    );
    let split_note = run_ok(dir, &["note", "create", "Split", "--html", "U2FsdGVk"]);
    let split_id = split_note["object_id"].as_str().unwrap().to_owned();
    assert_eq!(
        run_err(dir, &["note", "append", &split_id, "--html", "X1abcdefgh"]).exit_code,
        3
    );

    // smart create --query-json with truthy encrypt rejected with exit 3
    for q in [r#"{"encrypt":true}"#, r#"{"encrypt":1}"#, r#"{"encrypt":1.0}"#, r#"{"encrypt":"true"}"#] {
        assert_eq!(
            run_err(dir, &["smart", "create", "EncSmart", "--query-json", q]).exit_code,
            3
        );
    }

    // Encrypted attachment payloads: Saltv2__, raw Salted__, Base64 U2FsdGVkX1...
    let blobs_before = count_attachment_blobs(dir);
    for (idx, payload) in [
        b"Saltv2__12345678abcdefgh12345678".as_slice(),
        b"Salted__12345678abcdefgh12345678".as_slice(),
        cipher.as_bytes(),
    ]
    .iter()
    .enumerate()
    {
        let p = dir.join(format!("enc_att_{idx}.bin"));
        std::fs::write(&p, payload).unwrap();
        let e = run_err(dir, &["attachment", "add", &plain_id, p.to_str().unwrap()]);
        assert_eq!(e.exit_code, 3);
    }
    assert_eq!(count_attachment_blobs(dir), blobs_before);

    // Seed an encrypted attachment onto plain_id and check hiding/rejection
    {
        let (store, blobs) = open_store(dir);
        let mut n = store.get_note(&ObjectId::from(plain_id.as_str())).unwrap();
        let enc_fid = ObjectId::from("f_enc_hidden");
        blobs.put_attachment(&enc_fid, b"Saltv2__12345678abcdefgh12345678").unwrap();
        n.attachments.insert(
            enc_fid.as_str().to_owned(),
            Attachment {
                file_id: enc_fid,
                remote_file_id: None,
                parent_id: n.object_id.clone(),
                md5: "ff".into(),
                path: "blobs/attachments/f_enc_hidden.bin".into(),
                filename: "enc.bin".into(),
                size: 32,
                width: 0,
                height: 0,
                mime_type: "application/octet-stream".into(),
                ctime: 1,
                ref_id: Some("f_enc_hidden".into()),
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: true,
                extra: None,
            },
        );
        store.save_note(&n, false).unwrap();
    }
    assert_eq!(
        run_ok(dir, &["attachment", "list", &plain_id])["attachments"].as_array().unwrap().len(),
        0
    );
    assert_eq!(
        run_ok(dir, &["note", "get", &plain_id])["attachments"].as_array().unwrap().len(),
        0
    );
    assert_eq!(
        run_err(dir, &["attachment", "get", &plain_id, "f_enc_hidden", "--out", dir.join("o.bin").to_str().unwrap()]).exit_code,
        3
    );
    assert_eq!(
        run_err(dir, &["attachment", "remove", &plain_id, "f_enc_hidden"]).exit_code,
        3
    );
    assert_eq!(run_err(dir, &["note", "copy", &plain_id]).exit_code, 3);
    let exp_with_enc_att = run_ok(dir, &["export", "nsx", "--out", dir.join("clean2.nsx").to_str().unwrap()]);
    assert_eq!(exp_with_enc_att["attachments"], 0);

    // Import NSX containing encrypted attachment blob -> rejected with exit 3 and 0 mutations
    let clean_dir = dir.join("clean_import_profile");
    let enc_att_nsx = dir.join("enc_att.nsx");
    let digest = ds_core::md5::md5_hex(b"Saltv2__12345678abcdefgh12345678");
    let note_json = serde_json::json!({
        "category": "note",
        "parent_id": "nb1",
        "title": "HasEncAtt",
        "content": "<div>Hi</div>",
        "ctime": 1,
        "mtime": 1,
        "encrypt": false,
        "tag": [],
        "attachment": {
            "a1": {
                "md5": digest,
                "name": "secret.bin",
                "size": 32,
                "type": "application/octet-stream"
            }
        }
    });
    write_test_zip(
        &enc_att_nsx,
        &[
            ("config.json", br#"{"notebook":["nb1"],"note":["n1"],"todo":[]}"#),
            ("nb1", br#"{"category":"notebook","title":"NB","ctime":1,"mtime":1}"#),
            ("n1", note_json.to_string().as_bytes()),
            (&format!("file_{digest}"), b"Saltv2__12345678abcdefgh12345678"),
        ],
    );
    assert_eq!(
        run_err(&clean_dir, &["import", "nsx", enc_att_nsx.to_str().unwrap()]).exit_code,
        3
    );
    assert_eq!(run_ok(&clean_dir, &["status"])["counts"]["notes_active"], 0);
    assert_eq!(count_attachment_blobs(&clean_dir), 0);
}

#[test]
fn attachment_io_nsx_and_storage_corruption_exceptions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    run_ok(dir, &["notebook", "create", "IO"]);
    let n = run_ok(dir, &["note", "create", "AttNote", "--md", "Body"]);
    let nid = n["object_id"].as_str().unwrap().to_owned();

    // attachment add exceptions
    assert_eq!(
        run_err(dir, &["attachment", "add", &nid, dir.join("missing.bin").to_str().unwrap()]).exit_code,
        1
    );
    let some_dir = dir.join("a_dir");
    std::fs::create_dir_all(&some_dir).unwrap();
    assert_eq!(
        run_err(dir, &["attachment", "add", &nid, some_dir.to_str().unwrap()]).exit_code,
        1
    );
    assert_eq!(run_err(dir, &["attachment", "add", &nid, "/"]).exit_code, 2);

    let pdf_path = dir.join("doc.pdf");
    std::fs::write(&pdf_path, b"%PDF-1.4").unwrap();
    assert_eq!(
        run_err(dir, &["attachment", "add", &nid, pdf_path.to_str().unwrap(), "--inline"]).exit_code,
        2
    );

    // Extensionless file named `pdf` gets application/octet-stream
    let extless = dir.join("pdf");
    std::fs::write(&extless, b"plain").unwrap();
    let att_extless = run_ok(dir, &["attachment", "add", &nid, extless.to_str().unwrap()]);
    assert_eq!(att_extless["mime_type"], "application/octet-stream");

    // Corrupt .png & 0-byte file succeed safely
    let corrupt_png = dir.join("bad.png");
    std::fs::write(&corrupt_png, b"not-actually-a-png").unwrap();
    let att_png = run_ok(dir, &["attachment", "add", &nid, corrupt_png.to_str().unwrap()]);
    assert_eq!(att_png["width"], 800);
    assert_eq!(att_png["height"], 600);

    let empty_file = dir.join("empty.txt");
    std::fs::write(&empty_file, b"").unwrap();
    let att_empty = run_ok(dir, &["attachment", "add", &nid, empty_file.to_str().unwrap()]);
    assert_eq!(att_empty["size"], 0);

    // attachment get exceptions
    assert_eq!(
        run_err(dir, &["attachment", "get", &nid, "missing_fid", "--out", dir.join("x").to_str().unwrap()]).exit_code,
        4
    );
    let fid_empty = att_empty["file_id"].as_str().unwrap().to_owned();
    assert_eq!(
        run_err(dir, &["attachment", "get", &nid, &fid_empty, "--out", some_dir.to_str().unwrap()]).exit_code,
        1
    );
    std::fs::remove_file(dir.join("blobs/attachments").join(format!("{fid_empty}.bin"))).unwrap();
    assert_eq!(
        run_err(dir, &["attachment", "get", &nid, &fid_empty, "--out", dir.join("x").to_str().unwrap()]).exit_code,
        4
    );

    // export to directory fails cleanly; export nsx counts missing blob
    assert_eq!(
        run_err(dir, &["export", "note", &nid, "--format", "md", "--out", some_dir.to_str().unwrap()]).exit_code,
        1
    );
    assert_eq!(
        run_err(dir, &["export", "nsx", "--out", some_dir.to_str().unwrap()]).exit_code,
        1
    );
    assert_eq!(
        run_err(dir, &["export", "note", &nid, "--format", "rst"]).exit_code,
        2
    );
    let nsx_missing = dir.join("with_missing.nsx");
    let exp_stats = run_ok(dir, &["export", "nsx", "--out", nsx_missing.to_str().unwrap()]);
    assert_eq!(exp_stats["skipped_missing_blobs"], 1);

    // import nsx malformed inputs
    assert_eq!(
        run_err(dir, &["import", "nsx", dir.join("nope.nsx").to_str().unwrap()]).exit_code,
        1
    );
    let zero_nsx = dir.join("zero.nsx");
    std::fs::write(&zero_nsx, b"").unwrap();
    assert_eq!(run_err(dir, &["import", "nsx", zero_nsx.to_str().unwrap()]).exit_code, 1);

    let sevenz_nsx = dir.join("sevenz.nsx");
    std::fs::write(&sevenz_nsx, [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 0]).unwrap();
    assert_eq!(run_err(dir, &["import", "nsx", sevenz_nsx.to_str().unwrap()]).exit_code, 1);

    let rand_nsx = dir.join("rand.nsx");
    std::fs::write(&rand_nsx, b"not-a-zip-at-all").unwrap();
    assert_eq!(run_err(dir, &["import", "nsx", rand_nsx.to_str().unwrap()]).exit_code, 1);

    let no_cfg = dir.join("no_cfg.nsx");
    write_test_zip(&no_cfg, &[("other.txt", b"hello")]);
    assert_eq!(run_err(dir, &["import", "nsx", no_cfg.to_str().unwrap()]).exit_code, 1);

    let bad_cfg = dir.join("bad_cfg.nsx");
    write_test_zip(&bad_cfg, &[("config.json", b"{not-json")]);
    assert_eq!(run_err(dir, &["import", "nsx", bad_cfg.to_str().unwrap()]).exit_code, 1);

    let missing_entry = dir.join("missing_entry.nsx");
    write_test_zip(
        &missing_entry,
        &[("config.json", br#"{"notebook":["nb1"],"note":["n1"],"todo":[]}"#)],
    );
    assert_eq!(run_err(dir, &["import", "nsx", missing_entry.to_str().unwrap()]).exit_code, 1);

    // Valid NSX import: sanitizes XSS, sets att.path under blobs/attachments/, sets owner, round-trips attachment
    let payload = b"roundtrip-attachment-bytes";
    let digest = ds_core::md5::md5_hex(payload);
    let good_nsx = dir.join("good.nsx");
    let good_note = serde_json::json!({
        "category": "note",
        "parent_id": "nb1",
        "title": "ImportedNote",
        "content": r#"<div><script>alert(1)</script><p onclick="bad()">Clean</p></div>"#,
        "ctime": 100,
        "mtime": 200,
        "encrypt": false,
        "tag": ["imp"],
        "attachment": {
            "a1": {
                "md5": digest,
                "name": "doc.txt",
                "size": payload.len(),
                "type": "text/plain"
            }
        }
    });
    write_test_zip(
        &good_nsx,
        &[
            ("config.json", br#"{"notebook":["nb1"],"note":["n1"],"todo":[]}"#),
            ("nb1", br#"{"category":"notebook","title":"ImpNB","ctime":100,"mtime":200}"#),
            ("n1", good_note.to_string().as_bytes()),
            (&format!("file_{digest}"), payload),
        ],
    );
    let imp_dir = dir.join("imp_profile");
    let imp_res = run_ok(&imp_dir, &["import", "nsx", good_nsx.to_str().unwrap()]);
    assert_eq!(imp_res["notes"], 1);
    let list = run_ok(&imp_dir, &["note", "list"]);
    let imp_nid = list["notes"][0]["object_id"].as_str().unwrap().to_owned();
    let got_imp = run_ok(&imp_dir, &["note", "get", &imp_nid, "--format", "html"]);
    let imp_html = got_imp["content"].as_str().unwrap();
    assert!(!imp_html.contains("<script"));
    assert!(!imp_html.contains("onclick"));
    assert!(imp_html.contains("Clean"));

    let (imp_store, imp_blobs) = open_store(&imp_dir);
    let loaded_note = imp_store.get_note(&ObjectId::from(imp_nid.as_str())).unwrap();
    assert_eq!(loaded_note.owner.uid, 1024);
    let att_obj = loaded_note.attachments.values().next().unwrap();
    assert!(att_obj.path.starts_with("blobs/attachments/"));
    imp_blobs.resolve_rel_path(&att_obj.path).unwrap();

    let dl = dir.join("dl_imp.txt");
    run_ok(
        &imp_dir,
        &["attachment", "get", &imp_nid, att_obj.file_id.as_str(), "--out", dl.to_str().unwrap()],
    );
    assert_eq!(std::fs::read(&dl).unwrap(), payload);

    // Corrupt SQLite DB bytes -> exit 1 INTERNAL_ERROR
    let corrupt_dir = dir.join("corrupt_db");
    std::fs::create_dir_all(&corrupt_dir).unwrap();
    std::fs::write(corrupt_dir.join("notestation.db"), b"corrupt-sqlite-bytes").unwrap();
    let db_err = run_err(&corrupt_dir, &["status"]);
    assert_eq!(db_err.exit_code, 1);
    assert_eq!(db_err.code, "INTERNAL_ERROR");

    // --data-dir pointing to an existing regular file -> exit 1 INTERNAL_ERROR
    let file_as_dir = dir.join("regular_file");
    std::fs::write(&file_as_dir, b"not-a-dir").unwrap();
    let dir_err = run_err(&file_as_dir, &["status"]);
    assert_eq!(dir_err.exit_code, 1);
    assert_eq!(dir_err.code, "INTERNAL_ERROR");

    // sync run when unlinked -> exit 1 INTERNAL_ERROR
    let sync_err = run_err(dir, &["sync", "run"]);
    assert_eq!(sync_err.exit_code, 1);
    assert_eq!(sync_err.code, "INTERNAL_ERROR");
}

#[test]
fn compiled_binary_exception_contracts() {
    let bin = env!("CARGO_BIN_EXE_ds-note-cli");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();

    // Help / Version / Empty args -> exit 0 on stdout, empty stderr
    for args in [vec![], vec!["-h"], vec!["--help"], vec!["-V"], vec!["--version"]] {
        let out = Command::new(bin).args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        assert!(!out.stdout.is_empty());
        assert!(out.stderr.is_empty());
    }

    // Exit 0: schema & status
    let schema = Command::new(bin).args(["--compact", "schema"]).output().unwrap();
    assert_eq!(schema.status.code(), Some(0));
    assert!(schema.stderr.is_empty());
    let schema_json: Value = serde_json::from_slice(&schema.stdout).unwrap();
    assert_eq!(schema_json["ok"], true);

    // Exit 2: AMBIGUOUS_MATCH & INVALID_ARGS
    Command::new(bin)
        .args(["--data-dir", dir, "notebook", "create", "DupBin"])
        .output()
        .unwrap();
    Command::new(bin)
        .args(["--data-dir", dir, "notebook", "create", "DupBin"])
        .output()
        .unwrap();
    let amb = Command::new(bin)
        .args(["--data-dir", dir, "notebook", "get", "DupBin"])
        .output()
        .unwrap();
    assert_eq!(amb.status.code(), Some(2));
    assert!(amb.stdout.is_empty());
    let amb_json: Value = serde_json::from_slice(&amb.stderr).unwrap();
    assert_eq!(amb_json["ok"], false);
    assert_eq!(amb_json["error"]["code"], "AMBIGUOUS_MATCH");

    // Exit 1: INTERNAL_ERROR (unlinked sync run), READ_ONLY (archived notebook), NOTE_IN_TRASH
    let sync_fail = Command::new(bin)
        .args(["--data-dir", dir, "sync", "run"])
        .output()
        .unwrap();
    assert_eq!(sync_fail.status.code(), Some(1));
    assert!(sync_fail.stdout.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&sync_fail.stderr).unwrap()["error"]["code"],
        "INTERNAL_ERROR"
    );

    let nb = run_ok(tmp.path(), &["notebook", "create", "ArchBin"]);
    let nb_id = nb["object_id"].as_str().unwrap().to_owned();
    let note = run_ok(tmp.path(), &["note", "create", "TrashBin", "--notebook", &nb_id]);
    let nid = note["object_id"].as_str().unwrap().to_owned();
    run_ok(tmp.path(), &["note", "delete", &nid]);
    let in_trash = Command::new(bin)
        .args(["--data-dir", dir, "note", "update", &nid, "--title", "X"])
        .output()
        .unwrap();
    assert_eq!(in_trash.status.code(), Some(1));
    assert!(in_trash.stdout.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&in_trash.stderr).unwrap()["error"]["code"],
        "NOTE_IN_TRASH"
    );

    run_ok(tmp.path(), &["notebook", "update", &nb_id, "--archive", "true"]);
    let ro = Command::new(bin)
        .args(["--data-dir", dir, "note", "create", "Blocked", "--notebook", &nb_id])
        .output()
        .unwrap();
    assert_eq!(ro.status.code(), Some(1));
    assert!(ro.stdout.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&ro.stderr).unwrap()["error"]["code"],
        "READ_ONLY"
    );

    // Exit 3: ENCRYPTED_NOTE_FORBIDDEN
    let cipher = encrypt_note_html("<div>Secret</div>", "pw").unwrap();
    seed_note(tmp.path(), base_note(&ObjectId::from(nb_id.as_str()), "enc_bin_ex", "Enc", &cipher));
    let enc = Command::new(bin)
        .args(["--data-dir", dir, "note", "get", "enc_bin_ex"])
        .output()
        .unwrap();
    assert_eq!(enc.status.code(), Some(3));
    assert!(enc.stdout.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&enc.stderr).unwrap()["error"]["code"],
        "ENCRYPTED_NOTE_FORBIDDEN"
    );

    // Exit 4: NOT_FOUND
    let nf = Command::new(bin)
        .args(["--data-dir", dir, "note", "get", "missing_bin_note"])
        .output()
        .unwrap();
    assert_eq!(nf.status.code(), Some(4));
    assert!(nf.stdout.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&nf.stderr).unwrap()["error"]["code"],
        "NOT_FOUND"
    );

    // Invalid UTF-8 piped directly to binary stdin
    let mut child = Command::new(bin)
        .args(["--data-dir", dir, "note", "create", "Utf8Pipe", "--md", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&[0xff, 0xfe, 0xfd]).unwrap();
    let pipe_out = child.wait_with_output().unwrap();
    assert_eq!(pipe_out.status.code(), Some(2));
    assert!(pipe_out.stdout.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&pipe_out.stderr).unwrap()["error"]["code"],
        "INVALID_ARGS"
    );

    // Env var precedence: empty XDG_DATA_HOME="" + DS_NOTE_DATA_DIR=<tmp>
    let env_dir = tmp.path().join("env_profile");
    let env_out = Command::new(bin)
        .env("XDG_DATA_HOME", "")
        .env("DS_NOTE_DATA_DIR", &env_dir)
        .args(["--compact", "status"])
        .output()
        .unwrap();
    assert_eq!(env_out.status.code(), Some(0));
    let env_json: Value = serde_json::from_slice(&env_out.stdout).unwrap();
    assert_eq!(env_json["data"]["data_dir"], env_dir.to_str().unwrap());
}
