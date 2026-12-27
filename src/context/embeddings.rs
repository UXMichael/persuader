//! Local text embeddings for the semantic memory search
//! ([`crate::context::memory::MemoryStore::search`]) and the search over code
//! and documents ([`crate::context::rag`]).
//!
//! The model runs in-process with fastembed (ONNX Runtime), so no embedding
//! server is needed. It is loaded on the first search, not at startup; on
//! first use it is downloaded once from Hugging Face into
//! `~/.persuader/models` (`PERSUADER_STATE_DIR`). Without the `embeddings`
//! cargo feature, or when the model cannot be loaded (offline, unknown
//! name), the search falls back to keyword matching.

use anyhow::{Context, Result};
#[cfg(feature = "embeddings")]
use std::path::PathBuf;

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

/// The vector of a single text.
pub fn embed_one(embedder: &dyn Embedder, text: &str) -> Result<Vec<f32>> {
    embedder
        .embed(&[text.to_string()])?
        .pop()
        .context("the embedding model returned no vector")
}

pub use persuader_config::state_dir;

/// Directory for downloaded models.
#[cfg(feature = "embeddings")]
pub fn models_dir() -> Option<PathBuf> {
    Some(state_dir()?.join("models"))
}

/// The fastembed model `name` (a fastembed `EmbeddingModel` variant such as
/// `AllMiniLML6V2`, case-insensitive), loaded on first use.
#[cfg(feature = "embeddings")]
pub struct FastEmbedder {
    model: fastembed::EmbeddingModel,
    id: String,
    cache_dir: PathBuf,
    inner: std::sync::Mutex<Option<fastembed::TextEmbedding>>,
}

#[cfg(feature = "embeddings")]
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

#[cfg(feature = "embeddings")]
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

/// Stable 64-bit FNV-1a hash (the std hasher may change between Rust versions,
/// which would invalidate every cache and the names of the databases).
pub fn hash64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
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
        assert_eq!(hash64(""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(hash64("a"), hash64("b"));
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
    #[cfg(feature = "embeddings")]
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
