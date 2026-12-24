//! Memory that outlives a session: short notes about a project (conventions,
//! decisions, corrections by the user) or about the user's preferences.
//!
//! Each note is a Markdown file with a one-line description in its front
//! matter:
//!
//! ```text
//! ---
//! description: Tests live next to the code in `mod tests`
//! ---
//! Unit tests go into `#[cfg(test)] mod tests` in the same file; ...
//! ```
//!
//! Project notes live in `.persuader/memory/` at the Git root (so they can be
//! committed and shared), user notes in `memory/` next to the user config file.
//! Every request carries only the index (name and description of each note);
//! the model reads a note with the built-in `memory_read` tool. Notes are
//! written by the user (`/remember`) or by the model with `memory_write`,
//! which always asks for approval: text from tool results must not become a
//! permanent instruction behind the user's back.
//!
//! The index lets the model choose notes by their description. To find
//! notes by meaning (also beyond the [`MAX_INDEX_ENTRIES`] listed ones, and
//! across languages), `memory_search` ranks them by the similarity of local
//! embeddings ([`crate::context::embeddings`]), or by keywords when no
//! embedding model is available.

use crate::context::embeddings::{self, Embedder};
use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Built-in tool that reads a note.
pub const READ_TOOL: &str = "memory_read";
/// Built-in tool that finds notes by meaning.
pub const SEARCH_TOOL: &str = "memory_search";
/// Tool that saves a note; runs only after approval.
pub const WRITE_TOOL: &str = "memory_write";
/// Instruction files at the Git root that are added to the chat as read-only
/// files (`--project-instructions`).
pub const PROJECT_INSTRUCTION_FILES: [&str; 3] = ["AGENTS.md", "CONVENTIONS.md", "CLAUDE.md"];
/// Directory of the project notes, relative to the Git root.
pub const PROJECT_DIR: &str = ".persuader/memory";
/// Most index entries sent with a request; the newest are kept.
const MAX_INDEX_ENTRIES: usize = 200;
/// Longest description shown in the index, in characters.
const MAX_DESCRIPTION_CHARS: usize = 150;
/// Longest note body, in characters; notes are meant to be short.
const MAX_BODY_CHARS: usize = 8_000;

/// Where a note is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Project,
    User,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::User => "user",
        }
    }

    pub fn parse(text: &str) -> Option<Scope> {
        match text.trim().to_ascii_lowercase().as_str() {
            "project" => Some(Scope::Project),
            "user" | "global" => Some(Scope::User),
            _ => None,
        }
    }
}

/// A note as listed in the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub scope: Scope,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// A note found by [`MemoryStore::search`] with its score (cosine
/// similarity, or the share of matching query words).
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub note: Note,
    pub score: f32,
}

/// Result of [`MemoryStore::search`].
#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
    /// Ranked by embeddings (false: by keywords).
    pub semantic: bool,
    /// Why the embedding search was not used, if it failed.
    pub warning: Option<String>,
}

/// The project and user memory directories. A directory is created when the
/// first note is written to it.
#[derive(Clone, Default)]
pub struct MemoryStore {
    project: Option<PathBuf>,
    user: Option<PathBuf>,
    embedder: Option<Arc<dyn Embedder>>,
}

impl std::fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryStore")
            .field("project", &self.project)
            .field("user", &self.user)
            .field(
                "embedder",
                &self.embedder.as_ref().map(|embedder| embedder.id()),
            )
            .finish()
    }
}

impl MemoryStore {
    pub fn new(project: Option<PathBuf>, user: Option<PathBuf>) -> Self {
        Self {
            project,
            user,
            embedder: None,
        }
    }

    /// Ranks [`Self::search`] results with `embedder` instead of keywords.
    pub fn with_embedder(mut self, embedder: Arc<dyn Embedder>) -> Self {
        self.embedder = Some(embedder);
        self
    }

    /// Id of the embedding model, `None` for keyword search.
    pub fn embedder_id(&self) -> Option<&str> {
        self.embedder.as_deref().map(|embedder| embedder.id())
    }

