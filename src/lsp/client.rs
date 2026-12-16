//! A minimal Language Server Protocol client: JSON-RPC with `Content-Length`
//! framing over the server's stdin/stdout.
//!
//! The client keeps the documents it opened in sync (always sending the full
//! text), collects `textDocument/publishDiagnostics` and tracks `$/progress`,
//! so that callers can wait until the server has finished analysing a change.

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, oneshot};

use super::uri::{path_key, path_to_uri, uri_to_path};

/// The server must have been silent this long before diagnostics count as final.
const QUIET: Duration = Duration::from_millis(750);
/// How long to wait for a server that never publishes for a file without problems.
const UNPUBLISHED_GRACE: Duration = Duration::from_secs(5);
/// JSON-RPC error code: the document changed while the request ran.
pub const CONTENT_MODIFIED: i64 = -32801;

/// A problem reported by the server.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub path: PathBuf,
    /// 0-based line.
    pub line: u32,
    /// 0-based column in UTF-16 code units.
    pub character: u32,
    /// 1 error, 2 warning, 3 information, 4 hint.
    pub severity: u8,
    pub message: String,
    pub code: Option<String>,
    pub source: Option<String>,
}

impl Diagnostic {
    fn from_lsp(path: &Path, value: &Value) -> Option<Self> {
        let start = value.get("range")?.get("start")?;
        let code = match value.get("code") {
            Some(Value::String(code)) => Some(code.clone()),
            Some(Value::Number(code)) => Some(code.to_string()),
            _ => None,
        };
        Some(Self {
            path: path.to_path_buf(),
            line: start.get("line")?.as_u64()? as u32,
            character: start.get("character")?.as_u64()? as u32,
            severity: value.get("severity").and_then(Value::as_u64).unwrap_or(1) as u8,
            message: value.get("message")?.as_str()?.to_string(),
            code,
            source: value
                .get("source")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }

    pub fn severity_name(&self) -> &'static str {
        match self.severity {
            1 => "error",
            2 => "warning",
            3 => "info",
            _ => "hint",
        }
    }
}

/// An error response of the server.
#[derive(Debug)]
pub struct ResponseError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for ResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl std::error::Error for ResponseError {}

#[derive(Default)]
struct State {
    /// Latest diagnostics per file (keyed by [`path_key`]).
    diagnostics: HashMap<String, Vec<Diagnostic>>,
    /// How often diagnostics were published per file.
    publish_counts: HashMap<String, u64>,
    /// Running `$/progress` tokens.
    progress: HashSet<String>,
    last_activity: Option<Instant>,
    closed: bool,
}

type Pending = Mutex<HashMap<i64, oneshot::Sender<Result<Value, ResponseError>>>>;
type Writer = Arc<tokio::sync::Mutex<Box<dyn AsyncWrite + Send + Unpin>>>;

struct Shared {
    state: Mutex<State>,
    changed: Notify,
    pending: Pending,
    settings: Value,
    root_uri: String,
}

impl Shared {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A document as the server knows it.
struct Document {
    path: PathBuf,
    version: i64,
    text: String,
}

/// A connection to one running language server.
pub struct LspClient {
    pub name: String,
    pub root: PathBuf,
    /// The server executable (empty for in-process test servers).
    pub program: PathBuf,
    writer: Writer,
    shared: Arc<Shared>,
    next_id: AtomicI64,
    capabilities: Mutex<Value>,
    documents: tokio::sync::Mutex<HashMap<String, Document>>,
    child: Mutex<Option<tokio::process::Child>>,
    reader: tokio::task::JoinHandle<()>,
}

impl LspClient {
    /// Starts `program` in `root` and initializes it.
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        name: &str,
        program: &Path,
        args: &[String],
        env: &[(String, String)],
        root: &Path,
        initialization_options: Option<Value>,
        settings: Option<Value>,
        timeout: Duration,
    ) -> Result<Self> {
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .envs(env.iter().map(|(key, value)| (key, value)))
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .with_context(|| format!("could not start `{}`", program.display()))?;
        let stdin = child.stdin.take().context("server stdin unavailable")?;
        let stdout = child.stdout.take().context("server stdout unavailable")?;
        let mut client = Self::connect(name, root, stdout, stdin, settings);
        client.program = program.to_path_buf();
        *client.child.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
        client.initialize(initialization_options, timeout).await?;
        Ok(client)
    }

