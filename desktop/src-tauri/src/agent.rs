//! Runs `persuader --acp` for the open project and speaks the client side of
//! ACP (newline-delimited JSON-RPC 2.0 on the agent's stdin/stdout).
//!
//! The agent ends when its stdin closes and then shuts down its MCP servers.
//! So stopping means closing stdin; killing is only the fallback. The same
//! happens by itself when the app exits.

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tauri::Emitter;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::timeout;

/// The ACP version the app speaks.
const PROTOCOL_VERSION: u64 = 1;
/// The oldest CLI the app works with.
const MIN_VERSION: (u64, u64, u64) = (0, 8, 1);
/// Startup may ask the LLM server and download model metadata.
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(60);
/// Time to shut down MCP servers before the agent is killed.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// Lines of the agent's stderr kept to explain a failure.
const LOG_LINES: usize = 200;
const METHOD_NOT_FOUND: i64 = -32601;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What went wrong, with the last lines the agent wrote to stderr.
#[derive(Debug, Clone, Serialize)]
pub struct AgentError {
    message: String,
    log: Vec<String>,
}

impl AgentError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            log: Vec::new(),
        }
    }
}

/// A started agent, ready for prompts.
#[derive(Debug, Clone, Serialize)]
pub struct AgentInfo {
    /// Distinguishes this process from earlier ones.
    id: u64,
    version: String,
}

/// Sent to the frontend when a ready agent ends without being asked to.
#[derive(Debug, Clone, Serialize)]
struct Exited {
    id: u64,
    #[serde(flatten)]
    error: AgentError,
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value, String>>>;

/// The JSON-RPC connection to the agent.
struct Client {
    /// `None` once closed.
    out: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    /// `None` once the agent closed its side, so no request waits forever.
    pending: Mutex<Option<Pending>>,
    next_id: AtomicU64,
}

impl Client {
    fn start(
        reader: impl AsyncRead + Unpin + Send + 'static,
        mut writer: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Arc<Self> {
        let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
        let client = Arc::new(Self {
            out: Mutex::new(Some(out)),
            pending: Mutex::new(Some(HashMap::new())),
            next_id: AtomicU64::new(0),
        });
        // Ends after `close`, which drops the writer: the agent sees the end
        // of its stdin.
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                let line = format!("{message}\n");
                if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err()
                {
                    break;
                }
            }
        });
        let receiving = Arc::clone(&client);
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                // Anything else on stdout is no protocol message; skip it.
                if let Ok(message) = serde_json::from_str(&line) {
                    receiving.route(&message);
                }
            }
            lock(&receiving.pending).take();
        });
        client
    }

    fn send(&self, message: Value) -> bool {
        lock(&self.out)
            .as_ref()
            .is_some_and(|out| out.send(message).is_ok())
    }

    fn close(&self) {
        lock(&self.out).take();
    }

    fn route(&self, message: &Value) {
        let id = message.get("id").filter(|id| !id.is_null());
        match (message.get("method").and_then(Value::as_str), id) {
            // The app offers the agent nothing yet. For a permission request
            // the error means "rejected".
            (Some(method), Some(id)) => {
                self.send(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": METHOD_NOT_FOUND, "message": format!("`{method}` is not supported")},
                }));
            }
            (None, Some(id)) => {
                let waiting = id
                    .as_u64()
                    .and_then(|id| lock(&self.pending).as_mut()?.remove(&id));
                if let Some(sender) = waiting {
                    let result = match message.get("error") {
                        Some(error) => Err(error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown error")
                            .to_string()),
                        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = sender.send(result);
                }
            }
            _ => {}
        }
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        const CLOSED: &str = "the connection to persuader was closed";
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        lock(&self.pending)
            .as_mut()
            .ok_or(CLOSED)?
            .insert(id, sender);
        if !self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})) {
            return Err(CLOSED.to_string());
        }
        receiver.await.unwrap_or_else(|_| Err(CLOSED.to_string()))
    }
}

/// A running agent process.
struct Agent {
    client: Arc<Client>,
    log: Arc<Mutex<VecDeque<String>>>,
    /// How the process ended, `None` while it runs.
    exited: watch::Receiver<Option<String>>,
    kill: Arc<Notify>,
    /// Whether an exit is news: the agent was ready and nobody stopped it.
    watched: Arc<AtomicBool>,
}

