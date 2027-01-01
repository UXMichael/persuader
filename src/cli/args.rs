use crate::profiles::Profiles;
use crate::prompts::TOOLS_FORMAT;
use crate::tools::approvals::Approvals;
use anyhow::{Context, Result};
use clap::{ArgAction, ArgMatches, CommandFactory, FromArgMatches, Parser};
use persuader_config::ConfigLayer;
use persuader_extensions::{Choice, Extensions};
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Parser)]
#[command(
    name = "persuader",
    version,
    about = "AI pair programming in your terminal"
)]
pub struct Args {
    #[arg(
        long,
        env = "PERSUADER_MODEL",
        default_value = "ollama/qwen2.5-coder:7b"
    )]
    pub model: String,
    #[arg(long, env = "PERSUADER_EDITOR_MODEL")]
    pub editor_model: Option<String>,
    #[arg(long, env = "PERSUADER_API_KEY")]
    pub api_key: Option<String>,
    #[arg(long, env = "PERSUADER_API_BASE")]
    pub api_base: Option<String>,
    #[arg(long, value_name = "FILE")]
    pub config: Option<String>,
    #[arg(long, action = ArgAction::SetTrue)]
    pub init_config: bool,
    /// Directory with custom prompt files; overrides the user and project prompt directories
    #[arg(long, env = "PERSUADER_PROMPTS_DIR", value_name = "DIR")]
    pub prompts_dir: Option<String>,
    /// Another folder the agent works in besides the project folder, for example a library or
    /// a design system; can be given several times. Not in config files: a project must not
    /// open folders of the computer by itself.
    #[arg(long, value_name = "DIR")]
    pub add_dir: Vec<PathBuf>,
    /// Write the built-in prompts to the prompt directory (`--prompts-dir` or the user one) for editing
    #[arg(long, action = ArgAction::SetTrue)]
    pub init_prompts: bool,
    /// JSON file with model metadata (context window, ...) in the LiteLLM format
    #[arg(long, env = "PERSUADER_MODEL_METADATA_FILE", value_name = "FILE")]
    pub model_metadata_file: Option<String>,
    #[arg(long, env = "PERSUADER_EDIT_FORMAT")]
    pub edit_format: Option<String>,
    /// The edit format when neither the config nor an option names one. The desktop app sets it.
    #[arg(long, env = "PERSUADER_DEFAULT_EDIT_FORMAT", hide = true)]
    pub default_edit_format: Option<String>,
    #[arg(long, env = "PERSUADER_EDITOR_EDIT_FORMAT")]
    pub editor_edit_format: Option<String>,
    #[arg(long, action = ArgAction::Set)]
    pub lazy: Option<bool>,
    #[arg(long, action = ArgAction::Set)]
    pub overeager: Option<bool>,
    #[arg(long, env = "PERSUADER_CHAT_MODE", default_value = "code")]
    pub chat_mode: String,
    /// Agent profile of the config section `profiles` to start with: its model,
    /// chat mode, instructions and rules about tools. `none` starts without one.
    #[arg(long, env = "PERSUADER_AGENT_PROFILE", value_name = "NAME")]
    pub agent_profile: Option<String>,
    #[arg(long, env = "PERSUADER_AUTO_COMMITS", default_value_t = true, action = ArgAction::Set)]
    pub auto_commits: bool,
    #[arg(long, env = "PERSUADER_DIRTY_COMMITS", default_value_t = false, action = ArgAction::Set)]
    pub dirty_commits: bool,
    #[arg(long, env = "PERSUADER_DRY_RUN", default_value_t = false, action = ArgAction::Set)]
    pub dry_run: bool,
    #[arg(long = "no-git", env = "PERSUADER_NO_GIT", default_value_t = false, action = ArgAction::Set)]
    pub no_git: bool,
    #[arg(long, env = "PERSUADER_MAP_TOKENS", default_value_t = 1024)]
    pub map_tokens: usize,
    #[arg(long, short = 'y', env = "PERSUADER_YES_ALWAYS", default_value_t = false, action = ArgAction::Set)]
    pub yes_always: bool,
    /// Brave mode: run every MCP tool call without asking for confirmation.
    #[arg(long, env = "PERSUADER_BRAVE", default_value_t = false, action = ArgAction::Set)]
    pub brave: bool,
    /// Run as an Agent Client Protocol (ACP) agent on stdin/stdout, for
    /// editors such as Zed, JetBrains IDEs or VS Code. `-acp` works as well.
    #[arg(long, env = "PERSUADER_ACP", action = ArgAction::SetTrue)]
    pub acp: bool,
    #[arg(long, short, env = "PERSUADER_MESSAGE")]
    pub message: Option<String>,
    #[arg(value_name = "FILE")]
    pub files: Vec<String>,
    #[arg(long, value_name = "FILE")]
    pub read: Vec<String>,
    #[arg(long, env = "PERSUADER_INPUT_HISTORY_FILE")]
    pub input_history_file: Option<String>,
    #[arg(long, env = "PERSUADER_CHAT_HISTORY_FILE")]
    pub chat_history_file: Option<String>,
    #[arg(long, env = "PERSUADER_STREAM", default_value_t = true, action = ArgAction::Set)]
    pub stream: bool,
    #[arg(long, env = "PERSUADER_PRETTY", default_value_t = true, action = ArgAction::Set)]
    pub pretty: bool,
    #[arg(long, short, env = "PERSUADER_VERBOSE", default_value_t = false, action = ArgAction::Set)]
    pub verbose: bool,
    #[arg(long, env = "PERSUADER_MAX_REFLECTIONS", default_value_t = 3)]
    pub max_reflections: usize,
    #[arg(long, env = "PERSUADER_SUGGEST_SHELL_COMMANDS", default_value_t = true, action = ArgAction::Set)]
    pub suggest_shell_commands: bool,
    #[arg(long, env = "PERSUADER_TEST_CMD")]
    pub test_cmd: Option<String>,
    #[arg(long, env = "PERSUADER_AUTO_TEST", default_value_t = false, action = ArgAction::Set)]
    pub auto_test: bool,
    #[arg(long, env = "PERSUADER_COMMIT_PROMPT")]
    pub commit_prompt: Option<String>,
    #[arg(long, env = "PERSUADER_ATTRIBUTE_COMMIT_MESSAGE_AUTHOR", default_value_t = false, action = ArgAction::Set)]
    pub attribute_commit_message_author: bool,
    #[arg(long, env = "PERSUADER_CHAT_LANGUAGE", default_value = "English")]
    pub chat_language: String,
    #[arg(long, env = "PERSUADER_MAX_CHAT_HISTORY_TOKENS", default_value_t = 0)]
    pub max_chat_history_tokens: usize,
    #[arg(long, env = "PERSUADER_SHOW_DIFFS", default_value_t = false, action = ArgAction::Set)]
    pub show_diffs: bool,
    #[arg(long, env = "PERSUADER_ENCODING")]
    pub encoding: Option<String>,
    /// Timeout in seconds for LLM requests and MCP servers; overrides
    /// `llm.timeout_secs` (MCP servers default to 120 s).
    #[arg(long, env = "PERSUADER_TIMEOUT")]
    pub timeout: Option<u64>,
    #[arg(long, env = "PERSUADER_GIT_COMMIT_VERIFY", default_value_t = true, action = ArgAction::Set)]
    pub git_commit_verify: bool,
    #[arg(long, env = "PERSUADER_MCP", default_value_t = true, action = ArgAction::Set)]
    pub mcp: bool,
    /// Start the integrated SAP ADT MCP server (ABAP objects, SQL, ATC, unit
    /// tests, transports on an SAP system). Off by default. Config:
    /// `"sap_adt": { "enabled": true }`.
    #[arg(long, env = "PERSUADER_SAP_ADT", default_value_t = false, action = ArgAction::Set)]
    pub sap_adt: bool,
    /// Team mode: a team lead coordinates the agents defined in the `team`
    /// config section (`team.lead`, `team.agents`). Off by default. Config:
    /// `"team": { "enabled": true, ... }`.
    #[arg(long, env = "PERSUADER_TEAM", default_value_t = false, action = ArgAction::Set)]
    pub team: bool,
    /// Work on this Kanban board of the project with the team it is assigned to
    /// (`team` or an entry of `teams` in the config). `/board` shows the board and
    /// starts the work.
    #[arg(long, env = "PERSUADER_BOARD")]
    pub board: Option<String>,
    /// URL of the SAP system for ADT, e.g. https://sap.example.com:44300.
    #[arg(long, env = "PERSUADER_SAP_ADT_URL")]
    pub sap_adt_url: Option<String>,
    /// SAP user for ADT.
    #[arg(long, env = "PERSUADER_SAP_ADT_USER")]
    pub sap_adt_user: Option<String>,
    /// SAP password for ADT; prefer the environment variable over the
    /// command line.
    #[arg(long, env = "PERSUADER_SAP_ADT_PASSWORD", hide_env_values = true)]
    pub sap_adt_password: Option<String>,
    /// SAP logon client (sap-client), e.g. 100.
    #[arg(long, env = "PERSUADER_SAP_ADT_CLIENT")]
    pub sap_adt_client: Option<String>,
    /// SAP logon language (sap-language).
    #[arg(long, env = "PERSUADER_SAP_ADT_LANGUAGE", default_value = "EN")]
    pub sap_adt_language: Option<String>,
    /// Accept self-signed or otherwise invalid TLS certificates of the SAP system.
    #[arg(long, env = "PERSUADER_SAP_ADT_INSECURE_TLS", default_value_t = false, action = ArgAction::Set)]
    pub sap_adt_insecure_tls: bool,
    /// Offer the SAP ADT tool that edits ABAP source (every call still asks).
    #[arg(long, env = "PERSUADER_SAP_ADT_EDIT", default_value_t = true, action = ArgAction::Set)]
    pub sap_adt_edit: bool,
    /// Check every edit with the installed language servers and offer the
    /// `lsp_*` navigation tools. Servers start on first use of a language.
    #[arg(long, env = "PERSUADER_LSP", default_value_t = true, action = ArgAction::Set)]
    pub lsp: bool,
    /// Keep notes across sessions (`.persuader/memory/`, user `memory/`):
    /// the index goes with every request, `memory_read` reads a note,
    /// `memory_write` saves one after approval.
    #[arg(long, env = "PERSUADER_MEMORY", default_value_t = true, action = ArgAction::Set)]
    pub memory: bool,
    /// Local embedding model of `memory_search` and the semantic search (a
    /// fastembed model name, e.g. `AllMiniLML6V2`); downloaded on first use.
    /// `none` ranks by keywords.
    #[arg(long, env = "PERSUADER_MEMORY_EMBEDDING_MODEL", default_value = crate::context::embeddings::DEFAULT_MODEL)]
    pub memory_embedding_model: String,
    /// Semantic search over code, repository docs and documents
    /// (`.persuader/docs/`, global `docs/`): each message is searched once to
    /// rank the repo map and add document excerpts; `semantic_search` searches
    /// on request. Uses the embedding model of `--memory-embedding-model`.
    #[arg(long, env = "PERSUADER_RAG", default_value_t = true, action = ArgAction::Set)]
    pub rag: bool,
    /// Most tokens of document excerpts added to a request by the semantic
    /// search (0: none, the model can still call `semantic_search`).
    #[arg(long, env = "PERSUADER_RAG_CONTEXT_TOKENS", default_value_t = 1024)]
    pub rag_context_tokens: usize,
    /// Add AGENTS.md, CONVENTIONS.md and CLAUDE.md from the Git root to the
    /// chat as read-only files.
    #[arg(long, env = "PERSUADER_PROJECT_INSTRUCTIONS", default_value_t = true, action = ArgAction::Set)]
    pub project_instructions: bool,
    /// Offer Claude's skills (`.claude/skills/` of the project, personal
    /// `~/.claude/skills/`) in projects with a `.persuader.conf.json`.
    #[arg(long, env = "PERSUADER_CLAUDE_SKILLS", default_value_t = true, action = ArgAction::Set)]
    pub claude_skills: bool,
    /// Offer the MCP servers of Claude's `.mcp.json` in projects with a
    /// `.persuader.conf.json`. Each one starts only after you allow it.
    #[arg(long, env = "PERSUADER_CLAUDE_MCP", default_value_t = true, action = ArgAction::Set)]
    pub claude_mcp: bool,
    /// Use the installed extensions (`extensions/` next to the user config and
    /// `.persuader/extensions/` of the project). Each one works only after you
    /// allow it, see `/extensions`.
    #[arg(long, env = "PERSUADER_EXTENSIONS", default_value_t = true, action = ArgAction::Set)]
    pub extensions: bool,
    /// Seconds to wait for a language server to start or finish checking an edit.
    #[arg(long, env = "PERSUADER_LSP_TIMEOUT", default_value_t = crate::lsp::DEFAULT_TIMEOUT_SECS)]
    pub lsp_timeout: u64,
    /// Offer the built-in tools that read, search and edit the project, run
    /// shell commands and fetch web pages. Commands ask for approval, also
    /// with `--yes-always`, unless the config section `approvals` allows them.
    #[arg(long, env = "PERSUADER_AGENT_TOOLS", default_value_t = true, action = ArgAction::Set)]
    pub agent_tools: bool,
    #[arg(long, env = "PERSUADER_MAX_TOOL_CALLS", default_value_t = 25)]
    pub max_tool_calls: usize,
    /// How often the agent goes on by itself when it ends its reply although
    /// steps of its list are open (0: never). Each time it may call
    /// `--max-tool-calls` tools again.
    #[arg(long, env = "PERSUADER_MAX_CONTINUATIONS", default_value_t = 10)]
    pub max_continuations: usize,
    /// How many agents work at the same time when a team lead (or an agent with
    /// subagents) gives several tasks in one answer; 1: one after the other.
    #[arg(long, env = "PERSUADER_PARALLEL_AGENTS", default_value_t = crate::coders::DEFAULT_PARALLEL_AGENTS)]
    pub parallel_agents: usize,
    /// Fraction of the context window at which old tool context is offloaded
    /// and the chat history is summarized.
    #[arg(long, env = "PERSUADER_CONTEXT_COMPACTION_THRESHOLD", default_value_t = crate::context::DEFAULT_COMPACTION_THRESHOLD)]
    pub context_compaction_threshold: f64,
    /// Tool results larger than this many tokens are offloaded to files and
    /// replaced by a preview (0 disables offloading).
    #[arg(long, env = "PERSUADER_TOOL_OFFLOAD_TOKENS", default_value_t = crate::context::DEFAULT_OFFLOAD_TOKENS)]
    pub tool_offload_tokens: usize,
    #[arg(skip)]
    pub mcp_servers: serde_json::Value,
    /// The `[lsp_servers]` config table.
    #[arg(skip)]
    pub lsp_servers: serde_json::Value,
    /// The `team` config section (lead and agents).
    #[arg(skip)]
    pub team_config: serde_json::Value,
    /// The `teams` config section: more teams by name, for boards.
    #[arg(skip)]
    pub teams: serde_json::Value,
    /// The `approvals` config section: which tool calls ask, run or are refused.
    #[arg(skip)]
    pub approvals: Arc<Approvals>,
    /// The `profiles` config section with the profile to start with.
    #[arg(skip)]
    pub profiles: Arc<Profiles>,
    /// The extensions for the working directory, with the user's choices.
    #[arg(skip)]
    pub installed_extensions: Extensions,
    /// The names of those `profiles` that come from extensions.
    #[arg(skip)]
    pub extension_profiles: Vec<String>,
    /// What `model` and `chat_mode` are without that profile, if it sets them.
    #[arg(skip)]
    pub base_model: Option<String>,
    #[arg(skip)]
    pub base_mode: Option<String>,
    /// Where requests go and how they are sent: the `[llm]` config table.
    #[arg(skip)]
    pub llm: persuader_models::config::LlmConfig,
}

