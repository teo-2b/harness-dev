//! Local persistence: projects and threads, saved as JSON in the user's data dir.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::harness::{HarnessKind, PermissionMode};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub path: PathBuf,
    #[serde(default = "yes")]
    pub expanded: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thread {
    pub id: Uuid,
    pub project_id: Uuid,
    pub title: String,
    pub harness: HarnessKind,
    pub model: Option<String>,
    /// Session id assigned by the harness, used to resume the conversation.
    pub session_id: Option<String>,
    pub messages: Vec<Message>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Message {
    User(String),
    Assistant(String),
    Tool { title: String, detail: Option<String> },
    Error(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Store {
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    #[serde(default)]
    pub permission: PermissionMode,
}

impl Store {
    fn file() -> PathBuf {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("harness")
            .join("state.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = Self::file();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            // Write then rename so a crash never leaves a half-written file.
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }

    pub fn add_project(&mut self, path: PathBuf) -> Uuid {
        if let Some(p) = self.projects.iter().find(|p| p.path == path) {
            return p.id;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let id = Uuid::new_v4();
        self.projects.push(Project { id, name, path, expanded: true });
        id
    }

    pub fn project(&self, id: Uuid) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn thread(&self, id: Uuid) -> Option<&Thread> {
        self.threads.iter().find(|t| t.id == id)
    }

    pub fn thread_mut(&mut self, id: Uuid) -> Option<&mut Thread> {
        self.threads.iter_mut().find(|t| t.id == id)
    }

    /// Threads of a project, most recently updated first.
    pub fn threads_of(&self, project_id: Uuid) -> Vec<&Thread> {
        let mut threads: Vec<&Thread> =
            self.threads.iter().filter(|t| t.project_id == project_id).collect();
        threads.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        threads
    }
}

/// A thread title from the first prompt: first line, trimmed to ~48 chars.
pub fn title_from_prompt(prompt: &str) -> String {
    let line = prompt.lines().next().unwrap_or("").trim();
    if line.chars().count() <= 48 {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(47).collect::<String>().trim_end())
    }
}
