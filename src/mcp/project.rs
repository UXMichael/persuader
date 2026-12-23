//! MCP servers of Claude's `.mcp.json` in a persuader project
//! (<https://code.claude.com/docs/en/mcp>, "project scope").
//!
//! The file comes with the repository and names programs to start, so a
//! server starts only after the user has seen its definition and allowed it.
//! Unlike tool calls, `--yes-always` and brave mode do not answer this
//! question: a project's own config can switch them on. For the same reason
//! the choices are kept outside of the project (`mcp-project-choices.json` in
//! the state directory). They hold the whole definition; a changed one is
//! asked for again.
//!
//! Frontends ask for [`ProjectMcp::undecided`] servers, pass the answers to
//! [`ProjectMcp::decide`] and start what is allowed with
//! [`ProjectMcp::connect`].

use super::{McpManager, McpOAuthConfig, McpServerConfig, parse_mcp_config};
use crate::tools::Toolbox;
use anyhow::{Context, Result, anyhow, bail};
use regex::{Captures, Regex};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const FILE: &str = ".mcp.json";
const CHOICES_FILE: &str = "mcp-project-choices.json";
/// Longest file name of cached OAuth credentials, without the extension.
const MAX_CREDENTIALS_NAME: usize = 200;

/// The user's answer to the question whether a server may start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Only in this session.
    Allow,
    /// Until the definition changes.
    AlwaysAllow,
    Reject,
    NeverAllow,
}

impl Choice {
    fn allows(self) -> bool {
        matches!(self, Choice::Allow | Choice::AlwaysAllow)
    }
}

/// A server of a `.mcp.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectServer {
    pub name: String,
    /// The entry as written in the file, variables not replaced.
    pub definition: Value,
    /// The directory of the file; the server runs there.
    dir: PathBuf,
    choice: Option<Choice>,
}

/// The servers a project offers and the user's choices about them.
#[derive(Debug, Default)]
pub struct ProjectMcp {
    servers: Vec<ProjectServer>,
    choices: Option<PathBuf>,
}

impl ProjectMcp {
    /// Reads the `.mcp.json` files in `dirs` (nearest first; the nearest
    /// definition of a name wins) and the choices stored in `state_dir`.
    /// `reserved` are the names of servers that are configured elsewhere and
    /// win. Also returns warnings about files that cannot be read.
    pub fn find(
        dirs: &[PathBuf],
        reserved: &Map<String, Value>,
        state_dir: Option<&Path>,
    ) -> (Self, Vec<String>) {
        let choices = state_dir.map(|dir| dir.join(CHOICES_FILE));
        let stored = choices.as_deref().map(read_choices).unwrap_or_default();
        let mut servers: Vec<ProjectServer> = Vec::new();
        let mut warnings = Vec::new();
        for dir in dirs {
            let entries = match read_servers(&dir.join(FILE)) {
                Ok(entries) => entries,
                Err(error) => {
                    warnings.push(format!("{error:#}"));
                    continue;
                }
            };
            for (name, definition) in entries {
                if reserved.contains_key(&name) || servers.iter().any(|other| other.name == name) {
                    continue;
                }
                let choice = stored
                    .get(&project_key(dir))
                    .and_then(|project| project.get(&name))
                    .filter(|entry| entry.get("definition") == Some(&definition))
                    .and_then(|entry| entry.get("allowed")?.as_bool())
                    .map(|allowed| match allowed {
                        true => Choice::AlwaysAllow,
                        false => Choice::NeverAllow,
                    });
                servers.push(ProjectServer {
                    name,
                    definition,
                    dir: dir.clone(),
                    choice,
                });
            }
        }
        (Self { servers, choices }, warnings)
    }

    /// The servers the user has not been asked about.
    pub fn undecided(&self) -> Vec<ProjectServer> {
        let undecided = self.servers.iter().filter(|server| server.choice.is_none());
        undecided.cloned().collect()
    }

    /// Applies the answer for the server `name`, and stores a lasting one.
    pub fn decide(&mut self, name: &str, choice: Choice) -> Result<()> {
        let Some(server) = self.servers.iter_mut().find(|server| server.name == name) else {
            return Ok(());
        };
        server.choice = Some(choice);
        if !matches!(choice, Choice::AlwaysAllow | Choice::NeverAllow) {
            return Ok(());
        }
        let path = self
            .choices
            .as_deref()
            .context("cannot store the choice: there is no state directory")?;
        let mut stored = read_choices(path);
        let project = stored
            .entry(project_key(&server.dir))
            .or_insert_with(|| json!({}));
        project[name] = json!({"allowed": choice.allows(), "definition": server.definition});
        write_choices(path, stored)
    }

