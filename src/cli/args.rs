use anyhow::Result;
use clap::{ArgAction, ArgGroup, CommandFactory, FromArgMatches, Parser};
use std::ffi::OsString;
use std::path::Path;

#[derive(Debug, Clone, Parser)]
#[command(
    name = "persuader",
    version,
    about = "AI pair programming in your terminal",
    group(ArgGroup::new("model_shortcut").args(["opus", "sonnet", "haiku", "four_o", "mini", "deepseek", "o1_mini"]).multiple(false))
)]
pub struct Args {
    #[arg(long, env = "PERSUADER_MODEL", default_value = "sonnet")]
    pub model: String,
    #[arg(long, env = "PERSUADER_WEAK_MODEL")]
    pub weak_model: Option<String>,
    #[arg(long, env = "PERSUADER_EDITOR_MODEL")]
    pub editor_model: Option<String>,
    #[arg(long = "opus", group = "model_shortcut")]
    pub opus: bool,
    #[arg(long = "sonnet", group = "model_shortcut")]
    pub sonnet: bool,
    #[arg(long = "haiku", group = "model_shortcut")]
    pub haiku: bool,
    #[arg(long = "4o", group = "model_shortcut")]
    pub four_o: bool,
    #[arg(long = "mini", group = "model_shortcut")]
    pub mini: bool,
    #[arg(long = "deepseek", group = "model_shortcut")]
    pub deepseek: bool,
    #[arg(long = "o1-mini", group = "model_shortcut")]
    pub o1_mini: bool,
    #[arg(long, env = "PERSUADER_API_KEY")]
    pub api_key: Option<String>,
    #[arg(long, env = "PERSUADER_API_BASE")]
    pub api_base: Option<String>,
    #[arg(long, env = "PERSUADER_OPENAI_API_KEY")]
    pub openai_api_key: Option<String>,
    #[arg(long, env = "PERSUADER_OPENAI_API_BASE")]
    pub openai_api_base: Option<String>,
    #[arg(long, env = "PERSUADER_ANTHROPIC_API_KEY")]
    pub anthropic_api_key: Option<String>,
    #[arg(long, value_name = "FILE")]
    pub config: Option<String>,
    #[arg(long, action = ArgAction::SetTrue)]
    pub init_config: bool,
    /// Directory with custom prompt files; overrides the user and project prompt directories
    #[arg(long, env = "PERSUADER_PROMPTS_DIR", value_name = "DIR")]
    pub prompts_dir: Option<String>,
    /// Write the built-in prompts to the prompt directory (`--prompts-dir` or the user one) for editing
    #[arg(long, action = ArgAction::SetTrue)]
    pub init_prompts: bool,
    /// JSON file with model metadata (context window, ...) in the LiteLLM format
    #[arg(long, env = "PERSUADER_MODEL_METADATA_FILE", value_name = "FILE")]
    pub model_metadata_file: Option<String>,
    #[arg(long, env = "PERSUADER_EDIT_FORMAT")]
    pub edit_format: Option<String>,
    #[arg(long, env = "PERSUADER_EDITOR_EDIT_FORMAT")]
    pub editor_edit_format: Option<String>,
    #[arg(long, action = ArgAction::Set)]
    pub lazy: Option<bool>,
    #[arg(long, action = ArgAction::Set)]
    pub overeager: Option<bool>,
    #[arg(long, env = "PERSUADER_CHAT_MODE", default_value = "code")]
    pub chat_mode: String,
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
    /// `[llm] timeout_secs` (MCP servers default to 120 s).
    #[arg(long, env = "PERSUADER_TIMEOUT")]
    pub timeout: Option<u64>,
    #[arg(long, env = "PERSUADER_GIT_COMMIT_VERIFY", default_value_t = true, action = ArgAction::Set)]
    pub git_commit_verify: bool,
    #[arg(long, env = "PERSUADER_MCP", default_value_t = true, action = ArgAction::Set)]
    pub mcp: bool,
    /// Connect the hosted Tableau MCP server (https://mcp.tableau.com) at
    /// startup; signs in through the browser on first use. Off by default.
    /// TOML: `[tableau] enabled` (a top-level `tableau = true` still works).
    #[arg(long, env = "PERSUADER_TABLEAU", default_value_t = false, action = ArgAction::Set)]
    pub tableau: bool,
    /// Start the integrated SAP ADT MCP server (ABAP objects, SQL, ATC, unit
    /// tests, transports on an SAP system). Off by default. TOML: `[sap_adt]
    /// enabled`.
    #[arg(long, env = "PERSUADER_SAP_ADT", default_value_t = false, action = ArgAction::Set)]
    pub sap_adt: bool,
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
    /// Seconds to wait for a language server to start or finish checking an edit.
    #[arg(long, env = "PERSUADER_LSP_TIMEOUT", default_value_t = crate::lsp::DEFAULT_TIMEOUT_SECS)]
    pub lsp_timeout: u64,
    #[arg(long, env = "PERSUADER_MAX_TOOL_CALLS", default_value_t = 10)]
    pub max_tool_calls: usize,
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
    /// liter-llm client configuration from the `[llm]` config table.
    #[arg(skip)]
    pub llm: liter_llm::LlmConfig,
}

