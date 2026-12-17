//! CLI binary entry point for `ds-note-cli`.

#![forbid(unsafe_code)]

use ds_cli::{CliOutput, run_cli};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run_cli(&args, None) {
        Ok((CliOutput::Json(val), compact)) => {
            let envelope = serde_json::json!({ "ok": true, "data": val });
            let serialized = if compact {
                serde_json::to_string(&envelope)
            } else {
                serde_json::to_string_pretty(&envelope)
            };
            match serialized {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    let err_env = serde_json::json!({
                        "ok": false,
                        "error": { "code": "INTERNAL_ERROR", "message": e.to_string() }
                    });
                    eprintln!("{}", serde_json::to_string(&err_env).unwrap_or_default());
                    ExitCode::from(1)
                }
            }
        }
        Ok((CliOutput::Raw(raw), _)) => {
            print!("{raw}");
            if !raw.ends_with('\n') {
                println!();
            }
            ExitCode::SUCCESS
        }
        Ok((CliOutput::Silent, _)) => ExitCode::SUCCESS,
        Err(err) => {
            let envelope = serde_json::json!({
                "ok": false,
                "error": { "code": err.code, "message": err.message }
            });
            eprintln!("{}", serde_json::to_string(&envelope).unwrap_or_default());
            ExitCode::from(err.exit_code)
        }
    }
}
