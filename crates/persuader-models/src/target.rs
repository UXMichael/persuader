//! Where the requests for a model go: provider, address and API key, from the
//! `llm` object of the config and the list of [`providers`].

use anyhow::{Context, Result, anyhow, bail};
use std::net::IpAddr;

use crate::config::LlmConfig;
use crate::library::CLAUDE_CLI;
use crate::providers;

/// Without a key it is not worth asking: the providers refuse every request.
pub const NO_KEY: &str = "its API key is not set";

/// Where the requests for a model go.
#[derive(Clone, PartialEq)]
pub struct Target {
    /// A name of [`providers::all`] or of a provider of the config.
    pub provider: String,
    /// The model as the provider knows it.
    pub model: String,
    pub url: String,
    /// The address comes from the user, not from the list of providers.
    pub own_url: bool,
    pub key: Option<String>,
    /// The header with the key, if it is not `Authorization`.
    pub auth_header: Option<String>,
    /// Limits the answer with `max_tokens` in place of `max_completion_tokens`.
    pub max_tokens: bool,
}

/// The key never reaches a log.
impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("url", &self.url)
            .field("key", &self.key.as_ref().map(|_| "[redacted]"))
            .finish_non_exhaustive()
    }
}

/// Finds out where `model` is. `config` is that of [`crate::library::Library::route`],
/// so that a profile never gets the key of another server; `variable` reads the
/// environment.
pub fn target(
    model: &str,
    config: &LlmConfig,
    variable: impl Fn(&str) -> Option<String>,
) -> Result<Target> {
    let model = model.trim();
    let filled = |text: &Option<String>| {
        let text = text.as_deref().map(str::trim);
        text.filter(|text| !text.is_empty()).map(str::to_string)
    };
    let own_url = filled(&config.base_url);
    if own_url.is_none()
        && let Some(target) = custom(model, config, filled(&config.api_key))
    {
        return Ok(target);
    }
    let hint = config.model_hint.as_deref().unwrap_or_default();
    let hinted = providers::find(hint.split('/').next().unwrap_or_default());
    let (provider, name) = match (hinted, providers::of_model(model)) {
        // A model of the named provider may have a slash, too: `openai/gpt-oss`.
        (Some(hinted), Some((found, name))) if found.name == hinted.name => (hinted, name),
        (Some(hinted), _) => (hinted, model),
        // `of_model` also knows names without a provider. On the user's own
        // server they say nothing about the provider.
        (None, Some((found, name))) if own_url.is_none() || name != model => (found, name),
        (None, _) if own_url.is_some() || is_openai(model) => (openai()?, model),
        (None, _) if model.split('/').next() == Some(CLAUDE_CLI) => {
            bail!("`{model}` is answered by the Claude Code CLI and has no address")
        }
        _ => bail!("`{model}` has no known provider; name it like `openai/gpt-5`"),
    };
    let url = match own_url.as_ref().or(provider.base_url.as_ref()) {
        Some(url) => url.trim_end_matches('/').to_string(),
        None => bail!(
            "`{}` has no address that fits everybody; set `base_url` in `llm` or in a profile \
             of the model library to one with the protocol of OpenAI",
            provider.name
        ),
    };
    // Ollama offers the protocol of OpenAI beside its own.
    let url = if provider.name == "ollama" && !url.ends_with("/v1") {
        format!("{url}/v1")
    } else {
        url
    };
    let key = filled(&config.api_key).or_else(|| {
        provider
            .key_env
            .iter()
            .filter(|_| config.load_env != Some(false))
            .find_map(|name| variable(name).filter(|key| !key.is_empty()))
    });
    if key.is_none() && own_url.is_none() && !provider.key_env.is_empty() {
        return Err(anyhow!(
            "{NO_KEY}; set the environment variable {} or enter a profile in the model library",
            provider.key_env[0]
        ))
        .with_context(|| format!("the provider `{}` cannot be used", provider.name));
    }
    Ok(Target {
        provider: provider.name.clone(),
        model: name.to_string(),
        // Servers of the user's own know the older name of the limit best.
        max_tokens: provider.max_tokens || own_url.is_some() || provider.key_env.is_empty(),
        own_url: own_url.is_some(),
        url,
        key,
        auth_header: None,
    })
}

