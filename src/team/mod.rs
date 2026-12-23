//! Team mode (`--team`, config section `team`): several agents work on one
//! request.
//!
//! The config defines a team lead and one or more members. Each agent has its
//! own prompt (its role) and may have its own model and `llm` provider
//! settings; without them it uses the default model and provider. The team
//! lead is the agent the user talks to, in the terminal as in ACP mode. It
//! coordinates the team through the `team_ask` tool: it sends a member a
//! task, waits for the member's reply and decides what happens next. Members
//! can ask each other with the same tool, so they work together as their
//! prompts describe, but only the lead talks to the user.
//!
//! Every member is a [`Coder`] of its own with its own chat history, so a
//! member remembers earlier requests and works like the lead does: it edits
//! files with its edit format, auto-commits, uses the repo map, the language
//! servers, the memory and the MCP tools. The members share the lead's MCP
//! connections and its approver, so every external tool call and memory write
//! of a member asks the user exactly like one of the lead.
//!
//! An agent that is waiting for a reply cannot be asked itself (its coder is
//! busy), so a chain of requests never loops back: `team_ask` answers such a
//! request with an error and the asking agent continues without it.
//!
//! Without team mode the same tool asks subagents: the agent profiles with
//! `subagent` ([`setup_subagents`]). They only work for the agent of the chat, do
//! not ask each other, never edit while that agent may not, and follow the rules
//! of their profile. Team members follow the rules of the agent that asks.
//!
//! Members do not stream to the user as the answer: their text reaches the
//! observer as [`CoderObserver::thought`] (ACP `agent_thought_chunk`), their
//! tool calls and edits as usual. Without an observer (terminal) they print
//! like the lead.

#[cfg(test)]
mod tests;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::cli::args::Args;
use crate::coders::{Coder, CoderObserver};
use crate::llm::models::ModelSettings;
use crate::llm::{LlmBackend, ProviderBackend, ToolCallRequest, ToolSpec};
use crate::profiles::{Mode, Profile};
use crate::prompts::{SUBAGENT, TEAM_LEAD, TEAM_MEMBER, TEAM_REQUEST};
use crate::tools::approvals::Approvals;
use crate::tools::hooks::Hooks;
use crate::tools::{DenyTools, Question, ToolApprover, ToolExecutor};

/// The tool an agent uses to ask another agent of the team.
pub const TOOL: &str = "team_ask";
/// Name of the team lead when `team.lead.name` is not set.
pub const DEFAULT_LEAD_NAME: &str = "teamlead";
/// Name of the agent that asks subagents. No profile can have it.
const MAIN_AGENT: &str = "main agent";
/// Chat modes a member can work in (`architect` would need the user).
const MEMBER_MODES: [&str; 2] = ["code", "ask"];
/// Longest member description shown to the other agents.
const MAX_DESCRIPTION_CHARS: usize = 200;

/// The team lead in the config (`team.lead`).
#[derive(Debug, Clone)]
pub struct LeadConfig {
    /// Name the members know the lead by.
    pub name: Option<String>,
    /// Instructions for coordinating the team.
    pub prompt: String,
    /// Model of the lead; the default model when unset.
    pub model: Option<String>,
    /// liter-llm provider settings of the lead; the default `llm` when unset.
    pub llm: Option<liter_llm::LlmConfig>,
}

/// A team member in the config (`team.agents.<name>`).
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// One line the other agents see; the first line of `prompt` when unset.
    pub description: Option<String>,
    /// The member's role and instructions.
    pub prompt: String,
    /// Model of the member; the default model when unset.
    pub model: Option<String>,
    /// liter-llm provider settings of the member; the default `llm` when unset.
    pub llm: Option<liter_llm::LlmConfig>,
    /// `code` (default) or `ask`.
    pub mode: Option<String>,
}

/// The validated `team` config section.
#[derive(Debug, Clone)]
pub struct TeamConfig {
    pub lead_name: String,
    pub lead: LeadConfig,
    /// Members by name, sorted.
    pub agents: Vec<(String, AgentConfig)>,
}

/// The keys of one agent object: string values, the `llm` object, and an
/// error for any other key.
struct AgentEntry<'a> {
    key: String,
    object: &'a Map<String, Value>,
}

impl<'a> AgentEntry<'a> {
    fn new(key: String, value: &'a Value, allowed: &[&str]) -> Result<Self> {
        let Some(object) = value.as_object() else {
            bail!("`{key}` must be an object");
        };
        if let Some(unknown) = object.keys().find(|name| !allowed.contains(&name.as_str())) {
            bail!(
                "`{key}.{unknown}` is not a known key ({})",
                allowed.join(", ")
            );
        }
        Ok(Self { key, object })
    }

