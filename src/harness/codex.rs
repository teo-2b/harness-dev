//! Codex: `codex exec --json` (and `codex exec resume <id>` for follow-ups).

use std::process::Command;

use serde_json::Value;

use super::claude::short_path;
use super::{str_field, AgentEvent, PermissionMode, TurnRequest};

pub fn command(req: &TurnRequest) -> Command {
    let mut cmd = Command::new(super::program("codex"));
    cmd.arg("exec");
    if let Some(session) = &req.session_id {
        cmd.args(["resume", session]);
    }
    cmd.args(["--json", "--skip-git-repo-check"]);
    match req.permission {
        PermissionMode::ReadOnly => cmd.args(["--sandbox", "read-only"]),
        PermissionMode::AutoEdit => cmd.arg("--full-auto"),
        PermissionMode::FullAccess => cmd.arg("--dangerously-bypass-approvals-and-sandbox"),
    };
    if let Some(model) = &req.model {
        cmd.args(["--model", model]);
    }
    // "-" makes codex read the prompt from stdin.
    cmd.arg("-");
    cmd
}

pub fn parse(v: &Value) -> Vec<AgentEvent> {
    let mut out = Vec::new();
    match str_field(v, "type") {
        Some("thread.started") => {
            if let Some(id) = str_field(v, "thread_id") {
                out.push(AgentEvent::Session(id.to_string()));
            }
        }
        Some("item.completed") => {
            let Some(item) = v.get("item") else { return out };
            match str_field(item, "type") {
                Some("agent_message") => {
                    if let Some(text) = str_field(item, "text") {
                        out.push(AgentEvent::Text(text.to_string()));
                    }
                }
                Some("command_execution") => out.push(AgentEvent::Tool {
                    title: "Ran a command".into(),
                    detail: str_field(item, "command").map(str::to_string),
                }),
                Some("file_change") => {
                    let changes = item
                        .get("changes")
                        .and_then(|c| c.as_array())
                        .cloned()
                        .unwrap_or_default();
                    for change in changes {
                        let path = str_field(&change, "path").map(short_path).unwrap_or_default();
                        let verb = match str_field(&change, "kind") {
                            Some("add") => "Created",
                            Some("delete") => "Deleted",
                            _ => "Edited",
                        };
                        out.push(AgentEvent::Tool { title: format!("{verb} {path}"), detail: None });
                    }
                }
                Some("web_search") => out.push(AgentEvent::Tool {
                    title: "Searched the web".into(),
                    detail: str_field(item, "query").map(str::to_string),
                }),
                Some("mcp_tool_call") => out.push(AgentEvent::Tool {
                    title: format!("Used {}", str_field(item, "tool").unwrap_or("a tool")),
                    detail: None,
                }),
                Some("error") => {
                    if let Some(msg) = str_field(item, "message") {
                        out.push(AgentEvent::Error(msg.to_string()));
                    }
                }
                _ => {}
            }
        }
        Some("turn.failed") => {
            let msg = v
                .pointer("/error/message")
                .and_then(|m| m.as_str())
                .unwrap_or("Codex turn failed");
            out.push(AgentEvent::Error(msg.to_string()));
        }
        Some("error") => {
            if let Some(msg) = str_field(v, "message") {
                out.push(AgentEvent::Error(msg.to_string()));
            }
        }
        _ => {}
    }
    out
}
