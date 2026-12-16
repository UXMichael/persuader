//! Model metadata (context window, output limits, prices) in the LiteLLM
//! `model_prices_and_context_window.json` format.
//!
//! Like aider, the LiteLLM database is downloaded and cached for a day and can
//! be extended or overridden with local `.persuader.model.metadata.json` files.

use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

pub const MODEL_METADATA_URL: &str = "https://raw.githubusercontent.com/BerriAI/litellm/refs/heads/main/model_prices_and_context_window.json";
pub const METADATA_FILE: &str = ".persuader.model.metadata.json";
const CACHE_FILE: &str = "model_prices_and_context_window.json";
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(5);

static MODEL_INFO: OnceLock<ModelInfo> = OnceLock::new();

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

    pub fn context_window(&self, model: &str) -> Option<usize> {
        let entry = self.get(model)?;
        ["max_input_tokens", "max_tokens"]
            .iter()
            .find_map(|key| entry.get(*key).and_then(token_count))
    }
}

fn token_count(value: &Value) -> Option<usize> {
    value
        .as_u64()
        .or_else(|| value.as_f64().map(|value| value as u64))
        .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| *value > 0)
}

/// Installs the process wide metadata database. Only the first call wins.
pub fn init(info: ModelInfo) {
    let _ = MODEL_INFO.set(info);
}

pub fn global() -> Option<&'static ModelInfo> {
    MODEL_INFO.get()
}

pub fn context_window(model: &str) -> Option<usize> {
    global().and_then(|info| info.context_window(model))
}

/// Default local metadata files in increasing priority: home, git root, cwd.
pub fn default_metadata_files(cwd: &Path, git_root: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        paths.push(PathBuf::from(home).join(METADATA_FILE));
    }
    if let Some(root) = git_root {
        paths.push(root.join(METADATA_FILE));
    }
    paths.push(cwd.join(METADATA_FILE));
    let mut unique = Vec::new();
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

pub fn cache_path() -> Option<PathBuf> {
    let config = crate::cli::config::default_config_path().ok()?;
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
    if let Some(path) = cache.as_deref().filter(|path| cache_is_fresh(path)) {
        if let Some(value) = read_cache(path) {
            if let Ok(info) = ModelInfo::from_value(value) {
                return info;
            }
        }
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

/// Loads the LiteLLM database and overlays the default and `explicit` local
/// metadata files (later files win). Download problems are only reported when
/// `verbose` is set; broken local files are always reported.
pub async fn load(
    cwd: &Path,
    git_root: Option<&Path>,
    explicit: Option<&Path>,
    verbose: bool,
) -> (ModelInfo, Vec<String>) {
    let mut download_warnings = Vec::new();
    let mut info = load_litellm_database(&mut download_warnings).await;
    let mut warnings = if verbose {
        download_warnings
    } else {
        Vec::new()
    };
    for path in default_metadata_files(cwd, git_root) {
        if path.is_file() {
            if let Err(error) = info.merge_file(&path) {
                warnings.push(format!("{error:#}"));
            }
        }
    }
    if let Some(path) = explicit {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        };
        if let Err(error) = info.merge_file(&path) {
            warnings.push(format!("{error:#}"));
        }
    }
    (info, warnings)
}

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(3);
const OPENROUTER_API_BASE: &str = "https://openrouter.ai/api/v1";
const CONTEXT_KEYS: &[&str] = &[
    "loaded_context_length",
    "context_length",
    "max_model_len",
    "context_window",
    "max_context_length",
];

/// Model name as the provider knows it, without the LiteLLM provider prefix.
fn provider_model_name(model: &str) -> &str {
    match model.split_once('/') {
        Some((
            "openai" | "ollama" | "ollama_chat" | "lm_studio" | "hosted_vllm" | "openrouter"
            | "llamacpp" | "llama.cpp",
            rest,
        )) => rest,
        _ => model,
    }
}

pub(crate) fn model_matches(id: &str, model: &str) -> bool {
    let id = id.trim().to_ascii_lowercase();
    let model = provider_model_name(model).to_ascii_lowercase();
    let strip_tag = |name: &str| name.strip_suffix(":latest").unwrap_or(name).to_string();
    let base = |name: &str| name.rsplit(['/', '\\']).next().unwrap_or(name).to_string();
    id == model
        || strip_tag(&id) == strip_tag(&model)
        || base(&strip_tag(&id)) == base(&strip_tag(&model))
}

fn context_from_entry(entry: &Value) -> Option<usize> {
    CONTEXT_KEYS
        .iter()
        .find_map(|key| entry.get(*key).and_then(token_count))
        .or_else(|| {
            entry
                .pointer("/top_provider/context_length")
                .and_then(token_count)
        })
}

/// llama.cpp `GET /props`: the context size of a server slot.
pub fn context_from_props(value: &Value) -> Option<usize> {
    value
        .pointer("/default_generation_settings/n_ctx")
        .and_then(token_count)
        .or_else(|| value.get("n_ctx").and_then(token_count))
}

/// Model lists (`/v1/models` of OpenAI compatible servers, LM Studio
/// `/api/v0/models`, Ollama `/api/ps`). A single listed model is assumed to be
/// the served one.
pub fn context_from_model_list(value: &Value, model: &str) -> Option<usize> {
    let entries = value
        .get("data")
        .or_else(|| value.get("models"))
        .unwrap_or(value)
        .as_array()?;
    let id_of = |entry: &Value| -> Vec<String> {
        ["id", "name", "model"]
            .iter()
            .filter_map(|key| entry.get(*key).and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    };
    let entry = entries
        .iter()
        .find(|entry| id_of(entry).iter().any(|id| model_matches(id, model)))
        .or_else(|| (entries.len() == 1).then(|| &entries[0]))?;
    context_from_entry(entry)
}

/// Ollama `POST /api/show`: only an explicitly configured `num_ctx` reflects
/// the runtime context size.
pub fn context_from_ollama_show(value: &Value) -> Option<usize> {
    value
        .get("parameters")
        .and_then(Value::as_str)?
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            (parts.next() == Some("num_ctx"))
                .then(|| parts.next()?.parse::<usize>().ok())
                .flatten()
        })
        .filter(|size| *size > 0)
}

