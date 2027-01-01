//! Agent Client Protocol (ACP) mode: `persuader --acp` (or `-acp`).
//!
//! Editors such as Zed, JetBrains IDEs (`~/.jetbrains/acp.json`) or VS Code
//! extensions start persuader as a subprocess and talk JSON-RPC to it on
//! stdin/stdout (<https://agentclientprotocol.com>, protocol version 1). Each
//! `session/new` creates its own [`Coder`] for the session's working
//! directory, so the edit formats, git auto-commits, repo map and MCP tools
//! work as in the terminal. What differs:
//!
//! - stdout belongs to the protocol. Streamed replies, tool calls and file
//!   edits reach the editor as `session/update` notifications through a
//!   [`CoderObserver`]; warnings go to stderr, which editors keep in their
//!   agent logs.
//! - External (MCP) tool calls are approved in the editor through
//!   `session/request_permission`, unless the user's rules (`approvals`),
//!   `--yes-always` or `--brave` decide. The question carries the kind of the
//!   call and, for an edit, its diff.
//! - `additionalDirectories` of `session/new` and `session/load` are folders the agent
//!   works in besides `cwd` ([`crate::folders`]).
//! - MCP servers the editor passes in `session/new` are connected in
//!   addition to `[mcp_servers]` from the config (config entries win on a
//!   name clash).
//! - Servers of the project's `.mcp.json` that the user has not decided about
//!   are asked for with the first prompt, because only then the client knows
//!   the session. The team is set up after that, as it shares the tools.
//! - Extensions that are new or have changed are asked for with the next prompt,
//!   and what the user allows or switches off elsewhere applies from then on, too
//!   ([`crate::extensions`]).
//! - The chat modes `code`, `ask` and `architect` are offered as session
//!   modes, the model and the mode as config options ([`options`]).
//!   In architect mode the editor is asked whether the editor model
//!   should implement the plan.
//! - Slash commands that need no terminal are announced with
//!   `available_commands_update` and arrive as a prompt `/name arguments`
//!   ([`commands`]).
//! - There is no terminal, so suggested shell commands are not run and
//!   `--auto-test` does not apply.
//! - In team mode ([`crate::team`]) each session gets its own team once its
//!   observer and approver are set ([`SessionFactory::finish`]). Member
//!   replies arrive as `agent_thought_chunk`; their tool calls come while
//!   the lead's `team_ask` call runs and name the member in `_meta.persuader.agent`.
//!   Several members can work and ask for permission at the same time.
//! - Sessions are stored and can be listed, reopened and deleted
//!   ([`sessions`]).
//! - After every request `usage_update` tells how full the context window is and
//!   what the session has cost. What an answer used, and the tokens of the
//!   session, follow the answer in the `_meta` of a `session_info_update`
//!   (`persuader.usage`, see [`Usage`](crate::llm::usage::Usage)); stored sessions replay it.
//! - The steps the agent keeps with `update_todos` arrive as `plan`.
//! - What ACP lacks are extension methods named `_persuader/...`: [`files`],
//!   [`undo`], [`knowledge`], and `_persuader/team/get`: the agents of the team with
//!   their prompts, tools and documents ([`crate::team::overview`]), also when team mode
//!   is off, and `null` when the config has none. `team` names another team of the config,
//!   and `teams` in the result are the names of all.
//! - `persuader --acp --board <board>` works on a Kanban board: the prompt `/board next`
//!   lets the team do the next work item ([`crate::boards`]).

mod commands;
pub(crate) mod files;
mod knowledge;
mod options;
mod rpc;
mod sessions;
mod undo;

use anyhow::{Context, Result};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::boards::{Request, work_next};
use crate::cli::args::Args;
use crate::cli::commands::skill_message;
use crate::cli::errors::describe_send_error;
use crate::coders::{Coder, CoderObserver, ContextFill};
use crate::llm::models::{ModelSettings, WindowSource};
use crate::llm::usage::{UsageLog, UsageMeter};
use crate::llm::{ProviderBackend, ToolCallRequest};
use crate::mcp::project::{Choice, FILE, ProjectMcp, ProjectServer};
use crate::repo::GitRepo;
use crate::team::{DEFAULT_TEAM, TeamConfig};
use crate::tools::approvals::patterns_for;
use crate::tools::builtin::edit;
use crate::tools::builtin::todo::{Todo, TodoList};
use crate::tools::{About, Question, TOOL_DECLINED, ToolApprover};
use crate::utils::model_path;
use persuader_extensions::{self as extension, Extension, Extensions};
use persuader_models::library::Library;
use rpc::{Connection, METHOD_NOT_FOUND, RESOURCE_NOT_FOUND, RpcError};
use sessions::{Recorder, Store, Stored};

/// The ACP protocol version this agent speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// Longest tool output shown in the editor; the model gets the full text.
const MAX_TOOL_OUTPUT_CHARS: usize = 8_000;

/// Chat modes offered as ACP session modes: `(id, name, description)`.
const MODES: [(&str, &str, &str); 3] = [
    (
        "code",
        "Code",
        "Edit files in the chat and commit the changes",
    ),
    ("ask", "Ask", "Answer questions without editing files"),
    (
        "architect",
        "Architect",
        "Plan changes, then let the editor model implement them",
    ),
];

/// Everything from startup that a new session needs.
pub struct AgentSetup {
    pub args: Args,
    pub settings: ModelSettings,
    pub llm_config: persuader_models::config::LlmConfig,
    pub api_key_configured: bool,
    /// The team in team mode (`--team`).
    pub team: Option<TeamConfig>,
}

