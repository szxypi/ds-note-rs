//! MCP tool schemas and execution dispatcher reusing `ds-cli` handlers.

use crate::{Args, CliCtx, CliError, CliOutput, cmd_io, cmd_note, cmd_org, cmd_status, cmd_web};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Returns the MCP `tools/list` catalog with JSON Schema `inputSchema` definitions.
pub(crate) fn tool_definitions() -> Value {
    json!([
        {
            "name": "status",
            "description": "Return local profile counts, data directory, and redacted Synology sync status. Encrypted notes are hidden and forbidden.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "list_notebooks",
            "description": "List notebooks in the local Note Station database.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_archived": { "type": "boolean", "description": "Include archived notebooks." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "create_notebook",
            "description": "Create a new notebook, optionally placed in a stack.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Notebook title." },
                    "stack": { "type": "string", "description": "Optional stack/shelf name." }
                },
                "required": ["title"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_notes",
            "description": "List unencrypted notes with optional notebook, tag, trash, sort, and pagination filters. Encrypted notes are always excluded.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "notebook": { "type": "string", "description": "Notebook object_id or exact title." },
                    "tag": { "type": "string", "description": "Filter by tag name." },
                    "include_subtags": { "type": "boolean", "description": "Include nested child tags (tag/...)." },
                    "include_archived": { "type": "boolean", "description": "Include notes in archived notebooks." },
                    "trash": { "type": "boolean", "description": "List Recycle Bin notes instead of active notes." },
                    "sort": { "type": "string", "enum": ["mtime", "ctime", "title"], "description": "Sort field (default: mtime)." },
                    "dir": { "type": "string", "enum": ["asc", "desc"], "description": "Sort direction (default: desc)." },
                    "limit": { "type": "integer", "minimum": 0, "description": "Maximum number of notes to return." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Pagination offset." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "search_notes",
            "description": "Full-text and structured search across unencrypted notes (FTS5 + CJK + tags + date ranges). Encrypted notes are always excluded.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "keyword": { "type": "string", "description": "Full-text search keyword." },
                    "title": { "type": "string", "description": "Title substring filter." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Tag filters." },
                    "all_tags": { "type": "boolean", "description": "Require all specified tags instead of any." },
                    "include_subtags": { "type": "boolean", "description": "Match nested child tags." },
                    "notebook": { "type": "string", "description": "Notebook object_id or title." },
                    "stack": { "type": "string", "description": "Stack name filter." },
                    "include_archived": { "type": "boolean", "description": "Include archived notebooks." },
                    "trash": { "type": "boolean", "description": "Search Recycle Bin notes." },
                    "from": { "type": "string", "description": "Start date (Unix epoch, YYYY-MM-DD, or RFC3339)." },
                    "to": { "type": "string", "description": "End date (Unix epoch, YYYY-MM-DD, or RFC3339)." },
                    "date_field": { "type": "string", "enum": ["mtime", "ctime"], "description": "Date field to filter on." },
                    "limit": { "type": "integer", "minimum": 0, "description": "Maximum results to return." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_note",
            "description": "Read a single unencrypted note by object_id in Markdown, HTML, or plain text. Encrypted notes are rejected with ENCRYPTED_NOTE_FORBIDDEN.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "string", "description": "Note object_id." },
                    "format": { "type": "string", "enum": ["md", "html", "text"], "description": "Content format (default: md)." }
                },
                "required": ["note_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "create_note",
            "description": "Create a new unencrypted note from Markdown, HTML, or plain text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Note title." },
                    "notebook": { "type": "string", "description": "Target notebook object_id or title (defaults to preset/first writable notebook)." },
                    "markdown": { "type": "string", "description": "Note body as Markdown (mutually exclusive with html/text)." },
                    "html": { "type": "string", "description": "Note body as HTML (mutually exclusive with markdown/text)." },
                    "text": { "type": "string", "description": "Note body as plain text (mutually exclusive with markdown/html)." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Tags to apply." },
                    "source_url": { "type": "string", "description": "Optional source URL." },
                    "location": { "type": "string", "description": "Optional location string." }
                },
                "required": ["title"],
                "additionalProperties": false
            }
        },
        {
            "name": "update_note",
            "description": "Update an existing unencrypted note's title, notebook, body, tags, source_url, or location. Rejects encrypted notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "string", "description": "Note object_id." },
                    "title": { "type": "string", "description": "New note title." },
                    "notebook": { "type": "string", "description": "New notebook object_id or title." },
                    "markdown": { "type": "string", "description": "Replacement body as Markdown." },
                    "html": { "type": "string", "description": "Replacement body as HTML." },
                    "text": { "type": "string", "description": "Replacement body as plain text." },
                    "clear_tags": { "type": "boolean", "description": "Clear existing tags before applying tags." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Tags to add (or replace with clear_tags)." },
                    "source_url": { "type": "string", "description": "Updated source URL (empty string clears)." },
                    "location": { "type": "string", "description": "Updated location (empty string clears)." }
                },
                "required": ["note_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "append_note",
            "description": "Append Markdown, HTML, or plain text content to an unencrypted note. Rejects encrypted notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "string", "description": "Note object_id." },
                    "markdown": { "type": "string", "description": "Markdown to append." },
                    "html": { "type": "string", "description": "HTML to append." },
                    "text": { "type": "string", "description": "Plain text to append." }
                },
                "required": ["note_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "move_note",
            "description": "Move an unencrypted note to another writable notebook. Rejects encrypted notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "string", "description": "Note object_id." },
                    "notebook": { "type": "string", "description": "Destination notebook object_id or title." }
                },
                "required": ["note_id", "notebook"],
                "additionalProperties": false
            }
        },
        {
            "name": "tag_note",
            "description": "Add and/or remove tags on an unencrypted note. Rejects encrypted notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "string", "description": "Note object_id." },
                    "add": { "type": "array", "items": { "type": "string" }, "description": "Tags to add." },
                    "remove": { "type": "array", "items": { "type": "string" }, "description": "Tags to remove." }
                },
                "required": ["note_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "delete_note",
            "description": "Move an unencrypted note to the Recycle Bin or permanently delete it. Rejects encrypted notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "string", "description": "Note object_id." },
                    "permanent": { "type": "boolean", "description": "Permanently delete instead of moving to Recycle Bin." }
                },
                "required": ["note_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_tags",
            "description": "List all tags stored in the local database.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "list_todos",
            "description": "List to-do tasks with optional completion, star, priority, and linked note filters.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "done": { "type": "boolean", "description": "Filter by completion status." },
                    "starred": { "type": "boolean", "description": "Filter to starred tasks only." },
                    "priority": { "type": "string", "enum": ["none", "low", "medium", "high"], "description": "Priority filter." },
                    "note_id": { "type": "string", "description": "Filter by linked unencrypted note object_id." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "create_todo",
            "description": "Create a new to-do task, optionally linked to an unencrypted note.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "To-do title." },
                    "due": { "type": "string", "description": "Due date (Unix epoch, YYYY-MM-DD, or RFC3339)." },
                    "priority": { "type": "string", "enum": ["none", "low", "medium", "high"], "description": "Task priority." },
                    "note_id": { "type": "string", "description": "Linked unencrypted note object_id." },
                    "star": { "type": "boolean", "description": "Mark task as starred." },
                    "comment": { "type": "string", "description": "Optional task comment/details." }
                },
                "required": ["title"],
                "additionalProperties": false
            }
        },
        {
            "name": "update_todo",
            "description": "Update an existing to-do task, including subtasks, completion, due date, and note link.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "todo_id": { "type": "string", "description": "To-do object_id." },
                    "title": { "type": "string", "description": "Updated title." },
                    "done": { "type": "boolean", "description": "Updated completion status." },
                    "due": { "type": "string", "description": "Updated due date (or 'clear' to remove)." },
                    "priority": { "type": "string", "enum": ["none", "low", "medium", "high"], "description": "Updated priority." },
                    "note_id": { "type": "string", "description": "Updated linked note object_id (or 'clear' to unlink)." },
                    "star": { "type": "boolean", "description": "Updated starred flag." },
                    "comment": { "type": "string", "description": "Updated comment." },
                    "add_subtasks": { "type": "array", "items": { "type": "string" }, "description": "Subtask titles to add." },
                    "toggle_subtasks": { "type": "array", "items": { "type": "string" }, "description": "Subtask IDs to toggle." },
                    "remove_subtasks": { "type": "array", "items": { "type": "string" }, "description": "Subtask IDs to remove." }
                },
                "required": ["todo_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "delete_todo",
            "description": "Delete a to-do task by object_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "todo_id": { "type": "string", "description": "To-do object_id." }
                },
                "required": ["todo_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_smart_notebooks",
            "description": "List saved smart notebooks.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "create_smart_notebook",
            "description": "Create a saved smart notebook from structured filters or a SearchQuery JSON string. Encrypted note queries are forbidden.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Smart notebook title." },
                    "query_json": { "type": "string", "description": "Raw SearchQuery JSON object string (mutually exclusive with individual filter fields)." },
                    "keyword": { "type": "string", "description": "Keyword filter." },
                    "title_filter": { "type": "string", "description": "Note title substring filter." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Tag filters." },
                    "all_tags": { "type": "boolean", "description": "Require all tags instead of any." },
                    "include_subtags": { "type": "boolean", "description": "Include nested child tags." },
                    "notebook": { "type": "string", "description": "Notebook object_id or title filter." },
                    "stack": { "type": "string", "description": "Stack name filter." },
                    "include_archived": { "type": "boolean", "description": "Include archived notebooks." }
                },
                "required": ["title"],
                "additionalProperties": false
            }
        },
        {
            "name": "eval_smart_notebook",
            "description": "Evaluate a saved smart notebook and return matching unencrypted notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "smart_id": { "type": "string", "description": "Smart notebook object_id." }
                },
                "required": ["smart_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "sync_status",
            "description": "Return Synology NAS link status and pending local sync queue items.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "sync_run",
            "description": "Run a push/pull sync cycle against the linked Synology NAS.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "force": { "type": "boolean", "description": "Reset retry backoff before syncing." },
                    "max_push": { "type": "integer", "minimum": 1, "description": "Maximum push actions per cycle (default: 1000)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "clip_web",
            "description": "Fetch one or more web URLs, extract and optionally AI-organize their content into structured notes, and save to a specified notebook or auto-assign the best matching notebook.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "urls": { "type": "array", "items": { "type": "string" }, "description": "One or more http/https URLs to clip and organize." },
                    "notebook": { "type": "string", "description": "Optional destination notebook object_id or exact title. Omit to auto-assign with AI." },
                    "no_ai": { "type": "boolean", "description": "Skip AI organization and save clean extracted Markdown directly." },
                    "no_summary": { "type": "boolean", "description": "Omit the AI summary callout block." },
                    "no_tags": { "type": "boolean", "description": "Disable automatic tagging." },
                    "prompt": { "type": "string", "description": "Optional custom instruction for AI organization." },
                    "lang": { "type": "string", "description": "Optional output language override (e.g. zh-CN, en, ja)." }
                },
                "required": ["urls"],
                "additionalProperties": false
            }
        }
    ])
}

