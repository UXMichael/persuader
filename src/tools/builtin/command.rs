//! `run_command`: runs a shell command in the project folder.
//!
//! The user approves every single command, also with `--yes-always` and in
//! brave mode ([`Approval::Command`]), except for those that their own
//! patterns allow ([`crate::tools::approvals`]). The command gets no input, and it is
//! stopped with everything it started when it takes too long or when the user
//! cancels the turn.

use super::{Approval, BuiltinTool, integer, parse_args, string};
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

pub const COMMAND_TOOL: &str = "run_command";
const DEFAULT_TIMEOUT_SECS: usize = 120;
const MAX_TIMEOUT_SECS: usize = 1_800;
/// Of longer output, this much is kept from the start and from the end.
const KEEP_BYTES: usize = 256 * 1024;
/// How long to wait for the rest of the output once the command has ended: a
/// background process it started may keep the output open forever.
const OUTPUT_GRACE: Duration = Duration::from_secs(1);

pub struct RunCommand;

/// The shell that runs the commands; the model has to know its syntax.
struct Shell {
    program: &'static str,
    description: &'static str,
}

static SHELL: LazyLock<Shell> = LazyLock::new(|| {
    let installed = |program: &str| which::which(program).is_ok();
    if cfg!(windows) {
        if installed("pwsh") {
            Shell {
                program: "pwsh",
                description: "PowerShell 7 on Windows",
            }
        } else {
            Shell {
                program: "powershell",
                description: "Windows PowerShell 5.1 (no `&&` or `||`)",
            }
        }
    } else {
        let (program, description) = match (installed("bash"), cfg!(target_os = "macos")) {
            (true, true) => ("bash", "bash 3.2 on macOS"),
            (true, false) => ("bash", "bash on Linux"),
            (false, true) => ("sh", "sh on macOS"),
            (false, false) => ("sh", "sh on Linux"),
        };
        Shell {
            program,
            description,
        }
    }
});

impl Shell {
    fn command(&self, command: &str) -> tokio::process::Command {
        let mut process = tokio::process::Command::new(self.program);
        if cfg!(windows) {
            process.args(["-NoProfile", "-NonInteractive", "-Command"]);
            process.arg(powershell_script(command));
        } else {
            process.args(["-c", command]);
        }
        process
    }
}

/// PowerShell writes in the system's code page and reports every failure as
/// exit code 1 unless told otherwise.
fn powershell_script(command: &str) -> String {
    format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n{command}\nif ($?) {{ exit 0 }}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}\nexit 1"
    )
}

#[async_trait]
impl BuiltinTool for RunCommand {
    fn name(&self) -> &'static str {
        COMMAND_TOOL
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some(format!(
                "Run a command in the project folder with {}, e.g. to build or test. The user may have to approve the command. It cannot ask for input and is stopped at the timeout, so do not start servers or watchers. Returns the exit code and the output.",
                SHELL.description
            )),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "The command line"},
                    "timeout": {"type": "integer", "description": "Seconds until the command is stopped (default 120, at most 1800)"}
                },
                "required": ["command"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.agent_tools
    }

    fn title(&self, args: &Value) -> String {
        format!(
            "{COMMAND_TOOL} {}",
            string(args, "command").unwrap_or_default()
        )
    }

    fn approval(&self, _context: &ToolContext<'_>, args: &Value) -> Approval {
        match string(args, "command") {
            Some(command) => Approval::Command(command.to_string()),
            None => Approval::NotNeeded,
        }
    }

    fn unbounded_output(&self) -> bool {
        true
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let args = match parse_args(args_json) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let Some(command) = string(&args, "command") else {
            return "Error: missing `command`".to_string();
        };
        let timeout = integer(&args, "timeout")
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS);
        run(command, context.root, Duration::from_secs(timeout as u64)).await
    }
}

async fn run(command: &str, root: &Path, timeout: Duration) -> String {
    let child = SHELL
        .command(command)
        .current_dir(root)
        // Programs that would wait for a key or a password fail instead.
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        // `git status` must not lock the index while another agent commits.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => return format!("Error: could not start {}: {error}", SHELL.program),
    };
    // Also runs when the turn is cancelled and this future is dropped.
    let mut processes = ProcessTree(child.id());
    let output = Arc::new(Mutex::new(Output::default()));
    let mut readers = tokio::task::JoinSet::new();
    if let Some(stdout) = child.stdout.take() {
        readers.spawn(read(stdout, Arc::clone(&output)));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.spawn(read(stderr, Arc::clone(&output)));
    }

    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => {
            processes.0 = None;
            match status.code() {
                Some(code) => format!("Exit code {code}"),
                None => "Terminated by a signal".to_string(),
            }
        }
        Ok(Err(error)) => format!("Error: could not wait for the command: {error}"),
        Err(_) => {
            drop(processes);
            format!("Stopped after {} seconds (timeout)", timeout.as_secs())
        }
    };
    let _ = tokio::time::timeout(OUTPUT_GRACE, async {
        while readers.join_next().await.is_some() {}
    })
    .await;
    let output = output.lock().unwrap_or_else(PoisonError::into_inner).text();
    if output.is_empty() {
        format!("{status}, no output")
    } else {
        format!("{status}\n{output}")
    }
}

