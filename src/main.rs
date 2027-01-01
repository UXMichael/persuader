mod acp;
mod boards;
mod cli;
mod coders;
mod context;
mod extensions;
mod folders;
#[cfg(test)]
mod live_tests;
mod llm;
mod lsp;
mod mcp;
mod profiles;
mod prompts;
mod repo;
mod servers;
mod team;
mod topics;
mod tools;
mod utils;
mod workspace;

use anyhow::{Context, Result, anyhow};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cli::approver::{ConsoleToolApprover, ask_project_server};
use cli::args::Args;
use cli::commands::{self, handle_command};
use cli::config;
use cli::errors::describe_send_error;
use cli::io::InputOutput;
use cli::shell::{add_output_to_chat, run_shell_command};
use coders::Coder;
use context::memory::{MemoryStore, PROJECT_INSTRUCTION_FILES};
use context::skills::{SkillStore, project_dirs};
use llm::model_info::ServedWindow;
use llm::models::{ModelSettings, WindowSource};
use llm::{ChatMessage, ProviderBackend, claude_cli, connection, model_info};
use mcp::project::ProjectMcp;
use prompts::RUN_OUTPUT;
use repo::GitRepo;

/// MCP timeout when `--timeout` is not given.
const MCP_TIMEOUT_SECS: u64 = 120;

fn mcp_timeout(args: &Args) -> Duration {
    Duration::from_secs(args.timeout.unwrap_or(MCP_TIMEOUT_SECS))
}

/// Connects the configured MCP servers and the enabled integrated ones
/// (SAP ADT) to `coder`. `servers` is the `[mcp_servers]` table.
/// `warn` receives connection problems, `notify` progress such as an OAuth
/// sign-in.
async fn connect_mcp(
    args: &Args,
    servers: &serde_json::Value,
    coder: &mut Coder,
    warn: &dyn Fn(&str),
    notify: &dyn Fn(&str),
) {
    if !args.mcp {
        return;
    }
    let timeout = mcp_timeout(args);
    let servers = match mcp::parse_mcp_config(servers) {
        Ok(servers) => servers,
        Err(error) => {
            warn(&format!("Ignoring mcp_servers: {error:#}"));
            Default::default()
        }
    };
    let mut manager = mcp::McpManager::new(timeout);
    for (name, error) in manager.connect(servers, notify).await {
        warn(&mcp::unavailable(&name, &error));
    }
    // The integrated server is off by default; an entry with the same name
    // in `[mcp_servers]` replaces it.
    if !manager.has_server(mcp::SAP_ADT_SERVER_NAME) {
        let result = match mcp::sap_adt::SapAdtConfig::from_args(args) {
            Ok(Some(config)) => mcp::connect_sap_adt(&mut manager, config).await,
            Ok(None) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            warn(&format!(
                "MCP server `{}` unavailable: {error:#}",
                mcp::SAP_ADT_SERVER_NAME
            ));
        }
    }
    if !manager.is_empty() {
        coder.tools.mcp = Some(Box::new(manager));
    }
}

/// The servers of Claude's `.mcp.json` for a session in `cwd`; none outside
/// of a persuader project. `configured` are the servers from elsewhere.
fn project_mcp(
    args: &Args,
    cwd: &Path,
    configured: &serde_json::Value,
    warn: &dyn Fn(&str),
) -> ProjectMcp {
    if !args.mcp || !args.claude_mcp {
        return ProjectMcp::default();
    }
    let options = args.options_dir(cwd);
    let Some(dirs) = claude_dirs(&options) else {
        return ProjectMcp::default();
    };
    let configured = configured.as_object().cloned().unwrap_or_default();
    let state_dir = context::embeddings::state_dir();
    let (servers, warnings) = ProjectMcp::find(&dirs, &configured, state_dir.as_deref());
    for warning in warnings {
        warn(&warning);
    }
    // They work on the files of the session, wherever they are defined.
    match GitRepo::discover(cwd).filter(|_| options != cwd) {
        Some(repo) => servers.run_in(&args.options_dir(&repo.root), &repo.root),
        None => servers,
    }
}

