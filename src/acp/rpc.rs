//! Newline-delimited JSON-RPC 2.0 over a byte stream, the transport ACP uses
//! on stdin/stdout.
//!
//! A reader task routes what the client sends: answers to our own requests
//! (permission prompts) go straight to the waiting caller and
//! `session/cancel` fires the cancel signal of the running prompt turn, so
//! both work while the server is busy with that turn. A closed input cancels
//! the running turns as well. Client requests are
//! handed to the server loop in order. A writer task owns the output stream,
//! so every part of the agent can send updates without blocking.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

pub const PARSE_ERROR: i64 = -32700;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const RESOURCE_NOT_FOUND: i64 = -32002;

/// The error answer to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }
}

/// A client request that the server loop answers.
#[derive(Debug)]
pub struct Incoming {
    pub id: Value,
    pub method: String,
    pub params: Value,
    /// For `session/prompt`: fires when the client cancels this turn. It is
    /// set up when the request arrives, so an early `session/cancel` is not
    /// lost while the server is still busy.
    pub cancelled: Option<oneshot::Receiver<()>>,
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>;

/// The sending side of the connection, shared by the server loop and the
/// per-session callbacks.
pub struct Connection {
    out: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    pending: Mutex<Pending>,
    next_id: AtomicU64,
    cancels: Mutex<HashMap<String, oneshot::Sender<()>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Connection {
    fn send(&self, message: Value) -> bool {
        lock(&self.out)
            .as_ref()
            .is_some_and(|out| out.send(message).is_ok())
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn respond(&self, id: Value, result: Result<Value, RpcError>) {
        let message = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": error.code, "message": error.message},
            }),
        };
        self.send(message);
    }

    /// Sends a request to the client and waits for its answer.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        lock(&self.pending).insert(id, sender);
        let sent =
            self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        if !sent {
            lock(&self.pending).remove(&id);
            return Err(RpcError::internal("the connection is closed"));
        }
        receiver
            .await
            .unwrap_or_else(|_| Err(RpcError::internal("the connection is closed")))
    }

    /// Returns the signal that fires when the client cancels the latest
    /// prompt turn of `session`.
    fn cancel_signal(&self, session: &str) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        lock(&self.cancels).insert(session.to_string(), sender);
        receiver
    }

    fn cancel(&self, session: &str) {
        if let Some(sender) = lock(&self.cancels).remove(session) {
            let _ = sender.send(());
        }
    }

    /// Stops accepting messages; the writer sends what is queued and ends.
    pub fn close(&self) {
        lock(&self.out).take();
    }

    fn route(&self, message: Value, incoming: &mpsc::UnboundedSender<Incoming>) {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").filter(|id| !id.is_null()).cloned();
        match (method, id) {
            (Some(method), Some(id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let cancelled = (method == "session/prompt")
                    .then(|| params.get("sessionId").and_then(Value::as_str))
                    .flatten()
                    .map(|session| self.cancel_signal(session));
                let request = Incoming {
                    id,
                    method: method.to_string(),
                    params,
                    cancelled,
                };
                let _ = incoming.send(request);
            }
            (Some("session/cancel"), None) => {
                if let Some(session) = message
                    .get("params")
                    .and_then(|params| params.get("sessionId"))
                    .and_then(Value::as_str)
                {
                    self.cancel(session);
                }
            }
            // Other notifications need no answer and are not used.
            (Some(_), None) => {}
            (None, Some(id)) => {
                let Some(sender) = id.as_u64().and_then(|id| lock(&self.pending).remove(&id))
                else {
                    return;
                };
                let result = match message.get("error") {
                    Some(error) => Err(RpcError::new(
                        error
                            .get("code")
                            .and_then(Value::as_i64)
                            .unwrap_or(INTERNAL_ERROR),
                        error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown error"),
                    )),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = sender.send(result);
            }
            (None, None) => {}
        }
    }
}

/// The running transport: the connection, the client requests in order and
/// the writer task, which finishes once the connection is closed.
pub struct Transport {
    pub connection: Arc<Connection>,
    pub requests: mpsc::UnboundedReceiver<Incoming>,
    pub writer: JoinHandle<()>,
}

/// Starts the reader and writer tasks for a newline-delimited JSON-RPC stream.
pub fn start<R, W>(reader: R, mut writer: W) -> Transport
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
    let connection = Arc::new(Connection {
        out: Mutex::new(Some(out)),
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(0),
        cancels: Mutex::new(HashMap::new()),
    });
    let writer = tokio::spawn(async move {
        while let Some(message) = outgoing.recv().await {
            let mut line = message.to_string();
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
    });
    let (incoming, requests) = mpsc::unbounded_channel();
    let reader_connection = Arc::clone(&connection);
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(message) => reader_connection.route(message, &incoming),
                Err(error) => reader_connection.respond(
                    Value::Null,
                    Err(RpcError::new(PARSE_ERROR, format!("invalid JSON: {error}"))),
                ),
            }
        }
        // The client is gone: end running turns, so the agent does not go on
        // changing files nobody asked for anymore, and fail requests that
        // still wait for an answer.
        for (_, cancel) in lock(&reader_connection.cancels).drain() {
            let _ = cancel.send(());
        }
        lock(&reader_connection.pending).clear();
    });
    Transport {
        connection,
        requests,
        writer,
    }
}
