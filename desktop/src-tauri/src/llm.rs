//! Commands behind the provider and model fields of the settings: which
//! providers liter-llm knows and which models one of them offers.
//!
//! This asks liter-llm directly instead of the agent, because a model has to be
//! chosen before the agent can start. The CLI is built from the same lock file,
//! so both know the same providers.

use liter_llm::{DefaultClient, LiterLlmError, LlmClient, LlmConfig};
use serde::Serialize;
use std::time::Duration;

/// The user waits for the list, so a server gets less time than for an answer.
const TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT_SECS: u64 = 5;

/// A provider that is chosen with the model prefix `<name>/`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Provider {
    name: String,
    label: String,
}

/// liter-llm's built-in providers that can chat. The others offer only speech,
/// images, embeddings or web search.
#[tauri::command]
pub fn list_providers() -> Result<Vec<Provider>, String> {
    let all = liter_llm::provider::all_providers().map_err(|error| error.to_string())?;
    let mut providers: Vec<Provider> = all
        .iter()
        .filter(|provider| {
            let endpoints = provider.endpoints.as_deref().unwrap_or_default();
            // liter-llm reads the prefix up to the first slash.
            endpoints.iter().any(|endpoint| endpoint == "chat") && !provider.name.contains('/')
        })
        .map(|provider| Provider {
            name: provider.name.clone(),
            label: provider
                .display_name
                .clone()
                .unwrap_or_else(|| provider.name.clone()),
        })
        .collect();
    providers.sort_by_key(|provider| provider.label.to_lowercase());
    Ok(providers)
}

/// The models the provider of `config` offers, `None` if it has no list of
/// them. `main` says that `config` is the top-level `llm` object, to which the
/// environment variables of the CLI apply.
#[tauri::command]
pub async fn list_models(mut config: LlmConfig, main: bool) -> Result<Option<Vec<String>>, String> {
    if main {
        let set = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        config.api_key = set("PERSUADER_API_KEY").or(config.api_key);
        config.base_url = set("PERSUADER_API_BASE").or(config.base_url);
    }
    models(config).await
}

pub async fn models(mut config: LlmConfig) -> Result<Option<Vec<String>>, String> {
    config.max_retries = Some(0);
    config.connect_timeout_secs = Some(CONNECT_TIMEOUT_SECS);
    let hint = config.model_hint.clone().unwrap_or(config.model.clone());
    let client = config
        .into_client_builder()
        .and_then(|builder| DefaultClient::new(builder.build(), Some(&hint)))
        .map_err(|error| error.to_string())?;
    let listed = tokio::time::timeout(TIMEOUT, client.list_models())
        .await
        .map_err(|_| "the server did not answer in time".to_string())?;
    match listed {
        Ok(list) => {
            let mut ids: Vec<String> = list.data.into_iter().map(|model| model.id).collect();
            ids.sort_by_key(|id| id.to_lowercase());
            ids.dedup();
            Ok((!ids.is_empty()).then_some(ids))
        }
        // It answered, but not with a model list.
        Err(
            LiterLlmError::NotFound { .. }
            | LiterLlmError::EndpointNotSupported { .. }
            | LiterLlmError::Serialization { .. },
        ) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A server that gives every request the same answer. Returns its URL and
    /// the first request it gets.
    async fn server(status: &str, body: Value) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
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

    fn config(value: Value) -> LlmConfig {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn only_providers_that_can_chat_are_offered() {
        let providers = list_providers().unwrap();
        let has = |name: &str| providers.iter().any(|provider| provider.name == name);
        assert!(has("openai") && has("anthropic") && has("ollama") && has("lemonade"));
        assert!(!has("tavily") && !has("voyage") && !has("azure_ai/agents"));
    }

    #[tokio::test]
    async fn models_are_listed_by_a_server_and_by_a_custom_provider() {
        let list = json!({"object": "list", "data": [{"id": "b"}, {"id": "A"}, {"id": "b"}]});
        let expected = Ok(Some(vec!["A".to_string(), "b".to_string()]));

        let (url, request) = server("200 OK", list.clone()).await;
        let local = json!({"model": "lemonade/", "base_url": url, "api_key": "secret"});
        assert_eq!(models(config(local)).await, expected);
        let request = request.await.unwrap();
        assert!(request.starts_with("get /v1/models "), "{request}");
        assert!(
            request.contains("authorization: bearer secret"),
            "{request}"
        );

        let (url, request) = server("200 OK", list).await;
        let custom = json!({
            "model": "mine/",
            "api_key": "secret",
            "providers": [{"name": "mine", "base_url": url, "model_prefixes": ["mine/"]}],
        });
        assert_eq!(models(config(custom)).await, expected);
        assert!(request.await.unwrap().starts_with("get /v1/models "));
    }

    #[tokio::test]
    async fn a_missing_list_is_no_error_but_a_refused_key_is() {
        let ask = |url: String| {
            models(config(
                json!({"model": "openai/", "base_url": url, "api_key": "secret"}),
            ))
        };
        let (url, _) = server("404 Not Found", json!({"error": {"message": "no"}})).await;
        assert_eq!(ask(url).await, Ok(None));
        let (url, _) = server("200 OK", json!({"object": "list", "data": []})).await;
        assert_eq!(ask(url).await, Ok(None));
        let (url, _) = server("401 Unauthorized", json!({"error": {"message": "bad key"}})).await;
        let error = ask(url).await.unwrap_err();
        assert!(error.contains("bad key"), "{error}");
    }
}
