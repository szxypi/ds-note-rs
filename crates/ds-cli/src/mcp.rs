//! Standard MCP (Model Context Protocol) stdio JSON-RPC 2.0 server.
//!
//! Reads newline-delimited JSON-RPC 2.0 messages from stdin and writes single-line
//! JSON-RPC 2.0 responses to stdout. Diagnostics are never written to stdout.

use crate::mcp_tools::{self, ToolCallError};
use crate::{CliCtx, CliError, MAX_CLI_TEXT_INPUT_BYTES};
use serde_json::{Map, Value, json};
use std::io::{BufRead, ErrorKind, Write};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const LATEST_PROTOCOL_VERSION: &str = "2025-03-26";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

/// Runs the newline-delimited JSON-RPC 2.0 MCP server loop over `reader` and `writer`.
pub(crate) fn serve_stdio<R: BufRead, W: Write>(
    ctx: &CliCtx,
    mut reader: R,
    mut writer: W,
) -> Result<(), CliError> {
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read_result = read_bounded_line(&mut reader, &mut buf, MAX_CLI_TEXT_INPUT_BYTES)?;
        match read_result {
            LineRead::Eof => break,
            LineRead::TooLong => {
                let err = jsonrpc_error(
                    Value::Null,
                    ERR_PARSE,
                    format!("JSON-RPC message exceeds {MAX_CLI_TEXT_INPUT_BYTES}-byte limit"),
                    None,
                );
                if !write_response(&mut writer, &err)? {
                    break;
                }
                continue;
            }
            LineRead::Line => {}
        }

        let line = match std::str::from_utf8(&buf) {
            Ok(s) => s.trim(),
            Err(e) => {
                let err = jsonrpc_error(
                    Value::Null,
                    ERR_PARSE,
                    format!("invalid UTF-8 in JSON-RPC message: {e}"),
                    None,
                );
                if !write_response(&mut writer, &err)? {
                    break;
                }
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }

        if let Some(resp) = handle_raw_message(ctx, line)
            && !write_response(&mut writer, &resp)?
        {
            break;
        }
    }
    Ok(())
}

/// Processes a single JSON-RPC 2.0 request/notification line and returns an optional response.
pub(crate) fn handle_raw_message(ctx: &CliCtx, raw: &str) -> Option<Value> {
    let msg: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            return Some(jsonrpc_error(
                Value::Null,
                ERR_PARSE,
                format!("parse error: {e}"),
                None,
            ));
        }
    };
    handle_value(ctx, msg)
}

fn handle_value(ctx: &CliCtx, msg: Value) -> Option<Value> {
    match msg {
        Value::Object(obj) => handle_object(ctx, &obj),
        Value::Array(items) => {
            if items.is_empty() {
                return Some(jsonrpc_error(
                    Value::Null,
                    ERR_INVALID_REQUEST,
                    "JSON-RPC batch must not be empty",
                    None,
                ));
            }
            let mut responses = Vec::new();
            for item in items {
                let resp = match item {
                    Value::Object(obj) => handle_object(ctx, &obj),
                    _ => Some(jsonrpc_error(
                        Value::Null,
                        ERR_INVALID_REQUEST,
                        "JSON-RPC batch element must be a JSON object",
                        None,
                    )),
                };
                if let Some(r) = resp {
                    responses.push(r);
                }
            }
            (!responses.is_empty()).then_some(Value::Array(responses))
        }
        _ => Some(jsonrpc_error(
            Value::Null,
            ERR_INVALID_REQUEST,
            "JSON-RPC request must be a JSON object or non-empty batch array",
            None,
        )),
    }
}

fn handle_object(ctx: &CliCtx, obj: &Map<String, Value>) -> Option<Value> {
    let id = obj.get("id").cloned();
    let version = obj.get("jsonrpc").and_then(Value::as_str);
    if version != Some("2.0") {
        return Some(jsonrpc_error(
            id.unwrap_or(Value::Null),
            ERR_INVALID_REQUEST,
            "invalid or missing jsonrpc version (expected \"2.0\")",
            None,
        ));
    }
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Some(jsonrpc_error(
            id.unwrap_or(Value::Null),
            ERR_INVALID_REQUEST,
            "invalid or missing method",
            None,
        ));
    };

    let params = obj.get("params");

    // Notifications carry no `id` and must never emit a response.
    if id.is_none() {
        let _ = method;
        return None;
    }
    let req_id = id.expect("checked Some");

    match method {
        "initialize" => Some(handle_initialize(req_id, params)),
        "notifications/initialized" | "notifications/cancelled" => {
            Some(jsonrpc_result(req_id, json!({})))
        }
        "ping" => match ensure_optional_object_params(params) {
            Ok(_) => Some(jsonrpc_result(req_id, json!({}))),
            Err(msg) => Some(jsonrpc_error(req_id, ERR_INVALID_PARAMS, msg, None)),
        },
        "tools/list" => match ensure_optional_object_params(params) {
            Ok(_) => Some(jsonrpc_result(
                req_id,
                json!({ "tools": mcp_tools::tool_definitions() }),
            )),
            Err(msg) => Some(jsonrpc_error(req_id, ERR_INVALID_PARAMS, msg, None)),
        },
        "tools/call" => Some(handle_tools_call(ctx, req_id, params)),
        other => Some(jsonrpc_error(
            req_id,
            ERR_METHOD_NOT_FOUND,
            format!("method not found: {other}"),
            None,
        )),
    }
}