    fn string(&self, name: &str) -> Result<Option<String>> {
        match self.object.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => bail!("`{}.{name}` must be a string", self.key),
        }
    }

    fn prompt(&self) -> Result<String> {
        match self.string("prompt")? {
            Some(prompt) if !prompt.trim().is_empty() => Ok(prompt),
            Some(_) => bail!("`{}.prompt` is empty", self.key),
            None => bail!("`{}` needs a `prompt`", self.key),
        }
    }

    fn llm(&self) -> Result<Option<liter_llm::LlmConfig>> {
        match self.object.get("llm") {
            None | Some(Value::Null) => Ok(None),
            Some(llm) => serde_json::from_value(llm.clone())
                .map(Some)
                .with_context(|| format!("invalid `{}.llm`", self.key)),
        }
    }
}

impl TeamConfig {
    /// Reads and checks the `team` section: a lead with a prompt and at least
    /// one member, each with a prompt and a distinct name.
    pub fn parse(section: &Value) -> Result<Self> {
        let Some(table) = section.as_object() else {
            bail!(
                "team mode is on, but the config has no `team` section with a `lead` and `agents`"
            );
        };
        let Some(lead) = table.get("lead").filter(|lead| !lead.is_null()) else {
            bail!("team mode needs a team lead: set `team.lead` with a `prompt`");
        };
        let entry = AgentEntry::new(
            "team.lead".to_string(),
            lead,
            &["name", "prompt", "model", "llm"],
        )?;
        let lead = LeadConfig {
            name: entry.string("name")?,
            prompt: entry.prompt()?,
            model: entry.string("model")?,
            llm: entry.llm()?,
        };
        let lead_name = lead
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(DEFAULT_LEAD_NAME)
            .to_string();
        check_name(&lead_name, "team.lead.name")?;
        let members = match table.get("agents") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(members)) => members.clone(),
            Some(_) => bail!("`team.agents` must be an object of agents by name"),
        };
        if members.is_empty() {
            bail!("team mode needs at least one member in `team.agents`");
        }
        let mut agents = Vec::new();
        for (name, value) in &members {
            let key = format!("team.agents.{name}");
            check_name(name, &key)?;
            if *name == lead_name {
                bail!("the member `{name}` has the name of the team lead");
            }
            let entry = AgentEntry::new(
                key.clone(),
                value,
                &["description", "prompt", "model", "llm", "mode"],
            )?;
            let mode = entry.string("mode")?;
            if let Some(mode) = &mode
                && !MEMBER_MODES.contains(&mode.as_str())
            {
                bail!(
                    "`{key}.mode` must be one of {}, not `{mode}`",
                    MEMBER_MODES.join(", ")
                );
            }
            agents.push((
                name.clone(),
                AgentConfig {
                    description: entry.string("description")?,
                    prompt: entry.prompt()?,
                    model: entry.string("model")?,
                    llm: entry.llm()?,
                    mode,
                },
            ));
        }
        agents.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(Self {
            lead_name,
            lead,
            agents,
        })
    }
}

pub fn check_name(name: &str, key: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !valid {
        bail!("`{key}`: agent names may only contain letters, digits, `_` and `-`");
    }
    Ok(())
}

/// The members of a team. The lead's [`Coder`] owns it through its
/// [`TeamLink`]; the members link back weakly.
pub struct Team {
    lead: String,
    members: Vec<Member>,
}

struct Member {
    name: String,
    description: String,
    coder: tokio::sync::Mutex<Coder>,
    /// Set for a subagent.
    profile: Option<SubagentProfile>,
}

/// What a subagent takes from its profile when it is asked.
struct SubagentProfile {
    profile: Profile,
    /// The provider to ask for the context window of the profile's model, until
    /// that has happened: not at startup, which would wait for every server.
    probe: Mutex<Option<liter_llm::LlmConfig>>,
}

/// The state of the agent that asks.
pub struct Caller {
    pub model: ModelSettings,
    pub rules: Arc<Approvals>,
    pub can_edit: bool,
}

