//! Context management for long agent runs, following the ideas of
//! <https://www.langchain.com/blog/context-management-for-deepagents>:
//!
//! 1. Large tool results are offloaded to files and replaced by a preview.
//! 2. When the request approaches the context window, stale tool results and
//!    large tool call arguments are offloaded as well.
//! 3. Before the history is summarized, the full transcript is preserved.
//!
//! Offloaded content can be read back by the model with the built-in
//! [`READ_TOOL`] tool, so nothing is lost by compressing the context.

use crate::llm::{ChatMessage, ToolSpec};
use crate::utils::estimate_tokens;
use anyhow::{Context, Result, anyhow};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Name of the built-in tool that reads offloaded content. It contains no
/// `__`, so it can never collide with an MCP tool (`server__tool`).
pub const READ_TOOL: &str = "read_offloaded_context";
/// Fraction of the context window at which the context is compressed.
pub const DEFAULT_COMPACTION_THRESHOLD: f64 = 0.85;
/// Tool results above this many tokens are offloaded.
pub const DEFAULT_OFFLOAD_TOKENS: usize = 20_000;
/// Size of the preview that replaces a freshly offloaded tool result.
pub const PREVIEW_TOKENS: usize = 1_000;
/// Size of the preview that replaces an evicted, stale tool result.
const STALE_PREVIEW_TOKENS: usize = 100;
/// Older tool results and arguments above this size are evicted.
const STALE_TOKENS: usize = 200;
const READ_DEFAULT_LINES: usize = 200;
const READ_MAX_TOKENS: usize = 8_000;
const MAX_PATTERN_MATCHES: usize = 100;
const OFFLOAD_MARKER: &str = "[Offloaded to `";

static STORE_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Content moved out of the context window into files.
#[derive(Debug)]
pub struct OffloadStore {
    dir: PathBuf,
    ids: Vec<String>,
}

impl Default for OffloadStore {
    fn default() -> Self {
        let unique = STORE_COUNTER.fetch_add(1, Ordering::Relaxed);
        Self::new(
            std::env::temp_dir().join(format!("persuader-context-{}-{unique}", std::process::id())),
        )
    }
}