    /// A client on an existing byte stream (not yet initialized).
    pub fn connect<R, W>(
        name: &str,
        root: &Path,
        reader: R,
        writer: W,
        settings: Option<Value>,
    ) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let writer: Writer = Arc::new(tokio::sync::Mutex::new(Box::new(writer)));
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            changed: Notify::new(),
            pending: Mutex::new(HashMap::new()),
            settings: settings.unwrap_or(Value::Null),
            root_uri: path_to_uri(root),
        });
        let reader = tokio::spawn(read_loop(reader, Arc::clone(&writer), Arc::clone(&shared)));
        Self {
            name: name.to_string(),
            root: root.to_path_buf(),
            program: PathBuf::new(),
            writer,
            shared,
            next_id: AtomicI64::new(1),
            capabilities: Mutex::new(Value::Null),
            documents: tokio::sync::Mutex::new(HashMap::new()),
            child: Mutex::new(None),
            reader,
        }
    }

    /// Sends `initialize` and `initialized`.
    pub async fn initialize(&self, options: Option<Value>, timeout: Duration) -> Result<()> {
        let root_uri = path_to_uri(&self.root);
        let folder_name = self
            .root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "root".to_string());
        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "persuader", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": root_uri,
            "rootPath": self.root.to_string_lossy(),
            "workspaceFolders": [{"uri": root_uri, "name": folder_name}],
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "window": {"workDoneProgress": true},
                "workspace": {
                    "configuration": true,
                    "workspaceFolders": true,
                    "symbol": {"dynamicRegistration": false},
                },
                "textDocument": {
                    "synchronization": {"dynamicRegistration": false, "didSave": true},
                    "publishDiagnostics": {"relatedInformation": false, "versionSupport": true},
                    "diagnostic": {"dynamicRegistration": false, "relatedDocumentSupport": false},
                    "definition": {"linkSupport": true},
                    "typeDefinition": {"linkSupport": true},
                    "implementation": {"linkSupport": true},
                    "references": {},
                    "hover": {"contentFormat": ["plaintext", "markdown"]},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                },
            },
        });
        if let Some(options) = options {
            params["initializationOptions"] = options;
        }
        let result = self
            .request("initialize", params, timeout)
            .await
            .context("initialize failed")?;
        *self.capabilities.lock().unwrap_or_else(|p| p.into_inner()) =
            result.get("capabilities").cloned().unwrap_or(Value::Null);
        self.notify("initialized", json!({})).await
    }

    /// Whether the server announced `capability` (e.g. `definitionProvider`).
    pub fn supports(&self, capability: &str) -> bool {
        let capabilities = self.capabilities.lock().unwrap_or_else(|p| p.into_inner());
        match capabilities.get(capability) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(_) => true,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.shared.state().closed
    }

    async fn write(&self, message: &Value) -> Result<()> {
        write_message(&self.writer, message).await
    }

    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.shared
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, sender);
        if self.is_closed() {
            self.shared
                .pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            return Err(anyhow!("language server `{}` has exited", self.name));
        }
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(error))) => Err(error.into()),
            Ok(Err(_)) => Err(anyhow!("language server `{}` has exited", self.name)),
            Err(_) => {
                self.shared
                    .pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id);
                let _ = self.notify("$/cancelRequest", json!({"id": id})).await;
                Err(anyhow!(
                    "`{method}` timed out after {} s",
                    timeout.as_secs_f32()
                ))
            }
        }
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await
    }

    /// Opens `path` with `text`, or sends the new text when it changed.
    /// With `save`, also sends `didSave` (servers such as rust-analyzer run
    /// their full check on save). Returns whether anything was sent.
    pub async fn sync_document(
        &self,
        path: &Path,
        language_id: &str,
        text: &str,
        save: bool,
    ) -> Result<bool> {
        let uri = path_to_uri(path);
        let mut documents = self.documents.lock().await;
        let key = path_key(path);
        let sent = match documents.get_mut(&key) {
            None => {
                self.notify(
                    "textDocument/didOpen",
                    json!({"textDocument": {"uri": uri, "languageId": language_id, "version": 1, "text": text}}),
                )
                .await?;
                documents.insert(
                    key,
                    Document {
                        path: path.to_path_buf(),
                        version: 1,
                        text: text.to_string(),
                    },
                );
                true
            }
            Some(document) if document.text != text => {
                document.version += 1;
                document.text = text.to_string();
                self.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": {"uri": uri, "version": document.version},
                        "contentChanges": [{"text": text}],
                    }),
                )
                .await?;
                true
            }
            Some(_) => false,
        };
        if sent && save {
            self.notify(
                "textDocument/didSave",
                json!({"textDocument": {"uri": uri}, "text": text}),
            )
            .await?;
        }
        Ok(sent)
    }

    /// Whether the server wants diagnostics to be requested (pull model,
    /// e.g. TypeScript 7) instead of publishing them.
    pub fn uses_pull_diagnostics(&self) -> bool {
        self.supports("diagnosticProvider")
    }

    /// Requests the diagnostics of every open document (pull model) and
    /// stores them like published ones.
    pub async fn pull_diagnostics(&self, timeout: Duration) {
        let paths: Vec<PathBuf> = self
            .documents
            .lock()
            .await
            .values()
            .map(|document| document.path.clone())
            .collect();
        for path in paths {
            let params = json!({"textDocument": {"uri": path_to_uri(&path)}});
            let mut result = self
                .request("textDocument/diagnostic", params.clone(), timeout)
                .await;
            for _ in 0..3 {
                let modified = matches!(&result, Err(error) if error
                    .downcast_ref::<ResponseError>()
                    .is_some_and(|error| error.code == CONTENT_MODIFIED));
                if !modified {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                result = self
                    .request("textDocument/diagnostic", params.clone(), timeout)
                    .await;
            }
            let Ok(result) = result else { continue };
            if result.get("kind").and_then(Value::as_str) != Some("full") {
                continue;
            }
            let diagnostics = result
                .get("items")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| Diagnostic::from_lsp(&path, item))
                        .collect()
                })
                .unwrap_or_default();
            let key = path_key(&path);
            let mut state = self.shared.state();
            *state.publish_counts.entry(key.clone()).or_default() += 1;
            state.diagnostics.insert(key, diagnostics);
        }
    }

    /// How often diagnostics were published for `path` so far; pass it to
    /// [`Self::wait_for_diagnostics`] after a change.
    pub fn publish_count(&self, path: &Path) -> u64 {
        self.shared
            .state()
            .publish_counts
            .get(&path_key(path))
            .copied()
            .unwrap_or(0)
    }

    /// Waits until the server published new diagnostics for every file in
    /// `marks` (path and [`Self::publish_count`] before the change), has no
    /// work in progress and was quiet for a moment. Returns false when
    /// `timeout` passed first or the server exited.
    pub async fn wait_for_diagnostics(&self, marks: &[(PathBuf, u64)], timeout: Duration) -> bool {
        let start = Instant::now();
        let deadline = start + timeout;
        let keys: Vec<(String, u64)> = marks
            .iter()
            .map(|(path, count)| (path_key(path), *count))
            .collect();
        loop {
            let notified = self.shared.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let wait = {
                let state = self.shared.state();
                if state.closed {
                    return false;
                }
                let published = keys.iter().all(|(key, count)| {
                    state.publish_counts.get(key).copied().unwrap_or(0) > *count
                });
                let quiet = state
                    .last_activity
                    .map(|time| time.elapsed())
                    .unwrap_or(QUIET);
                let busy = !state.progress.is_empty();
                if !busy && quiet >= QUIET && (published || start.elapsed() >= UNPUBLISHED_GRACE) {
                    return true;
                }
                if !busy && published {
                    QUIET - quiet
                } else {
                    Duration::from_millis(250)
                }
            };
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let _ = tokio::time::timeout(wait.min(deadline - now), notified).await;
        }
    }

    /// Current diagnostics of all files.
    pub fn all_diagnostics(&self) -> Vec<Diagnostic> {
        self.shared
            .state()
            .diagnostics
            .values()
            .flatten()
            .cloned()
            .collect()
    }

    /// Current diagnostics of `path`.
    pub fn diagnostics(&self, path: &Path) -> Vec<Diagnostic> {
        self.shared
            .state()
            .diagnostics
            .get(&path_key(path))
            .cloned()
            .unwrap_or_default()
    }

    /// Sends `shutdown` and `exit` and stops the process.
    pub async fn shutdown(&self) {
        if !self.is_closed() {
            let _ = self
                .request("shutdown", Value::Null, Duration::from_secs(3))
                .await;
            let _ = self.notify("exit", Value::Null).await;
        }
        let child = self.child.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(mut child) = child
            && tokio::time::timeout(Duration::from_secs(2), child.wait())
                .await
                .is_err()
        {
            let _ = child.kill().await;
        }
        self.reader.abort();
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn write_message(writer: &Writer, message: &Value) -> Result<()> {
    let body = message.to_string();
    let mut writer = writer.lock().await;
    writer
        .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
        .await?;
    writer.write_all(body.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads one framed message; `None` at the end of the stream.
pub async fn read_message<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .context("bad Content-Length")?,
            );
        }
    }
    let mut body = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut body).await?;
    Ok(Some(
        serde_json::from_slice(&body).context("invalid JSON from language server")?,
    ))
}

