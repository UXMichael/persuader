//! The single entry point the coder uses to offer and run tools.

use super::builtin::{self, Approval};
use super::approvals::{Approvals, CommandRule, Rule};
use super::builtin::command::COMMAND_TOOL;
use super::builtin::edit::Edit;
use super::hooks::{Checked, Hooks};
use super::{
    About, DenyTools, Question, TOOL_DECLINED, ToolApprover, ToolContext, ToolExecutor,
};
use crate::context::memory::WRITE_TOOL;
use crate::llm::{ToolCallRequest, ToolSpec};
use std::sync::Arc;

/// Whether a call runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Run,
    /// The result for the model.
    Refused(String),
}

/// Built-in tools plus the external tools of an optional [`ToolExecutor`].
pub struct Toolbox {
    /// External tools, normally the connected MCP servers.
    pub mcp: Option<Box<dyn ToolExecutor>>,
    /// Approves external tool calls; of the built-in
    /// tools only some calls need approval.
    pub approver: Box<dyn ToolApprover>,
    /// The user's rules, which come before the approver.
    pub approvals: Arc<Approvals>,
    /// The programs of extensions that check calls, see [`Self::check`].
    pub hooks: Arc<Hooks>,
    /// The other agents of the team (`team_ask`), in team mode.
    pub team: Option<crate::team::TeamLink>,
    /// The name of a team member or subagent, for [`Question::agent`].
    pub agent: String,
}

