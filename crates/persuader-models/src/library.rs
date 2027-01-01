//! `models.json` next to the user config: provider profiles and own models.
//!
//! A profile is a provider with its own address and API key. Its id is the
//! prefix of its models: `work/gpt-5` is the model `gpt-5` of the profile
//! `work`. So one provider can be used with several accounts or servers, and a
//! profile works wherever a model is named.
//!
//! There is one library per user and none per project: a profile decides which
//! server gets which API key, and opening a project must not change that. The
//! file holds the name of an environment variable, never the key itself.

use anyhow::{Context, Result, anyhow};
use persuader_config::{Change, default_config_path, merge_config_files, update_file};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::LlmConfig;
use crate::info::ModelInfo;
use crate::price::catalog_rates;
use crate::providers;

pub const LIBRARY_FILE: &str = "models.json";
/// Runs the Claude Code CLI; the agent's own provider next to those of [`providers`].
pub const CLAUDE_CLI: &str = "claude-cli";
pub(crate) const TOKENS_PER_PRICE: f64 = 1_000_000.0;

/// A provider with its own address and API key.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// Shown instead of the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A provider of [`providers::all`]. `openai` with a `base_url` fits every server
    /// with an OpenAI compatible API.
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The environment variable with the API key; without it the provider's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
}

/// What the user says about a model. It wins over the downloaded metadata.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// Tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// USD per million tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_price: Option<f64>,
    /// USD per million tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_price: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Library {
    /// By id.
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    /// By full model id, `<profile or provider>/<model>`.
    #[serde(default)]
    pub models: BTreeMap<String, Model>,
}

/// Path of the library, next to the user config.
pub fn library_path() -> Result<PathBuf> {
    Ok(default_config_path()?.with_file_name(LIBRARY_FILE))
}

impl Library {
    /// Reads the library at `path`; a missing file is an empty library.
    pub fn load(path: &Path) -> Result<Self> {
        let value = merge_config_files(&[(path.to_path_buf(), false)])?;
        let library: Self = serde_json::from_value(value)
            .with_context(|| format!("invalid model library {}", path.display()))?;
        for (id, profile) in &library.profiles {
            check_profile(id, profile)
                .with_context(|| format!("invalid profile `{id}` in {}", path.display()))?;
        }
        Ok(library)
    }

    /// Reads the user's library.
    pub fn load_user() -> Result<Self> {
        Self::load(&library_path()?)
    }

    /// The profile `model` belongs to, with its id and the profile's own name
    /// of the model.
    pub fn profile_of<'a>(&'a self, model: &'a str) -> Option<(&'a str, &'a Profile, &'a str)> {
        let (id, name) = model.trim().split_once('/')?;
        let (id, profile) = self.profiles.get_key_value(id)?;
        Some((id, profile, name))
    }

    /// Where requests for `model` go: the model id with its provider and the
    /// configuration. Models of no profile keep `base`. From `base` a profile
    /// takes only what does not depend on the provider, so that no key or
    /// header meant for one server reaches another.
    pub fn route(&self, model: &str, base: &LlmConfig) -> Result<(String, LlmConfig)> {
        let Some((id, profile, name)) = self.profile_of(model) else {
            return Ok((model.to_string(), base.clone()));
        };
        Ok((
            format!("{}/{name}", profile.provider),
            profile
                .client_config(base, |name| std::env::var(name).ok())
                .with_context(|| format!("the profile `{id}` cannot be used"))?,
        ))
    }

    /// Adds what the user said about models to the metadata.
    pub fn extend(&self, info: &mut ModelInfo) -> Result<()> {
        let entries = self
            .models
            .iter()
            .map(|(id, model)| (id.clone(), model.metadata()))
            .collect();
        info.merge(Value::Object(entries))
    }
}

