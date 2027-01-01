//! Integration tests against locally hosted OpenAI-compatible servers and
//! the IntelliJ MCP server, and (`live_lsp_*`) against the installed
//! language servers; these skip themselves when a server is not installed.
//!
//! They are ignored by default (GitHub cannot reach the servers); run them
//! with `cargo live-test` (alias for
//! `cargo test live_ -- --ignored --nocapture --test-threads=1`). The
//! `.githooks/pre-push` hook runs them before every push.
//! The servers can be overridden with `PERSUADER_LIVE_LMSTUDIO_BASE`,
//! `PERSUADER_LIVE_LEMONADE_BASE`, `PERSUADER_LIVE_MCP_URL` and
//! `PERSUADER_LIVE_MCP_PROJECT` (project opened in the IDE). With
//! `PERSUADER_LIVE_MCP_COMMAND` (the IDE launcher, e.g. `rustrover64.exe`) and optionally
//! `PERSUADER_LIVE_MCP_PORT` the IDE's MCP server is started over stdio instead.
//!
//! The `claude_cli_*` tests run the same scenarios through the Claude Code CLI
//! (`claude-cli/<model>`, the user's Claude subscription); they skip themselves when
//! `claude` is not installed or not signed in. `PERSUADER_LIVE_CLAUDE_CLI_MODEL`
//! picks the model (default `claude-cli/sonnet`).
//!
//! The `live_team_*` tests run team mode with agents on different providers:
//! the lead on LM Studio, Lemonade or the Claude Code CLI, the coder on LM Studio
//! and the reviewer on Lemonade.

use crate::coders::Coder;
use crate::llm::models::ModelSettings;
use crate::llm::{ChatMessage, LlmBackend, ProviderBackend, ToolSpec, claude_cli};
use crate::mcp::{McpManager, McpServerConfig};
use crate::tools::{Question, ToolApprover, ToolExecutor};
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LMSTUDIO_BASE: &str = "http://192.168.178.22:1234/v1";
const LEMONADE_BASE: &str = "http://192.168.178.29:13305/v1";
const MCP_URL: &str = "http://127.0.0.1:64522/stream";
const TOOL: &str = "jetbrains__execute_tool";
const TIMEOUT_SECS: u64 = 600;
const MCP_TIMEOUT_SECS: u64 = 60;
/// IDE tools offered to the models; the full list is too large for small local models.
const IDE_TOOLS: &[&str] = &[
    "jetbrains__read_file",
    "jetbrains__list_directory_tree",
    "jetbrains__search_text",
];

fn base(var: &str, default: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| default.to_string())
}

fn lmstudio() -> String {
    base("PERSUADER_LIVE_LMSTUDIO_BASE", LMSTUDIO_BASE)
}

fn lemonade() -> String {
    base("PERSUADER_LIVE_LEMONADE_BASE", LEMONADE_BASE)
}

fn mcp_url() -> String {
    base("PERSUADER_LIVE_MCP_URL", MCP_URL)
}

/// Project opened in the IDE; defaults to this repository.
fn mcp_project() -> String {
    base("PERSUADER_LIVE_MCP_PROJECT", env!("CARGO_MANIFEST_DIR")).replace('\\', "/")
}

struct AllowTools;

#[async_trait]
impl ToolApprover for AllowTools {
    async fn approve(&self, _question: Question<'_>) -> bool {
        true
    }
}

/// Imitates the JetBrains MCP `execute_tool` with a small project tree.
#[derive(Default)]
struct FakeIde {
    calls: Arc<Mutex<Vec<String>>>,
}

const TREE: &str = "persuader/\n  Cargo.toml\n  README.md\n  src/\n    main.rs (entry point, fn main)\n    llm.rs\n    mcp.rs\n    coders/\n      mod.rs\n";

#[async_trait]
impl ToolExecutor for FakeIde {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: TOOL.into(),
            description: Some(
                "Executes an IDE tool. Example: `list_directory_tree --directoryPath <path> --maxDepth 2` lists the project tree."
                    .into(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {"command": {"type": "string", "description": "Command-line string with tool name and arguments"}},
                "required": ["command"]
            }),
        }]
    }

    fn display_name(&self, exposed_name: &str) -> Option<String> {
        (exposed_name == TOOL).then(|| "jetbrains/execute_tool".to_string())
    }

    async fn call(&self, _exposed_name: &str, args_json: &str) -> Result<String> {
        println!("[tool] {args_json}");
        self.calls.lock().unwrap().push(args_json.to_string());
        Ok(TREE.to_string())
    }

    fn describe(&self) -> String {
        "jetbrains (1 tools)".to_string()
    }
}

