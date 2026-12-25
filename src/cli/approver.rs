//! Console confirmation for tool calls, the commands of `run_command` and the
//! servers of a project.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;

use crate::cli::console;
use crate::mcp::project::{Choice, FILE, ProjectServer};
use crate::tools::{About, Question, ToolApprover};
use crate::utils::visible;
use persuader_extensions::{self as extensions, Extension};

pub struct ConsoleToolApprover {
    pub yes_always: bool,
    /// Brave mode, shared with the `/brave` command so it can be toggled at runtime.
    pub brave: Arc<AtomicBool>,
    pub pretty: bool,
}

#[async_trait]
impl ToolApprover for ConsoleToolApprover {
    async fn approve(&self, question: Question<'_>) -> bool {
        let (text, prompt) = match question.about {
            About::Tool(label) => (
                format!("Tool call: {} {}", visible(label), visible(question.args)),
                "Allow this tool call?",
            ),
            About::Command(command) => (
                format!("Run command: {}", visible(command)),
                "Run this command?",
            ),
            About::Edit(edit) => (
                format!("Edit {}\n{}", visible(&edit.shown), visible(&edit.diff())),
                "Write this change?",
            ),
        };
        let text = if question.agent.is_empty() {
            text
        } else {
            format!("[{}] {text}", question.agent)
        };
        let text = if self.pretty {
            format!("\x1b[33m{text}\x1b[0m")
        } else {
            text
        };
        // Not even `yes_always` and brave mode skip the question for commands.
        let is_command = matches!(question.about, About::Command(_));
        let automatic = self.yes_always || self.brave.load(Ordering::Relaxed);
        if automatic && !is_command && !question.required {
            console::print_line(text);
            return true;
        }
        console::ask(|| {
            println!("{text}");
            confirm(prompt)
        })
        .await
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
    ask_choice("Start it?")
}

/// Asks whether an extension may be used.
pub fn ask_extension(extension: &Extension) -> extensions::Choice {
    println!("{}", crate::extensions::question(extension));
    extension_choice(ask_choice("Use it?"))
}

pub fn extension_choice(choice: Choice) -> extensions::Choice {
    match choice {
        Choice::Allow => extensions::Choice::AllowOnce,
        Choice::AlwaysAllow => extensions::Choice::Allow,
        Choice::Reject => extensions::Choice::RejectOnce,
        Choice::NeverAllow => extensions::Choice::TurnOff,
    }
}

fn ask_choice(question: &str) -> Choice {
    print!("{question} [y]es, [a]lways, [N]o, ne[v]er: ");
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