impl Profile {
    /// The client configuration of this profile; `variable` reads the environment.
    pub fn client_config(
        &self,
        base: &LlmConfig,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<LlmConfig> {
        let api_key = match &self.api_key_env {
            Some(name) => Some(
                variable(name)
                    .filter(|key| !key.is_empty())
                    .ok_or_else(|| anyhow!("the environment variable {name} is not set"))?,
            ),
            None => None,
        };
        // The provider's own key belongs to the provider, not to another server.
        let load_env = if self.base_url.is_some() {
            Some(false)
        } else {
            None
        };
        Ok(LlmConfig {
            model_hint: Some(format!("{}/", self.provider)),
            api_key,
            load_env,
            base_url: self.base_url.clone(),
            timeout_secs: base.timeout_secs,
            connect_timeout_secs: base.connect_timeout_secs,
            max_retries: base.max_retries,
            max_response_bytes: base.max_response_bytes,
            blocked_networks: base.blocked_networks.clone(),
            temperature: base.temperature,
            max_tokens: base.max_tokens,
            ..Default::default()
        })
    }
}

impl Model {
    /// As an entry of the LiteLLM database, which has prices per token.
    fn metadata(&self) -> Value {
        let mut entry = serde_json::Map::new();
        let mut set = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                entry.insert(key.to_string(), value);
            }
        };
        let price = |price: Option<f64>| price.map(|price| json!(price / TOKENS_PER_PRICE));
        set("max_input_tokens", self.context_window.map(Value::from));
        set("max_output_tokens", self.max_output_tokens.map(Value::from));
        set("input_cost_per_token", price(self.input_price));
        set("output_cost_per_token", price(self.output_price));
        Value::Object(entry)
    }

    /// What the metadata database says about `model` of `provider`. Prices are
    /// taken only from an entry of this provider: the same model costs nothing
    /// on the user's own server.
    pub fn known(info: &ModelInfo, provider: &str, model: &str) -> Self {
        let number = |entry: &serde_json::Map<String, Value>, key: &str| entry.get(key)?.as_u64();
        let id = format!("{provider}/{model}");
        let context_window = info.context_window(&id).map(|size| size as u64);
        let entry = info.of_provider(provider, model);
        let price = |key: &str| entry?.get(key)?.as_f64();
        let mut prices = (
            price("input_cost_per_token"),
            price("output_cost_per_token"),
        );
        if prices == (None, None) {
            prices = catalog_rates(&id).unzip();
        }
        let per_million = |price: f64| round(price * TOKENS_PER_PRICE);
        Self {
            context_window,
            max_output_tokens: entry.and_then(|entry| number(entry, "max_output_tokens")),
            input_price: prices.0.map(per_million),
            output_price: prices.1.map(per_million),
        }
    }

    /// These values, completed with those of `other`.
    pub fn or(&self, other: Self) -> Self {
        Self {
            context_window: self.context_window.or(other.context_window),
            max_output_tokens: self.max_output_tokens.or(other.max_output_tokens),
            input_price: self.input_price.or(other.input_price),
            output_price: self.output_price.or(other.output_price),
        }
    }
}

/// Removes the noise of the conversion from a price per token.
fn round(price: f64) -> f64 {
    (price * 1e6).round() / 1e6
}

/// A value that cannot be saved, with the key it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct Invalid {
    /// `id` or a key of the [`Profile`] or [`Model`].
    pub field: &'static str,
    pub message: String,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Invalid {}

/// An [`Invalid`] unless `valid`.
fn require(
    valid: bool,
    field: &'static str,
    message: impl Into<String>,
) -> std::result::Result<(), Invalid> {
    if valid {
        return Ok(());
    }
    Err(Invalid {
        field,
        message: message.into(),
    })
}

/// Checks what the JSON types do not say. Errors about a value are [`Invalid`].
pub fn check_profile(id: &str, profile: &Profile) -> Result<()> {
    require(
        id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c)),
        "id",
        "Use lowercase letters, digits, `-`, `_` and `.`.",
    )?;
    let is_provider = |name: &str| {
        providers::all()
            .iter()
            .any(|provider| provider.name == name)
    };
    require(
        id != CLAUDE_CLI && !is_provider(id),
        "id",
        format!("`{id}` is the name of a provider, choose another id."),
    )?;
    require(
        is_provider(&profile.provider),
        "provider",
        if profile.provider.is_empty() {
            "Choose a provider.".to_string()
        } else {
            format!("The provider `{}` is unknown.", profile.provider)
        },
    )?;
    if let Some(url) = &profile.base_url {
        require(
            url.starts_with("http://") || url.starts_with("https://"),
            "base_url",
            "The address must start with http:// or https://.",
        )?;
    }
    if let Some(name) = &profile.api_key_env {
        // Also catches a key that was pasted here by mistake.
        require(
            !name.is_empty()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "api_key_env",
            "Enter the name of an environment variable, not the API key itself.",
        )?;
    }
    Ok(())
}