impl Args {
    /// The edit format of the chat; `None`: the one of the model.
    pub fn chat_edit_format(&self) -> Option<&str> {
        self.usable_format(&self.edit_format)
            .or_else(|| self.usable_format(&self.default_edit_format))
    }

    /// The edit format of the editor model of architect mode; `None`: the one of the model.
    pub fn editor_format(&self) -> Option<&str> {
        self.usable_format(&self.editor_edit_format)
    }

    /// The edit format of team members and subagents with a model of their own: `edit-format`
    /// suits the model of the chat, but tools suit every model.
    pub fn member_edit_format(&self) -> Option<&str> {
        self.chat_edit_format()
            .filter(|format| *format == TOOLS_FORMAT)
    }

    /// Without tool calls the model could not edit with tools.
    fn usable_format<'a>(&self, format: &'a Option<String>) -> Option<&'a str> {
        let tools = self.agent_tools && self.max_tool_calls > 0;
        format
            .as_deref()
            .filter(|format| tools || *format != TOOLS_FORMAT)
    }

    pub fn parse_with_config() -> Result<Self> {
        let raw_args = normalize_args(std::env::args_os());
        let matches = Self::command().get_matches_from(raw_args.iter().cloned());
        let mut initial_matches = matches.clone();
        let initial = Self::from_arg_matches(&mut initial_matches)?;
        if initial.init_config {
            return Ok(initial);
        }

        let cwd = std::env::current_dir()?;
        let git_root = crate::repo::GitRepo::discover(&cwd).map(|repo| repo.root);
        let options = initial.options_dir(&cwd);
        let layers = crate::cli::config::load_layers(
            &options,
            git_root.map(|root| initial.options_dir(&root)).as_deref(),
            initial.config.as_deref().map(Path::new),
        )?;
        let config = crate::cli::config::merge_layers(&layers);
        let (config_args, unknown) = crate::cli::config::config_to_args(&config, &matches);
        let mut combined = vec![raw_args[0].clone()];
        combined.extend(config_args.into_iter().map(OsString::from));
        combined.extend(raw_args.into_iter().skip(1));
        let mut args = Self::try_parse_from(combined)?;
        args.mcp_servers = config.get("mcp_servers").cloned().unwrap_or_default();
        args.lsp_servers = config.get("lsp_servers").cloned().unwrap_or_default();
        args.team_config = config.get("team").cloned().unwrap_or_default();
        args.teams = config.get("teams").cloned().unwrap_or_default();
        args.llm = crate::cli::config::llm_config(&config)?;
        // Read per file: a project's file may only make the rules stricter.
        let mut approvals = Approvals::default();
        for layer in &layers {
            let Some(section) = layer.value.get("approvals") else {
                continue;
            };
            let ignored = approvals
                .add(section, layer.trusted)
                .with_context(|| format!("invalid approvals in {}", layer.path.display()))?;
            if !ignored.is_empty() {
                eprintln!(
                    "Warning: {} cannot allow anything without asking; ignoring {}. Set it in the user config instead.",
                    layer.path.display(),
                    ignored.join(", ")
                );
            }
        }
        args.approvals = Arc::new(approvals);
        args.find_extensions(&options);
        args.apply_profiles(&layers, &matches)?;
        for key in unknown {
            // Secrets in config files are always reported, other keys only
            // with --verbose.
            if let Some(key) = key.strip_suffix(" (use the environment variable)") {
                eprintln!(
                    "Warning: ignoring config key `{key}`; set it in the environment instead"
                );
            } else if args.verbose {
                eprintln!("Warning: ignoring unsupported config key `{key}`");
            }
        }
        Ok(args)
    }

    /// The folder whose options apply to a session in `folder`: config, prompts, skills,
    /// extensions, MCP servers, notes and documents. A board belongs to the project, so
    /// its team does, too: the worktree the team works in has only what was committed
    /// when it was created, and maybe an older state of it.
    pub fn options_dir(&self, folder: &Path) -> PathBuf {
        self.board
            .as_ref()
            .and_then(|_| persuader_config::main_checkout(folder))
            .unwrap_or_else(|| folder.to_path_buf())
    }

    /// Reads the extensions and asks about new ones in the terminal, because they
    /// can bring the profile to start with. Editors are asked in the chat.
    fn find_extensions(&mut self, cwd: &Path) {
        let mut all = crate::extensions::load(cwd);
        if !self.extensions || self.init_prompts {
            for extension in all.iter().cloned().collect::<Vec<_>>() {
                let _ = all.decide(&extension, Choice::RejectOnce);
            }
            self.installed_extensions = all;
            return;
        }
        for problem in &all.problems {
            eprintln!("Warning: {}", crate::utils::visible(problem));
        }
        for extension in all.undecided() {
            let name = extension.name();
            if self.acp {
                continue;
            }
            if !std::io::stdin().is_terminal() {
                eprintln!(
                    "Warning: the extension `{name}` is not used: allow it with `/extensions enable {name}` or start persuader in a terminal."
                );
                continue;
            }
            let choice = crate::cli::approver::ask_extension(&extension);
            if let Err(error) = all.decide(&extension, choice) {
                eprintln!("Warning: {error:#}");
            }
        }
        self.installed_extensions = all;
    }

    /// Reads the agent profiles and takes over the model and the chat mode of the
    /// one to start with, unless the command line or the environment names them.
    fn apply_profiles(&mut self, layers: &[ConfigLayer], matches: &ArgMatches) -> Result<()> {
        let mut profiles = Profiles::default();
        let mut names = Vec::new();
        for layer in layers {
            if let Some(section) = layer.value.get("profiles") {
                let ignored = profiles
                    .add(section, layer.trusted)
                    .with_context(|| format!("invalid profiles in {}", layer.path.display()))?;
                if !ignored.is_empty() {
                    eprintln!(
                        "Warning: {} cannot give a profile more rights; ignoring {}. Set it in the user config instead.",
                        layer.path.display(),
                        ignored.join(", ")
                    );
                }
            }
            if let Some(name) = layer.value.get("agent-profile").and_then(|it| it.as_str()) {
                names.push((name.to_string(), layer.trusted));
            }
        }
        for extension in self.installed_extensions.active() {
            // Each session reports the notes when it takes over the extensions.
            crate::extensions::add_profiles(&mut profiles, extension, &mut self.extension_profiles);
        }
        let explicit = |id: &str| crate::cli::config::has_explicit_value(matches, id);
        if explicit("agent_profile") {
            names.extend(self.agent_profile.clone().map(|name| (name, true)));
        }
        // Switching an extension off must not keep persuader from starting.
        names.retain(|(name, _)| {
            let name = name.trim();
            let source = self
                .installed_extensions
                .iter()
                .find(|it| it.manifest.profiles.contains_key(name));
            let Some(extension) = source.filter(|_| profiles.find(name).is_err()) else {
                return true;
            };
            eprintln!(
                "Warning: starting without the agent profile `{name}`: its extension `{}` is not in use.",
                extension.name()
            );
            false
        });
        profiles.start_with(&names)?;
        if let Some(profile) = profiles.start().and_then(|name| profiles.find(name).ok()) {
            if let Some(model) = profile.model.clone().filter(|_| !explicit("model")) {
                self.base_model = Some(std::mem::replace(&mut self.model, model));
            }
            if let Some(mode) = profile.mode.filter(|_| !explicit("chat_mode")) {
                let mode = mode.name().to_string();
                self.base_mode = Some(std::mem::replace(&mut self.chat_mode, mode));
            }
        }
        self.profiles = Arc::new(profiles);
        Ok(())
    }

    /// The API key and base URL: `--api-key`/`--api-base` over `api_key`/
    /// `base_url` from the `llm` config object. Without either, the
    /// provider's environment variable (`OPENAI_API_KEY`, ...) and default URL of
    /// the model's provider apply.
    pub fn credentials(&self) -> (Option<String>, Option<String>) {
        (
            self.api_key.clone().or_else(|| self.llm.api_key.clone()),
            self.api_base.clone().or_else(|| self.llm.base_url.clone()),
        )
    }

    /// Where requests go and how they are sent: the `llm` config object with the
    /// resolved credentials and `--timeout` applied.
    pub fn llm_config(&self) -> persuader_models::config::LlmConfig {
        let (api_key, base_url) = self.credentials();
        let mut config = self.llm.clone();
        config.api_key = api_key;
        config.base_url = base_url;
        if let Some(secs) = self.timeout.filter(|secs| *secs > 0) {
            config.timeout_secs = Some(secs);
        }
        config
    }
}

