//! AI-friendly CLI engine for `ds-note-rs` (encrypted notes strictly forbidden).

#![forbid(unsafe_code)]

mod cmd_ai;
mod cmd_io;
mod cmd_note;
mod cmd_org;
mod cmd_web;
mod mcp;
mod mcp_tools;

use ds_core::crypto::{is_encrypted_attachment_blob, is_salted_ciphertext};
use ds_storage::{CredentialVault, FsBlobStore, SqliteNoteStore};
use ds_types::{
    Attachment, BlobStore as _, Note, NoteStore as _, NoteSummary, Notebook, ObjectId, OwnerInfo,
    PermissionLevel, StorageError, SyncActionKind, SyncQueueItem, VaultStore as _,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) const MAX_CLI_TEXT_INPUT_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_CLI_ATTACHMENT_BYTES: u64 = 256 * 1024 * 1024;

/// Successful CLI response payload.
#[derive(Debug, Clone, PartialEq)]
pub enum CliOutput {
    /// Structured JSON data wrapped in `{"ok": true, "data": ...}` by the binary.
    Json(Value),
    /// Raw text output (e.g. `note get --raw`, `export note` without `--out`).
    Raw(String),
    /// Command already wrote directly to stdout (e.g. interactive stdio `mcp` server).
    Silent,
}

/// Structured CLI error with deterministic exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub code: &'static str,
    pub message: String,
    pub exit_code: u8,
}

impl CliError {
    #[must_use]
    pub fn usage(message: impl Into<String>) -> Self {
        Self { code: "INVALID_ARGS", message: message.into(), exit_code: 2 }
    }

    #[must_use]
    pub fn encrypted(message: impl Into<String>) -> Self {
        Self { code: "ENCRYPTED_NOTE_FORBIDDEN", message: message.into(), exit_code: 3 }
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self { code: "NOT_FOUND", message: message.into(), exit_code: 4 }
    }

    #[must_use]
    pub fn ambiguous(message: impl Into<String>) -> Self {
        Self { code: "AMBIGUOUS_MATCH", message: message.into(), exit_code: 2 }
    }

    #[must_use]
    pub fn read_only(message: impl Into<String>) -> Self {
        Self { code: "READ_ONLY", message: message.into(), exit_code: 1 }
    }

    #[must_use]
    pub fn note_in_trash(message: impl Into<String>) -> Self {
        Self { code: "NOTE_IN_TRASH", message: message.into(), exit_code: 1 }
    }

    #[must_use]
    pub fn runtime(message: impl Into<String>) -> Self {
        Self { code: "INTERNAL_ERROR", message: message.into(), exit_code: 1 }
    }
}

impl From<StorageError> for CliError {
    fn from(err: StorageError) -> Self {
        match err {
            StorageError::NotFound(msg) => Self::not_found(msg),
            other => Self::runtime(other.to_string()),
        }
    }
}

/// Parsed command-line arguments with strict unused-flag and extra-positional validation.
#[derive(Debug, Default)]
pub(crate) struct Args {
    pub pos: Vec<String>,
    flags: BTreeMap<String, Vec<String>>,
    bools: BTreeMap<String, bool>,
}

const VALUE_FLAGS: &[&str] = &[
    "data-dir", "notebook", "tag", "sort", "dir", "limit", "offset", "title", "keyword", "from",
    "to", "date-field", "format", "md", "md-file", "html", "html-file", "text", "source-url",
    "location", "add", "remove", "stack", "archive", "query-json", "category", "out", "done",
    "priority", "note", "due", "star", "comment", "add-subtask", "toggle-subtask",
    "remove-subtask", "max-push", "id", "kind", "base-url", "model", "name", "api-key",
    "api-key-env", "temperature", "max-tokens", "timeout-secs", "profile", "template", "system",
    "description", "scope", "prompt", "action", "lang", "glossary", "locale", "urls-file",
];