    /// Project notes under `root` (or its main checkout, see
    /// [`persuader_config::project_path`]), user notes next to the user config file.
    pub fn for_project(root: &Path) -> Self {
        let user = crate::cli::config::default_config_path()
            .ok()
            .and_then(|config| config.parent().map(|dir| dir.join("memory")));
        Self::new(
            Some(persuader_config::project_path(root, PROJECT_DIR)),
            user,
        )
    }

    fn dir(&self, scope: Scope) -> Option<&Path> {
        match scope {
            Scope::Project => self.project.as_deref(),
            Scope::User => self.user.as_deref(),
        }
    }

    /// All notes, project notes first, each scope sorted by name.
    pub fn notes(&self) -> Vec<Note> {
        let mut notes = Vec::new();
        for scope in [Scope::Project, Scope::User] {
            let Some(dir) = self.dir(scope) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut scoped: Vec<Note> = entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
                .filter_map(|path| {
                    let name = path.file_stem()?.to_string_lossy().into_owned();
                    let text = fs::read_to_string(&path).ok()?;
                    let (description, _) = parse_note(&text);
                    Some(Note {
                        scope,
                        name,
                        description,
                        path,
                    })
                })
                .collect();
            scoped.sort_by(|a, b| a.name.cmp(&b.name));
            notes.extend(scoped);
        }
        notes
    }

    /// The index for the model: one line per note, empty without notes.
    pub fn index(&self) -> String {
        let notes = self.notes();
        let skipped = notes.len().saturating_sub(MAX_INDEX_ENTRIES);
        let mut lines: Vec<String> = notes
            .iter()
            .take(MAX_INDEX_ENTRIES)
            .map(|note| {
                format!(
                    "- {} ({}): {}",
                    note.name,
                    note.scope.name(),
                    shorten(&note.description, MAX_DESCRIPTION_CHARS)
                )
            })
            .collect();
        if skipped > 0 {
            lines.push(format!(
                "- ... {skipped} more note(s) not listed; find them with `{SEARCH_TOOL}`"
            ));
        }
        lines.join("\n")
    }

    /// The note `name`. A file made by hand may have a name that is no slug.
    fn find(&self, name: &str, scope: Option<Scope>) -> Option<Note> {
        let mut notes = self.notes();
        notes.retain(|note| scope.is_none_or(|scope| scope == note.scope));
        let slug = slug(name);
        let index = notes
            .iter()
            .position(|note| note.name == name)
            .or_else(|| notes.iter().position(|note| note.name == slug))?;
        Some(notes.swap_remove(index))
    }

    /// The text of the note `name`; project notes win over user notes.
    pub fn read(&self, name: &str, scope: Option<Scope>) -> Result<String> {
        let note = self.find(name, scope).ok_or_else(|| {
            let names: Vec<String> = self.notes().into_iter().map(|note| note.name).collect();
            anyhow!(
                "no memory note `{}`; available: {}",
                slug(name),
                if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                }
            )
        })?;
        fs::read_to_string(&note.path)
            .with_context(|| format!("could not read {}", note.path.display()))
    }

    /// Saves (or replaces) a note and returns its path.
    pub fn write(
        &self,
        scope: Scope,
        name: &str,
        description: &str,
        body: &str,
    ) -> Result<PathBuf> {
        let name = slug(name);
        if name.is_empty() {
            bail!("the note needs a name");
        }
        let description = single_line(description);
        if description.is_empty() {
            bail!("the note needs a description");
        }
        let body = body.trim();
        if body.chars().count() > MAX_BODY_CHARS {
            bail!("the note is longer than {MAX_BODY_CHARS} characters; keep notes short");
        }
        let dir = self
            .dir(scope)
            .ok_or_else(|| anyhow!("there is no {} memory directory", scope.name()))?;
        fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
        let path = dir.join(format!("{name}.md"));
        let text = format!("---\ndescription: {description}\n---\n{body}\n");
        fs::write(&path, text).with_context(|| format!("could not write {}", path.display()))?;
        Ok(path)
    }

    /// Deletes the note `name` and returns its path.
    pub fn remove(&self, name: &str, scope: Option<Scope>) -> Result<PathBuf> {
        let note = self
            .find(name, scope)
            .ok_or_else(|| anyhow!("no memory note `{}`", slug(name)))?;
        fs::remove_file(&note.path)
            .with_context(|| format!("could not delete {}", note.path.display()))?;
        Ok(note.path)
    }
}

