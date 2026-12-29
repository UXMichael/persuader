//! Language servers (LSP) as a source of compiler feedback and code navigation.
//!
//! Local models in particular often produce edits that do not compile. After
//! every edit the coder asks the language server of each changed file for its
//! diagnostics and sends the errors that the edit introduced back to the model,
//! which then fixes them in a reflection (like aider's lint step, but with the
//! real compiler/type checker). The same servers back the `lsp_*` built-in
//! tools (definition, references, hover, symbols), which are more precise than
//! the tree-sitter repository map.
//!
//! Servers are started lazily, one per language and project root, the first
//! time a file of that language is edited or queried, and only when their
//! executable is installed ([`config::builtin_servers`] lists the defaults,
//! `[lsp_servers]` in the config changes or extends them). "New" errors are
//! found by comparing the diagnostics after the edit with a snapshot taken
//! just before it, so problems that already existed do not trigger reflections.

pub mod client;
pub mod config;
pub mod uri;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use client::Diagnostic;
use client::{CONTENT_MODIFIED, LspClient, ResponseError};
use config::ServerSpec;
use uri::{path_key, path_to_uri, uri_to_path};

use crate::folders::innermost;
use crate::utils::model_path;

/// Diagnostics wait when `--lsp-timeout` is not given.
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
/// Most diagnostics sent to the model after an edit.
pub const MAX_REPORTED: usize = 20;
/// Most locations returned by a navigation tool.
const MAX_LOCATIONS: usize = 100;
/// Lines above and below the given line searched for a symbol.
const SYMBOL_SEARCH_LINES: usize = 5;

/// Identifies a running server: index into the available servers and project root.
type ClientKey = (usize, String);
/// Identifies a diagnostic by its file, severity, code, message and the text
/// of its source line, but not the line number, so that problems that only
/// moved still match.
type DiagnosticKey = (String, u8, Option<String>, String, String);

/// A server with at least one installed command.
struct Available {
    spec: ServerSpec,
    /// Installed commands in the order they are tried.
    candidates: Vec<(PathBuf, Vec<String>)>,
}

/// Diagnostics of the servers just before an edit.
#[derive(Default)]
pub struct Baseline {
    counts: HashMap<ClientKey, HashMap<DiagnosticKey, usize>>,
    /// Servers that did not finish their analysis in time; not checked.
    unsettled: HashSet<ClientKey>,
}

/// Starts language servers on demand and talks to them.
pub struct LspManager {
    root: PathBuf,
    /// Other folders the user works in ([`crate::folders`]).
    folders: Vec<PathBuf>,
    available: Vec<Available>,
    missing: Vec<ServerSpec>,
    clients: Mutex<HashMap<ClientKey, Arc<LspClient>>>,
    failed: Mutex<HashSet<ClientKey>>,
    start_lock: tokio::sync::Mutex<()>,
    /// Longest wait for a server to start, answer or finish its analysis.
    pub timeout: Duration,
    notices: Mutex<Vec<String>>,
    reported_missing: Mutex<HashSet<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl LspManager {
    /// Looks up the executables of `specs`; files below `root` belong to the project.
    pub fn new(root: &Path, specs: Vec<ServerSpec>, timeout: Duration) -> Self {
        let mut available = Vec::new();
        let mut missing = Vec::new();
        for spec in specs {
            let candidates = spec.resolve(root);
            if candidates.is_empty() {
                missing.push(spec);
            } else {
                available.push(Available { spec, candidates });
            }
        }
        Self {
            root: root.to_path_buf(),
            folders: Vec::new(),
            available,
            missing,
            clients: Mutex::new(HashMap::new()),
            failed: Mutex::new(HashSet::new()),
            start_lock: tokio::sync::Mutex::new(()),
            timeout,
            notices: Mutex::new(Vec::new()),
            reported_missing: Mutex::new(HashSet::new()),
        }
    }

    /// Also checks the files in `folders`. Programs in them are not used.
    pub fn with_folders(mut self, folders: &[PathBuf]) -> Self {
        self.folders = folders.to_vec();
        self
    }

    /// The workspace root or other folder that `path` is in.
    fn folder_of(&self, path: &Path) -> Option<&Path> {
        let folders = std::iter::once(&self.root).chain(&self.folders);
        innermost(folders.map(PathBuf::as_path), path)
    }

    /// Whether any language server is installed.
    pub fn has_servers(&self) -> bool {
        !self.available.is_empty()
    }

    /// Names of the installed servers, e.g. `rust, typescript`.
    pub fn server_names(&self) -> String {
        self.available
            .iter()
            .map(|server| server.spec.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Messages for the user collected since the last call.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.notices))
    }