async fn read(mut stream: impl AsyncRead + Unpin, output: Arc<Mutex<Output>>) {
    let mut buffer = [0; 8_192];
    while let Ok(count) = stream.read(&mut buffer).await {
        if count == 0 {
            break;
        }
        output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(&buffer[..count]);
    }
}

/// stdout and stderr in the order they arrive, without the middle of very
/// long output.
#[derive(Default)]
struct Output {
    start: Vec<u8>,
    end: VecDeque<u8>,
    dropped: usize,
}

impl Output {
    fn push(&mut self, bytes: &[u8]) {
        let (start, end) = bytes.split_at(bytes.len().min(KEEP_BYTES - self.start.len()));
        self.start.extend_from_slice(start);
        self.end.extend(end);
        let excess = self.end.len().saturating_sub(KEEP_BYTES);
        self.end.drain(..excess);
        self.dropped += excess;
    }

    fn text(&self) -> String {
        static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\x1b(\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\))")
                .expect("escape sequence regex is valid")
        });
        let mut bytes = self.start.clone();
        if self.dropped > 0 {
            bytes.extend(format!("\n[... {} bytes left out ...]\n", self.dropped).bytes());
        }
        bytes.extend(&self.end);
        let text = String::from_utf8_lossy(&bytes);
        ESCAPES.replace_all(&text, "").trim_end().to_string()
    }
}

/// Stops a process and all it started when dropped. Killing only the shell
/// would leave e.g. the test run it started behind.
pub(in crate::tools) struct ProcessTree(pub Option<u32>);

impl Drop for ProcessTree {
    fn drop(&mut self) {
        let Some(root) = self.0 else {
            return;
        };
        let mut kill;
        if cfg!(windows) {
            kill = std::process::Command::new("taskkill");
            kill.args(["/T", "/F", "/PID", &root.to_string()]);
        } else {
            kill = std::process::Command::new("kill");
            kill.arg("-KILL").arg(root.to_string());
            let list = std::process::Command::new("ps")
                .args(["-A", "-o", "pid=,ppid="])
                .output();
            if let Ok(list) = list {
                let list = String::from_utf8_lossy(&list.stdout).into_owned();
                kill.args(descendants(root, &list).iter().map(u32::to_string));
            }
        }
        let _ = kill
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// All direct and indirect children of `root` in lines of `pid parent`.
fn descendants(root: u32, list: &str) -> Vec<u32> {
    let processes: Vec<(u32, u32)> = list
        .lines()
        .filter_map(|line| {
            let mut numbers = line.split_whitespace().map(str::parse);
            Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
        })
        .collect();
    let mut found = vec![root];
    let mut index = 0;
    while let Some(&parent) = found.get(index) {
        for (pid, of) in &processes {
            if *of == parent && !found.contains(pid) {
                found.push(*pid);
            }
        }
        index += 1;
    }
    found.split_off(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_keeps_the_exit_code() {
        let script = powershell_script("cargo test # all");
        assert!(script.contains("UTF8\ncargo test # all\nif ($?)"));
    }

    #[test]
    fn long_output_keeps_start_and_end() {
        let mut output = Output::default();
        output.push(b"\x1b[31mfirst\x1b[0m");
        output.push(&vec![b'x'; 3 * KEEP_BYTES]);
        output.push(b"last\n");
        let text = output.text();
        assert!(text.starts_with("firstxxx") && text.ends_with("xxxlast"));
        assert!(text.contains("bytes left out") && text.len() < 2 * KEEP_BYTES + 100);
    }

    #[test]
    fn finds_children_of_children() {
        let list = "  1 0\n 10 1\n 12 11\n 11 10\n 20 1\n";
        assert_eq!(descendants(10, list), [11, 12]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn returns_exit_code_and_output_of_both_streams() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("here.txt"), "").unwrap();
        let limit = Duration::from_secs(20);
        assert_eq!(
            run("ls; echo bad >&2; exit 3", temp.path(), limit).await,
            "Exit code 3\nhere.txt\nbad"
        );
        assert_eq!(
            run("cat", temp.path(), limit).await,
            "Exit code 0, no output"
        );
        // A background process does not hold the answer back.
        let started = std::time::Instant::now();
        assert_eq!(
            run("sleep 15 & echo ok", temp.path(), limit).await,
            "Exit code 0\nok"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_and_cancelling_stop_everything_the_command_started() {
        let temp = tempfile::tempdir().unwrap();
        let command = "(sleep 2; touch late) | cat; true";
        let result = run(command, temp.path(), Duration::from_millis(300)).await;
        assert!(result.starts_with("Stopped after"), "{result}");
        let cancelled = tokio::time::timeout(
            Duration::from_millis(300),
            run(command, temp.path(), Duration::from_secs(20)),
        );
        assert!(cancelled.await.is_err());
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        assert!(!temp.path().join("late").exists());
    }
}
