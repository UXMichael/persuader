pub mod oauth;
pub mod project;
pub mod sap_adt;
pub mod sse;

use crate::llm::ToolSpec;
use crate::mcp::sse::SseClientTransport;
use crate::tools::{ServerTool, ToolExecutor, ToolServer};
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

const MAX_TOOL_NAME: usize = 64;

/// Name under which the integrated SAP ADT server is registered.
pub const SAP_ADT_SERVER_NAME: &str = "sap_adt";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerConfig {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        /// Working directory, `None` for persuader's.
        cwd: Option<PathBuf>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        /// Sign in with OAuth 2.0/2.1 instead of (or before) static headers.
        oauth: Option<McpOAuthConfig>,
    },
    Sse {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

impl McpServerConfig {
    fn oauth(&self) -> Option<&McpOAuthConfig> {
        match self {
            McpServerConfig::Http { oauth, .. } => oauth.as_ref(),
            _ => None,
        }
    }
}

/// The `oauth` setting of a remote `mcp_servers` entry: `true` for the
/// defaults (discovery, then Persuader's Client ID Metadata Document or
/// dynamic client registration), or an object with these keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpOAuthConfig {
    /// Pre-registered OAuth client.
    pub client_id: Option<String>,
    /// Name of the environment variable that holds the client secret; the
    /// secret itself never goes into a config file.
    pub client_secret_env: Option<String>,
    /// Client ID Metadata Document instead of Persuader's published one.
    pub client_metadata_url: Option<String>,
    pub scopes: Vec<String>,
    /// Loopback port of the OAuth redirect (default 33418, 0 = free port).
    pub redirect_port: Option<u16>,
    /// Endpoints of an OAuth 2.0 server without discovery metadata.
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    /// Allow OAuth endpoints on private network addresses.
    pub allow_private_addresses: bool,
    /// Name of the cached sign-in instead of the server's name; no config key.
    pub credentials_name: Option<String>,
}

const OAUTH_KEYS: [&str; 8] = [
    "client_id",
    "client_secret_env",
    "client_metadata_url",
    "scopes",
    "redirect_port",
    "authorization_endpoint",
    "token_endpoint",
    "allow_private_addresses",
];

impl McpOAuthConfig {
    fn parse(value: Option<&Value>, server: &str) -> Result<Option<Self>> {
        let map = match value {
            None | Some(Value::Null) | Some(Value::Bool(false)) => return Ok(None),
            Some(Value::Bool(true)) => return Ok(Some(Self::default())),
            Some(Value::Object(map)) => map,
            Some(_) => bail!("mcp server `{server}`: `oauth` must be true, false or a mapping"),
        };
        if let Some(key) = map.keys().find(|key| !OAUTH_KEYS.contains(&key.as_str())) {
            bail!("mcp server `{server}`: unknown oauth key `{key}`");
        }
        let text = |key: &str| -> Result<Option<String>> {
            match map.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(value) => config_scalar(value)
                    .filter(|text| !text.trim().is_empty())
                    .map(Some)
                    .ok_or_else(|| {
                        anyhow!("mcp server `{server}`: oauth `{key}` must be a string")
                    }),
            }
        };
        let scopes = match map.get("scopes") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::String(text)) => text.split_whitespace().map(str::to_string).collect(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| {
                    item.as_str().map(str::to_string).ok_or_else(|| {
                        anyhow!("mcp server `{server}`: oauth `scopes` must be strings")
                    })
                })
                .collect::<Result<_>>()?,
            Some(_) => bail!("mcp server `{server}`: oauth `scopes` must be a list or a string"),
        };
        let redirect_port = match map.get("redirect_port") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                config_scalar(value)
                    .and_then(|port| port.trim().parse::<u16>().ok())
                    .ok_or_else(|| {
                        anyhow!(
                            "mcp server `{server}`: oauth `redirect_port` must be a port number"
                        )
                    })?,
            ),
        };
        let allow_private_addresses = match map.get("allow_private_addresses") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                bail!("mcp server `{server}`: oauth `allow_private_addresses` must be a boolean")
            }
        };
        Ok(Some(Self {
            client_id: text("client_id")?,
            client_secret_env: text("client_secret_env")?,
            client_metadata_url: text("client_metadata_url")?,
            scopes,
            redirect_port,
            authorization_endpoint: text("authorization_endpoint")?,
            token_endpoint: text("token_endpoint")?,
            allow_private_addresses,
            credentials_name: None,
        }))
    }

    /// The sign-in settings for the server `name` at `url`.
    fn settings(&self, name: &str, url: &str) -> Result<oauth::OAuthSettings> {
        let mut settings = oauth::OAuthSettings::new(
            format!("MCP server `{name}`"),
            url,
            oauth::mcp_credentials_path(self.credentials_name.as_deref().unwrap_or(name))?,
        );
        if let Some(metadata_url) = &self.client_metadata_url {
            settings.client_metadata_url = Some(metadata_url.clone());
        }
        settings.client_id = self.client_id.clone();
        if let Some(variable) = &self.client_secret_env {
            let secret = std::env::var(variable)
                .ok()
                .filter(|secret| !secret.is_empty())
                .with_context(|| {
                    format!("the OAuth client secret variable `{variable}` is not set")
                })?;
            settings.client_secret = Some(secret);
        }
        settings.scopes = self.scopes.clone();
        if let Some(port) = self.redirect_port {
            settings.redirect_port = port;
        }
        settings.authorization_endpoint = self.authorization_endpoint.clone();
        settings.token_endpoint = self.token_endpoint.clone();
        settings.allow_private_addresses = self.allow_private_addresses;
        Ok(settings)
    }
}

