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
//! embeddings ([`crate::context::embeddings`]) and by shared words
//! ([`crate::context::keywords`]), or only by words when no embedding model is
//! available.
//!
//! The vectors are in the knowledge database (`persuader-knowledge`, cargo
//! feature `lancedb`) in the state directory, one for each memory directory.
//! The files stay the original: the database follows them before each search
//! and can be deleted at any time. Without it the vectors are kept in memory,
//! so the notes are embedded once per session.

use crate::context::embeddings::{self, Embedder};
use crate::context::keywords;
use anyhow::{Context, Result, anyhow, bail};
#[cfg(feature = "lancedb")]
use persuader_knowledge::{Collection, Passage, Reader, Source, Stamp};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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
/// Vectors that versions before 0.13 kept in each memory directory.
const OLD_CACHE_FILE: &str = ".embeddings.json";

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
    /// Why the embedding search or the database was not used, if it failed.
    pub warning: Option<String>,
}

impl SearchResult {
    /// What to tell the user or the model about [`Self::warning`].
    pub fn notice(&self) -> Option<String> {
        let warning = self.warning.as_ref()?;
        Some(if self.semantic {
            format!("Memory search works without its database: {warning}")
        } else {
            format!("Embedding search unavailable, ranked by keywords: {warning}")
        })
    }
}

/// The project and user memory directories. A directory is created when the
/// first note is written to it.
#[derive(Clone, Default)]
pub struct MemoryStore {
    project: Option<PathBuf>,
    user: Option<PathBuf>,
    embedder: Option<Arc<dyn Embedder>>,
    /// Contains one database for each memory directory; `None` keeps the
    /// vectors in memory.
    #[cfg(feature = "lancedb")]
    databases: Option<PathBuf>,
    /// Vectors by hash of the embedded text, used without a database. Locked
    /// during a search, so that agents that search at the same time do not
    /// embed the same notes.
    vectors: Arc<Mutex<HashMap<u64, Vec<f32>>>>,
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
            ..Self::default()
        }
    }

    /// Keeps the vectors of the notes in databases in `dir`.
    #[cfg(feature = "lancedb")]
    pub fn with_databases(mut self, dir: PathBuf) -> Self {
        self.databases = Some(dir);
        self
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
        let store = Self::new(
            Some(persuader_config::project_path(root, PROJECT_DIR)),
            user,
        );
        #[cfg(feature = "lancedb")]
        if let Some(dir) = embeddings::state_dir() {
            return store.with_databases(dir.join("knowledge"));
        }
        store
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
        if query.trim().is_empty() {
            return SearchResult::default();
        }
        let notes = self.notes();
        let mut warning = None;
        if let Some(embedder) = self.embedder.as_deref() {
            match self.semantic_scores(embedder, query, &notes) {
                Ok((scores, no_database)) => {
                    self.remove_old_caches();
                    return SearchResult {
                        hits: rank(notes, scores, limit, f32::MIN),
                        semantic: true,
                        warning: no_database.map(|error| format!("{error:#}")),
                    };
                }
                Err(error) => warning = Some(format!("{error:#}")),
            }
        }
        let scores = notes
            .iter()
            .map(|note| embeddings::keyword_score(query, &note_text(note)))
            .collect();
        SearchResult {
            hits: rank(notes, scores, limit, 0.0),
            semantic: false,
            warning,
        }
    }

    /// How well every note matches `query` in meaning and words, and why the database could
    /// not be used if it failed.
    fn semantic_scores(
        &self,
        embedder: &dyn Embedder,
        query: &str,
        notes: &[Note],
    ) -> Result<(Vec<f32>, Option<anyhow::Error>)> {
        let mut vectors = self.vectors.lock().unwrap_or_else(|p| p.into_inner());
        let words = keywords::words(query);
        // Loads no model when there is nothing to find.
        let query = if notes.is_empty() {
            Vec::new()
        } else {
            embeddings::embed_one(embedder, query)?
        };
        let no_database = match self.database_scores(embedder, &query, &words, notes) {
            Ok(Some(scores)) => return Ok((scores, None)),
            Ok(None) => None,
            Err(error) => Some(error),
        };
        let mut current = HashMap::new();
        let mut scores = Vec::with_capacity(notes.len());
        let texts: Vec<String> = notes.iter().map(note_text).collect();
        let matches = keywords::scores(&words, texts.iter().map(String::as_str));
        for (text, words) in texts.iter().zip(matches) {
            let hash = embeddings::hash64(text);
            let vector = match vectors.remove(&hash).or_else(|| current.remove(&hash)) {
                Some(vector) => vector,
                None => embeddings::embed_one(embedder, text)?,
            };
            let similarity = embeddings::cosine(&query, &vector);
            scores.push(keywords::blend(similarity, words, notes.len()));
            current.insert(hash, vector);
        }
        *vectors = current;
        Ok((scores, no_database))
    }

    #[cfg(not(feature = "lancedb"))]
    fn database_scores(
        &self,
        _: &dyn Embedder,
        _: &[f32],
        _: &[String],
        _: &[Note],
    ) -> Result<Option<Vec<f32>>> {
        Ok(None)
    }

    /// The scores from the databases, after these have followed changes of the
    /// files; also without notes, so that deleted ones are forgotten. `None`
    /// when there are no databases.
    #[cfg(feature = "lancedb")]
    fn database_scores(
        &self,
        embedder: &dyn Embedder,
        query: &[f32],
        words: &[String],
        notes: &[Note],
    ) -> Result<Option<Vec<f32>>> {
        let Some(databases) = &self.databases else {
            return Ok(None);
        };
        let mut scores = vec![0.0; notes.len()];
        for scope in [Scope::Project, Scope::User] {
            let Some(dir) = self.dir(scope) else {
                continue;
            };
            let key = embeddings::hash64(&dir.to_string_lossy());
            let collection = Collection::new(
                databases.join(format!("memory-{}-{key:016x}", scope.name())),
                "notes",
                embedder.id(),
            )?;
            let mut reader = NoteReader {
                embedder,
                notes: HashMap::new(),
            };
            let mut sources = Vec::new();
            for (index, note) in notes.iter().enumerate() {
                if note.scope != scope {
                    continue;
                }
                let Ok(metadata) = fs::metadata(&note.path) else {
                    continue;
                };
                sources.push(Source {
                    path: note.name.clone(),
                    stamp: Stamp::new(metadata.modified().ok(), metadata.len()),
                });
                reader.notes.insert(note.name.clone(), (index, note));
            }
            let passages = collection.sync(&sources, &mut reader)?.passages;
            if passages == 0 {
                continue;
            }
            for found in collection.search(query, words, sources.len(), None)? {
                if let Some((index, _)) = reader.notes.get(&found.path) {
                    scores[*index] = keywords::blend(found.similarity, found.words, passages);
                }
            }
        }
        Ok(Some(scores))
    }

    /// Deletes the vectors that older versions kept beside the notes. Their
    /// `.gitignore` stays, because it may be committed.
    fn remove_old_caches(&self) {
        for dir in [&self.project, &self.user].into_iter().flatten() {
            let _ = fs::remove_file(dir.join(OLD_CACHE_FILE));
        }
    }
}