    fn notice(&self, message: String) {
        lock(&self.notices).push(message);
    }

    /// Status for `/lsp`.
    pub fn describe(&self) -> String {
        let mut lines = Vec::new();
        let clients = lock(&self.clients);
        for (index, server) in self.available.iter().enumerate() {
            let running: Vec<String> = clients
                .iter()
                .filter(|((client_index, _), client)| *client_index == index && !client.is_closed())
                .map(|(_, client)| {
                    format!("{} in {}", client.program.display(), client.root.display())
                })
                .collect();
            let state = if running.is_empty() {
                format!(
                    "installed ({}), not started",
                    server.candidates[0].0.display()
                )
            } else {
                format!("running {}", running.join(", "))
            };
            lines.push(format!("{}: {state}", server.spec.name));
        }
        if !self.missing.is_empty() {
            lines.push(format!(
                "Not installed: {}",
                self.missing
                    .iter()
                    .map(|spec| spec.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        lines.join("\n")
    }

    /// The installed server for `path`. Reports once per language when only
    /// a server that is not installed would handle it.
    fn server_for(&self, path: &Path) -> Option<usize> {
        if let Some(index) = self
            .available
            .iter()
            .position(|server| server.spec.matches(path))
        {
            return Some(index);
        }
        if let Some(spec) = self.missing.iter().find(|spec| spec.matches(path))
            && lock(&self.reported_missing).insert(spec.name.clone())
        {
            self.notice(format!(
                "No {} language server found (looked for {}); edits to {} files are not checked.",
                spec.name,
                spec.command_names(),
                path.extension()
                    .map(|ext| format!(".{}", ext.to_string_lossy()))
                    .unwrap_or_else(|| spec.name.clone())
            ));
        }
        None
    }

    /// The project root for `file`: the outermost directory with a root
    /// marker between the file and the workspace root, else the workspace
    /// root (the same for another open folder; or, outside of them, the nearest marker or the file's directory).
    fn project_root(&self, index: usize, file: &Path) -> PathBuf {
        let markers = &self.available[index].spec.root_markers;
        let parent = file.parent().unwrap_or(&self.root);
        let folder = self.folder_of(file);
        let mut best = None;
        for dir in parent.ancestors() {
            if markers.iter().any(|marker| dir.join(marker).exists()) {
                best = Some(dir.to_path_buf());
                if folder.is_none() {
                    break;
                }
            }
            if Some(dir) == folder {
                break;
            }
        }
        best.unwrap_or_else(|| folder.unwrap_or(parent).to_path_buf())
    }

    /// The running server for `index` in `root`, started when needed.
    async fn client(&self, index: usize, root: &Path) -> Option<Arc<LspClient>> {
        let key = (index, path_key(root));
        let running = |clients: &mut HashMap<ClientKey, Arc<LspClient>>| match clients.get(&key) {
            Some(client) if !client.is_closed() => Some(Arc::clone(client)),
            Some(_) => {
                clients.remove(&key);
                None
            }
            None => None,
        };
        if let Some(client) = running(&mut lock(&self.clients)) {
            return Some(client);
        }
        let _guard = self.start_lock.lock().await;
        if let Some(client) = running(&mut lock(&self.clients)) {
            return Some(client);
        }
        if lock(&self.failed).contains(&key) {
            return None;
        }
        let server = &self.available[index];
        let mut errors = Vec::new();
        for (program, args) in &server.candidates {
            match LspClient::start(
                &server.spec.name,
                program,
                args,
                &server.spec.env,
                root,
                server.spec.initialization_options.clone(),
                server.spec.settings.clone(),
                self.timeout,
            )
            .await
            {
                Ok(client) => {
                    let client = Arc::new(client);
                    lock(&self.clients).insert(key, Arc::clone(&client));
                    return Some(client);
                }
                Err(error) => errors.push(format!("{}: {error:#}", program.display())),
            }
        }
        lock(&self.failed).insert(key);
        self.notice(format!(
            "Could not start the {} language server; edits to these files are not checked. {}",
            server.spec.name,
            errors.join("; ")
        ));
        None
    }

    /// Groups `paths` by the server responsible for them.
    async fn clients_for(
        &self,
        paths: &[PathBuf],
    ) -> Vec<(ClientKey, Arc<LspClient>, usize, Vec<PathBuf>)> {
        let mut groups: Vec<(ClientKey, Arc<LspClient>, usize, Vec<PathBuf>)> = Vec::new();
        for path in paths {
            let Some(index) = self.server_for(path) else {
                continue;
            };
            let root = self.project_root(index, path);
            let key = (index, path_key(&root));
            if let Some(group) = groups.iter_mut().find(|group| group.0 == key) {
                group.3.push(path.clone());
                continue;
            }
            if let Some(client) = self.client(index, &root).await {
                groups.push((key, client, index, vec![path.clone()]));
            }
        }
        groups
    }

    /// Sends the current content of `files` to the server. Returns the files
    /// whose content changed, with their publish count before the change.
    async fn sync(
        &self,
        client: &LspClient,
        index: usize,
        files: &[PathBuf],
        save: bool,
    ) -> Vec<(PathBuf, u64)> {
        let mut marks = Vec::new();
        for file in files {
            let Ok(text) = std::fs::read_to_string(file) else {
                continue;
            };
            let count = client.publish_count(file);
            let language = self.available[index].spec.language_id_for(file);
            match client.sync_document(file, &language, &text, save).await {
                Ok(true) => marks.push((file.clone(), count)),
                Ok(false) => {}
                Err(error) => self.notice(format!(
                    "The {} language server did not accept {}: {error:#}",
                    client.name,
                    file.display()
                )),
            }
        }
        marks
    }

    /// Waits until the server has analysed the changes in `marks` and, for
    /// pull-model servers, requests the diagnostics of the open documents.
    /// With `always`, waits for an idle server even when nothing changed.
    /// Returns false when the server did not finish within the timeout.
    async fn settle(&self, client: &LspClient, marks: &[(PathBuf, u64)], always: bool) -> bool {
        if client.uses_pull_diagnostics() {
            let settled = client.wait_for_diagnostics(&[], self.timeout).await;
            client.pull_diagnostics(self.timeout).await;
            settled
        } else if always || !marks.is_empty() {
            client.wait_for_diagnostics(marks, self.timeout).await
        } else {
            true
        }
    }

    fn unsettled_notice(&self, client: &LspClient) {
        self.notice(format!(
            "The {} language server did not finish checking within {} s; this edit was not checked (see `lsp-timeout`).",
            client.name,
            self.timeout.as_secs()
        ));
    }

    /// Snapshot of the diagnostics before `paths` are edited. Starts the
    /// servers of these files and waits until they have analysed them.
    pub async fn baseline(&self, paths: &[PathBuf]) -> Baseline {
        let mut baseline = Baseline::default();
        for (key, client, index, files) in self.clients_for(paths).await {
            let marks = self.sync(&client, index, &files, false).await;
            // Also wait for an idle server: a snapshot during a running check
            // would be incomplete.
            if !self.settle(&client, &marks, true).await {
                baseline.unsettled.insert(key);
                continue;
            }
            let mut counts = HashMap::new();
            let mut files = HashMap::new();
            for diagnostic in client.all_diagnostics() {
                *counts
                    .entry(diagnostic_key(&diagnostic, &mut files))
                    .or_default() += 1;
            }
            baseline.counts.insert(key, counts);
        }
        baseline
    }

    /// Errors that appeared after `paths` were edited, compared with
    /// `baseline`: errors in the edited files first, then errors the edit
    /// caused in other files of the project.
    pub async fn new_errors(&self, paths: &[PathBuf], baseline: &Baseline) -> Vec<Diagnostic> {
        let mut errors = Vec::new();
        for (key, client, index, files) in self.clients_for(paths).await {
            let marks = self.sync(&client, index, &files, true).await;
            let settled = self.settle(&client, &marks, false).await;
            if baseline.unsettled.contains(&key) || !settled {
                self.unsettled_notice(&client);
                continue;
            }
            let known = baseline.counts.get(&key);
            let mut remaining = known.cloned().unwrap_or_default();
            let edited: HashSet<String> = files.iter().map(|file| path_key(file)).collect();
            let mut texts = HashMap::new();
            for diagnostic in client.all_diagnostics() {
                if diagnostic.severity != 1 || self.folder_of(&diagnostic.path).is_none() {
                    continue;
                }
                // Without a snapshot, only the edited files are trusted.
                if known.is_none() && !edited.contains(&path_key(&diagnostic.path)) {
                    continue;
                }
                match remaining.get_mut(&diagnostic_key(&diagnostic, &mut texts)) {
                    Some(count) if *count > 0 => *count -= 1,
                    _ => errors.push(diagnostic),
                }
            }
        }
        let edited: HashSet<String> = paths.iter().map(|path| path_key(path)).collect();
        errors.sort_by(|a, b| {
            (
                !edited.contains(&path_key(&a.path)),
                &a.path,
                a.line,
                a.character,
            )
                .cmp(&(
                    !edited.contains(&path_key(&b.path)),
                    &b.path,
                    b.line,
                    b.character,
                ))
        });
        errors
    }

    /// The server for `path`, or an error that tells the model why there is none.
    async fn document_client(&self, path: &Path) -> Result<(Arc<LspClient>, usize)> {
        if !path.is_file() {
            return Err(anyhow!("file not found: {}", self.display(path)));
        }
        let Some(index) = self.server_for(path) else {
            return Err(anyhow!(
                "no language server available for {} (installed: {})",
                self.display(path),
                if self.available.is_empty() {
                    "none".to_string()
                } else {
                    self.server_names()
                }
            ));
        };
        let root = self.project_root(index, path);
        let client = self.client(index, &root).await.ok_or_else(|| {
            anyhow!(
                "the {} language server could not be started",
                self.available[index].spec.name
            )
        })?;
        Ok((client, index))
    }

    /// Opens or updates `path` and waits until the server is idle.
    async fn prepare(&self, path: &Path) -> Result<Arc<LspClient>> {
        let (client, index) = self.document_client(path).await?;
        let marks = self
            .sync(&client, index, &[path.to_path_buf()], false)
            .await;
        self.settle(&client, &marks, true).await;
        Ok(client)
    }

    /// All current diagnostics of `path` (every severity).
    pub async fn file_diagnostics(&self, path: &Path) -> Result<Vec<Diagnostic>> {
        let client = self.prepare(path).await?;
        Ok(client.diagnostics(path))
    }

    /// Sends a request, retrying while the server reports that the content
    /// was modified (it is still analysing).
    async fn request(&self, client: &LspClient, method: &str, params: Value) -> Result<Value> {
        let mut attempts = 0;
        loop {
            match client.request(method, params.clone(), self.timeout).await {
                Err(error)
                    if attempts < 3
                        && error
                            .downcast_ref::<ResponseError>()
                            .is_some_and(|error| error.code == CONTENT_MODIFIED) =>
                {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                result => return result,
            }
        }
    }

    /// Runs a position request (`textDocument/definition`, ...) at `symbol`
    /// on `line` (1-based) of `path`. Returns the result and a note when the
    /// symbol was found on another line.
    pub async fn position_request(
        &self,
        method: &str,
        path: &Path,
        line: usize,
        symbol: Option<&str>,
        column: Option<usize>,
        extra: Value,
    ) -> Result<(Value, Option<String>)> {
        let client = self.prepare(path).await?;
        let text = std::fs::read_to_string(path)?;
        let (line0, character, found_line) = find_position(&text, line, symbol, column)?;
        let note = (found_line != line).then(|| {
            format!(
                "(`{}` is not on line {line}; used line {found_line}.)",
                symbol.unwrap_or_default()
            )
        });
        let mut params = json!({
            "textDocument": {"uri": path_to_uri(path)},
            "position": {"line": line0, "character": character},
        });
        if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            params.extend(extra.clone());
        }
        let result = self.request(&client, method, params).await?;
        Ok((result, note))
    }

    pub async fn document_symbols(&self, path: &Path) -> Result<Value> {
        let client = self.prepare(path).await?;
        self.request(
            &client,
            "textDocument/documentSymbol",
            json!({"textDocument": {"uri": path_to_uri(path)}}),
        )
        .await
    }

    /// `workspace/symbol` on the server for `path`, or on all running servers.
    pub async fn workspace_symbols(&self, query: &str, path: Option<&Path>) -> Result<Vec<Value>> {
        let clients: Vec<Arc<LspClient>> = match path {
            Some(path) => vec![self.prepare(path).await?],
            None => lock(&self.clients)
                .values()
                .filter(|client| !client.is_closed())
                .cloned()
                .collect(),
        };
        if clients.is_empty() {
            return Err(anyhow!(
                "no language server is running yet; pass `path` (any file of the language to search)"
            ));
        }
        let mut symbols = Vec::new();
        for client in clients {
            if !client.supports("workspaceSymbolProvider") {
                continue;
            }
            if let Value::Array(items) = self
                .request(&client, "workspace/symbol", json!({"query": query}))
                .await?
            {
                symbols.extend(items);
            }
        }
        Ok(symbols)
    }

    /// `path` relative to the workspace root, with forward slashes.
    pub fn display(&self, path: &Path) -> String {
        model_path(path.strip_prefix(&self.root).unwrap_or(path))
    }

    /// One line per location: `path:line:column: source line`.
    pub fn format_locations(&self, result: &Value) -> String {
        let mut locations = Vec::new();
        collect_locations(result, &mut locations);
        if locations.is_empty() {
            return "No results.".to_string();
        }
        let total = locations.len();
        let mut files = HashMap::new();
        let mut lines: Vec<String> = locations
            .iter()
            .take(MAX_LOCATIONS)
            .map(|(path, line, character)| {
                self.format_position(&mut files, path, *line, *character, "")
            })
            .collect();
        if total > MAX_LOCATIONS {
            lines.push(format!("... and {} more", total - MAX_LOCATIONS));
        }
        lines.join("\n")
    }

    fn format_position(
        &self,
        files: &mut HashMap<PathBuf, Option<String>>,
        path: &Path,
        line: u32,
        character: u32,
        label: &str,
    ) -> String {
        let text = files
            .entry(path.to_path_buf())
            .or_insert_with(|| std::fs::read_to_string(path).ok());
        let source = text
            .as_deref()
            .and_then(|text| text.lines().nth(line as usize))
            .unwrap_or("");
        let column = source
            .chars()
            .scan(0u32, |units, c| {
                let start = *units;
                *units += c.len_utf16() as u32;
                Some(start)
            })
            .take_while(|start| *start < character)
            .count()
            + 1;
        format!(
            "{}:{}:{column}: {label}{}",
            self.display(path),
            line + 1,
            source.trim()
        )
    }

    /// Diagnostics as text for the model, with the source line of each.
    pub fn format_diagnostics(&self, diagnostics: &[Diagnostic], limit: usize) -> String {
        let mut files = HashMap::new();
        let mut text = String::new();
        for diagnostic in diagnostics.iter().take(limit) {
            let code = diagnostic
                .code
                .as_ref()
                .map(|code| format!("[{code}]"))
                .unwrap_or_default();
            let source = diagnostic
                .source
                .as_ref()
                .map(|source| format!(" ({source})"))
                .unwrap_or_default();
            let location = self.format_position(
                &mut files,
                &diagnostic.path,
                diagnostic.line,
                diagnostic.character,
                "",
            );
            let (position, line) = location.split_once(": ").unwrap_or((&location, ""));
            let message = diagnostic.message.trim().replace('\n', "\n    ");
            text.push_str(&format!(
                "{position}: {}{code}: {message}{source}\n",
                diagnostic.severity_name()
            ));
            if !line.is_empty() {
                text.push_str(&format!("    | {line}\n"));
            }
        }
        if diagnostics.len() > limit {
            text.push_str(&format!("... and {} more\n", diagnostics.len() - limit));
        }
        text
    }

    /// Stops all servers.
    pub async fn shutdown(&self) {
        let clients: Vec<Arc<LspClient>> = lock(&self.clients).drain().map(|(_, c)| c).collect();
        for client in clients {
            client.shutdown().await;
        }
    }

    #[cfg(test)]
    pub(crate) fn insert_client(&self, index: usize, root: &Path, client: LspClient) {
        lock(&self.clients).insert((index, path_key(root)), Arc::new(client));
    }

    #[cfg(test)]
    pub(crate) fn with_available(root: &Path, spec: ServerSpec) -> Self {
        let mut manager = Self::new(root, Vec::new(), Duration::from_secs(5));
        manager.available.push(Available {
            spec,
            candidates: vec![(PathBuf::from("fake-ls"), Vec::new())],
        });
        manager
    }
}

/// The key of `diagnostic`; `files` caches file contents.
fn diagnostic_key(
    diagnostic: &Diagnostic,
    files: &mut HashMap<PathBuf, Option<String>>,
) -> DiagnosticKey {
    let line = files
        .entry(diagnostic.path.clone())
        .or_insert_with(|| std::fs::read_to_string(&diagnostic.path).ok())
        .as_deref()
        .and_then(|text| text.lines().nth(diagnostic.line as usize))
        .unwrap_or("")
        .trim()
        .to_string();
    (
        path_key(&diagnostic.path),
        diagnostic.severity,
        diagnostic.code.clone(),
        diagnostic.message.clone(),
        line,
    )
}

/// The 0-based line and UTF-16 column of `symbol` near `line` (1-based), or
/// of `column` (1-based characters). Returns the 1-based line used.
pub fn find_position(
    text: &str,
    line: usize,
    symbol: Option<&str>,
    column: Option<usize>,
) -> Result<(u32, u32, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    if line == 0 || line > lines.len().max(1) {
        return Err(anyhow!(
            "line {line} is out of range (the file has {} lines)",
            lines.len()
        ));
    }
    let utf16 = |content: &str, chars: usize| -> u32 {
        content
            .chars()
            .take(chars)
            .map(|c| c.len_utf16() as u32)
            .sum()
    };
    let symbol = symbol.map(str::trim).filter(|symbol| !symbol.is_empty());
    let Some(symbol) = symbol else {
        let content = lines.get(line - 1).copied().unwrap_or("");
        let column = column.unwrap_or(1).max(1);
        return Ok(((line - 1) as u32, utf16(content, column - 1), line));
    };
    let mut candidates = vec![line];
    for distance in 1..=SYMBOL_SEARCH_LINES {
        if line > distance {
            candidates.push(line - distance);
        }
        if line + distance <= lines.len() {
            candidates.push(line + distance);
        }
    }
    for candidate in candidates {
        let content = lines[candidate - 1];
        let mut found = word_positions(content, symbol);
        if let Some(column) = column
            && candidate == line
        {
            // Prefer the occurrence at or after the given column.
            found.sort_by_key(|start| (*start + 1 < column, *start));
        }
        if let Some(start) = found.first() {
            return Ok(((candidate - 1) as u32, utf16(content, *start), candidate));
        }
    }
    Err(anyhow!(
        "`{symbol}` not found on line {line} (or within {SYMBOL_SEARCH_LINES} lines of it); line {line} is: {}",
        lines[line - 1].trim()
    ))
}

/// Character offsets where `word` occurs as a whole identifier in `line`.
fn word_positions(line: &str, word: &str) -> Vec<usize> {
    let chars: Vec<char> = line.chars().collect();
    let word: Vec<char> = word.chars().collect();
    let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut positions = Vec::new();
    if word.is_empty() || word.len() > chars.len() {
        return positions;
    }
    for start in 0..=chars.len() - word.len() {
        if chars[start..start + word.len()] != word[..] {
            continue;
        }
        let before = start == 0 || !is_ident(chars[start - 1]) || !is_ident(word[0]);
        let end = start + word.len();
        let after = end == chars.len() || !is_ident(chars[end]) || !is_ident(word[word.len() - 1]);
        if before && after {
            positions.push(start);
        }
    }
    positions
}

/// Collects `(path, line, character)` from a Location, Location[] or LocationLink[].
fn collect_locations(value: &Value, out: &mut Vec<(PathBuf, u32, u32)>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_locations(item, out);
            }
        }
        Value::Object(object) => {
            let (uri, range) = match object.get("targetUri") {
                Some(uri) => (
                    uri,
                    object
                        .get("targetSelectionRange")
                        .or_else(|| object.get("targetRange")),
                ),
                None => match object.get("uri") {
                    Some(uri) => (uri, object.get("range")),
                    None => return,
                },
            };
            let Some(path) = uri.as_str().and_then(uri_to_path) else {
                return;
            };
            let start = range.and_then(|range| range.get("start"));
            let number = |key: &str| {
                start
                    .and_then(|start| start.get(key))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32
            };
            out.push((path, number("line"), number("character")));
        }
        _ => {}
    }
}

/// The text of a hover result.
pub fn hover_text(result: &Value) -> String {
    fn part(value: &Value) -> String {
        match value {
            Value::String(text) => text.clone(),
            Value::Object(object) => {
                let text = object.get("value").and_then(Value::as_str).unwrap_or("");
                match object.get("language").and_then(Value::as_str) {
                    Some(language) => format!("```{language}\n{text}\n```"),
                    None => text.to_string(),
                }
            }
            Value::Array(items) => items.iter().map(part).collect::<Vec<_>>().join("\n\n"),
            _ => String::new(),
        }
    }
    let text = part(result.get("contents").unwrap_or(&Value::Null));
    if text.trim().is_empty() {
        "No hover information.".to_string()
    } else {
        text.trim().to_string()
    }
}

/// Name of an LSP `SymbolKind`.
pub fn symbol_kind(kind: u64) -> &'static str {
    const KINDS: [&str; 26] = [
        "file",
        "module",
        "namespace",
        "package",
        "class",
        "method",
        "property",
        "field",
        "constructor",
        "enum",
        "interface",
        "function",
        "variable",
        "constant",
        "string",
        "number",
        "boolean",
        "array",
        "object",
        "key",
        "null",
        "enum member",
        "struct",
        "event",
        "operator",
        "type parameter",
    ];
    kind.checked_sub(1)
        .and_then(|index| KINDS.get(index as usize))
        .copied()
        .unwrap_or("symbol")
}

