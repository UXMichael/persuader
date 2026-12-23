//! Claude through the Claude Code CLI (`claude`), as a provider outside liter-llm.
//!
//! Anthropic does not allow third-party tools to use the OAuth token of a Claude subscription
//! (Pro/Max) for their own API requests. Running the unmodified `claude` binary, signed in by the
//! user, is allowed. So for models named `claude-cli` or `claude-cli/<model>` persuader starts
//! `claude -p` for every request and reads its `stream-json` output; the usage counts against the
//! user's subscription and no API key is needed.
//!
//! Claude Code is only the transport here: its built-in tools, MCP servers, slash commands and
//! session files are switched off, the process runs in the temp directory (so no project
//! `CLAUDE.md` is loaded) and `ANTHROPIC_API_KEY` is removed from its environment (otherwise it
//! would bill the key instead of the subscription). `claude -p` takes one prompt, not a message
//! list, so the conversation is rendered as text: persuader's system messages and tool list go
//! into `<instructions>`, the rest into `<conversation>`. The model writes tool calls as
//! `<tool_call>` blocks, which the Coder already parses (`extract_text_tool_calls`), so tool calls
//! keep going through persuader's own approval.
//!
//! Everything is sent on stdin; only a short system prompt is a command line argument, which
//! keeps the command line below the Windows limit.

use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::{ChatMessage, LlmBackend, LlmResponse, ToolSpec, llm_error};
use crate::prompts;
use persuader_models::price::Tokens;

/// Provider name of the Claude Code CLI: `claude-cli` or `claude-cli/<model>`.
pub const PROVIDER: &str = "claude-cli";
/// The executable, looked up on `PATH` (`claude.exe`/`claude.cmd` on Windows).
const EXECUTABLE: &str = "claude";
const LOGIN_HINT: &str =
    "Run `claude` once and sign in with your Claude account (/login), then try again.";

/// Whether `model` is served by the Claude Code CLI.
pub fn is_claude_cli(model: &str) -> bool {
    let model = model.trim();
    model.eq_ignore_ascii_case(PROVIDER)
        || model
            .get(..PROVIDER.len() + 1)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("claude-cli/"))
}

/// The model passed to `claude --model` (an alias like `sonnet` or a full model name), or `None`
/// for the CLI's default model.
pub fn cli_model(model: &str) -> Option<&str> {
    model
        .trim()
        .split_once('/')
        .map(|(_, name)| name.trim())
        .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("default"))
}

fn executable() -> Result<PathBuf> {
    which::which(EXECUTABLE).map_err(|_| {
        anyhow!(
            "The Claude Code CLI (`{EXECUTABLE}`) was not found on PATH. Install it \
             (https://code.claude.com/docs/en/setup) and sign in, or choose another model."
        )
    })
}

/// Startup check for the `claude-cli` provider: the CLI is installed, starts and is signed in.
pub async fn check() -> Result<(), String> {
    let program = executable().map_err(|error| error.to_string())?;
    // `claude auth status` prints JSON; versions without it are not treated as an error.
    let status = tokio::process::Command::new(&program)
        .args(["auth", "status"])
        .env_remove("ANTHROPIC_API_KEY")
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|error| format!("Could not start the Claude Code CLI: {error}"))?;
    if signed_out(&status.stdout) {
        return Err(format!(
            "The Claude Code CLI is not signed in. {LOGIN_HINT}"
        ));
    }
    Ok(())
}

/// Whether the output of `claude auth status` says that nobody is signed in.
fn signed_out(status: &[u8]) -> bool {
    serde_json::from_slice::<Value>(status)
        .is_ok_and(|status| status.get("loggedIn") == Some(&Value::Bool(false)))
}

/// Sends requests through `claude -p`.
#[derive(Debug, Default)]
pub struct ClaudeCliBackend;

/// The command line arguments for one request.
pub fn arguments(model: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--tools",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--max-turns",
        "1",
        "--system-prompt",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    // One line: Rust refuses line breaks in arguments for `claude.cmd` (npm install on Windows).
    let system = prompts::CLAUDE_CLI_SYSTEM
        .text()
        .split_whitespace()
        .collect::<Vec<_>>();
    args.push(system.join(" "));
    if let Some(name) = cli_model(model) {
        args.push("--model".to_string());
        args.push(name.to_string());
    }
    args
}

