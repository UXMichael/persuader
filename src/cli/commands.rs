use anyhow::{Context, Result};
use regex::Regex;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::llm::usage::{cost_text, tokens_text};
use crate::acp::files::project_files;
use crate::cli::io::InputOutput;
use crate::cli::shell::{add_output_to_chat, run_shell_command};
use crate::coders::Coder;
use crate::context::memory::{self, Scope};
use crate::llm::ChatMessage;
use crate::llm::models::ModelSettings;
use crate::prompts::ADDED_FILES;
use std::fs;
use std::path::{Path, PathBuf};

/// A slash command as `/help`, the completion and ACP clients show it.
pub struct CommandInfo {
    pub name: &'static str,
    /// What to write after the name; empty for commands without arguments.
    pub arguments: &'static str,
    pub description: &'static str,
    /// Needs a terminal: runs programs, asks there, or ends the session.
    pub terminal_only: bool,
}

const fn command(
    name: &'static str,
    arguments: &'static str,
    description: &'static str,
) -> CommandInfo {
    CommandInfo {
        name,
        arguments,
        description,
        terminal_only: false,
    }
}

const fn terminal(
    name: &'static str,
    arguments: &'static str,
    description: &'static str,
) -> CommandInfo {
    CommandInfo {
        terminal_only: true,
        ..command(name, arguments, description)
    }
}

pub const COMMANDS: &[CommandInfo] = &[
    command("add", "<files/globs>", "Add files to the chat"),
    command("read-only", "<files/globs>", "Add files the model may not edit"),
    command("drop", "<files>", "Remove files from the chat"),
    command("ls", "", "List the files in the chat"),
    command("clear", "", "Clear the chat history, keep the files"),
    command("reset", "", "Clear the chat history and remove all files"),
    command("tokens", "", "Show the estimated context size and usage"),
    command("undo", "", "Take back the last edit: files and commit"),
    command("diff", "", "Show the uncommitted changes"),
    command("commit", "[message]", "Commit all changed files"),
    terminal("run", "<command>", "Run a shell command"),
    terminal("test", "[command]", "Run the tests"),
    terminal("git", "<args>", "Run a git command"),
    command("ask", "", "Answer questions without editing files"),
    command("code", "", "Edit files"),
    command("architect", "", "Plan changes, then let the editor model implement them"),
    command("chat-mode", "[mode]", "Show or set the chat mode"),
    command("model", "[name]", "Show or switch the main model"),
    command("profile", "[name|none]", "List the agent profiles or choose one"),
    command("map", "", "Show the repository map"),
    command("map-refresh", "", "Rebuild and show the repository map"),
    command("mcp", "[reset]", "List the MCP servers, or forget choices about .mcp.json"),
    command("skills", "", "List the skills; /<skill> [arguments] uses one"),
    command("extensions", "[command]", "List, install, update, allow, switch off or remove extensions"),
    command("lsp", "", "Show the language servers"),
    command(
        "board",
        "[next|watch]",
        "Show the Kanban board or let the team work on it",
    ),
    command("memory", "[query]", "List or search the memory notes"),
    command("remember", "[--user] <text>", "Save a memory note"),
    command("forget", "<name>", "Delete a memory note"),
    command("docs", "[command]", "List, add, remove or search documents, or sync them with a server"),
    terminal("servers", "[login|logout]", "List your persuader-servers, sign in to one or forget it"),
    terminal("brave", "[on|off]", "Run tool calls without confirmation"),
    command("help", "", "List the commands"),
    terminal("exit", "", "End persuader"),
];

/// Where the commands write to: the terminal, or the chat of an ACP client.
pub trait CommandOutput {
    fn tool_output(&self, text: &str);
    fn tool_warning(&self, text: &str);
    /// Keeps a message that was added to the chat in the chat log.
    fn log_chat(&self, _role: &str, _content: &str) -> Result<()> {
        Ok(())
    }
}

impl CommandOutput for InputOutput {
    fn tool_output(&self, text: &str) {
        InputOutput::tool_output(self, text);
    }
    fn tool_warning(&self, text: &str) {
        InputOutput::tool_warning(self, text);
    }
    fn log_chat(&self, role: &str, content: &str) -> Result<()> {
        InputOutput::log_chat(self, role, content)
    }
}

