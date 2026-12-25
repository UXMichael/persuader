//! Commands behind the page "Models": the sources of models, the models of a
//! source with their prices, and changes to the library.
//!
//! The library itself (`models.json`) is in the crate `persuader-models`,
//! because the agent sends requests to its profiles. Which models are favorites
//! or hidden is a matter of the app, see [`crate::settings`].

use liter_llm::LlmConfig;
use persuader_models::alias::resolve_model;
use persuader_models::info::{ModelInfo, load_litellm_database};
use persuader_models::library::{self, CLAUDE_CLI, Invalid, Library, Model, Profile};
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::OnceCell;

/// The names `claude --model` knows besides full model names.
const CLAUDE_CLI_MODELS: [&str; 3] = ["sonnet", "opus", "haiku"];

/// The downloaded model metadata, read once.
#[derive(Default)]
pub struct Metadata(OnceCell<ModelInfo>);

impl Metadata {
    async fn get(&self) -> &ModelInfo {
        self.0
            .get_or_init(async || load_litellm_database(&mut Vec::new()).await)
            .await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// The provider in the user config.
    Config,
    /// The user's Claude subscription, through the Claude Code CLI.
    ClaudeCli,
    /// A profile of the library.
    Profile,
}

/// Where models come from. Its id is the prefix of their ids.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    id: String,
    kind: Kind,
    name: String,
    provider: String,
    base_url: Option<String>,
    api_key_env: Option<String>,
    /// Whether the variable `api_key_env` is not set for the app.
    key_missing: bool,
}

