//! Harness adapters: each coding agent CLI is driven as a child process that
//! streams JSON lines, which we normalize into [`AgentEvent`]s.

mod claude;
mod codex;
mod opencode;

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HarnessKind {
    ClaudeCode,
    Codex,
    OpenCode,
}

impl HarnessKind {
    pub const ALL: [HarnessKind; 3] = [Self::ClaudeCode, Self::Codex, Self::OpenCode];

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
        }
    }

    pub fn binary(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
        }
    }

    pub fn is_installed(self) -> bool {
        which::which(self.binary()).is_ok()
    }

    /// Models offered in the picker. `None` means "the harness default".
    pub fn models(self) -> &'static [(&'static str, Option<&'static str>)] {
        match self {
            Self::ClaudeCode => &[
                ("Default", None),
                ("Opus", Some("opus")),
                ("Sonnet", Some("sonnet")),
                ("Haiku", Some("haiku")),
            ],
            Self::Codex => &[("Default", None), ("GPT-5 Codex", Some("gpt-5-codex"))],
            Self::OpenCode => &[("Default", None)],
        }
    }

    fn build_command(self, req: &TurnRequest) -> Command {
        match self {
            Self::ClaudeCode => claude::command(req),
            Self::Codex => codex::command(req),
            Self::OpenCode => opencode::command(req),
        }
    }

    /// Whether the prompt is written to stdin instead of passed as an argument.
    /// Avoids argument-escaping problems with Windows `.cmd` shims and long prompts.
    fn prompt_via_stdin(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Codex)
    }

    fn parse_line(self, line: &str) -> Vec<AgentEvent> {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return Vec::new();
        };
        match self {
            Self::ClaudeCode => claude::parse(&value),
            Self::Codex => codex::parse(&value),
            Self::OpenCode => opencode::parse(&value),
        }
    }
}

/// What the agent may do without asking. Harnesses run headless, so there is
/// no way to approve an action mid-turn: anything outside the mode is denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PermissionMode {
    /// Read and plan only; no edits, no commands.
    ReadOnly,
    /// Edit files in the project; shell commands are denied.
    #[default]
    AutoEdit,
    /// Edit files and run any command (git, cargo, network...) without asking.
    FullAccess,
}

impl PermissionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read only",
            Self::AutoEdit => "Auto edit",
            Self::FullAccess => "Full access",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::ReadOnly => Self::AutoEdit,
            Self::AutoEdit => Self::FullAccess,
            Self::FullAccess => Self::ReadOnly,
        }
    }
}

/// One user turn sent to a harness.
#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub cwd: PathBuf,
    pub prompt: String,
    pub model: Option<String>,
    pub permission: PermissionMode,
    /// Harness-side session/thread id to resume, if the thread already has one.
    pub session_id: Option<String>,
}

/// Normalized streaming events, shared by every harness.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// The harness told us which session id to use for follow-up turns.
    Session(String),
    /// A block of assistant prose.
    Text(String),
    /// The agent used a tool (ran a command, edited a file, ...).
    Tool { title: String, detail: Option<String> },
    Error(String),
    /// The turn is over (successfully or not).
    Finished,
}

/// Handle on a running turn; dropping it does not stop the process, call `cancel`.
#[derive(Clone)]
pub struct RunningTurn {
    child: Arc<Mutex<Option<Child>>>,
}

impl RunningTurn {
    pub fn cancel(&self) {
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }
}

/// Spawn the harness and stream its events into the returned channel.
pub fn start_turn(
    kind: HarnessKind,
    req: TurnRequest,
) -> anyhow::Result<(RunningTurn, flume::Receiver<AgentEvent>)> {
    let mut cmd = kind.build_command(&req);
    let stdin_prompt = kind.prompt_via_stdin();
    cmd.current_dir(&req.cwd)
        .stdin(if stdin_prompt { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("Could not start `{}`: {e}", kind.binary()))?;
    if stdin_prompt {
        if let Some(mut stdin) = child.stdin.take() {
            let prompt = req.prompt.clone();
            // Write on a thread so a large prompt can never block the UI; dropping closes stdin.
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = stdin.write_all(prompt.as_bytes());
            });
        }
    }
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let (tx, rx) = flume::unbounded();
    let child = Arc::new(Mutex::new(Some(child)));

    // Collect stderr so we can surface it if the process fails.
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    {
        let stderr_buf = stderr_buf.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let mut buf = stderr_buf.lock().unwrap();
                buf.push_str(&line);
                buf.push('\n');
            }
        });
    }

    {
        let child = child.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line.trim().is_empty() {
                    continue;
                }
                for event in kind.parse_line(&line) {
                    let _ = tx.send(event);
                }
            }
            let status = child.lock().unwrap().take().and_then(|mut c| c.wait().ok());
            if let Some(status) = status {
                if !status.success() {
                    let err = stderr_buf.lock().unwrap().trim().to_string();
                    let msg = if err.is_empty() {
                        format!("{} exited with {status}", kind.label())
                    } else {
                        last_lines(&err, 6)
                    };
                    let _ = tx.send(AgentEvent::Error(msg));
                }
            }
            let _ = tx.send(AgentEvent::Finished);
        });
    }

    Ok((RunningTurn { child }, rx))
}

/// Full path of a harness CLI. On Windows this finds `.cmd`/`.exe` shims that
/// `Command::new("name")` alone would miss.
pub(crate) fn program(name: &str) -> std::ffi::OsString {
    which::which(name)
        .map(|p| p.into_os_string())
        .unwrap_or_else(|_| name.into())
}

/// GUI apps launched from Finder or a desktop launcher get a minimal PATH, so
/// CLIs installed in the user's shell (npm, Homebrew, ~/.local/bin) are invisible.
/// Import the login shell's PATH and add the usual install locations.
#[cfg(unix)]
pub fn import_shell_path() {
    let mut paths: Vec<std::path::PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for p in std::env::split_paths(&login_shell_path().unwrap_or_default()) {
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    if let Some(home) = dirs::home_dir() {
        for extra in [".local/bin", ".npm-global/bin", ".bun/bin", ".opencode/bin", ".cargo/bin"] {
            let p = home.join(extra);
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
    }
    for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let p = std::path::PathBuf::from(extra);
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        // Called once at startup, before any other thread exists.
        unsafe { std::env::set_var("PATH", joined) };
    }
}

/// PATH as seen by the user's interactive login shell, with a timeout so a
/// misbehaving shell config can never block startup.
#[cfg(unix)]
fn login_shell_path() -> Option<String> {
    use std::io::Read;
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", "printf '__HARNESS_PATH__%s__END__' \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let start = out.find("__HARNESS_PATH__")? + "__HARNESS_PATH__".len();
    let end = out[start..].find("__END__")? + start;
    Some(out[start..end].to_string())
}

fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(windows)]
fn hide_console_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console_window(_cmd: &mut Command) {}

pub(crate) fn str_field<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(|x| x.as_str())
}
