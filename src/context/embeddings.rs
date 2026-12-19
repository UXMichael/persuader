//! Local text embeddings for the semantic memory search
//! ([`crate::context::memory::MemoryStore::search`]).
//!
//! The model runs in-process with fastembed (ONNX Runtime), so no embedding
//! server is needed. It is loaded on the first search, not at startup; on
//! first use it is downloaded once from Hugging Face into
//! `~/.persuader/models` (`PERSUADER_STATE_DIR`). Without the `embeddings`
//! cargo feature, or when the model cannot be loaded (offline, unknown
//! name), the search falls back to keyword matching. The same applies on Intel
//! Macs: `ort` has no prebuilt ONNX Runtime for them.
//!
//! Vectors are cached per memory directory in [`CACHE_FILE`], keyed by note
//! name and a hash of its text, together with the model id: a changed note is
//! embedded again, a different model rebuilds the cache. A few hundred notes
//! need no vector database; a linear cosine scan takes microseconds.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
#[cfg(all(
    feature = "embeddings",
    not(all(target_os = "macos", target_arch = "x86_64"))
))]
use std::path::PathBuf;

/// Vector cache in each memory directory (ignored by Git, see [`save_cache`]).
pub const CACHE_FILE: &str = ".embeddings.json";
/// Default model: multilingual (German and English notes), quantized, about
/// 120 MB.
pub const DEFAULT_MODEL: &str = "ParaphraseMLMiniLML12V2Q";

/// Turns texts into vectors. Implementations are blocking; call them from
/// `spawn_blocking`.
pub trait Embedder: Send + Sync {
    /// Identifies model and version; stored with cached vectors.
    fn id(&self) -> &str;
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

/// Directory for downloaded models.
#[cfg(all(
    feature = "embeddings",
    not(all(target_os = "macos", target_arch = "x86_64"))
))]
pub fn models_dir() -> Option<PathBuf> {
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    let state = env("PERSUADER_STATE_DIR").map(PathBuf::from).or_else(|| {
        env("HOME")
            .or_else(|| env("USERPROFILE"))
            .map(|home| PathBuf::from(home).join(".persuader"))
    })?;
    Some(state.join("models"))
}

/// The fastembed model `name` (a fastembed `EmbeddingModel` variant such as
/// `AllMiniLML6V2`, case-insensitive), loaded on first use.
#[cfg(all(
    feature = "embeddings",
    not(all(target_os = "macos", target_arch = "x86_64"))
))]
pub struct FastEmbedder {
    model: fastembed::EmbeddingModel,
    id: String,
    cache_dir: PathBuf,
    inner: std::sync::Mutex<Option<fastembed::TextEmbedding>>,
}

#[cfg(all(
    feature = "embeddings",
    not(all(target_os = "macos", target_arch = "x86_64"))
))]
impl FastEmbedder {
    pub fn new(name: &str, cache_dir: PathBuf) -> Result<Self> {
        let model: fastembed::EmbeddingModel = name
            .trim()
            .parse()
            .map_err(|error: String| anyhow::anyhow!("{error}"))?;
        Ok(Self {
            id: format!("fastembed/{model:?}"),
            model,
            cache_dir,
            inner: std::sync::Mutex::new(None),
        })
    }
}

#[cfg(all(
    feature = "embeddings",
    not(all(target_os = "macos", target_arch = "x86_64"))
))]
impl Embedder for FastEmbedder {
    fn id(&self) -> &str {
        &self.id
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("the embedding model is poisoned"))?;
        if inner.is_none() {
            let options = fastembed::TextInitOptions::new(self.model.clone())
                .with_cache_dir(self.cache_dir.clone())
                // Progress bars would garble the terminal and ACP.
                .with_show_download_progress(false);
            *inner = Some(fastembed::TextEmbedding::try_new(options).with_context(|| {
                format!(
                    "could not load the embedding model {} (downloaded to {} on first use)",
                    self.id,
                    self.cache_dir.display()
                )
            })?);
        }
        let model = inner
            .as_mut()
            .context("the embedding model is not loaded")?;
        Ok(model.embed(texts, None)?)
    }
}

/// Cosine similarity; 0 for vectors of different length or zero vectors.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut norm_a, mut norm_b) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    dot / (norm_a.sqrt() * norm_b.sqrt())
}