#[derive(Debug, Serialize)]
pub struct View {
    path: PathBuf,
    sources: Vec<Source>,
    /// Why the library could not be read.
    error: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Entry {
    id: String,
    /// The provider's own name of the model.
    name: String,
    /// What the user entered.
    own: Option<Model>,
    /// That, completed with what is known about the model.
    values: Model,
}

#[derive(Debug, Serialize)]
pub struct Models {
    models: Vec<Entry>,
    /// Why the provider's list is missing. The user's own entries are there.
    problem: Option<String>,
}

/// Why something was not saved.
#[derive(Debug, Serialize)]
pub struct Refused {
    /// The key of the value that is wrong, if one is.
    field: Option<&'static str>,
    message: String,
}

impl From<String> for Refused {
    fn from(message: String) -> Self {
        Self {
            field: None,
            message,
        }
    }
}

impl From<anyhow::Error> for Refused {
    fn from(error: anyhow::Error) -> Self {
        Self {
            field: error.downcast_ref::<Invalid>().map(|invalid| invalid.field),
            message: message(error),
        }
    }
}

fn message(error: anyhow::Error) -> String {
    format!("{error:#}")
}

#[tauri::command]
pub fn load_library() -> Result<View, String> {
    let path = library::library_path().map_err(message)?;
    let (library, error) = match Library::load(&path) {
        Ok(library) => (library, None),
        Err(error) => (Library::default(), Some(message(error))),
    };
    let config = config_source(&user_config()?, &library);
    let mut sources: Vec<Source> = config.into_iter().map(|(source, _)| source).collect();
    if which::which("claude").is_ok() {
        sources.push(claude_cli());
    }
    sources.extend(library.profiles.iter().map(|(id, profile)| {
        Source {
            id: id.clone(),
            kind: Kind::Profile,
            name: profile.name.clone().unwrap_or_else(|| id.clone()),
            provider: profile.provider.clone(),
            base_url: profile.base_url.clone(),
            api_key_env: profile.api_key_env.clone(),
            key_missing: profile
                .api_key_env
                .as_ref()
                .is_some_and(|name| variable(name).is_none()),
        }
    }));
    Ok(View {
        path,
        sources,
        error,
    })
}

/// Asks the server of a source for its models.
#[tauri::command]
pub async fn library_models(
    metadata: tauri::State<'_, Metadata>,
    source: String,
) -> Result<Models, String> {
    let library = Library::load_user().map_err(message)?;
    let info = metadata.get().await;
    if source == CLAUDE_CLI {
        let names = CLAUDE_CLI_MODELS.map(str::to_string);
        return Ok(Models {
            models: entries(&library, &claude_cli(), names.into(), info),
            problem: None,
        });
    }
    let (source, config) = connection(&library, &user_config()?, &source)?;
    let listed = match config {
        Ok(config) => crate::llm::models(config).await,
        Err(problem) => Err(problem),
    };
    let (names, problem) = match listed {
        Ok(Some(names)) => (names, None),
        Ok(None) => (
            Vec::new(),
            Some("This provider has no list of models.".to_string()),
        ),
        Err(problem) => (Vec::new(), Some(problem)),
    };
    Ok(Models {
        models: entries(&library, &source, names, info),
        problem,
    })
}

/// Writes a profile. `create` refuses an id that is in use.
#[tauri::command]
pub fn save_profile(id: String, profile: Profile, create: bool) -> Result<View, Refused> {
    if create {
        let library = Library::load_user().map_err(message)?;
        let config = config_source(&user_config()?, &library);
        if library.profiles.contains_key(&id) || config.is_some_and(|(source, _)| source.id == id) {
            return Err(Refused {
                field: Some("id"),
                message: format!("`{id}` is in use, choose another id."),
            });
        }
    }
    library::save_profile(&library::library_path()?, &id, &profile)?;
    Ok(load_library()?)
}

/// Deletes a profile with everything the user said about its models.
#[tauri::command]
pub fn delete_profile(
    writing: tauri::State<'_, crate::settings::Writing>,
    id: String,
) -> Result<View, String> {
    let path = library::library_path().map_err(message)?;
    library::delete_profile(&path, &id).map_err(message)?;
    crate::settings::forget_models(&writing, &format!("{id}/"))?;
    load_library()
}

/// Writes what the user says about a model, which adds it if no list has it.
#[tauri::command]
pub fn save_model(id: String, model: Model) -> Result<(), Refused> {
    Ok(library::save_model(&library::library_path()?, &id, &model)?)
}

#[tauri::command]
pub fn delete_model(id: String) -> Result<(), String> {
    let path = library::library_path().map_err(message)?;
    library::delete_model(&path, &id).map_err(message)
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// The user config without the open project's: a project must not decide which
/// server gets the user's API key.
fn user_config() -> Result<Value, String> {
    let path = persuader_config::ensure_default_config().map_err(message)?;
    persuader_config::merge_config_files(&[(path, true)]).map_err(message)
}

fn claude_cli() -> Source {
    Source {
        id: CLAUDE_CLI.to_string(),
        kind: Kind::ClaudeCli,
        name: "Claude Code CLI".to_string(),
        provider: CLAUDE_CLI.to_string(),
        base_url: None,
        api_key_env: None,
        key_missing: false,
    }
}

/// The provider of the user config and how to reach it. `None` if the config
/// names no provider of its own.
fn config_source(config: &Value, library: &Library) -> Option<(Source, LlmConfig)> {
    let text = |value: &Value| {
        let text = value.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    };
    let mut llm: LlmConfig = serde_json::from_value(config["llm"].clone()).unwrap_or_default();
    // The same order as in the agent: variable, option, `llm` object.
    llm.api_key = variable("PERSUADER_API_KEY")
        .or_else(|| text(&config["api-key"]))
        .or(llm.api_key);
    llm.base_url = variable("PERSUADER_API_BASE")
        .or_else(|| text(&config["api-base"]))
        .or(llm.base_url);

    let own = llm.providers.iter().flatten().map(|own| own.name.clone());
    let own: Vec<String> = own.collect();
    let named = [text(&config["model"]), Some(llm.model.clone())];
    let provider = named.into_iter().flatten().find_map(|model| {
        let model = resolve_model(&model);
        let provider = match model.split_once('/') {
            Some((provider, _)) => provider.to_string(),
            // Names without a provider that `resolve_model` leaves are OpenAI's.
            None if model.starts_with("gpt-") || model.starts_with('o') => "openai".to_string(),
            None => return None,
        };
        (provider != CLAUDE_CLI && !library.profiles.contains_key(&provider)).then_some(provider)
    })?;
    let built_in = liter_llm::provider::all_providers().ok()?;
    let label = built_in
        .iter()
        .find(|known| known.name == provider)
        .map(|known| known.display_name.clone().unwrap_or(known.name.clone()));
    let name = label.or_else(|| own.contains(&provider).then(|| provider.clone()))?;
    llm.model = format!("{provider}/");
    let source = Source {
        id: provider.clone(),
        kind: Kind::Config,
        name,
        provider,
        base_url: llm.base_url.clone(),
        api_key_env: None,
        key_missing: false,
    };
    Some((source, llm))
}

/// The source with this id and the configuration to ask it for its models.
#[allow(clippy::type_complexity)]
fn connection(
    library: &Library,
    config: &Value,
    id: &str,
) -> Result<(Source, Result<LlmConfig, String>), String> {
    if let Some(profile) = library.profiles.get(id) {
        let source = Source {
            id: id.to_string(),
            kind: Kind::Profile,
            name: id.to_string(),
            provider: profile.provider.clone(),
            base_url: profile.base_url.clone(),
            api_key_env: profile.api_key_env.clone(),
            key_missing: false,
        };
        let config = profile
            .client_config(&LlmConfig::default(), variable)
            .map_err(message);
        return Ok((source, config));
    }
    config_source(config, library)
        .filter(|(source, _)| source.id == id)
        .map(|(source, config)| (source, Ok(config)))
        .ok_or_else(|| format!("there is no source `{id}`"))
}

/// The listed models and those only the user knows, by name.
fn entries(
    library: &Library,
    source: &Source,
    mut names: Vec<String>,
    info: &ModelInfo,
) -> Vec<Entry> {
    let prefix = format!("{}/", source.id);
    // Only the config's own address says where models without a profile are.
    let config_url = match source.kind {
        Kind::Config => source.base_url.as_deref(),
        _ => None,
    };
    let own = library.models.keys();
    names.extend(own.filter_map(|id| id.strip_prefix(&prefix).map(str::to_string)));
    names.sort_by_key(|name| (name.to_lowercase(), name.clone()));
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let id = format!("{prefix}{name}");
            let own = library.models.get(&id).cloned();
            let mut known = Model::known(info, &source.provider, &name);
            if source.base_url.is_some() {
                // The provider's prices do not apply to another server.
                known.input_price = None;
                known.output_price = None;
            }
            let values = library.described(&id, config_url).or(known);
            Entry {
                id,
                name,
                own,
                values,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn library(value: Value) -> Library {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn the_config_names_a_source_unless_a_profile_or_the_cli_does() {
        let library = library(json!({"profiles": {"work": {"provider": "openai"}}}));
        let id = |config: Value| config_source(&config, &library).map(|(source, _)| source.id);
        assert_eq!(id(json!({"model": "sonnet"})).as_deref(), Some("anthropic"));
        assert_eq!(id(json!({"model": "gpt-4o"})).as_deref(), Some("openai"));
        let local =
            json!({"model": "work/x", "llm": {"model": "lemonade/y", "base_url": "http://a/v1"}});
        assert_eq!(id(local).as_deref(), Some("lemonade"));
        let custom = json!({"llm": {"model": "mine/x", "providers": [
            {"name": "mine", "base_url": "http://a/v1", "model_prefixes": ["mine/"]}]}});
        assert_eq!(id(custom).as_deref(), Some("mine"));
        for model in ["work/x", "claude-cli/opus", "nobody/x", ""] {
            assert_eq!(id(json!({"model": model})), None, "{model}");
        }
    }

    #[test]
    fn own_entries_complete_the_list_and_other_servers_have_no_prices() {
        let library = library(json!({
            "profiles": {"work": {"provider": "openai"}, "lab": {"provider": "openai", "base_url": "http://lab/v1"}},
            "models": {"work/Mine": {"context_window": 5}, "work/gpt-x": {"output_price": 3.0}, "lab/x": {}},
        }));
        let info = ModelInfo::from_value(json!({"gpt-x": {"litellm_provider": "openai",
            "max_input_tokens": 1000, "input_cost_per_token": 1e-6}}))
        .unwrap();
        let rows = |id: &str| {
            let (source, config) = connection(&library, &json!({}), id).unwrap();
            assert!(config.is_ok());
            entries(
                &library,
                &source,
                vec!["gpt-x".into(), "zeta".into()],
                &info,
            )
        };
        let work = rows("work");
        let names: Vec<&str> = work.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["gpt-x", "Mine", "zeta"]);
        assert_eq!(work[0].id, "work/gpt-x");
        let values = &work[0].values;
        assert_eq!(
            (values.input_price, values.output_price),
            (Some(1.0), Some(3.0))
        );
        assert_eq!(work[1].values.context_window, Some(5));

        let lab = rows("lab");
        assert_eq!(lab[0].values.context_window, Some(1000));
        assert_eq!(lab[0].values.input_price, None);
        assert!(connection(&library, &json!({}), "gone").is_err());
    }

    #[test]
    fn a_model_of_the_config_shows_what_was_entered_for_a_profile_of_the_same_server() {
        let library = library(json!({
            "profiles": {"ai": {"provider": "lemonade", "base_url": "http://lab/v1"}},
            "models": {"ai/qwen": {"input_price": 0.4, "output_price": 0.4}},
        }));
        let config = json!({"llm": {"model": "lemonade/qwen", "base_url": "http://lab/v1"}});
        let (source, _) = config_source(&config, &library).unwrap();
        let rows = entries(
            &library,
            &source,
            vec!["qwen".into()],
            &ModelInfo::default(),
        );
        assert_eq!(rows[0].own, None);
        assert_eq!(rows[0].values.input_price, Some(0.4));
    }
}
