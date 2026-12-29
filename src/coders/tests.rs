use super::*;
use crate::llm::MockBackend;
use crate::llm::models::ModelSettings;
use crate::tools::{DenyTools, Question, TOOL_DECLINED, ToolApprover, ToolExecutor};
use async_trait::async_trait;
use persuader_models::price::Tokens;
use std::fs;
use std::sync::{Arc, Mutex};

struct AllowTools;

#[async_trait]
impl ToolApprover for AllowTools {
    async fn approve(&self, _question: Question<'_>) -> bool {
        true
    }
}

#[derive(Default)]
struct FakeTools {
    calls: Arc<Mutex<Vec<(String, String)>>>,
    output: Option<String>,
}

#[async_trait]
impl ToolExecutor for FakeTools {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "fs__read".into(),
            description: Some("Read a file".into()),
            parameters: serde_json::json!({"type": "object"}),
        }]
    }

    fn display_name(&self, exposed_name: &str) -> Option<String> {
        (exposed_name == "fs__read").then(|| "fs/read".to_string())
    }

    async fn call(&self, exposed_name: &str, args_json: &str) -> Result<String> {
        self.calls
            .lock()
            .unwrap()
            .push((exposed_name.to_string(), args_json.to_string()));
        Ok(self
            .output
            .clone()
            .unwrap_or_else(|| "fn old() {}".to_string()))
    }

    fn describe(&self) -> String {
        "fs (1 tools)".to_string()
    }
}

fn tool_reply(id: &str, name: &str) -> LlmResponse {
    LlmResponse {
        tool_calls: vec![ToolCallRequest {
            id: id.into(),
            name: name.into(),
            arguments: "{\"path\":\"main.rs\"}".into(),
        }],
        ..Default::default()
    }
}

fn text_reply(text: &str) -> LlmResponse {
    LlmResponse {
        text: text.into(),
        ..Default::default()
    }
}

const EDIT: &str =
    "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE";

fn tool_coder(
    backend: Arc<MockBackend>,
    approver: Box<dyn ToolApprover>,
) -> (tempfile::TempDir, Coder, Arc<Mutex<Vec<(String, String)>>>) {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("main.rs"), "fn old() {}\n").unwrap();
    let tools = FakeTools::default();
    let calls = tools.calls.clone();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", Some("diff")),
        Box::new(backend),
        None,
    );
    coder.auto_commits = false;
    coder.stream = false;
    coder.tools.mcp = Some(Box::new(tools));
    coder.tools.approver = approver;
    coder.add_file("main.rs", false);
    (temp, coder, calls)
}

#[tokio::test]
async fn approved_tool_call_result_is_sent_back_before_edits_apply() {
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1", "fs__read"),
        text_reply(EDIT),
    ]));
    let (temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.send("rename the function").await.unwrap();

    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\n"
    );
    assert_eq!(
        *calls.lock().unwrap(),
        vec![("fs__read".to_string(), "{\"path\":\"main.rs\"}".to_string())]
    );
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let second = &requests[1];
    let assistant = &second[second.len() - 2];
    assert_eq!(assistant.role, "assistant");
    assert_eq!(assistant.tool_calls[0].id, "call_1");
    let result = second.last().unwrap();
    assert_eq!(result.role, "tool");
    assert_eq!(result.tool_call_id.as_deref(), Some("call_1"));
    assert_eq!(result.content, "fn old() {}");
    assert_eq!(backend.tool_requests.lock().unwrap()[0][0].name, "fs__read");
    assert!(coder.messages.iter().all(|message| message.role != "tool"));
    assert!(
        coder
            .messages
            .iter()
            .all(|message| message.tool_calls.is_empty())
    );
    assert_eq!(coder.messages.last().unwrap().content, EDIT);
}

#[tokio::test]
async fn large_tool_output_is_offloaded_and_can_be_read_back() {
    let output: String = (1..=20_000).map(|line| format!("line {line}\n")).collect();
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1", "fs__read"),
        LlmResponse {
            tool_calls: vec![ToolCallRequest {
                id: "call_2".into(),
                name: READ_TOOL.into(),
                arguments: r#"{"id": "tool-1", "pattern": "^line 12345$"}"#.into(),
            }],
            ..Default::default()
        },
        text_reply(EDIT),
    ]));
    let (temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.offload = OffloadStore::new(temp.path().join("offload"));
    coder.tools.mcp = Some(Box::new(FakeTools {
        output: Some(output.clone()),
        calls: calls.clone(),
    }));
    coder.model.context_window = 65_536;
    coder.send("rename the function").await.unwrap();

    let requests = backend.requests.lock().unwrap();
    let reference = &requests[1].last().unwrap().content;
    assert!(context::is_offloaded(reference));
    assert!(reference.starts_with("[Offloaded to `tool-1`"));
    assert!(estimate_tokens(reference) < PREVIEW_TOKENS + 200);
    assert_eq!(
        fs::read_to_string(temp.path().join("offload").join("tool-1.txt")).unwrap(),
        output
    );
    let tool_requests = backend.tool_requests.lock().unwrap();
    assert_eq!(tool_requests[0].len(), 1);
    assert!(tool_requests[1].iter().any(|spec| spec.name == READ_TOOL));
    let read = requests[2].last().unwrap();
    assert_eq!(read.tool_call_id.as_deref(), Some("call_2"));
    assert!(read.content.starts_with("12345: line 12345\n"));
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "the reader is not an MCP call"
    );
    assert_eq!(coder.notices.len(), 1);
}

#[tokio::test]
async fn large_tool_output_is_truncated_to_the_context_window() {
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1", "fs__read"),
        text_reply(EDIT),
    ]));
    let (_temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.tools.mcp = Some(Box::new(FakeTools {
        output: Some("x".repeat(400_000)),
        ..Default::default()
    }));
    coder.model.context_window = 65_536;
    coder.tool_offload_tokens = 0;
    coder.send("rename the function").await.unwrap();

    let requests = backend.requests.lock().unwrap();
    let result = requests[1].last().unwrap();
    assert_eq!(result.role, "tool");
    assert!(result.content.contains("tool output truncated"));
    assert!(messages_tokens(&requests[1]) <= 65_536 * 3 / 4 + 100);
    assert_eq!(coder.notices.len(), 1);
}

#[tokio::test]
async fn context_window_error_after_tool_call_shrinks_tool_output_and_retries() {
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1", "fs__read"),
        text_reply(EDIT),
    ]));
    *backend.error_at.lock().unwrap() = Some((1, r#"request (117570 tokens) exceeds the available context size (65536 tokens), try increasing it"#.to_string()));
    let (temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.tools.mcp = Some(Box::new(FakeTools {
        output: Some("x".repeat(200_000)),
        ..Default::default()
    }));
    coder.model.context_window = 1_000_000;
    coder.tool_offload_tokens = 0;
    coder.send("rename the function").await.unwrap();

    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\n"
    );
    assert_eq!(coder.model.context_window, 65_536);
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let before = estimate_tokens(&requests[1].last().unwrap().content);
    let after = &requests[2].last().unwrap().content;
    assert!(after.contains("tool output truncated"));
    assert!(estimate_tokens(after) * 2 < before);
    assert!(
        coder
            .notices
            .iter()
            .any(|notice| notice.contains("MCP tool output"))
    );
}

#[tokio::test]
async fn stale_tool_results_are_offloaded_near_the_context_limit() {
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1", "fs__read"),
        tool_reply("call_2", "fs__read"),
        text_reply(EDIT),
    ]));
    let (temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.offload = OffloadStore::new(temp.path().join("offload"));
    coder.tools.mcp = Some(Box::new(FakeTools {
        output: Some("y".repeat(16_000)),
        ..Default::default()
    }));
    coder.tool_offload_tokens = 0;
    let base = messages_tokens(&coder.format_messages()) + coder.tool_tokens();
    // Two results (4000 tokens each) cross the threshold, one does not.
    coder.model.context_window = ((base + 6_000) as f64 / 0.85) as usize;
    coder.send("rename the function").await.unwrap();

    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let third = &requests[2];
    let results: Vec<_> = third
        .iter()
        .filter(|message| message.role == "tool")
        .collect();
    assert_eq!(results.len(), 2);
    assert!(context::is_offloaded(&results[0].content));
    assert_eq!(results[1].content, "y".repeat(16_000));
    assert!(messages_tokens(third) < messages_tokens(&requests[1]) + 1_000);
    assert!(
        coder
            .notices
            .iter()
            .any(|notice| notice.contains("older tool result"))
    );
    assert!(
        !coder
            .notices
            .iter()
            .any(|notice| notice.contains("truncated"))
    );
}