pub fn parse_mcp_config(value: &Value) -> Result<BTreeMap<String, McpServerConfig>> {
    let mut servers = BTreeMap::new();
    if value.is_null() {
        return Ok(servers);
    }
    let map = value
        .as_object()
        .ok_or_else(|| anyhow!("mcp_servers must be a mapping of server names to settings"))?;
    for (name, entry) in map {
        let name = name.clone();
        let entry = entry
            .as_object()
            .ok_or_else(|| anyhow!("mcp server `{name}` must be a mapping"))?;
        let field = |key: &str| entry.get(key);
        let kind = match field("type").or_else(|| field("transport")) {
            None | Some(Value::Null) => None,
            Some(kind) => Some(
                config_scalar(kind)
                    .ok_or_else(|| anyhow!("mcp server `{name}`: `type` must be a string"))?
                    .to_ascii_lowercase()
                    .replace(['-', '_'], ""),
            ),
        };
        let config = if let Some(command) = field("command") {
            let command = config_scalar(command)
                .ok_or_else(|| anyhow!("mcp server `{name}`: `command` must be a string"))?;
            let args = match field("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| {
                        config_scalar(item)
                            .ok_or_else(|| anyhow!("mcp server `{name}`: `args` must be strings"))
                    })
                    .collect::<Result<_>>()?,
                Some(_) => bail!("mcp server `{name}`: `args` must be a list"),
            };
            McpServerConfig::Stdio {
                command,
                args,
                env: string_map(field("env"), &name, "env")?,
                cwd: None,
            }
        } else if let Some(url) = field("url") {
            let url = config_scalar(url)
                .ok_or_else(|| anyhow!("mcp server `{name}`: `url` must be a string"))?;
            let headers = string_map(field("headers"), &name, "headers")?;
            let oauth = McpOAuthConfig::parse(field("oauth"), &name)?;
            if oauth.is_some()
                && headers
                    .keys()
                    .any(|header| header.eq_ignore_ascii_case("authorization"))
            {
                bail!("mcp server `{name}`: use either `oauth` or an Authorization header");
            }
            match kind.as_deref() {
                Some("sse") if oauth.is_some() => {
                    bail!("mcp server `{name}`: `oauth` needs the streamable HTTP transport")
                }
                Some("sse") => McpServerConfig::Sse { url, headers },
                None | Some("http" | "streamablehttp") => McpServerConfig::Http {
                    url,
                    headers,
                    oauth,
                },
                Some(other) => {
                    bail!("mcp server `{name}`: unknown type `{other}` (expected `http` or `sse`)")
                }
            }
        } else {
            bail!("mcp server `{name}` needs either `command` (stdio) or `url` (http)");
        };
        servers.insert(name, config);
    }
    Ok(servers)
}

