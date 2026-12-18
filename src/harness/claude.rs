//! Claude Code: `claude -p --output-format stream-json --verbose`.

use std::process::Command;

use serde_json::Value;

use super::{str_field, AgentEvent, PermissionMode, TurnRequest};

pub fn command(req: &TurnRequest) -> Command {
    let mut cmd = Command::new(super::program("claude"));
    let mode = match req.permission {
        PermissionMode::ReadOnly => "plan",
        PermissionMode::AutoEdit => "acceptEdits",
        PermissionMode::FullAccess => "bypassPermissions",
    };
    // The prompt goes through stdin (see `HarnessKind::prompt_via_stdin`).
    cmd.arg("-p")
        .args(["--output-format", "stream-json", "--verbose"])
        .args(["--permission-mode", mode]);
    if let Some(model) = &req.model {
        cmd.args(["--model", model]);
    }
    if let Some(session) = &req.session_id {
        cmd.args(["--resume", session]);
    }
    cmd
}

pub fn parse(v: &Value) -> Vec<AgentEvent> {
    let mut out = Vec::new();
    match str_field(v, "type") {
        Some("system") => {
            if let Some(id) = str_field(v, "session_id") {
                out.push(AgentEvent::Session(id.to_string()));
            }
        }
        Some("assistant") => {
            let content = v
                .pointer("/message/content")
                .and_then(|c| c.as_array())
                .cloned()
                .unwrap_or_default();
            for block in content {
                match str_field(&block, "type") {
                    Some("text") => {
                        if let Some(text) = str_field(&block, "text") {
                            if !text.trim().is_empty() {
                                out.push(AgentEvent::Text(text.to_string()));
                            }
                        }
                    }
                    Some("tool_use") => {
                        let name = str_field(&block, "name").unwrap_or("Tool");
                        let input = block.get("input").cloned().unwrap_or(Value::Null);
                        out.push(describe_tool(name, &input));
                    }
                    _ => {}
                }
            }
        }
        Some("result") => {
            if v.get("is_error").and_then(|e| e.as_bool()) == Some(true) {
                let msg = str_field(v, "result").unwrap_or("Claude Code reported an error");
                out.push(AgentEvent::Error(msg.to_string()));
            }
            if let Some(id) = str_field(v, "session_id") {
                out.push(AgentEvent::Session(id.to_string()));
            }
        }
        _ => {}
    }
    out
}

fn describe_tool(name: &str, input: &Value) -> AgentEvent {
    let file = || {
        str_field(input, "file_path")
            .or_else(|| str_field(input, "path"))
            .map(short_path)
            .unwrap_or_default()
    };
    let (title, detail) = match name {
        "Read" => (format!("Read {}", file()), None),
        "Edit" | "MultiEdit" => (format!("Edited {}", file()), None),
        "Write" => (format!("Wrote {}", file()), None),
        "Bash" => (
            "Ran a command".to_string(),
            str_field(input, "command").map(str::to_string),
        ),
        "Grep" | "Glob" => (
            format!("Searched for {}", str_field(input, "pattern").unwrap_or("files")),
            None,
        ),
        "WebFetch" | "WebSearch" => (
            "Searched the web".to_string(),
            str_field(input, "query")
                .or_else(|| str_field(input, "url"))
                .map(str::to_string),
        ),
        "TodoWrite" => ("Updated the plan".to_string(), None),
        other => (format!("Used {other}"), None),
    };
    AgentEvent::Tool { title, detail }
}

pub(crate) fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    match parts.len() {
        0 => path.to_string(),
        1 | 2 => parts.join("/"),
        n => format!(".../{}/{}", parts[n - 2], parts[n - 1]),
    }
}