/// The directories whose Claude files apply in `cwd`, see [`project_dirs`].
/// Also without git (`--no-git`) up to the root of the repository, like the
/// project config.
fn claude_dirs(cwd: &Path) -> Option<Vec<PathBuf>> {
    let git_root = GitRepo::discover(cwd).map(|repo| repo.root);
    project_dirs(cwd, git_root.as_deref())
}

/// Offers Claude's skills in a persuader project.
fn setup_skills(args: &Args, coder: &mut Coder) {
    if args.claude_skills {
        coder.skills = claude_dirs(&coder.options_dir).map(SkillStore::for_project);
    }
}

/// Gives `coder` what the allowed extensions of `all` contain. After
/// [`setup_skills`], whose skills win.
async fn setup_extensions(
    args: &Args,
    coder: &mut Coder,
    all: persuader_extensions::Extensions,
    notify: &dyn Fn(&str),
) -> Vec<String> {
    coder
        .extensions
        .profiles
        .clone_from(&args.extension_profiles);
    sync_extensions(args, coder, all, notify).await.warnings
}

async fn sync_extensions(
    args: &Args,
    coder: &mut Coder,
    all: persuader_extensions::Extensions,
    notify: &dyn Fn(&str),
) -> extensions::Change {
    let connecting = extensions::Connecting {
        timeout: args.mcp.then(|| mcp_timeout(args)),
        notify,
    };
    extensions::sync(coder, all, connecting).await
}

/// Takes over what has changed about the extensions since the last message in the
/// terminal. With `ask` the user decides about new ones first.
async fn follow_extensions(
    coder: &mut Coder,
    io: &InputOutput,
    args: &Args,
    llm: &persuader_models::config::LlmConfig,
    ask: bool,
) {
    if !args.extensions {
        return;
    }
    let ask = ask && std::io::stdin().is_terminal();
    let mut now = extensions::load(&coder.options_dir);
    if !extensions::has_news(coder, &mut now, ask) {
        return;
    }
    for extension in now.undecided().iter().filter(|_| ask) {
        if let Err(error) = now.decide(extension, cli::approver::ask_extension(extension)) {
            io.tool_warning(&format!("{error:#}"));
        }
    }
    let notify = |message: &str| io.tool_output(message);
    let change = sync_extensions(args, coder, now, &notify).await;
    for warning in &change.warnings {
        io.tool_warning(warning);
    }
    if change.subagents {
        let defaults = team::Defaults {
            args,
            llm,
            probe_context_window: true,
            backend: &crate::team::provider_backend,
            notify: &notify,
        };
        team::renew_subagents(coder, &defaults);
    }
}

/// Sets up the language servers for `coder` (they start on first use).
fn setup_lsp(args: &Args, coder: &mut Coder, warn: &dyn Fn(&str)) {
    if !args.lsp {
        return;
    }
    let builtin = lsp::config::builtin_servers();
    let specs = match lsp::config::apply_config(builtin, &args.lsp_servers) {
        Ok(specs) => specs,
        Err(error) => {
            warn(&format!("Ignoring lsp_servers: {error:#}"));
            lsp::config::builtin_servers()
        }
    };
    let root = coder
        .repo
        .as_ref()
        .map(|repo| repo.root.clone())
        .unwrap_or_else(|| coder.root.clone());
    let timeout = Duration::from_secs(args.lsp_timeout.max(1));
    let manager =
        lsp::LspManager::new(&root, specs, timeout).with_folders(coder.folders.paths());
    if manager.has_servers() {
        coder.lsp = Some(Arc::new(manager));
    }
}

/// Opens the folders of `--add-dir` and `more` besides the project folder. Before the
/// language servers, instruction files and the team are set up, which need them.
fn open_folders(args: &Args, coder: &mut Coder, more: &[PathBuf]) {
    let paths: Vec<PathBuf> = args.add_dir.iter().chain(more).cloned().collect();
    let (folders, problems) = folders::Folders::open(&coder.root, &paths, !args.no_git);
    coder.folders = folders;
    coder.notices.extend(problems);
}