impl Agent {
    /// Starts the process. `on_crash` is called when it ends while watched.
    fn spawn(
        mut command: Command,
        on_crash: impl FnOnce(AgentError) + Send + 'static,
    ) -> std::io::Result<Self> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let missing = || std::io::Error::other("the process has no standard streams");
        let stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let stderr = child.stderr.take().ok_or_else(missing)?;

        let log = Arc::new(Mutex::new(VecDeque::new()));
        let written = Arc::clone(&log);
        let logger = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut log = lock(&written);
                if log.len() == LOG_LINES {
                    log.pop_front();
                }
                log.push_back(line);
            }
        });

        let (ended, exited) = watch::channel(None);
        let kill = Arc::new(Notify::new());
        let watched = Arc::new(AtomicBool::new(false));
        let agent = Self {
            client: Client::start(stdout, stdin),
            log: Arc::clone(&log),
            exited,
            kill: Arc::clone(&kill),
            watched: Arc::clone(&watched),
        };
        tokio::spawn(async move {
            let status = tokio::select! {
                status = child.wait() => status,
                () = kill.notified() => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            };
            // The last lines usually hold the reason. An MCP server that
            // outlives the agent may keep the pipe open, so do not wait long.
            let _ = timeout(Duration::from_millis(500), logger).await;
            let message = match status {
                Ok(status) => format!("persuader ended unexpectedly ({status})"),
                Err(error) => format!("persuader ended unexpectedly: {error}"),
            };
            ended.send_replace(Some(message.clone()));
            if watched.load(Ordering::SeqCst) {
                on_crash(AgentError {
                    message,
                    log: lock(&log).iter().cloned().collect(),
                });
            }
        });
        Ok(agent)
    }

    /// Checks that this is a suitable persuader and opens a session in
    /// `project`. Returns the agent's version.
    async fn handshake(&self, project: &Path) -> Result<String, String> {
        let initialize = self.client.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}},
                "clientInfo": {"name": "persuader-desktop", "version": env!("CARGO_PKG_VERSION")},
            }),
        );
        let result = timeout(INITIALIZE_TIMEOUT, initialize)
            .await
            .map_err(|_| "persuader did not answer in time".to_string())??;
        let version = check_agent(&result)?;
        // Not limited: connecting MCP servers may download them first.
        self.client
            .request(
                "session/new",
                json!({"cwd": project.to_string_lossy(), "mcpServers": []}),
            )
            .await?;
        Ok(version)
    }

    /// Explains a failed handshake: when the process died, that is the reason.
    async fn explain(&self, message: String) -> AgentError {
        let mut exited = self.exited.clone();
        let ended = timeout(Duration::from_secs(1), exited.wait_for(Option::is_some)).await;
        let message = match ended {
            Ok(Ok(reason)) => reason.clone().unwrap_or(message),
            _ => message,
        };
        AgentError {
            message,
            log: lock(&self.log).iter().cloned().collect(),
        }
    }

    async fn stop(&self) {
        self.watched.store(false, Ordering::SeqCst);
        self.client.close();
        let mut exited = self.exited.clone();
        if timeout(STOP_TIMEOUT, exited.wait_for(Option::is_some))
            .await
            .is_err()
        {
            self.kill.notify_one();
            let _ = exited.wait_for(Option::is_some).await;
        }
    }
}

/// The version from an `initialize` result if the app can work with it.
fn check_agent(result: &Value) -> Result<String, String> {
    let info = |key: &str| result["agentInfo"][key].as_str().unwrap_or_default();
    if info("name") != "persuader" {
        return Err("the program that answered is not persuader".to_string());
    }
    let version = info("version");
    let (major, minor, patch) = MIN_VERSION;
    if parse_version(version).is_none_or(|version| version < MIN_VERSION) {
        return Err(format!(
            "persuader {version} is too old, the app needs {major}.{minor}.{patch} or newer"
        ));
    }
    if result["protocolVersion"].as_u64() != Some(PROTOCOL_VERSION) {
        return Err(format!(
            "persuader {version} speaks another protocol version; update the app"
        ));
    }
    Ok(version.to_string())
}

