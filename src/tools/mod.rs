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
//! - **Edits** (`edit_file`, `write_file`) are agent tools whose call the coder
//!   carries out, because it keeps the undo steps and commits
//!   ([`builtin::edit`]). They ask, too.
//! - **Memory writes** (`memory_write`) are local but change what every later
//!   session sees, so they need the approval of the [`ToolApprover`] too.
//! - **External tools** come from a [`ToolExecutor`], normally the
//!   [`McpManager`](crate::mcp::McpManager). Every call needs the approval of
//!   the [`ToolApprover`].
//!
//! The user's rules ([`approvals`]) come before the approver: they can let a
//! call run without a question or refuse it. Before all of this come the
//! [`hooks`] of extensions, which can change or stop a call but not approve it.

pub mod approvals;
pub mod builtin;
pub mod hooks;
mod toolbox;
#[cfg(feature = "wasm")]
mod wasm;

pub use toolbox::{Decision, Toolbox};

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
    /// The other folders the user has opened ([`crate::folders`]).
    pub folders: &'a [std::path::PathBuf],
    /// Notes kept across sessions, when memory is enabled.
    pub memory: Option<&'a MemoryStore>,
    /// The semantic search over code and documents, when enabled.
    pub rag: Option<&'a std::sync::Arc<crate::context::rag::RagIndex>>,
    /// Whether the tools that read and search the project, run commands and
    /// fetch web pages are offered.
    pub agent_tools: bool,
    /// Whether the agent may change files: not when it only answers or plans.
    pub can_edit: bool,
    /// Claude's skills, in a persuader project.
    pub skills: Option<&'a SkillStore>,
    /// The steps of the task shown to the user; `None` for team members.
    pub todos: Option<&'a builtin::todo::TodoList>,
    /// The Kanban board the team works on.
    pub board: Option<&'a crate::boards::BoardLink>,
}

/// A provider of external tools, such as the connected MCP servers.
#[async_trait]
pub trait ToolExecutor: Send + Sync {
    fn tool_specs(&self) -> Vec<ToolSpec>;
    /// Name shown to the user when asking for approval (`server/tool`).
    fn display_name(&self, exposed_name: &str) -> Option<String>;
    async fn call(&self, exposed_name: &str, args_json: &str) -> Result<String>;
    fn describe(&self) -> String;
    /// The servers with their tools.
    fn servers(&self) -> Vec<ToolServer> {
        Vec::new()
    }
    /// The MCP servers, if that is what this is.
    fn mcp_manager(&self) -> Option<&crate::mcp::McpManager> {
        None
    }
    async fn shutdown(&mut self) {}
}

/// A server that brings external tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolServer {
    pub name: String,
    pub tools: Vec<ServerTool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTool {
    /// The name on the server.
    pub name: String,
    /// The name the model knows it by.
    pub exposed: String,
    pub description: Option<String>,
}

/// A question to the user about a tool call.
#[derive(Debug, Clone, Copy)]
pub struct Question<'a> {
    pub about: About<'a>,
    /// The team member or subagent that wants to do it; empty for the agent the user
    /// talks to. Several can ask at the same time.
    pub agent: &'a str,
    /// The arguments of the call (JSON).
    pub args: &'a str,
    /// The user's rules want this question, so `--yes-always` and brave mode
    /// do not answer it.
    pub required: bool,
}

/// What the user decides about.
#[derive(Debug, Clone, Copy)]
pub enum About<'a> {
    /// A tool call by its label, e.g. `server/tool` or `fetch_url docs.rs`. An
    /// "Always allow" covers later calls with the same label.
    Tool(&'a str),
    /// A shell command. It is asked for every time, also when other tool calls
    /// are approved automatically.
    Command(&'a str),
    /// A change of a file by a tool.
    Edit(&'a builtin::edit::Edit),
}

/// Decides whether a tool call that needs approval may run. Asynchronous because the
/// ACP approver asks the editor and waits for the user's answer.
#[async_trait]
pub trait ToolApprover: Send + Sync {
    async fn approve(&self, question: Question<'_>) -> bool;
}

/// Declines every tool call that needs approval.
pub struct DenyTools;

#[async_trait]
impl ToolApprover for DenyTools {
    async fn approve(&self, _question: Question<'_>) -> bool {
        false
    }
}
