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
//! Each agent, the lead too, can have MCP servers of its own (`mcp_servers`) and
//! documents of its own (`team/<agent>/docs/`, see [`RagIndex::for_agent`]). By
//! default it uses them next to those that all share; `shared_mcp_servers` and
//! `shared_docs` switch that off. All servers run in one [`McpManager`]
//! and every agent sees its part of them ([`SharedTools`]). A server name stands for
//! one definition in the whole team, because the user's rules and "Always allow"
//! go by the name.
//!
//! [`McpManager`]: crate::mcp::McpManager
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
//! The config can define several teams. The one in `team` works in the chat; it and
//! those in `teams` can work on boards ([`crate::boards`]). A named team keeps the
//! documents of its agents apart from those of other teams ([`TeamConfig::agent_id`]).
//!
//! Members do not stream to the user as the answer: their text reaches the
//! observer as [`CoderObserver::thought`] (ACP `agent_thought_chunk`), their
//! tool calls and edits as usual. Without an observer (terminal) they print
//! like the lead.

mod overview;
#[cfg(test)]
mod tests;

pub use overview::{document, overview};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::cli::args::Args;
use crate::coders::{Coder, CoderObserver};
use crate::context::rag::RagIndex;
use crate::llm::models::ModelSettings;
use crate::llm::{LlmBackend, ProviderBackend, ToolCallRequest, ToolSpec};
use crate::mcp::{self, McpServerConfig};
use crate::profiles::{Mode, Profile};
use crate::prompts::{SUBAGENT, TEAM_LEAD, TEAM_MEMBER, TEAM_REQUEST};
use crate::tools::approvals::Approvals;
use crate::tools::hooks::Hooks;
use crate::tools::{DenyTools, Question, ToolApprover, ToolExecutor, ToolServer};

/// The tool an agent uses to ask another agent of the team.
pub const TOOL: &str = "team_ask";
/// Name of the team lead when `team.lead.name` is not set.
pub const DEFAULT_LEAD_NAME: &str = "teamlead";
/// How boards and clients call the team of the config section `team`.
pub const DEFAULT_TEAM: &str = "default";
/// Name of the agent that asks subagents. No profile can have it.
const MAIN_AGENT: &str = "main agent";
/// Chat modes a member can work in (`architect` would need the user).
const MEMBER_MODES: [&str; 2] = ["code", "ask"];
/// Longest member description shown to the other agents.
const MAX_DESCRIPTION_CHARS: usize = 200;

/// What an agent works with, in the config of the lead as of a member.
#[derive(Debug, Clone, PartialEq)]
pub struct Resources {
    /// MCP servers only this agent uses (and others that define the same ones).
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
    /// Whether it also uses the servers that belong to no agent.
    pub shared_mcp_servers: bool,
    /// Whether it also finds the documents that belong to no agent.
    pub shared_docs: bool,
}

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
    pub resources: Resources,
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
    pub resources: Resources,
}

/// A validated team: the config section `team`, or an entry of `teams`.
#[derive(Debug, Clone)]
pub struct TeamConfig {
    pub name: String,
    pub lead_name: String,
    pub lead: LeadConfig,
    /// Members by name, sorted.
    pub agents: Vec<(String, AgentConfig)>,
}

/// The keys that the lead and the members have.
const AGENT_KEYS: [&str; 6] = [
    "prompt",
    "model",
    "llm",
    "mcp_servers",
    "shared_mcp_servers",
    "shared_docs",
];

/// The keys of one agent object: string values, the `llm` object, and an
/// error for any other key.
struct AgentEntry<'a> {
    key: String,
    object: &'a Map<String, Value>,
}