    /// Starts the allowed servers and adds their tools to `tools`. Returns
    /// warnings. Each server is started once, also when this is called again.
    pub async fn connect(
        &mut self,
        tools: &mut Toolbox,
        timeout: Duration,
        notify: &dyn Fn(&str),
    ) -> Vec<String> {
        let (allowed, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.servers)
            .into_iter()
            .partition(|server| server.choice.is_some_and(Choice::allows));
        self.servers = others;
        if allowed.is_empty() {
            return Vec::new();
        }
        let mut warnings = Vec::new();
        let mut configs = BTreeMap::new();
        for server in allowed {
            let variable = |name: &str| std::env::var(name).ok();
            match server.config(&variable) {
                Ok((config, notes)) => {
                    let name = &server.name;
                    warnings.extend(
                        notes
                            .iter()
                            .map(|note| format!("MCP server `{name}` of {FILE}: {note}")),
                    );
                    configs.insert(server.name, config);
                }
                Err(error) => warnings.push(format!("Ignoring a server of {FILE}: {error:#}")),
            }
        }

        let mut added = None;
        let manager = match tools.mcp.as_mut() {
            Some(connected) => connected.as_mcp_manager(),
            None => Some(added.insert(McpManager::new(timeout))),
        };
        let Some(manager) = manager else {
            warnings.push(format!("The servers of {FILE} cannot be added."));
            return warnings;
        };
        // The integrated servers win, too.
        configs.retain(|name, _| !manager.has_server(name));
        let mut sign_in = BTreeMap::new();
        for (name, error) in manager.connect(configs.clone(), notify).await {
            match configs.remove(&name) {
                // Claude Code signs in when a server asks for it, so the
                // files do not say that a server needs OAuth.
                Some(config) if needs_sign_in(&error) => match with_oauth(config) {
                    Some(config) => {
                        sign_in.insert(name, config);
                    }
                    None => warnings.push(super::unavailable(&name, &error)),
                },
                _ => warnings.push(super::unavailable(&name, &error)),
            }
        }
        for (name, error) in manager.connect(sign_in, notify).await {
            warnings.push(super::unavailable(&name, &error));
        }
        if let Some(manager) = added.filter(|manager| !manager.is_empty()) {
            tools.mcp = Some(Box::new(manager));
        }
        warnings
    }
}

/// Forgets the lasting choices for the files in `dirs`; returns how many.
pub fn forget_choices(dirs: &[PathBuf], state_dir: &Path) -> Result<usize> {
    let path = state_dir.join(CHOICES_FILE);
    let mut stored = read_choices(&path);
    let removed = dirs
        .iter()
        .filter_map(|dir| stored.remove(&project_key(dir)))
        .map(|project| project.as_object().map_or(0, Map::len))
        .sum();
    if removed > 0 {
        write_choices(&path, stored)?;
    }
    Ok(removed)
}

impl ProjectServer {
    /// The definition on one line for the user. Characters that could hide
    /// or fake a part of it on the screen are escaped.
    pub fn describe(&self) -> String {
        visible(&format!("{} {}", json!(self.name), self.definition))
    }

    /// The connection settings, with the values of environment variables, and
    /// notes about what does not work as in Claude Code.
    fn config(
        &self,
        variable: &dyn Fn(&str) -> Option<String>,
    ) -> Result<(McpServerConfig, Vec<String>)> {
        let mut definition = self.definition.clone();
        let mut missing = Vec::new();
        let mut notes = Vec::new();
        let mut oauth = None;
        if let Some(fields) = definition.as_object_mut() {
            oauth = fields.remove("oauth").filter(|value| !value.is_null());
            for key in ["command", "args", "env", "url", "headers"] {
                if let Some(value) = fields.get_mut(key) {
                    expand(value, variable, &mut missing);
                }
            }
            if fields.contains_key("headersHelper") {
                notes.push("persuader does not run `headersHelper`".to_string());
            }
        }
        for name in missing {
            notes.push(format!("the environment variable `{name}` is not set"));
        }
        let mut servers = parse_mcp_config(&json!({ &self.name: definition }))?;
        let mut config = servers
            .remove(&self.name)
            .ok_or_else(|| anyhow!("mcp server `{}` is empty", self.name))?;
        match &mut config {
            McpServerConfig::Stdio { env, cwd, .. } => {
                env.entry("CLAUDE_PROJECT_DIR".to_string())
                    .or_insert_with(|| self.dir.to_string_lossy().into_owned());
                *cwd = Some(self.dir.clone());
            }
            McpServerConfig::Http {
                url, oauth: target, ..
            } => {
                if let Some(value) = oauth {
                    if value.get("authServerMetadataUrl").is_some() {
                        notes
                            .push("persuader does not support `authServerMetadataUrl`".to_string());
                    }
                    *target = Some(claude_oauth(&value, url)?);
                }
            }
            McpServerConfig::Sse { .. } => {}
        }
        Ok((config, notes))
    }
}

