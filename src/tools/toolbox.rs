//! The single entry point the coder uses to offer and run tools.

use super::builtin;
use super::{DenyTools, TOOL_DECLINED, ToolApprover, ToolContext, ToolExecutor};
use crate::context::memory::WRITE_TOOL;
use crate::llm::{ToolCallRequest, ToolSpec};

/// Built-in tools plus the external tools of an optional [`ToolExecutor`].
pub struct Toolbox {
    /// External tools, normally the connected MCP servers.
    pub mcp: Option<Box<dyn ToolExecutor>>,
    /// Approves external tool calls; built-in tools need no approval.
    pub approver: Box<dyn ToolApprover>,
}

impl Default for Toolbox {
    fn default() -> Self {
        Self {
            mcp: None,
            approver: Box::new(DenyTools),
        }
    }
}

impl Toolbox {
    /// Tools offered with the next request: external tools first, then the
    /// built-in tools that are available in `context`.
    pub fn specs(&self, context: &ToolContext<'_>) -> Vec<ToolSpec> {
        let mut specs = self
            .mcp
            .as_ref()
            .map(|mcp| mcp.tool_specs())
            .unwrap_or_default();
        specs.extend(
            builtin::all()
                .iter()
                .filter(|tool| tool.available(context))
                .map(|tool| tool.spec()),
        );
        if context.memory.is_some() {
            specs.push(builtin::memory::write_spec());
        }
        specs
    }

    /// Name shown to the user for a tool call: `server/tool` for external
    /// tools, the plain name for built-in and unknown tools.
    pub fn display_name(&self, name: &str) -> String {
        self.mcp
            .as_ref()
            .and_then(|mcp| mcp.display_name(name))
            .unwrap_or_else(|| name.to_string())
    }

    pub fn is_builtin(&self, name: &str) -> bool {
        builtin::find(name).is_some()
    }

    /// Runs `call` and returns the result text for the model. Errors,
    /// unknown tools and declined calls are reported as text as well.
    pub async fn call(&self, context: &ToolContext<'_>, call: &ToolCallRequest) -> String {
        if let Some(tool) = builtin::find(&call.name).filter(|tool| tool.available(context)) {
            return tool.call(context, &call.arguments).await;
        }
        if call.name == WRITE_TOOL && context.memory.is_some() {
            // Local, but it changes every later session: ask like for MCP tools.
            if !self.approver.approve(WRITE_TOOL, &call.arguments).await {
                return TOOL_DECLINED.to_string();
            }
            return builtin::memory::write(context, &call.arguments);
        }
        let Some((mcp, display)) = self
            .mcp
            .as_ref()
            .and_then(|mcp| Some((mcp, mcp.display_name(&call.name)?)))
        else {
            return format!("Error: unknown tool `{}`", call.name);
        };
        if !self.approver.approve(&display, &call.arguments).await {
            return TOOL_DECLINED.to_string();
        }
        match mcp.call(&call.name, &call.arguments).await {
            Ok(text) => text,
            Err(error) => format!("Error: {error:#}"),
        }
    }

    /// Disconnects the external tools.
    pub async fn shutdown(&mut self) {
        if let Some(mut mcp) = self.mcp.take() {
            mcp.shutdown().await;
        }
    }
}