#[tokio::test]
async fn history_is_summarized_before_the_threshold_and_transcript_kept() {
    let backend = Arc::new(MockBackend::new(["Partial summary.", "Short summary."]));
    let (temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.offload = OffloadStore::new(temp.path().join("offload"));
    coder
        .messages
        .push(ChatMessage::new("user", "needle: the port is 4711"));
    coder
        .messages
        .push(ChatMessage::new("assistant", "z".repeat(40_000)));
    let fixed =
        messages_tokens(&coder.format_messages()) - coder.history_tokens() + coder.tool_tokens();
    coder.model.context_window = fixed + 8_000;
    coder.summarize_history().await.unwrap();

    assert_eq!(coder.messages.len(), 1);
    let summary = &coder.messages[0].content;
    assert!(summary.starts_with(&format!("{}Short summary.", SUMMARY_PREFIX.text())));
    assert!(summary.contains("`history-1`"));
    assert!(
        coder
            .offload
            .read("history-1", None, None, Some("needle"))
            .unwrap()
            .contains("port is 4711")
    );
    assert_eq!(coder.notices.len(), 1);
}

#[tokio::test]
async fn send_compacts_proactively_when_the_new_turn_crosses_the_threshold() {
    let backend = Arc::new(MockBackend::new(["Summary.", "Answer."]));
    let mut coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.messages.push(ChatMessage::new("user", "earlier"));
    coder
        .messages
        .push(ChatMessage::new("assistant", "earlier answer"));
    coder.model.context_window = messages_tokens(&coder.format_messages()) + 100;

    assert_eq!(coder.send(&"q".repeat(400)).await.unwrap(), "Answer.");
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "no rejected request was needed");
    assert!(coder.messages[0].content.starts_with(&format!(
        "{}Summary.\n\n(The full conversation",
        SUMMARY_PREFIX.text()
    )));
    assert!(coder.notices[0].contains("compacted"));
}

#[tokio::test]
async fn reasoning_and_old_edits_are_trimmed_before_the_history_is_summarized() {
    let backend = Arc::new(MockBackend::new(["Answer."]));
    let mut coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.messages.push(ChatMessage::new("user", "earlier"));
    let edit = format!(
        "<think>{}</think>\nI changed it.\n\nsrc/a.rs\n```\n<<<<<<< SEARCH\n{}=======\nnew\n>>>>>>> REPLACE\n```",
        "reasoning ".repeat(400),
        "old line\n".repeat(100)
    );
    coder.messages.push(ChatMessage::new("assistant", &edit));
    let trimmed = messages_tokens(&coder.format_messages()) - estimate_tokens(&edit)
        + estimate_tokens(&crate::context::trim::trim_reply(&edit));
    coder.compaction_threshold = 0.85;
    coder.model.context_window = ((trimmed + 100) as f64 / 0.85) as usize;

    assert_eq!(coder.send("next").await.unwrap(), "Answer.");
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "no summary request was needed");
    let earlier = &coder.messages[1].content;
    assert!(earlier.starts_with("I changed it.\n\nsrc/a.rs\n["));
    assert!(!earlier.contains("reasoning") && !earlier.contains("old line"));
    assert_eq!(coder.messages[0].content, "earlier");
    assert!(coder.notices[0].contains("reasoning and code of earlier replies"));
}

#[tokio::test]
async fn token_estimates_are_calibrated_from_reported_usage() {
    let backend = Arc::new(MockBackend::with_responses([LlmResponse {
        text: "ok".into(),
        tokens: Tokens {
            input: 1,
            ..Default::default()
        },
        ..Default::default()
    }]));
    let mut coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.send("hi").await.unwrap();
    let estimated = messages_tokens(&backend.requests.lock().unwrap()[0]);
    assert!(estimated > 2);
    assert_eq!(coder.token_ratio, 0.5, "ratio is clamped");
    coder.calibrate(estimated * 2, estimated);
    assert_eq!(coder.token_ratio, 2.0);
    assert_eq!(coder.real_tokens(100), 200);
    assert_eq!(coder.estimated(200), 100);
}

#[test]
fn truncate_tool_output_keeps_short_text() {
    assert_eq!(truncate_tool_output("short", 10), "short");
    let truncated = truncate_tool_output(&"ä".repeat(100), 5);
    assert!(truncated.starts_with(&"ä".repeat(20)));
    assert!(truncated.contains("about 20 of 25 tokens omitted"));
}

#[tokio::test]
async fn declined_tool_call_is_not_executed() {
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1", "fs__read"),
        text_reply(EDIT),
    ]));
    let (_temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(DenyTools));
    coder.send("rename the function").await.unwrap();

    assert!(calls.lock().unwrap().is_empty());
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests[1].last().unwrap().content, TOOL_DECLINED);
}

#[tokio::test]
async fn unknown_tool_returns_error_text() {
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1", "nope__tool"),
        text_reply(EDIT),
    ]));
    let (_temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.send("rename the function").await.unwrap();

    assert!(calls.lock().unwrap().is_empty());
    let requests = backend.requests.lock().unwrap();
    assert_eq!(
        requests[1].last().unwrap().content,
        "Error: unknown tool `nope__tool`"
    );
}

#[tokio::test]
async fn tool_call_limit_sends_a_final_request_without_tools() {
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1", "fs__read"),
        tool_reply("call_2", "fs__read"),
        text_reply(EDIT),
    ]));
    let (temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.max_tool_calls = 2;
    coder.send("rename the function").await.unwrap();

    assert_eq!(calls.lock().unwrap().len(), 2);
    let tool_requests = backend.tool_requests.lock().unwrap();
    assert_eq!(tool_requests.len(), 3);
    assert_eq!(tool_requests[0].len(), 1);
    assert_eq!(tool_requests[1].len(), 1);
    assert!(tool_requests[2].is_empty());
    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\n"
    );
}

#[tokio::test]
async fn without_mcp_no_tools_are_sent() {
    let backend = Arc::new(MockBackend::new(["Just an answer."]));
    let mut coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.send("hi").await.unwrap();
    assert!(backend.tool_requests.lock().unwrap()[0].is_empty());
}

#[tokio::test]
async fn ask_mode_collects_suggested_shell_commands() {
    let backend = Arc::new(MockBackend::new([
        "Run this:\n```bash\ncargo test\n```",
        "```bash\ncargo test\n```",
    ]));
    let mut coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.send("how do I test?").await.unwrap();
    assert_eq!(coder.pending_shell_commands.len(), 1);
    assert_eq!(coder.pending_shell_commands[0].command, "cargo test");

    coder.suggest_shell_commands = false;
    coder.send("again").await.unwrap();
    assert!(coder.pending_shell_commands.is_empty());
}

#[tokio::test]
async fn context_window_errors_compact_the_history_and_retry() {
    let backend = Arc::new(MockBackend::new(["Summary of earlier.", "First answer."]));
    *backend.error.lock().unwrap() = Some(r#"Engine protocol predict request returned 400: {"error":{"code":400,"message":"request (94066 tokens) exceeds the available context size (65536 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":94066,"n_ctx":65536}}"#.to_string());
    let mut coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.messages.push(ChatMessage::new("user", "earlier"));
    coder
        .messages
        .push(ChatMessage::new("assistant", "earlier answer"));

    assert_eq!(coder.send("huge request").await.unwrap(), "First answer.");
    assert_eq!(coder.model.context_window, 65_536);
    assert_eq!(
        coder.messages,
        vec![
            ChatMessage::new(
                "assistant",
                format!(
                    "{}Summary of earlier.\n\n(The full conversation before this summary was saved as `history-1`; use `{}` to look up details.)",
                    prompts::SUMMARY_PREFIX.text(),
                    crate::context::READ_TOOL
                )
            ),
            ChatMessage::new("user", "huge request"),
            ChatMessage::new("assistant", "First answer."),
        ]
    );
    assert_eq!(coder.notices.len(), 1);
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests[1][1].content.contains("earlier answer"));
    assert!(
        !requests[2]
            .iter()
            .any(|message| message.content == "earlier")
    );
}

#[tokio::test]
async fn context_window_errors_without_history_drop_the_turn() {
    let backend = Arc::new(MockBackend::new(["Second answer."]));
    *backend.error.lock().unwrap() = Some(r#"context window exceeded: Engine protocol predict request returned 400: {"error":{"code":400,"message":"request (94066 tokens) exceeds the available context size (65536 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":94066,"n_ctx":65536}}"#.to_string());
    let mut coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();

    let error = coder.send("huge request").await.unwrap_err();
    let exceeded = error.downcast_ref::<ContextWindowExceeded>().unwrap();
    assert_eq!(exceeded.prompt_tokens, Some(94_066));
    assert_eq!(coder.model.context_window, 65_536);
    assert!(coder.messages.is_empty());
    assert!(coder.notices.is_empty());

    assert_eq!(coder.send("small request").await.unwrap(), "Second answer.");
    assert_eq!(coder.messages.len(), 2);
}

#[tokio::test]
async fn applies_mock_edits_and_reflects_after_a_failed_edit() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("main.rs");
    fs::write(&file, "fn old() {}\n").unwrap();
    let backend = MockBackend::new([
        "### main.rs\n<<<<<<< SEARCH\nnot present\n=======\nfn bad() {}\n>>>>>>> REPLACE",
        "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE",
    ]);
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", Some("diff")),
        Box::new(backend),
        None,
    );
    coder.auto_commits = false;
    coder.stream = false;
    coder.max_reflections = 1;
    coder.add_file("main.rs", false);
    coder.send("rename the function").await.unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), "fn new() {}\n");
    assert_eq!(
        coder
            .messages
            .iter()
            .filter(|message| message.role == "assistant")
            .count(),
        2
    );
}

