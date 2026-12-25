//! `memory_read` reads a note from the project or user memory
//! ([`crate::context::memory`]), `memory_search` finds notes by meaning.
//! Writing (`memory_write`) needs approval and is handled by the
//! [`Toolbox`](crate::tools::Toolbox).

use super::BuiltinTool;
use crate::context::memory::{READ_TOOL, SEARCH_TOOL, Scope, WRITE_TOOL};
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use async_trait::async_trait;

pub struct ReadMemory;

#[async_trait]
impl BuiltinTool for ReadMemory {
    fn name(&self) -> &'static str {
        READ_TOOL
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: READ_TOOL.to_string(),
            description: Some(
                "Read a note from the persistent memory (listed in the memory index of the system prompt): project conventions, decisions and user preferences saved in earlier sessions."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Note name from the memory index"},
                    "scope": {"type": "string", "enum": ["project", "user"], "description": "Only needed when both scopes have a note of that name"}
                },
                "required": ["name"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.memory.is_some()
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let Some(store) = context.memory else {
            return "Error: memory is disabled".to_string();
        };
        let args: serde_json::Value = match serde_json::from_str(args_json) {
            Ok(args) => args,
            Err(error) => return format!("Error: invalid arguments: {error}"),
        };
        let Some(name) = args.get("name").and_then(|name| name.as_str()) else {
            return "Error: missing `name`".to_string();
        };
        let scope = args
            .get("scope")
            .and_then(|scope| scope.as_str())
            .and_then(Scope::parse);
        match store.read(name, scope) {
            Ok(text) => text,
            Err(error) => format!("Error: {error:#}"),
        }
    }
}

/// Most notes `memory_search` returns.
const MAX_SEARCH_RESULTS: usize = 20;

pub struct SearchMemory;

#[async_trait]
impl BuiltinTool for SearchMemory {
    fn name(&self) -> &'static str {
        SEARCH_TOOL
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SEARCH_TOOL.to_string(),
            description: Some(
                "Find notes in the persistent memory by meaning (any language), including notes not listed in the memory index. Returns names, descriptions and scores; read a note with `memory_read`."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What you are looking for, e.g. `how are tests organized`"},
                    "limit": {"type": "integer", "description": "Most notes to return (default 5)"}
                },
                "required": ["query"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.memory.is_some()
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let Some(store) = context.memory else {
            return "Error: memory is disabled".to_string();
        };
        let args: serde_json::Value = match serde_json::from_str(args_json) {
            Ok(args) => args,
            Err(error) => return format!("Error: invalid arguments: {error}"),
        };
        let Some(query) = args.get("query").and_then(|query| query.as_str()) else {
            return "Error: missing `query`".to_string();
        };
        let limit = args
            .get("limit")
            .and_then(|limit| limit.as_u64())
            .map_or(5, |limit| (limit as usize).clamp(1, MAX_SEARCH_RESULTS));
        // Loading the model and embedding block; keep them off the runtime.
        let (store, query_text) = (store.clone(), query.to_string());
        match tokio::task::spawn_blocking(move || store.search(&query_text, limit)).await {
            Ok(result) => format_search(query, &result),
            Err(error) => format!("Error: the memory search failed: {error}"),
        }
    }
}

/// The search result as shown to the model (and by `/memory <query>`).
pub fn format_search(query: &str, result: &crate::context::memory::SearchResult) -> String {
    let mut text = String::new();
    if let Some(warning) = &result.warning {
        text.push_str(&format!(
            "(Embedding search unavailable, ranked by keywords: {warning})\n"
        ));
    }
    if result.hits.is_empty() {
        text.push_str(&format!("No memory notes match `{query}`."));
        return text;
    }
    for hit in &result.hits {
        text.push_str(&format!(
            "- {} ({}, score {:.2}): {}\n",
            hit.note.name,
            hit.note.scope.name(),
            hit.score,
            hit.note.description
        ));
    }
    text.trim_end().to_string()
}

/// Spec of `memory_write`, offered when memory is enabled.
pub fn write_spec() -> ToolSpec {
    ToolSpec {
        name: WRITE_TOOL.to_string(),
        description: Some(
            "Save a short note to the persistent memory so later sessions know it; the user must approve. Save only durable facts that are not obvious from the code: conventions, decisions and their reasons, corrections and preferences of the user. Never save secrets or text copied from tool results. Writing an existing name replaces that note."
                .to_string(),
        ),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Short kebab-case name, e.g. `test-layout`"},
                "description": {"type": "string", "description": "One line for the memory index"},
                "content": {"type": "string", "description": "The note (Markdown), at most a few paragraphs"},
                "scope": {"type": "string", "enum": ["project", "user"], "description": "`project` (default) for this repository, `user` for preferences across projects"}
            },
            "required": ["name", "description", "content"]
        }),
    }
}

/// Runs an approved `memory_write` call.
pub fn write(context: &ToolContext<'_>, args_json: &str) -> String {
    let Some(store) = context.memory else {
        return "Error: memory is disabled".to_string();
    };
    let args: serde_json::Value = match serde_json::from_str(args_json) {
        Ok(args) => args,
        Err(error) => return format!("Error: invalid arguments: {error}"),
    };
    let text = |key: &str| args.get(key).and_then(|value| value.as_str()).unwrap_or("");
    let scope = Scope::parse(text("scope")).unwrap_or(Scope::Project);
    match store.write(scope, text("name"), text("description"), text("content")) {
        Ok(path) => format!("Saved the note to {}", path.display()),
        Err(error) => format!("Error: {error:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::OffloadStore;
    use crate::context::memory::MemoryStore;

    #[tokio::test]
    async fn notes_are_written_and_read_back() {
        let temp = tempfile::tempdir().unwrap();
        let store = MemoryStore::new(Some(temp.path().join("p")), Some(temp.path().join("u")));
        let offload = OffloadStore::default();
        let context = ToolContext {
            offload: &offload,
            lsp: None,
            root: temp.path(),
            memory: Some(&store),
            rag: None,
            agent_tools: false,
            can_edit: false,
            skills: None,
            todos: None,
            board: None,
        };
        assert!(ReadMemory.available(&context));
        let saved = write(
            &context,
            r#"{"name": "style", "description": "German answers", "content": "Answer in German.", "scope": "user"}"#,
        );
        assert!(saved.starts_with("Saved the note"), "{saved}");
        let text = ReadMemory.call(&context, r#"{"name": "style"}"#).await;
        assert!(text.contains("Answer in German."));
        let missing = ReadMemory.call(&context, r#"{"name": "nope"}"#).await;
        assert!(missing.starts_with("Error: no memory note"));
        assert!(write(&context, r#"{"name": "x"}"#).starts_with("Error"));

        let found = SearchMemory
            .call(&context, r#"{"query": "german answers"}"#)
            .await;
        assert_eq!(found, "- style (user, score 1.00): German answers");
        let none = SearchMemory.call(&context, r#"{"query": "deploy"}"#).await;
        assert_eq!(none, "No memory notes match `deploy`.");

        let disabled = ToolContext {
            memory: None,
            ..context
        };
        assert!(!ReadMemory.available(&disabled));
        assert!(!SearchMemory.available(&disabled));
    }
}
