//! `semantic_search`: finds code and document sections by meaning
//! ([`crate::context::rag`]).

use super::BuiltinTool;
use crate::context::rag::{Filter, SEARCH_TOOL, SearchResult};
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use async_trait::async_trait;

/// Most hits `semantic_search` returns.
const MAX_RESULTS: usize = 20;
/// Longest text shown per hit, in characters.
const MAX_HIT_CHARS: usize = 1_500;

pub struct SemanticSearch;

#[async_trait]
impl BuiltinTool for SemanticSearch {
    fn name(&self) -> &'static str {
        SEARCH_TOOL
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SEARCH_TOOL.to_string(),
            description: Some(
                "Search the code (definitions with their doc comments), the repository's documentation and the user's documents by meaning, in any language. Use it to find where something is implemented or documented when you do not know the exact name. Returns locations (path:line), scores and the matching text."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What you are looking for, e.g. `where are failed requests retried`"},
                    "scope": {"type": "string", "enum": ["all", "code", "docs"], "description": "Search only code or only documentation and documents (default all)"},
                    "limit": {"type": "integer", "description": "Most results (default 5)"}
                },
                "required": ["query"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.rag.is_some()
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let Some(index) = context.rag else {
            return "Error: the semantic search is disabled".to_string();
        };
        let args: serde_json::Value = match serde_json::from_str(args_json) {
            Ok(args) => args,
            Err(error) => return format!("Error: invalid arguments: {error}"),
        };
        let Some(query) = args.get("query").and_then(|query| query.as_str()) else {
            return "Error: missing `query`".to_string();
        };
        let scope = args
            .get("scope")
            .and_then(|scope| scope.as_str())
            .unwrap_or("all");
        let Some(filter) = Filter::parse(scope) else {
            return format!("Error: unknown scope `{scope}` (all, code or docs)");
        };
        let limit = args
            .get("limit")
            .and_then(|limit| limit.as_u64())
            .map_or(5, |limit| (limit as usize).clamp(1, MAX_RESULTS));
        let (index, query_text) = (index.clone(), query.to_string());
        match tokio::task::spawn_blocking(move || index.search(&query_text, filter, limit)).await {
            Ok(result) => format_search(query, &result),
            Err(error) => format!("Error: the semantic search failed: {error}"),
        }
    }
}

/// The search result as shown to the model (and by `/docs search`).
pub fn format_search(query: &str, result: &SearchResult) -> String {
    let mut text = String::new();
    if let Some(warning) = &result.warning {
        text.push_str(&format!(
            "(Embedding search unavailable, ranked by keywords: {warning})\n"
        ));
    }
    if result.hits.is_empty() {
        text.push_str(&format!("Nothing matches `{query}`."));
        return text;
    }
    for hit in &result.hits {
        let chunk = &hit.chunk;
        let mut body: String = chunk.text.chars().take(MAX_HIT_CHARS).collect();
        if body.len() < chunk.text.len() {
            body.push_str(" ...");
        }
        text.push_str(&format!(
            "### {} ({}, {}, score {:.2})\n{}\n\n",
            chunk.location(),
            chunk.source.name(),
            chunk.title,
            hit.score,
            body.trim_end()
        ));
    }
    text.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::OffloadStore;
    use crate::context::rag::RagIndex;
    use std::sync::Arc;

    #[tokio::test]
    async fn searches_documents_and_is_offered_only_when_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let docs = temp.path().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(
            docs.join("billing.md"),
            "# Billing\n\nEvery invoice is sent monthly.\n",
        )
        .unwrap();
        let index = Arc::new(RagIndex::new(
            temp.path().to_path_buf(),
            Some(docs),
            None,
            None,
        ));
        let offload = OffloadStore::default();
        let context = ToolContext {
            offload: &offload,
            lsp: None,
            root: temp.path(),
            memory: None,
            rag: Some(&index),
            agent_tools: false,
            can_edit: false,
            skills: None,
            todos: None,
            board: None,
        };
        assert!(SemanticSearch.available(&context));
        let found = SemanticSearch
            .call(&context, r#"{"query": "invoice monthly", "scope": "docs"}"#)
            .await;
        assert_eq!(
            found,
            "### .persuader/docs/billing.md:1 (project document, Billing, score 1.00)\n# Billing\n\nEvery invoice is sent monthly."
        );
        let none = SemanticSearch
            .call(&context, r#"{"query": "invoice", "scope": "code"}"#)
            .await;
        assert_eq!(none, "Nothing matches `invoice`.");
        let bad = SemanticSearch
            .call(&context, r#"{"query": "invoice", "scope": "tests"}"#)
            .await;
        assert!(bad.starts_with("Error: unknown scope"));

        let disabled = ToolContext {
            rag: None,
            ..context
        };
        assert!(!SemanticSearch.available(&disabled));
    }
}
