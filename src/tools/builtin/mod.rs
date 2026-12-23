//! Built-in tools: local, read-only tools over the agent's own state.
//!
//! To add one, implement [`BuiltinTool`] and list it in [`all`].

pub mod lsp;
pub mod memory;
pub mod offload;
pub mod rag;
pub mod skill;

use super::ToolContext;
use crate::llm::ToolSpec;
use async_trait::async_trait;

#[async_trait]
pub trait BuiltinTool: Send + Sync {
    fn name(&self) -> &'static str;
    fn spec(&self) -> ToolSpec;
    /// Whether the tool is offered to the model in the current state.
    fn available(&self, context: &ToolContext<'_>) -> bool;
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