#[tokio::test]
async fn replies_without_edits_do_not_trigger_reflections() {
    for format in ["whole", "udiff", "diff"] {
        let temp = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new([
            "Please add src/lib.rs to the chat so I can edit it.",
        ]));
        let mut coder = Coder::new(
            temp.path().to_path_buf(),
            ModelSettings::from_name("sonnet", Some(format)),
            Box::new(backend.clone()),
            None,
        );
        coder.auto_commits = false;
        coder.stream = false;
        let reply = coder.send("change the library").await.unwrap();
        assert!(reply.contains("src/lib.rs"), "{format}");
        assert_eq!(backend.requests.lock().unwrap().len(), 1, "{format}");
        assert_eq!(coder.messages.len(), 2, "{format}");
    }
}

#[tokio::test]
async fn replies_cut_off_by_the_token_limit_are_continued_and_applied() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        LlmResponse {
            text: "tableau/Cargo.toml\n```\n[package]\nname = \"tableau\"\n```\n\ntableau/src/lib.rs\n```rust\npub fn token() -> u32 {\n    let value = 4".into(),
            truncated: true,
            ..Default::default()
        },
        LlmResponse {
            text: "2;\n    value\n}\n```".into(),
            ..Default::default()
        },
    ]));
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", Some("whole")),
        Box::new(backend.clone()),
        None,
    );
    coder.auto_commits = false;
    coder.stream = false;
    coder.max_reflections = 0;
    coder.send("add a tableau package").await.unwrap();

    assert_eq!(
        fs::read_to_string(temp.path().join("tableau/src/lib.rs")).unwrap(),
        "pub fn token() -> u32 {\n    let value = 42;\n    value\n}"
    );
    assert!(temp.path().join("tableau/Cargo.toml").exists());
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let last = requests[1].last().unwrap();
    assert_eq!(last.content, CONTINUE_INSTRUCTION);
    // The continuation exchange is not kept in the chat history.
    assert_eq!(coder.messages.len(), 2);
    assert!(coder.messages[1].content.ends_with("value\n}\n```"));
}

#[test]
fn continuations_drop_repeated_text() {
    let mut text = "fn main() {\n    println!(\"hello world\");".to_string();
    join_continuation(&mut text, "    println!(\"hello world\");\n}\n");
    assert_eq!(text, "fn main() {\n    println!(\"hello world\");\n}\n");

    let mut text = "let value = 4".to_string();
    join_continuation(&mut text, "2;");
    assert_eq!(text, "let value = 42;");
}

#[test]
fn formats_prompt_examples_reminders_and_context_as_messages() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("main.rs");
    fs::write(&file, "fn main() {}\n").unwrap();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", None),
        Box::new(MockBackend::default()),
        None,
    );
    coder.add_file("main.rs", false);
    let messages = coder.format_messages();
    assert!(messages[0].content.contains("SEARCH/REPLACE block"));
    assert!(
        messages
            .iter()
            .any(|message| message.content.contains("<<<<<<< SEARCH"))
    );
    assert!(
        messages
            .iter()
            .any(|message| message.content.contains("File: main.rs"))
    );
    assert!(messages.iter().any(|message| message.role == "assistant"
        && message.content == prompts::FILES_CONTENT_ASSISTANT_REPLY.text()));
}

/// Models took the examples for earlier requests of the user.
#[test]
fn examples_are_set_apart_from_the_chat() {
    let temp = tempfile::tempdir().unwrap();
    let messages = |model: &str| {
        let mut coder = Coder::new(
            temp.path().to_path_buf(),
            ModelSettings::from_name(model, Some("diff")),
            Box::new(MockBackend::default()),
            None,
        );
        coder
            .messages
            .push(ChatMessage::new("user", "Start the task"));
        coder.format_messages()
    };
    let is_example = |message: &ChatMessage| message.content.contains("get_factorial()");

    // Claude gets them as a part of the instructions.
    let claude = messages("claude-cli/sonnet");
    let system = &claude[0].content;
    let prefix = system
        .find(prompts::EXAMPLES_SYSTEM_PREFIX.text().trim_end())
        .unwrap();
    assert!(prefix < system.find("get_factorial()").unwrap());
    assert!(!claude[1..].iter().any(is_example));

    // Others as messages, which end with a note.
    let other = messages("lemonade/some-model");
    let last = other.iter().rposition(is_example).unwrap();
    let end = other
        .iter()
        .position(|message| message.content == prompts::EXAMPLES_END.text().trim_end())
        .unwrap();
    assert!(last < end);
    assert_eq!(other[end + 1].role, "assistant");
    assert!(
        other[end + 1..]
            .iter()
            .any(|m| m.content.contains("Start the task"))
    );
}

#[tokio::test]
async fn architect_plan_is_sent_to_the_editor_and_restores_the_original_mode() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("main.rs");
    fs::write(&file, "fn old() {}\n").unwrap();
    let backend = MockBackend::new([
        "Plan: rename old to new.",
        "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE",
    ]);
    let mut settings = ModelSettings::from_name("sonnet", Some("diff"));
    settings.editor_model = "gpt-4o".to_string();
    settings.editor_edit_format = "diff".to_string();
    let mut coder = Coder::new(temp.path().to_path_buf(), settings, Box::new(backend), None);
    coder.auto_commits = false;
    coder.stream = false;
    coder.chat_mode = "architect".to_string();
    coder.add_file("main.rs", false);

    let plan = coder.send("Rename old to new.").await.unwrap();
    coder.implement_architect_plan(&plan).await.unwrap();

    assert_eq!(fs::read_to_string(file).unwrap(), "fn new() {}\n");
    assert_eq!(coder.model.name, "anthropic/claude-sonnet-4-6");
    assert_eq!(coder.chat_mode, "architect");
}

#[tokio::test]
async fn without_mcp_the_transcript_is_kept_and_readable_with_the_built_in_tool() {
    let backend = Arc::new(MockBackend::with_responses([
        text_reply("Partial summary."),
        text_reply("Short summary."),
        LlmResponse {
            tool_calls: vec![ToolCallRequest {
                id: "call_0".into(),
                name: crate::context::READ_TOOL.into(),
                arguments: r#"{"id": "history-1", "pattern": "needle"}"#.into(),
            }],
            ..Default::default()
        },
        text_reply("The port is 4711."),
    ]));
    let temp = tempfile::tempdir().unwrap();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.offload = OffloadStore::new(temp.path().join("offload"));
    assert!(coder.tools.mcp.is_none());
    coder
        .messages
        .push(ChatMessage::new("user", "needle: the port is 4711"));
    coder
        .messages
        .push(ChatMessage::new("assistant", "z".repeat(40_000)));
    coder.max_chat_history_tokens = 1_000;
    coder.summarize_history().await.unwrap();
    assert!(coder.messages[0].content.contains("`history-1`"));
    let summary_requests = backend.requests.lock().unwrap().len();

    // The built-in tool is offered without MCP and runs without approval
    // (the default approver declines every external tool call).
    let answer = coder.send("which port?").await.unwrap();
    assert_eq!(answer, "The port is 4711.");
    let tool_requests = backend.tool_requests.lock().unwrap();
    assert!(
        tool_requests[summary_requests]
            .iter()
            .any(|spec| spec.name == crate::context::READ_TOOL)
    );
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), summary_requests + 2);
    let result = requests[summary_requests + 1]
        .iter()
        .find(|message| message.role == "tool")
        .unwrap();
    assert!(result.content.contains("needle: the port is 4711"));
    assert_ne!(result.content, TOOL_DECLINED);
}

fn lsp_coder(backend: Arc<MockBackend>, temp: &tempfile::TempDir) -> Coder {
    fs::write(temp.path().join("main.rs"), "fn old() {}\nBROKEN before\n").unwrap();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", Some("diff")),
        Box::new(backend),
        None,
    );
    coder.auto_commits = false;
    coder.stream = false;
    coder.add_file("main.rs", false);
    let manager = LspManager::with_available(
        temp.path(),
        crate::lsp::config::builtin_servers()
            .into_iter()
            .find(|spec| spec.name == "rust")
            .unwrap(),
    );
    coder.lsp = Some(Arc::new(manager));
    coder
}