impl<'a> AgentEntry<'a> {
    /// `own` are the keys next to those that the lead and the members have.
    fn new(key: String, value: &'a Value, own: &[&'static str]) -> Result<Self> {
        let Some(object) = value.as_object() else {
            bail!("`{key}` must be an object");
        };
        let allowed = [own, &AGENT_KEYS].concat();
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

    /// `true` when it is not set.
    fn flag(&self, name: &str) -> Result<bool> {
        match self.object.get(name) {
            None | Some(Value::Null) => Ok(true),
            Some(Value::Bool(flag)) => Ok(*flag),
            Some(_) => bail!("`{}.{name}` must be true or false", self.key),
        }
    }

    fn resources(&self) -> Result<Resources> {
        let servers = self.object.get("mcp_servers").unwrap_or(&Value::Null);
        Ok(Resources {
            mcp_servers: mcp::parse_mcp_config(servers)
                .with_context(|| format!("invalid `{}.mcp_servers`", self.key))?,
            shared_mcp_servers: self.flag("shared_mcp_servers")?,
            shared_docs: self.flag("shared_docs")?,
        })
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
    /// Reads and checks the `team` section.
    pub fn parse(section: &Value) -> Result<Self> {
        if !section.is_object() {
            bail!(
                "team mode is on, but the config has no `team` section with a `lead` and `agents`"
            );
        }
        Self::parse_as(DEFAULT_TEAM, "team", section)
    }

    /// The team `name` of the config: an entry of `teams`, or `team`.
    pub fn find(args: &Args, name: &str) -> Result<Self> {
        if name == DEFAULT_TEAM {
            return Self::parse(&args.team_config);
        }
        let Some(section) = args.teams.get(name) else {
            bail!("the config has no team `{name}` in `teams`");
        };
        let key = format!("teams.{name}");
        // It becomes a part of paths.
        check_name(name, &key)?;
        Self::parse_as(name, &key, section)
    }

    /// The names of all teams in the config, also of those with mistakes.
    pub fn names(args: &Args) -> Vec<String> {
        let team = &args.team_config;
        let default = team.get("lead").is_some() || team.get("agents").is_some();
        let named = args.teams.as_object().into_iter().flat_map(Map::keys);
        default
            .then(|| DEFAULT_TEAM.to_string())
            .into_iter()
            .chain(named.filter(|name| *name != DEFAULT_TEAM).cloned())
            .collect()
    }

    /// What an agent is called where the agents of all teams are together: the
    /// folder of its documents. No name has a dot.
    pub fn agent_id(&self, agent: &str) -> String {
        if self.name == DEFAULT_TEAM {
            agent.to_string()
        } else {
            format!("{}.{agent}", self.name)
        }
    }

    /// Reads and checks the team at `path` in the config: a lead with a prompt and
    /// at least one member, each with a prompt and a distinct name.
    fn parse_as(name: &str, path: &str, section: &Value) -> Result<Self> {
        let Some(table) = section.as_object() else {
            bail!("`{path}` must be an object with a `lead` and `agents`");
        };
        let Some(lead) = table.get("lead").filter(|lead| !lead.is_null()) else {
            bail!("team mode needs a team lead: set `{path}.lead` with a `prompt`");
        };
        let entry = AgentEntry::new(format!("{path}.lead"), lead, &["name"])?;
        let lead = LeadConfig {
            name: entry.string("name")?,
            prompt: entry.prompt()?,
            model: entry.string("model")?,
            llm: entry.llm()?,
            resources: entry.resources()?,
        };
        let lead_name = lead
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(DEFAULT_LEAD_NAME)
            .to_string();
        check_name(&lead_name, &format!("{path}.lead.name"))?;
        let members = match table.get("agents") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(members)) => members.clone(),
            Some(_) => bail!("`{path}.agents` must be an object of agents by name"),
        };
        if members.is_empty() {
            bail!("team mode needs at least one member in `{path}.agents`");
        }
        let mut agents = Vec::new();
        for (member, value) in &members {
            let key = format!("{path}.agents.{member}");
            check_name(member, &key)?;
            if *member == lead_name {
                bail!("the member `{member}` has the name of the team lead");
            }
            let entry = AgentEntry::new(key.clone(), value, &["description", "mode"])?;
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
                member.clone(),
                AgentConfig {
                    description: entry.string("description")?,
                    prompt: entry.prompt()?,
                    model: entry.string("model")?,
                    llm: entry.llm()?,
                    mode,
                    resources: entry.resources()?,
                },
            ));
        }
        agents.sort_by(|a, b| a.0.cmp(&b.0));
        let config = Self {
            name: name.to_string(),
            lead_name,
            lead,
            agents,
        };
        config.own_servers()?;
        Ok(config)
    }

    /// The resources of all agents by name, the lead first.
    fn resources(&self) -> impl Iterator<Item = (&str, &Resources)> {
        let members = self
            .agents
            .iter()
            .map(|(name, agent)| (name.as_str(), &agent.resources));
        std::iter::once((self.lead_name.as_str(), &self.lead.resources)).chain(members)
    }

    /// The MCP servers that belong to agents. The user allows the tools of a server
    /// by its name, so two agents cannot give different servers the same one.
    fn own_servers(&self) -> Result<BTreeMap<String, McpServerConfig>> {
        let mut servers: BTreeMap<String, McpServerConfig> = BTreeMap::new();
        for (agent, resources) in self.resources() {
            for (name, server) in &resources.mcp_servers {
                if servers.get(name).is_some_and(|other| other != server) {
                    bail!(
                        "the MCP server `{name}` of the agent `{agent}` is defined differently by another agent of the team; give it another name"
                    );
                }
                servers.insert(name.clone(), server.clone());
            }
        }
        Ok(servers)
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

/// Checks how [`TeamConfig::agent_id`] names an agent: `<agent>` or `<team>.<agent>`.
pub fn check_agent_id(id: &str, key: &str) -> Result<()> {
    match id.split_once('.') {
        Some((team, agent)) => check_name(team, key).and_then(|()| check_name(agent, key)),
        None => check_name(id, key),
    }
}

/// The members of a team. The lead's [`Coder`] owns it through its
/// [`TeamLink`]; the members link back weakly.
pub struct Team {
    /// [`TeamConfig::name`]; empty for subagents.
    name: String,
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
    pub fn assemble(name: &str, lead: &str, members: Vec<(String, String, Coder)>) -> TeamLink {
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
            name: name.to_string(),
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

    /// Lets the members forget what they were asked, for work that has nothing to do
    /// with it.
    pub fn reset(&self) {
        for member in self.team().iter().flat_map(|team| &team.members) {
            if let Ok(mut coder) = member.coder.try_lock() {
                coder.reset();
            }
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

/// The part of the team's external tools that one agent has.
struct SharedTools {
    tools: Arc<dyn ToolExecutor>,
    /// Servers of other agents, or the shared ones.
    hidden_servers: HashSet<String>,
    /// Their tools, by the name the model would know them by.
    hidden: HashSet<String>,
}

impl SharedTools {
    fn new(tools: Arc<dyn ToolExecutor>, hidden_servers: HashSet<String>) -> Self {
        let hidden = tools
            .servers()
            .into_iter()
            .filter(|server| hidden_servers.contains(&server.name))
            .flat_map(|server| server.tools)
            .map(|tool| tool.exposed)
            .collect();
        Self {
            tools,
            hidden_servers,
            hidden,
        }
    }
}

#[async_trait]
impl ToolExecutor for SharedTools {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        let mut specs = self.tools.tool_specs();
        specs.retain(|spec| !self.hidden.contains(&spec.name));
        specs
    }

    fn display_name(&self, exposed_name: &str) -> Option<String> {
        if self.hidden.contains(exposed_name) {
            return None;
        }
        self.tools.display_name(exposed_name)
    }

    async fn call(&self, exposed_name: &str, args_json: &str) -> Result<String> {
        if self.hidden.contains(exposed_name) {
            bail!("unknown tool `{exposed_name}`");
        }
        self.tools.call(exposed_name, args_json).await
    }

    fn describe(&self) -> String {
        if self.hidden_servers.is_empty() {
            self.tools.describe()
        } else {
            mcp::describe_servers(&self.servers())
        }
    }

    fn servers(&self) -> Vec<ToolServer> {
        let mut servers = self.tools.servers();
        servers.retain(|server| !self.hidden_servers.contains(&server.name));
        servers
    }

    /// Shuts the tools down once the last agent lets go of them.
    async fn shutdown(&mut self) {
        if let Some(tools) = Arc::get_mut(&mut self.tools) {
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
    /// Receives progress such as the OAuth sign-in of an agent's MCP server.
    pub notify: &'a dyn Fn(&str),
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
    /// The semantic search that belongs to no agent.
    rag: Option<Arc<RagIndex>>,
    /// The agents' own servers that are connected.
    own_servers: HashSet<String>,
}

impl Shared {
    /// Makes those of `lead` shareable. `own_servers` are the connected servers that
    /// belong to agents.
    fn take(lead: &mut Coder, own_servers: HashSet<String>) -> Self {
        let approver = std::mem::replace(&mut lead.tools.approver, Box::new(DenyTools));
        let shared = Self {
            tools: lead.tools.mcp.take().map(Arc::from),
            approver: Arc::from(approver),
            hooks: Arc::clone(&lead.tools.hooks),
            rag: lead.rag.clone(),
            own_servers,
        };
        shared.give(lead, None);
        shared
    }

    /// The servers an agent does not see.
    fn hidden_servers(&self, resources: Option<&Resources>) -> HashSet<String> {
        let (Some(resources), Some(tools)) = (resources, &self.tools) else {
            return HashSet::new();
        };
        let sees = |name: &String| {
            if self.own_servers.contains(name) {
                resources.mcp_servers.contains_key(name)
            } else {
                resources.shared_mcp_servers
            }
        };
        let names = tools.servers().into_iter().map(|server| server.name);
        names.filter(|name| !sees(name)).collect()
    }

    /// Gives the agent `coder` its part. `agent`: its [`TeamConfig::agent_id`] and
    /// resources; without them it gets everything.
    fn give(&self, coder: &mut Coder, agent: Option<(&str, &Resources)>) {
        let hidden = self.hidden_servers(agent.map(|(_, resources)| resources));
        coder.tools.mcp = self
            .tools
            .clone()
            .map(|tools| Box::new(SharedTools::new(tools, hidden)) as Box<dyn ToolExecutor>);
        coder.rag = match (&self.rag, agent) {
            (Some(rag), Some((id, resources))) => {
                Some(Arc::new(rag.for_agent(id, resources.shared_docs)))
            }
            (rag, _) => rag.clone(),
        };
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
        agent: Option<(&str, &Resources)>,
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
        coder.rag_context_tokens = lead.rag_context_tokens;
        self.give(&mut coder, agent);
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
    let shared = Shared::take(main, HashSet::new());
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
        let mut coder = shared.member(main, settings, backend, defaults.args, None);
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
            name: String::new(),
            lead: MAIN_AGENT.to_string(),
            members,
        })),
        agent: MAIN_AGENT.to_string(),
        caller: Mutex::default(),
    });
}

/// Starts the MCP servers of the agents next to those of `lead` and returns the names
/// of the connected ones. What does not work becomes a notice of `lead`.
async fn connect_own_servers(
    lead: &mut Coder,
    config: &TeamConfig,
    defaults: &Defaults<'_>,
) -> HashSet<String> {
    // `parse` has checked them.
    let mut servers = config.own_servers().unwrap_or_default();
    if !defaults.args.mcp || servers.is_empty() {
        return HashSet::new();
    }
    let connected = lead.tools.mcp.as_ref().map(|tools| tools.servers());
    let connected = connected.unwrap_or_default();
    servers.retain(|name, _| {
        let taken = defaults.args.mcp_servers.get(name).is_some()
            || connected.iter().any(|server| server.name == *name);
        if taken {
            lead.notices.push(format!(
                "The MCP server `{name}` of a team agent was not started: a server that all agents share has the same name. Give it another one."
            ));
        }
        !taken
    });
    let mut names: HashSet<String> = servers.keys().cloned().collect();
    let timeout = crate::mcp_timeout(defaults.args);
    let failed = mcp::connect_more(&mut lead.tools, servers, timeout, defaults.notify).await;
    for (name, error) in failed {
        names.remove(&name);
        lead.notices.push(mcp::unavailable(&name, &error));
    }
    names
}

/// The description of a member with the servers only it has, so that the others
/// know what to ask it for.
fn with_servers(description: String, agent: &AgentConfig, connected: &HashSet<String>) -> String {
    let servers = agent.resources.mcp_servers.keys();
    let names: Vec<&str> = servers
        .filter(|name| connected.contains(*name))
        .map(String::as_str)
        .collect();
    if names.is_empty() {
        return description;
    }
    format!("{description} (has the tools of {})", names.join(", "))
        .trim_start()
        .to_string()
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

    let own_servers = connect_own_servers(lead, config, defaults).await;
    let shared = Shared::take(lead, own_servers);
    let lead_id = config.agent_id(&config.lead_name);
    shared.give(lead, Some((&lead_id, &config.lead.resources)));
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
        let id = config.agent_id(name);
        let resources = Some((id.as_str(), &agent.resources));
        let mut coder = shared.member(lead, settings, backend, defaults.args, resources);
        coder.chat_mode = agent.mode.clone().unwrap_or_else(|| "code".to_string());
        coder.board = lead.board.as_ref().map(|board| board.for_member(name));
        members.push((
            name.clone(),
            with_servers(description(agent), agent, &shared.own_servers),
            coder,
        ));
    }

    let link = Team::assemble(&config.name, &config.lead_name, members);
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
