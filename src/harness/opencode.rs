//! OpenCode: `opencode run --format json`.

use std::process::Command;

use serde_json::Value;

use super::claude::short_path;
use super::{str_field, AgentEvent, TurnRequest};

pub fn command(req: &TurnRequest) -> Command {
    let mut cmd = Command::new(super::program("opencode"));
    cmd.args(["run", "--format", "json"]);
    if let Some(model) = &req.model {
        cmd.args(["--model", model]);
    }
    if let Some(session) = &req.session_id {
        cmd.args(["--session", session]);
    }
    cmd.arg(&req.prompt);
    cmd
}

pub fn parse(v: &Value) -> Vec<AgentEvent> {
    let mut out = Vec::new();
    if let Some(id) = str_field(v, "sessionID") {
        out.push(AgentEvent::Session(id.to_string()));
    }
    let part = v.get("part");
    match str_field(v, "type") {
        Some("text") => {
            if let Some(text) = part.and_then(|p| str_field(p, "text")) {
                if !text.trim().is_empty() {
                    out.push(AgentEvent::Text(text.to_string()));
                }
            }
        }
        Some("tool_use") => {
            let Some(part) = part else { return out };
            let tool = str_field(part, "tool").unwrap_or("tool");
            let input = part.pointer("/state/input").cloned().unwrap_or(Value::Null);
            let file = str_field(&input, "filePath").map(short_path).unwrap_or_default();
            let (title, detail) = match tool {
                "read" => (format!("Read {file}"), None),
                "edit" | "patch" => (format!("Edited {file}"), None),
                "write" => (format!("Wrote {file}"), None),
                "bash" => (
                    "Ran a command".to_string(),
                    str_field(&input, "command").map(str::to_string),
                ),
                "grep" | "glob" => (
                    format!("Searched for {}", str_field(&input, "pattern").unwrap_or("files")),
                    None,
                ),
                other => (
                    part.pointer("/state/title")
                        .and_then(|t| t.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("Used {other}")),
                    None,
                ),
            };
            out.push(AgentEvent::Tool { title, detail });
        }
        Some("error") => {
            let msg = v
                .pointer("/error/data/message")
                .or_else(|| v.pointer("/error/message"))
                .and_then(|m| m.as_str())
                .unwrap_or("OpenCode reported an error");
            out.push(AgentEvent::Error(msg.to_string()));
        }
        _ => {}
    }
    out
}