pub fn help(with_terminal_commands: bool) -> String {
    COMMANDS
        .iter()
        .filter(|command| with_terminal_commands || !command.terminal_only)
        .map(|command| {
            let usage = format!("/{} {}", command.name, command.arguments);
            format!("{usage:<28} {}", command.description)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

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

/// Whether `name` is one of persuader's own commands.
pub fn is_command(name: &str) -> bool {
    name == "quit" || COMMANDS.iter().any(|command| command.name == name)
}

/// The message for the model when `input` calls a skill (`/name arguments`).
/// persuader's own commands win over skills of the same name.
pub fn skill_message(input: &str, coder: &Coder) -> Option<String> {
    let command = parse_command(input).filter(|command| !is_command(&command.name))?;
    let store = coder.skills.as_ref()?;
    let skill = store.find(&command.name).filter(|skill| skill.for_user)?;
    Some(store.render(&skill, &command.arguments))
}

pub fn expand_paths(root: &Path, patterns: &str) -> Vec<PathBuf> {
    match_paths(root, patterns).0
}

/// The files that `patterns` name, and the patterns that name none.
fn match_paths<'a>(root: &Path, patterns: &'a str) -> (Vec<PathBuf>, Vec<&'a str>) {
    let files = walk_files(root);
    let mut expanded = Vec::new();
    let mut unmatched = Vec::new();
    for pattern in patterns.split_whitespace() {
        let found = expanded.len();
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
        if expanded.len() == found {
            unmatched.push(pattern);
        }
    }
    expanded.sort();
    expanded.dedup();
    (expanded, unmatched)
}

/// Says why `pattern` added nothing, with the files it may have meant.
fn no_match_message(root: &Path, pattern: &str, files: &[String]) -> String {
    if pattern.contains(['*', '?']) {
        return format!("No files match {pattern}.");
    }
    if crate::utils::resolve_path(root, pattern).is_dir() {
        let folder = pattern.trim_end_matches(['/', '\\']);
        return format!("{pattern} is a folder; add its files with {folder}/**.");
    }
    let similar = similar_files(pattern, files);
    if similar.is_empty() {
        format!("{pattern} does not exist.")
    } else {
        format!("{pattern} does not exist. Similar files: {}.", similar.join(", "))
    }
}

/// Files called like `path`: the same name in another folder first, then the
/// same name up to the first dot (`SideNav.stories.tsx` for `SideNav.tsx`).
fn similar_files<'a>(path: &str, files: &'a [String]) -> Vec<&'a str> {
    const MAX_SIMILAR: usize = 5;
    let file_name = |path: &str| {
        path.rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_lowercase()
    };
    let stem = |name: &str| name.split('.').next().unwrap_or_default().to_string();
    let wanted = file_name(path);
    let wanted_stem = stem(&wanted);
    if wanted_stem.is_empty() {
        return Vec::new();
    }
    let mut similar: Vec<(bool, &str)> = files
        .iter()
        .filter_map(|file| {
            let name = file_name(file);
            (stem(&name) == wanted_stem).then_some((name != wanted, file.as_str()))
        })
        .collect();
    similar.sort();
    similar.truncate(MAX_SIMILAR);
    similar.into_iter().map(|(_, file)| file).collect()
}

/// Handles a slash command in the terminal; returns `true` when the session
/// should end.
pub fn handle_command(
    name: &str,
    arguments: &str,
    coder: &mut Coder,
    io: &mut InputOutput,
    brave: &AtomicBool,
) -> Result<bool> {
    match name {
        "exit" | "quit" => return Ok(true),
        "help" => io.tool_output(&help(true)),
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
        "servers" => crate::servers::command(arguments, io)?,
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
        _ => if !run_command(name, arguments, coder, io)? {
            io.tool_warning(&format!("Unknown command /{name}. Use /help for available commands."));
        },
    }
    Ok(false)
}