const BOOL_FLAGS: &[&str] = &[
    "local-only", "compact", "help", "version", "include-archived", "include-subtags", "trash",
    "all-tags", "raw", "clear-tags", "clear-stack", "preset", "permanent", "inline", "starred",
    "star", "include-todos", "force", "activate", "apply", "prepend", "move-notebook", "save",
    "bilingual", "plain", "create-note", "auto-assign", "no-ai", "no-summary", "no-tags",
];

impl Args {
    pub(crate) fn from_parts(
        pos: Vec<String>,
        flags: BTreeMap<String, Vec<String>>,
        bools: BTreeMap<String, bool>,
    ) -> Self {
        Self { pos, flags, bools }
    }

    fn parse(raw: &[String]) -> Result<Self, CliError> {
        let mut parsed = Self::default();
        let mut i = 0usize;
        while i < raw.len() {
            let token = &raw[i];
            if token == "--" {
                parsed.pos.extend(raw[i + 1..].iter().cloned());
                break;
            }
            if token == "-h" {
                parsed.bools.insert("help".to_owned(), true);
                i += 1;
                continue;
            }
            if token == "-V" {
                parsed.bools.insert("version".to_owned(), true);
                i += 1;
                continue;
            }
            if let Some(rest) = token.strip_prefix("--") {
                if let Some((name, val)) = rest.split_once('=') {
                    if VALUE_FLAGS.contains(&name) {
                        parsed.flags.entry(name.to_owned()).or_default().push(val.to_owned());
                    } else if BOOL_FLAGS.contains(&name) {
                        let b = parse_bool_str(val, name)?;
                        parsed.bools.insert(name.to_owned(), b);
                    } else {
                        return Err(CliError::usage(format!("unknown flag: --{name}")));
                    }
                    i += 1;
                } else if rest == "star" {
                    // `--star` works both as a boolean flag (`todo create --star`) and `--star true|false` (`todo update`).
                    if let Some(next) = raw.get(i + 1)
                        && (next.eq_ignore_ascii_case("true") || next.eq_ignore_ascii_case("false"))
                    {
                        parsed.flags.entry("star".to_owned()).or_default().push(next.clone());
                        i += 2;
                    } else {
                        parsed.bools.insert("star".to_owned(), true);
                        i += 1;
                    }
                } else if VALUE_FLAGS.contains(&rest) {
                    let Some(val) = raw.get(i + 1) else {
                        return Err(CliError::usage(format!("missing value for --{rest}")));
                    };
                    parsed.flags.entry(rest.to_owned()).or_default().push(val.clone());
                    i += 2;
                } else if BOOL_FLAGS.contains(&rest) {
                    parsed.bools.insert(rest.to_owned(), true);
                    i += 1;
                } else {
                    return Err(CliError::usage(format!("unknown flag: --{rest}")));
                }
            } else {
                parsed.pos.push(token.clone());
                i += 1;
            }
        }
        Ok(parsed)
    }

    pub fn take_bool(&mut self, name: &str) -> bool {
        self.bools.remove(name).unwrap_or(false)
    }

    pub fn take_star_opt(&mut self) -> Result<Option<bool>, CliError> {
        let bool_val = self.bools.remove("star");
        let flag_vals = self.flags.remove("star");
        match (bool_val, flag_vals) {
            (Some(_), Some(_)) => Err(CliError::usage("--star may only be specified once")),
            (None, Some(mut vals)) => {
                if vals.len() > 1 {
                    return Err(CliError::usage("--star may only be specified once"));
                }
                let val = vals.pop().expect("single star value");
                parse_bool_str(&val, "star").map(Some)
            }
            (Some(b), None) => Ok(Some(b)),
            (None, None) => Ok(None),
        }
    }

    pub fn take_opt(&mut self, name: &str) -> Result<Option<String>, CliError> {
        let Some(mut vals) = self.flags.remove(name) else {
            return Ok(None);
        };
        if vals.len() > 1 {
            return Err(CliError::usage(format!("--{name} may only be specified once")));
        }
        Ok(vals.pop())
    }

    pub fn take_req(&mut self, name: &str) -> Result<String, CliError> {
        self.take_opt(name)?
            .ok_or_else(|| CliError::usage(format!("missing required flag: --{name}")))
    }