impl Member {
    /// Prepares `coder` for a request of `caller`.
    async fn prepare(&self, coder: &mut Coder, caller: Caller) -> Result<()> {
        let Some(SubagentProfile { profile, probe }) = &self.profile else {
            coder.tools.approvals = caller.rules;
            return Ok(());
        };
        // A profile that only the project has starts from what holds in this
        // chat, so that it cannot get around the profile the user chose.
        let rules = if profile.own {
            &coder.profiles.base_rules
        } else {
            &caller.rules
        };
        coder.tools.approvals = Arc::new(profile.rules(rules, true)?);
        let edits = caller.can_edit && profile.mode.unwrap_or(Mode::Code) == Mode::Code;
        coder.chat_mode = if edits { Mode::Code } else { Mode::Ask }.name().to_string();
        if profile.model.is_none() {
            coder.model = caller.model;
        }
        let probe = probe.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(llm) = probe
            && let Some(size) = crate::llm::served_context_window(&coder.model.name, &llm).await
        {
            coder.model.context_window = size;
        }
        Ok(())
    }
}

impl Team {
    /// Builds the team from `(name, description, coder)` and links every
    /// member's toolbox to it. Returns the link for the lead's toolbox.
    pub fn assemble(lead: &str, members: Vec<(String, String, Coder)>) -> TeamLink {
        let members = members
            .into_iter()
            .map(|(name, description, coder)| Member {
                name,
                description,
                coder: tokio::sync::Mutex::new(coder),
                profile: None,
            })
            .collect();
        let team = Arc::new(Self {
            lead: lead.to_string(),
            members,
        });
        for member in &team.members {
            if let Ok(mut coder) = member.coder.try_lock() {
                coder.tools.team = Some(TeamLink {
                    team: TeamRef::Member(Arc::downgrade(&team)),
                    agent: member.name.clone(),
                    caller: Mutex::default(),
                });
            }
        }
        TeamLink {
            team: TeamRef::Owner(team),
            agent: lead.to_string(),
            caller: Mutex::default(),
        }
    }

    /// `- name: description` lines of all members except `except`.
    fn roster(&self, except: &str) -> String {
        let lines: Vec<String> = self
            .members
            .iter()
            .filter(|member| member.name != except)
            .map(|member| format!("- {}: {}", member.name, member.description))
            .collect();
        if lines.is_empty() {
            "(none)".to_string()
        } else {
            lines.join("\n")
        }
    }
}

enum TeamRef {
    Owner(Arc<Team>),
    Member(Weak<Team>),
}