fn config_scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn string_map(value: Option<&Value>, server: &str, key: &str) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    match value {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            for (name, value) in map {
                let (name, Some(value)) = (name.clone(), config_scalar(value)) else {
                    bail!("mcp server `{server}`: `{key}` must map strings to strings");
                };
                result.insert(name, value);
            }
        }
        Some(_) => bail!("mcp server `{server}`: `{key}` must be a mapping"),
    }
    Ok(result)
}

pub fn sanitize_tool_name(server: &str, tool: &str, taken: &HashSet<String>) -> String {
    let clean = |text: &str| {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
    };
    let base: String = format!("{}__{}", clean(server), clean(tool))
        .chars()
        .take(MAX_TOOL_NAME)
        .collect();
    if !taken.contains(&base) {
        return base;
    }
    (2..)
        .map(|n| {
            let suffix = format!("_{n}");
            let keep = MAX_TOOL_NAME - suffix.len();
            format!("{}{suffix}", base.chars().take(keep).collect::<String>())
        })
        .find(|candidate| !taken.contains(candidate))
        .unwrap_or(base)
}

pub fn flatten_tool_result(result: &Value) -> String {
    let mut parts = Vec::new();
    for block in result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        match kind {
            "text" => parts.push(
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            ),
            "resource" => {
                let resource = block.get("resource");
                let uri = resource
                    .and_then(|r| r.get("uri"))
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                match resource.and_then(|r| r.get("text")).and_then(Value::as_str) {
                    Some(text) => parts.push(format!("[resource {uri}]\n{text}")),
                    None => parts.push(format!("[binary resource {uri}]")),
                }
            }
            "resource_link" => {
                let uri = block.get("uri").and_then(Value::as_str).unwrap_or("?");
                parts.push(format!("[resource link {uri}]"));
            }
            other => {
                let mime = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .map(|mime| format!(" {mime}"))
                    .unwrap_or_default();
                parts.push(format!("[{other} content{mime} omitted]"));
            }
        }
    }
    if parts.is_empty() {
        if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
            parts.push(structured.to_string());
        }
    }
    let text = parts.join("\n");
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        format!("Tool error: {text}")
    } else {
        text
    }
}

/// The warning about a server that could not be connected.
pub fn unavailable(name: &str, error: &anyhow::Error) -> String {
    format!("MCP server `{name}` unavailable: {error:#}")
}

/// The servers and their tools for the user (`/mcp`).
pub fn describe_servers(servers: &[ToolServer]) -> String {
    if servers.is_empty() {
        return "No MCP servers connected.".to_string();
    }
    let mut lines = Vec::new();
    for server in servers {
        lines.push(format!("{} ({} tools)", server.name, server.tools.len()));
        for tool in &server.tools {
            let description = tool
                .description
                .as_deref()
                .and_then(|text| text.lines().next())
                .map(|text| format!(" - {text}"))
                .unwrap_or_default();
            lines.push(format!("  {}{description}", tool.name));
        }
    }
    lines.join("\n")
}

struct ExposedTool {
    server: Arc<str>,
    tool: String,
    spec: ToolSpec,
}

struct ConnectedServer {
    name: Arc<str>,
    client: RunningService<RoleClient, ()>,
}

/// The connected servers. The agents of a team share them, so servers can be added
/// and removed through a shared reference.
#[derive(Default)]
pub struct McpManager {
    connected: RwLock<Connected>,
    timeout: Duration,
}

/// Each name is there once ([`McpManager::add_server`]).
#[derive(Default)]
struct Connected {
    servers: Vec<Arc<ConnectedServer>>,
    tools: Vec<ExposedTool>,
}

impl Connected {
    fn tool(&self, exposed_name: &str) -> Option<&ExposedTool> {
        self.tools
            .iter()
            .find(|tool| tool.spec.name == exposed_name)
    }

    fn add_tool(&mut self, server: &Arc<str>, tool: Value) {
        let Some(tool_name) = tool.get("name").and_then(Value::as_str) else {
            return;
        };
        let taken: HashSet<String> = self.tools.iter().map(|it| it.spec.name.clone()).collect();
        let exposed = sanitize_tool_name(server, tool_name, &taken);
        let parameters = tool
            .get("inputSchema")
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| serde_json::json!({"type": "object", "properties": {}}));
        self.tools.push(ExposedTool {
            server: Arc::clone(server),
            tool: tool_name.to_string(),
            spec: ToolSpec {
                name: exposed,
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                parameters,
            },
        });
    }
}