/// Handles the commands that need no terminal; returns `false` for others.
pub fn run_command(
    name: &str,
    arguments: &str,
    coder: &mut Coder,
    io: &dyn CommandOutput,
) -> Result<bool> {
    match name {
        "add" | "read-only" => {
            if arguments.is_empty() { io.tool_warning(&format!("Usage: /{name} <files/globs>")); }
            let (paths, unmatched) = match_paths(&coder.root, arguments);
            if !unmatched.is_empty() {
                let files = project_files(&coder.root, coder.repo.as_ref());
                for pattern in unmatched {
                    io.tool_warning(&no_match_message(&coder.root, pattern, &files));
                }
            }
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
                io.tool_output(&format!("Added {}.", added_files.join(", ")));
                let content = ADDED_FILES.text().replace("{fnames}", &added_files.join("\n"));
                coder.messages.push(ChatMessage::new("user", &content));
                io.log_chat("user", &content)?;
            }
        }
        "drop" => for path in arguments.split_whitespace() {
            let files = coder.files.len();
            coder.drop_file(path);
            if coder.files.len() < files { io.tool_output(&format!("Removed {path}.")); }
            else { io.tool_warning(&format!("{path} is not in the chat.")); }
        },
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
        "docs" => docs_command(arguments, coder, io),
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
        "clear" => { coder.reset(); io.tool_output("Cleared the chat history."); }
        "reset" => {
            coder.reset();
            coder.files.clear();
            coder.read_only_files.clear();
            io.tool_output("Cleared the chat history and removed all files.");
        }
        "tokens" => io.tool_output(&format!(
            "Estimated context: {} of {}{} tokens (files and repository map {}, chat history {}, tool definitions {}); last request usage: {} prompt + {} completion tokens; session: {}{}",
            crate::utils::estimate_tokens(&coder.context_text())
                + coder.history_tokens()
                + coder.tool_tokens(),
            if coder.context_fill().size_guessed { "assumed " } else { "" },
            coder.model.context_window,
            crate::utils::estimate_tokens(&coder.context_text()),
            coder.history_tokens(),
            coder.tool_tokens(),
            coder.last_prompt_tokens,
            coder.last_completion_tokens,
            tokens_text(&coder.usage.session()),
            cost_text(&coder.usage.session()).map(|cost| format!(", {cost}")).unwrap_or_default(),
        )),
        "undo" => if coder.last_change().is_some() {
            let change = coder.undo(None)?;
            let commit: String = change.commits.iter().map(|(id, _)| format!(" (commit {})", &id[..7])).collect();
            io.tool_output(&format!("Undid the last change{commit}: {}", change.files.join(", ")));
        } else if let Some(repo) = &coder.repo {
            // A commit of an earlier session: only the commit is taken back.
            repo.undo_last_persuader_commit()?;
            io.tool_output("Undid the last persuader commit. Its changes are still in the files.");
        } else {
            io.tool_warning("There is no change to undo.");
        },
        "diff" => if coder.repos().next().is_some() {
            let mut diffs = String::new();
            for repo in coder.repos() {
                let diff = repo.diff()?;
                // The paths of the others are relative to their own root.
                if !diff.trim().is_empty() && coder.repo.as_ref().is_none_or(|main| main.root != repo.root) {
                    diffs.push_str(&format!("In {}:\n", repo.root.display()));
                }
                diffs.push_str(&diff);
            }
            io.tool_output(if diffs.trim().is_empty() { "There are no uncommitted changes." } else { &diffs });
        } else {
            io.tool_warning("Git is unavailable.");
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
        "ask" | "code" | "architect" => { coder.chat_mode = name.to_string(); io.tool_output(&format!("Chat mode: {name}")); }
        "chat-mode" => {
            if ["ask", "code", "architect"].contains(&arguments) { coder.chat_mode = arguments.to_string(); }
            io.tool_output(&format!("Chat mode: {}", coder.chat_mode));
        }
        "model" => {
            if arguments.is_empty() { io.tool_output(&format!("Model: {}", coder.model.name)); }
            else { coder.model = ModelSettings::from_name(arguments, Some(&coder.model.edit_format)); io.tool_output(&format!("Model: {}", coder.model.name)); }
        }
        "profile" => profile_command(arguments, coder, io)?,
        "map" | "map-refresh" => {
            let paths = coder.repo.as_ref().and_then(|repo| repo.tracked_files().ok()).unwrap_or_default();
            io.tool_output(&crate::repo::map::RepoMap::build(&coder.root, &paths)?.render(coder.map_tokens));
        }
        "mcp" if arguments.trim() == "reset" => {
            let dirs = crate::claude_dirs(&coder.options_dir).unwrap_or_default();
            let state_dir = crate::context::embeddings::state_dir().context("there is no state directory")?;
            let count = crate::mcp::project::forget_choices(&dirs, &state_dir)?;
            io.tool_output(&format!("Forgot {count} choice(s) about the servers of .mcp.json. The next session asks again."));
        }
        "mcp" if !arguments.trim().is_empty() => io.tool_warning("Usage: /mcp [reset]"),
        "skills" => {
            let skills = coder.skills.as_ref().map(|store| store.skills()).unwrap_or_default();
            if skills.is_empty() {
                io.tool_output("No skills. In a project with a .persuader.conf.json persuader reads .claude/skills/ and ~/.claude/skills/; extensions can bring some, too.");
            }
            for skill in skills {
                let usage = format!("/{} {}", skill.name, skill.argument_hint);
                let note = match (skill.for_user && !is_command(&skill.name), skill.for_model) {
                    (true, true) => "",
                    (true, false) => ", only on request",
                    (false, true) => ", only for the model",
                    (false, false) => ", off",
                };
                io.tool_output(&format!("{} ({}{note}): {}", usage.trim_end(), skill.scope.name(), skill.description));
            }
        }
        "board" => board_command(arguments, coder, io)?,
        "extensions" => crate::extensions::command(arguments, coder, io)?,
        "mcp" => match &coder.tools.mcp {
            Some(mcp) => io.tool_output(&mcp.describe()),
            None => io.tool_output("No MCP servers connected."),
        },
        "lsp" => match &coder.lsp {
            Some(lsp) => io.tool_output(&lsp.describe()),
            None => io.tool_output("Language servers are disabled or none is installed (see `lsp` in the config)."),
        },
        _ => return Ok(false),
    }
    Ok(true)
}