/// How the IntelliJ MCP server is reached: over stdio through the IDE's launcher when
/// `PERSUADER_LIVE_MCP_COMMAND` names it (e.g. `rustrover64.exe`, started with
/// `stdioMcpServer`; `PERSUADER_LIVE_MCP_PORT` sets the IDE's MCP port), else over
/// streamable HTTP at `PERSUADER_LIVE_MCP_URL`. Returns the config and a label for messages.
fn ide_server() -> (McpServerConfig, String) {
    match std::env::var("PERSUADER_LIVE_MCP_COMMAND") {
        Ok(command) if !command.trim().is_empty() => {
            let mut env =
                BTreeMap::from([("IJ_MCP_SERVER_PROJECT_PATH".to_string(), mcp_project())]);
            if let Ok(port) = std::env::var("PERSUADER_LIVE_MCP_PORT") {
                env.insert("IJ_MCP_SERVER_PORT".to_string(), port);
            }
            let label = format!("{command} stdioMcpServer");
            (
                McpServerConfig::Stdio {
                    command,
                    args: vec!["stdioMcpServer".to_string()],
                    env,
                    cwd: None,
                },
                label,
            )
        }
        _ => {
            let url = mcp_url();
            (
                McpServerConfig::Http {
                    url: url.clone(),
                    headers: BTreeMap::new(),
                    oauth: None,
                },
                url,
            )
        }
    }
}

/// Connects to the IntelliJ MCP server.
async fn connect_ide() -> McpManager {
    let (server, url) = ide_server();
    let servers = BTreeMap::from([("jetbrains".to_string(), server)]);
    let mut manager = McpManager::new(Duration::from_secs(MCP_TIMEOUT_SECS));
    let warnings = manager.connect(servers, &|_| {}).await;
    assert!(
        warnings.is_empty() && !manager.is_empty(),
        "IntelliJ MCP server at {url} is not reachable: {warnings:?}"
    );
    manager
}

/// The real IntelliJ MCP server, restricted to a few read-only tools.
struct RealIde {
    inner: McpManager,
    calls: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ToolExecutor for RealIde {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        self.inner
            .tool_specs()
            .into_iter()
            .filter(|spec| IDE_TOOLS.contains(&spec.name.as_str()))
            .collect()
    }

    fn display_name(&self, exposed_name: &str) -> Option<String> {
        self.inner.display_name(exposed_name)
    }

    async fn call(&self, exposed_name: &str, args_json: &str) -> Result<String> {
        println!("[ide] {exposed_name} {args_json}");
        self.calls
            .lock()
            .unwrap()
            .push(format!("{exposed_name} {args_json}"));
        if !IDE_TOOLS.contains(&exposed_name) {
            return Err(anyhow!("unknown tool `{exposed_name}`"));
        }
        self.inner.call(exposed_name, args_json).await
    }

    fn describe(&self) -> String {
        self.inner.describe()
    }

    async fn shutdown(&mut self) {
        self.inner.shutdown().await;
    }
}

/// Routes `claude-cli` models to the Claude Code CLI and all others to the local server.
fn backend(api_base: &str) -> ProviderBackend {
    ProviderBackend::new(persuader_models::config::LlmConfig {
        api_key: Some("local".into()),
        base_url: Some(api_base.to_string()),
        timeout_secs: Some(TIMEOUT_SECS),
        ..Default::default()
    })
}

/// The model id: `claude-cli` models as given, local server models behind `openai/`.
fn full_model(model: &str) -> String {
    if claude_cli::is_claude_cli(model) {
        model.to_string()
    } else {
        format!("openai/{model}")
    }
}

/// The model of the `claude_cli_*` tests.
fn claude_cli_model() -> &'static str {
    static MODEL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    MODEL.get_or_init(|| base("PERSUADER_LIVE_CLAUDE_CLI_MODEL", "claude-cli/sonnet"))
}

