//! Startup check that the configured LLM is reachable.
//!
//! Without it, a stopped local server (Ollama, LM Studio, ...) or a wrong API
//! key only shows up as an opaque error after the user typed the first
//! message. The check lists the provider's models through liter-llm (the same
//! client, base URL and credentials as the chat requests) and turns the result
//! into a message that says what to fix.

use liter_llm::types::ModelsListResponse;
use liter_llm::{DefaultClient, LiterLlmError, LlmClient, LlmConfig};

use super::model_info::model_matches;

/// Outcome of [`check_connection`] when the LLM answered.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Connected {
    /// Something worth telling the user, e.g. the model is not on the server.
    pub warning: Option<String>,
}

/// Where the requests go, for messages: the base URL or the model's provider.
pub fn target(model: &str, base_url: Option<&str>) -> String {
    match base_url.map(str::trim).filter(|base| !base.is_empty()) {
        Some(base) => base.to_string(),
        None => match model.split_once('/') {
            Some((provider, _)) => format!("the {provider} API"),
            None => "the provider API".to_string(),
        },
    }
}

/// Lists the models of the configured provider. `Err` carries a message for
/// the user when the LLM cannot be reached or rejects the credentials.
pub async fn check_connection(config: &LlmConfig, model: &str) -> Result<Connected, String> {
    let target = target(model, config.base_url.as_deref());
    let builder = config
        .clone()
        .into_client_builder()
        .map_err(|error| format!("Invalid [llm] configuration: {error}"))?;
    let hint = config.model_hint.as_deref().unwrap_or(model);
    let client = DefaultClient::new(builder.build(), Some(hint))
        .map_err(|error| format!("Could not initialize the LLM client: {error}"))?;
    let result = client.list_models().await;
    classify(result, model, &target, config.base_url.is_some())
}

/// Turns the reply to the model list request into the check's outcome.
/// `local` is true when a base URL is configured; only then is the model
/// looked up in the list (hosted providers list ids that differ from
/// persuader's aliases).
pub fn classify(
    result: Result<ModelsListResponse, LiterLlmError>,
    model: &str,
    target: &str,
    local: bool,
) -> Result<Connected, String> {
    let error = match result {
        Ok(list) => {
            let warning = (local && !list.data.is_empty())
                .then(|| missing_model_warning(&list, model))
                .flatten();
            return Ok(Connected { warning });
        }
        Err(error) => error,
    };
    match error {
        LiterLlmError::Network { message } => Err(format!(
            "Could not connect to the LLM at {target}: {message}.\n\
             Is the server running and the URL correct? (Ollama: `ollama serve`, \
             LM Studio: start the local server; set the URL with `base_url` in [llm] or --api-base.)"
        )),
        LiterLlmError::Timeout => Err(format!(
            "The LLM at {target} did not answer in time.\n\
             Check that the server is running and reachable (`connect_timeout_secs` in [llm] sets the limit)."
        )),
        LiterLlmError::OutboundForbidden { url, reason } => Err(format!(
            "Connecting to the LLM at {url} is blocked: {reason} (see `blocked_networks` in [llm])."
        )),
        LiterLlmError::Authentication {
            message, status, ..
        } => Err(format!(
            "The LLM at {target} rejected the API key (HTTP {status}): {message}\n\
             Set `api_key` in [llm], --api-key or the provider's environment variable \
             (ANTHROPIC_API_KEY, OPENAI_API_KEY, ...)."
        )),
        LiterLlmError::ProviderQuotaExceeded { message, .. } => Err(format!(
            "The LLM provider at {target} reports an exhausted quota: {message}"
        )),
        error @ (LiterLlmError::ServerError { .. } | LiterLlmError::ServiceUnavailable { .. }) => {
            Err(format!(
                "The LLM server at {target} answered with an error: {error}"
            ))
        }
        LiterLlmError::RateLimited { .. } => Ok(Connected {
            warning: Some(format!(
                "The LLM at {target} is reachable but currently rate limits requests."
            )),
        }),
        // The server answered, it just has no (usable) model list endpoint.
        _ => Ok(Connected::default()),
    }
}

fn missing_model_warning(list: &ModelsListResponse, model: &str) -> Option<String> {
    if list
        .data
        .iter()
        .any(|entry| model_matches(&entry.id, model))
    {
        return None;
    }
    const SHOWN: usize = 10;
    let mut ids = list
        .data
        .iter()
        .take(SHOWN)
        .map(|entry| entry.id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if list.data.len() > SHOWN {
        ids.push_str(&format!(", ... ({} models)", list.data.len()));
    }
    Some(format!(
        "The server does not list the model `{model}`. Available: {ids}\n\
         Load or pull it first (e.g. `ollama pull <model>`) or choose one with --model."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(ids: &[&str]) -> ModelsListResponse {
        serde_json::from_value(serde_json::json!({
            "object": "list",
            "data": ids.iter().map(|id| serde_json::json!({"id": id})).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    const OLLAMA: &str = "http://localhost:11434/v1";

    #[test]
    fn target_names_the_base_url_or_the_provider() {
        assert_eq!(target("ollama/qwen3", Some(OLLAMA)), OLLAMA);
        assert_eq!(
            target("anthropic/claude-sonnet-4-5", None),
            "the anthropic API"
        );
        assert_eq!(target("gpt-4o", Some("  ")), "the provider API");
    }

    #[test]
    fn listed_models_connect_without_warning() {
        let result = classify(Ok(list(&["qwen3:latest"])), "ollama/qwen3", OLLAMA, true);
        assert_eq!(result, Ok(Connected::default()));
    }

    #[test]
    fn a_missing_model_on_a_local_server_is_a_warning() {
        let result = classify(
            Ok(list(&["llama3", "gemma3"])),
            "ollama/qwen3",
            OLLAMA,
            true,
        );
        let warning = result.unwrap().warning.unwrap();
        assert!(warning.contains("`ollama/qwen3`"), "{warning}");
        assert!(warning.contains("llama3, gemma3"), "{warning}");
        // Hosted providers use other ids than persuader's aliases.
        let hosted = classify(
            Ok(list(&["claude-x"])),
            "sonnet",
            "the anthropic API",
            false,
        );
        assert_eq!(hosted, Ok(Connected::default()));
    }

    #[test]
    fn unreachable_servers_and_bad_keys_are_errors() {
        let refused = classify(
            Err(LiterLlmError::Network {
                message: "error sending request".into(),
            }),
            "ollama/qwen3",
            OLLAMA,
            true,
        )
        .unwrap_err();
        assert!(refused.starts_with("Could not connect to the LLM at http://localhost:11434/v1"));
        assert!(refused.contains("ollama serve"));

        let timeout = classify(Err(LiterLlmError::Timeout), "m", OLLAMA, true).unwrap_err();
        assert!(timeout.contains("did not answer in time"));

        let auth = classify(
            Err(LiterLlmError::Authentication {
                message: "invalid x-api-key".into(),
                status: 401,
                upstream: None,
            }),
            "sonnet",
            "the anthropic API",
            false,
        )
        .unwrap_err();
        assert!(auth.contains("rejected the API key (HTTP 401)"), "{auth}");
    }

    #[test]
    fn servers_without_a_model_list_count_as_reachable() {
        let not_found = LiterLlmError::NotFound {
            message: "no route".into(),
            upstream: None,
        };
        assert_eq!(
            classify(Err(not_found), "m", OLLAMA, true),
            Ok(Connected::default())
        );
    }
}