/// Creates the coder for a new session.
#[async_trait(?Send)]
pub trait SessionFactory {
    /// A coder working in `cwd` and the other `folders`. `editor_mcp_servers` are the MCP servers the
    /// editor passed, in the `[mcp_servers]` config format.
    async fn create(
        &self,
        cwd: &Path,
        folders: &[PathBuf],
        editor_mcp_servers: Map<String, Value>,
    ) -> Result<Coder>;
    /// Completes the coder once the session's observer and approver are set,
    /// which the team members share (see [`crate::team`]).
    async fn finish(&self, _coder: &mut Coder) -> Result<()> {
        Ok(())
    }
    /// The servers of the project's `.mcp.json` that are still to be asked for.
    fn project_mcp(&self, _cwd: &Path, _editor_mcp_servers: &Map<String, Value>) -> ProjectMcp {
        ProjectMcp::default()
    }
    /// The extensions for a session in `cwd`.
    fn extensions(&self, _cwd: &Path) -> Extensions {
        Extensions::default()
    }
    /// Sets up the subagents again after the agent profiles have changed.
    fn renew_subagents(&self, _coder: &mut Coder) {}
    /// Whether MCP servers are used at all.
    fn uses_mcp(&self) -> bool {
        true
    }
    /// Limit for starting an MCP server.
    fn mcp_timeout(&self) -> Duration {
        Duration::from_secs(crate::MCP_TIMEOUT_SECS)
    }
    /// The team `name` of the config, or the one of the chat, and whether it works
    /// in the sessions of this agent.
    fn team(&self, _name: Option<&str>) -> Result<Option<(TeamConfig, bool)>> {
        Ok(None)
    }
    /// The names of all teams in the config.
    fn team_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// Whether external tool calls run without asking (`--yes-always`, `--brave`).
    fn auto_approve(&self) -> bool;
    fn api_key_configured(&self) -> bool;
    /// Changes the model for the rest of the session.
    async fn switch_model(&self, coder: &mut Coder, model: &str) {
        coder.model = ModelSettings::from_name(model, Some(&coder.model.edit_format));
    }
    /// The user's model library.
    fn library(&self) -> Library {
        Library::default()
    }
    /// Where sessions are stored; `None` does not store them.
    fn sessions_dir(&self) -> Option<PathBuf> {
        None
    }
    /// Where the usage of all requests is written down; `None` does not.
    fn usage_dir(&self) -> Option<PathBuf> {
        None
    }
}

impl AgentSetup {
    fn team_defaults(&self) -> crate::team::Defaults<'_> {
        crate::team::Defaults {
            args: &self.args,
            llm: &self.llm_config,
            probe_context_window: true,
            backend: &crate::team::provider_backend,
            notify: &|message| eprintln!("{message}"),
        }
    }
}

#[async_trait(?Send)]
impl SessionFactory for AgentSetup {
    async fn create(
        &self,
        cwd: &Path,
        folders: &[PathBuf],
        editor_mcp_servers: Map<String, Value>,
    ) -> Result<Coder> {
        let args = &self.args;
        let repo = if args.no_git {
            None
        } else {
            GitRepo::discover(cwd)
        };
        let mut coder = Coder::new(
            cwd.to_path_buf(),
            self.settings.clone(),
            Box::new(ProviderBackend::new(self.llm_config.clone())),
            repo,
        );
        crate::configure_coder(&mut coder, args);
        crate::open_folders(args, &mut coder, folders);
        crate::setup_profiles(&mut coder, args)?;
        let servers = self.configured_servers(&editor_mcp_servers);
        crate::connect_mcp(
            args,
            &servers,
            &mut coder,
            &|warning| eprintln!("Warning: {warning}"),
            &|message| eprintln!("{message}"),
        )
        .await;
        // Those the user has always allowed; `project_mcp` returns the rest.
        let mut project = crate::project_mcp(args, cwd, &servers, &|warning| {
            eprintln!("Warning: {warning}")
        });
        let notify = |message: &str| eprintln!("{message}");
        for warning in project
            .connect(&mut coder.tools, crate::mcp_timeout(args), &notify)
            .await
        {
            eprintln!("Warning: {warning}");
        }
        crate::setup_lsp(args, &mut coder, &|warning| eprintln!("Warning: {warning}"));
        crate::setup_memory(args, &mut coder);
        crate::setup_skills(args, &mut coder);
        // Those the user has allowed before; `open_session` asks about the rest.
        let installed = self.extensions(cwd);
        for warning in crate::setup_extensions(args, &mut coder, installed, &notify).await {
            eprintln!("Warning: {warning}");
        }
        crate::setup_board(args, &mut coder, cwd, self.team.as_ref())?;
        for file in &args.files {
            coder.add_file(file, false);
        }
        for file in &args.read {
            coder.add_file(file, true);
        }
        Ok(coder)
    }

    async fn finish(&self, coder: &mut Coder) -> Result<()> {
        let defaults = self.team_defaults();
        match &self.team {
            Some(team) => crate::team::setup(coder, team, &defaults).await,
            None => crate::team::setup_subagents(coder, &defaults),
        }
        Ok(())
    }

    fn renew_subagents(&self, coder: &mut Coder) {
        crate::team::renew_subagents(coder, &self.team_defaults());
    }

    fn team(&self, name: Option<&str>) -> Result<Option<(TeamConfig, bool)>> {
        match (&self.team, &self.args.team_config) {
            (Some(team), _) if name.is_none_or(|name| name == team.name) => {
                Ok(Some((team.clone(), true)))
            }
            (_, _) if name.is_some_and(|name| name != DEFAULT_TEAM) => {
                TeamConfig::find(&self.args, name.unwrap_or_default())
                    .map(|team| Some((team, false)))
            }
            // Only `enabled`, or no section at all, is no mistake.
            (_, section) if section.get("lead").is_none() && section.get("agents").is_none() => {
                Ok(None)
            }
            (_, section) => TeamConfig::parse(section).map(|team| Some((team, false))),
        }
    }

    fn team_names(&self) -> Vec<String> {
        TeamConfig::names(&self.args)
    }

    fn project_mcp(&self, cwd: &Path, editor_mcp_servers: &Map<String, Value>) -> ProjectMcp {
        let servers = self.configured_servers(editor_mcp_servers);
        // `create` has already warned about unreadable files.
        crate::project_mcp(&self.args, cwd, &servers, &|_| {})
    }

    fn extensions(&self, cwd: &Path) -> Extensions {
        if self.args.extensions {
            crate::extensions::load(&self.args.options_dir(cwd))
        } else {
            Extensions::default()
        }
    }

    fn uses_mcp(&self) -> bool {
        self.args.mcp
    }

    fn mcp_timeout(&self) -> Duration {
        crate::mcp_timeout(&self.args)
    }

    fn auto_approve(&self) -> bool {
        self.args.yes_always || self.args.brave
    }

    fn api_key_configured(&self) -> bool {
        self.api_key_configured
    }

    async fn switch_model(&self, coder: &mut Coder, model: &str) {
        let args = &self.args;
        let mut settings = ModelSettings::from_name_with_options(
            model,
            args.chat_edit_format(),
            args.editor_model.as_deref(),
            args.editor_format(),
            args.lazy,
            args.overeager,
        );
        // The metadata was read at startup; the app may have added the model since.
        let own = self.library().models.get(&settings.name).cloned();
        let own = own.and_then(|model| usize::try_from(model.context_window?).ok());
        let served = crate::llm::served_context_window(&settings.name, &self.llm_config).await;
        if let Some(size) = own {
            settings.context_window = size;
            settings.window_source = WindowSource::Known;
        }
        settings.adopt_window(served, false);
        coder.model = settings;
    }

    fn library(&self) -> Library {
        Library::load_user().unwrap_or_else(|error| {
            eprintln!("Warning: {error:#}");
            Library::default()
        })
    }

