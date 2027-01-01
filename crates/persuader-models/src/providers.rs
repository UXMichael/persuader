//! The providers of chat models: their names in `<provider>/<model>`, their
//! addresses and the environment variables with their API keys.
//!
//! The list in `providers.json` was taken from liter-llm (MIT, see
//! `THIRD-PARTY-NOTICES.md`) and is kept here since. All but a few providers
//! speak the protocol of OpenAI, so a name and an address are enough for them.

use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// A provider of chat models.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// The prefix of its models: `<name>/<model>`.
    pub name: String,
    /// The name people know.
    pub label: String,
    /// Without one the provider has no address that fits everybody: a profile
    /// or the config has to name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Environment variables with the API key; the first one that is set counts.
    /// Empty for servers that need none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_env: Vec<String>,
    /// Models without a provider that begin like this belong to this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefixes: Vec<String>,
    /// Other names in front of a model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Limits the answer with `max_tokens` and does not know the newer
    /// `max_completion_tokens`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub max_tokens: bool,
}

/// All providers, by name.
pub fn all() -> &'static [Provider] {
    static ALL: LazyLock<Vec<Provider>> = LazyLock::new(|| {
        // The file is part of the program, and a test reads it.
        serde_json::from_str(include_str!("providers.json")).unwrap_or_default()
    });
    &ALL
}

/// The provider with this name or alias.
pub fn find(name: &str) -> Option<&'static Provider> {
    all()
        .iter()
        .find(|provider| provider.name == name || provider.aliases.iter().any(|a| a == name))
}

/// The provider a model id belongs to, and the provider's own name of the
/// model. A known name is found without its provider, too (`claude-…`, `gpt-…`).
pub fn of_model(model: &str) -> Option<(&'static Provider, &str)> {
    if let Some((prefix, name)) = model.split_once('/') {
        return find(prefix).map(|provider| (provider, name));
    }
    all()
        .iter()
        .find(|provider| provider.prefixes.iter().any(|p| model.starts_with(p)))
        .map(|provider| (provider, model))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_list_is_complete_and_has_each_name_once() {
        let providers: Vec<Provider> =
            serde_json::from_str(include_str!("providers.json")).unwrap();
        assert!(providers.len() > 300);
        let mut names = HashSet::new();
        for provider in &providers {
            for name in provider.aliases.iter().chain([&provider.name]) {
                assert!(names.insert(name), "{name} twice");
                assert!(!name.contains('/'), "{name}");
            }
            if let Some(url) = &provider.base_url {
                assert!(
                    url.starts_with("https://") || url.starts_with("http://localhost:"),
                    "{}: {url}",
                    provider.name
                );
                assert!(!url.ends_with('/') && !url.contains('{'), "{url}");
            }
        }
    }

    #[test]
    fn providers_are_found_by_name_and_by_model() {
        let mistral = find("mistral").unwrap();
        assert_eq!(
            mistral.base_url.as_deref(),
            Some("https://api.mistral.ai/v1")
        );
        assert_eq!(mistral.key_env, ["MISTRAL_API_KEY"]);
        assert_eq!(find("lm_studio").unwrap().name, "lmstudio");
        assert!(find("lemonade").unwrap().key_env.is_empty());
        // Needs the address of the account.
        assert_eq!(find("azure").unwrap().base_url, None);
        assert!(find("nobody").is_none());

        let owner = |model| of_model(model).map(|(provider, name)| (&*provider.name, name));
        assert_eq!(
            owner("claude-sonnet-4-5"),
            Some(("anthropic", "claude-sonnet-4-5"))
        );
        assert_eq!(owner("gpt-5"), Some(("openai", "gpt-5")));
        assert_eq!(
            owner("groq/openai/gpt-oss"),
            Some(("groq", "openai/gpt-oss"))
        );
        assert_eq!(owner("work/gpt-5"), None);
        assert_eq!(owner("claude-cli/opus"), None);
        assert_eq!(owner("qwen3"), None);
    }
}