    pub fn take_multi(&mut self, name: &str) -> Vec<String> {
        self.flags.remove(name).unwrap_or_default()
    }

    pub fn take_usize(&mut self, name: &str) -> Result<Option<usize>, CliError> {
        self.take_opt(name)?
            .map(|v| v.parse::<usize>().map_err(|_| CliError::usage(format!("invalid integer for --{name}: {v}"))))
            .transpose()
    }

    pub fn finish(&self, used_pos: usize) -> Result<(), CliError> {
        if self.pos.len() > used_pos {
            return Err(CliError::usage(format!("unexpected argument: {}", self.pos[used_pos])));
        }
        if let Some(k) = self.flags.keys().next() {
            return Err(CliError::usage(format!("unsupported flag for this command: --{k}")));
        }
        if let Some(k) = self.bools.keys().next() {
            return Err(CliError::usage(format!("unsupported flag for this command: --{k}")));
        }
        Ok(())
    }

    pub fn req_pos(&self, idx: usize, label: &str) -> Result<&str, CliError> {
        self.pos
            .get(idx)
            .map(String::as_str)
            .ok_or_else(|| CliError::usage(format!("missing required argument: <{label}>")))
    }
}

pub(crate) fn parse_bool_str(raw: &str, flag: &str) -> Result<bool, CliError> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        _ => Err(CliError::usage(format!("invalid boolean for --{flag}: {raw} (expected true|false)"))),
    }
}

pub(crate) fn require_non_empty_path(raw: &str, label: &str) -> Result<(), CliError> {
    if raw.trim().is_empty() {
        return Err(CliError::usage(format!("{label} must not be empty")));
    }
    Ok(())
}

pub(crate) fn reject_symlink_output(path: &Path) -> Result<(), CliError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(CliError::usage(format!(
            "refusing to write through symlink output path '{}'",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CliError::runtime(format!("inspect '{}': {e}", path.display()))),
    }
}

/// Shared execution context backed by local SQLite, blob store, and credential vault.
pub(crate) struct CliCtx {
    pub data_dir: PathBuf,
    pub store: SqliteNoteStore,
    pub blobs: Arc<FsBlobStore>,
    pub vault: Arc<CredentialVault>,
    pub enqueue_sync: bool,
    pub stdin_override: Option<Vec<u8>>,
    pub allow_stdin_dash: bool,
}

impl CliCtx {
    fn open(data_dir: PathBuf, local_only: bool, stdin_override: Option<&[u8]>) -> Result<Self, CliError> {
        let blobs = Arc::new(FsBlobStore::new(&data_dir)?);
        let store = SqliteNoteStore::open(data_dir.join("notestation.db"))?
            .with_search_index_enabled(false)
            .with_blob_store(blobs.clone());
        let vault = Arc::new(CredentialVault::open(&data_dir)?);
        Ok(Self {
            data_dir,
            store,
            blobs,
            vault,
            enqueue_sync: !local_only,
            stdin_override: stdin_override.map(ToOwned::to_owned),
            allow_stdin_dash: true,
        })
    }

    pub fn owner_info(&self) -> OwnerInfo {
        self.vault
            .load_server_info()
            .ok()
            .flatten()
            .map_or_else(
                || OwnerInfo { uid: 1024, display_name: "local".to_owned() },
                |s| OwnerInfo { uid: s.uid, display_name: s.username },
            )
    }

    pub fn is_encrypted_note(note: &Note) -> bool {
        note.encrypt || is_salted_ciphertext(&note.content)
    }

    pub fn is_note_summary_encrypted(&self, summary: &NoteSummary) -> Result<bool, CliError> {
        if summary.encrypt || is_salted_ciphertext(&summary.brief) {
            return Ok(true);
        }
        Ok(self.store.is_note_encrypted(&summary.object_id)?)
    }