    fn sessions_dir(&self) -> Option<PathBuf> {
        Some(crate::context::embeddings::state_dir()?.join("sessions"))
    }

    fn usage_dir(&self) -> Option<PathBuf> {
        crate::usage_dir()
    }
}

impl AgentSetup {
    /// `mcp_servers` of the config and those of the editor; the config wins.
    fn configured_servers(&self, editor_mcp_servers: &Map<String, Value>) -> Value {
        let mut servers = editor_mcp_servers.clone();
        if let Some(configured) = self.args.mcp_servers.as_object() {
            servers.extend(configured.clone());
        }
        Value::Object(servers)
    }
}

/// Runs the ACP agent on stdin/stdout until the editor closes the connection.
pub async fn serve_stdio(setup: AgentSetup) -> Result<()> {
    serve(tokio::io::stdin(), tokio::io::stdout(), &setup).await
}

struct Session {
    coder: Coder,
    /// Until the first prompt, when there is something to ask: the servers of the
    /// project. See [`ask_undecided`].
    incomplete: Option<ProjectMcp>,
    updates: Arc<SessionUpdates>,
    /// The model of the config, in team mode that of the lead.
    default_model: ModelSettings,
}

impl Session {
    fn options(&self, factory: &dyn SessionFactory) -> Value {
        options::state(&self.coder, &self.default_model.name, factory)
    }

    /// Sets up the team. It starts from the configured model, whatever was
    /// chosen for this session before; that choice stays.
    async fn finish(&mut self, factory: &dyn SessionFactory) -> Result<(), RpcError> {
        let chosen = std::mem::replace(&mut self.coder.model, self.default_model.clone());
        let result = factory.finish(&mut self.coder).await;
        let configured = std::mem::replace(&mut self.default_model, self.coder.model.clone());
        if chosen.name != configured.name {
            self.coder.model = chosen;
        }
        result.map_err(|error| RpcError::internal(format!("{error:#}")))
    }

    /// The commands to announce once the client knows the session.
    fn announcement(&self) -> (Arc<SessionUpdates>, Value) {
        (Arc::clone(&self.updates), commands::available(&self.coder))
    }

    /// Sends what the chat takes of the context window after a change between
    /// two answers. Before the first answer it is not known.
    fn update_context(&mut self) {
        if self.coder.context_used > 0 {
            self.coder.update_context_used();
            self.send_context();
        }
    }

    /// Shows the steps of a stored session again.
    fn send_todos(&self) {
        let todos = self.coder.todos.as_ref().map(TodoList::get);
        if let Some(todos) = todos.filter(|todos| !todos.is_empty()) {
            self.updates.todos(&todos);
        }
    }

    fn send_context(&self) {
        if self.coder.context_used > 0 {
            self.updates.context(self.coder.context_fill());
        }
    }

    /// Stores the session; a failure must not end the conversation.
    fn save(&self) {
        let updates = &self.updates;
        let next_tool_call = updates.next_tool_call.load(Ordering::Relaxed);
        if let Err(error) = updates.recorder.save(
            &updates.session_id,
            &updates.root,
            &self.coder,
            &self.default_model.name,
            next_tool_call,
        ) {
            eprintln!("Warning: {error:#}");
        }
    }
}

/// Runs the ACP agent on a byte stream until the client closes it.
pub async fn serve<R, W>(reader: R, writer: W, factory: &dyn SessionFactory) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let rpc::Transport {
        connection,
        mut requests,
        writer,
    } = rpc::start(reader, writer);
    let mut sessions: BTreeMap<String, Session> = BTreeMap::new();
    let mut next_session = 0u64;
    let store = factory.sessions_dir().map(Store);
    while let Some(mut request) = requests.recv().await {
        let params = &request.params;
        let mut opened = None;
        let result = match request.method.as_str() {
            "initialize" => Ok(initialize_result(store.is_some())),
            "authenticate" => Ok(json!({})),
            "session/new" => {
                next_session += 1;
                let id = new_session_id(next_session);
                open_session(params, &id, None, &store, factory, &connection)
                    .await
                    .map(|session| {
                        opened = Some(session.announcement());
                        let result = json!({
                            "sessionId": id,
                            "modes": modes_state(&session.coder.chat_mode),
                            "configOptions": session.options(factory),
                        });
                        sessions.insert(id, session);
                        result
                    })
            }
            "session/load" if store.is_some() => match stored_session(&store, params) {
                Ok((id, stored)) => {
                    // Opened again: the old one would go on using its servers.
                    if let Some(mut old) = sessions.remove(&id) {
                        crate::shutdown_mcp(&mut old.coder).await;
                    }
                    open_session(params, &id, Some(stored), &store, factory, &connection)
                        .await
                        .map(|session| {
                            session.updates.replay();
                            session.send_context();
                            session.send_todos();
                            opened = Some(session.announcement());
                            let result = json!({
                                "modes": modes_state(&session.coder.chat_mode),
                                "configOptions": session.options(factory),
                            });
                            sessions.insert(id, session);
                            result
                        })
                }
                Err(error) => Err(error),
            },
            "session/list" if store.is_some() => {
                let cwd = params.get("cwd").and_then(Value::as_str).map(Path::new);
                let listed = store.as_ref().map(|store| store.list(cwd));
                Ok(json!({"sessions": listed.unwrap_or_default()}))
            }
            "session/delete" if store.is_some() => session_id(params).and_then(|id| {
                if let Some(open) = sessions.get(id) {
                    open.updates.recorder.forget();
                }
                store
                    .as_ref()
                    .map_or(Ok(()), |store| store.delete(id))
                    .map(|()| json!({}))
                    .map_err(|error| RpcError::internal(format!("{error:#}")))
            }),
            "session/set_mode" => session_for(&mut sessions, params).and_then(|session| {
                let mode = params.get("modeId").and_then(Value::as_str).unwrap_or("");
                if MODES.iter().any(|(id, _, _)| *id == mode) {
                    session.coder.chat_mode = mode.to_string();
                    Ok(json!({}))
                } else {
                    Err(RpcError::invalid_params(format!("unknown mode `{mode}`")))
                }
            }),
            "session/set_config_option" => match session_for(&mut sessions, params) {
                Ok(session) => {
                    let mode = session.coder.chat_mode.clone();
                    let result = options::set(&mut session.coder, params, factory).await;
                    session.updates.changed(&session.coder, &mode);
                    result.map(|()| json!({"configOptions": session.options(factory)}))
                }
                Err(error) => Err(error),
            },
            "session/prompt" => match session_for(&mut sessions, params) {
                Ok(session) => {
                    let cancelled = request.cancelled.take();
                    let state = |session: &Session| {
                        let Session { coder, .. } = session;
                        let default = session.default_model.name.clone();
                        let profile = coder.profiles.name().map(str::to_string);
                        let profiles = coder.profiles.all.iter().count();
                        (coder.chat_mode.clone(), coder.model.name.clone(), default, profile, profiles)
                    };
                    let before = state(session);
                    let result = prompt(session, params, cancelled, factory).await;
                    // The message was a command such as `/model`, or it set up the team or an
                    // extension with profiles.
                    if state(session) != before {
                        session.updates.update(json!({
                            "sessionUpdate": "config_option_update",
                            "configOptions": session.options(factory),
                        }));
                    }
                    result
                }
                Err(error) => Err(error),
            },
            method if method.starts_with(files::PREFIX) => session_for(&mut sessions, params)
                .and_then(|session| {
                    files::handle(&mut session.coder, &method[files::PREFIX.len()..], params)
                }),
            method if method.starts_with(undo::PREFIX) => session_for(&mut sessions, params)
                .and_then(|session| {
                    undo::handle(&mut session.coder, &method[undo::PREFIX.len()..], params)
                }),
            "_persuader/team/get" => session_for(&mut sessions, params)
                .and_then(|session| team_overview(&session.coder, params, factory)),
            method if knowledge::handles(method) => match session_for(&mut sessions, params) {
                Ok(session) => knowledge::handle(&session.coder, method, params).await,
                Err(error) => Err(error),
            },
            method => Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!("method `{method}` is not supported"),
            )),
        };
        // These change what is stored; a prompt has stored it itself.
        if [
            "session/set_mode",
            "session/set_config_option",
            "_persuader/files/add",
            "_persuader/files/drop",
            "_persuader/undo/run",
        ]
        .contains(&request.method.as_str())
            && let Ok(session) = session_for(&mut sessions, params)
        {
            session.update_context();
            session.save();
        }
        connection.respond(request.id, result);
        // Only now the client knows the session.
        if let Some((updates, available)) = opened {
            updates.update(available);
        }
    }
    for session in sessions.values_mut() {
        crate::shutdown_mcp(&mut session.coder).await;
    }
    drop(sessions);
    connection.close();
    writer.await.context("the ACP writer task failed")?;
    Ok(())
}