impl Drop for OffloadStore {
    fn drop(&mut self) {
        if !self.ids.is_empty() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

impl OffloadStore {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            ids: Vec::new(),
        }
    }

    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.txt"))
    }

    /// Writes `content` to a new file and returns its id.
    pub fn save(&mut self, kind: &str, content: &str) -> Result<String> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("could not create {}", self.dir.display()))?;
        let id = format!("{kind}-{}", self.ids.len() + 1);
        let path = self.path(&id);
        fs::write(&path, content).with_context(|| format!("could not write {}", path.display()))?;
        self.ids.push(id.clone());
        Ok(id)
    }

    pub fn load(&self, id: &str) -> Result<String> {
        if !self.ids.iter().any(|known| known == id) {
            return Err(anyhow!(
                "unknown offload id `{id}`; available ids: {}",
                self.ids.join(", ")
            ));
        }
        let path = self.path(id);
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))
    }

    /// Reads lines of an offloaded entry: either the lines matching `pattern`
    /// or `limit` lines starting at the 1-based line `offset`.
    pub fn read(
        &self,
        id: &str,
        offset: Option<usize>,
        limit: Option<usize>,
        pattern: Option<&str>,
    ) -> Result<String> {
        let content = self.load(id)?;
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        let mut output = String::new();
        if let Some(pattern) = pattern.filter(|pattern| !pattern.is_empty()) {
            let regex = regex::RegexBuilder::new(pattern)
                .case_insensitive(true)
                .build()
                .with_context(|| format!("invalid pattern `{pattern}`"))?;
            let mut matches = 0;
            for (index, line) in lines.iter().enumerate() {
                if !regex.is_match(line) {
                    continue;
                }
                matches += 1;
                if matches > MAX_PATTERN_MATCHES
                    || estimate_tokens(&output) + estimate_tokens(line) > READ_MAX_TOKENS
                {
                    output.push_str(
                        "[... more matches omitted; use a more specific pattern or offset/limit]\n",
                    );
                    break;
                }
                output.push_str(&format!("{}: {line}\n", index + 1));
            }
            if matches == 0 {
                output.push_str(&format!("No lines of `{id}` match `{pattern}`.\n"));
            }
            output.push_str(&format!("[`{id}` has {total} lines]"));
            return Ok(output);
        }
        let start = offset.unwrap_or(1).max(1);
        if start > total.max(1) {
            return Ok(format!("[`{id}` has only {total} lines]"));
        }
        let limit = limit.unwrap_or(READ_DEFAULT_LINES).max(1);
        let mut last = start - 1;
        for (index, line) in lines.iter().enumerate().skip(start - 1).take(limit) {
            let line = format!("{}: {line}\n", index + 1);
            if last >= start && estimate_tokens(&output) + estimate_tokens(&line) > READ_MAX_TOKENS
            {
                break;
            }
            output.push_str(&line);
            last = index + 1;
        }
        if last < start {
            // A single line larger than the read budget.
            let line: String = lines[start - 1].chars().take(READ_MAX_TOKENS * 4).collect();
            output.push_str(&format!("{start}: {line} [... line truncated]\n"));
            last = start;
        }
        output.push_str(&format!("[lines {start}-{last} of {total} in `{id}`"));
        if last < total {
            output.push_str(&format!("; continue with offset {}", last + 1));
        }
        output.push(']');
        Ok(output)
    }

    /// Executes a call of the built-in [`READ_TOOL`].
    pub fn call(&self, args_json: &str) -> String {
        let args: serde_json::Value = match serde_json::from_str(args_json) {
            Ok(args) => args,
            Err(error) => return format!("Error: invalid arguments: {error}"),
        };
        let Some(id) = args.get("id").and_then(|id| id.as_str()) else {
            return format!(
                "Error: missing `id`; available ids: {}",
                self.ids.join(", ")
            );
        };
        let number = |key: &str| {
            args.get(key)
                .and_then(|value| value.as_u64())
                .map(|value| value as usize)
        };
        let pattern = args.get("pattern").and_then(|pattern| pattern.as_str());
        match self.read(id, number("offset"), number("limit"), pattern) {
            Ok(text) => text,
            Err(error) => format!("Error: {error:#}"),
        }
    }

    pub fn tool_spec() -> ToolSpec {
        ToolSpec {
            name: READ_TOOL.to_string(),
            description: Some(
                "Read content that was offloaded from the conversation to save context: large tool outputs, old tool arguments and the transcript of summarized chat history. Pass the `id` mentioned in the conversation and either `pattern` (regex search, returns matching lines) or `offset`/`limit` (1-based line range)."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "Offload id, e.g. `tool-1` or `history-2`"},
                    "offset": {"type": "integer", "description": "1-based first line to read (default 1)"},
                    "limit": {"type": "integer", "description": "Number of lines to read (default 200)"},
                    "pattern": {"type": "string", "description": "Case-insensitive regex; returns matching lines with line numbers"}
                },
                "required": ["id"]
            }),
        }
    }
}