impl McpManager {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            ..Default::default()
        }
    }

    /// Connects the servers in `config` in addition to the connected ones and
    /// returns the failures. Servers without OAuth connect in parallel;
    /// OAuth servers follow one by one, because a sign-in may open the
    /// browser (`notify` tells the user) and wait for the user, which the
    /// MCP timeout does not cover.
    pub async fn connect(
        &self,
        config: BTreeMap<String, McpServerConfig>,
        notify: &dyn Fn(&str),
    ) -> Vec<(String, anyhow::Error)> {
        let timeout = self.timeout;
        let (oauth, plain): (Vec<_>, Vec<_>) = config
            .into_iter()
            .partition(|(_, server)| server.oauth().is_some());
        let attempts = plain.into_iter().map(|(name, server)| async move {
            let result = tokio::time::timeout(timeout, connect(&server))
                .await
                .map_err(|_| anyhow!("timed out after {}s", timeout.as_secs()))
                .and_then(|result| result);
            (name, result)
        });
        let mut failures = Vec::new();
        for (name, result) in futures::future::join_all(attempts).await {
            match result {
                Ok((client, tools)) => self.add_server(&name, client, tools),
                Err(error) => failures.push((name, error)),
            }
        }
        for (name, server) in oauth {
            let McpServerConfig::Http {
                url,
                headers,
                oauth: Some(oauth),
            } = &server
            else {
                continue;
            };
            match connect_oauth(&name, url, headers, oauth, timeout, notify).await {
                Ok((client, tools)) => self.add_server(&name, client, tools),
                Err(error) => failures.push((name, error)),
            }
        }
        failures
    }

    /// A server replaces one of the same name.
    fn add_server(&self, name: &str, client: RunningService<RoleClient, ()>, tools: Vec<Value>) {
        let name: Arc<str> = name.into();
        let mut connected = self.write();
        connected.servers.retain(|server| server.name != name);
        connected.tools.retain(|tool| tool.server != name);
        connected.servers.push(Arc::new(ConnectedServer {
            name: Arc::clone(&name),
            client,
        }));
        for tool in tools {
            connected.add_tool(&name, tool);
        }
    }

    /// Stops the servers `names` and takes their tools away.
    pub async fn disconnect(&self, names: &[String]) {
        let gone = |name: &str| names.iter().any(|it| it == name);
        let servers: Vec<_> = {
            let mut connected = self.write();
            connected.tools.retain(|tool| !gone(&tool.server));
            connected
                .servers
                .extract_if(.., |server| gone(&server.name))
                .collect()
        };
        stop(servers).await;
    }

    pub fn has_server(&self, name: &str) -> bool {
        self.read()
            .servers
            .iter()
            .any(|server| &*server.name == name)
    }

    pub fn is_empty(&self) -> bool {
        self.read().servers.is_empty()
    }

    fn read(&self) -> RwLockReadGuard<'_, Connected> {
        self.connected
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Connected> {
        self.connected
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

async fn stop(servers: Vec<Arc<ConnectedServer>>) {
    for server in servers {
        // A call that still runs keeps its server until it is done.
        if let Some(server) = Arc::into_inner(server) {
            let _ = server.client.cancel().await;
        }
    }
}

/// Connects `configs` in addition to the servers of `tools`, which win over those
/// of the same name, and returns the failures.
pub async fn connect_more(
    tools: &mut crate::tools::Toolbox,
    mut configs: BTreeMap<String, McpServerConfig>,
    timeout: Duration,
    notify: &dyn Fn(&str),
) -> Vec<(String, anyhow::Error)> {
    let mut added = None;
    let manager = match tools.mcp.as_ref() {
        Some(connected) => connected.mcp_manager(),
        None => Some(&*added.insert(McpManager::new(timeout))),
    };
    let Some(manager) = manager else {
        let failed = |(name, _)| (name, anyhow!("the tools are in use"));
        return configs.into_iter().map(failed).collect();
    };
    configs.retain(|name, _| !manager.has_server(name));
    let failures = manager.connect(configs, notify).await;
    if let Some(manager) = added.filter(|manager| !manager.is_empty()) {
        tools.mcp = Some(Box::new(manager));
    }
    failures
}

/// Starts the integrated SAP ADT MCP server ([`sap_adt`]) in-process and
/// connects it to the manager. The logon is checked first, so a wrong URL or
/// password is reported at startup instead of at the first tool call.
pub async fn connect_sap_adt(
    manager: &mut McpManager,
    config: sap_adt::SapAdtConfig,
) -> Result<()> {
    let client = sap_adt::AdtClient::new(&config, manager.timeout)?;
    tokio::time::timeout(manager.timeout, client.connect())
        .await
        .map_err(|_| anyhow!("timed out after {}s", manager.timeout.as_secs()))?
        .with_context(|| format!("could not log on to {}", config.url))?;
    let server = sap_adt::SapAdtServer::new(client, config.edit);
    let (client, tools) = tokio::time::timeout(manager.timeout, serve_in_process(server))
        .await
        .map_err(|_| anyhow!("timed out after {}s", manager.timeout.as_secs()))??;
    manager.add_server(SAP_ADT_SERVER_NAME, client, tools);
    Ok(())
}

/// Runs `server` on one end of an in-memory pipe and connects a client to
/// the other end. The server task ends when the client disconnects.
async fn serve_in_process<S: rmcp::ServerHandler>(
    server: S,
) -> Result<(RunningService<RoleClient, ()>, Vec<Value>)> {
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    let client = ().serve(client_io).await.context("initialization failed")?;
    let tools = list_tools(&client).await?;
    Ok((client, tools))
}

#[async_trait]
impl ToolExecutor for McpManager {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        self.read()
            .tools
            .iter()
            .map(|tool| tool.spec.clone())
            .collect()
    }

    fn display_name(&self, exposed_name: &str) -> Option<String> {
        let connected = self.read();
        let tool = connected.tool(exposed_name)?;
        Some(format!("{}/{}", tool.server, tool.tool))
    }

    async fn call(&self, exposed_name: &str, args_json: &str) -> Result<String> {
        let (server, tool) = {
            let connected = self.read();
            connected
                .tool(exposed_name)
                .and_then(|tool| {
                    let server = connected.servers.iter().find(|it| it.name == tool.server)?;
                    Some((Arc::clone(server), tool.tool.clone()))
                })
                .ok_or_else(|| anyhow!("unknown tool `{exposed_name}`"))?
        };
        let arguments = parse_arguments(args_json)?;
        let mut params = CallToolRequestParams::new(tool);
        if let Some(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        let result = tokio::time::timeout(self.timeout, server.client.call_tool(params))
            .await
            .map_err(|_| anyhow!("tool call timed out after {}s", self.timeout.as_secs()))?
            .with_context(|| format!("MCP server `{}` returned an error", server.name))?;
        Ok(flatten_tool_result(&serde_json::to_value(&result)?))
    }

    fn describe(&self) -> String {
        describe_servers(&self.servers())
    }

    fn servers(&self) -> Vec<ToolServer> {
        let connected = self.read();
        let tools = |name: &Arc<str>| {
            let own = connected.tools.iter().filter(|tool| tool.server == *name);
            own.map(|tool| ServerTool {
                name: tool.tool.clone(),
                exposed: tool.spec.name.clone(),
                description: tool.spec.description.clone(),
            })
            .collect()
        };
        let servers = connected.servers.iter();
        servers
            .map(|server| ToolServer {
                name: server.name.to_string(),
                tools: tools(&server.name),
            })
            .collect()
    }

    fn mcp_manager(&self) -> Option<&McpManager> {
        Some(self)
    }

    async fn shutdown(&mut self) {
        let connected = std::mem::take(&mut *self.write());
        stop(connected.servers).await;
    }
}

fn parse_arguments(args_json: &str) -> Result<Option<serde_json::Map<String, Value>>> {
    if args_json.trim().is_empty() {
        return Ok(None);
    }
    match serde_json::from_str::<Value>(args_json).context("tool arguments are not valid JSON")? {
        Value::Object(map) => Ok(Some(map)),
        Value::Null => Ok(None),
        _ => bail!("tool arguments must be a JSON object"),
    }
}

async fn connect(config: &McpServerConfig) -> Result<(RunningService<RoleClient, ()>, Vec<Value>)> {
    let client = match config {
        McpServerConfig::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            // A relative path belongs to the server's working directory;
            // where else it would be looked for depends on the system.
            let command = match cwd {
                Some(cwd) if command.contains(['/', '\\']) && cwd.join(command).is_file() => {
                    cwd.join(command).to_string_lossy().into_owned()
                }
                _ => command.clone(),
            };
            let program = rmcp::transport::which_command(&command)
                .map(|cmd| cmd.as_std().get_program().to_os_string())
                .unwrap_or_else(|_| command.clone().into());
            let mut cmd = tokio::process::Command::new(program);
            cmd.args(args).envs(env);
            if let Some(cwd) = cwd {
                cmd.current_dir(cwd);
            }
            let (transport, _) = TokioChildProcess::builder(cmd)
                .stderr(Stdio::null())
                .spawn()
                .with_context(|| format!("could not start `{command}`"))?;
            ().serve(transport).await.context("initialization failed")?
        }
        McpServerConfig::Http { url, headers, .. } => {
            let mut config = StreamableHttpClientTransportConfig::with_uri(url.as_str());
            if let Some(value) = headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                .map(|(_, value)| value)
            {
                let token = value
                    .strip_prefix("Bearer ")
                    .or_else(|| value.strip_prefix("bearer "))
                    .unwrap_or(value);
                config = config.auth_header(token);
            }
            let transport = StreamableHttpClientTransport::from_config(
                config.custom_headers(custom_headers(headers)?),
            );
            ().serve(transport).await.context("initialization failed")?
        }
        McpServerConfig::Sse { url, headers } => {
            let mut header_map = http::HeaderMap::new();
            for (name, value) in headers {
                header_map.insert(
                    http::HeaderName::from_bytes(name.as_bytes())
                        .with_context(|| format!("invalid header name `{name}`"))?,
                    http::HeaderValue::from_str(value)
                        .with_context(|| format!("invalid value for header `{name}`"))?,
                );
            }
            let transport = SseClientTransport::connect(url, header_map).await?;
            ().serve(transport).await.context("initialization failed")?
        }
    };
    let tools = list_tools(&client).await?;
    Ok((client, tools))
}