/// The Claude Code CLI needs no base URL.
fn no_base() -> String {
    String::new()
}

/// True (and prints why) when `model` is a `claude-cli` model and the CLI is not installed or
/// not signed in, so the test skips instead of failing (e.g. in the pre-push hook).
async fn claude_cli_unavailable(model: &str) -> bool {
    if !claude_cli::is_claude_cli(model) {
        return false;
    }
    match claude_cli::check().await {
        Ok(()) => false,
        Err(reason) => {
            println!("skipped: {reason}");
            true
        }
    }
}

fn coder(model: &str, api_base: &str) -> (tempfile::TempDir, Coder, Arc<Mutex<Vec<String>>>) {
    let temp = tempfile::tempdir().unwrap();
    let ide = FakeIde::default();
    let calls = ide.calls.clone();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name(&full_model(model), Some("diff")),
        Box::new(backend(api_base)),
        None,
    );
    coder.auto_commits = false;
    coder.chat_mode = "ask".into();
    coder.stream = true;
    coder.tools.mcp = Some(Box::new(ide));
    coder.tools.approver = Box::new(AllowTools);
    (temp, coder, calls)
}

/// A coder in code mode with search/replace edits and no tools.
fn edit_coder(model: &str, api_base: &str) -> (tempfile::TempDir, Coder) {
    let temp = tempfile::tempdir().unwrap();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name(&full_model(model), Some("diff")),
        Box::new(backend(api_base)),
        None,
    );
    coder.auto_commits = false;
    coder.suggest_shell_commands = false;
    coder.map_tokens = 0;
    coder.stream = true;
    (temp, coder)
}

/// Counts how often the most frequent identical call was made.
fn max_repeats(calls: &[String]) -> usize {
    calls
        .iter()
        .map(|call| calls.iter().filter(|other| *other == call).count())
        .max()
        .unwrap_or(0)
}

/// Plain request/response round trip without tools.
async fn plain_chat(model: &str, api_base: &str) {
    if claude_cli_unavailable(model).await {
        return;
    }
    for stream in [false, true] {
        let response = backend(api_base)
            .send(
                &full_model(model),
                &[ChatMessage::new("user", "Reply with the single word: pong")],
                &[],
                stream,
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("{model} (stream={stream}): {error:#}"));
        println!("[{model} stream={stream}] {:?}", response.text);
        assert!(
            response.text.to_ascii_lowercase().contains("pong"),
            "{model} (stream={stream}) answered {:?}",
            response.text
        );
    }
}

/// Two chat turns with tool use: the tool must not be called in a loop and
/// the follow-up question must be answered from the earlier tool result.
async fn tool_conversation(model: &str, api_base: &str) {
    if claude_cli_unavailable(model).await {
        return;
    }
    let (_temp, mut coder, calls) = coder(model, api_base);
    let first = coder
        .send("Use the IDE tool once to list the directory tree of the project at C:/Users/sir_v/RustroverProjects/persuader with maxDepth 2, then summarize the structure in one sentence.")
        .await
        .unwrap_or_else(|error| panic!("{model} turn 1: {error:#}"));
    println!("\n[{model} turn 1] {first}");
    let after_first = calls.lock().unwrap().clone();
    assert!(!after_first.is_empty(), "{model} did not call the tool");
    assert!(
        max_repeats(&after_first) <= 2,
        "{model} repeated the same tool call: {after_first:?}"
    );
    assert!(
        !first.trim().is_empty(),
        "{model} gave no answer after the tool call"
    );

    let second = coder
        .send("Which file in src is the entry point? Answer from the directory tree you already have.")
        .await
        .unwrap_or_else(|error| panic!("{model} turn 2: {error:#}"));
    println!("\n[{model} turn 2] {second}");
    let all = calls.lock().unwrap().clone();
    assert!(
        all.len() <= after_first.len() + 1,
        "{model} called the tool again although the result was known: {all:?}"
    );
    assert!(second.contains("main.rs"), "{model} answered {second:?}");
}