async fn read_loop<R: AsyncRead + Unpin>(reader: R, writer: Writer, shared: Arc<Shared>) {
    let mut reader = BufReader::new(reader);
    while let Ok(Some(message)) = read_message(&mut reader).await {
        handle_message(message, &writer, &shared).await;
        shared.changed.notify_waiters();
    }
    shared.state().closed = true;
    // Dropping the senders fails the pending requests.
    shared
        .pending
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
    shared.changed.notify_waiters();
}

async fn handle_message(message: Value, writer: &Writer, shared: &Shared) {
    shared.state().last_activity = Some(Instant::now());
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id").cloned();
    match (method, id) {
        (Some(method), Some(id)) => {
            let response = match server_request(method, message.get("params"), shared) {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(code) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": code, "message": format!("`{method}` is not supported")},
                }),
            };
            let _ = write_message(writer, &response).await;
        }
        (Some(method), None) => notification(method, message.get("params"), shared),
        (None, Some(id)) => {
            let Some(id) = id.as_i64() else { return };
            let sender = shared
                .pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            if let Some(sender) = sender {
                let result = match message.get("error") {
                    Some(error) => Err(ResponseError {
                        code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                        message: error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown error")
                            .to_string(),
                    }),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = sender.send(result);
            }
        }
        (None, None) => {}
    }
}