/// The headers of a streamable HTTP entry except `Authorization`, which
/// rmcp sets itself (from the static token or the OAuth sign-in).
fn custom_headers(
    headers: &BTreeMap<String, String>,
) -> Result<HashMap<http::HeaderName, http::HeaderValue>> {
    let mut custom = HashMap::new();
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("authorization") {
            continue;
        }
        custom.insert(
            http::HeaderName::from_bytes(name.as_bytes())
                .with_context(|| format!("invalid header name `{name}`"))?,
            http::HeaderValue::from_str(value)
                .with_context(|| format!("invalid value for header `{name}`"))?,
        );
    }
    Ok(custom)
}

/// Signs in to a streamable HTTP server with OAuth (cached tokens or the
/// browser, not bound by `timeout`) and connects it (bound by `timeout`).
async fn connect_oauth(
    name: &str,
    url: &str,
    headers: &BTreeMap<String, String>,
    oauth: &McpOAuthConfig,
    timeout: Duration,
    notify: &dyn Fn(&str),
) -> Result<(RunningService<RoleClient, ()>, Vec<Value>)> {
    let settings = oauth.settings(name, url)?;
    let client = oauth::authorize(&settings, notify)
        .await
        .context("OAuth sign-in failed")?;
    let config =
        StreamableHttpClientTransportConfig::with_uri(url).custom_headers(custom_headers(headers)?);
    let transport = StreamableHttpClientTransport::with_client(client, config);
    tokio::time::timeout(timeout, async {
        let client = ().serve(transport).await.context("initialization failed")?;
        let tools = list_tools(&client).await?;
        anyhow::Ok((client, tools))
    })
    .await
    .map_err(|_| anyhow!("timed out after {}s", timeout.as_secs()))?
}

