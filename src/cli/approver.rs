//! Console confirmation for tool calls, the commands of `run_command` and the
//! servers of a project.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;

use crate::mcp::project::{Choice, FILE, ProjectServer};
use crate::tools::ToolApprover;
use crate::utils::visible;

pub struct ConsoleToolApprover {
    pub yes_always: bool,
    /// Brave mode, shared with the `/brave` command so it can be toggled at runtime.
    pub brave: Arc<AtomicBool>,
    pub pretty: bool,
}

#[async_trait]
impl ToolApprover for ConsoleToolApprover {
    async fn approve(&self, server_tool: &str, args: &str) -> bool {
        let text = format!("Tool call: {} {}", visible(server_tool), visible(args));
        if self.pretty {
            println!("\x1b[33m{text}\x1b[0m");
        } else {
            println!("{text}");
        }
        if self.yes_always || self.brave.load(Ordering::Relaxed) {
            return true;
        }
        confirm("Allow this tool call?")
    }

    async fn approve_command(&self, command: &str) -> bool {
        // Not even `yes_always` and brave mode skip the question.
        let text = format!("Run command: {}", visible(command));
        if self.pretty {
            println!("\x1b[33m{text}\x1b[0m");
        } else {
            println!("{text}");
        }
        confirm("Run this command?")
    }
}

fn confirm(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut response = String::new();
    if std::io::stdin().read_line(&mut response).is_err() {
        return false;
    }
    matches!(response.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Asks whether a server of the project's `.mcp.json` may start. Anything but
/// a clear yes is a no.
pub fn ask_project_server(server: &ProjectServer) -> Choice {
    println!(
        "This project wants to use an MCP server ({FILE}). It can run programs on your computer or send data to the address:\n  {}",
        server.describe()
    );
    print!("Start it? [y]es, [a]lways, [N]o, ne[v]er: ");
    let _ = std::io::stdout().flush();
    let mut response = String::new();
    match std::io::stdin().read_line(&mut response) {
        Ok(_) => parse_choice(&response),
        Err(_) => Choice::Reject,
    }
}

fn parse_choice(response: &str) -> Choice {
    match response.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Choice::Allow,
        "a" | "always" => Choice::AlwaysAllow,
        "v" | "never" => Choice::NeverAllow,
        _ => Choice::Reject,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_answer_starts_a_project_server() {
        assert_eq!(parse_choice("Y\n"), Choice::Allow);
        assert_eq!(parse_choice("always\r\n"), Choice::AlwaysAllow);
        assert_eq!(parse_choice("v"), Choice::NeverAllow);
        for response in ["", "\n", "n", "yep"] {
            assert_eq!(parse_choice(response), Choice::Reject);
        }
    }
}