fn initialize_result(stores_sessions: bool) -> Value {
    let session_capabilities = if stores_sessions {
        json!({"list": {}, "delete": {}, "additionalDirectories": {}})
    } else {
        json!({"additionalDirectories": {}})
    };
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "agentCapabilities": {
            "loadSession": stores_sessions,
            "sessionCapabilities": session_capabilities,
            "promptCapabilities": {"image": false, "audio": false, "embeddedContext": true},
            "mcpCapabilities": {"http": true, "sse": true},
            "_meta": {"persuader": {"files": true, "undo": true, "memory": true, "docs": true, "team": true}},
        },
        "authMethods": [],
        "agentInfo": {
            "name": "persuader",
            "title": "Persuader",
            "version": env!("CARGO_PKG_VERSION"),
        },
    })
}

fn team_overview(
    coder: &Coder,
    params: &Value,
    factory: &dyn SessionFactory,
) -> Result<Value, RpcError> {
    let team = factory
        .team(params.get("team").and_then(Value::as_str))
        .map_err(|error| RpcError::internal(format!("{error:#}")))?;
    let team = team.map(|(team, enabled)| {
        let mut shown = crate::team::overview(&team, coder);
        shown["enabled"] = json!(enabled);
        shown
    });
    Ok(json!({"team": team, "teams": factory.team_names()}))
}

fn modes_state(current: &str) -> Value {
    json!({
        "currentModeId": current,
        "availableModes": MODES
            .iter()
            .map(|(id, name, description)| json!({"id": id, "name": name, "description": description}))
            .collect::<Vec<_>>(),
    })
}

fn session_id(params: &Value) -> Result<&str, RpcError> {
    params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("`sessionId` is missing"))
}

/// An id that no other session has, also none of an earlier process.
fn new_session_id(number: u64) -> String {
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis());
    format!("persuader-{started:x}-{}-{number}", std::process::id())
}

/// Reads the session that `session/load` asks for.
fn stored_session(store: &Option<Store>, params: &Value) -> Result<(String, Stored), RpcError> {
    let id = session_id(params)?;
    let stored = store
        .as_ref()
        .map_or(Ok(None), |store| store.load(id))
        .map_err(|error| RpcError::internal(format!("{error:#}")))?;
    stored
        .map(|stored| (id.to_string(), stored))
        .ok_or_else(|| RpcError::new(RESOURCE_NOT_FOUND, format!("there is no session `{id}`")))
}

fn session_for<'a>(
    sessions: &'a mut BTreeMap<String, Session>,
    params: &Value,
) -> Result<&'a mut Session, RpcError> {
    let id = session_id(params)?;
    sessions
        .get_mut(id)
        .ok_or_else(|| RpcError::invalid_params(format!("unknown session `{id}`")))
}

/// The other folders of the session. A client sends them each time it opens one.
fn additional_directories(params: &Value) -> Result<Vec<PathBuf>, RpcError> {
    let invalid =
        || RpcError::invalid_params("`additionalDirectories` must be a list of absolute paths");
    match params.get("additionalDirectories") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => value
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .map(|path| {
                let path = path.as_str().map(PathBuf::from);
                path.filter(|path| path.is_absolute()).ok_or_else(invalid)
            })
            .collect(),
    }
}

/// Opens a new session, or continues a `stored` one.
async fn open_session(
    params: &Value,
    id: &str,
    stored: Option<Stored>,
    store: &Option<Store>,
    factory: &dyn SessionFactory,
    connection: &Arc<Connection>,
) -> Result<Session, RpcError> {
    let cwd = params
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| RpcError::invalid_params("`cwd` is missing"))?;
    if !cwd.is_dir() {
        return Err(RpcError::invalid_params(format!(
            "`cwd` is not a directory: {}",
            cwd.display()
        )));
    }
    let folders = additional_directories(params)?;
    let servers = editor_mcp_servers(params.get("mcpServers").unwrap_or(&Value::Null));
    let project = factory.project_mcp(&cwd, &servers);
    let is_open =
        !project.undecided().is_empty() || !factory.extensions(&cwd).undecided().is_empty();
    let incomplete = is_open.then_some(project);
    let mut coder = factory
        .create(&cwd, &folders, servers)
        .await
        .map_err(|error| RpcError::internal(format!("{error:#}")))?;
    let next_tool_call = stored.as_ref().map_or(0, Stored::next_tool_call);
    let default_model = coder.model.clone();
    let mut model = None;
    if let Some(stored) = &stored {
        stored.restore(&mut coder);
        // The profile may have brought another one.
        model = stored.model().or_else(|| {
            let name = coder.model.name.clone();
            (name != default_model.name).then_some(name)
        });
    }
    let updates = Arc::new(SessionUpdates {
        connection: Arc::clone(connection),
        session_id: id.to_string(),
        recorder: Recorder::new(store.clone(), stored),
        root: cwd,
        next_tool_call: AtomicU64::new(next_tool_call),
        running_tool_calls: Mutex::new(Vec::new()),
        auto_approve: factory.auto_approve(),
        always_allowed: Mutex::new(HashSet::new()),
        profile: Mutex::new(None),
        usage: Arc::clone(&coder.usage),
    });
    coder.observer = Some(Arc::new(EditorObserver {
        updates: Arc::clone(&updates),
        agent: String::new(),
    }));
    coder.tools.approver = Box::new(EditorApprover(Arc::clone(&updates)));
    updates.changed(&coder, &coder.chat_mode);
    if let Some(model) = model {
        factory.switch_model(&mut coder, &model).await;
    }
    let mut session = Session {
        coder,
        incomplete,
        updates,
        default_model,
    };
    if let Some(dir) = factory.usage_dir() {
        session.coder.usage.set_log(UsageLog::new(dir, &session.updates.root, Some(id)));
    }
    if session.incomplete.is_none() {
        session.finish(factory).await?;
    }
    Ok(session)
}

