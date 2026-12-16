//! Running shell commands for `/run`, `/test` and suggested commands.

use anyhow::Result;
use std::path::Path;
use std::process::Command;

use crate::cli::io::InputOutput;
use crate::coders::Coder;
use crate::llm::ChatMessage;
use crate::prompts::RUN_OUTPUT;

pub fn add_output_to_chat(
    coder: &mut Coder,
    io: &InputOutput,
    command: &str,
    output: &str,
) -> Result<()> {
    if io.confirm_ask("Add command output to the chat?")? {
        let content = RUN_OUTPUT
            .text()
            .replace("{command}", command)
            .replace("{output}", output);
        coder.messages.push(ChatMessage::new("user", &content));
        io.log_chat("user", &content)?;
    }
    Ok(())
}

pub fn run_shell_command(
    shell: &str,
    command: &str,
    root: &Path,
    io: &InputOutput,
) -> Result<String> {
    if command.trim().is_empty() {
        io.tool_warning("A command is required.");
        return Ok(String::new());
    }
    #[cfg(windows)]
    let output = match shell.to_ascii_lowercase().as_str() {
        "powershell" | "pwsh" => Command::new(if shell.eq_ignore_ascii_case("pwsh") {
            "pwsh"
        } else {
            "powershell"
        })
        .args(["-NoProfile", "-NonInteractive", "-Command", command])
        .current_dir(root)
        .output()?,
        "bash" | "sh" | "zsh" => Command::new(shell)
            .args(["-c", command])
            .current_dir(root)
            .output()?,
        _ => Command::new("cmd")
            .args(["/C", command])
            .current_dir(root)
            .output()?,
    };
    #[cfg(not(windows))]
    let output = match shell.to_ascii_lowercase().as_str() {
        "powershell" | "pwsh" => Command::new("pwsh")
            .args(["-NoProfile", "-NonInteractive", "-Command", command])
            .current_dir(root)
            .output()?,
        "cmd" => Command::new("sh")
            .args(["-c", command])
            .current_dir(root)
            .output()?,
        _ => Command::new("sh")
            .args(["-c", command])
            .current_dir(root)
            .output()?,
    };
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !stdout.is_empty() {
        io.tool_output(&stdout);
    }
    if !stderr.is_empty() {
        if output.status.success() {
            io.tool_output(&stderr);
        } else {
            io.tool_error(&stderr);
        }
    }
    let status = output.status.code().map_or_else(
        || "terminated by signal".to_string(),
        |code| format!("exit code {code}"),
    );
    let mut transcript = format!("Command {status}.");
    if !stdout.is_empty() {
        transcript.push_str(&format!("\nstdout:\n{stdout}"));
    }
    if !stderr.is_empty() {
        transcript.push_str(&format!("\nstderr:\n{stderr}"));
    }
    Ok(transcript)
}