/// Applies the settings shared by the terminal REPL and ACP sessions.
fn configure_coder(coder: &mut Coder, args: &Args) {
    coder.options_dir = args.options_dir(&coder.root);
    coder.stream = args.stream;
    coder.dry_run = args.dry_run;
    coder.auto_commits = args.auto_commits;
    coder.dirty_commits = args.dirty_commits;
    coder.map_tokens = args.map_tokens;
    coder.max_reflections = args.max_reflections;
    coder.max_chat_history_tokens = args.max_chat_history_tokens;
    coder.suggest_shell_commands = args.suggest_shell_commands;
    coder.chat_language = args.chat_language.clone();
    coder.show_diffs = args.show_diffs;
    coder.commit_prompt = args
        .commit_prompt
        .clone()
        .unwrap_or_else(|| prompts::COMMIT_MESSAGE.text().to_string());
    coder.attribute_commit_message_author = args.attribute_commit_message_author;
    coder.git_commit_verify = args.git_commit_verify;
    coder.auto_test = args.auto_test;
    coder.test_cmd = args.test_cmd.clone();
    coder.chat_mode = args.chat_mode.clone();
    coder.agent_tools = args.agent_tools;
    coder.tools.approvals = Arc::clone(&args.approvals);
    coder.max_tool_calls = args.max_tool_calls;
    coder.max_continuations = args.max_continuations;
    coder.parallel_agents = args.parallel_agents;
    coder.compaction_threshold = args.context_compaction_threshold;
    coder.tool_offload_tokens = args.tool_offload_tokens;
}

/// Gives `coder` the agent profiles and applies the one to start with. Not for
/// team members, whose model and instructions come from the team.
fn setup_profiles(coder: &mut Coder, args: &Args) -> Result<()> {
    let base = profiles::Base {
        model: args.base_model.as_deref().unwrap_or(&args.model),
        mode: args.base_mode.as_deref().unwrap_or(&args.chat_mode),
        rules: &args.approvals,
    };
    profiles::setup(coder, &args.profiles, &base)
}

/// Gives the lead of `team` the board of `--board` in the project `folder`. Call it
/// before the team is set up, which shares it.
fn setup_board(
    args: &Args,
    coder: &mut Coder,
    folder: &Path,
    team: Option<&team::TeamConfig>,
) -> Result<()> {
    if let (Some(board), Some(team)) = (&args.board, team) {
        let boards = persuader_boards::Boards::of(folder)?;
        coder.board = Some(boards::BoardLink::open(boards, board, team)?);
    }
    Ok(())
}

/// Where the usage of all requests is written down (see [`llm::usage`]).
fn usage_dir() -> Option<PathBuf> {
    Some(context::embeddings::state_dir()?.join("usage"))
}

/// Shows what the answer and the session used, like aider.
fn show_usage(coder: &Coder, io: &InputOutput) {
    use llm::usage::{cost_text, tokens_text};
    let (answer, session) = (coder.usage.answer(), coder.usage.session());
    if answer.requests == 0 {
        return;
    }
    let mut text = format!("Tokens: {}.", tokens_text(&answer));
    if let (Some(answer), Some(session)) = (cost_text(&answer), cost_text(&session)) {
        text.push_str(&format!(" Cost: {answer} message, {session} session."));
    }
    io.tool_output(&text);
}

/// Sets up the memory and the semantic search (sharing one embedding model)
/// and adds the project instruction files, as configured.
fn setup_memory(args: &Args, coder: &mut Coder) {
    let root = coder
        .repo
        .as_ref()
        .map(|repo| repo.root.clone())
        .unwrap_or_else(|| coder.root.clone());
    let options = args.options_dir(&root);
    let embedder = if args.memory || args.rag {
        match embedder(&args.memory_embedding_model) {
            Ok(embedder) => embedder,
            Err(error) => {
                coder.notices.push(format!(
                    "The memory and semantic search rank by keywords: {error:#}"
                ));
                None
            }
        }
    } else {
        None
    };
    if args.memory {
        let mut store = MemoryStore::for_project(&options);
        if let Some(embedder) = &embedder {
            store = store.with_embedder(embedder.clone());
        }
        coder.memory = Some(store);
    }
    if args.rag {
        let mut index = context::rag::RagIndex::for_project(&root, &options);
        if let Some(embedder) = &embedder {
            index = index.with_embedder(embedder.clone());
        }
        topics::pull_in_background(&index);
        coder.rag = Some(std::sync::Arc::new(index));
        profiles::apply_knowledge(coder);
        coder.rag_context_tokens = args.rag_context_tokens;
    }
    if args.project_instructions {
        let folders = std::iter::once(&root).chain(coder.folders.paths());
        let files: Vec<PathBuf> = folders
            .flat_map(|folder| PROJECT_INSTRUCTION_FILES.map(|name| folder.join(name)))
            .filter(|path| path.is_file())
            .collect();
        for file in files {
            coder.add_file(file, true);
        }
    }
}