/// Asks about the project's MCP servers and starts what the user allows.
async fn ask_undecided(session: &mut Session, factory: &dyn SessionFactory) {
    let Session {
        coder,
        incomplete: Some(project),
        updates,
        ..
    } = session
    else {
        return;
    };
    for server in project.undecided() {
        let choice = updates.ask_project_server(&server).await;
        if let Err(error) = project.decide(&server.name, choice) {
            coder.notices.push(format!("{error:#}"));
        }
    }
    let notify = |message: &str| updates.text(&format!("> {message}\n\n"));
    let timeout = factory.mcp_timeout();
    let warnings = project.connect(&mut coder.tools, timeout, &notify).await;
    coder.notices.extend(warnings);
}

/// Takes over what has changed about the extensions since the last prompt. With `ask`
/// the user decides about new ones first.
async fn follow_extensions(session: &mut Session, factory: &dyn SessionFactory, ask: bool) {
    let Session { coder, updates, .. } = &mut *session;
    let mut now = factory.extensions(&updates.root);
    if !crate::extensions::has_news(coder, &mut now, ask) {
        return;
    }
    for extension in now.undecided().iter().filter(|_| ask) {
        let choice = updates.ask_extension(extension).await;
        if let Err(error) = now.decide(extension, choice) {
            coder.notices.push(format!("{error:#}"));
        }
    }
    let notify = |message: &str| updates.text(&format!("> {message}\n\n"));
    let connecting = crate::extensions::Connecting {
        timeout: factory.uses_mcp().then(|| factory.mcp_timeout()),
        notify: &notify,
    };
    let model = coder.model.name.clone();
    let change = crate::extensions::sync(coder, now, connecting).await;
    coder.notices.extend(change.warnings);
    // "Always allow" was about the tools of the old version.
    updates.forget_servers(&change.servers);
    if coder.model.name != model {
        // Only the factory can ask the server for the context window.
        let model = coder.model.name.clone();
        factory.switch_model(coder, &model).await;
    }
    if change.subagents {
        factory.renew_subagents(coder);
    }
    // Extensions bring commands.
    let (updates, available) = session.announcement();
    updates.update(available);
}

/// Converts the ACP `mcpServers` list into the `[mcp_servers]` config format.
/// Entries without a name are skipped.
fn editor_mcp_servers(servers: &Value) -> Map<String, Value> {
    let pairs = |value: Option<&Value>| -> Map<String, Value> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|pair| {
                Some((
                    pair.get("name")?.as_str()?.to_string(),
                    pair.get("value")?.clone(),
                ))
            })
            .collect()
    };
    let mut result = Map::new();
    for server in servers.as_array().into_iter().flatten() {
        let Some(name) = server.get("name").and_then(Value::as_str) else {
            continue;
        };
        let config = if let Some(command) = server.get("command") {
            json!({
                "command": command,
                "args": server.get("args").cloned().unwrap_or_else(|| json!([])),
                "env": pairs(server.get("env")),
            })
        } else if let Some(url) = server.get("url") {
            json!({
                "type": server.get("type").cloned().unwrap_or_else(|| json!("http")),
                "url": url,
                "headers": pairs(server.get("headers")),
            })
        } else {
            continue;
        };
        result.insert(name.to_string(), config);
    }
    result
}

/// A user prompt turned into chat text plus the files to add to the chat.
#[derive(Debug, Default, PartialEq)]
struct PromptInput {
    text: String,
    files: Vec<PathBuf>,
}

/// Collects the prompt's content blocks: text is joined, files the editor
/// links or embeds are added to the chat, other embedded text is quoted.
fn prompt_input(blocks: &[Value]) -> PromptInput {
    let mut input = PromptInput::default();
    let mut parts = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                }
            }
            Some("resource_link") => {
                let uri = block.get("uri").and_then(Value::as_str).unwrap_or("");
                match file_uri_to_path(uri).filter(|path| path.is_file()) {
                    Some(path) => input.files.push(path),
                    None if !uri.is_empty() => parts.push(uri.to_string()),
                    None => {}
                }
            }
            Some("resource") => {
                let Some(resource) = block.get("resource") else {
                    continue;
                };
                let uri = resource.get("uri").and_then(Value::as_str).unwrap_or("");
                let path = file_uri_to_path(uri).filter(|path| path.is_file());
                let text = resource.get("text").and_then(Value::as_str);
                match (path, text) {
                    (Some(path), _) if !uri.contains('#') => input.files.push(path),
                    (_, Some(text)) => {
                        let fence = crate::utils::fence_for(text);
                        parts.push(format!("{uri}\n{fence}\n{text}\n{fence}"));
                    }
                    (Some(path), None) => input.files.push(path),
                    (None, None) => {}
                }
            }
            // Images and audio are not offered in the prompt capabilities.
            _ => {}
        }
    }
    input.text = parts.join("\n\n");
    input
}