/// One tool as text for the tool list.
fn describe_tool(tool: &ToolSpec) -> String {
    let mut text = format!("- {}", tool.name);
    if let Some(description) = tool.description.as_deref().map(str::trim)
        && !description.is_empty()
    {
        text.push_str(": ");
        text.push_str(description);
    }
    text.push_str("\n  Arguments: ");
    text.push_str(&tool.parameters.to_string());
    text
}

fn tool_call_block(name: &str, arguments: &str) -> String {
    let arguments = serde_json::from_str::<Value>(arguments)
        .unwrap_or_else(|_| Value::String(arguments.to_string()));
    let call = serde_json::json!({"name": name, "arguments": arguments});
    format!("<tool_call>\n{call}\n</tool_call>")
}

/// Renders the messages (and tools) as the single prompt for `claude -p`.
pub fn render_prompt(messages: &[ChatMessage], tools: &[ToolSpec]) -> String {
    let mut instructions = messages
        .iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !tools.is_empty() {
        let list = tools
            .iter()
            .map(describe_tool)
            .collect::<Vec<_>>()
            .join("\n");
        if !instructions.is_empty() {
            instructions.push_str("\n\n");
        }
        instructions.push_str(
            prompts::CLAUDE_CLI_TOOLS
                .text()
                .trim_end()
                .replace("{tools}", &list)
                .as_str(),
        );
    }
    let mut tool_names = std::collections::HashMap::new();
    let mut conversation = String::new();
    for message in messages.iter().filter(|message| message.role != "system") {
        let body = match message.role.as_str() {
            "tool" => {
                let id = message.tool_call_id.as_deref().unwrap_or_default();
                let name = tool_names.get(id).map_or("tool", |name: &&str| *name);
                conversation.push_str(&format!("<message role=\"tool\" name=\"{name}\">\n"));
                message.content.trim_end().to_string()
            }
            role => {
                conversation.push_str(&format!("<message role=\"{role}\">\n"));
                let mut body = message.content.trim_end().to_string();
                for call in &message.tool_calls {
                    tool_names.insert(call.id.as_str(), call.name.as_str());
                    if !body.is_empty() {
                        body.push_str("\n\n");
                    }
                    body.push_str(&tool_call_block(&call.name, &call.arguments));
                }
                body
            }
        };
        conversation.push_str(&body);
        conversation.push_str("\n</message>\n\n");
    }
    let mut prompt = String::new();
    if !instructions.is_empty() {
        prompt.push_str(&format!(
            "<instructions>\n{instructions}\n</instructions>\n\n"
        ));
    }
    prompt.push_str(&format!(
        "<conversation>\n{}</conversation>\n",
        conversation.trim_end_matches('\n').to_string() + "\n"
    ));
    prompt
}

/// The state of one `stream-json` run.
#[derive(Debug, Default)]
pub struct StreamState {
    /// Text streamed so far (partial message deltas).
    pub streamed: String,
    /// Text of the last complete assistant message.
    pub message: Option<String>,
    /// The final `result` event.
    pub result: Option<Value>,
    pub truncated: bool,
}

impl StreamState {
    /// Handles one output line; returns streamed text for the user.
    pub fn line(&mut self, line: &str) -> Option<String> {
        let event = serde_json::from_str::<Value>(line.trim()).ok()?;
        match event.get("type").and_then(Value::as_str)? {
            "stream_event" => {
                let inner = event.get("event")?;
                if inner.get("type").and_then(Value::as_str) == Some("content_block_delta")
                    && let Some(delta) = inner.get("delta")
                    && delta.get("type").and_then(Value::as_str) == Some("text_delta")
                {
                    let text = delta.get("text").and_then(Value::as_str)?.to_string();
                    self.streamed.push_str(&text);
                    return Some(text);
                }
                None
            }
            "assistant" => {
                let message = event.get("message")?;
                if message.get("stop_reason").and_then(Value::as_str) == Some("max_tokens") {
                    self.truncated = true;
                }
                let text = message
                    .get("content")
                    .and_then(Value::as_array)
                    .map(|blocks| {
                        blocks
                            .iter()
                            .filter(|block| {
                                block.get("type").and_then(Value::as_str) == Some("text")
                            })
                            .filter_map(|block| block.get("text").and_then(Value::as_str))
                            .collect::<String>()
                    })
                    .unwrap_or_default();
                self.message = Some(text);
                None
            }
            "result" => {
                self.result = Some(event);
                None
            }
            _ => None,
        }
    }