/// The embedding model of the memory and semantic search; `None` for keyword
/// search.
fn embedder(name: &str) -> Result<Option<std::sync::Arc<dyn context::embeddings::Embedder>>> {
    let name = name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    #[cfg(feature = "embeddings")]
    {
        let dir = context::embeddings::models_dir()
            .context("cannot determine the directory for embedding models")?;
        let embedder = context::embeddings::FastEmbedder::new(name, dir)?;
        Ok(Some(std::sync::Arc::new(embedder)))
    }
    #[cfg(not(feature = "embeddings"))]
    {
        anyhow::bail!("persuader was built without the `embeddings` feature")
    }
}

async fn shutdown_mcp(coder: &mut Coder) {
    coder.tools.shutdown().await;
    if let Some(lsp) = coder.lsp.take() {
        lsp.shutdown().await;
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
    if args.init_prompts {
        let dir = match &args.prompts_dir {
            Some(dir) => PathBuf::from(dir),
            None => prompts::user_prompt_dir()?,
        };
        let written = prompts::write_defaults(&dir)?;
        println!(
            "Prompts: {} ({written} of {} files written, existing files kept)",
            dir.display(),
            prompts::ALL.len()
        );
        return Ok(());
    }
    let root = std::env::current_dir().context("could not determine current directory")?;
    let team = match &args.board {
        Some(board) => Some(boards::team_of(&args, &root, board)?),
        None if args.team => Some(team::TeamConfig::parse(&args.team_config)?),
        None => None,
    };
    let repo = if args.no_git {
        None
    } else {
        GitRepo::discover(&root)
    };
    let options = args.options_dir(&root);
    let options_root = repo
        .as_ref()
        .map(|repo| repo.root.clone())
        .or_else(|| GitRepo::discover(&root).map(|repo| repo.root))
        .map(|root| args.options_dir(&root));
    let prompt_overrides = {
        let user_dir = prompts::user_prompt_dir().ok();
        // Those of extensions come first, so that the user's own ones win.
        let mut dirs: Vec<PathBuf> = args
            .installed_extensions
            .active()
            .filter(|extension| !extension.prompts.is_empty())
            .map(|extension| extension.dir.join("prompts"))
            .collect();
        dirs.extend(prompts::prompt_dirs(
            user_dir.as_deref(),
            &options,
            options_root.as_deref(),
            args.prompts_dir
                .as_deref()
                .map(|dir| options.join(dir))
                .as_deref(),
        ));
        prompts::read_overrides(&dirs)
    };
    prompts::init(&prompt_overrides);
    let (metadata, metadata_warnings) = model_info::load(
        &options,
        options_root.as_deref().filter(|_| repo.is_some()),
        args.model_metadata_file
            .as_deref()
            .map(|file| options.join(file))
            .as_deref(),
        args.verbose,
    )
    .await;
    model_info::init(metadata);
    let mut settings = ModelSettings::from_name_with_options(
        &args.model,
        args.chat_edit_format(),
        args.editor_model.as_deref(),
        args.editor_format(),
        args.lazy,
        args.overeager,
    );
    let llm_config = args.llm_config();
    // A model of a profile in the model library has its own server and key.
    let routed = llm::route(&settings.name, &llm_config);
    let api_key_configured = routed
        .as_ref()
        .is_ok_and(|(_, config)| config.api_key.is_some());
    // Only the interactive terminal greets with the logo: one-shot output is
    // often piped, and in ACP mode stdout belongs to the protocol.
    if !args.acp && args.message.is_none() && args.pretty {
        cli::banner::show();
    }
    // ACP editors start the agent in the background; the check would only add
    // startup time there, and stdout belongs to the protocol.
    let uses_claude_cli = claude_cli::is_claude_cli(&settings.name);
    let connection = if args.acp {
        None
    } else if uses_claude_cli {
        cli::io::output(
            "32",
            &format!("Using {} through the Claude Code CLI...", settings.name),
            args.pretty,
        );
        Some(
            claude_cli::check()
                .await
                .map(|()| connection::Connected::default()),
        )
    } else {
        cli::io::output(
            "32",
            &format!(
                "Connecting to LLM {} at {}...",
                settings.name,
                match &routed {
                    Ok((model, config)) => connection::target(model, config.base_url.as_deref()),
                    Err(_) => connection::target(&settings.name, None),
                }
            ),
            args.pretty,
        );
        Some(match &routed {
            Ok((model, config)) => connection::check_connection(config, model).await,
            Err(error) => Err(format!("{error:#}")),
        })
    };
    let provider_context = match &connection {
        Some(Err(_)) => ServedWindow::Unreachable(None),
        _ => llm::served_context_window(&settings.name, &llm_config).await,
    };
    settings.adopt_window(provider_context, false);
    if args.acp {
        // stdout carries the protocol; everything else goes to stderr, which
        // editors show in their agent logs.
        for warning in metadata_warnings.iter().chain(&prompt_overrides.warnings) {
            eprintln!("Warning: {warning}");
        }
        return acp::serve_stdio(acp::AgentSetup {
            args,
            settings,
            llm_config,
            api_key_configured,
            team,
        })
        .await;
    }
    let mut io = InputOutput::new(
        root.clone(),
        args.yes_always,
        args.pretty,
        args.input_history_file.clone().map(PathBuf::from),
        args.chat_history_file.clone().map(PathBuf::from),
    )?;
    match connection {
        Some(Ok(connected)) => {
            io.tool_output("Connected.");
            if let Some(warning) = connected.warning {
                io.tool_warning(&warning);
            }
        }
        // A one-shot message cannot succeed; the REPL stays usable so the
        // server can be started or the model switched without a restart.
        Some(Err(error)) if args.message.is_some() => return Err(anyhow!("{error}")),
        Some(Err(error)) => io.tool_error(&error),
        None => {}
    }
    for warning in metadata_warnings.iter().chain(&prompt_overrides.warnings) {
        io.tool_warning(warning);
    }
    if args.verbose {
        let mut custom = prompt_overrides
            .texts
            .values()
            .map(|(_, path)| path.display().to_string())
            .collect::<Vec<_>>();
        custom.sort();
        for path in custom {
            io.tool_output(&format!("Custom prompt: {path}"));
        }
    }
    if args.verbose {
        let size = settings.context_window;
        io.tool_output(&match settings.window_source {
            WindowSource::Server => {
                format!("Context window reported by the model provider: {size} tokens")
            }
            WindowSource::Known => format!("Context window from model metadata: {size} tokens"),
            WindowSource::Guess => format!("Context window not known, assumed: {size} tokens"),
        });
    }
    let mut coder = Coder::new(
        root.clone(),
        settings,
        Box::new(ProviderBackend::new(llm_config.clone())),
        repo,
    );
    configure_coder(&mut coder, &args);
    open_folders(&args, &mut coder, &[]);
    setup_profiles(&mut coder, &args)?;
    // Terminal mode only (ACP configures its own coders); the spinner draws on stderr.
    coder.spinner = std::io::stderr().is_terminal();
    if let Some(dir) = usage_dir() {
        coder.usage.set_log(llm::usage::UsageLog::new(dir, &root, None));
    }
    let brave = Arc::new(AtomicBool::new(args.brave));
    coder.tools.approver = Box::new(ConsoleToolApprover {
        yes_always: args.yes_always,
        brave: Arc::clone(&brave),
        pretty: args.pretty,
    });
    connect_mcp(
        &args,
        &args.mcp_servers,
        &mut coder,
        &|warning| io.tool_warning(warning),
        &|message| io.tool_output(message),
    )
    .await;
    let mut project = project_mcp(&args, &root, &args.mcp_servers, &|warning| {
        io.tool_warning(warning)
    });
    for server in project.undecided() {
        if !std::io::stdin().is_terminal() {
            io.tool_warning(&format!(
                "MCP server `{}` of .mcp.json was not started: start persuader in a terminal to allow it.",
                server.name
            ));
            continue;
        }
        if let Err(error) = project.decide(&server.name, ask_project_server(&server)) {
            io.tool_warning(&format!("{error:#}"));
        }
    }
    let notify = |message: &str| io.tool_output(message);
    for warning in project
        .connect(&mut coder.tools, mcp_timeout(&args), &notify)
        .await
    {
        io.tool_warning(&warning);
    }
    setup_lsp(&args, &mut coder, &|warning| io.tool_warning(warning));
    setup_memory(&args, &mut coder);
    setup_skills(&args, &mut coder);
    let installed = args.installed_extensions.clone();
    for warning in setup_extensions(&args, &mut coder, installed, &notify).await {
        io.tool_warning(&warning);
    }
    for file in &args.files {
        coder.add_file(file, false);
    }
    for file in &args.read {
        coder.add_file(file, true);
    }
    let defaults = team::Defaults {
        args: &args,
        llm: &llm_config,
        probe_context_window: true,
        backend: &crate::team::provider_backend,
        notify: &notify,
    };
    setup_board(&args, &mut coder, &root, team.as_ref())?;
    match &team {
        Some(team) => team::setup(&mut coder, team, &defaults).await,
        None => team::setup_subagents(&mut coder, &defaults),
    }
    show_notices(&mut coder, &io);

    if let Some(message) = &args.message {
        let result = run_message(message, &mut coder, &mut io, api_key_configured).await;
        shutdown_mcp(&mut coder).await;
        io.save_history();
        return result;
    }

    io.tool_output(&format!(
        "persuader | model: {} | edit format: {}",
        coder.model.name, coder.model.edit_format
    ));
    if let Some(profile) = coder.profiles.name() {
        io.tool_output(&format!("Agent profile: {profile}"));
    }
    if let Some(repo) = &coder.repo {
        io.tool_output(&format!("Git repository: {}", repo.root.display()));
    } else {
        io.tool_warning("Git repository unavailable or disabled; continuing without git.");
    }
    for folder in coder.folders.paths() {
        io.tool_output(&format!("Folder: {}", folder.display()));
    }
    if let Some(mcp) = coder
        .tools
        .mcp
        .as_ref()
        .filter(|mcp| !mcp.servers().is_empty())
    {
        io.tool_output(&format!("MCP tools available: {}", mcp.tool_specs().len()));
    }
    if let Some(skills) = &coder.skills {
        let count = skills.skills().len();
        if count > 0 {
            io.tool_output(&format!("Skills available: {count} (/skills lists them)"));
        }
    }
    let names: Vec<&str> = args
        .installed_extensions
        .active()
        .map(|it| it.name())
        .collect();
    if !names.is_empty() {
        io.tool_output(&format!("Extensions: {}", names.join(", ")));
    }
    if let Some(lsp) = &coder.lsp {
        io.tool_output(&format!("Language servers: {}", lsp.server_names()));
    }
    if let (Some(link), Some(team)) = (&coder.tools.team, &team) {
        io.tool_output(&format!(
            "Team mode: {} leads ({}); members: {}",
            team.lead_name,
            coder.model.name,
            link.describe()
        ));
    }
    if let (Some(link), None) = (&coder.tools.team, &team) {
        io.tool_output(&format!("Subagents: {}", link.describe()));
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
        // persuader's own commands need no extensions, except for the work on a board.
        let request = boards::Request::parse(line);
        let own = commands::parse_command(line).is_some_and(|it| commands::is_command(&it.name));
        if !own || request.is_some() {
            follow_extensions(&mut coder, &io, &args, &llm_config, true).await;
        }
        if let Some(request) = request {
            if let Err(error) = work_on_board(request, &mut coder, &io, api_key_configured).await {
                io.tool_error(&format!("{error:#}"));
            }
            continue;
        }
        let skill = commands::skill_message(line, &coder);
        if skill.is_none()
            && let Some(command) = commands::parse_command(line)
        {
            match handle_command(
                &command.name,
                &command.arguments,
                &mut coder,
                &mut io,
                &brave,
            ) {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => io.tool_error(&format!("{error:#}")),
            }
            if extensions::is_command(line) {
                follow_extensions(&mut coder, &io, &args, &llm_config, false).await;
            }
            continue;
        }
        io.log_chat("user", line)?;
        coder.usage.start_answer();
        if let Err(error) = coder.summarize_history().await {
            io.tool_warning(&format!(
                "Could not summarize the chat history: {}",
                describe_send_error(error, &coder, api_key_configured)
            ));
        }
        let response_mode = coder.chat_mode.clone();
        let result = coder.send(skill.as_deref().unwrap_or(line)).await;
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
        show_usage(&coder, &io);
    }
    shutdown_mcp(&mut coder).await;
    io.save_history();
    Ok(())
}

/// `/board next` and `/board watch` in the terminal.
async fn work_on_board(
    request: boards::Request,
    coder: &mut Coder,
    io: &InputOutput,
    api_key_configured: bool,
) -> Result<()> {
    let mut waiting = false;
    loop {
        coder.usage.start_answer();
        let worked = boards::work_next(coder, &|text| io.tool_output(text), &|error, coder| {
            describe_send_error(error, coder, api_key_configured)
        })
        .await;
        show_notices(coder, io);
        let worked = worked?;
        if worked {
            println!();
            show_usage(coder, io);
        }
        if request == boards::Request::Next {
            if !worked {
                io.tool_output("No work item is ready.");
            }
            return Ok(());
        }
        if !worked {
            if !waiting {
                io.tool_output("Waiting for work items in the lane Ready. Ctrl-C ends persuader.");
            }
            tokio::time::sleep(boards::WATCH_INTERVAL).await;
        }
        waiting = !worked;
    }
}

async fn run_message(
    message: &str,
    coder: &mut Coder,
    io: &mut InputOutput,
    api_key_configured: bool,
) -> Result<()> {
    if let Some(request) = boards::Request::parse(message) {
        return work_on_board(request, coder, io, api_key_configured).await;
    }
    io.log_chat("user", message)?;
    coder.summarize_history().await?;
    let response_mode = coder.chat_mode.clone();
    let skill = commands::skill_message(message, coder);
    let result = coder.send(skill.as_deref().unwrap_or(message)).await;
    show_notices(coder, io);
    match result {
        Ok(response) => {
            io.log_chat("assistant", &response)?;
            display_response(&response, coder.stream, io);
            follow_up_after_response(&response, &response_mode, coder, io).await?;
            show_usage(coder, io);
            Ok(())
        }
        Err(error) => Err(anyhow!(
            "{}",
            describe_send_error(error, coder, api_key_configured)
        )),
    }
}

fn show_notices(coder: &mut Coder, io: &InputOutput) {
    for notice in coder.take_notices() {
        io.tool_warning(&notice);
    }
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
            let Some(line) = io.suggest_input(&format!("{}> ", command.shell), &command.command)?
            else {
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
                    .text()
                    .replace("{command}", "Suggested shell commands")
                    .replace("{output}", &transcript);
                coder.messages.push(ChatMessage::new("user", &content));
                io.log_chat("user", &content)?;
            }
        }
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod stack_tests {
    /// The linker argument of `build.rs` must reach the executable: with the 1 MB
    /// that Windows programs get by default, a debug build overflows at startup.
    #[test]
    fn main_thread_has_a_large_stack() {
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let header = u32::from_le_bytes(exe[0x3c..0x40].try_into().unwrap()) as usize;
        // The optional header follows the signature (4 bytes) and the COFF header (20).
        let optional = &exe[header + 24..];
        assert_eq!(&optional[..2], &[0x0b, 0x02], "expected a 64-bit executable");
        let reserve = u64::from_le_bytes(optional[72..80].try_into().unwrap());
        assert_eq!(reserve, 8 * 1024 * 1024);
    }
}