/// The target at a provider that only the config knows.
fn custom(model: &str, config: &LlmConfig, key: Option<String>) -> Option<Target> {
    let named = |text: &str| {
        config.providers.iter().flatten().find_map(|provider| {
            let own = format!("{}/", provider.name);
            let mut prefixes = provider.model_prefixes.iter().chain([&own]);
            let prefix = prefixes.find(|prefix| text.starts_with(prefix.as_str()))?;
            Some((provider, prefix.clone()))
        })
    };
    let (provider, prefix) = match &config.model_hint {
        Some(hint) => named(hint).or_else(|| named(model)),
        None => named(model),
    }?;
    // `gpt-` as a prefix is part of the name, `mine/` is not.
    let name = match model.strip_prefix(&prefix) {
        Some(name) if prefix.ends_with('/') => name,
        _ => model,
    };
    let header = provider.auth_header.clone();
    Some(Target {
        provider: provider.name.clone(),
        model: name.to_string(),
        url: provider.base_url.trim().trim_end_matches('/').to_string(),
        own_url: true,
        key,
        auth_header: header.filter(|name| !name.eq_ignore_ascii_case("authorization")),
        max_tokens: true,
    })
}

fn openai() -> Result<&'static providers::Provider> {
    providers::find("openai").context("the list of providers is damaged")
}

/// `o3`, `o5-mini`: names without a provider that the prefixes do not know.
fn is_openai(model: &str) -> bool {
    let mut chars = model.chars();
    chars.next() == Some('o') && chars.next().is_some_and(|c| c.is_ascii_digit())
}

/// Refuses an address in `blocked_networks`, also one behind a name. The
/// clients follow no redirect to another one.
pub async fn check_network(target: &Target, config: &LlmConfig) -> Result<()> {
    let networks = config.blocked_networks.as_deref().unwrap_or_default();
    if networks.is_empty() {
        return Ok(());
    }
    let networks = networks
        .iter()
        .map(|text| network(text).with_context(|| format!("`{text}` is no network (CIDR)")))
        .collect::<Result<Vec<_>>>()?;
    let url = reqwest::Url::parse(&target.url)
        .with_context(|| format!("`{}` is no address", target.url))?;
    let host = url.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = url.port_or_known_default().unwrap_or(443);
    let found = tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("{host} was not found"))?;
    for address in found {
        let ip = address.ip().to_canonical();
        if networks.iter().any(|(net, bits)| contains(*net, *bits, ip)) {
            return Err(Blocked(format!("{host} ({ip})")).into());
        }
    }
    Ok(())
}

/// The address is in `blocked_networks`.
#[derive(Debug)]
pub struct Blocked(String);

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is in `blocked_networks` of `llm`", self.0)
    }
}

impl std::error::Error for Blocked {}

fn network(text: &str) -> Option<(IpAddr, u32)> {
    let (ip, bits) = match text.trim().split_once('/') {
        Some((ip, bits)) => (ip.parse::<IpAddr>().ok()?, Some(bits.parse().ok()?)),
        None => (text.trim().parse().ok()?, None),
    };
    let most = if ip.is_ipv4() { 32 } else { 128 };
    let bits = bits.unwrap_or(most);
    (bits <= most).then_some((ip, bits))
}