    pub fn is_encrypted_attachment(&self, att: &Attachment) -> Result<bool, CliError> {
        if att.encrypt {
            return Ok(true);
        }
        match self.blobs.read_attachment_prefix(&att.file_id, 16) {
            Ok(bytes) => Ok(is_encrypted_attachment_blob(&bytes)),
            Err(StorageError::NotFound(_)) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub fn filter_unencrypted_summaries(
        &self,
        notes: Vec<NoteSummary>,
    ) -> Result<Vec<NoteSummary>, CliError> {
        if notes.is_empty() {
            return Ok(notes);
        }
        let check_ids: Vec<&str> = notes
            .iter()
            .filter(|n| !n.encrypt && !is_salted_ciphertext(&n.brief))
            .map(|n| n.object_id.as_str())
            .collect();
        let db_encrypted = if check_ids.is_empty() {
            HashSet::new()
        } else {
            self.store.encrypted_note_ids_among(&check_ids)?
        };
        Ok(notes
            .into_iter()
            .filter(|n| {
                !n.encrypt
                    && !is_salted_ciphertext(&n.brief)
                    && !db_encrypted.contains(&n.object_id)
            })
            .collect())
    }

    pub fn archived_notebook_ids(&self) -> Result<HashSet<ObjectId>, CliError> {
        Ok(self.store.archived_notebook_ids()?)
    }

    pub fn get_unencrypted_note(&self, note_id: &ObjectId) -> Result<Note, CliError> {
        let note = self.store.get_note(note_id)?;
        if Self::is_encrypted_note(&note) {
            return Err(CliError::encrypted(format!(
                "encrypted note '{}' cannot be accessed or modified via CLI",
                note_id.as_str()
            )));
        }
        Ok(note)
    }

    pub fn ensure_writable_note_permission(&self, note: &Note) -> Result<(), CliError> {
        if note.archive || note.perm == PermissionLevel::Ro {
            return Err(CliError::read_only(format!(
                "note '{}' is archived or read-only",
                note.object_id
            )));
        }
        if let Some(parent_nb) = self.store.get_notebook(&note.parent_id)?
            && (parent_nb.archive || parent_nb.perm == PermissionLevel::Ro)
        {
            return Err(CliError::read_only(format!(
                "notebook '{}' ({}) is archived or read-only",
                parent_nb.title, parent_nb.object_id
            )));
        }
        Ok(())
    }

    pub fn ensure_editable_note(&self, note: &Note) -> Result<(), CliError> {
        if Self::is_encrypted_note(note) {
            return Err(CliError::encrypted(format!(
                "encrypted note '{}' cannot be accessed or modified via CLI",
                note.object_id
            )));
        }
        if note.recycle {
            return Err(CliError::note_in_trash(format!(
                "note '{}' is in Recycle Bin; restore it first",
                note.object_id
            )));
        }
        self.ensure_writable_note_permission(note)
    }

    pub fn resolve_notebook(&self, id_or_title: &str) -> Result<Notebook, CliError> {
        let notebooks = self.store.list_notebooks()?;
        if let Some(nb) = notebooks.iter().find(|n| n.object_id.as_str() == id_or_title) {
            return Ok(nb.clone());
        }
        let matches: Vec<Notebook> = notebooks
            .into_iter()
            .filter(|n| n.title == id_or_title)
            .collect();
        match matches.len() {
            0 => Err(CliError::not_found(format!("notebook '{id_or_title}'"))),
            1 => Ok(matches.into_iter().next().expect("single notebook")),
            _ => {
                let ids: Vec<&str> = matches.iter().map(|n| n.object_id.as_str()).collect();
                Err(CliError::ambiguous(format!(
                    "multiple notebooks named '{id_or_title}': {}; pass notebook object_id",
                    ids.join(", ")
                )))
            }
        }
    }

    pub fn ensure_writable_notebook(nb: &Notebook) -> Result<(), CliError> {
        if nb.archive || nb.perm == PermissionLevel::Ro {
            return Err(CliError::read_only(format!(
                "notebook '{}' ({}) is archived or read-only",
                nb.title, nb.object_id
            )));
        }
        Ok(())
    }

    pub fn default_notebook_id(&self) -> Result<ObjectId, CliError> {
        let nbs = self.store.list_notebooks()?;
        nbs.iter()
            .find(|n| n.preset && !n.archive && n.perm == PermissionLevel::Rw)
            .or_else(|| nbs.iter().find(|n| !n.archive && n.perm == PermissionLevel::Rw))
            .map(|n| n.object_id.clone())
            .ok_or_else(|| CliError::not_found("no writable active notebook exists; create one first"))
    }

    pub fn save_note_respecting_sync(&self, note: &Note, expected_ver: Option<&str>) -> Result<(), CliError> {
        if self.enqueue_sync {
            self.store.save_note_revision(note, expected_ver)?;
        } else {
            self.store.save_note_with_local_snapshot(note)?;
        }
        Ok(())
    }

    pub fn enqueue_action(
        &self,
        action: SyncActionKind,
        source_id: ObjectId,
        payload: Value,
    ) -> Result<(), CliError> {
        use ds_types::NoteStore as _;
        if !self.enqueue_sync {
            return Ok(());
        }
        self.store.enqueue_sync(&SyncQueueItem {
            id: 0,
            action,
            source_id,
            payload_json: payload.to_string(),
            ctime: chrono::Utc::now().timestamp(),
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })?;
        Ok(())
    }

    pub fn read_stdin_string(&self) -> Result<String, CliError> {
        if let Some(ref bytes) = self.stdin_override {
            if bytes.len() > MAX_CLI_TEXT_INPUT_BYTES {
                return Err(CliError::usage(format!(
                    "stdin input exceeds {MAX_CLI_TEXT_INPUT_BYTES}-byte limit"
                )));
            }
            return String::from_utf8(bytes.clone())
                .map_err(|e| CliError::usage(format!("stdin is not valid UTF-8: {e}")));
        }
        let mut bytes = Vec::new();
        std::io::stdin()
            .take((MAX_CLI_TEXT_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| CliError::runtime(format!("read stdin: {e}")))?;
        if bytes.len() > MAX_CLI_TEXT_INPUT_BYTES {
            return Err(CliError::usage(format!(
                "stdin input exceeds {MAX_CLI_TEXT_INPUT_BYTES}-byte limit"
            )));
        }
        String::from_utf8(bytes)
            .map_err(|e| CliError::usage(format!("stdin is not valid UTF-8: {e}")))
    }
}

/// Resolves the `ds-note-rs` profile directory using the same precedence as the desktop app.
#[must_use]
pub fn resolve_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DS_NOTE_DATA_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()))
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .map(|h| h.join(".local").join("share"))
        })
        .unwrap_or_else(std::env::temp_dir)
        .join("ds-note-rs")
}

