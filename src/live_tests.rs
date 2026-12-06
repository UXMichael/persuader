//! Integration tests against locally hosted OpenAI-compatible servers.
//!
//! They are ignored by default; run them with
//! `cargo test live_ -- --ignored --nocapture --test-threads=1`.
//! The servers can be overridden with `PERSUADER_LIVE_LMSTUDIO_BASE` and
//! `PERSUADER_LIVE_LEMONADE_BASE`.

use crate::coders::{Coder, ToolApprover};
use crate::llm::{ChatMessage, LiterBackend, LlmBackend, ToolSpec};
use crate::mcp::ToolExecutor;
use crate::models::ModelSettings;
use anyhow::Result;
use async_trait::async_trait;
use std::sync::{Arc, Mutex};

const LMSTUDIO_BASE: &str = "http://192.168.178.22:1234/v1";
const LEMONADE_BASE: &str = "http://192.168.178.29:13305/v1";
const TOOL: &str = "jetbrains__execute_tool";
const TIMEOUT_SECS: u64 = 600;

fn base(var: &str, default: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| default.to_string())
}

fn lmstudio() -> String {
    base("PERSUADER_LIVE_LMSTUDIO_BASE", LMSTUDIO_BASE)
}

fn lemonade() -> String {
    base("PERSUADER_LIVE_LEMONADE_BASE", LEMONADE_BASE)
}

struct AllowTools;

impl ToolApprover for AllowTools {
    fn approve(&self, _server_tool: &str, _args: &str) -> bool {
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

fn backend(api_base: &str) -> LiterBackend {
    LiterBackend::new(Some("local".into()), Some(api_base.to_string())).with_timeout(TIMEOUT_SECS)
}

fn coder(model: &str, api_base: &str) -> (tempfile::TempDir, Coder, Arc<Mutex<Vec<String>>>) {
    let temp = tempfile::tempdir().unwrap();
    let ide = FakeIde::default();
    let calls = ide.calls.clone();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name(&format!("openai/{model}"), None, Some("diff")),
        Box::new(backend(api_base)),
        None,
    );
    coder.auto_commits = false;
    coder.chat_mode = "ask".into();
    coder.stream = true;
    coder.mcp = Some(Box::new(ide));
    coder.tool_approver = Box::new(AllowTools);
    (temp, coder, calls)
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
    for stream in [false, true] {
        let response = backend(api_base)
            .send(
                &format!("openai/{model}"),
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
    assert!(!first.trim().is_empty(), "{model} gave no answer after the tool call");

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
        }
    };
}

live_tests!(lmstudio_muse_glimmer, "meta/muse-glimmer", lmstudio);
live_tests!(lmstudio_qwen25_coder_14b, "qwen2.5-coder-14b-instruct", lmstudio);
live_tests!(lemonade_qwen38_dflash2_27b, "qwen3.8-dflash2-27b-FLM", lemonade);
