use anyhow::Result;
use regex::Regex;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::cli::io::InputOutput;
use crate::cli::shell::{add_output_to_chat, run_shell_command};
use crate::coders::Coder;
use crate::context::memory::{self, Scope};
use crate::llm::ChatMessage;
use crate::llm::models::ModelSettings;
use crate::prompts::ADDED_FILES;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommand {
    pub name: String,
    pub arguments: String,
}

pub fn parse_command(input: &str) -> Option<ParsedCommand> {
    let input = input.trim().strip_prefix('/')?;
    let (name, arguments) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
    if name.is_empty() {
        return None;
    }
    Some(ParsedCommand {
        name: name.to_ascii_lowercase(),
        arguments: arguments.trim().to_string(),
    })
}

pub fn expand_paths(root: &Path, patterns: &str) -> Vec<PathBuf> {
    let files = walk_files(root);
    let mut expanded = Vec::new();
    for pattern in patterns.split_whitespace() {
        if pattern.contains('*') || pattern.contains('?') {
            let regex = glob_regex(pattern);
            expanded.extend(
                files
                    .iter()
                    .filter(|file| {
                        let relative = file
                            .strip_prefix(root)
                            .unwrap_or(file)
                            .to_string_lossy()
                            .replace('\\', "/");
                        regex.is_match(&relative)
                    })
                    .cloned(),
            );
        } else {
            let path = PathBuf::from(pattern);
            let candidate = if path.is_absolute() {
                path
            } else {
                root.join(path)
            };
            if candidate.is_file() {
                expanded.push(candidate);
            }
        }
    }
    expanded.sort();
    expanded.dedup();
    expanded
}