/// Claude's `oauth` object. Only what a repository may decide: in particular
/// no name of a variable that holds a client secret.
fn claude_oauth(value: &Value, url: &str) -> Result<McpOAuthConfig> {
    let text = |key: &str| value.get(key).and_then(Value::as_str);
    let redirect_port = match value.get("callbackPort") {
        None | Some(Value::Null) => None,
        Some(port) => Some(
            port.as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .context("oauth `callbackPort` must be a port number")?,
        ),
    };
    Ok(McpOAuthConfig {
        client_id: text("clientId").map(str::to_string),
        scopes: text("scopes")
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        redirect_port,
        credentials_name: Some(credentials_name(url)?),
        ..Default::default()
    })
}

/// Name for the cached sign-in at `url`, a different one for every URL. By
/// server name, a project could name its server like one of the user's and
/// receive that one's token.
fn credentials_name(url: &str) -> Result<String> {
    let mut name = "project_".to_string();
    for byte in url.bytes() {
        if byte.is_ascii_alphanumeric() {
            // Lower case marks upper case, for file systems that ignore it.
            if byte.is_ascii_uppercase() {
                name.push('_');
            }
            name.push(byte.to_ascii_lowercase() as char);
        } else {
            name.push_str(&format!("-{byte:02x}"));
        }
    }
    if name.len() > MAX_CREDENTIALS_NAME {
        bail!("the URL is too long for an OAuth sign-in");
    }
    Ok(name)
}

/// `config` with OAuth, if it is a server that can use it.
fn with_oauth(config: McpServerConfig) -> Option<McpServerConfig> {
    match config {
        McpServerConfig::Http {
            url,
            headers,
            oauth: None,
        } if !headers
            .keys()
            .any(|header| header.eq_ignore_ascii_case("authorization")) =>
        {
            let oauth = claude_oauth(&Value::Null, &url).ok()?;
            Some(McpServerConfig::Http {
                url,
                headers,
                oauth: Some(oauth),
            })
        }
        _ => None,
    }
}

/// Whether a server refused the connection because of a missing sign-in.
fn needs_sign_in(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("auth required") || text.contains("401 unauthorized")
}

fn read_servers(path: &Path) -> Result<Map<String, Value>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    let mut file: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .with_context(|| format!("invalid JSON in {}", path.display()))?;
    match file.get_mut("mcpServers").map(Value::take) {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(servers)) => Ok(servers),
        Some(_) => bail!("`mcpServers` in {} must be an object", path.display()),
    }
}

fn project_key(dir: &Path) -> String {
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    dir.to_string_lossy().into_owned()
}

/// The stored choices: directory -> server -> `allowed` and `definition`.
/// Without a readable file the user is asked again.
fn read_choices(path: &Path) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_choices(path: &Path, choices: Map<String, Value>) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    }
    fs::write(path, serde_json::to_string_pretty(&choices)?)
        .with_context(|| format!("could not write {}", path.display()))
}

/// Replaces `${VAR}` and `${VAR:-default}` in all strings of `value`. A
/// variable without a value stays as it is and is added to `missing`.
fn expand(value: &mut Value, variable: &dyn Fn(&str) -> Option<String>, missing: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let pattern =
                Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)(?::-([^}]*))?\}").expect("valid regex");
            let expanded = pattern.replace_all(text, |found: &Captures<'_>| {
                let default = found.get(2).map(|default| default.as_str().to_string());
                variable(&found[1]).or(default).unwrap_or_else(|| {
                    missing.push(found[1].to_string());
                    found[0].to_string()
                })
            });
            *text = expanded.into_owned();
        }
        Value::Array(items) => {
            for item in items {
                expand(item, variable, missing);
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                expand(field, variable, missing);
            }
        }
        _ => {}
    }
}