/// Answers requests the server sends to the client.
fn server_request(method: &str, params: Option<&Value>, shared: &Shared) -> Result<Value, i64> {
    match method {
        "workspace/configuration" => {
            let items = params
                .and_then(|params| params.get("items"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ok(Value::Array(
                items
                    .iter()
                    .map(|item| {
                        let section = item.get("section").and_then(Value::as_str).unwrap_or("");
                        lookup_section(&shared.settings, section)
                    })
                    .collect(),
            ))
        }
        "workspace/workspaceFolders" => Ok(json!([{"uri": shared.root_uri, "name": "root"}])),
        "window/workDoneProgress/create"
        | "client/registerCapability"
        | "client/unregisterCapability"
        | "window/showMessageRequest"
        | "window/showDocument"
        | "workspace/codeLens/refresh"
        | "workspace/semanticTokens/refresh"
        | "workspace/inlayHint/refresh"
        | "workspace/diagnostic/refresh" => Ok(Value::Null),
        _ => Err(-32601),
    }
}

/// `settings["a"]["b"]` for the section `a.b`; the whole settings for "".
fn lookup_section(settings: &Value, section: &str) -> Value {
    if section.is_empty() {
        return settings.clone();
    }
    if let Some(value) = settings.get(section) {
        return value.clone();
    }
    section
        .split('.')
        .try_fold(settings, |value, part| value.get(part))
        .cloned()
        .unwrap_or(Value::Null)
}

fn notification(method: &str, params: Option<&Value>, shared: &Shared) {
    let Some(params) = params else { return };
    match method {
        "textDocument/publishDiagnostics" => {
            let Some(path) = params
                .get("uri")
                .and_then(Value::as_str)
                .and_then(uri_to_path)
            else {
                return;
            };
            let diagnostics: Vec<Diagnostic> = params
                .get("diagnostics")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| Diagnostic::from_lsp(&path, item))
                        .collect()
                })
                .unwrap_or_default();
            let key = path_key(&path);
            let mut state = shared.state();
            *state.publish_counts.entry(key.clone()).or_default() += 1;
            state.diagnostics.insert(key, diagnostics);
        }
        "$/progress" => {
            let token = match params.get("token") {
                Some(Value::String(token)) => token.clone(),
                Some(token) => token.to_string(),
                None => return,
            };
            match params
                .get("value")
                .and_then(|value| value.get("kind"))
                .and_then(Value::as_str)
            {
                Some("begin") => {
                    shared.state().progress.insert(token);
                }
                Some("end") => {
                    shared.state().progress.remove(&token);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! An in-process language server for tests: every line containing
    //! `BROKEN` is reported as an error, every line containing `TODO` as a
    //! warning, and `definition` points at the first line containing
    //! `fn <symbol>`. A document containing `HANG` leaves the check running.

    use super::*;
    use tokio::io::DuplexStream;

    pub fn diagnostics_for(text: &str) -> Vec<Value> {
        text.lines()
            .enumerate()
            .filter_map(|(line, content)| {
                let (severity, column, message) = match content.find("BROKEN") {
                    Some(column) => (1, column, "unresolved name `BROKEN`"),
                    None => (2, content.find("TODO")?, "todo left in code"),
                };
                Some(json!({
                    "range": {"start": {"line": line, "character": column}, "end": {"line": line, "character": column + 6}},
                    "severity": severity,
                    "code": "E1",
                    "source": "fake",
                    "message": message,
                }))
            })
            .collect()
    }

    async fn send(writer: &mut (impl AsyncWrite + Unpin), message: Value) {
        let body = message.to_string();
        let _ = writer
            .write_all(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes())
            .await;
    }

    /// Runs the fake server on `stream` until the client disconnects.
    pub async fn serve(stream: DuplexStream) {
        let (reader, mut writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        let mut documents: HashMap<String, String> = HashMap::new();
        while let Ok(Some(message)) = read_message(&mut reader).await {
            let method = message.get("method").and_then(Value::as_str).unwrap_or("");
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let id = message.get("id").cloned();
            let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            let mut out = Vec::new();
            match method {
                "initialize" => out.push(reply(json!({"capabilities": {
                    "textDocumentSync": 1, "definitionProvider": true, "referencesProvider": true,
                    "hoverProvider": true, "documentSymbolProvider": true,
                }}))),
                "shutdown" => out.push(reply(Value::Null)),
                "textDocument/didOpen" | "textDocument/didChange" => {
                    let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let text = params["textDocument"]["text"]
                        .as_str()
                        .or_else(|| params["contentChanges"][0]["text"].as_str())
                        .unwrap_or("")
                        .to_string();
                    out.push(json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "check", "value": {"kind": "begin", "title": "check"}}}));
                    out.push(json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": diagnostics_for(&text)}}));
                    if !text.contains("HANG") {
                        out.push(json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "check", "value": {"kind": "end"}}}));
                    }
                    documents.insert(uri, text);
                }
                "textDocument/definition" | "textDocument/references" => {
                    let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
                    let text = documents.get(uri).cloned().unwrap_or_default();
                    let line = params["position"]["line"].as_u64().unwrap_or(0) as usize;
                    let character = params["position"]["character"].as_u64().unwrap_or(0) as usize;
                    let word: String = text
                        .lines()
                        .nth(line)
                        .unwrap_or("")
                        .chars()
                        .skip(character)
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    let locations: Vec<Value> = text
                        .lines()
                        .enumerate()
                        .filter(|(_, content)| {
                            if method == "textDocument/definition" {
                                content.contains(&format!("fn {word}"))
                            } else {
                                content.contains(&word)
                            }
                        })
                        .map(|(number, content)| {
                            let column = content.find(&word).unwrap_or(0);
                            json!({"uri": uri, "range": {"start": {"line": number, "character": column}, "end": {"line": number, "character": column + word.len()}}})
                        })
                        .collect();
                    out.push(reply(Value::Array(locations)));
                }
                "textDocument/hover" => out.push(reply(json!({"contents": {"kind": "markdown", "value": "```rust\nfn fake()\n```"}}))),
                "textDocument/documentSymbol" => out.push(reply(json!([
                    {"name": "outer", "kind": 12, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 3, "character": 1}},
                     "selectionRange": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 8}},
                     "children": [{"name": "inner", "kind": 13, "range": {"start": {"line": 1, "character": 4}, "end": {"line": 1, "character": 9}},
                                   "selectionRange": {"start": {"line": 1, "character": 4}, "end": {"line": 1, "character": 9}}}]}
                ]))),
                _ if id.is_some() => out.push(reply(Value::Null)),
                _ => {}
            }
            for message in out {
                send(&mut writer, message).await;
            }
        }
    }

    /// A client connected to a fake server, initialized.
    pub async fn client(root: &Path) -> LspClient {
        let (client_side, server_side) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve(server_side));
        let (reader, writer) = tokio::io::split(client_side);
        let client = LspClient::connect("fake", root, reader, writer, None);
        client
            .initialize(None, Duration::from_secs(5))
            .await
            .unwrap();
        client
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn framing_round_trips_and_tolerates_extra_headers() {
        let input = b"Content-Type: application/vscode-jsonrpc\r\nContent-Length: 10\r\n\r\n{\"a\":\"\xc3\xa4\"}x";
        let mut reader = BufReader::new(&input[..]);
        let message = read_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(message, json!({"a": "ä"}));
    }

    #[test]
    fn configuration_sections_are_looked_up_by_dotted_path() {
        let settings = json!({"rust-analyzer": {"check": {"command": "clippy"}}, "a.b": 1});
        assert_eq!(
            lookup_section(&settings, "rust-analyzer.check"),
            json!({"command": "clippy"})
        );
        assert_eq!(lookup_section(&settings, "a.b"), json!(1));
        assert_eq!(lookup_section(&settings, "missing"), Value::Null);
        assert_eq!(lookup_section(&settings, ""), settings);
    }

    #[tokio::test]
    async fn collects_diagnostics_after_changes() {
        let temp = tempfile::tempdir().unwrap();
        let client = fake::client(temp.path()).await;
        assert!(client.supports("definitionProvider"));
        assert!(!client.supports("renameProvider"));
        let path = temp.path().join("a.rs");
        let before = client.publish_count(&path);
        assert!(
            client
                .sync_document(&path, "rust", "fn a() {}\n", false)
                .await
                .unwrap()
        );
        assert!(
            !client
                .sync_document(&path, "rust", "fn a() {}\n", false)
                .await
                .unwrap()
        );
        client
            .wait_for_diagnostics(&[(path.clone(), before)], Duration::from_secs(5))
            .await;
        assert!(client.diagnostics(&path).is_empty());

        let before = client.publish_count(&path);
        client
            .sync_document(&path, "rust", "fn a() {}\nlet x = BROKEN;\n// TODO\n", true)
            .await
            .unwrap();
        client
            .wait_for_diagnostics(&[(path.clone(), before)], Duration::from_secs(5))
            .await;
        let diagnostics = client.diagnostics(&path);
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].line, 1);
        assert_eq!(diagnostics[0].character, 8);
        assert_eq!(diagnostics[0].severity_name(), "error");
        assert_eq!(diagnostics[0].code.as_deref(), Some("E1"));
        assert_eq!(diagnostics[1].severity, 2);
        client.shutdown().await;
    }
}