/// Error returned by an MCP tool invocation, distinguishing protocol-level
/// invalid parameters (`-32602`) from tool-execution failures (`isError: true`).
pub(crate) enum ToolCallError {
    InvalidParams(String),
    Execution(CliError),
}

impl From<CliError> for ToolCallError {
    fn from(err: CliError) -> Self {
        Self::Execution(err)
    }
}

/// Dispatches an MCP `tools/call` invocation and returns the JSON tool payload.
pub(crate) fn call_tool(
    ctx: &CliCtx,
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<Value, ToolCallError> {
    let out = match name {
        "status" => {
            reject_unknown_keys(arguments, &[])?;
            cmd_status(ctx)?
        }
        "list_notebooks" => {
            reject_unknown_keys(arguments, &["include_archived"])?;
            let mut b = ArgsBuilder::new(&["notebook", "list"]);
            b.opt_bool(arguments, "include_archived", "include-archived")?;
            cmd_org::handle_notebook(ctx, &mut b.build())?
        }
        "create_notebook" => {
            reject_unknown_keys(arguments, &["title", "stack"])?;
            let title = req_str(arguments, "title")?;
            let mut b = ArgsBuilder::new(&["notebook", "create", title]);
            b.opt_str(arguments, "stack", "stack")?;
            cmd_org::handle_notebook(ctx, &mut b.build())?
        }
        "list_notes" => {
            reject_unknown_keys(
                arguments,
                &[
                    "notebook",
                    "tag",
                    "include_subtags",
                    "include_archived",
                    "trash",
                    "sort",
                    "dir",
                    "limit",
                    "offset",
                ],
            )?;
            let mut b = ArgsBuilder::new(&["note", "list"]);
            b.opt_str(arguments, "notebook", "notebook")?;
            b.opt_str(arguments, "tag", "tag")?;
            b.opt_bool(arguments, "include_subtags", "include-subtags")?;
            b.opt_bool(arguments, "include_archived", "include-archived")?;
            b.opt_bool(arguments, "trash", "trash")?;
            b.opt_str(arguments, "sort", "sort")?;
            b.opt_str(arguments, "dir", "dir")?;
            b.opt_usize(arguments, "limit", "limit")?;
            b.opt_usize(arguments, "offset", "offset")?;
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "search_notes" => {
            reject_unknown_keys(
                arguments,
                &[
                    "keyword",
                    "title",
                    "tags",
                    "all_tags",
                    "include_subtags",
                    "notebook",
                    "stack",
                    "include_archived",
                    "trash",
                    "from",
                    "to",
                    "date_field",
                    "limit",
                ],
            )?;
            let mut b = ArgsBuilder::new(&["note", "search"]);
            if let Some(kw) = opt_str(arguments, "keyword")?
                && !kw.is_empty()
            {
                b.push_pos(kw);
            }
            b.opt_str(arguments, "title", "title")?;
            b.opt_str_array(arguments, "tags", "tag")?;
            b.opt_bool(arguments, "all_tags", "all-tags")?;
            b.opt_bool(arguments, "include_subtags", "include-subtags")?;
            b.opt_str(arguments, "notebook", "notebook")?;
            b.opt_str(arguments, "stack", "stack")?;
            b.opt_bool(arguments, "include_archived", "include-archived")?;
            b.opt_bool(arguments, "trash", "trash")?;
            b.opt_str(arguments, "from", "from")?;
            b.opt_str(arguments, "to", "to")?;
            b.opt_str(arguments, "date_field", "date-field")?;
            b.opt_usize(arguments, "limit", "limit")?;
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "get_note" => {
            reject_unknown_keys(arguments, &["note_id", "format"])?;
            let note_id = req_str(arguments, "note_id")?;
            let mut b = ArgsBuilder::new(&["note", "get", note_id]);
            b.opt_str(arguments, "format", "format")?;
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "create_note" => {
            reject_unknown_keys(
                arguments,
                &[
                    "title",
                    "notebook",
                    "markdown",
                    "html",
                    "text",
                    "tags",
                    "source_url",
                    "location",
                ],
            )?;
            let title = req_str(arguments, "title")?;
            let mut b = ArgsBuilder::new(&["note", "create", title]);
            b.opt_str(arguments, "notebook", "notebook")?;
            b.opt_str(arguments, "markdown", "md")?;
            b.opt_str(arguments, "html", "html")?;
            b.opt_str(arguments, "text", "text")?;
            b.opt_str_array(arguments, "tags", "tag")?;
            b.opt_str(arguments, "source_url", "source-url")?;
            b.opt_str(arguments, "location", "location")?;
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "update_note" => {
            reject_unknown_keys(
                arguments,
                &[
                    "note_id",
                    "title",
                    "notebook",
                    "markdown",
                    "html",
                    "text",
                    "clear_tags",
                    "tags",
                    "source_url",
                    "location",
                ],
            )?;
            let note_id = req_str(arguments, "note_id")?;
            let mut b = ArgsBuilder::new(&["note", "update", note_id]);
            b.opt_str(arguments, "title", "title")?;
            b.opt_str(arguments, "notebook", "notebook")?;
            b.opt_str(arguments, "markdown", "md")?;
            b.opt_str(arguments, "html", "html")?;
            b.opt_str(arguments, "text", "text")?;
            b.opt_bool(arguments, "clear_tags", "clear-tags")?;
            b.opt_str_array(arguments, "tags", "tag")?;
            b.opt_str(arguments, "source_url", "source-url")?;
            b.opt_str(arguments, "location", "location")?;
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "append_note" => {
            reject_unknown_keys(arguments, &["note_id", "markdown", "html", "text"])?;
            let note_id = req_str(arguments, "note_id")?;
            let mut b = ArgsBuilder::new(&["note", "append", note_id]);
            b.opt_str(arguments, "markdown", "md")?;
            b.opt_str(arguments, "html", "html")?;
            b.opt_str(arguments, "text", "text")?;
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "move_note" => {
            reject_unknown_keys(arguments, &["note_id", "notebook"])?;
            let note_id = req_str(arguments, "note_id")?;
            let notebook = req_str(arguments, "notebook")?;
            let mut b = ArgsBuilder::new(&["note", "move", note_id]);
            b.push_flag("notebook", notebook);
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "tag_note" => {
            reject_unknown_keys(arguments, &["note_id", "add", "remove"])?;
            let note_id = req_str(arguments, "note_id")?;
            let mut b = ArgsBuilder::new(&["note", "tag", note_id]);
            b.opt_str_array(arguments, "add", "add")?;
            b.opt_str_array(arguments, "remove", "remove")?;
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "delete_note" => {
            reject_unknown_keys(arguments, &["note_id", "permanent"])?;
            let note_id = req_str(arguments, "note_id")?;
            let mut b = ArgsBuilder::new(&["note", "delete", note_id]);
            b.opt_bool(arguments, "permanent", "permanent")?;
            cmd_note::handle_note(ctx, &mut b.build())?
        }
        "list_tags" => {
            reject_unknown_keys(arguments, &[])?;
            let b = ArgsBuilder::new(&["tag", "list"]);
            cmd_org::handle_tag(ctx, &mut b.build())?
        }
        "list_todos" => {
            reject_unknown_keys(arguments, &["done", "starred", "priority", "note_id"])?;
            let mut b = ArgsBuilder::new(&["todo", "list"]);
            b.opt_bool_as_flag(arguments, "done", "done")?;
            b.opt_bool(arguments, "starred", "starred")?;
            b.opt_str(arguments, "priority", "priority")?;
            b.opt_str(arguments, "note_id", "note")?;
            cmd_org::handle_todo(ctx, &mut b.build())?
        }
        "create_todo" => {
            reject_unknown_keys(
                arguments,
                &["title", "due", "priority", "note_id", "star", "comment"],
            )?;
            let title = req_str(arguments, "title")?;
            let mut b = ArgsBuilder::new(&["todo", "create", title]);
            b.opt_str(arguments, "due", "due")?;
            b.opt_str(arguments, "priority", "priority")?;
            b.opt_str(arguments, "note_id", "note")?;
            b.opt_bool_explicit(arguments, "star", "star")?;
            b.opt_str(arguments, "comment", "comment")?;
            cmd_org::handle_todo(ctx, &mut b.build())?
        }
        "update_todo" => {
            reject_unknown_keys(
                arguments,
                &[
                    "todo_id",
                    "title",
                    "done",
                    "due",
                    "priority",
                    "note_id",
                    "star",
                    "comment",
                    "add_subtasks",
                    "toggle_subtasks",
                    "remove_subtasks",
                ],
            )?;
            let todo_id = req_str(arguments, "todo_id")?;
            let mut b = ArgsBuilder::new(&["todo", "update", todo_id]);
            b.opt_str(arguments, "title", "title")?;
            b.opt_bool_as_flag(arguments, "done", "done")?;
            b.opt_str(arguments, "due", "due")?;
            b.opt_str(arguments, "priority", "priority")?;
            b.opt_str(arguments, "note_id", "note")?;
            b.opt_bool_explicit(arguments, "star", "star")?;
            b.opt_str(arguments, "comment", "comment")?;
            b.opt_str_array(arguments, "add_subtasks", "add-subtask")?;
            b.opt_str_array(arguments, "toggle_subtasks", "toggle-subtask")?;
            b.opt_str_array(arguments, "remove_subtasks", "remove-subtask")?;
            cmd_org::handle_todo(ctx, &mut b.build())?
        }
        "delete_todo" => {
            reject_unknown_keys(arguments, &["todo_id"])?;
            let todo_id = req_str(arguments, "todo_id")?;
            let b = ArgsBuilder::new(&["todo", "delete", todo_id]);
            cmd_org::handle_todo(ctx, &mut b.build())?
        }
        "list_smart_notebooks" => {
            reject_unknown_keys(arguments, &[])?;
            let b = ArgsBuilder::new(&["smart", "list"]);
            cmd_org::handle_smart(ctx, &mut b.build())?
        }
        "create_smart_notebook" => {
            reject_unknown_keys(
                arguments,
                &[
                    "title",
                    "query_json",
                    "keyword",
                    "title_filter",
                    "tags",
                    "all_tags",
                    "include_subtags",
                    "notebook",
                    "stack",
                    "include_archived",
                ],
            )?;
            let title = req_str(arguments, "title")?;
            let mut b = ArgsBuilder::new(&["smart", "create", title]);
            b.opt_str(arguments, "query_json", "query-json")?;
            b.opt_str(arguments, "keyword", "keyword")?;
            b.opt_str(arguments, "title_filter", "title")?;
            b.opt_str_array(arguments, "tags", "tag")?;
            b.opt_bool(arguments, "all_tags", "all-tags")?;
            b.opt_bool(arguments, "include_subtags", "include-subtags")?;
            b.opt_str(arguments, "notebook", "notebook")?;
            b.opt_str(arguments, "stack", "stack")?;
            b.opt_bool(arguments, "include_archived", "include-archived")?;
            cmd_org::handle_smart(ctx, &mut b.build())?
        }
        "eval_smart_notebook" => {
            reject_unknown_keys(arguments, &["smart_id"])?;
            let smart_id = req_str(arguments, "smart_id")?;
            let b = ArgsBuilder::new(&["smart", "eval", smart_id]);
            cmd_org::handle_smart(ctx, &mut b.build())?
        }
        "sync_status" => {
            reject_unknown_keys(arguments, &[])?;
            let b = ArgsBuilder::new(&["sync", "status"]);
            cmd_io::handle_sync(ctx, &mut b.build())?
        }
        "sync_run" => {
            reject_unknown_keys(arguments, &["force", "max_push"])?;
            let mut b = ArgsBuilder::new(&["sync", "run"]);
            b.opt_bool(arguments, "force", "force")?;
            b.opt_usize(arguments, "max_push", "max-push")?;
            cmd_io::handle_sync(ctx, &mut b.build())?
        }
        "clip_web" => {
            reject_unknown_keys(
                arguments,
                &[
                    "urls",
                    "notebook",
                    "no_ai",
                    "no_summary",
                    "no_tags",
                    "prompt",
                    "lang",
                ],
            )?;
            let urls = arguments
                .get("urls")
                .and_then(Value::as_array)
                .ok_or_else(|| ToolCallError::InvalidParams("urls must be a non-empty array of strings".to_owned()))?;
            let mut pos = vec!["web".to_owned(), "clip".to_owned()];
            for u in urls {
                let s = u.as_str().ok_or_else(|| {
                    ToolCallError::InvalidParams("urls entries must be strings".to_owned())
                })?;
                pos.push(s.to_owned());
            }
            if pos.len() <= 2 {
                return Err(ToolCallError::InvalidParams(
                    "urls must contain at least one URL".to_owned(),
                ));
            }
            let pos_refs: Vec<&str> = pos.iter().map(String::as_str).collect();
            let mut b = ArgsBuilder::new(&pos_refs);
            b.opt_str(arguments, "notebook", "notebook")?;
            b.opt_bool(arguments, "no_ai", "no-ai")?;
            b.opt_bool(arguments, "no_summary", "no-summary")?;
            b.opt_bool(arguments, "no_tags", "no-tags")?;
            b.opt_str(arguments, "prompt", "prompt")?;
            b.opt_str(arguments, "lang", "lang")?;
            cmd_web::handle_web(ctx, &mut b.build())?
        }
        _ => {
            return Err(ToolCallError::InvalidParams(format!(
                "unknown tool: {name}"
            )));
        }
    };

    match out {
        CliOutput::Json(val) => Ok(val),
        CliOutput::Raw(text) => Ok(json!({ "text": text })),
        CliOutput::Silent => Ok(json!({})),
    }
}

struct ArgsBuilder {
    pos: Vec<String>,
    flags: BTreeMap<String, Vec<String>>,
    bools: BTreeMap<String, bool>,
}

impl ArgsBuilder {
    fn new(pos: &[&str]) -> Self {
        Self {
            pos: pos.iter().map(|s| (*s).to_owned()).collect(),
            flags: BTreeMap::new(),
            bools: BTreeMap::new(),
        }
    }

    fn push_pos(&mut self, val: &str) {
        self.pos.push(val.to_owned());
    }

    fn push_flag(&mut self, flag: &str, val: &str) {
        self.flags
            .entry(flag.to_owned())
            .or_default()
            .push(val.to_owned());
    }

    fn opt_str(
        &mut self,
        args: &Map<String, Value>,
        key: &str,
        flag: &str,
    ) -> Result<(), ToolCallError> {
        if let Some(s) = opt_str(args, key)? {
            self.push_flag(flag, s);
        }
        Ok(())
    }

    fn opt_bool(
        &mut self,
        args: &Map<String, Value>,
        key: &str,
        flag: &str,
    ) -> Result<(), ToolCallError> {
        if let Some(v) = opt_bool(args, key)?
            && v
        {
            self.bools.insert(flag.to_owned(), true);
        }
        Ok(())
    }

    fn opt_bool_explicit(
        &mut self,
        args: &Map<String, Value>,
        key: &str,
        flag: &str,
    ) -> Result<(), ToolCallError> {
        if let Some(v) = opt_bool(args, key)? {
            self.bools.insert(flag.to_owned(), v);
        }
        Ok(())
    }

    fn opt_bool_as_flag(
        &mut self,
        args: &Map<String, Value>,
        key: &str,
        flag: &str,
    ) -> Result<(), ToolCallError> {
        if let Some(v) = opt_bool(args, key)? {
            self.push_flag(flag, if v { "true" } else { "false" });
        }
        Ok(())
    }

    fn opt_usize(
        &mut self,
        args: &Map<String, Value>,
        key: &str,
        flag: &str,
    ) -> Result<(), ToolCallError> {
        if let Some(val) = args.get(key)
            && !val.is_null()
        {
            let n = val
                .as_u64()
                .and_then(|u| usize::try_from(u).ok())
                .ok_or_else(|| {
                    ToolCallError::InvalidParams(format!(
                        "parameter '{key}' must be a non-negative integer"
                    ))
                })?;
            self.push_flag(flag, &n.to_string());
        }
        Ok(())
    }

    fn opt_str_array(
        &mut self,
        args: &Map<String, Value>,
        key: &str,
        flag: &str,
    ) -> Result<(), ToolCallError> {
        if let Some(val) = args.get(key)
            && !val.is_null()
        {
            let arr = val.as_array().ok_or_else(|| {
                ToolCallError::InvalidParams(format!(
                    "parameter '{key}' must be an array of strings"
                ))
            })?;
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    ToolCallError::InvalidParams(format!(
                        "parameter '{key}' elements must be strings"
                    ))
                })?;
                self.push_flag(flag, s);
            }
        }
        Ok(())
    }

    fn build(self) -> Args {
        Args::from_parts(self.pos, self.flags, self.bools)
    }
}

fn reject_unknown_keys(args: &Map<String, Value>, allowed: &[&str]) -> Result<(), ToolCallError> {
    for key in args.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ToolCallError::InvalidParams(format!(
                "unknown parameter: '{key}'"
            )));
        }
    }
    Ok(())
}

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, ToolCallError> {
    let val = args.get(key).filter(|v| !v.is_null()).ok_or_else(|| {
        ToolCallError::InvalidParams(format!("missing required parameter: '{key}'"))
    })?;
    val.as_str()
        .ok_or_else(|| ToolCallError::InvalidParams(format!("parameter '{key}' must be a string")))
}

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ToolCallError> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    val.as_str()
        .map(Some)
        .ok_or_else(|| ToolCallError::InvalidParams(format!("parameter '{key}' must be a string")))
}

fn opt_bool(args: &Map<String, Value>, key: &str) -> Result<Option<bool>, ToolCallError> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    val.as_bool()
        .map(Some)
        .ok_or_else(|| ToolCallError::InvalidParams(format!("parameter '{key}' must be a boolean")))
}