/// Executes a CLI invocation and returns `(output, compact_json)`.
pub fn run_cli(raw_args: &[String], stdin_override: Option<&[u8]>) -> Result<(CliOutput, bool), CliError> {
    let mut args = Args::parse(raw_args)?;
    let compact = args.take_bool("compact");
    let local_only = args.take_bool("local-only");
    let data_dir_opt = args.take_opt("data-dir")?;
    if let Some(ref raw_dir) = data_dir_opt {
        require_non_empty_path(raw_dir, "--data-dir")?;
    }

    if args.take_bool("version") {
        return Ok((CliOutput::Raw(format!("ds-note-cli {}", env!("CARGO_PKG_VERSION"))), compact));
    }
    if args.take_bool("help") || args.pos.is_empty() {
        return Ok((CliOutput::Raw(help_text().to_owned()), compact));
    }

    let cmd = args.pos[0].as_str();
    if cmd == "schema" {
        args.finish(1)?;
        return Ok((CliOutput::Json(cli_schema()), compact));
    }
    if !matches!(
        cmd,
        "status"
            | "notebook"
            | "nb"
            | "stack"
            | "note"
            | "tag"
            | "smart"
            | "shortcut"
            | "attachment"
            | "att"
            | "todo"
            | "export"
            | "import"
            | "sync"
            | "mcp"
            | "ai"
            | "web"
    ) {
        return Err(CliError::usage(format!("unknown command: {cmd}")));
    }

    let data_dir = data_dir_opt.map_or_else(resolve_data_dir, PathBuf::from);
    let mut ctx = CliCtx::open(data_dir, local_only, stdin_override)?;

    let out = match cmd {
        "status" => {
            args.finish(1)?;
            cmd_status(&ctx)?
        }
        "notebook" | "nb" => cmd_org::handle_notebook(&ctx, &mut args)?,
        "stack" => cmd_org::handle_stack(&ctx, &mut args)?,
        "note" => cmd_note::handle_note(&ctx, &mut args)?,
        "tag" => cmd_org::handle_tag(&ctx, &mut args)?,
        "smart" => cmd_org::handle_smart(&ctx, &mut args)?,
        "shortcut" => cmd_org::handle_shortcut(&ctx, &mut args)?,
        "attachment" | "att" => cmd_io::handle_attachment(&ctx, &mut args)?,
        "todo" => cmd_org::handle_todo(&ctx, &mut args)?,
        "export" => cmd_io::handle_export(&ctx, &mut args)?,
        "import" => cmd_io::handle_import(&ctx, &mut args)?,
        "sync" => cmd_io::handle_sync(&ctx, &mut args)?,
        "ai" => cmd_ai::handle_ai(&ctx, &mut args)?,
        "web" => cmd_web::handle_web(&ctx, &mut args)?,
        "mcp" => {
            args.finish(1)?;
            ctx.allow_stdin_dash = false;
            if let Some(input) = ctx.stdin_override.take() {
                let mut out_buf = Vec::new();
                mcp::serve_stdio(&ctx, std::io::Cursor::new(input), &mut out_buf)?;
                let text = String::from_utf8(out_buf)
                    .map_err(|e| CliError::runtime(format!("MCP output UTF-8: {e}")))?;
                CliOutput::Raw(text)
            } else {
                let stdin = std::io::stdin();
                let stdout = std::io::stdout();
                mcp::serve_stdio(&ctx, stdin.lock(), stdout.lock())?;
                CliOutput::Silent
            }
        }
        _ => unreachable!(),
    };
    Ok((out, compact))
}

