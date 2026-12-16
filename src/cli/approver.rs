//! Console confirmation for MCP tool calls.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;

use crate::tools::ToolApprover;

pub struct ConsoleToolApprover {
    pub yes_always: bool,
    /// Brave mode, shared with the `/brave` command so it can be toggled at runtime.
    pub brave: Arc<AtomicBool>,
    pub pretty: bool,
}

#[async_trait]
impl ToolApprover for ConsoleToolApprover {
    async fn approve(&self, server_tool: &str, args: &str) -> bool {
        let text = format!("Tool call: {server_tool} {args}");
        if self.pretty {
            println!("\x1b[33m{text}\x1b[0m");
        } else {
            println!("{text}");
        }
        if self.yes_always || self.brave.load(Ordering::Relaxed) {
            return true;
        }
        print!("Allow this tool call? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut response = String::new();
        if std::io::stdin().read_line(&mut response).is_err() {
            return false;
        }
        matches!(response.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }
}