/// Handles a slash command; returns `true` when the session should end.
pub fn handle_command(
    name: &str,
    arguments: &str,
    coder: &mut Coder,
    io: &mut InputOutput,
    brave: &AtomicBool,
) -> Result<bool> {
    match name {
        "exit" | "quit" => return Ok(true),
        "help" => io.tool_output("/add /drop /ls /read-only /clear /reset /tokens /undo /diff /commit /run /test /git /ask /code /architect /chat-mode /model /map /map-refresh /mcp /lsp /memory /remember /forget /brave /help /exit"),
        "add" | "read-only" => {
            let paths = expand_paths(&coder.root, arguments);
            if paths.is_empty() { io.tool_warning("No matching files were found."); }
            let mut added_files = Vec::new();
            for path in paths {
                let ignored = coder.repo.as_ref()
                    .and_then(|repo| repo.is_ignored(&path).ok())
                    .unwrap_or(false);
                if ignored { io.tool_warning(&format!("{} is git-ignored; adding it explicitly anyway.", path.display())); }
                let read_only = name == "read-only";
                let needs_notice = !coder.files.contains(&path)
                    || (read_only && !coder.read_only_files.contains(&path))
                    || (!read_only && coder.read_only_files.contains(&path));
                if needs_notice {
                    added_files.push(
                        path.strip_prefix(&coder.root)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
                coder.add_file(path, read_only);
            }
            if !added_files.is_empty() {
                let content = ADDED_FILES.text().replace("{fnames}", &added_files.join("\n"));
                coder.messages.push(ChatMessage::new("user", &content));
                io.log_chat("user", &content)?;
            }
        }
        "drop" => for path in arguments.split_whitespace() { coder.drop_file(path); },
        "ls" => {
            if coder.files.is_empty() { io.tool_output("No files are in the chat."); }
            for file in &coder.files {
                let relative = file.strip_prefix(&coder.root).unwrap_or(file);
                let marker = if coder.read_only_files.contains(file) { " (read-only)" } else { "" };
                io.tool_output(&format!("{}{marker}", relative.display()));
            }
        }
        "memory" => match &coder.memory {
            None => io.tool_warning("Memory is disabled (--memory false)."),
            Some(store) if !arguments.trim().is_empty() => {
                let result = store.search(arguments.trim(), 10);
                io.tool_output(&match (result.semantic, store.embedder_id()) {
                    (true, Some(model)) => format!("Ranked by {model}:"),
                    _ => "Ranked by keywords:".to_string(),
                });
                io.tool_output(&crate::tools::builtin::memory::format_search(arguments.trim(), &result));
            }
            Some(store) => {
                let notes = store.notes();
                if notes.is_empty() { io.tool_output("No memory notes yet; save one with /remember <text>."); }
                for note in notes {
                    io.tool_output(&format!("{} ({}): {}  [{}]", note.name, note.scope.name(), note.description, note.path.display()));
                }
            }
        },
        "remember" => match &coder.memory {
            None => io.tool_warning("Memory is disabled (--memory false)."),
            Some(store) => {
                let (scope, text) = match arguments.trim().strip_prefix("--user") {
                    Some(rest) => (Scope::User, rest.trim()),
                    None => (Scope::Project, arguments.trim()),
                };
                if text.is_empty() {
                    io.tool_warning("Usage: /remember [--user] <text>");
                } else {
                    let name = memory::name_from_text(text);
                    let description = text.lines().next().unwrap_or(text);
                    match store.write(scope, &name, description, text) {
                        Ok(path) => io.tool_output(&format!("Saved the {} note `{name}` to {}.", scope.name(), path.display())),
                        Err(error) => io.tool_warning(&format!("Could not save the note: {error:#}")),
                    }
                }
            }
        },
        "forget" => match &coder.memory {
            None => io.tool_warning("Memory is disabled (--memory false)."),
            Some(_) if arguments.trim().is_empty() => io.tool_warning("Usage: /forget <name> (see /memory)"),
            Some(store) => match store.remove(arguments.trim(), None) {
                Ok(path) => io.tool_output(&format!("Deleted {}.", path.display())),
                Err(error) => io.tool_warning(&format!("{error:#}")),
            },
        },
        "clear" => coder.reset(),
        "reset" => { coder.reset(); coder.files.clear(); coder.read_only_files.clear(); }
        "tokens" => io.tool_output(&format!(
            "Estimated context: {} of {} tokens (files and repository map {}, chat history {}, tool definitions {}); last request usage: {} prompt + {} completion tokens",
            crate::utils::estimate_tokens(&coder.context_text())
                + coder.history_tokens()
                + coder.tool_tokens(),
            coder.model.context_window,
            crate::utils::estimate_tokens(&coder.context_text()),
            coder.history_tokens(),
            coder.tool_tokens(),
            coder.last_prompt_tokens,
            coder.last_completion_tokens
        )),
        "undo" => match &coder.repo {
            Some(repo) => { repo.undo_last_persuader_commit()?; io.tool_output("Undid the last persuader commit."); }
            None => io.tool_warning("Git is unavailable."),
        },
        "diff" => match &coder.repo {
            Some(repo) => io.tool_output(&repo.diff()?),
            None => io.tool_warning("Git is unavailable."),
        },
        "commit" => match &coder.repo {
            Some(repo) => {
                let files = repo.dirty_files()?;
                let message = if arguments.is_empty() { "Manual commit" } else { arguments };
                if repo.commit_with_verify(&files, message, coder.git_commit_verify)?.is_some() { io.tool_output("Committed changes."); }
                else { io.tool_warning("There are no changed files to commit."); }
            }
            None => io.tool_warning("Git is unavailable."),
        },
        "run" | "test" => {
            let command = if name == "test" && arguments.is_empty() {
                coder.test_cmd.clone().unwrap_or_else(|| "cargo test".to_string())
            } else {
                arguments.to_string()
            };
            if command.trim().is_empty() {
                io.tool_warning("A command is required.");
            } else if io.confirm_ask(&format!("Run `{command}`?"))? {
                let output = run_shell_command("shell", &command, &coder.root, io)?;
                add_output_to_chat(coder, io, &command, &output)?;
            }
        }
        "git" => {
            let Some(repo) = &coder.repo else { io.tool_warning("Git is unavailable."); return Ok(false); };
            let args: Vec<&str> = arguments.split_whitespace().collect();
            let output = match Command::new("git").arg("-C").arg(&repo.root).args(args).output() {
                Ok(output) => output,
                Err(_) => { io.tool_warning("/git requires a git executable in PATH; use /diff, /commit and /undo for built-in git support."); return Ok(false); }
            };
            io.tool_output(&String::from_utf8_lossy(&output.stdout));
            if !output.status.success() { io.tool_error(&String::from_utf8_lossy(&output.stderr)); }
        }
        "ask" | "code" | "architect" => { coder.chat_mode = name.to_string(); io.tool_output(&format!("Chat mode: {name}")); }
        "chat-mode" => {
            if ["ask", "code", "architect"].contains(&arguments) { coder.chat_mode = arguments.to_string(); }
            io.tool_output(&format!("Chat mode: {}", coder.chat_mode));
        }
        "model" => {
            if arguments.is_empty() { io.tool_output(&format!("Model: {}", coder.model.name)); }
            else { coder.model = ModelSettings::from_name(arguments, Some(&coder.model.edit_format)); io.tool_output(&format!("Model: {}", coder.model.name)); }
        }
        "map" | "map-refresh" => {
            let paths = coder.repo.as_ref().and_then(|repo| repo.tracked_files().ok()).unwrap_or_default();
            io.tool_output(&crate::repo::map::RepoMap::build(&coder.root, &paths)?.render(coder.map_tokens));
        }
        "mcp" => match &coder.tools.mcp {
            Some(mcp) => io.tool_output(&mcp.describe()),
            None => io.tool_output("No MCP servers connected."),
        },
        "lsp" => match &coder.lsp {
            Some(lsp) => io.tool_output(&lsp.describe()),
            None => io.tool_output("Language servers are disabled or none is installed (see `lsp` in the config)."),
        },
        "brave" => {
            let enabled = match arguments.trim().to_ascii_lowercase().as_str() {
                "" => !brave.load(Ordering::Relaxed),
                "on" | "true" | "yes" | "1" => true,
                "off" | "false" | "no" | "0" => false,
                _ => { io.tool_warning("Usage: /brave [on|off]"); return Ok(false); }
            };
            brave.store(enabled, Ordering::Relaxed);
            if enabled { io.tool_warning("Brave mode on: tool calls run without confirmation."); }
            else { io.tool_output("Brave mode off: tool calls require confirmation."); }
        }
        other => io.tool_warning(&format!("Unknown command /{other}. Use /help for available commands.")),
    }
    Ok(false)
}

fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .is_some_and(|name| name == ".git" || name == "target")
            {
                continue;
            }
            if path.is_dir() {
                pending.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

fn glob_regex(pattern: &str) -> Regex {
    let pattern = pattern.replace('\\', "/");
    let mut result = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    chars.next();
                    result.push_str("(?:.*/)?");
                } else {
                    result.push_str(".*");
                }
            }
            '*' => result.push_str("[^/]*"),
            '?' => result.push_str("[^/]"),
            other => result.push_str(&regex::escape(&other.to_string())),
        }
    }
    result.push('$');
    Regex::new(&result).expect("glob is converted to a valid regex")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_commands_and_expands_globs_in_a_temp_repo() {
        let command = parse_command("/add src/*.rs").unwrap();
        assert_eq!(command.name, "add");
        assert_eq!(command.arguments, "src/*.rs");
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("src")).unwrap();
        fs::write(temp.path().join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(temp.path().join("src/lib.py"), "pass").unwrap();
        assert_eq!(expand_paths(temp.path(), "src/*.rs").len(), 1);
    }
}