/// `/board`: shows the board the team works on, or the boards of the project. The
/// work itself is started before commands are handled, see [`crate::boards::Request`].
fn board_command(arguments: &str, coder: &Coder, io: &dyn CommandOutput) -> Result<()> {
    if arguments == "watch" {
        io.tool_warning("/board watch works only in the terminal; /board next works on one item.");
    } else if !arguments.is_empty() {
        io.tool_warning("Usage: /board [next|watch]");
    } else if let Some(link) = &coder.board {
        io.tool_output(&crate::boards::overview(&link.board()?));
    } else {
        let (boards, problems) = persuader_boards::Boards::of(&coder.root)?.list()?;
        for problem in problems {
            io.tool_warning(&problem);
        }
        if boards.is_empty() {
            io.tool_output(
                "This project has no boards. Create one on the page Boards of the desktop app.",
            );
        }
        for board in boards {
            let team = board.team.as_deref().unwrap_or("none");
            io.tool_output(&format!(
                "{} (team: {team}): persuader --board {}",
                board.name, board.id
            ));
        }
    }
    Ok(())
}

/// `/profile`: lists the agent profiles or changes to one.
fn profile_command(arguments: &str, coder: &mut Coder, io: &dyn CommandOutput) -> Result<()> {
    use crate::profiles::{NONE, choose};
    let name = arguments.trim();
    if !name.is_empty() {
        choose(coder, name)?;
        io.tool_output(&format!(
            "Agent profile: {name} (model: {}, chat mode: {})",
            coder.model.name, coder.chat_mode
        ));
        return Ok(());
    }
    if coder.profiles.all.is_empty() {
        io.tool_output("There are no agent profiles. Add them to `profiles` in the config.");
        return Ok(());
    }
    let current = coder.profiles.name();
    let mut lines: Vec<String> = coder
        .profiles
        .all
        .iter()
        .map(|(name, profile)| {
            let marker = if current == Some(name) { "*" } else { " " };
            format!("{marker} {name}: {}", profile.summary())
        })
        .collect();
    let marker = if current.is_none() { "*" } else { " " };
    lines.push(format!("{marker} {NONE}: Only the settings of the config"));
    io.tool_output(&lines.join("\n"));
    Ok(())
}