/// With a tool budget of one call the model must still finish with a text
/// answer instead of failing.
async fn tool_limit(model: &str, api_base: &str) {
    if claude_cli_unavailable(model).await {
        return;
    }
    let (_temp, mut coder, calls) = coder(model, api_base);
    coder.max_tool_calls = 1;
    let answer = coder
        .send("List the project tree of C:/Users/sir_v/RustroverProjects/persuader with the IDE tool (maxDepth 2), then list src/coders with maxDepth 1 as a separate call, and describe both.")
        .await
        .unwrap_or_else(|error| panic!("{model}: {error:#}"));
    println!("\n[{model} limit] {answer}");
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert!(!answer.trim().is_empty());
}

/// The model must create a new file with the requested content.
async fn create_file(model: &str, api_base: &str) {
    if claude_cli_unavailable(model).await {
        return;
    }
    let (temp, mut coder) = edit_coder(model, api_base);
    let path = temp.path().join("greeting.py");
    let answer = coder
        .send("Create a new file greeting.py containing a Python function `greet(name)` that returns the string \"Hello, \" + name. Do not create any other file.")
        .await
        .unwrap_or_else(|error| panic!("{model}: {error:#}"));
    println!("\n[{model} create] {answer}");
    let content = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{model} did not create greeting.py ({error}): {answer}"));
    assert!(content.contains("def greet"), "{model} wrote {content:?}");
    assert!(content.contains("Hello, "), "{model} wrote {content:?}");
}

/// The model must edit an existing file without losing its content.
async fn edit_file(model: &str, api_base: &str) {
    if claude_cli_unavailable(model).await {
        return;
    }
    let (temp, mut coder) = edit_coder(model, api_base);
    let path = temp.path().join("calc.py");
    fs::write(&path, "def add(a, b):\n    return a + b\n").unwrap();
    coder.add_file(&path, false);
    let answer = coder
        .send("In calc.py, add a function `subtract(a, b)` that returns a - b below `add`. Keep `add` unchanged.")
        .await
        .unwrap_or_else(|error| panic!("{model}: {error:#}"));
    println!("\n[{model} edit] {answer}");
    let content = fs::read_to_string(&path).unwrap();
    assert!(
        content.contains("def subtract"),
        "{model} wrote {content:?}"
    );
    assert!(content.contains("a - b"), "{model} wrote {content:?}");
    assert!(
        content.contains("def add(a, b):") && content.contains("return a + b"),
        "{model} broke the existing code: {content:?}"
    );
}

/// With the edit format `tools` the model must find, read and edit a file that is not in the
/// chat and create another one, all by tool calls.
async fn edit_with_tools(model: &str, api_base: &str) {
    if claude_cli_unavailable(model).await {
        return;
    }
    let (temp, mut coder) = edit_coder(model, api_base);
    coder.model = ModelSettings::from_name(&full_model(model), Some(crate::prompts::TOOLS_FORMAT));
    coder.agent_tools = true;
    coder.tools.approver = Box::new(AllowTools);
    let path = temp.path().join("calc.py");
    fs::write(&path, "def add(a, b):\n    return a + b\n").unwrap();
    let answer = coder
        .send("Add a function `subtract(a, b)` that returns a - b to calc.py and keep `add` unchanged. Then create greeting.py with a function `greet(name)` that returns \"Hello, \" + name.")
        .await
        .unwrap_or_else(|error| panic!("{model}: {error:#}"));
    println!("\n[{model} tools] {answer}\n{:?}", coder.notices);
    let calc = fs::read_to_string(&path).unwrap();
    assert!(
        calc.contains("def subtract") && calc.contains("return a + b"),
        "{model} wrote {calc:?}"
    );
    let greeting = fs::read_to_string(temp.path().join("greeting.py"))
        .unwrap_or_else(|error| panic!("{model} did not create greeting.py ({error}): {answer}"));
    assert!(greeting.contains("def greet"), "{model} wrote {greeting:?}");
}