fn contains(network: IpAddr, bits: u32, ip: IpAddr) -> bool {
    // Shifting by the whole width is not defined; no bits match everything.
    match (network, ip) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            (a.to_bits() ^ b.to_bits())
                .checked_shr(32 - bits)
                .unwrap_or(0)
                == 0
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            (a.to_bits() ^ b.to_bits())
                .checked_shr(128 - bits)
                .unwrap_or(0)
                == 0
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn config(value: Value) -> LlmConfig {
        serde_json::from_value(value).unwrap()
    }

    fn find(model: &str, value: Value) -> Result<Target> {
        target(model, &config(value), |name| {
            let known = ["MISTRAL_API_KEY", "OPENAI_API_KEY", "TOGETHER_API_KEY"];
            known.contains(&name).then(|| name.to_lowercase())
        })
    }

    #[test]
    fn models_go_to_their_provider_with_its_key() {
        let it = find("mistral/devstral", json!({})).unwrap();
        assert_eq!((&*it.provider, &*it.model), ("mistral", "devstral"));
        assert_eq!(it.url, "https://api.mistral.ai/v1");
        assert_eq!(it.key.as_deref(), Some("mistral_api_key"));
        for model in ["gpt-5", "openai/gpt-5"] {
            let it = find(model, json!({})).unwrap();
            assert_eq!((&*it.provider, &*it.model), ("openai", "gpt-5"));
            assert!(!it.max_tokens);
        }
        assert_eq!(find("o5-mini", json!({})).unwrap().provider, "openai");
        // The second variable counts when the first is not set.
        let it = find("together_ai/x", json!({})).unwrap();
        assert_eq!(it.key.as_deref(), Some("together_api_key"));
        let own = json!({"api_key": "mine"});
        let it = find("openai/gpt-5", own).unwrap();
        assert_eq!(it.key.as_deref(), Some("mine"));
        let it = find("ollama/qwen3", json!({})).unwrap();
        assert_eq!((&*it.url, it.key), ("http://localhost:11434/v1", None));
    }

    #[test]
    fn the_users_server_gets_the_names_it_knows() {
        let at = |model: &str| {
            let it = find(
                model,
                json!({"base_url": "http://lab/v1/", "load_env": false}),
            );
            let it = it.unwrap();
            assert_eq!((&*it.url, it.key), ("http://lab/v1", None));
            (it.provider, it.model)
        };
        let named = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(at("openai/gpt-oss"), named("openai", "gpt-oss"));
        assert_eq!(
            at("meta-llama/Llama-3"),
            named("openai", "meta-llama/Llama-3")
        );
        assert_eq!(at("claude-like"), named("openai", "claude-like"));
        let ollama = json!({"base_url": "http://lab:11434"});
        assert_eq!(find("ollama/a", ollama).unwrap().url, "http://lab:11434/v1");
        // A profile names the provider.
        let hinted = json!({"base_url": "http://lab/v1", "model_hint": "openai/"});
        let it = find("mistral/devstral", hinted).unwrap();
        assert_eq!((&*it.provider, &*it.model), ("openai", "mistral/devstral"));
    }

    #[test]
    fn providers_of_the_config_come_first() {
        let own = json!({"api_key": "k", "providers": [
            {"name": "mine", "base_url": "http://mine/v1/", "auth_header": "x-key"},
            {"name": "other", "base_url": "http://other/v1", "model_prefixes": ["qwen", "o/"]}]});
        let it = find("mine/a/b", own.clone()).unwrap();
        assert_eq!((&*it.model, &*it.url), ("a/b", "http://mine/v1"));
        assert_eq!(it.auth_header.as_deref(), Some("x-key"));
        assert_eq!(find("qwen3", own.clone()).unwrap().model, "qwen3");
        assert_eq!(find("o/qwen3", own).unwrap().model, "qwen3");
    }

    #[test]
    fn what_cannot_be_reached_says_why() {
        let error = |model| format!("{:#}", find(model, json!({})).unwrap_err());
        assert!(error("qwen3").contains("no known provider"));
        assert!(error("bedrock/x").contains("base_url"));
        assert!(error("groq/x").contains("GROQ_API_KEY"));
        assert!(error("claude-cli/opus").contains("Claude Code CLI"));
        let mut it = find("gpt-5", json!({"api_key": "top-secret"})).unwrap();
        it.model = "m".into();
        assert!(!format!("{it:?}").contains("top-secret"));
    }

    #[tokio::test]
    async fn blocked_networks_are_refused_also_behind_a_name() {
        let check = async |url: &str, networks: Value| {
            let value = json!({"base_url": url, "blocked_networks": networks});
            check_network(&find("m", value.clone()).unwrap(), &config(value)).await
        };
        let local = json!(["10.0.0.0/8", "127.0.0.0/8", "::1/128"]);
        for url in [
            "http://127.0.0.1:1/v1",
            "http://localhost:1/v1",
            "http://[::1]:1",
        ] {
            let error = check(url, local.clone()).await.unwrap_err();
            assert!(error.is::<Blocked>(), "{url}: {error}");
        }
        assert!(
            check("http://[::ffff:10.1.2.3]/v1", local.clone())
                .await
                .is_err()
        );
        assert!(check("http://11.0.0.1/v1", local).await.is_ok());
        assert!(
            check("http://11.0.0.1/v1", json!(["0.0.0.0/0"]))
                .await
                .is_err()
        );
        assert!(check("http://11.0.0.1/v1", json!(["lan"])).await.is_err());
    }
}