    /// The response, or the error the CLI reported.
    pub fn finish(self) -> Result<LlmResponse> {
        let result = self
            .result
            .ok_or_else(|| anyhow!("the Claude Code CLI ended without a result"))?;
        let result_text = result.get("result").and_then(Value::as_str);
        if result.get("is_error").and_then(Value::as_bool) == Some(true)
            || result
                .get("subtype")
                .and_then(Value::as_str)
                .is_some_and(|subtype| subtype.starts_with("error"))
        {
            let message = result_text
                .or(self.message.as_deref())
                .filter(|text| !text.trim().is_empty())
                .unwrap_or("unknown error");
            let lower = message.to_ascii_lowercase();
            if lower.contains("authentication")
                || lower.contains("not signed in")
                || lower.contains("/login")
                || lower.contains("api key")
            {
                return Err(llm_error(
                    "Claude Code CLI request failed",
                    format!("{message}\n{LOGIN_HINT}"),
                ));
            }
            return Err(llm_error("Claude Code CLI request failed", message));
        }
        let text = result_text
            .map(str::to_string)
            .or(self.message)
            .unwrap_or(self.streamed);
        let usage = result.get("usage");
        let count = |key: &str| {
            usage
                .and_then(|usage| usage.get(key))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        let truncated = self.truncated
            || result.get("stop_reason").and_then(Value::as_str) == Some("max_tokens");
        Ok(LlmResponse {
            text,
            tokens: Tokens {
                input: count("input_tokens")
                    + count("cache_creation_input_tokens")
                    + count("cache_read_input_tokens"),
                output: count("output_tokens"),
                cache_read: count("cache_read_input_tokens"),
                cache_write: count("cache_creation_input_tokens"),
            },
            price: None,
            tool_calls: Vec::new(),
            truncated,
        })
    }
}

#[async_trait]
impl LlmBackend for ClaudeCliBackend {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        stream: bool,
        mut on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        let program = executable()?;
        let prompt = render_prompt(messages, tools);
        let mut child = tokio::process::Command::new(&program)
            .args(arguments(model))
            .current_dir(std::env::temp_dir())
            .env_remove("ANTHROPIC_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("could not start {}", program.display()))?;
        let mut stdin = child
            .stdin
            .take()
            .context("no stdin for the Claude Code CLI")?;
        let stdout = child
            .stdout
            .take()
            .context("no stdout for the Claude Code CLI")?;
        let mut stderr = child
            .stderr
            .take()
            .context("no stderr for the Claude Code CLI")?;
        // Write and read concurrently: a large prompt could otherwise fill both pipes.
        let writer = async move {
            stdin.write_all(prompt.as_bytes()).await?;
            stdin.shutdown().await
        };
        let reader = async {
            let mut state = StreamState::default();
            let mut lines = BufReader::new(stdout).lines();
            while let Some(line) = lines.next_line().await? {
                if let Some(text) = state.line(&line)
                    && stream
                    && let Some(on_chunk) = on_chunk.as_mut()
                {
                    on_chunk(text);
                }
            }
            Ok::<_, std::io::Error>(state)
        };
        let errors = async {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text).await;
            text
        };
        let (written, state, errors) = tokio::join!(writer, reader, errors);
        let status = child.wait().await.context("the Claude Code CLI failed")?;
        let state = state.context("could not read the Claude Code CLI output")?;
        if state.result.is_none() {
            let detail = errors.trim();
            let detail = if detail.is_empty() {
                written
                    .err()
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| format!("exit status {status}"))
            } else {
                detail.to_string()
            };
            bail!("the Claude Code CLI failed: {detail}");
        }
        state.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCallRequest;