/// Package version in the `Cargo.toml` of the project opened in the IDE, which can be another
/// checkout than the one under test; this crate's version when it cannot be read.
fn project_version() -> String {
    fs::read_to_string(std::path::Path::new(&mcp_project()).join("Cargo.toml"))
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.trim().strip_prefix("version"))
                .and_then(|rest| rest.trim().strip_prefix('='))
                .map(|value| value.trim().trim_matches('"').to_string())
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// The model must answer a question using the real IntelliJ MCP tools.
async fn intellij_tools(model: &str, api_base: &str) {
    if claude_cli_unavailable(model).await {
        return;
    }
    let (_temp, mut coder, _) = coder(model, api_base);
    let calls = Arc::new(Mutex::new(Vec::new()));
    coder.tools.mcp = Some(Box::new(RealIde {
        inner: connect_ide().await,
        calls: calls.clone(),
    }));
    let project = mcp_project();
    let answer = coder
        .send(&format!(
            "Use the tool jetbrains__read_file with file_path \"Cargo.toml\" and projectPath \"{project}\" to read the file. Then answer: which version does the package have? Reply with the version number."
        ))
        .await;
    coder.tools.shutdown().await;
    let answer = answer.unwrap_or_else(|error| panic!("{model}: {error:#}"));
    println!("\n[{model} intellij] {answer}");
    let calls = calls.lock().unwrap().clone();
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("jetbrains__read_file")),
        "{model} did not use the IDE tool: {calls:?}"
    );
    let expected = project_version();
    assert!(
        answer.contains(&expected),
        "{model} answered {answer:?}, expected {expected}"
    );
}

/// The IntelliJ MCP server lists its tools and executes them (no LLM involved).
#[tokio::test]
#[ignore = "needs the IntelliJ MCP server"]
async fn live_intellij_mcp_tools() {
    let mut ide = connect_ide().await;
    let names: Vec<String> = ide.tool_specs().into_iter().map(|spec| spec.name).collect();
    for tool in IDE_TOOLS {
        assert!(
            names.iter().any(|name| name == tool),
            "{tool} missing in {names:?}"
        );
    }
    let project = mcp_project();
    let file = ide
        .call(
            "jetbrains__read_file",
            &serde_json::json!({"file_path": "Cargo.toml", "projectPath": project}).to_string(),
        )
        .await;
    let tree = ide
        .call(
            "jetbrains__list_directory_tree",
            &serde_json::json!({"directoryPath": "src", "maxDepth": 2, "projectPath": project})
                .to_string(),
        )
        .await;
    ide.shutdown().await;
    let file = file.unwrap();
    println!(
        "[read_file] {}",
        file.lines().take(3).collect::<Vec<_>>().join(" | ")
    );
    assert!(
        file.contains("name = \"Persuader\""),
        "read_file returned {file:?}"
    );
    let tree = tree.unwrap();
    println!("[list_directory_tree] {tree}");
    assert!(
        tree.contains("main.rs"),
        "list_directory_tree returned {tree:?}"
    );
}

macro_rules! live_tests {
    ($module:ident, $model:expr, $base:expr) => {
        mod $module {
            use super::*;

            #[tokio::test]
            #[ignore = "needs the local LLM server"]
            async fn live_plain_chat() {
                plain_chat($model, &$base()).await;
            }

            #[tokio::test]
            #[ignore = "needs the local LLM server"]
            async fn live_tool_conversation() {
                tool_conversation($model, &$base()).await;
            }

            #[tokio::test]
            #[ignore = "needs the local LLM server"]
            async fn live_tool_limit() {
                tool_limit($model, &$base()).await;
            }

            #[tokio::test]
            #[ignore = "needs the local LLM server"]
            async fn live_create_file() {
                create_file($model, &$base()).await;
            }

            #[tokio::test]
            #[ignore = "needs the local LLM server"]
            async fn live_edit_file() {
                edit_file($model, &$base()).await;
            }

            #[tokio::test]
            #[ignore = "needs the local LLM server"]
            async fn live_edit_with_tools() {
                edit_with_tools($model, &$base()).await;
            }

            #[tokio::test]
            #[ignore = "needs the local LLM server and the IntelliJ MCP server"]
            async fn live_intellij_tools() {
                intellij_tools($model, &$base()).await;
            }
        }
    };
}

live_tests!(lmstudio_muse_glimmer, "meta/muse-glimmer", lmstudio);
live_tests!(
    lmstudio_qwen25_coder_14b,
    "qwen2.5-coder-14b-instruct",
    lmstudio
);
live_tests!(
    lemonade_qwen38_dflash2_27b,
    "qwen3.8-dflash2-27b-FLM",
    lemonade
);
live_tests!(claude_code_cli, claude_cli_model(), no_base);

/// Records the team's tool calls and prints what the agents write.
#[derive(Default)]
struct TeamRecorder {
    asks: Mutex<Vec<String>>,
}