async fn fetch_json(request: reqwest::RequestBuilder) -> Option<Value> {
    let response = request.send().await.ok()?.error_for_status().ok()?;
    response.json::<Value>().await.ok()
}

/// Asks the model provider for the context window of `model`. Supported are
/// llama.cpp (`/props`), OpenAI compatible model lists (vLLM, OpenRouter, ...),
/// LM Studio and Ollama. Returns `None` when the provider does not tell.
pub async fn query_provider_context_window(
    model: &str,
    api_base: Option<&str>,
    api_key: Option<&str>,
) -> Option<usize> {
    let base = match api_base {
        Some(base) => base.trim().trim_end_matches('/').to_string(),
        None if model.starts_with("openrouter/") => OPENROUTER_API_BASE.to_string(),
        None => return None,
    };
    let root = base
        .strip_suffix("/v1")
        .unwrap_or(&base)
        .trim_end_matches('/')
        .to_string();
    let client = reqwest::Client::builder()
        .timeout(PROVIDER_TIMEOUT)
        .build()
        .ok()?;
    let get = |url: String| {
        let request = client.get(url);
        match api_key {
            Some(key) if !key.is_empty() => request.bearer_auth(key),
            _ => request,
        }
    };
    if let Some(size) = fetch_json(get(format!("{root}/props")))
        .await
        .as_ref()
        .and_then(context_from_props)
    {
        return Some(size);
    }
    if let Some(size) = fetch_json(get(format!("{base}/models")))
        .await
        .and_then(|value| context_from_model_list(&value, model))
    {
        return Some(size);
    }
    if model.starts_with("openrouter/") {
        return None;
    }
    for url in [format!("{root}/api/v0/models"), format!("{root}/api/ps")] {
        if let Some(size) = fetch_json(get(url))
            .await
            .and_then(|value| context_from_model_list(&value, model))
        {
            return Some(size);
        }
    }
    let show = client
        .post(format!("{root}/api/show"))
        .json(&serde_json::json!({ "model": provider_model_name(model) }));
    fetch_json(show)
        .await
        .as_ref()
        .and_then(context_from_ollama_show)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_context_windows_reported_by_providers() {
        let props = json!({"default_generation_settings": {"n_ctx": 65536}, "total_slots": 1});
        assert_eq!(context_from_props(&props), Some(65_536));
        assert_eq!(context_from_props(&json!({"n_ctx": 8192})), Some(8192));
        assert_eq!(context_from_props(&json!({"error": "not found"})), None);

        let vllm = json!({"data": [
            {"id": "Qwen/Qwen3-32B", "max_model_len": 32768},
            {"id": "other", "max_model_len": 4096}
        ]});
        assert_eq!(
            context_from_model_list(&vllm, "openai/Qwen/Qwen3-32B"),
            Some(32_768)
        );
        assert_eq!(
            context_from_model_list(&vllm, "hosted_vllm/qwen3-32b"),
            Some(32_768)
        );
        assert_eq!(context_from_model_list(&vllm, "openai/unknown"), None);

        let single =
            json!({"object": "list", "data": [{"id": "model.gguf", "context_length": 16384}]});
        assert_eq!(
            context_from_model_list(&single, "openai/anything"),
            Some(16_384)
        );

        let lm_studio = json!({"data": [{"id": "qwen3", "max_context_length": 131072, "loaded_context_length": 32768}]});
        assert_eq!(
            context_from_model_list(&lm_studio, "lm_studio/qwen3"),
            Some(32_768)
        );

        let ollama_ps = json!({"models": [{"name": "llama3:latest", "context_length": 8192}]});
        assert_eq!(
            context_from_model_list(&ollama_ps, "ollama/llama3"),
            Some(8192)
        );

        let openrouter =
            json!({"data": [{"id": "anthropic/claude-sonnet-4-6", "context_length": 1000000}]});
        assert_eq!(
            context_from_model_list(&openrouter, "openrouter/anthropic/claude-sonnet-4-6"),
            Some(1_000_000)
        );

        let show = json!({"parameters": "stop \"<|eot|>\"\nnum_ctx                        12288"});
        assert_eq!(context_from_ollama_show(&show), Some(12_288));
        assert_eq!(
            context_from_ollama_show(&json!({"parameters": "stop x"})),
            None
        );
    }

    #[tokio::test]
    async fn providers_are_only_queried_with_a_known_base_url() {
        assert_eq!(
            query_provider_context_window("gpt-4o", None, None).await,
            None
        );
    }

    fn database() -> ModelInfo {
        ModelInfo::from_value(json!({
            "sample_spec": {"max_input_tokens": 1},
            "gpt-4o": {"max_input_tokens": 128000, "max_output_tokens": 16384, "litellm_provider": "openai"},
            "deepseek/deepseek-chat": {"max_tokens": 8192, "max_input_tokens": 65536},
            "legacy": {"max_tokens": 4096}
        }))
        .unwrap()
    }

    #[test]
    fn looks_up_with_and_without_provider_prefix() {
        let info = database();
        assert_eq!(info.context_window("gpt-4o"), Some(128_000));
        assert_eq!(info.context_window("openai/gpt-4o"), Some(128_000));
        assert_eq!(info.context_window("DeepSeek/DeepSeek-Chat"), Some(65_536));
        assert_eq!(info.context_window("legacy"), Some(4096));
        assert_eq!(info.context_window("sample_spec"), None);
        assert_eq!(info.context_window("unknown/model"), None);
    }

    #[test]
    fn local_metadata_overrides_and_extends_entries() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(METADATA_FILE);
        fs::write(
            &path,
            r#"{"gpt-4o": {"max_input_tokens": 1000}, "openai/qwen/qwen3-coder-30b": {"max_input_tokens": "65536"}}"#,
        )
        .unwrap();
        let mut info = database();
        info.merge_file(&path).unwrap();
        assert_eq!(info.context_window("gpt-4o"), Some(1000));
        assert_eq!(
            info.get("gpt-4o").unwrap()["max_output_tokens"].as_u64(),
            Some(16_384)
        );
        assert_eq!(
            info.context_window("openai/qwen/qwen3-coder-30b"),
            Some(65_536)
        );
    }

    #[test]
    fn invalid_metadata_reports_the_path() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("broken.json");
        fs::write(&path, "{broken").unwrap();
        let error = ModelInfo::default().merge_file(&path).unwrap_err();
        assert!(format!("{error:#}").contains(&path.display().to_string()));
    }

    #[test]
    fn default_metadata_files_are_ordered_by_priority() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cwd = root.join("sub");
        let paths = default_metadata_files(&cwd, Some(root));
        assert_eq!(paths[paths.len() - 2], root.join(METADATA_FILE));
        assert_eq!(paths[paths.len() - 1], cwd.join(METADATA_FILE));
    }
}