impl Default for Toolbox {
    fn default() -> Self {
        Self {
            mcp: None,
            approver: Box::new(DenyTools),
            approvals: Arc::default(),
            hooks: Arc::default(),
            team: None,
            agent: String::new(),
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
        specs.retain(|spec| !self.approvals.hides(&self.display_name(&spec.name)));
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

    /// Lets the hooks see `call` before anything else happens with it, so that the
    /// user is asked about what really runs. A call that the rules forbid anyway
    /// is none of their business.
    pub async fn check(&self, call: &ToolCallRequest) -> Checked {
        let name = self.display_name(&call.name);
        if self.approvals.hides(&name) {
            return Checked::unchanged(call);
        }
        self.hooks.before(&name, call).await
    }

    /// The result of `call` as the hooks let the model and the user see it.
    pub async fn filter_result(&self, call: &ToolCallRequest, result: String) -> String {
        let name = self.display_name(&call.name);
        self.hooks.after(&name, call, result).await
    }

    /// The result of a call that the rules forbid.
    pub fn forbidden(&self, call: &ToolCallRequest) -> Option<String> {
        let name = self.display_name(&call.name);
        self.approvals.hides(&name).then(|| refused(&name))
    }

    /// Runs `call`, which [`Self::check`] has let through, and returns the result text for the model. Errors,
    /// unknown tools and declined calls are reported as text as well. Requests to other
    /// agents run in [`crate::team::TeamLink::ask`].
    pub async fn call(&self, context: &ToolContext<'_>, call: &ToolCallRequest) -> String {
        let name = self.display_name(&call.name);
        if let Some(refused) = self.forbidden(call) {
            return refused;
        }
        if let Some(tool) = builtin::find(&call.name).filter(|tool| tool.available(context)) {
            let args = serde_json::from_str(&call.arguments).unwrap_or_default();
            let decision = match tool.approval(context, &args) {
                Approval::NotNeeded => {
                    if self.approvals.rule(&name, &name) == Some(Rule::Ask) {
                        self.ask(About::Tool(&name), &call.arguments, true).await
                    } else {
                        Decision::Run
                    }
                }
                Approval::Ask(label) => self.decide(&name, &label, false, &call.arguments).await,
                Approval::AskAnyway(label) => {
                    self.decide(&name, &label, true, &call.arguments).await
                }
                Approval::Command(command) => self.decide_command(&command, &call.arguments).await,
            };
            return match decision {
                Decision::Run => tool.call(context, &call.arguments).await,
                Decision::Refused(message) => message,
            };
        }
        // Writing a note is local, but it changes every later session: ask
        // like for MCP tools.
        let writes_note = call.name == WRITE_TOOL && context.memory.is_some();
        let external = self
            .mcp
            .as_ref()
            .filter(|mcp| mcp.display_name(&call.name).is_some());
        if !writes_note && external.is_none() {
            return format!("Error: unknown tool `{}`", call.name);
        }
        if let Decision::Refused(message) = self.decide(&name, &name, false, &call.arguments).await
        {
            return message;
        }
        let Some(mcp) = external.filter(|_| !writes_note) else {
            return builtin::memory::write(context, &call.arguments);
        };
        match mcp.call(&call.name, &call.arguments).await {
            Ok(text) => text,
            Err(error) => format!("Error: {error:#}"),
        }
    }

    /// Applies the user's rules to a call that needs approval, and asks when
    /// they do not decide. `anyway`: `always` does not cover this call.
    async fn decide(&self, name: &str, label: &str, anyway: bool, args: &str) -> Decision {
        match self.approvals.rule(name, label) {
            Some(Rule::Never) => Decision::Refused(refused(label)),
            Some(Rule::Always) if !anyway => Decision::Run,
            rule => {
                let required = rule == Some(Rule::Ask);
                self.ask(About::Tool(label), args, required).await
            }
        }
    }

    async fn decide_command(&self, command: &str, args: &str) -> Decision {
        match self.approvals.command(command) {
            CommandRule::Allowed => Decision::Run,
            CommandRule::Denied(pattern) => Decision::Refused(format!(
                "{} (`{COMMAND_TOOL}`: `{pattern}`)",
                refused(command)
            )),
            CommandRule::Ask => self.ask(About::Command(command), args, true).await,
        }
    }

    /// Whether an edit that a tool has prepared is written.
    pub async fn decide_edit(&self, call: &ToolCallRequest, edit: &Edit) -> Decision {
        let label = format!("{} {}", call.name, edit.shown);
        match self.approvals.rule(&call.name, &label) {
            Some(Rule::Never) => Decision::Refused(refused(&label)),
            Some(Rule::Always) if !edit.sensitive => Decision::Run,
            rule => {
                let required = rule == Some(Rule::Ask);
                self.ask(About::Edit(edit), &call.arguments, required).await
            }
        }
    }

    async fn ask(&self, about: About<'_>, args: &str, required: bool) -> Decision {
        let question = Question {
            about,
            agent: &self.agent,
            args,
            required,
        };
        if self.approver.approve(question).await {
            Decision::Run
        } else {
            Decision::Refused(TOOL_DECLINED.to_string())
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

/// The result of a call that the rules forbid.
fn refused(what: &str) -> String {
    format!("Error: the user's rules do not allow `{what}`. Do not try to do the same another way.")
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
        async fn approve(&self, question: Question<'_>) -> bool {
            let (text, approved) = match question.about {
                About::Tool(label) => (label.to_string(), true),
                About::Command(command) => (format!("$ {command}"), false),
                About::Edit(edit) => (format!("edit {}", edit.shown), true),
            };
            self.0.lock().unwrap().push(text);
            approved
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
            folders: &[],
            memory: None,
            rag: None,
            agent_tools: true,
            can_edit: false,
            skills: None,
            todos: None,
            board: None,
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

    #[tokio::test]
    async fn rules_come_before_the_question() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(".env"), "KEY=1\n").unwrap();
        std::fs::write(temp.path().join("a.txt"), "text\n").unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut approvals = Approvals::default();
        let rules = serde_json::json!({
            "tools": {"read_file": "always", "find_files": "ask", "search_text": "never"},
            "allow_commands": ["echo *"],
            "deny_commands": ["echo secret*"],
        });
        approvals.add(&rules, true).unwrap();
        let toolbox = Toolbox {
            approver: Box::new(Recorder(asked.clone())),
            approvals: Arc::new(approvals),
            ..Default::default()
        };
        let offload = OffloadStore::default();
        let context = ToolContext {
            offload: &offload,
            lsp: None,
            root: temp.path(),
            folders: &[],
            memory: None,
            rag: None,
            agent_tools: true,
            can_edit: false,
            skills: None,
            todos: None,
            board: None,
        };
        let specs = toolbox.specs(&context);
        assert!(specs.iter().all(|spec| spec.name != "search_text"));

        let run = async |name: &str, arguments: &str| {
            toolbox.call(&context, &call(name, arguments)).await
        };
        assert!(run("read_file", r#"{"path": "a.txt"}"#).await.ends_with("text\n"));
        // `always` does not cover private files.
        run("read_file", r#"{"path": ".env"}"#).await;
        run("find_files", r#"{"pattern": "*.txt"}"#).await;
        let search = run("search_text", r#"{"pattern": "text"}"#).await;
        assert!(search.starts_with("Error: the user's rules"), "{search}");
        assert!(run("run_command", r#"{"command": "echo hi"}"#).await.contains("hi"));
        let denied = run("run_command", r#"{"command": "echo secret"}"#).await;
        assert!(denied.starts_with("Error: the user's rules"), "{denied}");
        run("run_command", r#"{"command": "echo hi > b"}"#).await;
        assert_eq!(
            *asked.lock().unwrap(),
            ["read_file .env", "find_files", "$ echo hi > b"]
        );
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
