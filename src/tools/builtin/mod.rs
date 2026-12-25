//! Built-in tools: over the agent's own state (offloaded context, memory,
//! semantic search, language servers) and over the project and the web
//! ([`files`], [`edit`], [`command`], [`fetch`]).
//!
//! To add one, implement [`BuiltinTool`] and list it in [`all`]. A call that
//! is not local and read-only must ask the user: see [`BuiltinTool::approval`].

pub mod board;
pub mod command;
pub mod edit;
pub mod fetch;
pub mod files;
pub mod lsp;
pub mod memory;
pub mod offload;
pub mod rag;
pub mod skill;
pub mod todo;

use super::ToolContext;
use crate::llm::ToolSpec;
use async_trait::async_trait;
use serde_json::Value;

/// Whether the user is asked before a call of a built-in tool runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    /// Local and read-only.
    NotNeeded,
    /// Asks like for an external tool. The text names what is approved; an
    /// "Always allow" of the user covers later calls with the same text.
    Ask(String),
    /// Like [`Approval::Ask`], but also when the user's rules let the tool run
    /// without a question: private files.
    AskAnyway(String),
    /// A shell command: asks, also with `--yes-always` and in brave mode,
    /// unless a pattern of the user covers it.
    Command(String),
}

#[async_trait]
pub trait BuiltinTool: Send + Sync {
    fn name(&self) -> &'static str;
    fn spec(&self) -> ToolSpec;
    /// Whether the tool is offered to the model in the current state.
    fn available(&self, context: &ToolContext<'_>) -> bool;
    /// The call as shown to the user; `args` is null when they are invalid.
    fn title(&self, _args: &Value) -> String {
        self.name().to_string()
    }
    /// Asked before every call. `args` is null when they are invalid.
    fn approval(&self, _context: &ToolContext<'_>, _args: &Value) -> Approval {
        Approval::NotNeeded
    }
    /// Whether results can be so large that they are offloaded to a file,
    /// like those of external tools.
    fn unbounded_output(&self) -> bool {
        false
    }
    /// Runs the tool; errors are returned as text for the model.
    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String;
}

/// All built-in tools, in the order they are offered to the model.
pub fn all() -> &'static [&'static dyn BuiltinTool] {
    &[
        &offload::ReadOffloadedContext,
        &memory::ReadMemory,
        &memory::SearchMemory,
        &rag::SemanticSearch,
        &files::ReadFile,
        &files::FindFiles,
        &files::SearchText,
        &edit::EditFile,
        &edit::WriteFile,
        &command::RunCommand,
        &fetch::FetchUrl,
        &todo::UpdateTodos,
        &board::ReadBoard,
        &board::CommentItem,
        &board::CreateItem,
        &board::ReportItem,
        &skill::LoadSkill,
        &lsp::Diagnostics,
        &lsp::Definition,
        &lsp::References,
        &lsp::Hover,
        &lsp::DocumentSymbols,
        &lsp::WorkspaceSymbols,
    ]
}

pub fn find(name: &str) -> Option<&'static dyn BuiltinTool> {
    all().iter().copied().find(|tool| tool.name() == name)
}

/// Parses the arguments of a call; the error is the result for the model.
fn parse_args(args_json: &str) -> Result<Value, String> {
    serde_json::from_str(args_json).map_err(|error| format!("Error: invalid arguments: {error}"))
}

fn string<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

fn integer(args: &Value, key: &str) -> Option<usize> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|number| usize::try_from(number).ok())
}