/// An agent's access to the rest of its team: the `team_ask` tool.
pub struct TeamLink {
    team: TeamRef,
    /// The agent this link belongs to.
    agent: String,
    /// Its state, for the next request.
    caller: Mutex<Option<Caller>>,
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl TeamLink {
    fn team(&self) -> Option<Arc<Team>> {
        match &self.team {
            TeamRef::Owner(team) => Some(Arc::clone(team)),
            TeamRef::Member(team) => team.upgrade(),
        }
    }

    /// Tells the state of the agent that is about to call [`Self::ask`].
    pub fn asking(&self, caller: Caller) {
        *self.caller.lock().unwrap_or_else(PoisonError::into_inner) = Some(caller);
    }

    /// The members with their models, e.g. `coder (ollama/qwen3)`.
    pub fn describe(&self) -> String {
        let Some(team) = self.team() else {
            return String::new();
        };
        team.members
            .iter()
            .map(|member| match member.coder.try_lock() {
                Ok(coder) => format!("{} ({})", member.name, coder.model.name),
                Err(_) => member.name.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The `team_ask` definition; `None` when there is nobody else to ask.
    pub fn spec(&self) -> Option<ToolSpec> {
        let team = self.team()?;
        let names: Vec<&str> = team
            .members
            .iter()
            .map(|member| member.name.as_str())
            .filter(|name| *name != self.agent)
            .collect();
        if names.is_empty() {
            return None;
        }
        let who = if team.members.iter().any(|member| member.profile.is_some()) {
            "Ask another agent, a specialist,"
        } else {
            "Ask a member of your team"
        };
        Some(ToolSpec {
            name: TOOL.to_string(),
            description: Some(format!(
                "{who} to do a task or answer a question, and wait for the reply. The member only knows what you write and the files you pass, and remembers earlier requests. Members:\n{}",
                team.roster(&self.agent)
            )),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "enum": names, "description": "The member to ask"},
                    "message": {"type": "string", "description": "The task or question, with the context the member needs"},
                    "files": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Files (relative to the project root) the member should add to its chat to read or edit"
                    }
                },
                "required": ["agent", "message"]
            }),
        })
    }

    /// Runs a `team_ask` call: the member answers the request and its reply
    /// becomes the tool result. Errors are returned as text for the model.
    pub fn ask<'a>(&'a self, args_json: &'a str) -> BoxFuture<'a, String> {
        Box::pin(async move {
            let Some(team) = self.team() else {
                return "Error: the team is no longer available".to_string();
            };
            let args: Value = match serde_json::from_str(args_json) {
                Ok(args) => args,
                Err(error) => return format!("Error: invalid arguments: {error}"),
            };
            let Some(agent) = args.get("agent").and_then(Value::as_str) else {
                return "Error: missing `agent`".to_string();
            };
            let Some(message) = args
                .get("message")
                .and_then(Value::as_str)
                .filter(|message| !message.trim().is_empty())
            else {
                return "Error: missing `message`".to_string();
            };
            if agent == self.agent {
                return "Error: you cannot ask yourself".to_string();
            }
            let Some(member) = team.members.iter().find(|member| member.name == agent) else {
                return format!(
                    "Error: unknown team member `{agent}`. Members:\n{}",
                    team.roster(&self.agent)
                );
            };
            let Ok(mut coder) = member.coder.try_lock() else {
                return format!(
                    "Error: `{agent}` is waiting for a reply in this chain of requests and cannot be asked now; continue without it or ask someone else"
                );
            };
            let caller = self
                .caller
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(caller) = caller
                && let Err(error) = member.prepare(&mut coder, caller).await
            {
                return format!("Error: `{agent}` cannot work: {error:#}");
            }
            // A request that was cancelled mid-way left its question behind.
            if coder
                .messages
                .last()
                .is_some_and(|message| message.role == "user")
            {
                coder.messages.pop();
            }
            for file in args
                .get("files")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                coder.add_file(Path::new(file), false);
            }
            announce(&coder, &format!("[{} → {agent}]", self.agent));
            if let Err(error) = coder.summarize_history().await {
                coder
                    .notices
                    .push(format!("Could not summarize the chat history: {error:#}"));
            }
            let request = TEAM_REQUEST
                .text()
                .trim_end()
                .replace("{from}", &self.agent)
                .replace("{message}", message);
            let result = coder.send(&request).await;
            for notice in coder.take_notices() {
                announce(&coder, &format!("[{agent}] {notice}"));
            }
            match result {
                Ok(reply) if reply.trim().is_empty() => format!("{agent} sent no reply."),
                Ok(reply) => reply,
                Err(error) => format!("Error: `{agent}` failed: {error:#}"),
            }
        })
    }
}

/// Shows who is working now: as thought through the observer, else on stdout.
fn announce(coder: &Coder, text: &str) {
    match &coder.observer {
        Some(observer) => observer.thought(&format!("\n\n{text}\n\n")),
        None => println!("\n{text}"),
    }
}

/// The observer of a member: passes its output on to the lead's `observer`,
/// the member's text as thought.
pub fn member_observer(observer: &Arc<dyn CoderObserver>) -> Arc<dyn CoderObserver> {
    Arc::new(MemberObserver(Arc::clone(observer)))
}

struct MemberObserver(Arc<dyn CoderObserver>);

impl CoderObserver for MemberObserver {
    fn text(&self, chunk: &str) {
        self.0.thought(chunk);
    }

    fn thought(&self, chunk: &str) {
        self.0.thought(chunk);
    }

    fn tool_call(&self, call: &ToolCallRequest, title: &str) {
        self.0.tool_call(call, title);
    }

    fn tool_result(&self, call: &ToolCallRequest, output: &str) {
        self.0.tool_result(call, output);
    }

    fn file_edit(&self, path: &Path, old: Option<&str>, new: &str) {
        self.0.file_edit(path, old, new);
    }
}

/// External tools shared by the lead and the members.
struct SharedTools(Arc<dyn ToolExecutor>);

#[async_trait]
impl ToolExecutor for SharedTools {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        self.0.tool_specs()
    }

    fn display_name(&self, exposed_name: &str) -> Option<String> {
        self.0.display_name(exposed_name)
    }

    async fn call(&self, exposed_name: &str, args_json: &str) -> Result<String> {
        self.0.call(exposed_name, args_json).await
    }

    fn describe(&self) -> String {
        self.0.describe()
    }

    /// Shuts the tools down once the last agent lets go of them.
    async fn shutdown(&mut self) {
        if let Some(tools) = Arc::get_mut(&mut self.0) {
            tools.shutdown().await;
        }
    }
}

/// The lead's approver, shared with the members.
struct SharedApprover(Arc<dyn ToolApprover>);