/// Accepts the single-dash spelling `-acp` that editor agent configs often
/// use, which clap would otherwise read as the short flags `-a -c -p`.
fn normalize_args(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    args.into_iter()
        .map(|arg| {
            if arg == "-acp" {
                OsString::from("--acp")
            } else {
                arg
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{
        rag::{RagIndex, Source},
        skills::SkillStore,
    };
    use serde_json::Value;

    #[test]
    fn acp_mode_accepts_single_and_double_dash() {
        assert!(!Args::try_parse_from(["persuader"]).unwrap().acp);
        for flag in ["-acp", "--acp"] {
            let args = normalize_args([OsString::from("persuader"), OsString::from(flag)]);
            assert!(Args::try_parse_from(args).unwrap().acp, "{flag}");
        }
        // Only the exact flag is rewritten, not file names or values.
        let args = normalize_args(["persuader", "-m", "-acpx"].map(OsString::from));
        assert_eq!(args[2], OsString::from("-acpx"));
    }

    #[test]
    fn the_first_profile_brings_its_model_and_mode() {
        let layer = ConfigLayer {
            path: "config.json".into(),
            value: serde_json::json!({
                "agent-profile": "reviewer",
                "profiles": {"reviewer": {"model": "opus", "mode": "ask"}, "plain": {}},
            }),
            trusted: true,
        };
        let start = |argv: &[&str]| {
            let argv = [&["persuader"], argv].concat();
            let matches = Args::command().get_matches_from(&argv);
            let mut args = Args::try_parse_from(&argv).unwrap();
            args.model = args.model.replace("ollama/qwen2.5-coder:7b", "configured");
            args.apply_profiles(std::slice::from_ref(&layer), &matches)
                .map(|()| args)
        };
        let args = start(&[]).unwrap();
        assert_eq!(
            (args.model.as_str(), args.chat_mode.as_str()),
            ("opus", "ask")
        );
        assert_eq!(args.base_model.as_deref(), Some("configured"));
        assert_eq!(args.base_mode.as_deref(), Some("code"));
        let args = start(&["--model", "haiku"]).unwrap();
        assert_eq!(
            (args.model.as_str(), args.chat_mode.as_str()),
            ("haiku", "ask")
        );
        for name in ["none", "plain"] {
            let args = start(&["--agent-profile", name]).unwrap();
            assert_eq!(args.model, "configured");
            assert_eq!(args.profiles.start(), Some(name).filter(|it| *it != "none"));
        }
        assert!(start(&["--agent-profile", "x"]).is_err());
    }

    #[test]
    fn sap_adt_is_off_unless_enabled() {
        let args = Args::try_parse_from(["persuader"]).unwrap();
        assert!(!args.sap_adt);
        assert!(args.sap_adt_edit);
        assert_eq!(args.sap_adt_language.as_deref(), Some("EN"));
        let args = Args::try_parse_from([
            "persuader",
            "--sap-adt",
            "true",
            "--sap-adt-url",
            "https://sap:44300",
            "--sap-adt-client",
            "100",
        ])
        .unwrap();
        assert!(args.sap_adt);
        assert_eq!(args.sap_adt_url.as_deref(), Some("https://sap:44300"));
        assert_eq!(args.sap_adt_client.as_deref(), Some("100"));
    }

    #[test]
    fn llm_config_applies_cli_credentials_and_timeout_over_the_llm_table() {
        let mut args = Args::try_parse_from(["persuader"]).unwrap();
        args.llm = persuader_models::config::LlmConfig {
            api_key: Some("from-file".into()),
            base_url: Some("http://file/v1".into()),
            timeout_secs: Some(60),
            max_retries: Some(3),
            ..Default::default()
        };
        let config = args.llm_config();
        assert_eq!(config.api_key.as_deref(), Some("from-file"));
        assert_eq!(config.base_url.as_deref(), Some("http://file/v1"));
        assert_eq!(config.timeout_secs, Some(60));
        assert_eq!(config.max_retries, Some(3));

        args.api_key = Some("from-cli".into());
        args.api_base = Some("http://cli/v1".into());
        args.timeout = Some(600);
        let config = args.llm_config();
        assert_eq!(config.api_key.as_deref(), Some("from-cli"));
        assert_eq!(config.base_url.as_deref(), Some("http://cli/v1"));
        assert_eq!(config.timeout_secs, Some(600));
    }

    /// A worktree has the options of the last commit, the project newer ones.
    #[test]
    fn the_team_of_a_board_has_the_options_of_its_project() {
        use std::process::Command;
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path().canonicalize().unwrap();
        let (project, worktree) = (temp.join("shop"), temp.join("task"));
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let options = |state: &str| {
            write(project.join(persuader_config::CONFIG_FILE), "{}");
            let server = format!(r#"{{"mcpServers": {{"db": {{"command": "{state}"}}}}}}"#);
            write(project.join(".mcp.json"), &server);
            for folder in [".persuader/memory", ".persuader/docs", ".persuader/prompts"] {
                write(project.join(folder).join("x.md"), state);
            }
            let skill = format!("---\nname: {state}\ndescription: x\n---\nDo it.");
            write(
                project.join(".claude/skills").join(state).join("SKILL.md"),
                &skill,
            );
        };
        let git = |args: &[&str]| {
            let identity = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
            let output = Command::new("git")
                .args(identity)
                .args(args)
                .current_dir(&project)
                .output();
            let output = output.unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        options("old");
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "x"]);
        git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "task",
            worktree.to_str().unwrap(),
        ]);
        options("new");

        let of = |argv: &[&str]| {
            let args = Args::try_parse_from([&["persuader"], argv].concat()).unwrap();
            let folder = args.options_dir(&worktree);
            let skills = SkillStore::new(None, crate::claude_dirs(&folder).unwrap()).skills();
            let servers = crate::project_mcp(&args, &worktree, &Value::Null, &|_| {}).undecided();
            (folder, skills.len(), servers[0].clone())
        };
        let (folder, skills, server) = of(&["--board", "web"]);
        assert_eq!((folder.as_path(), skills), (project.as_path(), 2));
        assert!(server.describe().contains("new"), "{}", server.describe());
        // It still works on the files of the worktree.
        assert_eq!(server.folder(), worktree);
        let index = RagIndex::for_project(&worktree, &folder);
        assert_eq!(
            index.docs_dir(Source::ProjectDoc),
            Some(&*project.join(".persuader/docs"))
        );

        // Other sessions in a worktree have what is there.
        let (folder, skills, server) = of(&[]);
        assert_eq!((folder.as_path(), skills), (worktree.as_path(), 1));
        assert!(server.describe().contains("old"));
    }

    #[test]
    fn the_default_edit_format_gives_way_to_the_users_and_needs_tools() {
        let args = |options: &[&str]| {
            let all = ["persuader", "--default-edit-format", "tools"];
            Args::try_parse_from(all.iter().chain(options)).unwrap()
        };
        assert_eq!(args(&[]).chat_edit_format(), Some("tools"));
        assert_eq!(args(&[]).member_edit_format(), Some("tools"));

        let own = args(&["--edit-format", "diff"]);
        assert_eq!(own.chat_edit_format(), Some("diff"));
        assert_eq!(own.member_edit_format(), None);

        for off in [["--agent-tools", "false"], ["--max-tool-calls", "0"]] {
            assert_eq!(args(&off).chat_edit_format(), None);
        }
        let plain = Args::try_parse_from(["persuader"]).unwrap();
        assert_eq!(plain.chat_edit_format(), None);
    }
}