pub(crate) fn cmd_status(ctx: &CliCtx) -> Result<CliOutput, CliError> {
    use ds_types::NoteStore as _;
    let notebooks = ctx.store.list_notebooks()?;
    let (notes_active, notes_trash, notes_encrypted_hidden) = ctx.store.note_status_counts()?;
    let tags = ctx.store.list_tags()?;
    let todos = ctx.store.list_todos()?;
    let pending_sync = ctx.store.sync_queue_len()?;
    let server = ctx.vault.load_server_info()?;

    Ok(CliOutput::Json(json!({
        "data_dir": ctx.data_dir,
        "encrypted_notes_allowed": false,
        "counts": {
            "notebooks": notebooks.len(),
            "notes_active": notes_active,
            "notes_trash": notes_trash,
            "notes_encrypted_hidden": notes_encrypted_hidden,
            "tags": tags.len(),
            "todos": todos.len(),
            "pending_sync": pending_sync,
        },
        "sync": server.map(|s| json!({
            "linked": true,
            "host": s.host,
            "username": s.username,
            "uid": s.uid,
            "quickconnect": s.quickconnect,
        })).unwrap_or_else(|| json!({ "linked": false })),
    })))
}

fn help_text() -> &'static str {
    "\
ds-note-cli - AI-friendly CLI for ds-note-rs (encrypted notes forbidden)

GLOBAL FLAGS:
  --data-dir <PATH>   Override profile dir (default: OS ds-note-rs dir / $DS_NOTE_DATA_DIR)
  --local-only        Do not enqueue sync actions for remote NAS push
  --compact           Emit single-line JSON output
  -h, --help          Show help
  -V, --version       Show version