impl MemoryStore {
    /// The `limit` notes that best match `query`. Blocking: the first call
    /// loads the embedding model, new or changed notes are embedded.
    pub fn search(&self, query: &str, limit: usize) -> SearchResult {
        let notes = self.notes();
        if notes.is_empty() || query.trim().is_empty() {
            return SearchResult::default();
        }
        let texts: Vec<String> = notes.iter().map(note_text).collect();
        let mut warning = None;
        if let Some(embedder) = &self.embedder {
            match self.semantic_scores(embedder.as_ref(), query, &notes, &texts) {
                Ok(scores) => {
                    return SearchResult {
                        hits: rank(notes, scores, limit, f32::MIN),
                        semantic: true,
                        warning: None,
                    };
                }
                Err(error) => warning = Some(format!("{error:#}")),
            }
        }
        let scores = texts
            .iter()
            .map(|text| embeddings::keyword_score(query, text))
            .collect();
        SearchResult {
            hits: rank(notes, scores, limit, 0.0),
            semantic: false,
            warning,
        }
    }

    /// Cosine similarity of every note to `query`, using and updating the
    /// vector caches of the memory directories.
    fn semantic_scores(
        &self,
        embedder: &dyn Embedder,
        query: &str,
        notes: &[Note],
        texts: &[String],
    ) -> Result<Vec<f32>> {
        let model = embedder.id().to_string();
        let mut caches: Vec<(Scope, embeddings::Cache)> = [Scope::Project, Scope::User]
            .into_iter()
            .map(|scope| {
                let cache = self
                    .dir(scope)
                    .map(|dir| embeddings::load_cache(dir, &model))
                    .unwrap_or_default();
                (scope, cache)
            })
            .collect();
        let hashes: Vec<String> = texts
            .iter()
            .map(|text| embeddings::text_hash(text))
            .collect();
        let cached = |caches: &[(Scope, embeddings::Cache)], index: usize| {
            let note = &notes[index];
            caches
                .iter()
                .find(|(scope, _)| *scope == note.scope)
                .and_then(|(_, cache)| cache.get(&note.name))
                .filter(|(hash, _)| *hash == hashes[index])
                .map(|(_, vector)| vector.clone())
        };
        let missing: Vec<usize> = (0..notes.len())
            .filter(|index| cached(&caches, *index).is_none())
            .collect();
        let mut batch: Vec<String> = missing.iter().map(|index| texts[*index].clone()).collect();
        batch.push(query.to_string());
        let mut vectors = embedder.embed(&batch)?;
        let query_vector = vectors
            .pop()
            .context("the embedding model returned no vector")?;
        if vectors.len() != missing.len() {
            bail!(
                "the embedding model returned {} vectors for {} texts",
                vectors.len(),
                missing.len()
            );
        }
        let mut fresh: Vec<Option<Vec<f32>>> = vec![None; notes.len()];
        for (index, vector) in missing.iter().zip(vectors) {
            fresh[*index] = Some(vector);
        }
        let mut scores = Vec::with_capacity(notes.len());
        let mut current: Vec<(Scope, embeddings::Cache)> = caches
            .iter()
            .map(|(scope, _)| (*scope, embeddings::Cache::new()))
            .collect();
        for (index, note) in notes.iter().enumerate() {
            let vector = match fresh[index].take() {
                Some(vector) => vector,
                None => cached(&caches, index).unwrap_or_default(),
            };
            scores.push(embeddings::cosine(&query_vector, &vector));
            if let Some((_, cache)) = current.iter_mut().find(|(scope, _)| *scope == note.scope) {
                cache.insert(note.name.clone(), (hashes[index].clone(), vector));
            }
        }
        // Save only what changed (new, edited or removed notes); a cache that
        // cannot be written costs only time on the next search.
        for ((scope, old), (_, new)) in caches.iter_mut().zip(&current) {
            if old != new
                && let Some(dir) = self.dir(*scope).filter(|dir| dir.is_dir())
            {
                let _ = embeddings::save_cache(dir, &model, new);
            }
        }
        Ok(scores)
    }
}