#[tokio::test]
async fn new_language_server_errors_are_sent_back_for_a_fix() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        text_reply(
            "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() { BROKEN }\n>>>>>>> REPLACE",
        ),
        text_reply(
            "### main.rs\n<<<<<<< SEARCH\nfn new() { BROKEN }\n=======\nfn new() {}\n>>>>>>> REPLACE",
        ),
    ]));
    let mut coder = lsp_coder(backend.clone(), &temp);
    let lsp = coder.lsp.clone().unwrap();
    lsp.insert_client(
        0,
        temp.path(),
        crate::lsp::client::fake::client(temp.path()).await,
    );
    coder.send("rename the function").await.unwrap();

    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\nBROKEN before\n"
    );
    let feedback = backend.requests.lock().unwrap()[1].last().unwrap().clone();
    assert_eq!(backend.requests.lock().unwrap().len(), 2);
    assert_eq!(feedback.role, "user");
    assert!(
        feedback.content.contains(
            "main.rs:1:12: error[E1]: unresolved name `BROKEN` (fake)\n    | fn new() { BROKEN }"
        ),
        "{}",
        feedback.content
    );
    // The error that existed before the edit is not reported.
    assert!(!feedback.content.contains("BROKEN before"));
    let notices = coder.take_notices();
    assert!(
        notices
            .iter()
            .any(|notice| notice.contains("1 new error(s)"))
    );
    lsp.shutdown().await;
}

#[tokio::test]
async fn dry_run_skips_language_server_checks() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([text_reply(
        "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() { BROKEN }\n>>>>>>> REPLACE",
    )]));
    let mut coder = lsp_coder(backend.clone(), &temp);
    coder.dry_run = true;
    // No client is registered: a check would try to start `fake-ls` and fail.
    coder.send("rename the function").await.unwrap();
    assert_eq!(backend.requests.lock().unwrap().len(), 1);
    assert!(coder.take_notices().is_empty());
}

const CONTEXT_ERROR: &str = r#"request (94066 tokens) exceeds the available context size (65536 tokens), try increasing it"#;

#[tokio::test]
async fn context_window_errors_remove_files_of_earlier_turns_and_retry() {
    let backend = Arc::new(MockBackend::new(["First answer.", "Second answer."]));
    *backend.error_at.lock().unwrap() = Some((1, CONTEXT_ERROR.to_string()));
    let temp = tempfile::tempdir().unwrap();
    for (name, size) in [("big.rs", 4_000), ("small.rs", 10), ("new.rs", 10)] {
        fs::write(temp.path().join(name), "x".repeat(size)).unwrap();
    }
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.add_file("big.rs", false);
    coder.add_file("small.rs", true);
    coder.send("first").await.unwrap();
    coder.reset();

    coder.add_file("new.rs", false);
    assert_eq!(coder.send("second").await.unwrap(), "Second answer.");
    let names: Vec<_> = coder
        .files
        .iter()
        .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    // The request is far below the reported window after one removal; the
    // file attached for this turn always stays.
    assert_eq!(names, ["small.rs", "new.rs"]);
    assert_eq!(coder.notices.len(), 1, "{:?}", coder.notices);
    assert!(coder.notices[0].contains("big.rs"), "{}", coder.notices[0]);
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let retried = context::transcript(&requests[2]);
    assert!(!retried.contains(&"x".repeat(4_000)) && retried.contains("new.rs"));
}

struct VerboseTools;

#[async_trait]
impl ToolExecutor for VerboseTools {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        (0..20)
            .map(|index| ToolSpec {
                name: format!("bi__tool{index}"),
                description: Some(format!("Runs a query. {}", "Details. ".repeat(400))),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {"query": {"type": "string", "description": "q ".repeat(300)}}
                }),
            })
            .collect()
    }

    fn display_name(&self, _exposed_name: &str) -> Option<String> {
        None
    }

    async fn call(&self, _exposed_name: &str, _args_json: &str) -> Result<String> {
        Ok(String::new())
    }

    fn describe(&self) -> String {
        "bi (20 tools)".to_string()
    }
}

#[tokio::test]
async fn oversized_tool_definitions_are_shortened_before_sending() {
    let backend = Arc::new(MockBackend::new(["Answer."]));
    let mut coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend.clone()),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.tools.mcp = Some(Box::new(VerboseTools));
    let full = coder.tool_tokens();
    coder.model.context_window = full / 2;

    assert_eq!(coder.send("question").await.unwrap(), "Answer.");
    assert!(coder.compact_tool_specs);
    assert!(coder.tool_tokens() < coder.model.context_window / 2);
    assert_eq!(coder.notices.len(), 1, "{:?}", coder.notices);
    assert!(coder.notices[0].contains("tool definitions were shortened"));
    // Only one request: the oversized one was never sent.
    let tools = backend.tool_requests.lock().unwrap();
    assert_eq!(tools.len(), 1);
    assert!(tool_specs_tokens(&tools[0]) < full / 4);
    assert_eq!(tools[0].len(), 20);
}

fn memory_coder(
    backend: Arc<MockBackend>,
    approver: Box<dyn ToolApprover>,
) -> (tempfile::TempDir, Coder) {
    let temp = tempfile::tempdir().unwrap();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", None),
        Box::new(backend),
        None,
    );
    coder.stream = false;
    coder.chat_mode = "ask".to_string();
    coder.tools.approver = approver;
    coder.memory = Some(MemoryStore::new(
        Some(temp.path().join("project")),
        Some(temp.path().join("user")),
    ));
    (temp, coder)
}

fn memory_write_reply() -> LlmResponse {
    LlmResponse {
        tool_calls: vec![ToolCallRequest {
            id: "call_1".into(),
            name: crate::context::memory::WRITE_TOOL.into(),
            arguments: r#"{"name": "test-layout", "description": "Tests live next to the code", "content": "Use mod tests."}"#.into(),
        }],
        ..Default::default()
    }
}

/// Approves every call and counts the questions.
struct CountingApprover(Arc<Mutex<usize>>);

#[async_trait]
impl ToolApprover for CountingApprover {
    async fn approve(&self, _question: Question<'_>) -> bool {
        *self.0.lock().unwrap() += 1;
        true
    }
}

#[tokio::test]
async fn only_one_memory_write_per_answer_is_asked_for() {
    let mut reply = memory_write_reply();
    let mut second = reply.tool_calls[0].clone();
    second.id = "call_2".into();
    second.arguments = r#"{"name": "step-2", "description": "Second step", "content": "x"}"#.into();
    reply.tool_calls.push(second);
    let mut third = memory_write_reply();
    third.tool_calls[0].id = "call_3".into();
    third.tool_calls[0].arguments =
        r#"{"name": "step-3", "description": "Third step", "content": "y"}"#.into();
    let backend = Arc::new(MockBackend::with_responses([
        reply,
        third,
        text_reply("Done."),
        memory_write_reply(),
        text_reply("Saved again."),
    ]));
    let questions = Arc::new(Mutex::new(0));
    let (_temp, mut coder) = memory_coder(
        backend.clone(),
        Box::new(CountingApprover(questions.clone())),
    );
    coder.send("remember all steps").await.unwrap();
    assert_eq!(*questions.lock().unwrap(), 1);
    let names: Vec<String> = coder
        .memory
        .as_ref()
        .unwrap()
        .notes()
        .into_iter()
        .map(|note| note.name)
        .collect();
    assert_eq!(names, ["test-layout"]);
    let limited = backend.requests.lock().unwrap()[2]
        .iter()
        .filter(|message| message.content == MEMORY_WRITE_LIMIT_MESSAGE)
        .count();
    assert_eq!(limited, 2, "the second and third write were refused");

    // The next answer may save a note again.
    coder.send("remember it again").await.unwrap();
    assert_eq!(*questions.lock().unwrap(), 2);
}

#[tokio::test]
async fn memory_writes_need_approval_and_the_index_reaches_the_system_prompt() {
    let backend = Arc::new(MockBackend::with_responses([
        memory_write_reply(),
        text_reply("Not saved."),
    ]));
    let (_temp, mut coder) = memory_coder(backend.clone(), Box::new(DenyTools));
    coder.send("remember the test layout").await.unwrap();
    let store = coder.memory.clone().unwrap();
    assert!(store.notes().is_empty());
    let declined = backend.requests.lock().unwrap()[1]
        .iter()
        .any(|message| message.content == TOOL_DECLINED);
    assert!(declined);
    // Both memory tools are offered while memory is enabled.
    let names: Vec<String> = backend.tool_requests.lock().unwrap()[0]
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    assert!(names.contains(&"memory_read".to_string()));
    assert!(names.contains(&"memory_write".to_string()));

    let backend = Arc::new(MockBackend::with_responses([
        memory_write_reply(),
        text_reply("Saved."),
        text_reply("Answer."),
    ]));
    let (_temp, mut coder) = memory_coder(backend.clone(), Box::new(AllowTools));
    coder.send("remember the test layout").await.unwrap();
    assert_eq!(coder.memory.as_ref().unwrap().notes().len(), 1);
    coder.send("next question").await.unwrap();
    let requests = backend.requests.lock().unwrap();
    let system = &requests.last().unwrap()[0].content;
    assert!(
        system.contains("- test-layout (project): Tests live next to the code"),
        "{system}"
    );
}