impl Args {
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
        let config = crate::cli::config::load_config(
            &cwd,
            git_root.as_deref(),
            initial.config.as_deref().map(Path::new),
        )?;
        let (config_args, unknown) = crate::cli::config::config_to_args(&config, &matches);
        let mut combined = vec![raw_args[0].clone()];
        combined.extend(config_args.into_iter().map(OsString::from));
        combined.extend(raw_args.into_iter().skip(1));
        let mut args = Self::try_parse_from(combined)?;
        args.mcp_servers = config.get("mcp_servers").cloned().unwrap_or_default();
        args.lsp_servers = config.get("lsp_servers").cloned().unwrap_or_default();
        args.llm = crate::cli::config::llm_config(&config)?;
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

    /// Resolves the API key and base URL for `model`, preferring the generic
    /// `--api-key`/`--api-base` over provider specific settings and those over
    /// `api_key`/`base_url` from the `[llm]` config table.
    pub fn credentials_for(&self, model: &str) -> (Option<String>, Option<String>) {
        let provider = model.split_once('/').map(|(provider, _)| provider);
        let is_anthropic =
            provider == Some("anthropic") || (provider.is_none() && model.contains("claude"));
        let is_openai = provider == Some("openai")
            || (provider.is_none()
                && ["gpt-", "o1", "o3", "o4", "chatgpt"]
                    .iter()
                    .any(|prefix| model.starts_with(prefix)));
        let key = self.api_key.clone().or_else(|| {
            if is_anthropic {
                self.anthropic_api_key.clone()
            } else if is_openai {
                self.openai_api_key.clone()
            } else {
                None
            }
        });
        let base = self
            .api_base
            .clone()
            .or_else(|| is_openai.then(|| self.openai_api_base.clone()).flatten());
        (
            key.or_else(|| self.llm.api_key.clone()),
            base.or_else(|| self.llm.base_url.clone()),
        )
    }

    /// The liter-llm client configuration for `model`: the `[llm]` table with
    /// the resolved credentials and `--timeout` applied.
    pub fn llm_config_for(&self, model: &str) -> liter_llm::LlmConfig {
        let (api_key, base_url) = self.credentials_for(model);
        let mut config = self.llm.clone();
        config.api_key = api_key;
        config.base_url = base_url;
        if let Some(secs) = self.timeout.filter(|secs| *secs > 0) {
            config.timeout_secs = Some(secs);
        }
        config
    }

    pub fn selected_model(&self) -> &str {
        if self.opus {
            "opus"
        } else if self.sonnet {
            "sonnet"
        } else if self.haiku {
            "haiku"
        } else if self.four_o {
            "4o"
        } else if self.mini {
            "mini"
        } else if self.deepseek {
            "deepseek"
        } else if self.o1_mini {
            "o1-mini"
        } else {
            &self.model
        }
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
    fn tableau_is_off_unless_enabled() {
        assert!(!Args::try_parse_from(["persuader"]).unwrap().tableau);
        assert!(
            Args::try_parse_from(["persuader", "--tableau", "true"])
                .unwrap()
                .tableau
        );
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
    fn model_shortcut_flags_select_the_expected_alias() {
        let args = Args::try_parse_from(["persuader", "--4o"]).unwrap();
        assert_eq!(args.selected_model(), "4o");
        let args = Args::try_parse_from(["persuader", "--o1-mini"]).unwrap();
        assert_eq!(args.selected_model(), "o1-mini");
    }

    #[test]
    fn provider_credentials_follow_the_model_provider() {
        let args = Args::try_parse_from([
            "persuader",
            "--openai-api-key",
            "sk-openai",
            "--openai-api-base",
            "http://localhost:1234/v1",
            "--anthropic-api-key",
            "sk-ant",
        ])
        .unwrap();
        assert_eq!(
            args.credentials_for("openai/qwen/qwen3-coder-30b"),
            (
                Some("sk-openai".into()),
                Some("http://localhost:1234/v1".into())
            )
        );
        assert_eq!(
            args.credentials_for("anthropic/claude-sonnet-4-5"),
            (Some("sk-ant".into()), None)
        );
        assert_eq!(args.credentials_for("deepseek/deepseek-chat"), (None, None));

        let args = Args::try_parse_from([
            "persuader",
            "--api-key",
            "generic",
            "--openai-api-key",
            "sk-openai",
        ])
        .unwrap();
        assert_eq!(
            args.credentials_for("openai/gpt-4o").0.as_deref(),
            Some("generic")
        );
    }

    #[test]
    fn llm_config_applies_cli_credentials_and_timeout_over_the_llm_table() {
        let mut args = Args::try_parse_from(["persuader"]).unwrap();
        args.llm = liter_llm::LlmConfig {
            api_key: Some("from-file".into()),
            base_url: Some("http://file/v1".into()),
            timeout_secs: Some(60),
            max_retries: Some(3),
            ..Default::default()
        };
        let config = args.llm_config_for("deepseek/deepseek-chat");
        assert_eq!(config.api_key.as_deref(), Some("from-file"));
        assert_eq!(config.base_url.as_deref(), Some("http://file/v1"));
        assert_eq!(config.timeout_secs, Some(60));
        assert_eq!(config.max_retries, Some(3));

        args.api_key = Some("from-cli".into());
        args.api_base = Some("http://cli/v1".into());
        args.timeout = Some(600);
        let config = args.llm_config_for("deepseek/deepseek-chat");
        assert_eq!(config.api_key.as_deref(), Some("from-cli"));
        assert_eq!(config.base_url.as_deref(), Some("http://cli/v1"));
        assert_eq!(config.timeout_secs, Some(600));
    }
}
