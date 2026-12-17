# `ds-note-cli` Feature Mapping and API Contract

`ds-note-cli` exposes `ds-note-rs` local SQLite storage (`ds-storage`), domain conversion (`ds-core`), and Synology Note Station sync (`ds-sync`) through a non-interactive, JSON-first CLI designed for AI agents and scripts.

Encrypted notes are strictly forbidden in this CLI.

---

## 1. Feature Mapping

### Exposed in `ds-note-cli`

| Domain | Capabilities | Backing Crates |
| --- | --- | --- |
| Status & Discovery | `status`, `schema` | `ds-storage`, `ds-types` |
| Notebooks | `list`, `get`, `create`, `update` (title, stack, preset, archive), `delete` | `ds-storage::SqliteNoteStore` |
| Stacks / Shelves | `list`, `rename`, `delete` | `ds-storage::SqliteNoteStore` |
| Notes | `list`, `search` (FTS5 + CJK + tags + dates), `get`, `create`, `update`, `append`, `move`, `copy`, `tag`, `delete`, `restore`, `trash-empty` | `ds-storage`, `ds-core::markdown`, `ds-core::export`, `ds-core::html` |
| Tags | `list`, `rename`, `delete` | `ds-storage::SqliteNoteStore` |
| Smart Notebooks | `list`, `create`, `eval`, `delete` | `ds-storage::SqliteNoteStore` |
| Shortcuts / Favorites | `list`, `add`, `remove` | `ds-storage::SqliteNoteStore` |
| Attachments | `list`, `add` (optional `--inline`), `get`, `remove` | `ds-storage::FsBlobStore`, `ds-core::md5` |
| To-Do Tasks | `list`, `create`, `update` (subtasks included), `delete` | `ds-storage::SqliteNoteStore` |
| Import / Export | `export note` (md/html), `export nsx`, `import nsx` | `ds-core::export`, `ds-core::nsx` |
| Sync | `sync status`, `sync run` | `ds-sync::SyncEngine`, `ds-storage::CredentialVault` |

### Excluded from `ds-note-cli`

- Interactive GPUI desktop shell, windows, tray, themes, fonts, and undo/redo stacks.
- Interactive DSM login/2FA/TLS certificate approval prompts (`ds-note-cli` reuses the session stored by `ds-note-rs` in `CredentialVault`).
- Administrative sharing ACL/public-link dialogs and online note version-history UI.

### Forbidden (Encrypted-Note Policy)

- Creating, unlocking, encrypting, or decrypting encrypted notes.
- Reading, searching, listing, updating, moving, copying, tagging, deleting, or restoring encrypted notes.
- Exporting or importing encrypted note contents or encrypted attachment payloads.

---

## 2. Global Flags, Data Directory, Output Envelope, and Exit Codes

### Data Directory Resolution

`ds-note-cli` resolves the data directory in this order (matching `ds-app`):

1. `--data-dir <PATH>`
2. `$DS_NOTE_DATA_DIR`
3. `$LOCALAPPDATA/ds-note-rs`
4. `$XDG_DATA_HOME/ds-note-rs`
5. `$HOME/.local/share/ds-note-rs`
6. `<temp>/ds-note-rs`

Unlike the GUI shell, `ds-note-cli` never seeds demo notes when opening an empty directory.

### Global Flags

- `--data-dir <PATH>`: Override the profile directory containing `notestation.db`, `blobs/`, and `vault.enc.json`.
- `--local-only`: Mutate local SQLite and blob storage without enqueueing sync actions (`enqueue_sync = false`).
- `--compact`: Emit single-line JSON instead of pretty-printed JSON.
- `-h`, `--help`: Print usage text to `stdout` and exit `0`.
- `-V`, `--version`: Print version string to `stdout` and exit `0`.

### Output Envelope

- Success (`stdout`): `{"ok": true, "data": ...}`
  - Exceptions: `note get --raw` and `export note` without `--out` print raw Markdown/HTML/text to `stdout`.
- Error (`stderr`): `{"ok": false, "error": {"code": "<CODE>", "message": "<MSG>"}}`

### Exit Codes

| Exit Code | Error Code | Meaning |
| ---: | --- | --- |
| `0` | — | Success |
| `1` | `INTERNAL_ERROR` / `READ_ONLY` / `NOTE_IN_TRASH` | Storage, I/O, sync, or state error |
| `2` | `INVALID_ARGS` / `AMBIGUOUS_MATCH` | Invalid CLI usage, unknown flag, or ambiguous notebook match |
| `3` | `ENCRYPTED_NOTE_FORBIDDEN` | Operation targeted or encountered an encrypted note or attachment |
| `4` | `NOT_FOUND` | Requested note, notebook, tag, attachment, smart notebook, or todo does not exist |

---

## 3. Encrypted-Note Prohibition Policy

A note is treated as encrypted if `note.encrypt == true` or `ds_core::crypto::is_salted_ciphertext(&note.content)`. An attachment is treated as encrypted if `att.encrypt == true` or `ds_core::crypto::is_encrypted_attachment_blob(&bytes)`.

- **No crypto flags or commands**: No encrypt, decrypt, unlock, or passphrase flags exist.
- **Hidden from listings and queries**: `note list`, `note search`, `smart eval`, and `shortcut list` exclude encrypted notes.
- **Direct rejection (`ENCRYPTED_NOTE_FORBIDDEN`, exit `3`)**:
  - `note get`, `note update`, `note append`, `note move`, `note copy`, `note tag`, `note delete`, `note restore`
  - `export note`
  - `attachment list`, `attachment add`, `attachment get`, `attachment remove`
  - `shortcut add --category note`
  - `todo create --note`, `todo update --note`