/// An outline of a `textDocument/documentSymbol` result.
pub fn format_document_symbols(result: &Value) -> String {
    fn walk(items: &[Value], depth: usize, out: &mut Vec<String>) {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("?");
            let kind = symbol_kind(item.get("kind").and_then(Value::as_u64).unwrap_or(0));
            let range = item.get("range").or_else(|| {
                item.get("location")
                    .and_then(|location| location.get("range"))
            });
            let line = |key: &str| {
                range
                    .and_then(|range| range.get(key))
                    .and_then(|position| position.get("line"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    + 1
            };
            let container = item
                .get("containerName")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(|name| format!(" in {name}"))
                .unwrap_or_default();
            out.push(format!(
                "{}{kind} {name}{container} (lines {}-{})",
                "  ".repeat(depth),
                line("start"),
                line("end")
            ));
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                walk(children, depth + 1, out);
            }
        }
    }
    let mut lines = Vec::new();
    if let Some(items) = result.as_array() {
        walk(items, 0, &mut lines);
    }
    if lines.is_empty() {
        "No symbols.".to_string()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_manager(root: &Path) -> LspManager {
        LspManager::with_available(
            root,
            config::builtin_servers()
                .into_iter()
                .find(|spec| spec.name == "rust")
                .unwrap(),
        )
    }

    #[test]
    fn positions_are_found_by_symbol_near_the_line() {
        let text = "fn main() {\n    let größe = run(1);\n    run(2);\n}\n";
        assert_eq!(
            find_position(text, 2, Some("run"), None).unwrap(),
            (1, 16, 2)
        );
        // Columns are UTF-16 code units.
        assert_eq!(
            find_position("x(\"😀\", run);\n", 1, Some("run"), None).unwrap(),
            (0, 8, 1)
        );
        // Off by one line: the nearest line with the symbol is used.
        assert_eq!(
            find_position(text, 1, Some("größe"), None).unwrap(),
            (1, 8, 2)
        );
        // Whole words only.
        assert!(find_position("let running = 1;\n", 1, Some("run"), None).is_err());
        assert_eq!(find_position(text, 3, None, Some(5)).unwrap(), (2, 4, 3));
        assert!(find_position(text, 99, Some("run"), None).is_err());
        assert_eq!(
            find_position("a(a);\n", 1, Some("a"), Some(3)).unwrap(),
            (0, 2, 1)
        );
    }

    #[test]
    fn locations_hover_and_symbols_are_formatted() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("src").join("lib.rs");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "fn a() {}\n  fn b() { a() }\n").unwrap();
        let manager = fake_manager(temp.path());
        let uri = path_to_uri(&file);
        let result = json!([
            {"uri": uri, "range": {"start": {"line": 1, "character": 11}}},
            {"targetUri": uri, "targetSelectionRange": {"start": {"line": 0, "character": 3}}},
        ]);
        assert_eq!(
            manager.format_locations(&result),
            "src/lib.rs:2:12: fn b() { a() }\nsrc/lib.rs:1:4: fn a() {}"
        );
        assert_eq!(manager.format_locations(&Value::Null), "No results.");
        assert_eq!(
            hover_text(&json!({"contents": [{"language": "rust", "value": "fn a()"}, "Docs"]})),
            "```rust\nfn a()\n```\n\nDocs"
        );
        let symbols = json!([{"name": "S", "kind": 23, "range": {"start": {"line": 0}, "end": {"line": 4}},
            "children": [{"name": "f", "kind": 8, "range": {"start": {"line": 1}, "end": {"line": 1}}}]}]);
        assert_eq!(
            format_document_symbols(&symbols),
            "struct S (lines 1-5)\n  field f (lines 2-2)"
        );
    }

    #[test]
    fn project_root_is_the_outermost_marker_inside_the_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("crates/a/src")).unwrap();
        std::fs::write(root.join("crates/a/Cargo.toml"), "").unwrap();
        let manager = fake_manager(root);
        let file = root.join("crates/a/src/lib.rs");
        assert_eq!(manager.project_root(0, &file), root.join("crates/a"));
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        assert_eq!(manager.project_root(0, &file), root);
        std::fs::remove_file(root.join("Cargo.toml")).unwrap();
        std::fs::remove_file(root.join("crates/a/Cargo.toml")).unwrap();
        assert_eq!(manager.project_root(0, &file), root);
        // Outside of it the nearest one counts, unless the user has opened that folder.
        let library = tempfile::tempdir().unwrap();
        let library = library.path();
        std::fs::create_dir_all(library.join("b/src")).unwrap();
        std::fs::write(library.join("b/Cargo.toml"), "").unwrap();
        std::fs::write(library.join("Cargo.toml"), "").unwrap();
        let file = library.join("b/src/lib.rs");
        assert_eq!(manager.project_root(0, &file), library.join("b"));
        let manager = manager.with_folders(&[library.to_path_buf()]);
        assert_eq!(manager.project_root(0, &file), library);
    }

    #[tokio::test]
    async fn reports_only_errors_introduced_by_an_edit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let manager = fake_manager(root);
        manager.insert_client(0, root, client::fake::client(root).await);
        let old = root.join("old.rs");
        let edited = root.join("edited.rs");
        std::fs::write(&old, "BROKEN before\n").unwrap();
        std::fs::write(&edited, "BROKEN already\nfn ok() {}\n").unwrap();
        // The other file is known to the server (as after an earlier edit).
        manager.baseline(std::slice::from_ref(&old)).await;

        let baseline = manager.baseline(std::slice::from_ref(&edited)).await;
        std::fs::write(&edited, "fn ok() {}\nBROKEN already\nBROKEN new // TODO\n").unwrap();
        let errors = manager
            .new_errors(std::slice::from_ref(&edited), &baseline)
            .await;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!((errors[0].line, errors[0].severity), (2, 1));
        let text = manager.format_diagnostics(&errors, MAX_REPORTED);
        assert_eq!(
            text,
            "edited.rs:3:1: error[E1]: unresolved name `BROKEN` (fake)\n    | BROKEN new // TODO\n"
        );
        let all = manager.file_diagnostics(&edited).await.unwrap();
        assert_eq!(all.len(), 2);

        let (result, note) = manager
            .position_request(
                "textDocument/definition",
                &edited,
                2,
                Some("ok"),
                None,
                json!({}),
            )
            .await
            .unwrap();
        assert_eq!(
            manager.format_locations(&result),
            "edited.rs:1:4: fn ok() {}"
        );
        assert_eq!(
            note.as_deref(),
            Some("(`ok` is not on line 2; used line 1.)")
        );
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn edits_are_not_checked_when_the_server_does_not_finish() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut manager = fake_manager(root);
        manager.timeout = Duration::from_secs(1);
        manager.insert_client(0, root, client::fake::client(root).await);
        let file = root.join("a.rs");
        std::fs::write(&file, "fn a() {}\n").unwrap();
        let baseline = manager.baseline(std::slice::from_ref(&file)).await;
        std::fs::write(&file, "BROKEN HANG\n").unwrap();
        assert!(
            manager
                .new_errors(std::slice::from_ref(&file), &baseline)
                .await
                .is_empty()
        );
        let notices = manager.take_notices();
        assert!(
            notices[0].contains("did not finish checking within 1 s"),
            "{notices:?}"
        );
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn missing_servers_are_reported_once() {
        let temp = tempfile::tempdir().unwrap();
        let mut spec = config::builtin_servers().remove(0);
        spec.commands = vec![("persuader-no-such-server".into(), vec![])];
        spec.discover = None;
        let manager = LspManager::new(temp.path(), vec![spec], Duration::from_secs(1));
        assert!(!manager.has_servers());
        let file = temp.path().join("a.rs");
        std::fs::write(&file, "fn a() {}\n").unwrap();
        let baseline = manager.baseline(std::slice::from_ref(&file)).await;
        assert!(
            manager
                .new_errors(std::slice::from_ref(&file), &baseline)
                .await
                .is_empty()
        );
        let notices = manager.take_notices();
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0].contains("persuader-no-such-server"),
            "{notices:?}"
        );
        assert!(manager.file_diagnostics(&file).await.is_err());
        assert!(manager.describe().contains("Not installed: rust"));
    }
}