async fn list_tools(client: &RunningService<RoleClient, ()>) -> Result<Vec<Value>> {
    let tools = client
        .list_all_tools()
        .await
        .context("could not list tools")?;
    Ok(tools
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?)
}

#[cfg(all(test, unix))]
pub mod testing {
    use std::os::unix::fs::PermissionsExt;

    /// Writes a stdio server as a shell script: it answers the handshake and offers the
    /// tool `hello`. With an argument it leaves the file `started-<argument>` where it runs.
    pub fn write_server(path: &std::path::Path) {
        std::fs::write(
            path,
            r#"#!/bin/sh
[ -n "$1" ] && touch "started-$1"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"t","version":"1"}}}\n' "$id" ;;
    *'"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"hello","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
  esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_stdio_and_http_servers() {
        let config: Value = toml::from_str(
            r#"
[fs]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "."]
env = { FOO = "bar" }
[docs]
url = "https://example.com/mcp"
headers = { Authorization = "Bearer abc" }
"#,
        )
        .unwrap();
        let servers = parse_mcp_config(&config).unwrap();
        assert_eq!(
            servers["fs"],
            McpServerConfig::Stdio {
                command: "npx".into(),
                args: vec![
                    "-y".into(),
                    "@modelcontextprotocol/server-filesystem".into(),
                    ".".into()
                ],
                env: BTreeMap::from([("FOO".into(), "bar".into())]),
                cwd: None,
            }
        );
        assert_eq!(
            servers["docs"],
            McpServerConfig::Http {
                url: "https://example.com/mcp".into(),
                headers: BTreeMap::from([("Authorization".into(), "Bearer abc".into())]),
                oauth: None,
            }
        );
    }

    #[test]
    fn parses_oauth_settings() {
        let config = json!({
            "simple": { "url": "https://mcp.example.com", "oauth": true },
            "off": { "url": "https://mcp.example.com", "oauth": false },
            "full": {
                "url": "https://mcp.example.com/mcp",
                "headers": { "X-Site": "a" },
                "oauth": {
                    "client_id": "persuader",
                    "client_secret_env": "MY_SECRET",
                    "scopes": "read write",
                    "redirect_port": 0,
                    "authorization_endpoint": "https://idp.example.com/authorize",
                    "token_endpoint": "https://idp.example.com/token",
                    "allow_private_addresses": true
                }
            }
        });
        let servers = parse_mcp_config(&config).unwrap();
        assert_eq!(servers["simple"].oauth(), Some(&McpOAuthConfig::default()));
        assert_eq!(servers["off"].oauth(), None);
        let full = servers["full"].oauth().unwrap();
        assert_eq!(full.client_id.as_deref(), Some("persuader"));
        assert_eq!(full.client_secret_env.as_deref(), Some("MY_SECRET"));
        assert_eq!(full.scopes, vec!["read".to_string(), "write".to_string()]);
        assert_eq!(full.redirect_port, Some(0));
        assert!(full.allow_private_addresses);

        let settings = full.settings("full", "https://mcp.example.com/mcp");
        // The secret comes only from the environment, which is unset here.
        let error = settings.unwrap_err().to_string();
        assert!(error.contains("MY_SECRET"), "{error}");

        let simple = servers["simple"]
            .oauth()
            .unwrap()
            .settings("simple", "https://mcp.example.com")
            .unwrap();
        assert_eq!(
            simple.client_metadata_url.as_deref(),
            Some(oauth::DEFAULT_CLIENT_METADATA_URL)
        );
        assert_eq!(simple.redirect_port, oauth::DEFAULT_REDIRECT_PORT);
        assert!(simple.credentials_path.ends_with("simple.json"));
    }

    #[test]
    fn rejects_invalid_oauth_settings() {
        for (entry, expected) in [
            (
                json!({ "url": "https://x", "oauth": "yes" }),
                "`oauth` must be",
            ),
            (
                json!({ "url": "https://x", "oauth": { "secret": "x" } }),
                "unknown oauth key",
            ),
            (
                json!({ "url": "https://x", "oauth": { "redirect_port": 70000 } }),
                "port number",
            ),
            (
                json!({ "url": "https://x", "type": "sse", "oauth": true }),
                "streamable HTTP",
            ),
            (
                json!({ "url": "https://x", "oauth": true, "headers": { "authorization": "Bearer t" } }),
                "either `oauth`",
            ),
        ] {
            let error = parse_mcp_config(&json!({ "s": entry }))
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn custom_headers_leave_out_authorization() {
        let headers = BTreeMap::from([
            ("Authorization".to_string(), "Bearer t".to_string()),
            ("X-Site".to_string(), "a".to_string()),
        ]);
        let custom = custom_headers(&headers).unwrap();
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[&http::HeaderName::from_static("x-site")], "a");
    }

    #[test]
    fn rejects_server_without_command_or_url() {
        let config: Value = toml::from_str("[broken]\nargs = [\"x\"]\n").unwrap();
        let error = parse_mcp_config(&config).unwrap_err().to_string();
        assert!(error.contains("broken"));
        assert!(error.contains("`command`"));
    }

    #[test]
    fn parses_sse_server_and_rejects_unknown_type() {
        let config: Value = toml::from_str(
            r#"
[ide]
type = "sse"
url = "http://127.0.0.1:64522/sse"
headers = { X-Project = "C:/work" }
[stream]
type = "streamable-http"
url = "http://127.0.0.1:64522/stream"
"#,
        )
        .unwrap();
        let servers = parse_mcp_config(&config).unwrap();
        assert_eq!(
            servers["ide"],
            McpServerConfig::Sse {
                url: "http://127.0.0.1:64522/sse".into(),
                headers: BTreeMap::from([("X-Project".into(), "C:/work".into())]),
            }
        );
        assert!(matches!(servers["stream"], McpServerConfig::Http { .. }));

        let config: Value = toml::from_str("[x]\ntype = \"ws\"\nurl = \"ws://h\"\n").unwrap();
        assert!(
            parse_mcp_config(&config)
                .unwrap_err()
                .to_string()
                .contains("`ws`")
        );
    }

    #[test]
    fn null_config_has_no_servers() {
        assert!(parse_mcp_config(&Value::Null).unwrap().is_empty());
    }

    #[test]
    fn sanitizes_and_deduplicates_tool_names() {
        let mut taken = HashSet::new();
        let first = sanitize_tool_name("my server", "read.file", &taken);
        assert_eq!(first, "my_server__read_file");
        taken.insert(first);
        assert_eq!(
            sanitize_tool_name("my-server", "read/file", &taken),
            "my-server__read_file"
        );
        assert_eq!(
            sanitize_tool_name("my server", "read file", &taken),
            "my_server__read_file_2"
        );
        let long = sanitize_tool_name(&"s".repeat(40), &"t".repeat(40), &HashSet::new());
        assert_eq!(long.len(), 64);
        let mut taken = HashSet::from([long.clone()]);
        let second = sanitize_tool_name(&"s".repeat(40), &"t".repeat(40), &taken);
        assert_eq!(second.len(), 64);
        assert!(second.ends_with("_2"));
        taken.insert(second);
    }

    #[test]
    fn flattens_text_and_summarizes_other_content() {
        let result = json!({
            "content": [
                {"type": "text", "text": "hello"},
                {"type": "image", "data": "AAAA", "mimeType": "image/png"},
                {"type": "resource", "resource": {"uri": "file:///a.txt", "text": "body"}},
                {"type": "resource_link", "uri": "file:///b.txt", "name": "b"}
            ]
        });
        assert_eq!(
            flatten_tool_result(&result),
            "hello\n[image content image/png omitted]\n[resource file:///a.txt]\nbody\n[resource link file:///b.txt]"
        );
    }

    #[test]
    fn flattens_errors_and_structured_content() {
        assert_eq!(
            flatten_tool_result(
                &json!({"content": [{"type": "text", "text": "boom"}], "isError": true})
            ),
            "Tool error: boom"
        );
        assert_eq!(
            flatten_tool_result(&json!({"content": [], "structuredContent": {"a": 1}})),
            "{\"a\":1}"
        );
    }

    #[test]
    fn parses_tool_arguments() {
        assert_eq!(parse_arguments("").unwrap(), None);
        assert_eq!(parse_arguments("null").unwrap(), None);
        assert_eq!(
            parse_arguments("{\"a\":1}").unwrap().unwrap()["a"],
            json!(1)
        );
        assert!(parse_arguments("[1]").is_err());
        assert!(parse_arguments("{bad").is_err());
    }

    #[test]
    fn empty_manager_describes_no_servers() {
        let manager = McpManager::default();
        assert!(manager.is_empty());
        assert!(manager.tool_specs().is_empty());
        assert_eq!(manager.describe(), "No MCP servers connected.");
    }
}