COMMANDS:
  status                                  Profile counts & redacted sync status
  schema                                  Machine-readable command/exit-code schema
  notebook|nb  list|get|create|update|delete
  stack        list|rename|delete
  note         list|search|get|create|update|append|move|copy|tag|delete|restore|trash-empty
  tag          list|rename|delete
  smart        list|create|eval|delete
  shortcut     list|add|remove
  attachment|att list|add|get|remove
  todo         list|create|update|delete
  export       note|nsx
  import       nsx
  sync         status|run
  mcp          Start stdio JSON-RPC 2.0 MCP server
  ai           config|prompt|title|summarize|tag|todos|translate|synthesize|smart-query|batch|run
"
}

fn cli_schema() -> Value {
    json!({
        "name": "ds-note-cli",
        "version": env!("CARGO_PKG_VERSION"),
        "encrypted_notes_allowed": false,
        "global_flags": ["--data-dir <path>", "--local-only", "--compact", "-h|--help", "-V|--version"],
        "exit_codes": {
            "0": "OK",
            "1": "INTERNAL_ERROR | READ_ONLY | NOTE_IN_TRASH | WEB_CLIP_FAILED",
            "2": "INVALID_ARGS | AMBIGUOUS_MATCH",
            "3": "ENCRYPTED_NOTE_FORBIDDEN",
            "4": "NOT_FOUND"
        },
        "commands": {
            "status": "status",
            "schema": "schema",
            "notebook": {
                "aliases": ["nb"],
                "subcommands": {
                    "list": "notebook list [--include-archived]",
                    "get": "notebook get <id-or-title>",
                    "create": "notebook create <title> [--stack <name>]",
                    "update": "notebook update <id-or-title> [--title <new>] [--stack <name> | --clear-stack] [--preset] [--archive <true|false>]",
                    "delete": "notebook delete <id-or-title>"
                }
            },
            "stack": {
                "subcommands": {
                    "list": "stack list",
                    "rename": "stack rename <old> <new>",
                    "delete": "stack delete <name>"
                }
            },
            "note": {
                "body_flags": ["--md <str|->", "--md-file <path|->", "--html <str|->", "--html-file <path|->", "--text <str|->"],
                "subcommands": {
                    "list": "note list [--notebook <id-or-title>] [--tag <tag>] [--include-subtags] [--include-archived] [--trash] [--sort <mtime|ctime|title>] [--dir <asc|desc>] [--limit <n>] [--offset <n>]",
                    "search": "note search [<keyword>] [--title <str>] [--tag <tag>]... [--all-tags] [--include-subtags] [--notebook <id-or-title>] [--stack <name>] [--include-archived] [--trash] [--from <date>] [--to <date>] [--date-field <mtime|ctime>] [--limit <n>]",
                    "get": "note get <id> [--format <md|html|text>] [--raw]",
                    "create": "note create <title> [--notebook <id-or-title>] [body-flag] [--tag <tag>]... [--source-url <url>] [--location <loc>]",
                    "update": "note update <id> [--title <title>] [--notebook <id-or-title>] [body-flag] [--clear-tags] [--tag <tag>]... [--source-url <url>] [--location <loc>]",
                    "append": "note append <id> <body-flag>",
                    "move": "note move <id> --notebook <id-or-title>",
                    "copy": "note copy <id> [--notebook <id-or-title>] [--title <new>]",
                    "tag": "note tag <id> [--add <tag>]... [--remove <tag>]...",
                    "delete": "note delete <id> [--permanent]",
                    "restore": "note restore <id>",
                    "trash-empty": "note trash-empty"
                }
            },
            "tag": {
                "subcommands": {
                    "list": "tag list",
                    "rename": "tag rename <old> <new>",
                    "delete": "tag delete <name>"
                }
            },
            "smart": {
                "subcommands": {
                    "list": "smart list",
                    "create": "smart create <title> (--query-json <json> | [--keyword <kw>] [--title <t>] [--tag <tag>]... [--all-tags] [--include-subtags] [--notebook <id-or-title>] [--stack <name>] [--include-archived])",
                    "eval": "smart eval <id>",
                    "delete": "smart delete <id>"
                }
            },
            "shortcut": {
                "subcommands": {
                    "list": "shortcut list",
                    "add": "shortcut add --category <note|notebook|tag|stack|smart> <ref-id> [--title <title>]",
                    "remove": "shortcut remove <ref-id> [--category <cat>]"
                }
            },
            "attachment": {
                "aliases": ["att"],
                "subcommands": {
                    "list": "attachment list <note-id>",
                    "add": "attachment add <note-id> <file-path> [--inline]",
                    "get": "attachment get <note-id> <file-id> --out <path>",
                    "remove": "attachment remove <note-id> <file-id>"
                }
            },
            "todo": {
                "subcommands": {
                    "list": "todo list [--done <true|false>] [--starred] [--priority <none|low|medium|high>] [--note <note-id>]",
                    "create": "todo create <title> [--due <date>] [--priority <none|low|medium|high>] [--note <note-id>] [--star] [--comment <text>]",
                    "update": "todo update <id> [--title <t>] [--done <true|false>] [--due <date|clear>] [--priority <none|low|medium|high>] [--note <note-id|clear>] [--star <true|false>] [--comment <text>] [--add-subtask <title>]... [--toggle-subtask <sub-id>]... [--remove-subtask <sub-id>]...",
                    "delete": "todo delete <id>"
                }
            },
            "export": {
                "subcommands": {
                    "note": "export note <id> --format <md|html> [--out <path>]",
                    "nsx": "export nsx --out <path> [--include-todos]"
                }
            },
            "import": {
                "subcommands": {
                    "nsx": "import nsx <path>"
                }
            },
            "sync": {
                "subcommands": {
                    "status": "sync status",
                    "run": "sync run [--force] [--max-push <n>]"
                }
            },
            "mcp": "mcp",
            "web": {
                "subcommands": {
                    "clip": "web clip <url>... [--urls-file <path|->] [--notebook <id-or-title> | --auto-assign] [--no-ai] [--no-summary] [--no-tags] [--prompt <text>] [--lang <lang>]"
                }
            },
            "ai": {
                "subcommands": {
                    "config": "ai config show | set-provider --id <id> --kind <openai|anthropic|gemini|ollama> --base-url <url> --model <model> [--name <name>] [--api-key <key> | --api-key-env <VAR>] [--temperature <f32>] [--max-tokens <u32>] [--timeout-secs <u64>] [--activate] | set-local-only <true|false> | set-output-language <match|follow|code> | exclude-notebook <id-or-title> | unexclude-notebook <id-or-title> | exclude-tag <tag> | unexclude-tag <tag> | test [--profile <id>]",
                    "prompt": "ai prompt list [--scope <selection|note|multi_note|any>] [--locale <code>] | add <id> --template <text> [--name <name>] [--system <text>] [--description <text>] [--scope <scope>] | delete <id>",
                    "title": "ai title <note-id> [--lang <lang>] [--apply]",
                    "summarize": "ai summarize <note-id> [--lang <lang>] [--prepend]",
                    "tag": "ai tag <note-id> [--lang <lang>] [--apply] [--move-notebook]",
                    "todos": "ai todos <note-id> [--lang <lang>] [--apply]",
                    "translate": "ai translate <note-id> --to <lang> [--bilingual] [--plain] [--glossary <text>] [--apply | --create-note]",
                    "synthesize": "ai synthesize --note <id> [--note <id>...] [--notebook <nb>] [--prompt <id-or-text>] [--title <t>] [--lang <lang>] [--apply]",
                    "smart-query": "ai smart-query <natural-language> [--title <t>] [--lang <lang>] [--save]",
                    "batch": "ai batch --action <title|summarize|tag|todos|rewrite> [--notebook <nb>] [--tag <tag>] [--include-subtags] [--limit <n>] [--lang <lang>] [--prompt <id-or-text>] [--create-note] [--apply]",
                    "run": "ai run <note-id> --prompt <id-or-text> [--lang <lang>] [--apply]"
                }
            }
        }
    })
}