/// The text that is embedded for a note: name, description and body.
fn note_text(note: &Note) -> String {
    let body = fs::read_to_string(&note.path)
        .map(|text| parse_note(&text).1)
        .unwrap_or_default();
    format!(
        "{}: {}\n{}",
        note.name.replace('-', " "),
        note.description,
        body
    )
}

/// The `limit` best notes with a score above `min`, best first.
fn rank(notes: Vec<Note>, scores: Vec<f32>, limit: usize, min: f32) -> Vec<SearchHit> {
    let mut hits: Vec<SearchHit> = notes
        .into_iter()
        .zip(scores)
        .filter(|(_, score)| *score > min)
        .map(|(note, score)| SearchHit { note, score })
        .collect();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(limit);
    hits
}

/// Splits a note into its description and body. Without front matter the
/// first non-empty line is the description.
pub fn parse_note(text: &str) -> (String, String) {
    let text = text.replace("\r\n", "\n");
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---")
    {
        let description = rest[..end]
            .lines()
            .find_map(|line| line.strip_prefix("description:"))
            .map(single_line)
            .unwrap_or_default();
        let body = rest[end + 4..].trim_start_matches('-').trim().to_string();
        if !description.is_empty() {
            return (description, body);
        }
        return (first_line(&body), body);
    }
    (first_line(&text), text.trim().to_string())
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string()
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_string(),
    }
}

/// A file name for a note: lowercase ASCII letters, digits and dashes.
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for character in name.trim().chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    slug.chars()
        .take(60)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string()
}