    #[test]
    fn reads_the_auth_status() {
        assert!(signed_out(br#"{"loggedIn": false, "authMethod": "none"}"#));
        assert!(!signed_out(
            br#"{"loggedIn": true, "authMethod": "claude.ai"}"#
        ));
        assert!(!signed_out(b"unknown command"));
    }

    #[test]
    fn recognizes_claude_cli_models() {
        assert!(is_claude_cli("claude-cli"));
        assert!(is_claude_cli("Claude-CLI/sonnet"));
        assert!(is_claude_cli(" claude-cli/claude-opus-4-7 "));
        assert!(!is_claude_cli("anthropic/claude-sonnet-4-6"));
        assert!(!is_claude_cli("claude-cli-foo"));
        assert_eq!(cli_model("claude-cli/sonnet"), Some("sonnet"));
        assert_eq!(cli_model("claude-cli"), None);
        assert_eq!(cli_model("claude-cli/default"), None);
    }

    #[test]
    fn arguments_disable_claude_code_tools_and_pick_the_model() {
        let args = arguments("claude-cli/opus");
        let tools = args.iter().position(|arg| arg == "--tools").unwrap();
        assert_eq!(args[tools + 1], "");
        assert!(args.contains(&"--strict-mcp-config".to_string()));
        assert!(args.contains(&"--no-session-persistence".to_string()));
        let model = args.iter().position(|arg| arg == "--model").unwrap();
        assert_eq!(args[model + 1], "opus");
        assert!(!arguments("claude-cli").contains(&"--model".to_string()));
        let system = args
            .iter()
            .position(|arg| arg == "--system-prompt")
            .unwrap();
        assert!(!args[system + 1].contains('\n'));
    }

    #[test]
    fn renders_instructions_conversation_and_tool_exchanges() {
        let messages = vec![
            ChatMessage::new("system", "Be brief."),
            ChatMessage::new("user", "List files"),
            ChatMessage::assistant_tool_calls(
                "Looking.",
                vec![ToolCallRequest {
                    id: "call_0".into(),
                    name: "fs__list".into(),
                    arguments: r#"{"path":"."}"#.into(),
                }],
            ),
            ChatMessage::tool_result("call_0", "a.rs\nb.rs"),
        ];
        let tools = vec![ToolSpec {
            name: "fs__list".into(),
            description: Some("Lists a directory".into()),
            parameters: serde_json::json!({"type": "object"}),
        }];
        let prompt = render_prompt(&messages, &tools);
        assert!(prompt.starts_with("<instructions>\nBe brief.\n\n# Tools"));
        assert!(
            prompt.contains("- fs__list: Lists a directory\n  Arguments: {\"type\":\"object\"}")
        );
        assert!(prompt.contains("<message role=\"user\">\nList files\n</message>"));
        assert!(prompt.contains(
            "Looking.\n\n<tool_call>\n{\"arguments\":{\"path\":\".\"},\"name\":\"fs__list\"}\n</tool_call>"
        ) || prompt.contains(
            "Looking.\n\n<tool_call>\n{\"name\":\"fs__list\",\"arguments\":{\"path\":\".\"}}\n</tool_call>"
        ));
        assert!(
            prompt.contains("<message role=\"tool\" name=\"fs__list\">\na.rs\nb.rs\n</message>")
        );
        assert!(prompt.trim_end().ends_with("</conversation>"));
        assert!(!prompt.contains("{tools}"));
    }

    #[test]
    fn renders_without_instructions_or_tools() {
        let prompt = render_prompt(&[ChatMessage::new("user", "hi")], &[]);
        assert_eq!(
            prompt,
            "<conversation>\n<message role=\"user\">\nhi\n</message>\n</conversation>\n"
        );
    }

    #[test]
    fn parses_stream_json_output() {
        let mut state = StreamState::default();
        let lines = [
            r#"{"type":"system","subtype":"init","tools":[]}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello"}],"stop_reason":"end_turn"}}"#,
            "not json",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Hello","usage":{"input_tokens":10,"cache_read_input_tokens":5,"cache_creation_input_tokens":1,"output_tokens":2}}"#,
        ];
        let chunks: Vec<String> = lines.iter().filter_map(|line| state.line(line)).collect();
        assert_eq!(chunks, ["Hel", "lo"]);
        let response = state.finish().unwrap();
        assert_eq!(response.text, "Hello");
        assert_eq!(response.tokens.input, 16);
        assert_eq!(response.tokens.output, 2);
        assert!(!response.truncated);
    }

    #[test]
    fn reports_cli_errors_with_a_login_hint() {
        let mut state = StreamState::default();
        state.line(
            r#"{"type":"result","subtype":"success","is_error":true,"result":"Authentication error · Claude Code isn't signed in"}"#,
        );
        let error = format!("{:#}", state.finish().unwrap_err());
        assert!(error.contains("Authentication error"), "{error}");
        assert!(error.contains("/login"), "{error}");
    }

    #[test]
    fn marks_truncated_answers_and_requires_a_result() {
        let mut state = StreamState::default();
        state.line(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"par"}],"stop_reason":"max_tokens"}}"#);
        state.line(r#"{"type":"result","subtype":"success","is_error":false,"result":"par"}"#);
        assert!(state.finish().unwrap().truncated);
        assert!(StreamState::default().finish().is_err());
    }
}