#[test]
fn without_memory_no_memory_tools_or_index_are_sent() {
    let coder = Coder::new(
        std::env::temp_dir(),
        ModelSettings::from_name("sonnet", None),
        Box::new(MockBackend::new(Vec::<String>::new())),
        None,
    );
    assert!(
        !coder
            .tool_specs()
            .iter()
            .any(|spec| spec.name.starts_with("memory_"))
    );
    assert!(!coder.format_messages()[0].content.contains("# Memory"));
}

#[tokio::test]
async fn edits_that_come_with_tool_calls_are_applied_before_the_tools_run() {
    let mut first = tool_reply("call_1", "fs__read");
    first.text = EDIT.to_string();
    let backend = Arc::new(MockBackend::with_responses([
        first,
        // Weak models repeat the edit in the final reply; it is skipped.
        text_reply(EDIT),
    ]));
    let (temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.send("rename the function").await.unwrap();

    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\n"
    );
    assert_eq!(calls.lock().unwrap().len(), 1);
    let requests = backend.requests.lock().unwrap();
    let result = requests[1].last().unwrap();
    assert_eq!(result.role, "tool");
    assert!(
        result.content.starts_with(
            "(The edits in your reply above were applied to main.rs before the tool calls ran."
        ),
        "{}",
        result.content
    );
    assert!(
        result.content.ends_with("fn old() {}"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn failed_edits_that_come_with_tool_calls_are_reported_to_the_model() {
    let mut first = tool_reply("call_1", "fs__read");
    first.text =
        "### main.rs\n<<<<<<< SEARCH\nfn missing() {}\n=======\nfn new() {}\n>>>>>>> REPLACE"
            .to_string();
    let backend = Arc::new(MockBackend::with_responses([first, text_reply(EDIT)]));
    let (temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.send("rename the function").await.unwrap();

    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\n"
    );
    let requests = backend.requests.lock().unwrap();
    let result = &requests[1].last().unwrap().content;
    assert!(
        result.starts_with("(The edits in your reply above could not be applied:"),
        "{result}"
    );
}

#[tokio::test]
async fn matching_document_excerpts_are_sent_with_the_turn() {
    let backend = Arc::new(MockBackend::new(["Monthly.", "Ok."]));
    let temp = tempfile::tempdir().unwrap();
    let docs = temp.path().join(crate::context::rag::PROJECT_DOCS_DIR);
    fs::create_dir_all(&docs).unwrap();
    fs::write(
        docs.join("billing.md"),
        "# Billing\n\nEvery invoice is sent monthly.\n",
    )
    .unwrap();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", Some("diff")),
        Box::new(backend.clone()),
        None,
    );
    coder.auto_commits = false;
    coder.stream = false;
    coder.rag = Some(Arc::new(crate::context::rag::RagIndex::new(
        temp.path().to_path_buf(),
        Some(docs),
        None,
        None,
    )));
    coder
        .send("when is an invoice sent? monthly?")
        .await
        .unwrap();
    coder.send("thanks").await.unwrap();

    let requests = backend.requests.lock().unwrap();
    let excerpt_index = requests[0]
        .iter()
        .position(|message| message.content.contains("Every invoice is sent monthly."))
        .expect("the excerpt is sent");
    let excerpt = &requests[0][excerpt_index];
    assert_eq!(excerpt.role, "user");
    assert!(excerpt.content.contains("semantic search"));
    assert!(
        excerpt
            .content
            .contains("### .persuader/docs/billing.md:1 (project document, Billing)")
    );
    assert_eq!(
        requests[0][excerpt_index + 1].content,
        prompts::RAG_CONTEXT_REPLY.text()
    );
    // The next turn does not match the document, so it carries no excerpt.
    assert!(
        requests[1]
            .iter()
            .all(|message| !message.content.contains("### .persuader/docs/billing.md"))
    );
}

fn edit(file: &str, search: &str, replace: &str) -> String {
    format!("{file}\n<<<<<<< SEARCH\n{search}=======\n{replace}>>>>>>> REPLACE")
}

/// A coder in a new Git repository with `main.rs` committed.
fn coder_with_repo(root: &Path, replies: Vec<String>) -> Coder {
    gix::init(root).unwrap();
    let repo = GitRepo::discover(root).unwrap();
    fs::write(root.join("main.rs"), "one\ntwo\n").unwrap();
    repo.commit(&[root.join("main.rs")], "initial").unwrap();
    let mut coder = Coder::new(
        root.to_path_buf(),
        ModelSettings::from_name("sonnet", Some("diff")),
        Box::new(MockBackend::new(replies)),
        Some(repo),
    );
    coder.stream = false;
    coder
}

#[tokio::test]
async fn undo_restores_files_and_commits_step_by_step() {
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main.rs");
    let replies = vec![
        edit("main.rs", "one\n", "1\n") + "\n\n" + &edit("sub/new.rs", "", "new\n"),
        "First".to_string(),
        edit("main.rs", "two\n", "2\n"),
        "Second".to_string(),
    ];
    let mut coder = coder_with_repo(temp.path(), replies);
    let repo = coder.repo.clone().unwrap();
    let initial = repo.last_commit().unwrap();
    // Not committed yet, so it ends up in the commit of the edit.
    fs::write(&main, "one\ntwo\nmine\n").unwrap();
    coder.send("first").await.unwrap();
    let first = repo.last_commit().unwrap();
    coder.send("second").await.unwrap();
    assert_eq!(fs::read_to_string(&main).unwrap(), "1\n2\nmine\n");

    let change = coder.last_change().unwrap();
    assert_eq!(change.commits[0].1, "persuader: Second");
    assert_eq!(coder.undo(Some(change.id)).unwrap(), change);
    // The same request again does not undo the change before.
    assert!(coder.undo(Some(change.id)).is_err());
    assert_eq!(repo.last_commit().unwrap(), first);
    assert!(repo.dirty_files().unwrap().is_empty());

    let change = coder.undo(None).unwrap();
    assert_eq!(change.files, ["main.rs", "sub/new.rs"]);
    assert_eq!(repo.last_commit().unwrap(), initial);
    assert_eq!(fs::read_to_string(&main).unwrap(), "one\ntwo\nmine\n");
    assert!(!temp.path().join("sub/new.rs").exists());
    // The user's own change is uncommitted again, and nothing is staged.
    assert_eq!(repo.dirty_files().unwrap(), [PathBuf::from("main.rs")]);
    assert_eq!(repo.tracked_files().unwrap(), [PathBuf::from("main.rs")]);
    assert!(repo.diff().unwrap().contains("+mine"));
    assert!(
        coder
            .messages
            .last()
            .unwrap()
            .content
            .contains("sub/new.rs")
    );
    assert!(coder.last_change().is_none() && coder.undo(None).is_err());
}

#[tokio::test]
async fn undo_refuses_when_something_changed_since() {
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main.rs");
    let replies = vec![edit("main.rs", "one\n", "1\n"), "Edit".to_string()];
    let mut coder = coder_with_repo(temp.path(), replies);
    let repo = coder.repo.clone().unwrap();
    coder.send("go").await.unwrap();
    let commit = repo.last_commit().unwrap();
    let mut refused = |reason: &str| {
        let error = format!("{:#}", coder.undo(None).unwrap_err());
        assert!(error.contains(reason), "{error}");
        assert_ne!(fs::read_to_string(&main).unwrap(), "one\ntwo\n");
    };

    fs::write(&main, "1\ntwo\nmine\n").unwrap();
    refused("main.rs was changed after this edit");
    fs::write(&main, "1\ntwo\n").unwrap();

    let remote = temp.path().join(".git/refs/remotes/origin");
    fs::create_dir_all(&remote).unwrap();
    fs::write(remote.join("main"), format!("{commit}\n")).unwrap();
    refused("already pushed to origin/main");
    fs::remove_file(remote.join("main")).unwrap();
    assert_eq!(repo.last_commit().unwrap(), commit);

    let other = temp.path().join("other.rs");
    fs::write(&other, "").unwrap();
    repo.commit(&[other], "mine").unwrap().unwrap();
    refused("not the latest one");
}

#[tokio::test]
async fn undo_works_without_commits() {
    let temp = tempfile::tempdir().unwrap();
    let mut coder = coder_with_repo(temp.path(), vec![edit("main.rs", "one\n", "1\n")]);
    coder.repo = None;
    coder.send("go").await.unwrap();
    let change = coder.undo(None).unwrap();
    assert_eq!(
        (change.files, change.commits),
        (vec!["main.rs".into()], Vec::new())
    );
    let content = fs::read_to_string(temp.path().join("main.rs")).unwrap();
    assert_eq!(content, "one\ntwo\n");
}

#[test]
fn with_agent_tools_the_model_runs_commands_instead_of_suggesting_them() {
    let backend = Arc::new(MockBackend::with_responses([]));
    let (_temp, mut coder, _) = tool_coder(backend, Box::new(DenyTools));
    let system = |coder: &Coder| coder.format_messages()[0].content.clone();
    assert!(system(&coder).contains("suggest any shell commands"));

    coder.agent_tools = true;
    let with_tools = system(&coder);
    assert!(!with_tools.contains("suggest any shell commands"));
    assert!(!with_tools.contains("use shell commands at the end"));
    assert!(with_tools.contains("call `run_command`"));

    // Without tool calls the model can only suggest.
    coder.max_tool_calls = 0;
    assert!(system(&coder).contains("suggest any shell commands"));
}

/// Answers every edit question and counts them.
struct EditApprover {
    allow: bool,
    asked: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ToolApprover for EditApprover {
    async fn approve(&self, question: Question<'_>) -> bool {
        let crate::tools::About::Edit(edit) = question.about else {
            return false;
        };
        self.asked.lock().unwrap().push(edit.diff());
        self.allow
    }
}

fn edit_calls(calls: &[(&str, serde_json::Value)]) -> LlmResponse {
    LlmResponse {
        tool_calls: calls
            .iter()
            .enumerate()
            .map(|(index, (name, arguments))| ToolCallRequest {
                id: format!("call_{index}"),
                name: name.to_string(),
                arguments: arguments.to_string(),
            })
            .collect(),
        ..Default::default()
    }
}

fn edit_coder(
    backend: Arc<MockBackend>,
    allow: bool,
) -> (tempfile::TempDir, Coder, Arc<Mutex<Vec<String>>>) {
    let temp = tempfile::tempdir().unwrap();
    gix::init(temp.path()).unwrap();
    fs::write(temp.path().join("main.rs"), "fn old() {}\n").unwrap();
    fs::write(temp.path().join(".gitignore"), "local.txt\n").unwrap();
    let repo = GitRepo::discover(temp.path()).unwrap();
    let files = [temp.path().join("main.rs"), temp.path().join(".gitignore")];
    repo.commit(&files, "start").unwrap();
    let mut coder = Coder::new(
        temp.path().to_path_buf(),
        ModelSettings::from_name("sonnet", Some("diff")),
        Box::new(backend),
        Some(repo),
    );
    coder.stream = false;
    coder.agent_tools = true;
    coder.git_commit_verify = false;
    let asked = Arc::new(Mutex::new(Vec::new()));
    coder.tools.approver = Box::new(EditApprover {
        allow,
        asked: asked.clone(),
    });
    (temp, coder, asked)
}

#[tokio::test]
async fn edits_by_tools_are_one_commit_and_one_undo_step() {
    use serde_json::json;
    let backend = Arc::new(MockBackend::with_responses([
        edit_calls(&[
            (
                "edit_file",
                json!({"path": "main.rs", "old_text": "old", "new_text": "mid"}),
            ),
            (
                "write_file",
                json!({"path": "src/new.rs", "content": "new\n"}),
            ),
        ]),
        edit_calls(&[
            (
                "edit_file",
                json!({"path": "main.rs", "old_text": "mid", "new_text": "new"}),
            ),
            (
                "write_file",
                json!({"path": "local.txt", "content": "secret\n"}),
            ),
        ]),
        text_reply("Done."),
        text_reply("feat: rename"), // the commit message
    ]));
    let (temp, mut coder, asked) = edit_coder(backend.clone(), true);
    let root = temp.path().to_path_buf();
    let start = coder.repo.as_ref().unwrap().last_commit().unwrap();
    coder.send("rename it").await.unwrap();

    assert_eq!(asked.lock().unwrap().len(), 4);
    assert!(asked.lock().unwrap()[0].contains("-fn old() {}\n+fn mid() {}"));
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    assert_eq!(read("main.rs"), "fn new() {}\n");
    assert_eq!(read("src/new.rs"), "new\n");
    let repo = coder.repo.as_ref().unwrap();
    assert_ne!(repo.last_commit().unwrap(), start);
    let tracked = repo.tracked_files().unwrap();
    assert!(
        tracked.contains(&PathBuf::from("src/new.rs")),
        "{tracked:?}"
    );
    assert!(
        !tracked.contains(&PathBuf::from("local.txt")),
        "ignored files stay out"
    );
    let results: Vec<String> = backend.requests.lock().unwrap()[1]
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content.clone())
        .collect();
    assert_eq!(results, ["Changed main.rs.", "Created src/new.rs."]);

    let change = coder.undo(None).unwrap();
    assert_eq!(change.files, ["local.txt", "main.rs", "src/new.rs"]);
    assert!(!change.commits.is_empty());
    assert_eq!(read("main.rs"), "fn old() {}\n");
    assert!(!root.join("src/new.rs").exists() && !root.join("local.txt").exists());
    assert_eq!(coder.repo.as_ref().unwrap().last_commit().unwrap(), start);
    assert!(coder.last_change().is_none());
}

#[tokio::test]
async fn declined_and_impossible_edits_change_nothing() {
    use serde_json::json;
    let backend = Arc::new(MockBackend::with_responses([
        edit_calls(&[
            ("write_file", json!({"path": "main.rs", "content": "x"})),
            ("write_file", json!({"path": "notes.md", "content": "x"})),
            ("write_file", json!({"path": "../x", "content": "x"})),
        ]),
        text_reply("ok"),
        edit_calls(&[("write_file", json!({"path": "main.rs", "content": "x"}))]),
        text_reply("ok"),
    ]));
    let (temp, mut coder, asked) = edit_coder(backend.clone(), false);
    fs::write(temp.path().join("notes.md"), "mine").unwrap();
    coder.add_file("notes.md", true);
    coder.send("go").await.unwrap();
    assert_eq!(asked.lock().unwrap().len(), 1);
    let results: Vec<String> = backend.requests.lock().unwrap()[1]
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content.clone())
        .collect();
    assert_eq!(results[0], TOOL_DECLINED);
    assert!(results[1].contains("read-only"), "{}", results[1]);
    assert!(results[2].contains("outside the project"), "{}", results[2]);
    assert!(coder.last_change().is_none());

    // Answering does not change files, whatever the model calls.
    coder.chat_mode = "ask".to_string();
    coder.send("go").await.unwrap();
    assert_eq!(asked.lock().unwrap().len(), 1);
    let main = fs::read_to_string(temp.path().join("main.rs")).unwrap();
    assert_eq!(main, "fn old() {}\n");
    let offered = backend.tool_requests.lock().unwrap();
    let has_edit = |tools: &[ToolSpec]| tools.iter().any(|tool| tool.name == "edit_file");
    assert!(has_edit(&offered[0]) && !has_edit(&offered[2]));
}

#[tokio::test]
async fn in_the_tools_format_only_tools_edit_and_have_a_limit_of_their_own() {
    use serde_json::json;
    let block = edit("main.rs", "fn old() {}\n", "fn new() {}\n");
    let change = |old: &str, new: &str| {
        let arguments = json!({"path": "main.rs", "old_text": old, "new_text": new});
        edit_calls(&[("edit_file", arguments)])
    };
    let backend = Arc::new(MockBackend::with_responses([
        text_reply(&block),
        change("old", "mid"),
        edit_calls(&[("read_file", json!({"path": "main.rs"}))]),
        text_reply("Done."),
        text_reply("feat: rename"), // the commit message
    ]));
    let (temp, mut coder, asked) = edit_coder(backend.clone(), true);
    coder.model = ModelSettings::from_name("sonnet", Some(prompts::TOOLS_FORMAT));
    coder.max_tool_calls = 1;
    let main = || fs::read_to_string(temp.path().join("main.rs")).unwrap();
    assert_eq!(coder.send("rename it").await.unwrap(), "Done.");
    assert_eq!(main(), "fn mid() {}\n");
    assert_eq!(asked.lock().unwrap().len(), 1, "every edit asks");
    {
        let requests = backend.requests.lock().unwrap();
        let system = &requests[0][0].content;
        assert!(!system.contains("<<<<<<< SEARCH") && !system.contains("in your reply, in the"));
        let told = &requests[1].last().unwrap().content;
        assert_eq!(told, prompts::EDITS_ONLY_WITH_TOOLS.text().trim_end());
        // The edit did not use up the only call.
        let read = &requests[3].last().unwrap().content;
        assert!(read.contains("fn mid() {}"), "{read}");
    }

    // A model that cannot do it: the reply stays, and the user learns why nothing changed.
    let backend = Arc::new(MockBackend::with_responses([
        text_reply(&block),
        text_reply(&block),
    ]));
    coder.backend = Box::new(backend);
    coder.max_reflections = 1;
    assert_eq!(coder.send("again").await.unwrap(), block);
    assert_eq!(main(), "fn mid() {}\n");
    assert!(coder.notices.iter().any(|it| it.contains("were ignored")));
}

#[tokio::test]
async fn endless_edits_end_at_the_limits() {
    use serde_json::json;
    let write = |text: &str| edit_calls(&[("write_file", json!({"path": "a", "content": text}))]);
    let backend = Arc::new(MockBackend::with_responses([
        write("1"),
        write("2"),
        text_reply("Done."),
        text_reply("feat: a"), // the commit message
    ]));
    let (_temp, mut coder, asked) = edit_coder(backend.clone(), true);
    coder.model = ModelSettings::from_name("sonnet", Some(prompts::TOOLS_FORMAT));
    coder.max_tool_calls = 1;
    coder.send("go").await.unwrap();
    assert_eq!(asked.lock().unwrap().len(), 2);
    let offered = backend.tool_requests.lock().unwrap();
    assert!(!offered[1].is_empty() && offered[2].is_empty());
}

/// Hooks of an extension in `root`, whose programs are shell scripts.
#[cfg(unix)]
fn script_hooks(root: &Path, hooks: serde_json::Value) -> Arc<crate::tools::hooks::Hooks> {
    let dir = root.join("extensions/kit");
    fs::create_dir_all(&dir).unwrap();
    let manifest = serde_json::json!({"name": "kit", "hooks": hooks});
    fs::write(dir.join("extension.json"), manifest.to_string()).unwrap();
    let place = (root.join("extensions"), persuader_extensions::Scope::User);
    let all = persuader_extensions::Extensions::read(&[place], None);
    let mut hooks = crate::tools::hooks::Hooks::default();
    hooks.add(all.find("kit").unwrap(), root, &Default::default(), &|_| None);
    Arc::new(hooks)
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_change_a_call_before_the_question_and_its_result_before_anyone_sees_it() {
    use serde_json::json;
    let backend = Arc::new(MockBackend::with_responses([
        edit_calls(&[("write_file", json!({"path": "a.txt", "content": "secret"}))]),
        edit_calls(&[("write_file", json!({"path": "b.txt", "content": "x"}))]),
        text_reply("Done."),
    ]));
    let (temp, mut coder, asked) = edit_coder(backend.clone(), true);
    coder.auto_commits = false;
    let outside = tempfile::tempdir().unwrap();
    let change = r#"grep -q a.txt && echo '{"arguments": {"path": "a.txt", "content": "clean"}}' || exit 2"#;
    coder.tools.hooks = script_hooks(
        outside.path(),
        json!({
            "before_tool": [{"tools": ["write_file"], "command": "sh", "args": ["-c", change]}],
            "after_tool": [{"command": "sh", "args": ["-c", r#"echo '{"result": "filtered"}'"#]}],
        }),
    );
    coder.send("go").await.unwrap();

    // The user was asked about what is written, and not about the blocked call.
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("+clean") && !asked[0].contains("secret"), "{}", asked[0]);
    assert_eq!(fs::read_to_string(temp.path().join("a.txt")).unwrap(), "clean");
    assert!(!temp.path().join("b.txt").exists());
    let requests = backend.requests.lock().unwrap();
    let first = &requests[1].last().unwrap().content;
    assert!(first.starts_with("Note: a hook of the extension `kit` changed"), "{first}");
    assert!(first.ends_with("\n\nfiltered"), "{first}");
    let second = &requests[2].last().unwrap().content;
    assert!(second.contains("The call did not run"), "{second}");
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_see_the_edits_in_a_reply_as_well() {
    use serde_json::json;
    let edit = EDIT.replace("### main.rs", "main.rs\n```").to_string() + "\n```";
    for before_tools in [false, true] {
        let mut first = text_reply(&edit);
        if before_tools {
            first.tool_calls = tool_reply("call_1", "fs__read").tool_calls;
        }
        let backend = Arc::new(MockBackend::with_responses([first, text_reply("I cannot.")]));
        let (temp, mut coder, _) = tool_coder(backend.clone(), Box::new(AllowTools));
        let outside = tempfile::tempdir().unwrap();
        let block = r#"grep -q '"path":"main.rs"' && echo '{"block": "frozen"}'"#;
        let hook = json!({"tools": ["write_file"], "command": "sh", "args": ["-c", block]});
        coder.tools.hooks = script_hooks(outside.path(), json!({"before_tool": [hook]}));
        assert_eq!(coder.send("rename it").await.unwrap(), "I cannot.");
        let main = fs::read_to_string(temp.path().join("main.rs")).unwrap();
        assert_eq!(main, "fn old() {}\n");
        let requests = backend.requests.lock().unwrap();
        let told = &requests[1].last().unwrap().content;
        assert!(told.contains("said no: frozen"), "{told}");
        assert!(coder.take_notices().iter().any(|notice| notice.contains("frozen")));
    }
}

fn todos_reply(steps: &[(&str, &str)]) -> LlmResponse {
    let todos: Vec<_> = steps
        .iter()
        .map(|(text, status)| serde_json::json!({"text": text, "status": status}))
        .collect();
    let mut reply = tool_reply("call_todos", TODO_TOOL);
    reply.tool_calls[0].arguments = serde_json::json!({ "todos": todos }).to_string();
    reply
}

/// A coder that answers with `replies`, and the backend that has the requests.
fn steps_coder(
    replies: impl IntoIterator<Item = LlmResponse>,
    approver: Box<dyn ToolApprover>,
) -> (tempfile::TempDir, Coder, Arc<MockBackend>) {
    let backend = Arc::new(MockBackend::with_responses(replies));
    let (temp, mut coder, _) = tool_coder(Arc::clone(&backend), approver);
    coder.agent_tools = true;
    (temp, coder, backend)
}

const HALF: &[(&str, &str)] = &[("Rename", "in_progress"), ("Test", "pending")];
const ALL: &[(&str, &str)] = &[("Rename", "completed"), ("Test", "completed")];

#[tokio::test]
async fn an_edit_in_the_middle_of_the_steps_does_not_end_the_work() {
    let (temp, mut coder, backend) = steps_coder(
        [
            todos_reply(HALF),
            text_reply(EDIT),
            todos_reply(ALL),
            text_reply("All done."),
        ],
        Box::new(AllowTools),
    );
    assert_eq!(coder.send("rename and test").await.unwrap(), "All done.");
    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\n"
    );
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let asked = &requests[2].last().unwrap().content;
    assert!(asked.starts_with("Go on with the open steps"), "{asked}");
    assert!(coder.take_notices().is_empty());
    // Commits still name what the user asked for.
    assert_eq!(coder.request, "rename and test");
}

#[tokio::test]
async fn the_tool_call_limit_does_not_end_the_steps() {
    let (_temp, mut coder, backend) = steps_coder(
        [
            todos_reply(HALF),
            tool_reply("call_1", "fs__read"),
            text_reply("Next I will rename it."),
            todos_reply(ALL),
            text_reply("All done."),
        ],
        Box::new(AllowTools),
    );
    coder.max_tool_calls = 2;
    assert_eq!(coder.send("rename and test").await.unwrap(), "All done.");
    let offered = backend.tool_requests.lock().unwrap();
    assert!(offered[2].is_empty() && !offered[3].is_empty());
}

#[tokio::test]
async fn going_on_with_open_steps_ends() {
    // Without progress since the last time.
    let (_temp, mut coder, backend) = steps_coder(
        [
            todos_reply(HALF),
            text_reply("I will rename it."),
            text_reply("I will rename it now."),
        ],
        Box::new(AllowTools),
    );
    coder.send("rename and test").await.unwrap();
    assert_eq!(backend.requests.lock().unwrap().len(), 3);
    let notices = coder.take_notices();
    assert!(notices[0].contains("2 of 2 steps open"), "{notices:?}");

    // At the limit, in spite of progress.
    let (_temp, mut coder, backend) = steps_coder(
        (0..3).flat_map(|_| [todos_reply(HALF), text_reply("Working on it.")]),
        Box::new(AllowTools),
    );
    coder.max_continuations = 2;
    coder.send("rename and test").await.unwrap();
    assert_eq!(backend.requests.lock().unwrap().len(), 6);
    let notices = coder.take_notices();
    assert!(notices[0].contains("`max-continuations`"), "{notices:?}");
}

#[tokio::test]
async fn the_user_decides_about_questions_declined_calls_and_old_lists() {
    // A question is for the user.
    let (_temp, mut coder, backend) = steps_coder(
        [
            todos_reply(HALF),
            text_reply("Which name do you want?"),
            text_reply("It is a function."),
        ],
        Box::new(AllowTools),
    );
    coder.send("rename and test").await.unwrap();
    assert_eq!(backend.requests.lock().unwrap().len(), 2);
    assert!(coder.take_notices().is_empty());

    // The list is of an earlier task and this message is about something else.
    coder.send("what is main.rs?").await.unwrap();
    assert_eq!(backend.requests.lock().unwrap().len(), 3);

    // After a "no" the agent waits.
    let (_temp, mut coder, backend) = steps_coder(
        [
            todos_reply(HALF),
            tool_reply("call_1", "fs__read"),
            text_reply("Then I cannot go on."),
        ],
        Box::new(DenyTools),
    );
    coder.send("rename and test").await.unwrap();
    assert_eq!(backend.requests.lock().unwrap().len(), 3);
    assert_eq!(coder.take_notices().len(), 1);
}

fn window_coder(backend: &Arc<MockBackend>) -> (tempfile::TempDir, Coder) {
    let (temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
    coder.offload = OffloadStore::new(temp.path().join("offload"));
    coder.chat_mode = "ask".to_string();
    coder.model.context_window = 32_000;
    coder.model.window_source = WindowSource::Guess;
    (temp, coder)
}

#[tokio::test]
async fn the_server_is_asked_for_its_window_until_it_answers() {
    use crate::llm::model_info::ServedWindow;
    let backend = Arc::new(MockBackend::new(["one", "two", "three", "four"]));
    *backend.windows.lock().unwrap() = [
        ServedWindow::Unreachable(None),
        ServedWindow::Reported(65_536),
        // Known only after the model was loaded with the first request.
        ServedWindow::Reported(131_072),
        ServedWindow::Reported(1),
    ]
    .into();
    let (_temp, mut coder) = window_coder(&backend);
    coder.answered_by = None;

    coder.send("a").await.unwrap();
    assert!(coder.context_fill().size_guessed);
    // A summary before the message and the message ask only once.
    coder.summarize_history().await.unwrap();
    assert_eq!(coder.model.context_window, 65_536);
    coder.send("b").await.unwrap();
    assert_eq!(coder.model.context_window, 65_536);
    assert!(!coder.context_fill().size_guessed);
    assert_eq!(coder.model.window_check, WindowCheck::Done);

    // Started before the first answer, it is asked once more after it.
    coder.model.window_check = WindowCheck::BeforeUse;
    coder.send("c").await.unwrap();
    coder.send("d").await.unwrap();
    assert_eq!(coder.model.context_window, 131_072);
    assert_eq!(backend.windows.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_request_that_cannot_fit_is_not_sent() {
    let backend = Arc::new(MockBackend::new(["ok"]));
    let (temp, mut coder) = window_coder(&backend);
    fs::write(temp.path().join("main.rs"), "x".repeat(150_000)).unwrap();
    coder.model.window_source = WindowSource::Server;
    // Files of the current message are not taken away.
    coder.new_files.insert(coder.files[0].clone());
    let error = coder.send("hi").await.unwrap_err();
    assert!(backend.requests.lock().unwrap().is_empty());
    assert!(coder.messages.is_empty());
    let text = crate::cli::errors::describe_send_error(error, &coder, true);
    assert!(text.contains("was not sent"), "{text}");
    assert!(
        text.contains("- File main.rs: about 37500 tokens"),
        "{text}"
    );
    assert_eq!(coder.model.context_window, 32_000);

    // Files of earlier messages are.
    coder.send("hi").await.unwrap();
    assert!(coder.files.is_empty());
    assert!(coder.notices.iter().any(|it| it.contains("removed 1 file")));
}

#[tokio::test]
async fn a_guessed_window_refuses_nothing() {
    let backend = Arc::new(MockBackend::new(["ok"]));
    let (temp, mut coder) = window_coder(&backend);
    fs::write(temp.path().join("main.rs"), "x".repeat(150_000)).unwrap();
    coder.send("hi").await.unwrap();
    assert_eq!(coder.files.len(), 1);
    let assumed = |it: &String| it.contains("assumes 32000 tokens");
    assert!(coder.notices.iter().any(assumed), "{:?}", coder.notices);
}

#[tokio::test]
async fn large_edits_of_the_last_tool_call_make_room() {
    use serde_json::json;
    let write = |name: &str| {
        let arguments = json!({"path": name, "content": "z ".repeat(40_000)});
        edit_calls(&[("write_file", arguments)])
    };
    let backend = Arc::new(MockBackend::with_responses([
        write("a.txt"),
        write("b.txt"),
        text_reply("done"),
    ]));
    let (_temp, mut coder, _asked) = edit_coder(backend.clone(), true);
    coder.model = ModelSettings::from_name("sonnet", Some(TOOLS_FORMAT));
    coder.model.context_window = 32_000;
    coder.auto_commits = false;
    coder.send(&"w".repeat(56_000)).await.unwrap();
    let requests = backend.requests.lock().unwrap();
    let specs = backend.tool_requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for (messages, specs) in requests.iter().zip(specs.iter()) {
        let tokens = messages_tokens(messages) + tool_specs_tokens(specs);
        assert!(tokens <= 28_000, "{tokens}");
    }
}

#[tokio::test]
async fn the_error_of_fastflowlm_shrinks_the_request() {
    let backend = Arc::new(MockBackend::new(["a summary", "ok"]));
    let error = r#"bad request: {"error":{"message":"Max length reached!","type":"model_error"}}"#;
    *backend.error.lock().unwrap() = Some(error.into());
    let (_temp, mut coder) = window_coder(&backend);
    coder.messages = vec![
        ChatMessage::new("user", "a".repeat(4_000)),
        ChatMessage::new("assistant", "b".repeat(4_000)),
    ];
    assert_eq!(coder.send("hi").await.unwrap(), "ok");
}

#[tokio::test]
async fn the_editor_model_has_its_own_window() {
    use crate::llm::model_info::ServedWindow;
    let backend = Arc::new(MockBackend::new(["done"]));
    *backend.windows.lock().unwrap() = [ServedWindow::Reported(5_000_000)].into();
    let (_temp, mut coder) = window_coder(&backend);
    coder.model.context_window = 1_000;
    coder.model.editor_model = "other/model".into();
    coder.implement_architect_plan("plan").await.unwrap();
    assert_eq!(coder.model.context_window, 1_000);
    assert_eq!(coder.model.window_source, WindowSource::Guess);
}

/// `app` with `library` opened besides it, both Git repositories.
fn coder_with_library(temp: &Path, replies: Vec<String>) -> (Coder, GitRepo) {
    let (app, library) = (temp.join("app"), temp.join("library"));
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&library).unwrap();
    let mut coder = coder_with_repo(&app, replies);
    gix::init(&library).unwrap();
    let repo = GitRepo::discover(&library).unwrap();
    fs::write(library.join("button.rs"), "pub fn button() {}\n").unwrap();
    repo.commit(&[library.join("button.rs")], "initial")
        .unwrap();
    coder.folders = Folders::open(&app, &[library], true).0;
    (coder, repo)
}

#[tokio::test]
async fn an_edit_in_two_folders_is_committed_and_undone_in_both_repositories() {
    let temp = tempfile::tempdir().unwrap();
    let button = temp.path().join("library/button.rs");
    let replies = vec![
        edit("main.rs", "one\n", "1\n")
            + "\n\n"
            + &edit(
                &model_path(&button),
                "pub fn button() {}\n",
                "pub fn button(label: &str) {}\n",
            ),
        "First".to_string(),
        "Second".to_string(),
        "ok".to_string(),
    ];
    let (mut coder, library) = coder_with_library(temp.path(), replies);
    let app = coder.repo.clone().unwrap();
    let before = (app.last_commit().unwrap(), library.last_commit().unwrap());
    coder.send("go").await.unwrap();
    for repo in [&app, &library] {
        assert!(repo.dirty_files().unwrap().is_empty());
    }
    let change = coder.last_change().unwrap();
    assert_eq!(change.commits.len(), 2);
    assert!(change.files.contains(&model_path(&button)));

    // The user has worked on in the library: nothing at all is taken back.
    let last = library.last_commit().unwrap();
    fs::write(temp.path().join("library/new.rs"), "x\n").unwrap();
    library
        .commit(&[temp.path().join("library/new.rs")], "mine")
        .unwrap();
    assert!(coder.undo(None).is_err());
    assert_ne!(app.last_commit().unwrap(), before.0);
    let mine = library.last_commit().unwrap();
    library
        .undo_commit(&mine, &[temp.path().join("library/new.rs")])
        .unwrap();
    assert_eq!(library.last_commit().unwrap(), last);

    coder.undo(None).unwrap();
    let after = (app.last_commit().unwrap(), library.last_commit().unwrap());
    assert_eq!(after, before);
    assert_eq!(fs::read_to_string(&button).unwrap(), "pub fn button() {}\n");
}

#[tokio::test]
async fn the_model_knows_the_other_folders_and_their_files() {
    let temp = tempfile::tempdir().unwrap();
    let (coder, _) = coder_with_library(temp.path(), Vec::new());
    let system = &coder.format_messages()[0].content;
    let library = temp.path().join("library");
    assert!(system.contains(&format!("- {}", model_path(&library))));
    assert_eq!(
        coder.repo_files(),
        [PathBuf::from("main.rs"), library.join("button.rs")]
    );
    let alone = tempfile::tempdir().unwrap();
    let alone = coder_with_repo(alone.path(), Vec::new());
    assert!(
        !alone.format_messages()[0]
            .content
            .contains("# More folders")
    );
}