/// Reads notes for the database, each as one passage.
#[cfg(feature = "lancedb")]
struct NoteReader<'a> {
    embedder: &'a dyn Embedder,
    /// By name, with the position in the list of all notes.
    notes: HashMap<String, (usize, &'a Note)>,
}

#[cfg(feature = "lancedb")]
impl Reader for NoteReader<'_> {
    fn read(&mut self, name: &str) -> Vec<Passage> {
        let Some((_, note)) = self.notes.get(name) else {
            return Vec::new();
        };
        vec![Passage {
            line: 0,
            title: note.description.clone(),
            text: note_text(note),
        }]
    }

    fn embed(&mut self, _: &str, passages: &[Passage]) -> Result<Vec<Vec<f32>>> {
        let texts: Vec<String> = passages.iter().map(|p| p.text.clone()).collect();
        self.embedder.embed(&texts)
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

    fn write_topics(store: &MemoryStore) {
        for (scope, name, description, body) in [
            (
                Scope::Project,
                "tests",
                "Where tests go",
                "Next to the code",
            ),
            (Scope::Project, "release", "How to deploy", "Deploy: make"),
            (Scope::User, "language", "Answer in German", "German"),
        ] {
            store.write(scope, name, description, body).unwrap();
        }
    }

    fn topics() -> Arc<TopicEmbedder> {
        Arc::new(TopicEmbedder {
            calls: Default::default(),
        })
    }

    /// Texts embedded since the last call.
    fn embedded(embedder: &TopicEmbedder) -> usize {
        embedder.calls.lock().unwrap().drain(..).sum()
    }

    /// Searches, changes and removes notes; each text is embedded once.
    fn follows_the_notes(store: &MemoryStore, embedder: &TopicEmbedder) {
        write_topics(store);
        let result = store.search("deploy steps", 2);
        assert!(result.semantic);
        assert_eq!(result.warning, None);
        assert_eq!(result.hits[0].note.name, "release");
        assert_eq!(result.hits.len(), 2);
        // Three notes and the query, then only the query, also in a clone.
        assert_eq!(embedded(embedder), 4);
        assert_eq!(
            store.clone().search("german", 1).hits[0].note.name,
            "language"
        );
        assert_eq!(embedded(embedder), 1);
        store
            .write(Scope::Project, "tests", "Where to deploy", "Deploy deploy")
            .unwrap();
        // Now it is mostly about something else.
        assert!(store.search("test", 3).hits[0].score < 0.5);
        assert_eq!(embedded(embedder), 2);
        store.remove("release", None).unwrap();
        let hits = store.search("deploy", 5).hits;
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].note.name, "tests");
        assert_eq!(embedded(embedder), 1);
    }

    #[test]
    fn search_ranks_by_embeddings_without_a_database() {
        let temp = tempfile::tempdir().unwrap();
        let embedder = topics();
        let store = store(&temp).with_embedder(embedder.clone());
        follows_the_notes(&store, &embedder);
    }

    fn finds_exact_names(store: &MemoryStore) {
        for number in 0..20 {
            let name = format!("deploy-{number}");
            store
                .write(Scope::Project, &name, "How to deploy", "Deploy")
                .unwrap();
        }
        store
            .write(Scope::User, "ports", "Ports of the servers", "Proxy: 13305")
            .unwrap();
        let hits = store.search("what is 13305", 1).hits;
        assert_eq!(hits[0].note.name, "ports");
        assert!(hits[0].score > 0.0);
    }

    #[test]
    fn exact_names_are_found_in_memory() {
        let temp = tempfile::tempdir().unwrap();
        finds_exact_names(&store(&temp).with_embedder(topics()));
    }

    #[cfg(feature = "lancedb")]
    #[test]
    fn exact_names_are_found_in_the_database() {
        let temp = tempfile::tempdir().unwrap();
        let databases = temp.path().join("knowledge");
        let store = store(&temp).with_embedder(topics());
        finds_exact_names(&store.with_databases(databases));
    }

    #[test]
    fn notes_with_the_same_text_are_both_found() {
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp).with_embedder(topics());
        for scope in [Scope::Project, Scope::User] {
            store.write(scope, "tests", "Tests", "Same").unwrap();
        }
        for _ in 0..2 {
            let hits = store.search("test", 5).hits;
            assert_eq!(hits.len(), 2);
            assert!(hits.iter().all(|hit| hit.score > 0.9), "{hits:?}");
        }
    }

    #[test]
    fn the_cache_of_older_versions_is_removed() {
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp).with_embedder(topics());
        write_topics(&store);
        let dir = temp.path().join("project");
        fs::write(dir.join(OLD_CACHE_FILE), "{}").unwrap();
        fs::write(dir.join(".gitignore"), ".embeddings.json\n").unwrap();
        store.search("test", 1);
        assert!(!dir.join(OLD_CACHE_FILE).exists());
        assert!(dir.join(".gitignore").exists());
    }

    #[cfg(feature = "lancedb")]
    #[test]
    fn the_database_follows_the_notes_and_outlives_the_session() {
        let temp = tempfile::tempdir().unwrap();
        let databases = temp.path().join("knowledge");
        let open = |embedder: Arc<TopicEmbedder>| {
            store(&temp)
                .with_embedder(embedder)
                .with_databases(databases.clone())
        };
        let embedder = topics();
        // Nothing to search: neither a model is loaded nor a database created.
        assert!(open(embedder.clone()).search("test", 5).hits.is_empty());
        assert_eq!(embedded(&embedder), 0);
        assert!(!databases.exists());

        follows_the_notes(&open(embedder.clone()), &embedder);
        let store = open(topics());
        assert_eq!(store.search("german", 1).hits[0].note.name, "language");
        assert_eq!(fs::read_dir(&databases).unwrap().count(), 2);

        // The last note is forgotten, too.
        store.remove("tests", None).unwrap();
        store.remove("language", None).unwrap();
        assert!(store.search("german", 5).hits.is_empty());
        for entry in fs::read_dir(&databases).unwrap() {
            let collection = Collection::new(entry.unwrap().path(), "notes", "topics").unwrap();
            assert!(
                collection
                    .search(&[1.0; 3], &[], 5, None)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[cfg(feature = "lancedb")]
    #[test]
    fn search_works_when_the_database_fails() {
        let temp = tempfile::tempdir().unwrap();
        let blocked = temp.path().join("knowledge");
        fs::write(&blocked, "a file, not a directory").unwrap();
        let store = store(&temp).with_embedder(topics()).with_databases(blocked);
        write_topics(&store);
        let result = store.search("deploy", 1);
        assert!(result.semantic);
        assert_eq!(result.hits[0].note.name, "release");
        assert!(result.notice().unwrap().contains("without its database"));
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
