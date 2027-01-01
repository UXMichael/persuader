//! Which models a provider offers. Also the cheapest way to find out whether it
//! can be reached and accepts the key.

use serde::Deserialize;
use std::fmt;
use std::time::Duration;

use crate::config::LlmConfig;
use crate::target::{Blocked, Target, check_network, target};

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq)]
pub enum ListError {
    /// The config does not say where to ask, or not with which key.
    Config(String),
    Blocked(String),
    Unreachable(String),
    Timeout,
    /// The key is missing or wrong.
    Refused {
        status: u16,
        message: String,
    },
    /// The account has nothing left.
    Quota(String),
    RateLimited,
    Server {
        status: u16,
        message: String,
    },
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) | Self::Blocked(message) | Self::Quota(message) => {
                f.write_str(message)
            }
            Self::Unreachable(message) => write!(f, "the server cannot be reached: {message}"),
            Self::Timeout => f.write_str("the server did not answer in time"),
            Self::RateLimited => f.write_str("the provider limits requests at the moment"),
            Self::Refused { status, message } => {
                write!(f, "the API key was refused (HTTP {status}): {message}")
            }
            Self::Server { status, message } => write!(f, "HTTP {status}: {message}"),
        }
    }
}

impl std::error::Error for ListError {}

#[derive(Deserialize)]
struct Models {
    #[serde(alias = "models")]
    data: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(alias = "name")]
    id: String,
}

/// The ids of the models that the provider of `model` offers; `None` if it
/// answers without a list. Nothing is tried twice.
pub async fn models(model: &str, config: &LlmConfig) -> Result<Option<Vec<String>>, ListError> {
    let target = target(model, config, |name| std::env::var(name).ok())
        .map_err(|error| ListError::Config(format!("{error:#}")))?;
    check_network(&target, config).await.map_err(|error| {
        let message = format!("{error:#}");
        if error.is::<Blocked>() {
            ListError::Blocked(message)
        } else {
            ListError::Unreachable(message)
        }
    })?;
    ask(&target, config).await
}

async fn ask(target: &Target, config: &LlmConfig) -> Result<Option<Vec<String>>, ListError> {
    let seconds = |value: Option<u64>, usual| Duration::from_secs(value.unwrap_or(usual));
    let client = reqwest::Client::builder()
        .connect_timeout(seconds(config.connect_timeout_secs, 10))
        .timeout(seconds(config.timeout_secs, 60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| ListError::Config(error.to_string()))?;
    let mut request = client.get(format!("{}/models", target.url));
    for (name, value) in config.headers.iter().flatten() {
        request = request.header(name, value);
    }
    if target.provider == "anthropic" {
        request = request.header("anthropic-version", "2023-06-01");
    }
    if let Some(key) = &target.key {
        request = match &target.auth_header {
            Some(name) => request.header(name, key),
            None if target.provider == "anthropic" => request.header("x-api-key", key),
            None => request.bearer_auth(key),
        };
    }
    let failed = |error: reqwest::Error| {
        if error.is_timeout() {
            return ListError::Timeout;
        }
        if error.is_builder() {
            return ListError::Config(format!("invalid address or header: {error}"));
        }
        // The cause says more: "connection refused", "certificate expired".
        let error = error.without_url();
        let mut cause: &dyn std::error::Error = &error;
        while let Some(next) = cause.source() {
            cause = next;
        }
        let message = cause.to_string();
        ListError::Unreachable(message)
    };
    let response = request.send().await.map_err(failed)?;
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|_| ListError::Timeout)?;
    match status {
        200..=299 => {}
        401 | 403 => {
            let message = message(&text);
            return Err(ListError::Refused { status, message });
        }
        402 => return Err(ListError::Quota(message(&text))),
        429 if text.contains("insufficient_quota") => {
            return Err(ListError::Quota(message(&text)));
        }
        429 => return Err(ListError::RateLimited),
        500.. => {
            let message = message(&text);
            return Err(ListError::Server { status, message });
        }
        // It answered, it just has no list.
        _ => return Ok(None),
    }
    let Ok(list) = serde_json::from_str::<Models>(&text) else {
        return Ok(None);
    };
    let id = |entry: Entry| match entry.id.strip_prefix("models/") {
        // Google's names for its models.
        Some(name) => name.to_string(),
        None => entry.id,
    };
    let mut ids: Vec<String> = list.data.into_iter().map(id).collect();
    ids.sort_by_key(|id| id.to_lowercase());
    ids.dedup();
    Ok((!ids.is_empty()).then_some(ids))
}