fn check_model(id: &str, model: &Model) -> std::result::Result<(), Invalid> {
    require(
        id.trim() == id && id.split_once('/').is_some_and(|(_, name)| !name.is_empty()),
        "id",
        "Enter the name the provider uses for the model.",
    )?;
    for (field, tokens) in [
        ("context_window", model.context_window),
        ("max_output_tokens", model.max_output_tokens),
    ] {
        require(tokens != Some(0), field, "Must be more than 0.")?;
    }
    for (field, price) in [
        ("input_price", model.input_price),
        ("output_price", model.output_price),
    ] {
        let valid = price.is_none_or(|price| price.is_finite() && price >= 0.0);
        require(valid, field, "Must not be negative.")?;
    }
    Ok(())
}

/// Writes a profile, a new one or in place of the one with this id.
pub fn save_profile(path: &Path, id: &str, profile: &Profile) -> Result<()> {
    check_profile(id, profile)?;
    set(path, "profiles", id, serde_json::to_value(profile)?)
}

/// Deletes a profile and what the user said about its models.
pub fn delete_profile(path: &Path, id: &str) -> Result<()> {
    let prefix = format!("{id}/");
    let models = Library::load(path)?.models;
    let mut changes = vec![remove("profiles", id)];
    changes.extend(
        models
            .keys()
            .filter(|model| model.starts_with(&prefix))
            .map(|model| remove("models", model)),
    );
    update_file(path, &changes).map(|_| ())
}

/// Writes what the user says about a model.
pub fn save_model(path: &Path, id: &str, model: &Model) -> Result<()> {
    check_model(id, model)?;
    set(path, "models", id, serde_json::to_value(model)?)
}

pub fn delete_model(path: &Path, id: &str) -> Result<()> {
    update_file(path, &[remove("models", id)]).map(|_| ())
}

fn set(path: &Path, section: &str, id: &str, value: Value) -> Result<()> {
    // An unreadable file is repaired by its author, not written over.
    Library::load(path)?;
    let path_in_file = vec![section.to_string(), id.to_string()];
    let change = Change::Set {
        path: path_in_file,
        value,
    };
    update_file(path, &[change]).map(|_| ())
}