/// `/docs`: lists, adds, removes and searches the documents of the semantic
/// search (project: `.persuader/docs/`, global: `docs/` next to the user config).
/// `--agent <name>` means the documents of one agent of the team, `<team>.<name>` for a
/// team of `teams`, `--area <name>` those in one knowledge area.
fn docs_command(arguments: &str, coder: &Coder, io: &dyn CommandOutput) {
    use crate::context::areas::{self, Areas};
    use crate::context::rag::{Filter, Source, supported_formats};
    let Some(rag) = &coder.rag else {
        io.tool_warning("The semantic search is disabled (--rag false).");
        return;
    };
    let (action, rest) = arguments
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((arguments.trim(), ""));
    let (mut global, mut agent, mut area, mut rest) = (false, None, None, rest.trim());
    while let Some((option, after)) = rest
        .split_once(char::is_whitespace)
        .or((!rest.is_empty()).then_some((rest, "")))
    {
        match option {
            "--global" | "--user" => (global, rest) = (true, after.trim()),
            "--agent" => {
                let (name, after) = after
                    .trim()
                    .split_once(char::is_whitespace)
                    .unwrap_or((after.trim(), ""));
                if let Err(error) = crate::team::check_agent_id(name, "--agent") {
                    io.tool_warning(&format!("{error:#}"));
                    return;
                }
                (agent, rest) = (Some(name), after.trim());
            }
            "--area" => {
                let after = after.trim();
                // A folder may have spaces in its name.
                let (name, after) = after
                    .strip_prefix('"')
                    .and_then(|quoted| quoted.split_once('"'))
                    .or_else(|| after.split_once(char::is_whitespace))
                    .unwrap_or((after, ""));
                if let Err(error) = areas::check_area(name, "--area") {
                    io.tool_warning(&format!("{error:#}"));
                    return;
                }
                (area, rest) = (Some(name), after.trim());
            }
            _ => break,
        }
    }
    if crate::topics::ACTIONS.contains(&action) {
        if agent.is_some() {
            io.tool_warning("Only the documents that all agents share can come from a server.");
            return;
        }
        let options = crate::topics::Options { global, area, rest };
        if let Err(error) = crate::topics::command(action, &options, rag.shared_index(), io) {
            io.tool_warning(&crate::utils::visible(&format!("{error:#}")));
        }
        return;
    }
    // The chat's agent may lead a team and have documents of its own.
    let rag = &match agent {
        Some(name) => std::sync::Arc::new(rag.for_agent(name, Areas::none())),
        None => rag.shared_index().clone(),
    };
    let covered = area.map_or(Areas::All, |area| Areas::Only(vec![area.to_string()]));
    let source = if global {
        Source::UserDoc
    } else {
        Source::ProjectDoc
    };
    match action {
        "" | "list" | "ls" => {
            for source in [Source::ProjectDoc, Source::UserDoc] {
                if let Some(dir) = rag.docs_dir(source) {
                    io.tool_output(&format!(
                        "{}s in {}:",
                        capitalize(source.name()),
                        dir.display()
                    ));
                }
                let documents: Vec<_> = rag
                    .documents()
                    .into_iter()
                    .filter(|document| document.source == source && covered.cover(&document.name))
                    .collect();
                if documents.is_empty() {
                    io.tool_output("  (none)");
                }
                for document in documents {
                    io.tool_output(&format!(
                        "  {} ({} KB)",
                        document.name,
                        document.bytes.div_ceil(1024)
                    ));
                }
            }
            if area.is_none() {
                let documents = rag.documents();
                let names = documents.iter().map(|document| document.name.as_str());
                let areas: Vec<String> = areas::overview(names)
                    .into_iter()
                    .map(|(name, count)| format!("{name} ({count})"))
                    .collect();
                if !areas.is_empty() {
                    io.tool_output(&format!("Knowledge areas: {}", areas.join(", ")));
                }
            }
            io.tool_output(&format!(
                "Add documents with /docs add [--global] [--agent <name>] [--area <name>] <file or folder> ({}).",
                supported_formats()
            ));
            io.tool_output("/docs topics shows the knowledge of your persuader-servers.");
        }
        "add" => {
            if rest.is_empty() {
                io.tool_warning("Usage: /docs add [--global] [--agent <name>] [--area <name>] <file or folder> ...");
                return;
            }
            // A path with spaces works when it is the only argument.
            let whole = crate::utils::resolve_path(&coder.root, rest.trim_matches('"'));
            let paths: Vec<PathBuf> = if whole.exists() {
                vec![whole]
            } else {
                rest.split_whitespace()
                    .map(|path| crate::utils::resolve_path(&coder.root, path.trim_matches('"')))
                    .collect()
            };
            for path in paths {
                match rag.add_documents(source, area, &path) {
                    Ok(copied) => io.tool_output(&format!(
                        "Added {} {}(s) from {}; they are indexed with the next message.",
                        copied.len(),
                        source.name(),
                        path.display()
                    )),
                    Err(error) => io.tool_warning(&format!("{error:#}")),
                }
            }
        }
        "remove" | "rm" => {
            if rest.is_empty() {
                io.tool_warning("Usage: /docs remove [--global] [--agent <name>] [--area <name>] <name> (see /docs)");
                return;
            }
            // Its name begins with the area.
            let name = match area {
                Some(area) => rag
                    .documents()
                    .into_iter()
                    .map(|document| document.name)
                    .find(|name| {
                        covered.cover(name)
                            && areas::area_of(name)
                                .is_some_and(|folder| name[folder.len() + 1..] == *rest)
                    })
                    .unwrap_or_else(|| format!("{area}/{rest}")),
                None => rest.to_string(),
            };
            match rag.remove_document(&name, global.then_some(source)) {
                Ok(path) => io.tool_output(&format!("Deleted {}.", path.display())),
                Err(error) => io.tool_warning(&format!("{error:#}")),
            }
        }
        "search" => {
            if rest.is_empty() {
                io.tool_warning("Usage: /docs search [--area <name>] <query>");
                return;
            }
            rag.set_files(coder.repo_files());
            let result = match area {
                Some(_) => rag.search_in(rest, Filter::Docs, 10, &covered),
                None => rag.search(rest, Filter::All, 10),
            };
            io.tool_output(&match (result.semantic, rag.embedder_id()) {
                (true, Some(model)) => format!("Ranked by {model} ({} chunks):", result.chunks),
                _ => format!("Ranked by keywords ({} chunks):", result.chunks),
            });
            io.tool_output(&crate::tools::builtin::rag::format_search(rest, &result));
        }
        other => io.tool_warning(&format!(
            "Unknown /docs action `{other}`; use /docs, /docs add, /docs remove, /docs search or /docs topics."
        )),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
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

    /// Collects the output like an ACP client.
    #[derive(Default)]
    struct Lines(std::cell::RefCell<Vec<String>>);

    impl CommandOutput for Lines {
        fn tool_output(&self, text: &str) {
            self.0.borrow_mut().push(text.to_string());
        }
        fn tool_warning(&self, text: &str) {
            self.tool_output(text);
        }
    }

    #[test]
    fn docs_of_an_agent_are_apart_from_the_shared_ones() {
        use crate::context::rag::RagIndex;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("a file.md"), "Text").unwrap();
        let mut coder = Coder::new(
            root.to_path_buf(),
            ModelSettings::from_name("sonnet", Some("diff")),
            Box::new(crate::llm::MockBackend::new(Vec::<String>::new())),
            None,
        );
        let dir = |name: &str| Some(root.join(name));
        let shared = RagIndex::new(root.to_path_buf(), dir("p/docs"), dir("u/docs"), None);
        coder.rag = Some(std::sync::Arc::new(shared));
        let mut run = |arguments: &str| {
            let lines = Lines::default();
            assert!(run_command("docs", arguments, &mut coder, &lines).unwrap());
            lines.0.into_inner().join("\n")
        };
        assert!(run("add --agent dba --global a file.md").starts_with("Added 1"));
        assert!(root.join("u/team/dba/docs/a file.md").exists());
        assert!(!run("").contains("a file.md"));
        assert!(run("list --agent dba").contains("a file.md"));
        assert!(run("add --agent ../x a file.md").contains("agent names may only contain"));
        assert!(run("remove --global --agent dba a file.md").starts_with("Deleted"));

        assert!(run("add --area \"My area\" a file.md").starts_with("Added 1"));
        assert!(run("add --area sap a file.md").starts_with("Added 1"));
        assert!(root.join("p/docs/My area/a file.md").exists());
        let list = run("");
        assert!(
            list.contains("Knowledge areas: My area (1), sap (1)"),
            "{list}"
        );
        let list = run("list --area SAP");
        assert!(
            list.contains("sap/a file.md") && !list.contains("My area"),
            "{list}"
        );
        let found = run("search --area sap text");
        assert!(
            found.contains("sap/a file.md") && !found.contains("My area"),
            "{found}"
        );
        assert!(run("add --area ../x a file.md").contains("is no knowledge area"));
        assert!(run("remove --area SAP a file.md").starts_with("Deleted"));
        assert!(root.join("p/docs/My area/a file.md").exists());
    }

    #[test]
    fn skills_are_commands_unless_persuader_has_one_of_that_name() {
        let temp = tempfile::tempdir().unwrap();
        for (name, front) in [("Review", ""), ("add", ""), ("inner", "user-invocable: false")] {
            let dir = temp.path().join(".claude/skills").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("SKILL.md"), format!("---\n{front}\n---\nLook at $0.")).unwrap();
        }
        let mut coder = Coder::new(
            temp.path().to_path_buf(),
            ModelSettings::from_name("sonnet", Some("diff")),
            Box::new(crate::llm::MockBackend::new(Vec::<String>::new())),
            None,
        );
        assert_eq!(skill_message("/review PR", &coder), None);
        coder.skills = Some(crate::context::skills::SkillStore::new(
            None,
            vec![temp.path().to_path_buf()],
        ));
        let message = skill_message("/review PR", &coder).unwrap();
        assert!(message.ends_with("Look at PR."), "{message}");
        for other in ["/add x", "/inner", "/missing", "review"] {
            assert_eq!(skill_message(other, &coder), None, "{other}");
        }
        let system = &coder.format_messages()[0].content;
        assert!(system.contains("- Review: Look at $0."), "{system}");
        let lines = Lines::default();
        assert!(run_command("skills", "", &mut coder, &lines).unwrap());
        let lines = lines.0.into_inner();
        assert!(lines[0].starts_with("/Review (project)"), "{lines:?}");
        assert!(lines[1].starts_with("/add (project, only for the model)"));
    }

    #[test]
    fn add_names_what_it_did_not_find() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("ui")).unwrap();
        fs::create_dir_all(root.join("old")).unwrap();
        for file in ["ui/SideNav.stories.tsx", "old/SideNav.tsx", "ui/Panel.tsx"] {
            fs::write(root.join(file), "").unwrap();
        }
        let mut coder = Coder::new(
            root.to_path_buf(),
            ModelSettings::from_name("sonnet", Some("diff")),
            Box::new(crate::llm::MockBackend::new(Vec::<String>::new())),
            None,
        );
        let mut add = |arguments: &str| {
            let lines = Lines::default();
            assert!(run_command("add", arguments, &mut coder, &lines).unwrap());
            lines.0.into_inner()
        };
        assert_eq!(
            add("ui/SideNav.tsx ui/Panel.tsx"),
            [
                "ui/SideNav.tsx does not exist. Similar files: old/SideNav.tsx, \
                 ui/SideNav.stories.tsx.",
                "Added ui/Panel.tsx.",
            ]
        );
        assert_eq!(add("ui/Other.tsx"), ["ui/Other.tsx does not exist."]);
        assert_eq!(add("ui/"), ["ui/ is a folder; add its files with ui/**."]);
        assert_eq!(add("*.py"), ["No files match *.py."]);
        assert_eq!(add(""), ["Usage: /add <files/globs>"]);
    }

    #[test]
    fn listed_commands_exist_and_are_documented() {
        let temp = tempfile::tempdir().unwrap();
        let readme = include_str!("../../README.md");
        for command in COMMANDS {
            let mut coder = Coder::new(
                temp.path().to_path_buf(),
                ModelSettings::from_name("sonnet", Some("diff")),
                Box::new(crate::llm::MockBackend::new(Vec::<String>::new())),
                None,
            );
            let handled = run_command(command.name, "", &mut coder, &Lines::default());
            // `/help` and the terminal's commands are handled by the caller.
            let elsewhere = command.terminal_only || command.name == "help";
            if let Ok(handled) = handled {
                assert_eq!(handled, !elsewhere, "/{}", command.name);
            }
            assert!(
                readme.contains(&format!("`/{}", command.name)),
                "/{} is missing in README.md",
                command.name
            );
        }
        assert!(help(true).contains("/run <command>") && !help(false).contains("/run"));
    }
}
