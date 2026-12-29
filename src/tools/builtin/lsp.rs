//! `lsp_*`: code navigation and diagnostics through the local language
//! servers ([`crate::lsp`]). They only read the code and are offered when at
//! least one language server is installed.
//!
//! Positions are given as a file, a 1-based line and the symbol name instead
//! of a column, because models count columns unreliably; the symbol is also
//! looked up a few lines around the given line.

use super::BuiltinTool;
use crate::llm::ToolSpec;
use crate::lsp::{self, LspManager};
use crate::tools::ToolContext;
use crate::utils::resolve_path;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::path::PathBuf;

fn args(args_json: &str) -> Result<Value, String> {
    serde_json::from_str(args_json).map_err(|error| format!("Error: invalid arguments: {error}"))
}

fn manager<'a>(context: &ToolContext<'a>) -> Result<&'a LspManager, String> {
    context
        .lsp
        .ok_or_else(|| "Error: language servers are disabled".to_string())
}

fn path_arg(context: &ToolContext<'_>, args: &Value) -> Result<PathBuf, String> {
    args.get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.trim().is_empty())
        .map(|path| resolve_path(context.root, path.trim()))
        .ok_or_else(|| "Error: missing `path`".to_string())
}

fn number_arg(args: &Value, key: &str) -> Option<usize> {
    match args.get(key) {
        Some(Value::Number(number)) => number.as_u64().map(|value| value as usize),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
}

fn position_spec(name: &str, description: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: Some(description.to_string()),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path relative to the project root"},
                "line": {"type": "integer", "description": "1-based line where the symbol occurs"},
                "symbol": {"type": "string", "description": "The identifier on that line, e.g. a function or type name"},
                "column": {"type": "integer", "description": "Optional 1-based column, only needed when the symbol occurs several times on the line"}
            },
            "required": ["path", "line", "symbol"]
        }),
    }
}

/// Runs a position request and formats the result with `format`.
async fn position_call(
    context: &ToolContext<'_>,
    args_json: &str,
    method: &str,
    extra: Value,
    format: fn(&LspManager, &Value) -> String,
) -> String {
    let run = async {
        let manager = manager(context)?;
        let args = args(args_json)?;
        let path = path_arg(context, &args)?;
        let line = number_arg(&args, "line").ok_or("Error: missing `line`")?;
        let symbol = args.get("symbol").and_then(Value::as_str);
        let (result, note) = manager
            .position_request(
                method,
                &path,
                line,
                symbol,
                number_arg(&args, "column"),
                extra,
            )
            .await
            .map_err(|error| format!("Error: {error:#}"))?;
        let text = format(manager, &result);
        Ok::<String, String>(match note {
            Some(note) => format!("{note}\n{text}"),
            None => text,
        })
    };
    run.await.unwrap_or_else(|error| error)
}

fn available(context: &ToolContext<'_>) -> bool {
    context.lsp.is_some_and(LspManager::has_servers)
}

pub struct Diagnostics;

#[async_trait]
impl BuiltinTool for Diagnostics {
    fn name(&self) -> &'static str {
        "lsp_diagnostics"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some(
                "Compiler/type-checker errors and warnings of a file, from its language server."
                    .to_string(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {"path": {"type": "string", "description": "File path relative to the project root"}},
                "required": ["path"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        available(context)
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let run = async {
            let manager = manager(context)?;
            let path = path_arg(context, &args(args_json)?)?;
            let diagnostics = manager
                .file_diagnostics(&path)
                .await
                .map_err(|error| format!("Error: {error:#}"))?;
            Ok::<String, String>(if diagnostics.is_empty() {
                format!("No problems in {}.", manager.display(&path))
            } else {
                manager.format_diagnostics(&diagnostics, 50)
            })
        };
        run.await.unwrap_or_else(|error| error)
    }
}

pub struct Definition;

#[async_trait]
impl BuiltinTool for Definition {
    fn name(&self) -> &'static str {
        "lsp_definition"
    }

    fn spec(&self) -> ToolSpec {
        position_spec(
            self.name(),
            "Go to the definition of a symbol (function, type, variable, ...) using the language server. Returns `path:line:column: source line` of each definition.",
        )
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        available(context)
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        position_call(
            context,
            args_json,
            "textDocument/definition",
            json!({}),
            LspManager::format_locations,
        )
        .await
    }
}

pub struct References;

#[async_trait]
impl BuiltinTool for References {
    fn name(&self) -> &'static str {
        "lsp_references"
    }

    fn spec(&self) -> ToolSpec {
        position_spec(
            self.name(),
            "Find all references to a symbol in the project using the language server, e.g. before changing a function signature. Returns `path:line:column: source line` per reference.",
        )
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        available(context)
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        position_call(
            context,
            args_json,
            "textDocument/references",
            json!({"context": {"includeDeclaration": true}}),
            LspManager::format_locations,
        )
        .await
    }
}

pub struct Hover;

#[async_trait]
impl BuiltinTool for Hover {
    fn name(&self) -> &'static str {
        "lsp_hover"
    }

    fn spec(&self) -> ToolSpec {
        position_spec(
            self.name(),
            "Show the type, signature and documentation of a symbol using the language server.",
        )
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        available(context)
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        position_call(
            context,
            args_json,
            "textDocument/hover",
            json!({}),
            |_, result| lsp::hover_text(result),
        )
        .await
    }
}