/// A note name from free text (`/remember`): its first words.
pub fn name_from_text(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().take(6).collect();
    slug(&words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(temp: &tempfile::TempDir) -> MemoryStore {
        MemoryStore::new(
            Some(temp.path().join("project")),
            Some(temp.path().join("user")),
        )
    }

    #[test]
    fn notes_are_written_listed_read_and_removed() {
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp);
        assert_eq!(store.index(), "");
        let path = store
            .write(
                Scope::Project,
                "Test Layout",
                "Tests live\nnext to the code",
                "Use `#[cfg(test)] mod tests`.",
            )
            .unwrap();
        assert_eq!(path, temp.path().join("project").join("test-layout.md"));
        store
            .write(Scope::User, "language", "Answer in German", "Always.")
            .unwrap();

        assert_eq!(
            store.index(),
            "- test-layout (project): Tests live next to the code\n- language (user): Answer in German"
        );
        let text = store.read("test layout", None).unwrap();
        assert!(text.contains("Use `#[cfg(test)] mod tests`."));
        assert!(store.read("language", Some(Scope::Project)).is_err());
        let error = store.read("missing", None).unwrap_err().to_string();
        assert!(error.contains("test-layout, language"), "{error}");

        // Writing the same name replaces the note.
        store
            .write(Scope::Project, "test-layout", "Tests in tests.rs", "x")
            .unwrap();
        assert!(store.index().contains("Tests in tests.rs"));
        store.remove("test-layout", None).unwrap();
        assert_eq!(store.index(), "- language (user): Answer in German");
    }

    #[test]
    fn invalid_notes_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp);
        assert!(store.write(Scope::Project, "///", "d", "b").is_err());
        assert!(store.write(Scope::Project, "name", " ", "b").is_err());
        let long = "x".repeat(MAX_BODY_CHARS + 1);
        assert!(store.write(Scope::Project, "name", "d", &long).is_err());
        assert!(
            MemoryStore::new(None, None)
                .write(Scope::User, "name", "d", "b")
                .is_err()
        );
    }

    #[test]
    fn hand_written_notes_without_front_matter_use_their_first_line() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("project");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("deploy.md"),
            "\r\n# Deploy with make release\r\nDetails",
        )
        .unwrap();
        fs::write(dir.join("ignored.txt"), "not a note").unwrap();
        assert_eq!(
            store(&temp).index(),
            "- deploy (project): Deploy with make release"
        );
    }

    /// Embeds by counting a few topic words, enough to rank notes.
    struct TopicEmbedder {
        calls: std::sync::Mutex<Vec<usize>>,
    }

    impl Embedder for TopicEmbedder {
        fn id(&self) -> &str {
            "topics"
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            self.calls.lock().unwrap().push(texts.len());
            Ok(texts
                .iter()
                .map(|text| {
                    let text = text.to_lowercase();
                    ["test", "deploy", "german"]
                        .iter()
                        .map(|topic| text.matches(topic).count() as f32)
                        .collect()
                })
                .collect())
        }
    }

    struct BrokenEmbedder;

    impl Embedder for BrokenEmbedder {
        fn id(&self) -> &str {
            "broken"
        }

        fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
            bail!("model not downloaded")
        }
    }

    #[test]
    fn search_ranks_by_embeddings_and_caches_the_vectors() {
        let temp = tempfile::tempdir().unwrap();
        let embedder = Arc::new(TopicEmbedder {
            calls: Default::default(),
        });
        let store = store(&temp).with_embedder(embedder.clone());
        store
            .write(
                Scope::Project,
                "tests",
                "Where tests go",
                "Tests next to the code",
            )
            .unwrap();
        store
            .write(
                Scope::Project,
                "release",
                "How to deploy",
                "Deploy with make",
            )
            .unwrap();
        store
            .write(Scope::User, "language", "Answer in German", "German")
            .unwrap();

        let result = store.search("deploy steps", 2);
        assert!(result.semantic && result.warning.is_none());
        assert_eq!(result.hits[0].note.name, "release");
        assert_eq!(result.hits.len(), 2);
        // Three notes plus the query, then only the query: vectors are cached.
        store.search("tests", 1);
        assert_eq!(*embedder.calls.lock().unwrap(), vec![4, 1]);
        assert!(
            temp.path()
                .join("project")
                .join(embeddings::CACHE_FILE)
                .is_file()
        );
        assert!(
            temp.path()
                .join("user")
                .join(embeddings::CACHE_FILE)
                .is_file()
        );
        // A changed note is embedded again; the cache file is not a note.
        store
            .write(
                Scope::Project,
                "tests",
                "Where tests go",
                "Tests in tests.rs",
            )
            .unwrap();
        assert_eq!(store.search("tests", 1).hits[0].note.name, "tests");
        assert_eq!(embedder.calls.lock().unwrap()[2], 2);
        assert_eq!(store.notes().len(), 3);
    }

    #[test]
    fn search_falls_back_to_keywords() {
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp).with_embedder(Arc::new(BrokenEmbedder));
        store
            .write(
                Scope::Project,
                "tests",
                "Where tests go",
                "Next to the code",
            )
            .unwrap();
        store
            .write(Scope::Project, "release", "How to deploy", "make release")
            .unwrap();
        let result = store.search("deploy", 5);
        assert!(!result.semantic);
        assert!(result.warning.unwrap().contains("model not downloaded"));
        assert_eq!(result.hits.len(), 1);
        assert_eq!(result.hits[0].note.name, "release");
        assert!(store.search("", 5).hits.is_empty());
    }

    #[test]
    fn slugs_are_file_name_safe() {
        assert_eq!(slug("  Use Rust 2024 edition!  "), "use-rust-2024-edition");
        assert_eq!(slug("../etc/passwd"), "etc-passwd");
        assert_eq!(slug("Ünïcode"), "n-code");
        assert_eq!(
            name_from_text("Never use unwrap outside of tests please, thanks"),
            "never-use-unwrap-outside-of-tests"
        );
    }
}