#[async_trait]
impl ToolApprover for SharedApprover {
    async fn approve(&self, question: Question<'_>) -> bool {
        self.0.approve(question).await
    }
}

/// Where the model settings and provider of an agent come from.
pub struct Defaults<'a> {
    pub args: &'a Args,
    /// The default provider settings (`llm` with the resolved credentials).
    pub llm: &'a liter_llm::LlmConfig,
    /// Ask the provider for the context window of models that differ from
    /// the default; off in tests, which must not touch the network.
    pub probe_context_window: bool,
    /// Creates the backend of an agent (by name) for its provider settings;
    /// [`provider_backend`] outside tests.
    pub backend: &'a BackendFactory,
}

/// Creates the LLM backend of an agent: `(agent name, provider settings)`.
pub type BackendFactory = dyn Fn(&str, liter_llm::LlmConfig) -> Box<dyn LlmBackend> + Sync;

/// The real backend: liter-llm, or the Claude Code CLI for `claude-cli` models.
pub fn provider_backend(_agent: &str, llm: liter_llm::LlmConfig) -> Box<dyn LlmBackend> {
    Box::new(ProviderBackend::new(llm))
}

/// The model settings and provider of an agent with `model` and `llm` from
/// its config; the defaults for keys it does not set.
async fn agent_model(
    model: Option<&str>,
    llm: Option<&liter_llm::LlmConfig>,
    default_settings: &ModelSettings,
    defaults: &Defaults<'_>,
) -> (ModelSettings, liter_llm::LlmConfig) {
    let model = model.map(str::trim).filter(|model| !model.is_empty());
    let config = match llm {
        Some(llm) => {
            let mut config = llm.clone();
            if let Some(secs) = defaults.args.timeout.filter(|secs| *secs > 0) {
                config.timeout_secs = Some(secs);
            }
            config
        }
        None => defaults.llm.clone(),
    };
    if model.is_none() && llm.is_none() {
        return (default_settings.clone(), config);
    }
    let mut settings = match model {
        Some(model) => ModelSettings::from_name_with_options(
            model,
            None,
            None,
            None,
            defaults.args.lazy,
            defaults.args.overeager,
        ),
        None => default_settings.clone(),
    };
    if defaults.probe_context_window
        && let Some(size) = crate::llm::served_context_window(&settings.name, &config).await
    {
        settings.context_window = size;
    }
    (settings, config)
}

fn description(agent: &AgentConfig) -> String {
    let text = agent
        .description
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            agent
                .prompt
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
        })
        .unwrap_or("");
    shorten(text)
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(MAX_DESCRIPTION_CHARS) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

/// The external tools, the approver and the hooks of the lead, shared with the members.
struct Shared {
    tools: Option<Arc<dyn ToolExecutor>>,
    approver: Arc<dyn ToolApprover>,
    /// A guard must not end where another agent does the work.
    hooks: Arc<Hooks>,
}

impl Shared {
    /// Makes those of `lead` shareable.
    fn take(lead: &mut Coder) -> Self {
        let approver = std::mem::replace(&mut lead.tools.approver, Box::new(DenyTools));
        let shared = Self {
            tools: lead.tools.mcp.take().map(Arc::from),
            approver: Arc::from(approver),
            hooks: Arc::clone(&lead.tools.hooks),
        };
        shared.give(lead);
        shared
    }

    fn give(&self, coder: &mut Coder) {
        coder.tools.mcp = self
            .tools
            .clone()
            .map(|tools| Box::new(SharedTools(tools)) as Box<dyn ToolExecutor>);
        coder.tools.approver = Box::new(SharedApprover(Arc::clone(&self.approver)));
        coder.tools.hooks = Arc::clone(&self.hooks);
    }

    /// An agent that works next to `lead`, with a chat history of its own.
    fn member(
        &self,
        lead: &Coder,
        settings: ModelSettings,
        backend: Box<dyn LlmBackend>,
        args: &Args,
    ) -> Coder {
        let mut coder = Coder::new(lead.root.clone(), settings, backend, lead.repo.clone());
        crate::configure_coder(&mut coder, args);
        // Nobody would run the commands a member suggests.
        coder.suggest_shell_commands = false;
        // The list shown is the one of the lead.
        coder.todos = None;
        coder.spinner = lead.spinner;
        coder.observer = lead.observer.as_ref().map(member_observer);
        coder.lsp = lead.lsp.clone();
        coder.undo_log = lead.undo_log.clone();
        coder.usage = Arc::clone(&lead.usage);
        coder.memory = lead.memory.clone();
        coder.skills = lead.skills.clone();
        coder.rag = lead.rag.clone();
        coder.rag_context_tokens = lead.rag_context_tokens;
        self.give(&mut coder);
        // Project instructions (CLAUDE.md, ...) and other read-only files.
        for file in &lead.files {
            if lead.read_only_files.contains(file) {
                coder.add_file(file, true);
            }
        }
        coder
    }
}