impl crate::coders::CoderObserver for TeamRecorder {
    fn text(&self, chunk: &str) {
        print!("{chunk}");
    }

    fn thought(&self, chunk: &str) {
        print!("{chunk}");
    }

    fn tool_call(&self, call: &crate::llm::ToolCallRequest, title: &str) {
        println!("\n[tool call] {title} {}", call.arguments);
        if call.name == crate::team::TOOL
            && let Ok(args) = serde_json::from_str::<serde_json::Value>(&call.arguments)
            && let Some(agent) = args.get("agent").and_then(|agent| agent.as_str())
        {
            self.asks.lock().unwrap().push(agent.to_string());
        }
    }
}

/// Provider settings of a team member on a local server.
fn member_llm(api_base: &str) -> serde_json::Value {
    serde_json::json!({"api_key": "local", "base_url": api_base, "timeout_secs": TIMEOUT_SECS})
}

/// Team mode with agents on different providers: the lead (`model` on
/// `api_base`) must have the coder (LM Studio) create a file and the reviewer
/// (Lemonade, ask mode) check it, then answer.
async fn team_mixed_providers(model: &str, api_base: &str) {
    if claude_cli_unavailable(model).await {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut lead = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name(&full_model(model), Some("diff")),
        Box::new(backend(api_base)),
        None,
    );
    lead.auto_commits = false;
    lead.suggest_shell_commands = false;
    lead.map_tokens = 0;
    lead.stream = true;
    lead.max_tool_calls = 6;
    lead.tools.approver = Box::new(AllowTools);
    let recorder = Arc::new(TeamRecorder::default());
    lead.observer = Some(recorder.clone());
    let config = crate::team::TeamConfig::parse(&serde_json::json!({
        "lead": {
            "prompt": "Never write code yourself. First ask the coder to implement the request, then ask the reviewer to check the file the coder wrote (pass it in `files`), then answer the user in one or two sentences."
        },
        "agents": {
            "coder": {
                "description": "Writes and edits code files",
                "prompt": "You implement exactly what is requested by creating or editing files.",
                "model": full_model("qwen2.5-coder-14b-instruct"),
                "llm": member_llm(&lmstudio()),
            },
            "reviewer": {
                "description": "Reviews code files for bugs, without editing",
                "prompt": "You review the given files for bugs and answer with a short verdict.",
                "mode": "ask",
                "model": full_model("qwen3.8-dflash2-27b-FLM"),
                "llm": member_llm(&lemonade()),
            },
        },
    }))
    .unwrap();
    let args = <crate::cli::args::Args as clap::Parser>::try_parse_from([
        "persuader",
        "--map-tokens",
        "0",
        "--auto-commits",
        "false",
        "--timeout",
        &TIMEOUT_SECS.to_string(),
    ])
    .unwrap();
    let llm = persuader_models::config::LlmConfig::default();
    crate::team::setup(
        &mut lead,
        &config,
        &crate::team::Defaults {
            args: &args,
            llm: &llm,
            probe_context_window: false,
            notify: &|_| {},
            backend: &crate::team::provider_backend,
        },
    )
    .await;

    let answer = lead
        .send("Create a new file calc.py with a Python function `add(a, b)` that returns a + b, and have it reviewed.")
        .await
        .unwrap_or_else(|error| panic!("{model}: {error:#}"));
    println!("\n[{model} team] {answer}");
    let asks = recorder.asks.lock().unwrap().clone();
    assert!(
        asks.iter().any(|agent| agent == "coder"),
        "{model} did not ask the coder: {asks:?}"
    );
    assert!(
        asks.iter().any(|agent| agent == "reviewer"),
        "{model} did not ask the reviewer: {asks:?}"
    );
    let content = fs::read_to_string(temp.path().join("calc.py"))
        .unwrap_or_else(|error| panic!("the coder did not create calc.py ({error}): {answer}"));
    assert!(content.contains("def add"), "the coder wrote {content:?}");
    assert!(!answer.trim().is_empty(), "{model} gave no final answer");
}

#[tokio::test]
#[ignore = "needs LM Studio and Lemonade"]
async fn live_team_lead_lmstudio() {
    team_mixed_providers("qwen/qwen3-coder-30b", &lmstudio()).await;
}

