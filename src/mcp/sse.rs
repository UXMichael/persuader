//! Client transport for the legacy MCP "HTTP+SSE" protocol (spec 2024-11-05).
//!
//! The client opens a long lived `GET` request that streams server-sent events.
//! The first `endpoint` event names the URL to which JSON-RPC messages are
//! `POST`ed; responses and notifications arrive as `message` events.

use anyhow::{Context, Result, anyhow};
use futures::StreamExt;
use reqwest::Url;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap};
use rmcp::RoleClient;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use std::collections::VecDeque;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Incremental parser for a `text/event-stream` body.
#[derive(Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let event = std::mem::take(&mut self.event);
                    events.push(SseEvent {
                        event: if event.is_empty() {
                            "message".into()
                        } else {
                            event
                        },
                        data: self.data.join("\n"),
                    });
                }
                self.event.clear();
                self.data.clear();
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
                None => (line.as_ref(), ""),
            };
            match field {
                "event" => self.event = value.to_string(),
                "data" => self.data.push(value.to_string()),
                _ => {}
            }
        }
        events
    }
}

pub struct SseClientTransport {
    client: reqwest::Client,
    endpoint: Url,
    headers: HeaderMap,
    incoming: mpsc::Receiver<RxJsonRpcMessage<RoleClient>>,
    reader: JoinHandle<()>,
}

impl SseClientTransport {
    pub async fn connect(url: &str, headers: HeaderMap) -> Result<Self> {
        let base = Url::parse(url).with_context(|| format!("invalid url `{url}`"))?;
        let client = reqwest::Client::new();
        let response = client
            .get(base.clone())
            .headers(headers.clone())
            .header(ACCEPT, "text/event-stream")
            .send()
            .await
            .context("could not open SSE stream")?
            .error_for_status()
            .context("SSE stream rejected")?;
        let mut stream = Box::pin(response.bytes_stream());
        let mut parser = SseParser::default();
        let mut pending = VecDeque::new();
        let endpoint = loop {
            if let Some(event) = pending.pop_front() {
                let SseEvent { event, data } = event;
                if event == "endpoint" {
                    break base
                        .join(data.trim())
                        .with_context(|| format!("invalid SSE endpoint `{data}`"))?;
                }
                continue;
            }
            let chunk = stream
                .next()
                .await
                .ok_or_else(|| anyhow!("SSE stream closed before the server sent its endpoint"))?
                .context("SSE stream failed")?;
            pending.extend(parser.feed(&chunk));
        };

        let (sender, incoming) = mpsc::channel(64);
        let reader = tokio::spawn(async move {
            loop {
                while let Some(event) = pending.pop_front() {
                    if event.event != "message" {
                        continue;
                    }
                    let Ok(message) =
                        serde_json::from_str::<RxJsonRpcMessage<RoleClient>>(&event.data)
                    else {
                        continue;
                    };
                    if sender.send(message).await.is_err() {
                        return;
                    }
                }
                match stream.next().await {
                    Some(Ok(chunk)) => pending.extend(parser.feed(&chunk)),
                    _ => return,
                }
            }
        });

        Ok(Self {
            client,
            endpoint,
            headers,
            incoming,
            reader,
        })
    }
}

impl Transport<RoleClient> for SseClientTransport {
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let request = self
            .client
            .post(self.endpoint.clone())
            .headers(self.headers.clone())
            .header(CONTENT_TYPE, "application/json");
        async move {
            let body = serde_json::to_vec(&item).map_err(std::io::Error::other)?;
            request
                .body(body)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(std::io::Error::other)?;
            Ok(())
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        self.incoming.recv().await
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.reader.abort();
        self.incoming.close();
        Ok(())
    }
}

impl Drop for SseClientTransport {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events_across_chunks() {
        let mut parser = SseParser::default();
        assert!(
            parser
                .feed(b"event: endpoint\r\ndata: /messages?session")
                .is_empty()
        );
        let events = parser.feed(b"Id=1\r\n\r\n: ping\n\ndata: {\"a\":\ndata: 1}\n\n");
        assert_eq!(
            events,
            vec![
                SseEvent {
                    event: "endpoint".into(),
                    data: "/messages?sessionId=1".into()
                },
                SseEvent {
                    event: "message".into(),
                    data: "{\"a\":\n1}".into()
                },
            ]
        );
    }

    #[test]
    fn keeps_multibyte_characters_split_between_chunks() {
        let mut parser = SseParser::default();
        let bytes = "data: ä\n\n".as_bytes();
        assert!(parser.feed(&bytes[..7]).is_empty());
        let events = parser.feed(&bytes[7..]);
        assert_eq!(events[0].data, "ä");
    }
}