- **Indirect protection**:
  - `notebook delete`: Rejects with `ENCRYPTED_NOTE_FORBIDDEN` if the notebook contains any encrypted note (active or in Recycle Bin).
  - `note trash-empty`: Skips encrypted notes in the Recycle Bin and returns `skipped_encrypted` without deleting them.
  - `tag rename` / `tag delete`: Rejects with `ENCRYPTED_NOTE_FORBIDDEN` if any note carrying that tag (active or in Recycle Bin) is encrypted.
  - `export nsx`: Excludes encrypted notes and reports `skipped_encrypted` in the stats output.
  - `import nsx`: Rejects with `ENCRYPTED_NOTE_FORBIDDEN` before mutating storage if the archive contains any encrypted note.

---

## 4. Command Reference

### Discovery & Status

- `ds-note-cli status` — Return data directory, entity counts, pending sync queue length, and redacted session link status.
- `ds-note-cli schema` — Return a machine-readable JSON catalog of commands, flags, exit codes, and `encrypted_notes_allowed: false`.

### Notebooks (`notebook`, alias `nb`)

- `ds-note-cli notebook list [--include-archived]`
- `ds-note-cli notebook get <id-or-title>`
- `ds-note-cli notebook create <title> [--stack <name>]`
- `ds-note-cli notebook update <id-or-title> [--title <new>] [--stack <name> | --clear-stack] [--preset] [--archive <true|false>]`
- `ds-note-cli notebook delete <id-or-title>`

### Stacks (`stack`)

- `ds-note-cli stack list`
- `ds-note-cli stack rename <old-name> <new-name>`
- `ds-note-cli stack delete <name>`

### Notes (`note`)

Body flags (mutually exclusive; `--md -`, `--html -`, `--text -`, `--md-file -`, `--html-file -` read from `stdin`):
`--md <string>`, `--md-file <path|->`, `--html <string>`, `--html-file <path|->`, `--text <string>`.

- `ds-note-cli note list [--notebook <id-or-title>] [--tag <tag>] [--include-subtags] [--include-archived] [--trash] [--sort <mtime|ctime|title>] [--dir <asc|desc>] [--limit <n>] [--offset <n>]`
- `ds-note-cli note search [<keyword>] [--title <str>] [--tag <tag>]... [--all-tags] [--include-subtags] [--notebook <id-or-title>] [--stack <name>] [--include-archived] [--trash] [--from <date>] [--to <date>] [--date-field <mtime|ctime>] [--limit <n>]`
  - Date accepts Unix epoch seconds, `YYYY-MM-DD`, or RFC3339 timestamps.
- `ds-note-cli note get <id> [--format <md|html|text>] [--raw]` (default `--format md`)
- `ds-note-cli note create <title> [--notebook <id-or-title>] [body-flag] [--tag <tag>]... [--source-url <url>] [--location <loc>]`
- `ds-note-cli note update <id> [--title <title>] [--notebook <id-or-title>] [body-flag] [--clear-tags] [--tag <tag>]... [--source-url <url>] [--location <loc>]`
- `ds-note-cli note append <id> <body-flag>`
- `ds-note-cli note move <id> --notebook <id-or-title>`
- `ds-note-cli note copy <id> [--notebook <id-or-title>] [--title <new>]`
- `ds-note-cli note tag <id> [--add <tag>]... [--remove <tag>]...`
- `ds-note-cli note delete <id> [--permanent]`
- `ds-note-cli note restore <id>`
- `ds-note-cli note trash-empty`

### Tags (`tag`)

- `ds-note-cli tag list`
- `ds-note-cli tag rename <old> <new>`
- `ds-note-cli tag delete <name>`

### Smart Notebooks (`smart`)

- `ds-note-cli smart list`
- `ds-note-cli smart create <title> (--query-json <json> | [--keyword <kw>] [--title <t>] [--tag <tag>]... [--all-tags] [--include-subtags] [--notebook <id-or-title>] [--stack <name>] [--include-archived])`
- `ds-note-cli smart eval <id>`
- `ds-note-cli smart delete <id>`

### Shortcuts / Favorites (`shortcut`)

- `ds-note-cli shortcut list`
- `ds-note-cli shortcut add --category <note|notebook|tag|stack|smart> <ref-id> [--title <title>]`
- `ds-note-cli shortcut remove <ref-id> [--category <cat>]`

### Attachments (`attachment`, alias `att`)

- `ds-note-cli attachment list <note-id>`
- `ds-note-cli attachment add <note-id> <file-path> [--inline]`
- `ds-note-cli attachment get <note-id> <file-id> --out <path>`
- `ds-note-cli attachment remove <note-id> <file-id>`

### To-Do Tasks (`todo`)

- `ds-note-cli todo list [--done <true|false>] [--starred] [--priority <none|low|medium|high>] [--note <note-id>]`
- `ds-note-cli todo create <title> [--due <date>] [--priority <none|low|medium|high>] [--note <note-id>] [--star] [--comment <text>]`
- `ds-note-cli todo update <id> [--title <t>] [--done <true|false>] [--due <date|clear>] [--priority <none|low|medium|high>] [--note <note-id|clear>] [--star <true|false>] [--comment <text>] [--add-subtask <title>]... [--toggle-subtask <sub-id>]... [--remove-subtask <sub-id>]...`
- `ds-note-cli todo delete <id>`

### Export / Import (`export`, `import`)

- `ds-note-cli export note <id> --format <md|html> [--out <path>]`
- `ds-note-cli export nsx --out <path> [--include-todos]`
- `ds-note-cli import nsx <path>`

### Sync (`sync`)

- `ds-note-cli sync status`
- `ds-note-cli sync run [--force] [--max-push <n>]`