/// Stable 64-bit FNV-1a hash of a note's text (the std hasher may change
/// between Rust versions, which would invalidate every cache).
pub fn text_hash(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Cached vectors of one memory directory: note name -> (hash, vector).
pub type Cache = HashMap<String, (String, Vec<f32>)>;

/// Loads the cache of `dir`; empty when missing, unreadable or made with
/// another model.
pub fn load_cache(dir: &Path, model_id: &str) -> Cache {
    let Ok(text) = fs::read_to_string(dir.join(CACHE_FILE)) else {
        return Cache::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Cache::new();
    };
    if value["model"].as_str() != Some(model_id) {
        return Cache::new();
    }
    let Some(notes) = value["notes"].as_object() else {
        return Cache::new();
    };
    notes
        .iter()
        .filter_map(|(name, entry)| {
            let hash = entry["hash"].as_str()?.to_string();
            let vector = entry["vector"]
                .as_array()?
                .iter()
                .map(|x| x.as_f64().map(|x| x as f32))
                .collect::<Option<Vec<f32>>>()?;
            Some((name.clone(), (hash, vector)))
        })
        .collect()
}

/// Writes the cache of `dir`, plus a `.gitignore` for it: vectors are derived
/// data and differ per model, while the notes may be committed.
pub fn save_cache(dir: &Path, model_id: &str, cache: &Cache) -> Result<()> {
    let notes: serde_json::Map<String, Value> = cache
        .iter()
        .map(|(name, (hash, vector))| (name.clone(), json!({"hash": hash, "vector": vector})))
        .collect();
    let text = json!({"model": model_id, "notes": notes}).to_string();
    fs::write(dir.join(CACHE_FILE), text)
        .with_context(|| format!("could not write {}", dir.join(CACHE_FILE).display()))?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        fs::write(&ignore, format!("{CACHE_FILE}\n"))
            .with_context(|| format!("could not write {}", ignore.display()))?;
    }
    Ok(())
}

/// Lowercase words of at least two characters.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect()
}

/// Fallback score: the share of query words that occur in `text` (also as
/// part of a longer word, so "test" finds "tests").
pub fn keyword_score(query: &str, text: &str) -> f32 {
    let query = words(query);
    if query.is_empty() {
        return 0.0;
    }
    let text = words(text);
    let found = query
        .iter()
        .filter(|word| {
            text.iter()
                .any(|candidate| candidate.contains(word.as_str()))
        })
        .count();
    found as f32 / query.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosine_and_hash_are_stable() {
        assert!((cosine(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-6);
        assert_eq!(cosine(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 2.0]), 0.0);
        assert_eq!(text_hash(""), "cbf29ce484222325");
        assert_ne!(text_hash("a"), text_hash("b"));
    }

    #[test]
    fn caches_round_trip_and_are_dropped_for_another_model() {
        let temp = tempfile::tempdir().unwrap();
        let mut cache = Cache::new();
        cache.insert("style".into(), ("abc".into(), vec![0.5, -1.0]));
        save_cache(temp.path(), "model-a", &cache).unwrap();
        assert_eq!(load_cache(temp.path(), "model-a"), cache);
        assert!(load_cache(temp.path(), "model-b").is_empty());
        assert_eq!(
            fs::read_to_string(temp.path().join(".gitignore")).unwrap(),
            ".embeddings.json\n"
        );
    }

    #[test]
    fn keyword_scores_count_matching_query_words() {
        assert_eq!(
            keyword_score("unit tests", "Unit tests live next to the code"),
            1.0
        );
        assert_eq!(keyword_score("test layout", "where tests go"), 0.5);
        assert_eq!(keyword_score("deploy", "tests"), 0.0);
        assert_eq!(keyword_score("?", "anything"), 0.0);
    }

    /// Loads the real default model (downloads it on first run).
    #[cfg(all(
        feature = "embeddings",
        not(all(target_os = "macos", target_arch = "x86_64"))
    ))]
    #[test]
    #[ignore]
    fn live_default_model_ranks_related_text_higher() {
        let dir = tempfile::tempdir().unwrap();
        let embedder =
            FastEmbedder::new(DEFAULT_MODEL, models_dir().unwrap_or(dir.path().into())).unwrap();
        let vectors = embedder
            .embed(&[
                "Wie werden Tests geschrieben?".to_string(),
                "Unit tests live next to the code in mod tests".to_string(),
                "Deploy the release with make".to_string(),
            ])
            .unwrap();
        assert!(cosine(&vectors[0], &vectors[1]) > cosine(&vectors[0], &vectors[2]));
    }
}
