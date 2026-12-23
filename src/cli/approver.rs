//! Console confirmation for tool calls and the commands of `run_command`.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;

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
