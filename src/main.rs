mod args;
mod coders;
mod commands;
mod config;
mod context;
mod history;
mod io;
#[cfg(test)]
mod live_tests;
mod llm;
mod mcp;
mod mcp_sse;
mod model_info;
mod models;
mod prompts;
mod repo;
mod repomap;
mod utils;

use anyhow::{Context, Result, anyhow};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use args::Args;
use coders::{Coder, ToolApprover};
use io::InputOutput;
use llm::{ChatMessage, ContextWindowExceeded, LiterBackend};
use models::ModelSettings;
use prompts::{ADDED_FILES, RUN_OUTPUT};
use repo::GitRepo;

/// MCP timeout when `--timeout` is not given.
const MCP_TIMEOUT_SECS: u64 = 120;

struct ConsoleToolApprover {
    yes_always: bool,
    /// Brave mode, shared with the `/brave` command so it can be toggled at runtime.
    brave: Arc<AtomicBool>,
    pretty: bool,
}

impl ToolApprover for ConsoleToolApprover {
    fn approve(&self, server_tool: &str, args: &str) -> bool {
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

async fn connect_mcp(
    enabled: bool,
    tableau: bool,
    config: &serde_json::Value,
    timeout: Duration,
    coder: &mut Coder,
    io: &InputOutput,
) {
    if !enabled {
        return;
    }
    let servers = match mcp::parse_mcp_config(config) {
        Ok(servers) => servers,
        Err(error) => {
            io.tool_warning(&format!("Ignoring mcp_servers: {error:#}"));
            Default::default()
        }
    };
    let (mut manager, warnings) = mcp::McpManager::connect_all(servers, timeout).await;
    for warning in warnings {
        io.tool_warning(&warning);
    }
    // The hosted Tableau MCP server is available by default; an entry named
    // `tableau` in `[mcp_servers]` replaces it.
    if tableau && !manager.has_server(mcp::TABLEAU_SERVER_NAME) {
        let notify = |message: &str| io.tool_output(message);
        if let Err(error) = mcp::connect_tableau(&mut manager, &notify).await {
            io.tool_warning(&format!(
                "MCP server `{}` unavailable: {error:#}",
                mcp::TABLEAU_SERVER_NAME
            ));
        }
    }
    if !manager.is_empty() {
        coder.mcp = Some(Box::new(manager));
    }
}

async fn shutdown_mcp(coder: &mut Coder) {
    if let Some(mut mcp) = coder.mcp.take() {
        mcp.shutdown().await;
    }
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let args = Args::parse_with_config()?;
    if args.init_config {
        let path = config::ensure_default_config()?;
        println!("Default config: {}", path.display());
        return Ok(());
    }
    let root = std::env::current_dir().context("could not determine current directory")?;
    let repo = if args.no_git {
        None
    } else {
        GitRepo::discover(&root)
    };
    let (metadata, metadata_warnings) = model_info::load(
        &root,
        repo.as_ref().map(|repo| repo.root.as_path()),
        args.model_metadata_file.as_deref().map(Path::new),
        args.verbose,
    )
    .await;
    model_info::init(metadata);
    let selected_model = args.selected_model().to_string();
    let mut settings = ModelSettings::from_name_with_options(
        &selected_model,
        args.weak_model.as_deref(),
        args.edit_format.as_deref(),
        args.editor_model.as_deref(),
        args.editor_edit_format.as_deref(),
        args.lazy,
        args.overeager,
    );
    let (api_key, api_base) = args.credentials_for(&settings.name);
    let api_key_configured = api_key.is_some();
    let llm_config = args.llm_config_for(&settings.name);
    let provider_context = model_info::query_provider_context_window(
        &settings.name,
        api_base.as_deref(),
        api_key.as_deref(),
    )
    .await;
    if let Some(size) = provider_context {
        settings.context_window = size;
    }
    let mut io = InputOutput::new(
        root.clone(),
        args.yes_always,
        args.pretty,
        args.input_history_file.map(PathBuf::from),
        args.chat_history_file.map(PathBuf::from),
    )?;
    for warning in &metadata_warnings {
        io.tool_warning(warning);
    }
    if args.verbose {
        match provider_context {
            Some(size) => io.tool_output(&format!(
                "Context window reported by the model provider: {size} tokens"
            )),
            None => io.tool_output(&format!(
                "Context window from model metadata: {} tokens",
                settings.context_window
            )),
        }
    }
    let mut coder = Coder::new(
        root.clone(),
        settings,
        Box::new(LiterBackend::new(llm_config)),
        repo,
    );
    coder.stream = args.stream;
    coder.dry_run = args.dry_run;
    coder.auto_commits = args.auto_commits;
    coder.dirty_commits = args.dirty_commits;
    coder.map_tokens = args.map_tokens;
    coder.max_reflections = args.max_reflections;
    coder.max_chat_history_tokens = args.max_chat_history_tokens;
    coder.suggest_shell_commands = args.suggest_shell_commands;
    coder.chat_language = args.chat_language;
    coder.show_diffs = args.show_diffs;
    coder.commit_prompt = args
        .commit_prompt
        .unwrap_or_else(|| prompts::COMMIT_MESSAGE.to_string());
    coder.attribute_commit_message_author = args.attribute_commit_message_author;
    coder.git_commit_verify = args.git_commit_verify;
    coder.auto_test = args.auto_test;
    coder.test_cmd = args.test_cmd;
    coder.chat_mode = args.chat_mode.clone();
    coder.max_tool_calls = args.max_tool_calls;
    coder.compaction_threshold = args.context_compaction_threshold;
    coder.tool_offload_tokens = args.tool_offload_tokens;
    let brave = Arc::new(AtomicBool::new(args.brave));
    coder.tool_approver = Box::new(ConsoleToolApprover {
        yes_always: args.yes_always,
        brave: Arc::clone(&brave),
        pretty: args.pretty,
    });
    connect_mcp(
        args.mcp,
        args.tableau,
        &args.mcp_servers,
        Duration::from_secs(args.timeout.unwrap_or(MCP_TIMEOUT_SECS)),
        &mut coder,
        &io,
    )
    .await;
    for file in &args.files {
        coder.add_file(file, false);
    }
    for file in &args.read {
        coder.add_file(file, true);
    }

    if let Some(message) = args.message {
        let result = run_message(&message, &mut coder, &mut io, api_key_configured).await;
        shutdown_mcp(&mut coder).await;
        io.save_history();
        return result;
    }

    io.tool_output(&format!(
        "persuader | model: {} | edit format: {}",
        coder.model.name, coder.model.edit_format
    ));
    if let Some(repo) = &coder.repo {
        io.tool_output(&format!("Git repository: {}", repo.root.display()));
    } else {
        io.tool_warning("Git repository unavailable or disabled; continuing without git.");
    }
    if let Some(mcp) = &coder.mcp {
        io.tool_output(&format!("MCP tools available: {}", mcp.tool_specs().len()));
    }
    if brave.load(Ordering::Relaxed) {
        io.tool_warning("Brave mode is on: tool calls run without confirmation.");
    }
    io.tool_output("Enter a message, or use /help for commands. Ctrl-C or /exit to quit.");

    loop {
        let Some(line) = io.user_input("persuader> ")? else {
            break;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(command) = commands::parse_command(line) {
            match handle_command(&command.name, &command.arguments, &mut coder, &mut io, &brave) {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => {
                    shutdown_mcp(&mut coder).await;
                    return Err(error);
                }
            }
            continue;
        }
        io.log_chat("user", line)?;
        if let Err(error) = coder.summarize_history().await {
            io.tool_warning(&format!(
                "Could not summarize the chat history: {}",
                describe_send_error(error, &coder, api_key_configured)
            ));
        }
        let response_mode = coder.chat_mode.clone();
        let result = coder.send(line).await;
        show_notices(&mut coder, &io);
        match result {
            Ok(response) => {
                io.log_chat("assistant", &response)?;
                display_response(&response, coder.stream, &io);
                if let Err(error) =
                    follow_up_after_response(&response, &response_mode, &mut coder, &mut io).await
                {
                    io.tool_error(&error.to_string());
                }
            }
            Err(error) => io.tool_error(&describe_send_error(error, &coder, api_key_configured)),
        }
    }
    shutdown_mcp(&mut coder).await;
    io.save_history();
    Ok(())
}

async fn run_message(
    message: &str,
    coder: &mut Coder,
    io: &mut InputOutput,
    api_key_configured: bool,
) -> Result<()> {
    io.log_chat("user", message)?;
    coder.summarize_history().await?;
    let response_mode = coder.chat_mode.clone();
    let result = coder.send(message).await;
    show_notices(coder, io);
    match result {
        Ok(response) => {
            io.log_chat("assistant", &response)?;
            display_response(&response, coder.stream, io);
            follow_up_after_response(&response, &response_mode, coder, io).await
        }
        Err(error) => Err(anyhow!(
            "{}",
            describe_send_error(error, coder, api_key_configured)
        )),
    }
}

fn show_notices(coder: &mut Coder, io: &InputOutput) {
    for notice in coder.notices.drain(..) {
        io.tool_warning(&notice);
    }
}

fn describe_send_error(error: anyhow::Error, coder: &Coder, api_key_configured: bool) -> String {
    match error.downcast_ref::<ContextWindowExceeded>() {
        Some(exceeded) => context_window_message(exceeded, coder),
        None => format!(
            "{:#}",
            with_api_key_hint(error, &coder.model.name, api_key_configured)
        ),
    }
}

fn context_window_message(exceeded: &ContextWindowExceeded, coder: &Coder) -> String {
    let mut lines = vec![format!(
        "The chat session is larger than the context window of {}!",
        coder.model.name
    )];
    if let Some(prompt) = exceeded.prompt_tokens {
        lines.push(format!("Request size: {prompt} tokens"));
    }
    lines.push(format!(
        "Context window: {} tokens",
        exceeded.context_size.unwrap_or(coder.model.context_window)
    ));
    let files_tokens = crate::utils::estimate_tokens(&coder.context_text());
    let history_tokens = coder.history_tokens();
    let tool_tokens = coder.mcp_tool_tokens();
    lines.push(format!(
        "Estimated files and repository map: {files_tokens} tokens"
    ));
    lines.push(format!("Estimated chat history: {history_tokens} tokens"));
    if coder.mcp.is_some() {
        lines.push(format!("Estimated MCP tool definitions: {tool_tokens} tokens"));
    }
    let known = files_tokens + history_tokens + tool_tokens;
    if let Some(prompt) = exceeded.prompt_tokens.filter(|prompt| *prompt > known * 2) {
        lines.push(format!(
            "About {} tokens of the request are not explained by the chat; they most likely come from MCP tool output or the system prompt.",
            prompt.saturating_sub(known)
        ));
    }
    lines.push("Even after compacting the chat history and truncating MCP tool output the request does not fit.".to_string());
    lines.push("The last message was not added to the chat history. To reduce the context:".to_string());
    lines.push("- Use /drop to remove unneeded files from the chat".to_string());
    if coder.mcp.is_some() {
        lines.push("- Ask for smaller MCP tool results or disable MCP servers with large tools".to_string());
    }
    lines.push("- Use /clear to clear the chat history".to_string());
    lines.push("- Lower --map-tokens or break your code into smaller files".to_string());
    lines.push("- For local servers, increase the context size (e.g. llama.cpp --ctx-size)".to_string());
    lines.push(format!(
        "The context window can be configured in {} or via --model-metadata-file.",
        model_info::METADATA_FILE
    ));
    lines.join("\n")
}

fn with_api_key_hint(error: anyhow::Error, model: &str, api_key_configured: bool) -> anyhow::Error {
    let keys_available = [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "DEEPSEEK_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
    ]
    .iter()
    .any(|key| std::env::var_os(key).is_some());
    if !api_key_configured
        && !keys_available
        && !model.contains("ollama")
        && !model.contains("local")
    {
        anyhow!(
            "{error:#}. No API key was found; pass --api-key or set the provider API-key environment variable"
        )
    } else {
        error
    }
}

fn handle_command(
    name: &str,
    arguments: &str,
    coder: &mut Coder,
    io: &mut InputOutput,
    brave: &AtomicBool,
) -> Result<bool> {
    match name {
        "exit" | "quit" => return Ok(true),
        "help" => io.tool_output("/add /drop /ls /read-only /clear /reset /tokens /undo /diff /commit /run /test /git /ask /code /architect /chat-mode /model /map /map-refresh /mcp /brave /help /exit"),
        "add" | "read-only" => {
            let paths = commands::expand_paths(&coder.root, arguments);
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
                let content = ADDED_FILES.replace("{fnames}", &added_files.join("\n"));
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
        "clear" => coder.reset(),
        "reset" => { coder.reset(); coder.files.clear(); coder.read_only_files.clear(); }
        "tokens" => io.tool_output(&format!(
            "Estimated context: {} of {} tokens; last request usage: {} prompt + {} completion tokens",
            crate::utils::estimate_tokens(&coder.context_text()),
            coder.model.context_window,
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
            else { coder.model = ModelSettings::from_name(arguments, None, Some(&coder.model.edit_format)); io.tool_output(&format!("Model: {}", coder.model.name)); }
        }
        "map" | "map-refresh" => {
            let paths = coder.repo.as_ref().and_then(|repo| repo.tracked_files().ok()).unwrap_or_default();
            io.tool_output(&crate::repomap::RepoMap::build(&coder.root, &paths)?.render(coder.map_tokens));
        }
        "mcp" => match &coder.mcp {
            Some(mcp) => io.tool_output(&mcp.describe()),
            None => io.tool_output("No MCP servers connected."),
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

fn display_response(response: &str, stream: bool, io: &InputOutput) {
    if stream {
        println!();
    } else {
        io.tool_output(response);
    }
}

async fn follow_up_after_response(
    response: &str,
    response_mode: &str,
    coder: &mut Coder,
    io: &mut InputOutput,
) -> Result<()> {
    let mut should_test = response_mode == "code";
    if response_mode == "architect"
        && io.confirm_ask_explicit("Implement this plan with the editor model?")?
    {
        should_test = true;
        let editor_response = coder.implement_architect_plan(response).await?;
        io.log_chat("assistant", &editor_response)?;
        display_response(&editor_response, coder.stream, io);
    }

    if coder.show_diffs && !coder.last_diff.is_empty() {
        io.tool_output(&coder.last_diff);
    }

    if coder.auto_test && should_test && !coder.dry_run {
        let command = coder
            .test_cmd
            .clone()
            .unwrap_or_else(|| "cargo test".to_string());
        let output = run_shell_command("shell", &command, &coder.root, io)?;
        add_output_to_chat(coder, io, &command, &output)?;
    }

    if !coder.pending_shell_commands.is_empty() {
        let commands = std::mem::take(&mut coder.pending_shell_commands);
        io.tool_output(&format!(
            "{} suggested shell command(s) shown dimmed: press Right to accept (then edit or Enter to run), Enter on an empty line skips, Ctrl-C skips the rest.",
            commands.len()
        ));
        let mut outputs = Vec::new();
        for command in commands {
            let Some(line) = io.suggest_input(&format!("{}> ", command.shell), &command.command)? else {
                break;
            };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let output = run_shell_command(&command.shell, line, &coder.root, io)?;
            outputs.push((line.to_string(), output));
        }
        if !outputs.is_empty() {
            let transcript = outputs
                .iter()
                .map(|(command, output)| format!("$ {command}\n{output}"))
                .collect::<Vec<_>>()
                .join("\n\n");
            if io.confirm_ask("Add command output to the chat?")? {
                let content = RUN_OUTPUT
                    .replace("{command}", "Suggested shell commands")
                    .replace("{output}", &transcript);
                coder.messages.push(ChatMessage::new("user", &content));
                io.log_chat("user", &content)?;
            }
        }
    }
    Ok(())
}

fn add_output_to_chat(
    coder: &mut Coder,
    io: &InputOutput,
    command: &str,
    output: &str,
) -> Result<()> {
    if io.confirm_ask("Add command output to the chat?")? {
        let content = RUN_OUTPUT
            .replace("{command}", command)
            .replace("{output}", output);
        coder.messages.push(ChatMessage::new("user", &content));
        io.log_chat("user", &content)?;
    }
    Ok(())
}

fn run_shell_command(shell: &str, command: &str, root: &Path, io: &InputOutput) -> Result<String> {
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