fn handle_initialize(id: Value, params: Option<&Value>) -> Value {
    let params_obj = match ensure_optional_object_params(params) {
        Ok(obj) => obj,
        Err(msg) => return jsonrpc_error(id, ERR_INVALID_PARAMS, msg, None),
    };

    let protocol_version = match params_obj.and_then(|m| m.get("protocolVersion")) {
        None | Some(Value::Null) => DEFAULT_PROTOCOL_VERSION,
        Some(Value::String(requested)) => {
            if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested.as_str()) {
                requested.as_str()
            } else {
                LATEST_PROTOCOL_VERSION
            }
        }
        Some(_) => {
            return jsonrpc_error(
                id,
                ERR_INVALID_PARAMS,
                "initialize params.protocolVersion must be a string",
                None,
            );
        }
    };

    jsonrpc_result(
        id,
        json!({
            "protocolVersion": protocol_version,
            "capabilities": {
                "tools": { "listChanged": false }
            },
            "serverInfo": {
                "name": "ds-note-cli",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": "Local Synology Note Station MCP server. Encrypted notes and encrypted attachments are strictly forbidden and hidden."
        }),
    )
}

fn handle_tools_call(ctx: &CliCtx, id: Value, params: Option<&Value>) -> Value {
    let Some(params_obj) = params.and_then(Value::as_object) else {
        return jsonrpc_error(
            id,
            ERR_INVALID_PARAMS,
            "tools/call requires a JSON object params",
            None,
        );
    };

    let Some(tool_name) = params_obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return jsonrpc_error(
            id,
            ERR_INVALID_PARAMS,
            "tools/call requires non-empty string params.name",
            None,
        );
    };

    let empty_map = Map::new();
    let arguments = match params_obj.get("arguments") {
        None | Some(Value::Null) => &empty_map,
        Some(Value::Object(map)) => map,
        Some(_) => {
            return jsonrpc_error(
                id,
                ERR_INVALID_PARAMS,
                "tools/call params.arguments must be a JSON object",
                None,
            );
        }
    };

    match mcp_tools::call_tool(ctx, tool_name, arguments) {
        Ok(payload) => {
            let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
            jsonrpc_result(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                }),
            )
        }
        Err(ToolCallError::InvalidParams(message)) => jsonrpc_error(
            id,
            ERR_INVALID_PARAMS,
            message,
            Some(json!({ "code": "INVALID_ARGS", "exit_code": 2 })),
        ),
        Err(ToolCallError::Execution(err)) => {
            let err_payload = json!({
                "ok": false,
                "error": {
                    "code": err.code,
                    "message": err.message,
                    "exit_code": err.exit_code
                }
            });
            let text = serde_json::to_string(&err_payload).unwrap_or_default();
            jsonrpc_result(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": true
                }),
            )
        }
    }
}

fn ensure_optional_object_params(params: Option<&Value>) -> Result<Option<&Map<String, Value>>, String> {
    match params {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(_) => Err("params must be a JSON object or null".to_owned()),
    }
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut err_obj = Map::new();
    err_obj.insert("code".to_owned(), json!(code));
    err_obj.insert("message".to_owned(), json!(message.into()));
    if let Some(d) = data {
        err_obj.insert("data".to_owned(), d);
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": Value::Object(err_obj)
    })
}

fn write_response<W: Write>(writer: &mut W, msg: &Value) -> Result<bool, CliError> {
    let line = serde_json::to_string(msg).map_err(|e| CliError::runtime(e.to_string()))?;
    if let Err(e) = writer.write_all(line.as_bytes()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()) {
        if e.kind() == ErrorKind::BrokenPipe {
            return Ok(false);
        }
        return Err(CliError::runtime(format!("write MCP stdout: {e}")));
    }
    Ok(true)
}

enum LineRead {
    Eof,
    Line,
    TooLong,
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<LineRead, CliError> {
    let mut too_long = false;
    let mut saw_any = false;
    loop {
        let available = reader
            .fill_buf()
            .map_err(|e| CliError::runtime(format!("read MCP stdin: {e}")))?;
        if available.is_empty() {
            return Ok(if !saw_any {
                LineRead::Eof
            } else if too_long {
                LineRead::TooLong
            } else {
                LineRead::Line
            });
        }
        saw_any = true;
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..nl_pos];
            if !too_long {
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    too_long = true;
                } else {
                    out.extend_from_slice(chunk);
                }
            }
            reader.consume(nl_pos + 1);
            return Ok(if too_long { LineRead::TooLong } else { LineRead::Line });
        }
        let len = available.len();
        if !too_long {
            if out.len().saturating_add(len) > max_bytes {
                too_long = true;
            } else {
                out.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}