/// `1.2.3` or `1.2.3-beta.1` (counted as 1.2.3).
fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split(['-', '+']).next()?.split('.');
    let mut next = || parts.next()?.parse().ok();
    Some((next()?, next()?, next()?))
}

/// The CLI next to the app (bundled, or `target/debug`), else the one on PATH.
fn program() -> PathBuf {
    let name = format!("persuader{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|app| Some(app.parent()?.join(&name)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("persuader"))
}

fn command(program: &Path, project: &Path) -> Command {
    let mut command = Command::new(program);
    // The project folder decides which project config the agent reads.
    command.arg("--acp").current_dir(project);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The agent of the open project.
#[derive(Default)]
pub struct AgentState {
    /// Changed only while held, so starting and stopping do not overlap.
    current: tokio::sync::Mutex<Option<(u64, Arc<Agent>)>>,
    next_id: AtomicU64,
}

impl AgentState {
    /// Starts an agent in place of the current one and waits until it is ready.
    async fn start(
        &self,
        command: Command,
        project: &Path,
        on_crash: impl FnOnce(u64, AgentError) + Send + 'static,
    ) -> Result<AgentInfo, AgentError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let agent = {
            let mut current = self.current.lock().await;
            if let Some((_, old)) = current.take() {
                old.stop().await;
            }
            let program = command.as_std().get_program().to_os_string();
            let agent =
                Agent::spawn(command, move |error| on_crash(id, error)).map_err(|error| {
                    let program = program.to_string_lossy();
                    AgentError::new(match error.kind() {
                        std::io::ErrorKind::NotFound => format!(
                            "`{program}` was not found; install persuader or put it on the PATH"
                        ),
                        _ => format!("could not start `{program}`: {error}"),
                    })
                })?;
            let agent = Arc::new(agent);
            *current = Some((id, Arc::clone(&agent)));
            agent
        };
        // Not locked here, so `stop` can end an agent that hangs at startup.
        match agent.handshake(project).await {
            Ok(version) => {
                agent.watched.store(true, Ordering::SeqCst);
                if agent.exited.borrow().is_some() {
                    return Err(agent.explain(String::new()).await);
                }
                Ok(AgentInfo { id, version })
            }
            Err(message) => {
                let error = agent.explain(message).await;
                agent.stop().await;
                let mut current = self.current.lock().await;
                if current.as_ref().is_some_and(|(running, _)| *running == id) {
                    current.take();
                }
                Err(error)
            }
        }
    }

    async fn stop(&self) {
        if let Some((_, agent)) = self.current.lock().await.take() {
            agent.stop().await;
        }
    }
}

#[tauri::command]
pub async fn start_agent(
    app: tauri::AppHandle,
    state: tauri::State<'_, AgentState>,
    project: PathBuf,
) -> Result<AgentInfo, AgentError> {
    crate::config::ensure_project(&project)
        .map_err(|error| AgentError::new(format!("{error:#}")))?;
    let command = command(&program(), &project);
    state
        .start(command, &project, move |id, error| {
            let _ = app.emit("agent-exited", Exited { id, error });
        })
        .await
}

#[tauri::command]
pub async fn stop_agent(state: tauri::State<'_, AgentState>) -> Result<(), ()> {
    state.stop().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};

    const FAKE: &str = "PERSUADER_DESKTOP_FAKE_AGENT";

    /// Not a test: the agent process of the tests below, which start this test
    /// binary again with `FAKE` set to the behavior.
    #[test]
    fn fake_agent() {
        let Ok(behavior) = std::env::var(FAKE) else {
            return;
        };
        let version = if behavior == "old" { "0.7.9" } else { "9.0.0" };
        // The test harness has written to this line already.
        println!();
        for line in std::io::stdin().lock().lines() {
            let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let result = match request["method"].as_str().unwrap() {
                "initialize" if behavior == "broken" => {
                    eprintln!("Error: invalid config");
                    std::process::exit(3);
                }
                "initialize" => json!({
                    "protocolVersion": 1,
                    "agentInfo": {"name": "persuader", "version": version},
                }),
                // Never answers, and does not notice the end of stdin either.
                "session/new" if behavior == "hang" => {
                    std::thread::sleep(Duration::from_secs(60));
                    return;
                }
                _ => json!({"sessionId": "1"}),
            };
            println!(
                "{}",
                json!({"jsonrpc": "2.0", "id": request["id"], "result": result})
            );
            std::io::stdout().flush().unwrap();
            if behavior == "crash" && request["method"] == "session/new" {
                std::thread::sleep(Duration::from_millis(200));
                eprintln!("thread panicked");
                std::process::exit(101);
            }
        }
        std::process::exit(0);
    }

    fn fake(behavior: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "agent::tests::fake_agent", "--nocapture"])
            .env(FAKE, behavior);
        command
    }

    type Crashes = mpsc::UnboundedReceiver<(u64, AgentError)>;

    async fn start(
        state: &AgentState,
        command: Command,
    ) -> (Result<AgentInfo, AgentError>, Crashes) {
        let (sender, crashes) = mpsc::unbounded_channel();
        let result = state
            .start(command, Path::new("."), move |id, error| {
                let _ = sender.send((id, error));
            })
            .await;
        (result, crashes)
    }

    #[tokio::test]
    async fn starts_replaces_and_stops_without_reporting_a_crash() {
        let state = AgentState::default();
        let (first, mut first_crashes) = start(&state, fake("ok")).await;
        let first = first.unwrap();
        assert_eq!(first.version, "9.0.0");
        let old = state.current.lock().await.as_ref().unwrap().1.clone();
        let (second, mut second_crashes) = start(&state, fake("ok")).await;
        assert_ne!(second.unwrap().id, first.id);
        // Ended by itself after stdin was closed.
        let ended = old.exited.borrow().clone().unwrap();
        assert!(ended.contains(": 0"), "{ended}");
        state.stop().await;
        assert!(state.current.lock().await.is_none());
        // The callbacks are dropped without having been called.
        assert!(first_crashes.recv().await.is_none());
        assert!(second_crashes.recv().await.is_none());
    }

    #[tokio::test]
    async fn startup_errors_name_the_reason() {
        let state = AgentState::default();
        let error = start(&state, fake("broken")).await.0.unwrap_err();
        assert!(error.message.contains('3'), "{error:?}");
        assert!(
            error.log.contains(&"Error: invalid config".to_string()),
            "{error:?}"
        );

        let error = start(&state, fake("old")).await.0.unwrap_err();
        assert!(error.message.contains("0.7.9 is too old"), "{error:?}");
        assert!(state.current.lock().await.is_none());

        let error = start(&state, Command::new("no-such-persuader"))
            .await
            .0
            .unwrap_err();
        assert!(error.message.contains("was not found"), "{error:?}");
    }

    #[tokio::test]
    async fn a_crash_after_startup_is_reported() {
        let state = AgentState::default();
        let (info, mut crashes) = start(&state, fake("crash")).await;
        let (id, error) = crashes.recv().await.unwrap();
        assert_eq!(id, info.unwrap().id);
        assert!(error.message.contains("101"), "{error:?}");
        assert!(
            error.log.contains(&"thread panicked".to_string()),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn an_agent_that_hangs_at_startup_can_be_stopped() {
        let state = AgentState::default();
        let ((result, _), ()) = tokio::join!(start(&state, fake("hang")), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            state.stop().await;
        });
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn requests_of_the_agent_are_refused() {
        let (ours, theirs) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(ours);
        let _client = Client::start(reader, writer);
        let (reader, mut writer) = tokio::io::split(theirs);
        writer
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"session/request_permission\"}\n",
            )
            .await
            .unwrap();
        let answer = BufReader::new(reader).lines().next_line().await.unwrap();
        let answer: Value = serde_json::from_str(&answer.unwrap()).unwrap();
        assert_eq!(answer["id"], 7);
        assert_eq!(answer["error"]["code"], METHOD_NOT_FOUND);
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert_eq!(parse_version("0.10.0"), Some((0, 10, 0)));
        assert_eq!(parse_version("1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2"), None);
        let other =
            json!({"protocolVersion": 1, "agentInfo": {"name": "other", "version": "9.0.0"}});
        assert!(check_agent(&other).is_err());
        let newer =
            json!({"protocolVersion": 2, "agentInfo": {"name": "persuader", "version": "9.0.0"}});
        assert!(check_agent(&newer).unwrap_err().contains("protocol"));
    }
}