fn remove(section: &str, id: &str) -> Change {
    Change::Remove {
        path: vec![section.to_string(), id.to_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn profile(provider: &str) -> Profile {
        Profile {
            provider: provider.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_missing_file_is_an_empty_library() {
        let temp = tempfile::tempdir().unwrap();
        let library = Library::load(&temp.path().join(LIBRARY_FILE)).unwrap();
        assert_eq!(library, Library::default());
    }

    #[test]
    fn profiles_and_models_are_changed_without_losing_comments() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(LIBRARY_FILE);
        fs::write(&path, "{\n  // my accounts\n  \"profiles\": {}\n}\n").unwrap();
        let work = Profile {
            name: Some("Work".into()),
            api_key_env: Some("WORK_KEY".into()),
            ..profile("openai")
        };
        save_profile(&path, "work", &work).unwrap();
        save_profile(&path, "lab", &profile("openai")).unwrap();
        let model = Model {
            context_window: Some(1000),
            ..Default::default()
        };
        for id in ["work/a", "lab/a"] {
            save_model(&path, id, &model).unwrap();
        }
        let library = Library::load(&path).unwrap();
        assert_eq!(library.profiles["work"], work);
        assert_eq!(library.models.len(), 2);

        delete_profile(&path, "work").unwrap();
        delete_model(&path, "missing/model").unwrap();
        let library = Library::load(&path).unwrap();
        assert_eq!(library.profiles.keys().collect::<Vec<_>>(), ["lab"]);
        assert_eq!(library.models.keys().collect::<Vec<_>>(), ["lab/a"]);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("// my accounts")
        );
    }

    #[test]
    fn profiles_that_cannot_work_are_refused() {
        let with_key = |name: &str| Profile {
            api_key_env: Some(name.into()),
            ..profile("openai")
        };
        assert!(check_profile("work-2", &with_key("WORK_KEY")).is_ok());
        for id in ["", "Work", "a/b", "openai", CLAUDE_CLI] {
            assert!(check_profile(id, &profile("openai")).is_err(), "{id}");
        }
        assert!(check_profile("work", &profile("nobody")).is_err());
        let error = check_profile("work", &with_key("sk-proj-123")).unwrap_err();
        let invalid = error.downcast_ref::<Invalid>().unwrap();
        assert_eq!(invalid.field, "api_key_env");
        // The message may end up in a log.
        assert!(!invalid.message.contains("sk-proj"));
        let free = Model {
            input_price: Some(0.0),
            ..Default::default()
        };
        assert!(check_model("work/org/x", &free).is_ok());
        assert_eq!(check_model("work/", &free).unwrap_err().field, "id");
        let no_url = Profile {
            base_url: Some("localhost:1234".into()),
            ..profile("openai")
        };
        assert!(check_profile("work", &no_url).is_err());
    }

    #[test]
    fn an_unreadable_library_is_not_written_over() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(LIBRARY_FILE);
        let text = "{ \"profiles\": { \"work\": { \"provider\": \"nobody\" } } }";
        fs::write(&path, text).unwrap();
        assert!(save_profile(&path, "lab", &profile("openai")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn a_profile_takes_no_secrets_of_the_config() {
        let base = LlmConfig {
            api_key: Some("main key".into()),
            base_url: Some("http://main/v1".into()),
            headers: Some([("x-key".to_string(), "secret".to_string())].into()),
            timeout_secs: Some(600),
            ..Default::default()
        };
        let mut library = Library::default();
        library.profiles.insert("work".into(), profile("openai"));
        library.profiles.insert(
            "lab".into(),
            Profile {
                base_url: Some("http://lab/v1".into()),
                ..profile("openai")
            },
        );

        let (model, config) = library.route("work/org/gpt-5", &base).unwrap();
        assert_eq!(model, "openai/org/gpt-5");
        assert_eq!((config.api_key, config.base_url), (None, None));
        assert_eq!((config.headers, config.timeout_secs), (None, Some(600)));
        assert_eq!(config.load_env, None);

        // OPENAI_API_KEY is not meant for another server.
        let (_, config) = library.route("lab/qwen", &base).unwrap();
        assert_eq!(config.base_url.as_deref(), Some("http://lab/v1"));
        assert_eq!(config.load_env, Some(false));

        let (model, config) = library.route("openai/gpt-5", &base).unwrap();
        assert_eq!((model.as_str(), &config), ("openai/gpt-5", &base));
    }

    #[test]
    fn a_missing_key_is_named() {
        let work = Profile {
            api_key_env: Some("WORK_KEY".into()),
            ..profile("openai")
        };
        let base = LlmConfig::default();
        let config = work
            .client_config(&base, |_| Some("secret".into()))
            .unwrap();
        assert_eq!(config.api_key.as_deref(), Some("secret"));
        let error = work.client_config(&base, |_| None).unwrap_err();
        assert!(error.to_string().contains("WORK_KEY"));
    }

    #[test]
    fn own_values_win_and_prices_belong_to_the_provider() {
        let mut info = ModelInfo::from_value(json!({
            "gpt-x": {"litellm_provider": "openai", "max_input_tokens": 1000,
                "input_cost_per_token": 1.25e-6, "output_cost_per_token": 1e-5},
        }))
        .unwrap();
        let known = Model::known(&info, "openai", "gpt-x");
        assert_eq!(known.context_window, Some(1000));
        assert_eq!(
            (known.input_price, known.output_price),
            (Some(1.25), Some(10.0))
        );
        assert_eq!(Model::known(&info, "lemonade", "gpt-x").input_price, None);

        let own = Model {
            context_window: Some(500),
            input_price: Some(2.0),
            ..Default::default()
        };
        let merged = own.or(known);
        assert_eq!(
            (merged.context_window, merged.output_price),
            (Some(500), Some(10.0))
        );

        let library = Library {
            models: [("work/gpt-x".to_string(), own)].into(),
            ..Default::default()
        };
        library.extend(&mut info).unwrap();
        assert_eq!(info.context_window("work/gpt-x"), Some(500));
        assert_eq!(info.context_window("openai/gpt-x"), Some(1000));
    }
}
