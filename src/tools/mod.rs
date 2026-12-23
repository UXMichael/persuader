//! Tools the model can call.
//!
//! Several kinds of tools are combined in a [`Toolbox`]:
//!
//! - **Built-in tools** ([`builtin`]) work on the agent's own state, for
//!   example the content offloaded from the context window, read notes and
//!   skills, or ask the local
//!   language servers about the code (definition, references, ...). They are local,
//!   read-only and trusted, so they run without asking for approval, and they
//!   are available whether or not MCP servers are connected.
//! - **Agent tools** (`agent-tools`) are built in, too: they read and search
//!   the project without approval, while running a command, fetching a web page
//!   and reading a private file ask ([`builtin::Approval`]).
//! - **Memory writes** (`memory_write`) are local but change what every later
//!   session sees, so they need the approval of the [`ToolApprover`] too.
//! - **External tools** come from a [`ToolExecutor`], normally the
//!   [`McpManager`](crate::mcp::McpManager). Every call needs the approval of
//!   the [`ToolApprover`].

pub mod builtin;
mod toolbox;

pub use toolbox::Toolbox;

use anyhow::Result;
use async_trait::async_trait;

use crate::context::OffloadStore;
use crate::context::memory::MemoryStore;
use crate::context::skills::SkillStore;
use crate::llm::ToolSpec;
use crate::lsp::LspManager;

/// Tool result sent to the model when the user declines a tool call.
pub const TOOL_DECLINED: &str = "User declined the tool call";

/// Agent state that built-in tools can read.
pub struct ToolContext<'a> {
    pub offload: &'a OffloadStore,
    /// The language servers, when enabled.
    pub lsp: Option<&'a LspManager>,
    /// Workspace root that relative paths in tool arguments refer to.
    pub root: &'a std::path::Path,
    /// Notes kept across sessions, when memory is enabled.
    pub memory: Option<&'a MemoryStore>,
    /// The semantic search over code and documents, when enabled.
    pub rag: Option<&'a std::sync::Arc<crate::context::rag::RagIndex>>,
    /// Whether the tools that read and search the project, run commands and
    /// fetch web pages are offered.
    pub agent_tools: bool,
    /// Claude's skills, in a persuader project.
    pub skills: Option<&'a SkillStore>,
}

/// A provider of external tools, such as the connected MCP servers.
#[async_trait]
pub trait ToolExecutor: Send + Sync {
    fn tool_specs(&self) -> Vec<ToolSpec>;
    /// Name shown to the user when asking for approval (`server/tool`).
    fn display_name(&self, exposed_name: &str) -> Option<String>;
    async fn call(&self, exposed_name: &str, args_json: &str) -> Result<String>;
    fn describe(&self) -> String;
    /// The MCP servers, if that is what this is and nobody shares it.
    fn as_mcp_manager(&mut self) -> Option<&mut crate::mcp::McpManager> {
        None
    }
    async fn shutdown(&mut self) {}
}

/// Decides whether a tool call that needs approval may run. Asynchronous because the
/// ACP approver asks the editor and waits for the user's answer.
#[async_trait]
pub trait ToolApprover: Send + Sync {
    async fn approve(&self, server_tool: &str, args: &str) -> bool;
    /// Asks before a shell command runs. It must ask for every command, also
    /// when other tool calls are approved automatically.
    async fn approve_command(&self, command: &str) -> bool;
}

/// Declines every tool call that needs approval.
pub struct DenyTools;

#[async_trait]
impl ToolApprover for DenyTools {
    async fn approve(&self, _server_tool: &str, _args: &str) -> bool {
        false
    }

    async fn approve_command(&self, _command: &str) -> bool {
        false
    }
}