/// The local path of a `file://` URI, without query and fragment.
fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.split(['#', '?']).next().unwrap_or(rest);
    let decoded = percent_decode(rest);
    // `file:///C:/dir` names the Windows path `C:/dir`.
    let bytes = decoded.as_bytes();
    let path = if bytes.len() >= 3 && bytes[0] == b'/' && bytes[2] == b':' {
        &decoded[1..]
    } else {
        &decoded
    };
    (!path.is_empty()).then(|| PathBuf::from(path))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = text
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            decoded.push(byte);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Handles `session/prompt`: runs the turn until it ends or the client sends
/// `session/cancel`.
async fn prompt(
    session: &mut Session,
    params: &Value,
    cancelled: Option<tokio::sync::oneshot::Receiver<()>>,
    factory: &dyn SessionFactory,
) -> Result<Value, RpcError> {
    let blocks = params
        .get("prompt")
        .and_then(Value::as_array)
        .ok_or_else(|| RpcError::invalid_params("`prompt` must be a list of content blocks"))?;
    let input = prompt_input(blocks);
    let cancelled = async {
        let fired = match cancelled {
            Some(signal) => signal.await.is_ok(),
            None => false,
        };
        if !fired {
            // No signal, or it was replaced: this turn cannot be cancelled.
            std::future::pending::<()>().await;
        }
    };
    if !input.text.trim().is_empty() {
        session.updates.usage.start_answer();
        session.updates.user_message(&input.text);
        // Stored before the turn, too: a crash must not lose the message.
        session.save();
    }
    tokio::pin!(cancelled);
    if session.incomplete.is_some() {
        // Cancelled here, the next prompt goes on with the open questions.
        tokio::select! {
            () = async {
                ask_undecided(session, factory).await;
                follow_extensions(session, factory, true).await;
            } => {}
            () = &mut cancelled => return Ok(json!({"stopReason": "cancelled"})),
        }
        session.finish(factory).await?;
        session.incomplete = None;
    } else if !crate::extensions::is_command(&input.text) {
        tokio::select! {
            () = follow_extensions(session, factory, true) => {}
            () = &mut cancelled => return Ok(json!({"stopReason": "cancelled"})),
        }
    }
    let is_extensions_command = crate::extensions::is_command(&input.text);
    let outcome = tokio::select! {
        result = run_turn(session, input, factory) => Some(result),
        () = &mut cancelled => None,
    };
    if is_extensions_command {
        follow_extensions(session, factory, false).await;
        for notice in session.coder.take_notices() {
            session.updates.text(&format!("\n\n> {notice}\n"));
        }
    }
    let result = match outcome {
        Some(Ok(())) => Ok(json!({"stopReason": "end_turn"})),
        Some(Err(message)) => Err(RpcError::internal(message)),
        None => {
            // The turn was dropped mid-way; forget the unanswered request.
            let coder = &mut session.coder;
            if coder
                .messages
                .last()
                .is_some_and(|message| message.role == "user")
            {
                coder.messages.pop();
            }
            coder.notices.clear();
            let running = std::mem::take(&mut *session.updates.running());
            for RunningCall { id, .. } in running {
                session.updates.update(json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": id,
                    "status": "failed",
                }));
            }
            Ok(json!({"stopReason": "cancelled"}))
        }
    };
    session.updates.answer_usage();
    session.update_context();
    session.save();
    result
}

async fn run_turn(
    session: &mut Session,
    input: PromptInput,
    factory: &dyn SessionFactory,
) -> Result<(), String> {
    let api_key_configured = factory.api_key_configured();
    let Session { coder, updates, .. } = session;
    for file in &input.files {
        coder.add_file(file, false);
    }
    if input.text.trim().is_empty() {
        if !input.files.is_empty() {
            updates.text(&format!("Added {} file(s) to the chat.", input.files.len()));
        }
        return Ok(());
    }
    if Request::parse(&input.text) == Some(Request::Next) {
        let say = |text: &str| updates.text(&format!("\n\n**{}**\n\n", commands::escape(text)));
        let explain = |error, coder: &Coder| describe_send_error(error, coder, api_key_configured);
        let worked = work_next(coder, &say, &explain).await;
        for notice in coder.take_notices() {
            updates.text(&format!("\n\n> {notice}\n"));
        }
        if matches!(worked, Ok(false)) {
            updates.text("No work item is ready.");
        }
        return worked.map(|_| ()).map_err(|error| format!("{error:#}"));
    }
    let model = coder.model.name.clone();
    if commands::run(&input.text, coder, updates) {
        if coder.model.name != model {
            // Only the factory can ask the server for the context window.
            let model = coder.model.name.clone();
            factory.switch_model(coder, &model).await;
        }
        return Ok(());
    }
    if let Err(error) = coder.summarize_history().await {
        coder.notices.push(format!(
            "Could not summarize the chat history: {}",
            describe_send_error(error, coder, api_key_configured)
        ));
    }
    let mode = coder.chat_mode.clone();
    let skill = skill_message(&input.text, coder);
    let result = coder.send(skill.as_deref().unwrap_or(&input.text)).await;
    let result = match result {
        Ok(response) => {
            if !coder.stream {
                updates.text(&response);
            }
            if mode == "architect" && updates.confirm_implementation().await {
                updates.text("\n\n");
                match coder.implement_architect_plan(&response).await {
                    Ok(implementation) => {
                        if !coder.stream {
                            updates.text(&implementation);
                        }
                        Ok(())
                    }
                    Err(error) => Err(describe_send_error(error, coder, api_key_configured)),
                }
            } else {
                Ok(())
            }
        }
        Err(error) => Err(describe_send_error(error, coder, api_key_configured)),
    };
    for notice in coder.take_notices() {
        updates.text(&format!("\n\n> {notice}\n"));
    }
    result
}

struct RunningCall {
    id: String,
    /// The id the model gave it, unique among the running calls of its agent.
    call: String,
    /// The member that made it, empty for the agent of the session.
    agent: String,
    /// Whether the call itself is an edit, which then shows the change.
    is_edit: bool,
    diff: Option<Value>,
}

/// Sends a session's updates to the editor and asks it for permissions.
struct SessionUpdates {
    connection: Arc<Connection>,
    session_id: String,
    recorder: Recorder,
    root: PathBuf,
    next_tool_call: AtomicU64,
    /// The running tool calls: a team lead's `team_ask` runs while the calls of the
    /// members start and end, also of several at the same time.
    running_tool_calls: Mutex<Vec<RunningCall>>,
    auto_approve: bool,
    /// Tools the user allowed for the rest of the session.
    always_allowed: Mutex<HashSet<String>>,
    /// The agent profile in use when they did.
    profile: Mutex<Option<String>>,
    usage: Arc<UsageMeter>,
}

impl SessionUpdates {
    fn update(&self, update: Value) {
        self.recorder.record(&update);
        self.send(update);
    }

    /// Shows a stored conversation again.
    fn replay(&self) {
        for update in self.recorder.replay() {
            self.send(update);
        }
    }

    /// The client shows the user's message itself, so it is only stored.
    fn user_message(&self, text: &str) {
        if let Some(title) = self.recorder.user_message(text) {
            self.send(json!({"sessionUpdate": "session_info_update", "title": title}));
        }
    }