#[tokio::test]
#[ignore = "needs LM Studio and Lemonade"]
async fn live_team_lead_lemonade() {
    team_mixed_providers("qwen3.8-dflash2-27b-FLM", &lemonade()).await;
}

#[tokio::test]
#[ignore = "needs the Claude Code CLI, LM Studio and Lemonade"]
async fn live_team_lead_claude_cli() {
    team_mixed_providers(claude_cli_model(), &no_base()).await;
}

/// Edits `file` (relative to `root`) from `before` to `after` and returns the
/// errors the installed language server reports as new. `None` when no
/// server for the file is installed.
async fn lsp_new_errors(
    root: &std::path::Path,
    file: &str,
    before: &str,
    after: &str,
) -> Option<(crate::lsp::LspManager, Vec<crate::lsp::Diagnostic>)> {
    use crate::lsp::{LspManager, config::builtin_servers};
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, before).unwrap();
    let manager = LspManager::new(root, builtin_servers(), Duration::from_secs(120));
    let baseline = manager.baseline(std::slice::from_ref(&path)).await;
    let notices = manager.take_notices();
    if !notices.is_empty() {
        eprintln!("skipped: {notices:?}");
        return None;
    }
    fs::write(&path, after).unwrap();
    let errors = manager
        .new_errors(std::slice::from_ref(&path), &baseline)
        .await;
    eprintln!("{}", manager.format_diagnostics(&errors, 20));
    Some((manager, errors))
}

#[tokio::test]
#[ignore = "needs rust-analyzer"]
async fn live_lsp_rust_analyzer_reports_new_errors_and_definitions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let before = "fn helper() -> u32 { 1 }\n\nfn main() {\n    println!(\"{}\", helper());\n}\n";
    let after = "fn helper() -> u32 { 1 }\n\nfn main() {\n    let text: String = helper();\n    println!(\"{text}\");\n}\n";
    let Some((manager, errors)) = lsp_new_errors(root, "src/main.rs", before, after).await else {
        return;
    };
    assert!(
        errors
            .iter()
            .any(|error| error.line == 3 && error.code.as_deref() == Some("E0308")),
        "{errors:?}"
    );
    let (result, _) = manager
        .position_request(
            "textDocument/definition",
            &root.join("src/main.rs"),
            4,
            Some("helper"),
            None,
            serde_json::json!({}),
        )
        .await
        .unwrap();
    assert_eq!(
        manager.format_locations(&result),
        "src/main.rs:1:4: fn helper() -> u32 { 1 }"
    );
    manager.shutdown().await;
}

#[tokio::test]
#[ignore = "needs typescript-language-server"]
async fn live_lsp_typescript_reports_new_errors_and_references() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("tsconfig.json"),
        "{\"compilerOptions\": {\"strict\": true}}\n",
    )
    .unwrap();
    let before =
        "export function twice(n: number): number {\n  return n * 2;\n}\nconst a = twice(1);\n";
    let after = "export function twice(n: number): number {\n  return n * 2;\n}\nconst a: string = twice(1);\n";
    let Some((manager, errors)) = lsp_new_errors(root, "src/a.ts", before, after).await else {
        return;
    };
    assert!(
        errors
            .iter()
            .any(|error| error.line == 3 && error.code.as_deref() == Some("2322")),
        "{errors:?}"
    );
    let (result, _) = manager
        .position_request(
            "textDocument/references",
            &root.join("src/a.ts"),
            1,
            Some("twice"),
            None,
            serde_json::json!({"context": {"includeDeclaration": true}}),
        )
        .await
        .unwrap();
    assert_eq!(manager.format_locations(&result).lines().count(), 2);
    manager.shutdown().await;
}

#[tokio::test]
#[ignore = "needs pyright"]
async fn live_lsp_pyright_reports_new_errors() {
    let temp = tempfile::tempdir().unwrap();
    let before = "def twice(n: int) -> int:\n    return n * 2\n";
    let after = "def twice(n: int) -> int:\n    return n * 2\n\nvalue: str = twice(1)\n";
    let Some((manager, errors)) = lsp_new_errors(temp.path(), "a.py", before, after).await else {
        return;
    };
    assert!(errors.iter().any(|error| error.line == 3), "{errors:?}");
    manager.shutdown().await;
}
