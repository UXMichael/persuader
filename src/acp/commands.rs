//! Slash commands in ACP: the ones of the terminal that need no terminal.
//!
//! Their output becomes part of the reply, which clients render as Markdown.
//! So text with several lines is fenced and a single line escaped.

use serde_json::{Value, json};
use std::cell::RefCell;

use super::SessionUpdates;
use crate::cli::commands::{COMMANDS, CommandOutput, help, is_command, parse_command, run_command};
use crate::coders::{Coder, CoderObserver};
use crate::utils::fence_for;

/// The `available_commands_update` for a new session: commands and skills.
pub fn available(coder: &Coder) -> Value {
    let mut commands: Vec<Value> = COMMANDS
        .iter()
        .filter(|command| !command.terminal_only)
        .map(|command| {
            let mut value = json!({"name": command.name, "description": command.description});
            if !command.arguments.is_empty() {
                value["input"] = json!({"hint": command.arguments});
            }
            value
        })
        .collect();
    let skills = coder.skills.as_ref().map(|store| store.skills());
    for skill in skills.unwrap_or_default() {
        if !skill.for_user || is_command(&skill.name) {
            continue;
        }
        let mut value = json!({"name": skill.name, "description": skill.description});
        if !skill.argument_hint.is_empty() {
            value["input"] = json!({"hint": skill.argument_hint});
        }
        commands.push(value);
    }
    json!({"sessionUpdate": "available_commands_update", "availableCommands": commands})
}

/// Collects the output of a command as Markdown.
#[derive(Default)]
struct Reply {
    parts: RefCell<Vec<String>>,
    language: &'static str,
}

impl CommandOutput for Reply {
    fn tool_output(&self, text: &str) {
        let text = text.trim_end();
        if text.is_empty() {
            return;
        }
        self.parts.borrow_mut().push(if text.contains('\n') {
            let fence = fence_for(text);
            format!("{fence}{}\n{text}\n{fence}", self.language)
        } else {
            escape(text)
        });
    }

    fn tool_warning(&self, text: &str) {
        self.tool_output(text);
    }
}

/// Text that Markdown shows as it is.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for char in text.trim_start().chars() {
        if char.is_ascii_punctuation() && !".,:;/()'\"%?=".contains(char) {
            escaped.push('\\');
        }
        escaped.push(char);
    }
    escaped
}

/// Runs `text` if it is a command. Other text that starts with a slash, such
/// as a path, is a message for the model.
pub fn run(text: &str, coder: &mut Coder, updates: &SessionUpdates) -> bool {
    let Some(command) = parse_command(text) else {
        return false;
    };
    let Some(info) = COMMANDS.iter().find(|info| info.name == command.name) else {
        return false;
    };
    let reply = Reply {
        language: if info.name == "diff" { "diff" } else { "" },
        ..Reply::default()
    };
    let mode = coder.chat_mode.clone();
    if info.terminal_only {
        reply.tool_warning(&format!("/{} works only in the terminal.", info.name));
    } else if info.name == "help" {
        reply.tool_output(&help(false));
    } else if let Err(error) = run_command(info.name, &command.arguments, coder, &reply) {
        reply.tool_warning(&format!("{error:#}"));
    }
    if coder.chat_mode != mode {
        updates.update(json!({
            "sessionUpdate": "current_mode_update",
            "currentModeId": coder.chat_mode,
        }));
    }
    let parts = reply.parts.into_inner();
    updates.text(&if parts.is_empty() {
        "Done.".to_string()
    } else {
        parts.join("\n\n")
    });
    true
}
