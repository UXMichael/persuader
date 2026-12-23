//! The single entry point the coder uses to offer and run tools.

use super::builtin::{self, Approval};
use super::{DenyTools, TOOL_DECLINED, ToolApprover, ToolContext, ToolExecutor};
use crate::context::memory::WRITE_TOOL;
use crate::llm::{ToolCallRequest, ToolSpec};

/// Built-in tools plus the external tools of an optional [`ToolExecutor`].
pub struct Toolbox {
    /// External tools, normally the connected MCP servers.
    pub mcp: Option<Box<dyn ToolExecutor>>,
    /// Approves external tool calls; of the built-in
    /// tools only some calls need approval.
    pub approver: Box<dyn ToolApprover>,
    /// The other agents of the team (`team_ask`), in team mode.
    pub team: Option<crate::team::TeamLink>,
}

impl Default for Toolbox {
    fn default() -> Self {
        Self {
            mcp: None,
            approver: Box::new(DenyTools),
            team: None,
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
        if let Some(spec) = self.team.as_ref().and_then(|team| team.spec()) {
            specs.push(spec);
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

    /// Title of a call shown to the user: the name, for some built-in tools
    /// with the main argument.
    pub fn title(&self, call: &ToolCallRequest) -> String {
        match builtin::find(&call.name) {
            Some(tool) => {
                let args = serde_json::from_str(&call.arguments).unwrap_or_default();
                shorten(&tool.title(&args))
            }
            None => self.display_name(&call.name),
        }
    }

    /// Whether large results of the tool are offloaded to files. Most
    /// built-in tools limit their results themselves.
    pub fn offloads_output(&self, name: &str) -> bool {
        builtin::find(name).is_none_or(|tool| tool.unbounded_output())
    }

    /// Runs `call` and returns the result text for the model. Errors,
    /// unknown tools and declined calls are reported as text as well.
    pub async fn call(&self, context: &ToolContext<'_>, call: &ToolCallRequest) -> String {
        if let Some(tool) = builtin::find(&call.name).filter(|tool| tool.available(context)) {
            let args = serde_json::from_str(&call.arguments).unwrap_or_default();
            let approved = match tool.approval(context, &args) {
                Approval::NotNeeded => true,
                Approval::Ask(label) => self.approver.approve(&label, &call.arguments).await,
                Approval::Command(command) => self.approver.approve_command(&command).await,
            };
            if !approved {
                return TOOL_DECLINED.to_string();
            }
            return tool.call(context, &call.arguments).await;
        }
        if let Some(team) = self
            .team
            .as_ref()
            .filter(|_| call.name == crate::team::TOOL)
        {
            // Asking a team member needs no approval: the member's own
            // external tool calls and memory writes still ask.
            return team.ask(&call.arguments).await;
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
        // The team members share the external tools; they go first so that
        // the tools are no longer shared when they shut down.
        self.team = None;
        if let Some(mut mcp) = self.mcp.take() {
            mcp.shutdown().await;
        }
    }
}

/// Longest title of a tool call, in characters.
const MAX_TITLE_CHARS: usize = 100;

/// One line of limited length.
fn shorten(title: &str) -> String {
    let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_TITLE_CHARS) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::OffloadStore;
    use async_trait::async_trait;
    use std::sync::{Arc, Mutex};

    /// Records the questions and approves tool calls, but no commands.
    struct Recorder(Arc<Mutex<Vec<String>>>);

    #[async_trait]
    impl ToolApprover for Recorder {
        async fn approve(&self, server_tool: &str, _args: &str) -> bool {
            self.0.lock().unwrap().push(server_tool.to_string());
            true
        }

        async fn approve_command(&self, command: &str) -> bool {
            self.0.lock().unwrap().push(format!("$ {command}"));
            false
        }
    }

    fn call(name: &str, arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "call_1".to_string(),
            name: name.to_string(),
            arguments: arguments.to_string(),
        }
    }

    #[tokio::test]
    async fn agent_tools_ask_before_private_files_commands_and_web_pages() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(".env"), "KEY=1\n").unwrap();
        std::fs::write(temp.path().join("a.txt"), "text\n").unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let toolbox = Toolbox {
            approver: Box::new(Recorder(asked.clone())),
            ..Default::default()
        };
        let offload = OffloadStore::default();
        let mut context = ToolContext {
            offload: &offload,
            lsp: None,
            root: temp.path(),
            memory: None,
            rag: None,
            agent_tools: true,
            skills: None,
        };
        let names: Vec<String> = toolbox
            .specs(&context)
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        assert_eq!(
            names,
            ["read_file", "find_files", "search_text", "run_command", "fetch_url"]
        );

        let read = call("read_file", r#"{"path": "a.txt"}"#);
        assert!(toolbox.call(&context, &read).await.ends_with("text\n"));
        assert!(asked.lock().unwrap().is_empty());
        let private = call("read_file", r#"{"path": ".env"}"#);
        assert!(toolbox.call(&context, &private).await.ends_with("KEY=1\n"));
        let command = call("run_command", r#"{"command": "echo hi > b.txt"}"#);
        assert_eq!(toolbox.call(&context, &command).await, TOOL_DECLINED);
        assert!(!temp.path().join("b.txt").exists());
        // Port 9 on this machine: refused at once, nothing leaves it.
        let page = call("fetch_url", r#"{"url": "http://127.0.0.1:9/x?y"}"#);
        assert!(toolbox.call(&context, &page).await.starts_with("Error"));
        assert_eq!(
            *asked.lock().unwrap(),
            ["read_file .env", "$ echo hi > b.txt", "fetch_url 127.0.0.1:9"]
        );

        context.agent_tools = false;
        assert!(toolbox.specs(&context).is_empty());
        assert!(toolbox.call(&context, &read).await.contains("unknown tool"));
    }

    #[test]
    fn titles_name_the_main_argument_in_one_short_line() {
        let toolbox = Toolbox::default();
        let title = |arguments: &str| toolbox.title(&call("run_command", arguments));
        assert_eq!(title(r#"{"command": "a\n  b"}"#), "run_command a b");
        assert_eq!(title("not json"), "run_command");
        let long = title(&format!(r#"{{"command": "{}"}}"#, "x".repeat(200)));
        assert_eq!(long.chars().count(), MAX_TITLE_CHARS + 3);
        assert!(toolbox.offloads_output("run_command"));
        assert!(!toolbox.offloads_output("read_file"));
    }
}
