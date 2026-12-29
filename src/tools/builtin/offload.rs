//! `read_offloaded_context`: reads content that was moved out of the context
//! window (large tool results, old tool arguments, summarized transcripts).

use super::BuiltinTool;
use crate::context::READ_TOOL;
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use async_trait::async_trait;

pub struct ReadOffloadedContext;

#[async_trait]
impl BuiltinTool for ReadOffloadedContext {
    fn name(&self) -> &'static str {
        READ_TOOL
    }

    fn spec(&self) -> ToolSpec {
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

    /// Offered once something was offloaded.
    fn available(&self, context: &ToolContext<'_>) -> bool {
        !context.offload.is_empty()
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let store = context.offload;
        let args: serde_json::Value = match serde_json::from_str(args_json) {
            Ok(args) => args,
            Err(error) => return format!("Error: invalid arguments: {error}"),
        };
        let Some(id) = args.get("id").and_then(|id| id.as_str()) else {
            return format!(
                "Error: missing `id`; available ids: {}",
                store.ids().join(", ")
            );
        };
        let number = |key: &str| {
            args.get(key)
                .and_then(|value| value.as_u64())
                .map(|value| value as usize)
        };
        let pattern = args.get("pattern").and_then(|pattern| pattern.as_str());
        match store.read(id, number("offset"), number("limit"), pattern) {
            Ok(text) => text,
            Err(error) => format!("Error: {error:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::OffloadStore;

    fn context(store: &OffloadStore) -> ToolContext<'_> {
        ToolContext {
            offload: store,
            lsp: None,
            root: std::path::Path::new("."),
            folders: &[],
            memory: None,
            rag: None,
            agent_tools: false,
            can_edit: false,
            skills: None,
            todos: None,
            board: None,
        }
    }

    #[tokio::test]
    async fn reads_offloaded_content_by_id_and_pattern() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = OffloadStore::new(temp.path().join("offload"));
        let tool = ReadOffloadedContext;
        assert!(!tool.available(&context(&store)));

        let content: String = (1..=500).map(|line| format!("line {line}\n")).collect();
        store.save("tool", &content).unwrap();
        let context = context(&store);
        assert!(tool.available(&context));

        let found = tool
            .call(&context, r#"{"id": "tool-1", "pattern": "^line 42$"}"#)
            .await;
        assert!(found.starts_with("42: line 42\n"));
        assert!(!found.contains("line 420"));
        assert!(
            tool.call(&context, r#"{"id": "../secret"}"#)
                .await
                .contains("unknown offload id")
        );
        let missing = tool.call(&context, "{}").await;
        assert!(missing.contains("missing `id`") && missing.contains("tool-1"));
        assert!(
            tool.call(&context, "not json")
                .await
                .starts_with("Error: invalid arguments")
        );
    }
}