    /// Follows a change of the profile or the mode (from `mode`). What the user
    /// allowed for the session ends with the profile: the next one may be meant
    /// to ask.
    fn changed(&self, coder: &Coder, mode: &str) {
        let profile = coder.profiles.name().map(str::to_string);
        let mut known = self.profile.lock().unwrap_or_else(PoisonError::into_inner);
        if *known != profile {
            *known = profile;
            self.always_allowed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
        if coder.chat_mode != mode {
            self.update(json!({
                "sessionUpdate": "current_mode_update",
                "currentModeId": coder.chat_mode,
            }));
        }
    }

    /// Tells what the answer used, unless it was one without the model.
    fn answer_usage(&self) {
        let answer = self.usage.answer();
        if answer.requests > 0 {
            self.update(json!({
                "sessionUpdate": "session_info_update",
                "_meta": {"persuader": {"usage": {
                    "answer": answer,
                    "session": self.usage.session(),
                }}},
            }));
        }
    }

    fn send(&self, update: Value) {
        self.connection.notify(
            "session/update",
            json!({"sessionId": self.session_id, "update": update}),
        );
    }

    /// Adds to the answer.
    fn text(&self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": chunk},
        }));
    }

    fn todos(&self, todos: &[Todo]) {
        let entries: Vec<Value> = todos
            .iter()
            .map(|Todo { text, status }| {
                json!({"content": text, "priority": "medium", "status": status})
            })
            .collect();
        self.update(json!({"sessionUpdate": "plan", "entries": entries}));
    }

    fn context(&self, context: ContextFill) {
        let ContextFill { used, size, .. } = context;
        // The protocol has no way to say that the size is not known.
        if size == 0 {
            return;
        }
        let mut update = json!({
            "sessionUpdate": "usage_update",
            "used": used,
            "size": size,
            "_meta": {"persuader": {
                "usedEstimated": context.used_estimated,
                "sizeGuessed": context.size_guessed,
            }},
        });
        let session = self.usage.session();
        // A sum with gaps would look like the whole.
        if let Some(cost) = session.cost.filter(|_| session.unpriced == 0) {
            update["cost"] = json!({"amount": cost, "currency": "USD"});
        }
        self.update(update);
    }

    fn new_id(&self, kind: &str) -> String {
        let number = self.next_tool_call.fetch_add(1, Ordering::Relaxed);
        format!("{kind}-{number}")
    }

    fn running(&self) -> std::sync::MutexGuard<'_, Vec<RunningCall>> {
        self.running_tool_calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// ACP id of the tool call of `agent` that needs approval.
    fn asking_id(&self, agent: &str) -> String {
        let running = self.running();
        let call = running.iter().rfind(|call| call.agent == agent);
        let id = call.map(|call| call.id.clone());
        drop(running);
        id.unwrap_or_else(|| self.new_id("tool"))
    }

    /// Asks the user whether the editor model should implement the plan.
    async fn confirm_implementation(&self) -> bool {
        let id = self.new_id("architect");
        self.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": "Implement this plan with the editor model",
            "kind": "edit",
            "status": "pending",
        }));
        let allowed = self
            .ask(
                json!({
                    "toolCallId": id,
                    "title": "Implement this plan with the editor model",
                    "kind": "edit",
                }),
                None,
            )
            .await
            .is_some();
        self.update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "status": if allowed { "completed" } else { "failed" },
        }));
        allowed
    }

    /// Asks for a permission. `always` names the option that also allows later
    /// calls of this session. Returns the chosen option id when
    /// the user allowed it, `None` when they rejected or cancelled.
    async fn ask(&self, tool_call: Value, always: Option<&str>) -> Option<String> {
        let mut options =
            vec![json!({"optionId": "allow_once", "name": "Allow", "kind": "allow_once"})];
        if let Some(name) = always {
            options.push(json!({"optionId": "allow_always", "name": name, "kind": "allow_always"}));
        }
        options.push(json!({"optionId": "reject_once", "name": "Reject", "kind": "reject_once"}));
        self.request_permission(tool_call, Value::Array(options))
            .await
            .filter(|option| option.starts_with("allow"))
    }

    /// Asks whether a server of the project's `.mcp.json` may start, also
    /// when tool calls need no approval.
    async fn ask_project_server(&self, server: &ProjectServer) -> Choice {
        let title = format!(
            "Start the MCP server of this project ({FILE}): {}",
            server.describe()
        );
        let names = ["Start for this session", "Always start", "Not now", "Never start"];
        self.ask_lasting("mcp", &title, &server.definition, names).await
    }

    /// Asks whether an extension may be used, also when tool calls need no
    /// approval.
    /// Asks again about the tools of these MCP servers.
    fn forget_servers(&self, servers: &[String]) {
        let of = |tool: &str, server: &String| {
            tool.strip_prefix(server.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        };
        self.always_allowed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|tool| !servers.iter().any(|server| of(tool, server)));
    }

    async fn ask_extension(&self, extension: &Extension) -> extension::Choice {
        let title = crate::extensions::question(extension);
        let details = crate::extensions::details(extension);
        let names = ["Use for this session", "Allow", "Not now", "Turn off"];
        let choice = self.ask_lasting("extension", &title, &details, names).await;
        crate::cli::approver::extension_choice(choice)
    }

    /// A question whose answer can hold for later sessions. `names` are those of
    /// the choices: once, always, not now, never. The conversation keeps the first
    /// line of `title`; the question shows all of it.
    async fn ask_lasting(&self, kind: &str, title: &str, input: &Value, names: [&str; 4]) -> Choice {
        let id = self.new_id(kind);
        self.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": title.lines().next(),
            "kind": "execute",
            "status": "pending",
            "rawInput": input,
        }));
        let options = json!([
            {"optionId": "allow_once", "name": names[0], "kind": "allow_once"},
            {"optionId": "allow_always", "name": names[1], "kind": "allow_always"},
            {"optionId": "reject_once", "name": names[2], "kind": "reject_once"},
            {"optionId": "reject_always", "name": names[3], "kind": "reject_always"},
        ]);
        let answer = self
            .request_permission(
                json!({
                    "toolCallId": id,
                    "title": title,
                    "kind": "execute",
                    "rawInput": input,
                }),
                options,
            )
            .await;
        let choice = match answer.as_deref() {
            Some("allow_once") => Choice::Allow,
            Some("allow_always") => Choice::AlwaysAllow,
            Some("reject_always") => Choice::NeverAllow,
            _ => Choice::Reject,
        };
        let allowed = matches!(choice, Choice::Allow | Choice::AlwaysAllow);
        self.update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "status": if allowed { "completed" } else { "failed" },
        }));
        choice
    }

    /// Sends `session/request_permission`; returns the chosen option.
    async fn request_permission(&self, tool_call: Value, options: Value) -> Option<String> {
        let answer = self
            .connection
            .request(
                "session/request_permission",
                json!({"sessionId": self.session_id, "toolCall": tool_call, "options": options}),
            )
            .await;
        let outcome = answer.ok()?;
        let outcome = outcome.get("outcome")?;
        if outcome.get("outcome").and_then(Value::as_str) != Some("selected") {
            return None;
        }
        let option = outcome.get("optionId").and_then(Value::as_str)?;
        Some(option.to_string())
    }
}

