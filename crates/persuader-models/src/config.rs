//! The `llm` object of the config: where requests go and how they are sent.
//!
//! Older config files can have more keys, which are ignored.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

/// The `llm` object of the config, of a team's lead or of a member.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    /// `<provider>/<model>`
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// All requests go here instead of to the provider's own address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Names the provider in place of the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_response_bytes: Option<u64>,
    /// Networks (CIDR) that are never connected to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_networks: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Whether the key may come from the provider's environment variable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_env: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", alias = "extra_headers")]
    pub headers: Option<HashMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<CustomProvider>>,
}

/// A provider with the protocol of OpenAI that only the config knows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CustomProvider {
    pub name: String,
    pub base_url: String,
    /// The header with the API key; `Authorization` without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_header: Option<String>,
    #[serde(default)]
    pub model_prefixes: Vec<String>,
}

const REDACTED: &str = "[redacted]";

/// Keys and headers never reach a log.
impl fmt::Debug for LlmConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers = self.headers.as_ref().map(|headers| {
            let mut names: Vec<_> = headers.keys().collect();
            names.sort_unstable();
            names
        });
        f.debug_struct("LlmConfig")
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| REDACTED))
            .field("base_url", &self.base_url)
            .field("model_hint", &self.model_hint)
            .field("timeout_secs", &self.timeout_secs)
            .field("connect_timeout_secs", &self.connect_timeout_secs)
            .field("max_retries", &self.max_retries)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("blocked_networks", &self.blocked_networks)
            .field("temperature", &self.temperature)
            .field("max_tokens", &self.max_tokens)
            .field("load_env", &self.load_env)
            .field("headers", &headers)
            .field("providers", &self.providers)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(value: Value) -> LlmConfig {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn old_keys_stay_valid_and_secrets_stay_out_of_logs() {
        let config = read(json!({
            "model": "openai/gpt-5", "api_key": "top-secret",
            "extra_headers": {"x-team": "top-secret"},
            "bedrock": {"region": "eu-central-1", "secret_access_key": "secret"},
            "providers": [{"name": "own", "base_url": "http://own/v1"}],
            "cost_tracking": true, "cache": {"max_entries": 3}, "budget": {"global_limit": 1.0},
        }));
        assert_eq!(config, read(serde_json::to_value(&config).unwrap()));
        assert_eq!(config.headers.as_ref().unwrap()["x-team"], "top-secret");
        let shown = format!("{config:?}");
        assert!(!shown.contains("top-secret"), "{shown}");
        assert!(shown.contains("x-team"));
    }

    #[test]
    fn wrong_types_are_refused() {
        let wrong = json!({"timeout_secs": "soon"});
        assert!(serde_json::from_value::<LlmConfig>(wrong).is_err());
    }
}