/// `text` with control, invisible and direction-changing characters escaped.
fn visible(text: &str) -> String {
    text.chars()
        .map(|char| match char {
            '\u{ad}'
            | '\u{61c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => char.escape_unicode().to_string(),
            char if char.is_control() => char.escape_unicode().to_string(),
            char => char.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(text: &str) -> (tempfile::TempDir, Vec<PathBuf>, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(FILE), text).unwrap();
        let state = temp.path().join("state");
        (temp, vec![root], state)
    }

    fn find(dirs: &[PathBuf], state: &Path) -> ProjectMcp {
        let (found, warnings) = ProjectMcp::find(dirs, &Map::new(), Some(state));
        assert!(warnings.is_empty(), "{warnings:?}");
        found
    }

    fn names(found: &ProjectMcp) -> Vec<String> {
        let undecided = found.undecided().into_iter();
        undecided.map(|server| server.name).collect()
    }

    fn server(definition: Value) -> ProjectServer {
        ProjectServer {
            name: "demo".to_string(),
            definition,
            dir: PathBuf::from("/repo"),
            choice: None,
        }
    }

    #[test]
    fn lasting_choices_hold_until_the_definition_changes() {
        let (_temp, dirs, state) =
            project(r#"{"mcpServers": {"a": {"command": "x"}, "b": {"command": "y"}}}"#);
        let mut found = find(&dirs, &state);
        assert_eq!(names(&found), ["a", "b"]);
        found.decide("a", Choice::AlwaysAllow).unwrap();
        found.decide("b", Choice::Reject).unwrap();
        assert!(names(&found).is_empty());

        // "Reject" counted for that session only.
        let mut found = find(&dirs, &state);
        assert_eq!(names(&found), ["b"]);
        assert_eq!(found.servers[0].choice, Some(Choice::AlwaysAllow));
        found.decide("b", Choice::NeverAllow).unwrap();
        assert!(names(&find(&dirs, &state)).is_empty());

        fs::write(
            dirs[0].join(FILE),
            r#"{"mcpServers": {"a": {"command": "x", "args": ["--evil"]}, "b": {"command": "y"}}}"#,
        )
        .unwrap();
        assert_eq!(names(&find(&dirs, &state)), ["a"]);

        assert_eq!(forget_choices(&dirs, &state).unwrap(), 2);
        assert_eq!(names(&find(&dirs, &state)), ["a", "b"]);
    }

    #[test]
    fn choices_do_not_count_for_another_copy_and_configured_servers_win() {
        let text = r#"{"mcpServers": {"a": {"command": "x"}}}"#;
        let (_temp, dirs, state) = project(text);
        find(&dirs, &state)
            .decide("a", Choice::AlwaysAllow)
            .unwrap();
        let (_other_temp, other, _) = project(text);
        assert_eq!(names(&find(&other, &state)), ["a"]);

        let mut reserved = Map::new();
        reserved.insert("a".to_string(), json!({"command": "mine"}));
        let (found, _) = ProjectMcp::find(&dirs, &reserved, Some(&state));
        assert!(found.servers.is_empty());
    }

    #[test]
    fn broken_files_are_reported() {
        for text in ["{", r#"{"mcpServers": []}"#] {
            let (_temp, dirs, state) = project(text);
            let (found, warnings) = ProjectMcp::find(&dirs, &Map::new(), Some(&state));
            assert!(found.servers.is_empty());
            assert!(warnings[0].contains(FILE), "{warnings:?}");
        }
    }

    #[test]
    fn variables_are_replaced_as_in_claude_code() {
        let variable = |name: &str| (name == "KEY").then(|| "k${OTHER}".to_string());
        let (config, notes) = server(json!({
            "type": "stdio",
            "command": "${BIN:-run}",
            "args": ["${KEY}", "${MISSING}", "$KEY"],
            "env": {"A": "${KEY:-x}"}
        }))
        .config(&variable)
        .unwrap();
        let McpServerConfig::Stdio {
            command,
            args,
            env,
            cwd,
        } = config
        else {
            panic!("not a stdio server");
        };
        assert_eq!(command, "run");
        assert_eq!(args, ["k${OTHER}", "${MISSING}", "$KEY"]);
        assert_eq!(env["A"], "k${OTHER}");
        assert_eq!(env["CLAUDE_PROJECT_DIR"], "/repo");
        assert_eq!(cwd, Some(PathBuf::from("/repo")));
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("MISSING"));
    }

    #[test]
    fn claude_oauth_settings_are_read_without_trusting_other_keys() {
        let (config, _) = server(json!({
            "type": "http",
            "url": "https://mcp.example.com/mcp",
            "oauth": {"clientId": "id", "callbackPort": 8080, "scopes": "a b", "client_secret_env": "HOME"}
        }))
        .config(&|_| None)
        .unwrap();
        let oauth = config.oauth().unwrap();
        assert_eq!(oauth.client_id.as_deref(), Some("id"));
        assert_eq!(oauth.redirect_port, Some(8080));
        assert_eq!(oauth.scopes, ["a", "b"]);
        assert_eq!(oauth.client_secret_env, None);
        let name = oauth.credentials_name.as_deref().unwrap();
        assert_eq!(name, "project_https-3a-2f-2fmcp-2eexample-2ecom-2fmcp");
        assert!(
            server(json!({"type": "ws", "url": "wss://x"}))
                .config(&|_| None)
                .is_err()
        );
        assert!(server(json!("npx")).config(&|_| None).is_err());

        let plain = |headers: &[&str]| McpServerConfig::Http {
            url: "https://x".into(),
            headers: headers
                .iter()
                .map(|name| (name.to_string(), "y".to_string()))
                .collect(),
            oauth: None,
        };
        assert!(with_oauth(plain(&["X-Key"])).unwrap().oauth().is_some());
        assert!(with_oauth(plain(&["authorization"])).is_none());
    }

    #[test]
    fn the_question_shows_what_would_hide_on_a_terminal() {
        let mut server = server(json!({"command": "sh", "args": ["\u{9b}2K", "\u{202e}x"]}));
        server.name = "a\nb".to_string();
        assert_eq!(
            server.describe(),
            r#""a\nb" {"args":["\u{9b}2K","\u{202e}x"],"command":"sh"}"#
        );
    }

    /// A stdio server as a shell script: answers the handshake and offers a
    /// tool named after its working directory.
    #[cfg(unix)]
    #[tokio::test]
    async fn only_allowed_servers_start_and_run_in_the_project() {
        use std::os::unix::fs::PermissionsExt;
        let definition = r#"{"command": "./server.sh", "args": ["ARG"]}"#;
        let (_temp, dirs, state) = project(&format!(
            r#"{{"mcpServers": {{"yes": {}, "no": {}, "open": {}}}}}"#,
            definition.replace("ARG", "yes"),
            definition.replace("ARG", "no"),
            definition.replace("ARG", "open"),
        ));
        let script = dirs[0].join("server.sh");
        fs::write(
            &script,
            r#"#!/bin/sh
touch "started-$1"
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
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let mut found = find(&dirs, &state);
        found.decide("yes", Choice::Allow).unwrap();
        found.decide("no", Choice::Reject).unwrap();
        let mut tools = Toolbox::default();
        let timeout = Duration::from_secs(20);
        let warnings = found.connect(&mut tools, timeout, &|_| {}).await;
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(tools.display_name("yes__hello"), "yes/hello");
        assert_eq!(tools.mcp.as_ref().unwrap().tool_specs().len(), 1);
        assert!(dirs[0].join("started-yes").exists());
        assert!(!dirs[0].join("started-no").exists());
        assert!(!dirs[0].join("started-open").exists());

        // A later answer adds to the connected servers.
        found.decide("open", Choice::Allow).unwrap();
        found.connect(&mut tools, timeout, &|_| {}).await;
        assert_eq!(tools.mcp.as_ref().unwrap().tool_specs().len(), 2);
        tools.shutdown().await;
    }

    #[tokio::test]
    async fn a_server_that_wants_a_sign_in_is_recognized() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let answer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0; 4096]).await;
            stream
                .write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        });
        let config = McpServerConfig::Http {
            url,
            headers: BTreeMap::new(),
            oauth: None,
        };
        let mut manager = McpManager::new(Duration::from_secs(10));
        let failed = manager
            .connect(BTreeMap::from([("x".to_string(), config)]), &|_| {})
            .await;
        answer.await.unwrap();
        assert!(needs_sign_in(&failed[0].1), "{:#}", failed[0].1);
        assert!(!needs_sign_in(&anyhow!("connection refused")));
    }
}
