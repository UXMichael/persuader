//! Model metadata (context window, output limits, prices) in the LiteLLM
//! `model_prices_and_context_window.json` format.
//!
//! Like aider, the LiteLLM database is downloaded and cached for a day.

use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const MODEL_METADATA_URL: &str = "https://raw.githubusercontent.com/BerriAI/litellm/refs/heads/main/model_prices_and_context_window.json";
const CACHE_FILE: &str = "model_prices_and_context_window.json";
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
pub struct ModelInfo {
    entries: Map<String, Value>,
}

impl ModelInfo {
    pub fn from_value(value: Value) -> Result<Self> {
        let mut info = Self::default();
        info.merge(value)?;
        Ok(info)
    }

    /// Merges `value` into the database; fields of existing entries are overridden.
    pub fn merge(&mut self, value: Value) -> Result<()> {
        let Value::Object(entries) = value else {
            return Err(anyhow!("model metadata must be a JSON object"));
        };
        for (name, entry) in entries {
            if name == "sample_spec" {
                continue;
            }
            let Value::Object(entry) = entry else {
                continue;
            };
            let key = name.to_ascii_lowercase();
            match self.entries.get_mut(&key) {
                Some(Value::Object(existing)) => existing.extend(entry),
                _ => {
                    self.entries.insert(key, Value::Object(entry));
                }
            }
        }
        Ok(())
    }

    pub fn merge_file(&mut self, path: &Path) -> Result<()> {
        let contents = fs::read_to_string(path)
            .with_context(|| format!("could not read model metadata {}", path.display()))?;
        let value: Value = serde_json::from_str(&contents)
            .with_context(|| format!("invalid JSON in model metadata {}", path.display()))?;
        self.merge(value)
            .with_context(|| format!("invalid model metadata {}", path.display()))
    }

    /// Looks up `model`, then the name without its provider prefix and finally
    /// the bare model name (`openai/qwen/qwen3` -> `qwen/qwen3` -> `qwen3`).
    pub fn get(&self, model: &str) -> Option<&Map<String, Value>> {
        let model = model.trim().to_ascii_lowercase();
        let mut candidates = vec![model.as_str()];
        if let Some((_, rest)) = model.split_once('/') {
            candidates.push(rest);
        }
        if let Some((_, last)) = model.rsplit_once('/') {
            candidates.push(last);
        }
        candidates
            .into_iter()
            .find_map(|name| self.entries.get(name).and_then(Value::as_object))
    }

    /// The entry with exactly this name.
    pub fn exact(&self, model: &str) -> Option<&Map<String, Value>> {
        let entry = self.entries.get(&model.trim().to_ascii_lowercase())?;
        entry.as_object()
    }

    /// The entry of `model` that is about `provider`, not about the same model
    /// elsewhere.
    pub fn of_provider(&self, provider: &str, model: &str) -> Option<&Map<String, Value>> {
        let (provider, model) = (provider.to_ascii_lowercase(), model.to_ascii_lowercase());
        let entry = |name: &str| self.entries.get(name).and_then(Value::as_object);
        entry(&format!("{provider}/{model}")).or_else(|| {
            entry(&model).filter(|entry| {
                let of = entry.get("litellm_provider").and_then(Value::as_str);
                of.is_some_and(|of| of == provider)
            })
        })
    }

    pub fn context_window(&self, model: &str) -> Option<usize> {
        let entry = self.get(model)?;
        ["max_input_tokens", "max_tokens"]
            .iter()
            .find_map(|key| entry.get(*key).and_then(token_count))
    }
}

pub fn token_count(value: &Value) -> Option<usize> {
    value
        .as_u64()
        .or_else(|| value.as_f64().map(|value| value as u64))
        .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| *value > 0)
}

pub fn cache_path() -> Option<PathBuf> {
    let config = persuader_config::default_config_path().ok()?;
    Some(config.parent()?.join("caches").join(CACHE_FILE))
}

fn read_cache(path: &Path) -> Option<Value> {
    let contents = fs::read(path).ok()?;
    serde_json::from_slice::<Value>(&contents)
        .ok()
        .filter(Value::is_object)
}

fn cache_is_fresh(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age < CACHE_TTL)
}

async fn download(url: &str) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .context("could not create HTTP client")?;
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("could not download {url}"))?
        .error_for_status()
        .with_context(|| format!("could not download {url}"))?;
    Ok(response.bytes().await?.to_vec())
}

/// Loads the LiteLLM database (cached, refreshed once a day) and returns it.
/// Download failures fall back to a stale cache and are reported as warnings.
pub async fn load_litellm_database(warnings: &mut Vec<String>) -> ModelInfo {
    let cache = cache_path();
    if let Some(path) = cache.as_deref().filter(|path| cache_is_fresh(path))
        && let Some(value) = read_cache(path)
        && let Ok(info) = ModelInfo::from_value(value)
    {
        return info;
    }
    match download(MODEL_METADATA_URL).await {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) if value.is_object() => {
                if let Some(path) = cache.as_deref() {
                    let _ = path.parent().map(fs::create_dir_all);
                    let _ = fs::write(path, &bytes);
                }
                if let Ok(info) = ModelInfo::from_value(value) {
                    return info;
                }
            }
            _ => warnings.push("Downloaded model metadata is not valid JSON.".to_string()),
        },
        Err(error) => warnings.push(format!("Could not refresh model metadata: {error:#}")),
    }
    cache
        .as_deref()
        .and_then(read_cache)
        .and_then(|value| ModelInfo::from_value(value).ok())
        .unwrap_or_default()
}