/// What an error says in the form of OpenAI, else the beginning of the answer.
fn message(body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let error = &value["error"];
    let found = error["message"].as_str().or(error.as_str());
    let found = found.or(value["message"].as_str()).unwrap_or(body.trim());
    found.chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A server that answers one request. Returns its address and the request.
    async fn server(status: &str, body: Value) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let body = body.to_string();
        let reply = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let request = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            stream.write_all(reply.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            String::from_utf8(request).unwrap().to_lowercase()
        });
        (url, request)
    }

    async fn list(value: Value) -> Result<Option<Vec<String>>, ListError> {
        let config: LlmConfig = serde_json::from_value(value).unwrap();
        models(&config.model.clone(), &config).await
    }

    #[tokio::test]
    async fn models_are_listed_by_a_server_and_by_a_provider_of_the_config() {
        let found = json!({"object": "list", "data": [{"id": "b"}, {"id": "A"}, {"id": "b"}]});
        let expected = Ok(Some(vec!["A".to_string(), "b".to_string()]));
        let (url, request) = server("200 OK", found.clone()).await;
        let local = json!({"model": "lemonade/", "base_url": url, "api_key": "secret",
            "headers": {"x-team": "a"}});
        assert_eq!(list(local).await, expected);
        let request = request.await.unwrap();
        assert!(request.starts_with("get /v1/models "), "{request}");
        assert!(
            request.contains("authorization: bearer secret"),
            "{request}"
        );
        assert!(request.contains("x-team: a"), "{request}");

        let (url, request) = server("200 OK", found).await;
        let custom = json!({"model": "mine/", "api_key": "secret", "providers":
            [{"name": "mine", "base_url": url, "auth_header": "x-key"}]});
        assert_eq!(list(custom).await, expected);
        let request = request.await.unwrap();
        assert!(request.contains("x-key: secret") && !request.contains("authorization"));
    }

    #[tokio::test]
    async fn a_missing_list_is_no_error_but_a_refused_key_is() {
        let ask = async |status: &str, body: Value| {
            let (url, _) = server(status, body).await;
            list(json!({"model": "openai/", "base_url": url, "api_key": "k"})).await
        };
        let error = json!({"error": {"message": "bad key"}});
        assert_eq!(ask("404 Not Found", error.clone()).await, Ok(None));
        assert_eq!(ask("200 OK", json!({"data": []})).await, Ok(None));
        assert_eq!(ask("200 OK", json!("hello")).await, Ok(None));
        let refused = ask("401 Unauthorized", error.clone()).await.unwrap_err();
        assert!(refused.to_string().contains("bad key"), "{refused}");
        let broken = ask("502 Bad Gateway", error).await.unwrap_err();
        assert!(matches!(broken, ListError::Server { status: 502, .. }));
    }

    #[tokio::test]
    async fn a_server_that_is_off_or_blocked_is_told_apart() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        let off = list(json!({"model": "openai/", "base_url": url})).await;
        assert!(matches!(off, Err(ListError::Unreachable(_))), "{off:?}");
        let blocked = json!({"model": "openai/", "base_url": url,
            "blocked_networks": ["127.0.0.0/8"]});
        let blocked = list(blocked).await;
        assert!(matches!(blocked, Err(ListError::Blocked(_))), "{blocked:?}");
    }
}