/// The kind of a built-in tool, by which editors choose an icon.
fn tool_kind(name: &str) -> &'static str {
    match name {
        "read_file" => "read",
        "find_files" | "search_text" | "semantic_search" => "search",
        "edit_file" | "write_file" => "edit",
        "run_command" => "execute",
        "fetch_url" => "fetch",
        _ => "other",
    }
}

fn raw_input(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| Value::String(arguments.to_string()))
}

/// A change of a file as ACP tool call content.
fn diff(path: &Path, old: Option<&str>, new: &str) -> Value {
    json!({"type": "diff", "path": path.to_string_lossy(), "oldText": old, "newText": new})
}

fn preview(text: &str) -> String {
    match text.char_indices().nth(MAX_TOOL_OUTPUT_CHARS) {
        Some((end, _)) => format!("{}\n[... output shortened]", &text[..end]),
        None => text.to_string(),
    }
}

/// Tells the client which team member a tool call belongs to.
fn add_agent(update: &mut Value, agent: &str) {
    if !agent.is_empty() {
        update["_meta"]["persuader"]["agent"] = json!(agent);
    }
}

/// Shows the editor what one agent of the session does.
struct EditorObserver {
    updates: Arc<SessionUpdates>,
    /// Empty for the agent the user talks to.
    agent: String,
}

impl CoderObserver for EditorObserver {
    fn text(&self, chunk: &str) {
        self.updates.text(chunk);
    }

    fn thought(&self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.updates.update(json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": {"type": "text", "text": chunk},
        }));
    }

    fn tool_call(&self, call: &ToolCallRequest, title: &str) {
        let id = self.updates.new_id("tool");
        let mut update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": title,
            "kind": tool_kind(&call.name),
            "status": "pending",
            "rawInput": raw_input(&call.arguments),
        });
        add_agent(&mut update, &self.agent);
        self.updates.update(update);
        self.updates.running().push(RunningCall {
            id,
            call: call.id.clone(),
            agent: self.agent.clone(),
            is_edit: edit::is_edit(&call.name),
            diff: None,
        });
    }

    fn tool_result(&self, call: &ToolCallRequest, output: &str) {
        let mut running = self.updates.running();
        let index = running
            .iter()
            .rposition(|other| other.agent == self.agent && other.call == call.id);
        let Some(RunningCall { id, diff, .. }) = index.map(|index| running.remove(index)) else {
            return;
        };
        drop(running);
        let failed = output == TOOL_DECLINED || output.starts_with("Error:");
        let text = json!({"type": "content", "content": {"type": "text", "text": preview(output)}});
        let content: Vec<Value> = diff.into_iter().chain([text]).collect();
        self.updates.update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "status": if failed { "failed" } else { "completed" },
            "content": content,
        }));
    }

    fn file_edit(&self, path: &Path, old: Option<&str>, new: &str) {
        let change = diff(path, old, new);
        // An edit tool shows its change itself, together with the result.
        if let Some(call) = self
            .updates
            .running()
            .iter_mut()
            .rfind(|call| call.agent == self.agent)
            .filter(|call| call.is_edit)
        {
            call.diff = Some(change);
            return;
        }
        let relative = model_path(path.strip_prefix(&self.updates.root).unwrap_or(path));
        let mut update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": self.updates.new_id("edit"),
            "title": format!("Edit {relative}"),
            "kind": "edit",
            "status": "completed",
            "content": [change],
            "locations": [{"path": path.to_string_lossy()}],
        });
        add_agent(&mut update, &self.agent);
        self.updates.update(update);
    }

    fn for_agent(&self, agent: &str) -> Option<Arc<dyn CoderObserver>> {
        Some(Arc::new(Self {
            updates: Arc::clone(&self.updates),
            agent: agent.to_string(),
        }))
    }

    fn todos(&self, todos: &[Todo]) {
        self.updates.todos(todos);
    }

    fn context(&self, context: ContextFill) {
        self.updates.context(context);
    }
}

/// Approves tool calls through the editor.
struct EditorApprover(Arc<SessionUpdates>);

/// What "Always allow" for edits is remembered as; no tool has this name.
const ALL_EDITS: &str = "edits of files";

#[async_trait]
impl ToolApprover for EditorApprover {
    async fn approve(&self, question: Question<'_>) -> bool {
        let updates = &self.0;
        let always_allowed = || {
            updates
                .always_allowed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        // What "Always allow" covers, and the name of that option. Neither it
        // nor `auto_approve` covers commands.
        let (title, kind, always) = match question.about {
            About::Tool(label) => (
                format!("Tool call: {label}"),
                tool_kind(label.split(' ').next().unwrap_or(label)),
                Some((label, "Always allow")),
            ),
            // Some editors show only the title.
            About::Command(command) => (format!("Run command: {command}"), "execute", None),
            About::Edit(edit) => (
                format!("Edit {}", edit.shown),
                "edit",
                (!edit.sensitive).then_some((ALL_EDITS, "Allow all edits")),
            ),
        };
        let is_command = matches!(question.about, About::Command(_));
        if (updates.auto_approve && !question.required && !is_command)
            || always.is_some_and(|(key, _)| always_allowed().contains(key))
        {
            return true;
        }
        let mut tool_call = json!({
            "toolCallId": updates.asking_id(question.agent),
            "title": title,
            "kind": kind,
            "rawInput": raw_input(question.args),
        });
        if let About::Edit(edit) = question.about {
            tool_call["content"] = json!([diff(&edit.path, edit.old.as_deref(), &edit.new)]);
            tool_call["locations"] = json!([{"path": edit.path.to_string_lossy()}]);
        }
        // The rule that would answer this question, for a client that can
        // change the config.
        let rule = match question.about {
            About::Tool(label) if !question.required => json!({"tools": {label: "always"}}),
            About::Command(command) => json!({"allow_commands": patterns_for(command)}),
            _ => Value::Null,
        };
        if rule["tools"].is_object() || rule["allow_commands"][0].is_string() {
            tool_call["_meta"] = json!({"persuader": {"approvals": rule}});
        }
        add_agent(&mut tool_call, question.agent);
        let answer = updates.ask(tool_call, always.map(|(_, name)| name)).await;
        if let (Some("allow_always"), Some((key, _))) = (answer.as_deref(), always) {
            always_allowed().insert(key.to_string());
        }
        answer.is_some()
    }
}

#[cfg(test)]
mod tests;
