//! The Claude CLI process: locked down (no tools, no MCP, no settings, an
//! empty working folder, a trimmed environment), stream-json both ways.
//! One process serves one task and is killed when it ends; a warm spare is
//! started ahead of time to hide the CLI's start-up.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::stream::{self, Event};

/// Environment variables the CLI may see: enough to find its login and run.
/// No `*_API_KEY`, no proxies or tokens from the user's shell.
pub const ENV_KEEP: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "USERNAME",
    "USERDOMAIN",
    "COMPUTERNAME",
    "ComSpec",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "CommonProgramFiles",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS",
    "PATHEXT",
    "CLAUDE_CONFIG_DIR",
];

/// Whether an environment variable is passed to the CLI.
pub fn keep_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if upper.ends_with("_API_KEY") || upper.contains("TOKEN") || upper.contains("SECRET") {
        return false;
    }
    ENV_KEEP.iter().any(|k| k.eq_ignore_ascii_case(name))
}

/// The CLI arguments, model and system prompt included.
pub fn args(model: &str, system_prompt: &str) -> Vec<String> {
    [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--model",
        model,
        "--tools",
        "",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--setting-sources",
        "",
        "--system-prompt",
        system_prompt,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// claude.exe: the configured path, else PATH, else `%USERPROFILE%\.local\bin`.
pub fn find_claude(configured: &str) -> Result<PathBuf, String> {
    // The default (Gemini only) build never looks for or starts the Claude CLI.
    if !cfg!(feature = "claude") {
        let _ = configured;
        return Err(NOT_IN_BUILD.into());
    }
    if !configured.trim().is_empty() {
        let p = PathBuf::from(configured.trim());
        return if p.is_file() {
            Ok(p)
        } else {
            Err(format!("claude_path in config.toml does not exist: {}", p.display()))
        };
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("USERPROFILE") {
        dirs.push(PathBuf::from(home).join(".local").join("bin"));
    }
    for d in dirs {
        let p = d.join("claude.exe");
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(
        "Claude CLI not found. Install Claude Code (claude.exe) and sign in with `claude`, \
         or set claude_path in config.toml."
            .into(),
    )
}

/// Why the Claude CLI is never used in the default build.
pub const NOT_IN_BUILD: &str = "this build of Updraft uses Gemini only";

#[derive(Debug)]
pub enum Msg {
    Event(Event),
    /// stdout closed: the process ended. Holds the end of its stderr.
    Closed(String),
}

pub struct Claude {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Msg>,
    pub model: String,
    #[allow(dead_code)]
    pub spawned: Instant,
    stderr: Arc<Mutex<String>>,
}

impl Claude {
    pub fn spawn(exe: &PathBuf, model: &str, system_prompt: &str, cwd: &PathBuf) -> Result<Claude, String> {
        if !cfg!(feature = "claude") {
            return Err(NOT_IN_BUILD.into());
        }
        std::fs::create_dir_all(cwd).map_err(|e| format!("brain folder {}: {e}", cwd.display()))?;
        let mut cmd = Command::new(exe);
        cmd.args(args(model, system_prompt))
            .current_dir(cwd)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in std::env::vars_os() {
            if let Some(name) = k.to_str()
                && keep_env(name)
            {
                cmd.env(&k, v);
            }
        }
        // Only the system folders on PATH: claude.exe is called by full path.
        if let Some(root) = std::env::var_os("SystemRoot") {
            let root = PathBuf::from(root);
            if let Ok(p) = std::env::join_paths([root.join("System32"), root.clone()]) {
                cmd.env("PATH", p);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot start Claude CLI ({}): {e}", exe.display()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut stderr_pipe = child.stderr.take().ok_or("no stderr")?;
        let stderr = Arc::new(Mutex::new(String::new()));
        let tail = stderr.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr_pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut t) = tail.lock() {
                    t.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if t.len() > 4000 {
                        let cut = t.len() - 2000;
                        let cut = (cut..t.len()).find(|i| t.is_char_boundary(*i)).unwrap_or(t.len());
                        t.drain(..cut);
                    }
                }
            }
        });
        let (tx, rx) = channel();
        let tail2 = stderr.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let e = stream::parse(&line);
                if e != Event::Ignored && tx.send(Msg::Event(e)).is_err() {
                    return;
                }
            }
            // Give the stderr reader a moment to catch the last words.
            std::thread::sleep(Duration::from_millis(100));
            let why = tail2.lock().map(|t| t.trim().to_string()).unwrap_or_default();
            let _ = tx.send(Msg::Closed(why));
        });
        Ok(Claude {
            child,
            stdin,
            rx,
            model: model.to_string(),
            spawned: Instant::now(),
            stderr,
        })
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Send one user message (a stream-json line).
    pub fn send(&mut self, message: &str) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("Claude CLI input is closed")?;
        stdin
            .write_all(message.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("Claude CLI stopped reading: {e}. {}", self.stderr_tail()))
    }

    /// The next message, or None after `timeout`.
    pub fn recv(&self, timeout: Duration) -> Option<Msg> {
        match self.rx.recv_timeout(timeout) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Msg::Closed(self.stderr_tail())),
        }
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr.lock().map(|t| t.trim().to_string()).unwrap_or_default()
    }

    pub fn kill(&mut self) {
        self.stdin = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Claude {
    fn drop(&mut self) {
        self.kill();
    }
}

/// One CLI process kept ready for the next task.
#[derive(Default)]
pub struct Spare {
    slot: Option<Claude>,
}

impl Spare {
    /// A ready process for `model`: the spare when it is alive and runs that
    /// model, else a new one.
    pub fn take(&mut self, exe: &PathBuf, model: &str, prompt: &str, cwd: &PathBuf) -> Result<Claude, String> {
        if let Some(mut c) = self.slot.take()
            && c.model == model
            && c.alive()
        {
            return Ok(c);
        }
        Claude::spawn(exe, model, prompt, cwd)
    }

    /// Start the next spare now (its start-up runs while the task works).
    pub fn refill(&mut self, exe: &PathBuf, model: &str, prompt: &str, cwd: &PathBuf) {
        if self.slot.as_mut().is_some_and(|c| c.model == model && c.alive()) {
            return;
        }
        self.slot = Claude::spawn(exe, model, prompt, cwd).ok();
    }

    pub fn clear(&mut self) {
        self.slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_is_trimmed() {
        assert!(keep_env("USERPROFILE"));
        assert!(keep_env("SystemRoot"));
        assert!(keep_env("systemroot"));
        assert!(!keep_env("ANTHROPIC_API_KEY"));
        assert!(!keep_env("OPENAI_API_KEY"));
        assert!(!keep_env("GITHUB_TOKEN"));
        assert!(!keep_env("PATH"), "PATH is rebuilt, never passed through");
        assert!(!keep_env("HTTPS_PROXY"));
    }

    #[test]
    fn the_cli_runs_with_tools_mcp_and_settings_off() {
        let a = args("haiku", "SYS");
        let pos = |flag: &str| a.iter().position(|x| x == flag).unwrap();
        assert_eq!(a[pos("--tools") + 1], "");
        assert_eq!(a[pos("--setting-sources") + 1], "");
        assert_eq!(a[pos("--model") + 1], "haiku");
        assert_eq!(a[pos("--system-prompt") + 1], "SYS");
        assert!(a.contains(&"--strict-mcp-config".to_string()));
        assert!(a.contains(&"--no-session-persistence".to_string()));
        assert!(!a.iter().any(|x| x.contains("dangerously")));
    }
}