/// Lets `main` ask the agent profiles with `subagent`. Like [`setup`], call it
/// once `main` is fully set up.
pub fn setup_subagents(main: &mut Coder, defaults: &Defaults<'_>) {
    let all = Arc::clone(&main.profiles.all);
    if !all.iter().any(|(_, profile)| profile.subagent) {
        return;
    }
    let shared = Shared::take(main);
    let mut members = Vec::new();
    for (name, profile) in all.iter().filter(|(_, profile)| profile.subagent) {
        let settings = match &profile.model {
            Some(model) => ModelSettings::from_name_with_options(
                model,
                None,
                None,
                None,
                defaults.args.lazy,
                defaults.args.overeager,
            ),
            None => main.model.clone(),
        };
        let backend = (defaults.backend)(name, defaults.llm.clone());
        let mut coder = shared.member(main, settings, backend, defaults.args);
        coder.profiles.base_rules = Arc::clone(&main.profiles.base_rules);
        coder.profile_prompt = SUBAGENT
            .text()
            .replace("{name}", name)
            .replace("{prompt}", profile.prompt.trim());
        let probe = defaults.probe_context_window && profile.model.is_some();
        members.push(Member {
            name: name.to_string(),
            description: shorten(profile.summary()),
            coder: tokio::sync::Mutex::new(coder),
            profile: Some(SubagentProfile {
                profile: profile.clone(),
                probe: Mutex::new(probe.then(|| defaults.llm.clone())),
            }),
        });
    }
    main.tools.team = Some(TeamLink {
        team: TeamRef::Owner(Arc::new(Team {
            lead: MAIN_AGENT.to_string(),
            members,
        })),
        agent: MAIN_AGENT.to_string(),
        caller: Mutex::default(),
    });
}

/// Turns `lead` into the team lead and builds the members from `config`.
/// Call it once the lead is fully set up (MCP tools, approver, observer,
/// language servers, memory): the members share these.
pub async fn setup(lead: &mut Coder, config: &TeamConfig, defaults: &Defaults<'_>) {
    let default_settings = lead.model.clone();
    if config.lead.model.is_some() || config.lead.llm.is_some() {
        let (settings, llm) = agent_model(
            config.lead.model.as_deref(),
            config.lead.llm.as_ref(),
            &default_settings,
            defaults,
        )
        .await;
        // What the chat goes back to without an agent profile.
        lead.profiles.base_model = Some(settings.clone());
        lead.model = settings;
        lead.backend = (defaults.backend)(&config.lead_name, llm);
    }

    let shared = Shared::take(lead);
    let mut members = Vec::new();
    for (name, agent) in &config.agents {
        let (settings, llm) = agent_model(
            agent.model.as_deref(),
            agent.llm.as_ref(),
            &default_settings,
            defaults,
        )
        .await;
        let backend = (defaults.backend)(name, llm);
        let mut coder = shared.member(lead, settings, backend, defaults.args);
        coder.chat_mode = agent.mode.clone().unwrap_or_else(|| "code".to_string());
        members.push((name.clone(), description(agent), coder));
    }

    let link = Team::assemble(&config.lead_name, members);
    if let Some(team) = link.team() {
        for member in &team.members {
            if let Ok(mut coder) = member.coder.try_lock() {
                coder.team_prompt = TEAM_MEMBER
                    .text()
                    .replace("{name}", &member.name)
                    .replace("{lead}", &team.lead)
                    .replace("{members}", &team.roster(&member.name))
                    .replace("{prompt}", member_prompt(config, &member.name));
            }
        }
        lead.team_prompt = TEAM_LEAD
            .text()
            .replace("{name}", &team.lead)
            .replace("{members}", &team.roster(&team.lead))
            .replace("{prompt}", config.lead.prompt.trim());
    }
    lead.tools.team = Some(link);
}

fn member_prompt<'a>(config: &'a TeamConfig, name: &str) -> &'a str {
    config
        .agents
        .iter()
        .find(|(agent, _)| agent == name)
        .map(|(_, agent)| agent.prompt.trim())
        .unwrap_or("")
}