pub struct DocumentSymbols;

#[async_trait]
impl BuiltinTool for DocumentSymbols {
    fn name(&self) -> &'static str {
        "lsp_document_symbols"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some("Outline of a file (types, functions, methods with their line ranges) from its language server.".to_string()),
            parameters: json!({
                "type": "object",
                "properties": {"path": {"type": "string", "description": "File path relative to the project root"}},
                "required": ["path"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        available(context)
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let run = async {
            let manager = manager(context)?;
            let path = path_arg(context, &args(args_json)?)?;
            let result = manager
                .document_symbols(&path)
                .await
                .map_err(|error| format!("Error: {error:#}"))?;
            Ok::<String, String>(lsp::format_document_symbols(&result))
        };
        run.await.unwrap_or_else(|error| error)
    }
}

pub struct WorkspaceSymbols;

#[async_trait]
impl BuiltinTool for WorkspaceSymbols {
    fn name(&self) -> &'static str {
        "lsp_workspace_symbols"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some("Search the project for symbols (types, functions, ...) by name using the language server.".to_string()),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Symbol name or part of it"},
                    "path": {"type": "string", "description": "Any file of the language to search; needed before a language server has been used"}
                },
                "required": ["query"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        available(context)
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let run = async {
            let manager = manager(context)?;
            let args = args(args_json)?;
            let query = args.get("query").and_then(Value::as_str).unwrap_or("");
            let path = match args.get("path") {
                Some(_) => Some(path_arg(context, &args)?),
                None => None,
            };
            let symbols = manager
                .workspace_symbols(query, path.as_deref())
                .await
                .map_err(|error| format!("Error: {error:#}"))?;
            if symbols.is_empty() {
                return Ok("No symbols found.".to_string());
            }
            let lines: Vec<String> = symbols
                .iter()
                .take(100)
                .map(|symbol| {
                    let name = symbol.get("name").and_then(Value::as_str).unwrap_or("?");
                    let kind =
                        lsp::symbol_kind(symbol.get("kind").and_then(Value::as_u64).unwrap_or(0));
                    let location = symbol
                        .get("location")
                        .map(|location| manager.format_locations(location))
                        .unwrap_or_default();
                    format!("{kind} {name}: {location}")
                })
                .collect();
            Ok::<String, String>(lines.join("\n"))
        };
        run.await.unwrap_or_else(|error| error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::OffloadStore;
    use crate::lsp::client::fake;
    use crate::lsp::config::builtin_servers;

    #[tokio::test]
    async fn tools_answer_through_the_language_server() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(
            root.join("a.rs"),
            "fn outer() {\n    inner();\n}\nfn inner() {}\n",
        )
        .unwrap();
        let manager = LspManager::with_available(
            root,
            builtin_servers()
                .into_iter()
                .find(|s| s.name == "rust")
                .unwrap(),
        );
        manager.insert_client(0, root, fake::client(root).await);
        let store = OffloadStore::default();
        let context = ToolContext {
            offload: &store,
            lsp: Some(&manager),
            root,
            folders: &[],
            memory: None,
            rag: None,
            agent_tools: false,
            can_edit: false,
            skills: None,
            todos: None,
            board: None,
        };
        assert!(Definition.available(&context));
        let found = Definition
            .call(
                &context,
                r#"{"path": "a.rs", "line": "2", "symbol": "inner"}"#,
            )
            .await;
        assert_eq!(found, "a.rs:4:4: fn inner() {}");
        let references = References
            .call(
                &context,
                r#"{"path": "a.rs", "line": 2, "symbol": "inner"}"#,
            )
            .await;
        assert_eq!(references.lines().count(), 2);
        assert!(
            Hover
                .call(
                    &context,
                    r#"{"path": "a.rs", "line": 2, "symbol": "inner"}"#
                )
                .await
                .contains("fn fake()")
        );
        assert!(
            DocumentSymbols
                .call(&context, r#"{"path": "a.rs"}"#)
                .await
                .starts_with("function outer (lines 1-4)")
        );
        assert_eq!(
            Diagnostics.call(&context, r#"{"path": "a.rs"}"#).await,
            "No problems in a.rs."
        );
        assert!(
            Definition
                .call(
                    &context,
                    r#"{"path": "a.rs", "line": 2, "symbol": "missing"}"#
                )
                .await
                .starts_with("Error: `missing` not found")
        );
        assert!(
            Definition
                .call(&context, r#"{"line": 2}"#)
                .await
                .contains("missing `path`")
        );
        assert!(
            Diagnostics
                .call(&context, r#"{"path": "nope.rs"}"#)
                .await
                .contains("file not found")
        );
        let disabled = ToolContext {
            offload: &store,
            lsp: None,
            root,
            folders: &[],
            memory: None,
            rag: None,
            agent_tools: false,
            can_edit: false,
            skills: None,
            todos: None,
            board: None,
        };
        assert!(!Definition.available(&disabled));
        manager.shutdown().await;
    }
}