/// Head and tail of `text`, together about `tokens` estimated tokens.
pub fn preview(text: &str, tokens: usize) -> String {
    if estimate_tokens(text) <= tokens {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let head_chars = tokens * 4 * 2 / 3;
    let tail_chars = tokens * 4 / 3;
    let head: String = chars[..head_chars].iter().collect();
    let tail: String = chars[chars.len() - tail_chars..].iter().collect();
    format!("{head}\n[...]\n{tail}")
}

/// Text that replaces content offloaded as `id`.
pub fn offload_reference(id: &str, content: &str, preview_tokens: usize) -> String {
    format!(
        "{OFFLOAD_MARKER}{id}` to save context: about {} tokens, {} lines. Preview:]\n{}\n[Call `{READ_TOOL}` with {{\"id\": \"{id}\"}} and `pattern` or `offset`/`limit` to read more.]",
        estimate_tokens(content),
        content.lines().count(),
        preview(content, preview_tokens)
    )
}

pub fn is_offloaded(text: &str) -> bool {
    text.starts_with(OFFLOAD_MARKER)
}

/// Renders messages as a plain transcript, including tool calls.
pub fn transcript(messages: &[ChatMessage]) -> String {
    let mut text = String::new();
    for message in messages {
        text.push_str(&format!("{}: {}\n", message.role, message.content));
        for call in &message.tool_calls {
            text.push_str(&format!(
                "[tool call {} `{}`: {}]\n",
                call.id, call.name, call.arguments
            ));
        }
        text.push('\n');
    }
    text
}

/// Offloads large tool results and tool call arguments in `messages[..protect_from]`.
/// Returns the number of offloaded entries.
pub fn evict_stale_tool_context(
    messages: &mut [ChatMessage],
    protect_from: usize,
    store: &mut OffloadStore,
) -> Result<usize> {
    let mut evicted = 0;
    let protect_from = protect_from.min(messages.len());
    for message in &mut messages[..protect_from] {
        if message.role == "tool"
            && !is_offloaded(&message.content)
            && estimate_tokens(&message.content) > STALE_TOKENS
        {
            let id = store.save("tool", &message.content)?;
            message.content = offload_reference(&id, &message.content, STALE_PREVIEW_TOKENS);
            evicted += 1;
        }
        for call in &mut message.tool_calls {
            if estimate_tokens(&call.arguments) <= STALE_TOKENS {
                continue;
            }
            let id = store.save("args", &call.arguments)?;
            // Keep the arguments valid JSON for providers that parse them.
            call.arguments = serde_json::json!({
                "offloaded_arguments": id,
                "preview": preview(&call.arguments, STALE_PREVIEW_TOKENS / 2),
            })
            .to_string();
            evicted += 1;
        }
    }
    Ok(evicted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCallRequest;

    fn store() -> (tempfile::TempDir, OffloadStore) {
        let temp = tempfile::tempdir().unwrap();
        let store = OffloadStore::new(temp.path().join("offload"));
        (temp, store)
    }

    #[test]
    fn saves_reads_and_searches_offloaded_content() {
        let (_temp, mut store) = store();
        let content: String = (1..=500).map(|line| format!("line {line}\n")).collect();
        let id = store.save("tool", &content).unwrap();
        assert_eq!(id, "tool-1");

        let page = store.read(&id, Some(10), Some(3), None).unwrap();
        assert!(page.starts_with("10: line 10\n11: line 11\n12: line 12\n"));
        assert!(page.contains("lines 10-12 of 500"));
        assert!(page.contains("continue with offset 13"));

        let found = store.call(r#"{"id": "tool-1", "pattern": "^line 42$"}"#);
        assert!(found.starts_with("42: line 42\n"));
        assert!(!found.contains("line 420"));

        assert!(
            store
                .call(r#"{"id": "../secret"}"#)
                .contains("unknown offload id")
        );
        assert!(store.call("{}").contains("missing `id`"));
    }

    #[test]
    fn reference_contains_preview_and_read_hint() {
        let content = format!("{}{}", "a".repeat(10_000), "z".repeat(10_000));
        let reference = offload_reference("tool-3", &content, 100);
        assert!(is_offloaded(&reference));
        assert!(reference.contains("aaaa"));
        assert!(reference.contains("zzzz"));
        assert!(reference.contains(READ_TOOL));
        assert!(estimate_tokens(&reference) < 250);
        assert_eq!(preview("short", 100), "short");
    }

    #[test]
    fn evicts_stale_results_and_arguments_but_protects_recent_ones() {
        let (_temp, mut store) = store();
        let big = "x".repeat(4_000);
        let call = |id: &str| ToolCallRequest {
            id: id.into(),
            name: "fs__write".into(),
            arguments: serde_json::json!({ "content": big }).to_string(),
        };
        let mut messages = vec![
            ChatMessage::new("user", &big),
            ChatMessage::assistant_tool_calls("", vec![call("a")]),
            ChatMessage::tool_result("a", &big),
            ChatMessage::assistant_tool_calls("", vec![call("b")]),
            ChatMessage::tool_result("b", &big),
        ];
        let evicted = evict_stale_tool_context(&mut messages, 3, &mut store).unwrap();
        assert_eq!(evicted, 2);
        assert_eq!(messages[0].content, big);
        assert!(is_offloaded(&messages[2].content));
        let args: serde_json::Value =
            serde_json::from_str(&messages[1].tool_calls[0].arguments).unwrap();
        assert_eq!(args["offloaded_arguments"], "args-1");
        assert_eq!(messages[4].content, big);
        assert_eq!(store.load("tool-2").unwrap(), big);
        assert_eq!(
            evict_stale_tool_context(&mut messages, 3, &mut store).unwrap(),
            0
        );
    }

    #[test]
    fn transcript_includes_tool_calls() {
        let text = transcript(&[ChatMessage::assistant_tool_calls(
            "checking",
            vec![ToolCallRequest {
                id: "c1".into(),
                name: "fs__read".into(),
                arguments: "{}".into(),
            }],
        )]);
        assert!(text.contains("assistant: checking"));
        assert!(text.contains("[tool call c1 `fs__read`: {}]"));
    }
}
