//! Semantic search over the repository and the user's documents (a minimal RAG).
//!
//! The repo map ranks definitions by the names a message mentions, so a question such as "where
//! is the retry logic?" finds nothing unless it names the identifier, and documentation is not
//! seen at all. This index closes that gap with the local embedding model of the memory search
//! ([`crate::context::embeddings`]):
//!
//! - **Code**: one chunk per definition the repo map extracts (signature plus the comment above
//!   it), and one for a file's leading doc comment.
//! - **Repository docs**: tracked Markdown and text files, split into sections at headings.
//! - **Documents** the user adds: project documents in [`PROJECT_DOCS_DIR`] at the Git root and
//!   global documents in [`USER_DOCS_DIR`] next to the user config file (`/docs add`), shared by
//!   all projects. Text formats, and PDF with the `pdf` feature.
//!
//! In team mode every agent has documents of its own in addition ([`RagIndex::for_agent`]), in
//! `team/<agent>/docs/` next to the shared directories. Its index searches these and passes the
//! rest on to the shared index, so that the code is embedded only once.
//!
//! The subfolders of the documents directories are knowledge areas ([`crate::context::areas`]). An
//! agent that names its areas finds the shared documents only there.
//!
//! Every user turn is searched once ([`crate::coders::Coder`]): code hits personalize the repo map
//! (their files and names rank higher), document hits are added as excerpts within a token
//! budget. Small local models get the relevant context without having to call a tool; stronger
//! models can search further with the built-in [`SEARCH_TOOL`].
//!
//! The documents are in the knowledge database (`persuader-knowledge`, cargo feature `lancedb`), one
//! for the global documents and one per project, in the state directory. It holds their text and
//! vectors, so that a document is read and embedded once: not after every start, and not for every
//! project. The files stay the original, and the database follows them before each search.
//!
//! Chunks of the repository are cached per file (modification time and size), their vectors per
//! chunk text in one cache file per project, and compared one by one. Documents take the same way
//! when there is no database: without the feature, or when it fails.
//!
//! Hits are ranked by the similarity of the vectors together with the words they share with the
//! query ([`crate::context::keywords`]), so that names and numbers are found, too. Without an
//! embedding model only words count.

use crate::context::areas::{self, Areas};
use crate::context::embeddings::{self, Embedder};
use crate::context::keywords;
use crate::repo::map;
use crate::utils::{estimate_tokens, model_path};
use anyhow::{Context, Result, bail};
#[cfg(feature = "lancedb")]
use persuader_knowledge::{Collection, Passage};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Built-in tool that searches the index.
pub const SEARCH_TOOL: &str = "semantic_search";
/// Directory of the project documents, relative to the Git root.
pub const PROJECT_DOCS_DIR: &str = ".persuader/docs";
/// Directory of the global documents, next to the user config file.
pub const USER_DOCS_DIR: &str = "docs";
/// Directory with the documents of the team's agents, next to the shared ones.
const TEAM_DIR: &str = "team";
/// Text document formats (by extension).
pub const TEXT_EXTENSIONS: &[&str] = &[
    "md", "markdown", "mdx", "txt", "text", "rst", "adoc", "asciidoc", "org", "tex",
];
/// Longest chunk of a document, in characters.
const MAX_CHUNK_CHARS: usize = 1_200;
/// Most chunks taken from one file.
const MAX_CHUNKS_PER_FILE: usize = 500;
/// Most chunks in the index; files beyond it are left out.
const MAX_CHUNKS: usize = 50_000;
/// Files larger than this are skipped (documents: 20 MB, so manuals in PDF fit).
const MAX_SOURCE_BYTES: u64 = 512 * 1024;
const MAX_DOCUMENT_BYTES: u64 = 20 * 1024 * 1024;
/// Most comment lines above a definition taken into its chunk.
const MAX_COMMENT_LINES: usize = 12;
/// Texts embedded per model call.
const EMBED_BATCH: usize = 64;
/// Lowest score of a hit used automatically (semantic, keyword).
const MIN_SEMANTIC_SCORE: f32 = 0.35;
const MIN_KEYWORD_SCORE: f32 = 0.6;
/// Code hits that personalize the repo map per turn.
const TURN_CODE_HITS: usize = 6;
/// Candidates considered for the excerpts of a turn.
const TURN_DOC_HITS: usize = 12;
const CACHE_MAGIC: &[u8; 8] = b"PRAG\x00\x00\x00\x01";

/// Where a chunk comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Code,
    /// A Markdown or text file in the repository.
    RepoDoc,
    /// A project document (`.persuader/docs/`).
    ProjectDoc,
    /// A global document (`docs/` next to the user config).
    UserDoc,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Code => "code",
            Source::RepoDoc => "repository doc",
            Source::ProjectDoc => "project document",
            Source::UserDoc => "global document",
        }
    }

    pub fn is_doc(self) -> bool {
        self != Source::Code
    }
}

/// Which chunks a search considers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Code,
    Docs,
}

impl Filter {
    pub fn parse(text: &str) -> Option<Filter> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "all" => Some(Filter::All),
            "code" => Some(Filter::Code),
            "docs" | "doc" | "documents" | "documentation" => Some(Filter::Docs),
            _ => None,
        }
    }

    fn accepts(self, source: Source) -> bool {
        match self {
            Filter::All => true,
            Filter::Code => source == Source::Code,
            Filter::Docs => source.is_doc(),
        }
    }
}

/// A piece of text in the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub source: Source,
    /// Path relative to the project root, or to its documents directory (`docs/...` for global
    /// documents, `.persuader/docs/...` for project documents), with `/` separators.
    pub path: String,
    /// 1-based first line (0 for documents without lines, such as PDF pages).
    pub line: usize,
    /// Heading path of a document section, or `kind name` of a definition.
    pub title: String,
    /// Name of the definition (code only), used to personalize the repo map.
    pub name: Option<String>,
    pub text: String,
}

impl Chunk {
    /// The text that is embedded.
    fn embed_text(&self) -> String {
        embed_text(&self.path, &self.title, &self.text)
    }

    /// `path:line` (just the path without a line).
    pub fn location(&self) -> String {
        if self.line > 0 {
            format!("{}:{}", self.path, self.line)
        } else {
            self.path.clone()
        }
    }
}

fn embed_text(path: &str, title: &str, text: &str) -> String {
    format!("{path} | {title}\n{text}")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub chunk: Chunk,
    pub score: f32,
}

#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// Ranked by embeddings (false: by keywords).
    pub semantic: bool,
    /// Why the embedding search or the database was not used, if it failed.
    pub warning: Option<String>,
    /// Chunks that were embedded for this search (new or changed text).
    pub embedded: usize,
    /// Chunks in the index.
    pub chunks: usize,
}

impl SearchResult {
    /// What to tell the user or the model about [`Self::warning`].
    pub fn notice(&self) -> Option<String> {
        let warning = self.warning.as_ref()?;
        Some(if self.semantic {
            format!("The search works without the database of the documents: {warning}")
        } else {
            format!("The semantic search ranks by keywords: {warning}")
        })
    }

    /// Hits good enough to be used without the model asking for them.
    fn confident(&self) -> impl Iterator<Item = &Hit> {
        let min = if self.semantic {
            MIN_SEMANTIC_SCORE
        } else {
            MIN_KEYWORD_SCORE
        };
        self.hits.iter().filter(move |hit| hit.score >= min)
    }
}

/// What the search of a user turn adds to the request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnContext {
    /// Paths and definition names that rank higher in the repo map.
    pub mentioned: HashSet<String>,
    /// Document excerpts (empty when none matched).
    pub excerpts: String,
}

/// A document file in one of the documents directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub source: Source,
    /// Path relative to its documents directory.
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
}

type Stamp = (Option<SystemTime>, u64);

#[derive(Default)]
struct State {
    /// Chunks per absolute file path, with the stamp they were read at.
    files: HashMap<PathBuf, (Stamp, Arc<Vec<Chunk>>)>,
    /// Vectors by hash of the embedded text.
    vectors: HashMap<u64, Vec<f32>>,
    /// The vector cache was read (or there is none).
    loaded: bool,
    /// Repository files of the last [`RagIndex::set_files`].
    repo_files: Vec<PathBuf>,
}

/// The shared index below that of an agent.
struct Shared {
    index: Arc<RagIndex>,
    /// The shared documents the agent finds.
    docs: Areas,
    /// The areas of the agent profile, which limit them further.
    profile: Areas,
}

/// Where the documents are in the database.
#[cfg(feature = "lancedb")]
#[derive(Clone)]
struct Database {
    /// Contains one database for each documents directory.
    dir: PathBuf,
    /// `docs`, or that of an agent.
    collection: String,
}

/// The search index of one project, or of an agent in it.
pub struct RagIndex {
    root: PathBuf,
    /// Set for the index of an agent, whose directories hold only its own documents.
    shared: Option<Shared>,
    /// How the paths of the documents are shown (project, global).
    shown_dirs: [String; 2],
    project_docs: Option<PathBuf>,
    user_docs: Option<PathBuf>,
    /// Vector cache file; `None` keeps vectors in memory only.
    cache_file: Option<PathBuf>,
    embedder: Option<Arc<dyn Embedder>>,
    /// `None` keeps the documents in memory and their vectors in the cache file.
    #[cfg(feature = "lancedb")]
    database: Option<Database>,
    /// Held while the database follows the files, so that agents that search at the same time
    /// do not embed the same documents.
    #[cfg(feature = "lancedb")]
    syncing: Mutex<()>,
    state: Mutex<State>,
}

impl std::fmt::Debug for RagIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RagIndex")
            .field("root", &self.root)
            .field("project_docs", &self.project_docs)
            .field("user_docs", &self.user_docs)
            .field("cache_file", &self.cache_file)
            .field("embedder", &self.embedder.as_ref().map(|e| e.id()))
            .finish()
    }
}

impl RagIndex {
    pub fn new(
        root: PathBuf,
        project_docs: Option<PathBuf>,
        user_docs: Option<PathBuf>,
        cache_file: Option<PathBuf>,
    ) -> Self {
        Self {
            root,
            shared: None,
            shown_dirs: [PROJECT_DOCS_DIR.to_string(), USER_DOCS_DIR.to_string()],
            project_docs,
            user_docs,
            cache_file,
            embedder: None,
            #[cfg(feature = "lancedb")]
            database: None,
            #[cfg(feature = "lancedb")]
            syncing: Mutex::new(()),
            state: Mutex::new(State::default()),
        }
    }

    /// The index of the project at `root` (the Git root): project documents in
    /// [`PROJECT_DOCS_DIR`], global documents next to the user config, database and vectors in the
    /// state directory. `options` has the documents: `root`, unless a team works in a worktree.
    pub fn for_project(root: &Path, options: &Path) -> Self {
        let user_docs = crate::cli::config::default_config_path()
            .ok()
            .and_then(|config| config.parent().map(|dir| dir.join(USER_DOCS_DIR)));
        let cache_file = embeddings::state_dir().map(|dir| {
            let key = embeddings::hash64(&root.to_string_lossy());
            dir.join("rag").join(format!("{key:016x}.bin"))
        });
        let index = Self::new(
            root.to_path_buf(),
            Some(persuader_config::project_path(options, PROJECT_DOCS_DIR)),
            user_docs,
            cache_file,
        );
        #[cfg(feature = "lancedb")]
        if let Some(dir) = embeddings::state_dir() {
            return index.with_database(dir.join("knowledge"));
        }
        index
    }

    /// Keeps the documents in databases in `dir`.
    #[cfg(feature = "lancedb")]
    pub fn with_database(mut self, dir: PathBuf) -> Self {
        self.database = Some(Database {
            dir,
            collection: "docs".to_string(),
        });
        self
    }

    /// The index of the team agent `name` (checked by [`crate::team::check_agent_id`]): its own
    /// documents, the code and docs of the repository and, of the documents that all agents
    /// share, those in `shared_docs`.
    pub fn for_agent(self: &Arc<Self>, name: &str, shared_docs: Areas) -> Self {
        let shared = self.shared_index();
        let own = |dir: &Option<PathBuf>| {
            let parent = dir.as_ref()?.parent()?;
            Some(parent.join(TEAM_DIR).join(name).join(USER_DOCS_DIR))
        };
        let cache_file = shared.cache_file.as_ref().and_then(|file| {
            let stem = file.file_stem()?.to_string_lossy();
            Some(file.with_file_name(format!("{stem}-{name}.bin")))
        });
        let mut index = Self::new(
            shared.root.clone(),
            own(&shared.project_docs),
            own(&shared.user_docs),
            cache_file,
        );
        index.shown_dirs = [
            format!(".persuader/{TEAM_DIR}/{name}/{USER_DOCS_DIR}"),
            format!("{TEAM_DIR}/{name}/{USER_DOCS_DIR}"),
        ];
        index.embedder = shared.embedder.clone();
        #[cfg(feature = "lancedb")]
        {
            // In the databases of the shared documents, so that these are named by them.
            index.database = shared.database.as_ref().map(|database| Database {
                dir: database.dir.clone(),
                collection: format!("agent-{name}"),
            });
        }
        index.shared = Some(Shared {
            index: Arc::clone(shared),
            docs: shared_docs,
            profile: Areas::All,
        });
        index
    }

    /// This index for a chat whose agent profile searches only `areas` of the shared documents.
    /// It takes the place of the areas of the profile before.
    pub fn with_profile(self: &Arc<Self>, areas: &Areas) -> Arc<Self> {
        let current = self
            .shared
            .as_ref()
            .map_or(&Areas::All, |shared| &shared.profile);
        if current == areas {
            return Arc::clone(self);
        }
        let has_docs = self.project_docs.is_some() || self.user_docs.is_some();
        let (docs, own) = match &self.shared {
            Some(shared) if has_docs => (shared.docs.clone(), true),
            // It was made here for the profile before.
            Some(shared) if *areas == Areas::All => return Arc::clone(&shared.index),
            _ => (Areas::All, false),
        };
        let own_dir = |dir: &Option<PathBuf>| dir.clone().filter(|_| own);
        let mut index = Self::new(
            self.root.clone(),
            own_dir(&self.project_docs),
            own_dir(&self.user_docs),
            self.cache_file.clone().filter(|_| own),
        );
        index.shown_dirs = self.shown_dirs.clone();
        index.embedder = self.embedder.clone();
        #[cfg(feature = "lancedb")]
        {
            index.database = self.database.clone().filter(|_| own);
        }
        index.shared = Some(Shared {
            index: Arc::clone(self.shared_index()),
            docs,
            profile: areas.clone(),
        });
        Arc::new(index)
    }

    /// The knowledge areas of the documents that all agents share, with their number of
    /// documents.
    pub fn areas(self: &Arc<Self>) -> Vec<(String, usize)> {
        let documents = self.shared_index().documents();
        areas::overview(documents.iter().map(|document| document.name.as_str()))
    }

    /// Those of `areas` that have no documents, for example because of a typing mistake.
    pub fn missing(self: &Arc<Self>, areas: &Areas) -> Vec<String> {
        let Some(names) = areas.names().filter(|names| !names.is_empty()) else {
            return Vec::new();
        };
        let documents = self.shared_index().documents();
        let empty = |name: &&String| {
            let area = Areas::Only(vec![name.to_string()]);
            !documents.iter().any(|document| area.cover(&document.name))
        };
        names.iter().filter(empty).cloned().collect()
    }

    /// The index all agents share: this one unless it belongs to an agent.
    pub fn shared_index(self: &Arc<Self>) -> &Arc<Self> {
        self.shared.as_ref().map_or(self, |shared| &shared.index)
    }

    pub fn with_embedder(mut self, embedder: Arc<dyn Embedder>) -> Self {
        self.embedder = Some(embedder);
        self
    }

    pub fn embedder_id(&self) -> Option<&str> {
        self.embedder.as_deref().map(|embedder| embedder.id())
    }

    pub fn docs_dir(&self, source: Source) -> Option<&Path> {
        match source {
            Source::ProjectDoc => self.project_docs.as_deref(),
            Source::UserDoc => self.user_docs.as_deref(),
            _ => None,
        }
    }

    /// The documents in both documents directories, project documents first.
    pub fn documents(&self) -> Vec<Document> {
        let mut documents = Vec::new();
        for source in [Source::ProjectDoc, Source::UserDoc] {
            let Some(dir) = self.docs_dir(source) else {
                continue;
            };
            for path in walk(dir) {
                if !is_document(&path) {
                    continue;
                }
                let name = model_path(path.strip_prefix(dir).unwrap_or(&path));
                let bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                documents.push(Document {
                    source,
                    name,
                    path,
                    bytes,
                });
            }
        }
        documents
    }

    /// Copies `file` (or the documents in a directory) into the documents directory of `source`,
    /// or into its knowledge area `area`, and returns the copied paths.
    pub fn add_documents(
        &self,
        source: Source,
        area: Option<&str>,
        file: &Path,
    ) -> Result<Vec<PathBuf>> {
        let mut dir = self
            .docs_dir(source)
            .with_context(|| format!("there is no {} directory", source.name()))?
            .to_path_buf();
        if let Some(area) = area {
            areas::check_area(area, "area")?;
            // The folder may be there with other case.
            let documents = self.documents();
            let known = areas::overview(
                documents
                    .iter()
                    .filter(|document| document.source == source)
                    .map(|document| document.name.as_str()),
            );
            let wanted = Areas::Only(vec![area.to_string()]);
            let folder = known
                .into_iter()
                .map(|(name, _)| name)
                .find(|name| wanted.cover(&format!("{name}/")));
            dir.push(folder.as_deref().unwrap_or(area));
        }
        let mut copied = Vec::new();
        if file.is_dir() {
            let base = file.file_name().map(PathBuf::from).unwrap_or_default();
            for path in walk(file) {
                if is_document(&path) {
                    let relative = path.strip_prefix(file).unwrap_or(&path);
                    copied.push(copy_into(&path, &dir.join(&base).join(relative))?);
                }
            }
            if copied.is_empty() {
                bail!(
                    "{} contains no supported documents ({})",
                    file.display(),
                    supported_formats()
                );
            }
        } else if file.is_file() {
            if !is_document(file) {
                bail!(
                    "{} is not a supported document ({})",
                    file.display(),
                    supported_formats()
                );
            }
            let name = file.file_name().context("the file has no name")?;
            copied.push(copy_into(file, &dir.join(name))?);
        } else {
            bail!("{} does not exist", file.display());
        }
        Ok(copied)
    }

    /// Deletes the document `name` (path relative to its documents directory, or file name);
    /// project documents win. Returns the deleted path.
    pub fn remove_document(&self, name: &str, source: Option<Source>) -> Result<PathBuf> {
        let name = name.trim().replace('\\', "/");
        let documents = self.documents();
        let document = [Source::ProjectDoc, Source::UserDoc]
            .into_iter()
            .filter(|candidate| source.is_none_or(|source| source == *candidate))
            .find_map(|candidate| {
                let scoped = || documents.iter().filter(move |doc| doc.source == candidate);
                scoped().find(|doc| doc.name == name).or_else(|| {
                    scoped().find(|doc| doc.name.rsplit('/').next() == Some(name.as_str()))
                })
            })
            .with_context(|| format!("no document `{name}` (see /docs)"))?;
        fs::remove_file(&document.path)
            .with_context(|| format!("could not delete {}", document.path.display()))?;
        Ok(document.path.clone())
    }

    /// Sets the repository files that are indexed (as the repo map gets them, relative to the
    /// root or absolute); documents are found in their directories.
    pub fn set_files(&self, files: Vec<PathBuf>) {
        if let Some(shared) = &self.shared {
            return shared.index.set_files(files);
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.repo_files = files;
    }

    /// The `limit` chunks that best match `query`. Blocking: reads changed files, loads the
    /// embedding model on first use and embeds new text.
    pub fn search(&self, query: &str, filter: Filter, limit: usize) -> SearchResult {
        self.search_in(query, filter, limit, &Areas::All)
    }

    /// Like [`Self::search`], with only the documents in `areas`.
    pub fn search_in(
        &self,
        query: &str,
        filter: Filter,
        limit: usize,
        areas: &Areas,
    ) -> SearchResult {
        let Some(shared) = &self.shared else {
            return self.search_own(query, filter, limit, areas);
        };
        let found = areas.and(&shared.docs).and(&shared.profile);
        let rest = shared.index.search_own(query, filter, limit, &found);
        if filter == Filter::Code || (self.project_docs.is_none() && self.user_docs.is_none()) {
            return rest;
        }
        merge(self.search_own(query, filter, limit, areas), rest, limit)
    }

    /// Searches without the shared index. Documents outside of `areas` are no hits; they stay in
    /// the index, which others use, too.
    fn search_own(
        &self,
        query: &str,
        filter: Filter,
        limit: usize,
        areas: &Areas,
    ) -> SearchResult {
        let within = self.within(areas);
        let within = within.as_deref();
        let (query_vector, no_vector) = match self.query_vector(query) {
            Ok(vector) => (vector, None),
            Err(error) => (None, Some(error)),
        };
        let stored = match &query_vector {
            Some(vector) if filter != Filter::Code => {
                self.search_database(query, vector, limit, within)
            }
            _ => Ok(None),
        };
        let (stored, no_database) = match stored {
            Ok(stored) => (stored, None),
            Err(error) => (None, Some(error)),
        };
        let in_memory = filter != Filter::Code && stored.is_none();
        let mut rest = self.search_memory(query, query_vector, filter, limit, within, in_memory);
        if let Some(error) = no_vector.or(no_database) {
            rest.warning = Some(format!("{error:#}"));
        }
        match stored {
            Some(stored) => merge(stored, rest, limit),
            None => rest,
        }
    }

    /// How the paths of the documents in `areas` begin, as they are shown; `None` for all.
    fn within(&self, areas: &Areas) -> Option<Vec<String>> {
        areas.names()?;
        let mut within: Vec<String> = Vec::new();
        for document in self.documents() {
            if !areas.cover(&document.name) {
                continue;
            }
            let folder = areas::area_of(&document.name).map_or(0, str::len);
            let shown = self.shown(&document);
            // Up to the slash after the area.
            let start = &shown[..shown.len() - document.name.len() + folder + 1];
            if !within.iter().any(|known| known == start) {
                within.push(start.to_string());
            }
        }
        Some(within)
    }

    /// The vector of `query`, `None` without an embedding model or a query.
    fn query_vector(&self, query: &str) -> Result<Option<Vec<f32>>> {
        let Some(embedder) = self.embedder.as_ref().filter(|_| !query.trim().is_empty()) else {
            return Ok(None);
        };
        embeddings::embed_one(embedder.as_ref(), query).map(Some)
    }

    #[cfg(not(feature = "lancedb"))]
    fn search_database(
        &self,
        _: &str,
        _: &[f32],
        _: usize,
        _: Option<&[String]>,
    ) -> Result<Option<SearchResult>> {
        Ok(None)
    }

    /// Searches the documents in the database, after it has followed changes of the files. `None`
    /// when there is no database; `within` as in [`Collection::search`].
    #[cfg(feature = "lancedb")]
    fn search_database(
        &self,
        query: &str,
        vector: &[f32],
        limit: usize,
        within: Option<&[String]>,
    ) -> Result<Option<SearchResult>> {
        let Some(database) = &self.database else {
            return Ok(None);
        };
        let mut result = SearchResult {
            semantic: true,
            ..SearchResult::default()
        };
        let nothing = within.is_some_and(<[String]>::is_empty);
        let Some(embedder) = self.embedder.as_deref().filter(|_| !nothing) else {
            return Ok(Some(result));
        };
        let words = keywords::words(query);
        let all = self.documents();
        for (source, kind) in [(Source::ProjectDoc, "project"), (Source::UserDoc, "global")] {
            // The agents' documents are in the database of the shared directory.
            let owner = self.shared.as_ref().map_or(self, |shared| &shared.index);
            let Some(dir) = owner.docs_dir(source) else {
                continue;
            };
            let key = embeddings::hash64(&dir.to_string_lossy());
            let collection = Collection::new(
                database.dir.join(format!("{kind}-{key:016x}")),
                &database.collection,
                embedder.id(),
            )?;
            let mut reader = DocumentReader {
                source,
                embedder,
                files: HashMap::new(),
            };
            let mut sources = Vec::new();
            for document in all.iter().filter(|document| document.source == source) {
                let Ok(metadata) = fs::metadata(&document.path) else {
                    continue;
                };
                if !metadata.is_file() || metadata.len() > MAX_DOCUMENT_BYTES {
                    continue;
                }
                let path = self.shown(document);
                sources.push(persuader_knowledge::Source {
                    path: path.clone(),
                    stamp: persuader_knowledge::Stamp::new(
                        metadata.modified().ok(),
                        metadata.len(),
                    ),
                });
                reader.files.insert(path, document.path.clone());
            }
            let synced = {
                let _syncing = self.syncing.lock().unwrap_or_else(|p| p.into_inner());
                collection.sync(&sources, &mut reader)?
            };
            result.embedded += synced.embedded;
            result.chunks += synced.passages;
            if synced.passages == 0 {
                continue;
            }
            for found in collection.search(vector, &words, limit, within)? {
                result.hits.push(Hit {
                    score: keywords::blend(found.similarity, found.words, synced.passages),
                    chunk: Chunk {
                        source,
                        path: found.path,
                        line: found.passage.line,
                        title: found.passage.title,
                        name: None,
                        text: found.passage.text,
                    },
                });
            }
        }
        result.hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        result.hits.truncate(limit);
        Ok(Some(result))
    }

    /// Searches the files of the repository and, if `in_memory`, the documents, of which
    /// only those are hits whose path begins as in `within`.
    fn search_memory(
        &self,
        query: &str,
        query_vector: Option<Vec<f32>>,
        filter: Filter,
        limit: usize,
        within: Option<&[String]>,
        in_memory: bool,
    ) -> SearchResult {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let repo_files = std::mem::take(&mut state.repo_files);
        let files = self.refresh(&mut state, &repo_files, filter, in_memory);
        state.repo_files = repo_files;
        let chunks: Vec<&Chunk> = files.iter().flat_map(|chunks| chunks.iter()).collect();
        let mut result = SearchResult {
            chunks: chunks.len(),
            ..SearchResult::default()
        };
        if chunks.is_empty() || query.trim().is_empty() {
            return result;
        }
        if let (Some(embedder), Some(vector)) = (&self.embedder, &query_vector) {
            let embedder = embedder.as_ref();
            match self.semantic_scores(&mut state, embedder, (query, vector), &chunks, filter) {
                Ok((scores, embedded)) => {
                    result.hits = rank(&chunks, scores, limit, f32::MIN, within);
                    result.semantic = true;
                    result.embedded = embedded;
                    return result;
                }
                Err(error) => result.warning = Some(format!("{error:#}")),
            }
        }
        let scores = chunks
            .iter()
            .map(|chunk| embeddings::keyword_score(query, &chunk.embed_text()))
            .collect();
        result.hits = rank(&chunks, scores, limit, 0.0, within);
        result
    }

    /// The path of a document as shown to the model.
    fn shown(&self, document: &Document) -> String {
        let [project, user] = &self.shown_dirs;
        let dir = match document.source {
            Source::ProjectDoc => project,
            _ => user,
        };
        format!("{dir}/{}", document.name)
    }

    /// Searches for a user turn: code hits become repo map mentions, document hits excerpts of
    /// at most `excerpt_tokens` tokens.
    pub fn turn_context(&self, query: &str, excerpt_tokens: usize) -> (TurnContext, SearchResult) {
        let result = self.search(query, Filter::All, TURN_CODE_HITS + TURN_DOC_HITS);
        let mut context = TurnContext::default();
        let mut code = 0;
        let mut used = 0;
        let mut excerpts = Vec::new();
        for hit in result.confident() {
            let chunk = &hit.chunk;
            if chunk.source == Source::Code {
                if code < TURN_CODE_HITS {
                    code += 1;
                    context.mentioned.insert(chunk.path.clone());
                    if let Some(name) = &chunk.name {
                        context.mentioned.insert(name.clone());
                    }
                }
                continue;
            }
            if excerpt_tokens == 0 {
                continue;
            }
            let excerpt = format_excerpt(chunk);
            let tokens = estimate_tokens(&excerpt);
            if used + tokens > excerpt_tokens {
                continue;
            }
            used += tokens;
            excerpts.push(excerpt);
        }
        context.excerpts = excerpts.join("\n");
        (context, result)
    }

    /// Chunks of all current files, read again where a file changed. With `documents` also those
    /// of the documents directories.
    fn refresh(
        &self,
        state: &mut State,
        files: &[PathBuf],
        filter: Filter,
        documents: bool,
    ) -> Vec<Arc<Vec<Chunk>>> {
        let mut sources: Vec<(PathBuf, String, Source)> = Vec::new();
        {
            for file in files {
                let path = if file.is_absolute() {
                    file.clone()
                } else {
                    self.root.join(file)
                };
                let relative = model_path(path.strip_prefix(&self.root).unwrap_or(&path));
                // Documents directories are indexed below, with their own source.
                if relative.starts_with(".persuader/") {
                    continue;
                }
                let source = if is_text_document(&path) {
                    Source::RepoDoc
                } else if map::is_source_file(&path) {
                    Source::Code
                } else {
                    continue;
                };
                if filter.accepts(source) {
                    sources.push((path, relative, source));
                }
            }
        }
        if documents {
            for document in self.documents() {
                let shown = self.shown(&document);
                sources.push((document.path, shown, document.source));
            }
        }

        let mut seen = HashSet::new();
        let mut chunks = Vec::new();
        let mut total = 0;
        for (path, shown, source) in sources {
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            let limit = if source == Source::Code {
                MAX_SOURCE_BYTES
            } else {
                MAX_DOCUMENT_BYTES
            };
            if !metadata.is_file() || metadata.len() > limit {
                continue;
            }
            let stamp = (metadata.modified().ok(), metadata.len());
            let file_chunks = match state.files.get(&path) {
                Some((cached, file_chunks)) if *cached == stamp => file_chunks.clone(),
                _ => {
                    let file_chunks = Arc::new(chunk_file(&path, &shown, source));
                    state
                        .files
                        .insert(path.clone(), (stamp, file_chunks.clone()));
                    file_chunks
                }
            };
            if total + file_chunks.len() > MAX_CHUNKS {
                break;
            }
            total += file_chunks.len();
            chunks.push(file_chunks);
            seen.insert(path);
        }
        if filter == Filter::All {
            state.files.retain(|path, _| seen.contains(path));
        }
        chunks
    }

    /// Cosine similarity of every chunk to `query_vector`, embedding chunks without a cached vector.
    fn semantic_scores(
        &self,
        state: &mut State,
        embedder: &dyn Embedder,
        (query, query_vector): (&str, &[f32]),
        chunks: &[&Chunk],
        filter: Filter,
    ) -> Result<(Vec<f32>, usize)> {
        if !state.loaded {
            state.loaded = true;
            if let Some(file) = &self.cache_file {
                state.vectors = load_vectors(file, embedder.id()).unwrap_or_default();
            }
        }
        let texts: Vec<String> = chunks.iter().map(|chunk| chunk.embed_text()).collect();
        let hashes: Vec<u64> = texts.iter().map(|text| embeddings::hash64(text)).collect();
        let mut missing: Vec<usize> = Vec::new();
        let mut queued = HashSet::new();
        for (index, hash) in hashes.iter().enumerate() {
            if !state.vectors.contains_key(hash) && queued.insert(*hash) {
                missing.push(index);
            }
        }
        for batch in missing.chunks(EMBED_BATCH) {
            let inputs: Vec<String> = batch.iter().map(|index| texts[*index].clone()).collect();
            let vectors = embedder.embed(&inputs)?;
            if vectors.len() != inputs.len() {
                bail!(
                    "the embedding model returned {} vectors for {} texts",
                    vectors.len(),
                    inputs.len()
                );
            }
            for (index, vector) in batch.iter().zip(vectors) {
                state.vectors.insert(hashes[*index], vector);
            }
        }
        let words = keywords::words(query);
        let words = keywords::scores(&words, texts.iter().map(String::as_str));
        let scores = hashes
            .iter()
            .zip(words)
            .map(|(hash, words)| {
                let vector = state.vectors.get(hash);
                let similarity =
                    vector.map_or(0.0, |vector| embeddings::cosine(query_vector, vector));
                keywords::blend(similarity, words, chunks.len())
            })
            .collect();
        if !missing.is_empty() {
            // Drop vectors of text that no longer exists, then save; a cache that cannot be
            // written only costs time on the next start. Other searches see only a part of the
            // text.
            let current: HashSet<u64> = hashes.iter().copied().collect();
            if filter == Filter::All && state.vectors.len() > current.len() {
                state.vectors.retain(|hash, _| current.contains(hash));
            }
            if let Some(file) = &self.cache_file {
                let _ = save_vectors(file, embedder.id(), &state.vectors);
            }
        }
        Ok((scores, missing.len()))
    }
}

/// Reads documents for the database.
#[cfg(feature = "lancedb")]
struct DocumentReader<'a> {
    source: Source,
    embedder: &'a dyn Embedder,
    /// Files by the path that is shown for them.
    files: HashMap<String, PathBuf>,
}

#[cfg(feature = "lancedb")]
impl persuader_knowledge::Reader for DocumentReader<'_> {
    fn read(&mut self, path: &str) -> Vec<Passage> {
        let Some(file) = self.files.get(path) else {
            return Vec::new();
        };
        let passage = |chunk: Chunk| Passage {
            line: chunk.line,
            title: chunk.title,
            text: chunk.text,
        };
        let chunks = chunk_file(file, path, self.source);
        chunks.into_iter().map(passage).collect()
    }

    fn embed(&mut self, path: &str, passages: &[Passage]) -> Result<Vec<Vec<f32>>> {
        let texts: Vec<String> = passages
            .iter()
            .map(|passage| embed_text(path, &passage.title, &passage.text))
            .collect();
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(EMBED_BATCH) {
            vectors.extend(self.embedder.embed(batch)?);
        }
        Ok(vectors)
    }
}

/// The hits of two indexes, the first one's first where the scores are equal.
fn merge(first: SearchResult, second: SearchResult, limit: usize) -> SearchResult {
    let parts = [&first, &second];
    // Scores of keywords and of embeddings differ; an index without chunks has none.
    let semantic = parts.iter().any(|part| part.semantic)
        && parts.iter().all(|part| part.semantic || part.chunks == 0);
    let mut hits = first.hits;
    hits.extend(second.hits);
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(limit);
    SearchResult {
        hits,
        semantic,
        warning: first.warning.or(second.warning),
        embedded: first.embedded + second.embedded,
        chunks: first.chunks + second.chunks,
    }
}

/// `within`: how the paths of the chunks that count begin in the documents directories.
fn rank(
    chunks: &[&Chunk],
    scores: Vec<f32>,
    limit: usize,
    min: f32,
    within: Option<&[String]>,
) -> Vec<Hit> {
    let mut ranked: Vec<(usize, f32)> = scores
        .into_iter()
        .enumerate()
        .filter(|(_, score)| *score > min)
        .filter(|(index, _)| {
            let chunk = chunks[*index];
            !matches!(chunk.source, Source::ProjectDoc | Source::UserDoc)
                || within.is_none_or(|within| within.iter().any(|it| chunk.path.starts_with(it)))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    ranked.truncate(limit);
    ranked
        .into_iter()
        .map(|(index, score)| Hit {
            chunk: chunks[index].clone(),
            score,
        })
        .collect()
}

/// An excerpt as shown to the model.
pub fn format_excerpt(chunk: &Chunk) -> String {
    format!(
        "### {} ({}, {})\n{}\n",
        chunk.location(),
        chunk.source.name(),
        chunk.title,
        chunk.text.trim_end()
    )
}

/// The supported document formats, for messages.
pub fn supported_formats() -> String {
    let mut formats: Vec<&str> = TEXT_EXTENSIONS.to_vec();
    if cfg!(feature = "pdf") {
        formats.push("pdf");
    }
    formats.join(", ")
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_text_document(path: &Path) -> bool {
    TEXT_EXTENSIONS.contains(&extension(path).as_str())
}

/// Whether a file in a documents directory is indexed.
pub fn is_document(path: &Path) -> bool {
    let hidden = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'));
    !hidden && (is_text_document(path) || (cfg!(feature = "pdf") && extension(path) == "pdf"))
}

/// Files below `dir`, sorted, skipping hidden directories.
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut pending = vec![dir.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    pending.push(path);
                }
            } else if kind.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn copy_into(from: &Path, to: &Path) -> Result<PathBuf> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    // Copying a file onto itself could empty it.
    if let (Ok(from), Ok(to)) = (from.canonicalize(), to.canonicalize())
        && from == to
    {
        return Ok(to);
    }
    fs::copy(from, to)
        .with_context(|| format!("could not copy {} to {}", from.display(), to.display()))?;
    Ok(to.to_path_buf())
}

/// Splits one file into chunks.
fn chunk_file(path: &Path, shown: &str, source: Source) -> Vec<Chunk> {
    let mut chunks = if source == Source::Code {
        chunk_code(path, shown)
    } else if extension(path) == "pdf" {
        chunk_pdf(path, shown, source)
    } else {
        match fs::read(path) {
            Ok(bytes) => chunk_text(&String::from_utf8_lossy(&bytes), shown, source),
            Err(_) => Vec::new(),
        }
    };
    chunks.truncate(MAX_CHUNKS_PER_FILE);
    chunks
}

#[cfg(feature = "pdf")]
fn chunk_pdf(path: &Path, shown: &str, source: Source) -> Vec<Chunk> {
    // pdf-extract panics on some malformed files; a broken PDF must not end the session.
    let text = std::panic::catch_unwind(|| pdf_extract::extract_text(path));
    match text {
        Ok(Ok(text)) => chunk_text(&text, shown, source)
            .into_iter()
            .map(|chunk| Chunk { line: 0, ..chunk })
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(not(feature = "pdf"))]
fn chunk_pdf(_path: &Path, _shown: &str, _source: Source) -> Vec<Chunk> {
    Vec::new()
}

/// Splits Markdown (or plain text) at headings, and sections longer than [`MAX_CHUNK_CHARS`] at
/// blank lines. The title is the heading path, or the file name before the first heading.
pub fn chunk_text(text: &str, shown: &str, source: Source) -> Vec<Chunk> {
    let file_name = shown.rsplit('/').next().unwrap_or(shown).to_string();
    let mut headings: Vec<(usize, String)> = Vec::new();
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut start = 1;
    let mut in_fence = false;
    let title = |headings: &[(usize, String)]| {
        if headings.is_empty() {
            file_name.clone()
        } else {
            headings
                .iter()
                .map(|(_, heading)| heading.as_str())
                .collect::<Vec<_>>()
                .join(" > ")
        }
    };
    let mut flush = |current: &mut String, start: usize, headings: &[(usize, String)]| {
        if !current.trim().is_empty() {
            chunks.push(Chunk {
                source,
                path: shown.to_string(),
                line: start,
                title: title(headings),
                name: None,
                text: current.trim().to_string(),
            });
        }
        current.clear();
    };
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        let level = if in_fence {
            0
        } else {
            trimmed.chars().take_while(|c| *c == '#').count()
        };
        if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
            flush(&mut current, start, &headings);
            headings.retain(|(existing, _)| *existing < level);
            headings.push((level, trimmed[level..].trim().to_string()));
            start = number;
            current.push_str(line);
            current.push('\n');
            continue;
        }
        let blank = line.trim().is_empty();
        if blank && !in_fence && current.chars().count() >= MAX_CHUNK_CHARS {
            flush(&mut current, start, &headings);
            start = number + 1;
            continue;
        }
        if current.is_empty() && blank {
            start = number + 1;
            continue;
        }
        // A paragraph without blank lines (common in extracted PDF text) is cut hard.
        if current.chars().count() >= MAX_CHUNK_CHARS * 2 {
            flush(&mut current, start, &headings);
            start = number;
        }
        current.push_str(line);
        current.push('\n');
    }
    flush(&mut current, start, &headings);
    chunks
}

/// One chunk per definition (signature and the comment above it) and one for the file's leading
/// doc comment.
fn chunk_code(path: &Path, shown: &str) -> Vec<Chunk> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let source = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = source.lines().collect();
    let mut chunks = Vec::new();
    let header: Vec<&str> = lines
        .iter()
        .skip_while(|line| line.trim().is_empty())
        .take_while(|line| is_comment(line))
        .map(|line| strip_comment(line))
        .collect();
    if header.iter().any(|line| !line.is_empty()) {
        chunks.push(Chunk {
            source: Source::Code,
            path: shown.to_string(),
            line: 1,
            title: "file documentation".to_string(),
            name: None,
            text: header.join("\n").trim().to_string(),
        });
    }
    for tag in map::definitions(path, Path::new(shown)) {
        if tag.kind == "impl" {
            continue;
        }
        let first = tag.start_line.min(tag.line).max(1);
        let mut comments = Vec::new();
        let mut index = first - 1;
        while index > 0 && comments.len() < MAX_COMMENT_LINES {
            let line = lines.get(index - 1).copied().unwrap_or("");
            let trimmed = line.trim();
            if is_comment(line) {
                comments.push(strip_comment(line));
            } else if !(trimmed.starts_with("#[") || trimmed.starts_with('@')) {
                break;
            }
            index -= 1;
        }
        comments.reverse();
        // Python docstrings follow the definition.
        if let Some(next) = lines.get(tag.line) {
            let next = next.trim();
            if next.starts_with("\"\"\"") || next.starts_with("'''") {
                for line in lines.iter().skip(tag.line).take(MAX_COMMENT_LINES) {
                    comments.push(line.trim().trim_matches(['"', '\'']).trim());
                    if comments.len() > 1 && (line.contains("\"\"\"") || line.contains("'''")) {
                        break;
                    }
                }
            }
        }
        let mut text = tag.signature.clone();
        let comment = comments.join("\n");
        if !comment.trim().is_empty() {
            text.push('\n');
            text.push_str(comment.trim());
        }
        chunks.push(Chunk {
            source: Source::Code,
            path: shown.to_string(),
            line: tag.line,
            title: format!("{} {}", tag.kind, tag.name),
            name: Some(tag.name),
            text,
        });
    }
    chunks
}

fn is_comment(line: &str) -> bool {
    let trimmed = line.trim_start();
    ["//", "#", "/*", "*", "--", "\"*", ";"]
        .iter()
        .any(|marker| trimmed.starts_with(marker))
        && !trimmed.starts_with("#[")
        && !trimmed.starts_with("#!")
        && !trimmed.starts_with("#include")
        && !trimmed.starts_with("#define")
}

fn strip_comment(line: &str) -> &str {
    line.trim()
        .trim_start_matches(['/', '#', '*', '!', '-', ';', '"'])
        .trim_end_matches("*/")
        .trim()
}

/// Reads the vector cache; `None` when missing, damaged or made with another model.
fn load_vectors(file: &Path, model: &str) -> Option<HashMap<u64, Vec<f32>>> {
    let mut bytes = Vec::new();
    fs::File::open(file).ok()?.read_to_end(&mut bytes).ok()?;
    let mut reader = Reader(&bytes);
    if reader.take(8)? != CACHE_MAGIC {
        return None;
    }
    let model_len = reader.u32()? as usize;
    if reader.take(model_len)? != model.as_bytes() {
        return None;
    }
    let count = reader.u32()? as usize;
    let mut vectors = HashMap::with_capacity(count.min(MAX_CHUNKS));
    for _ in 0..count {
        let hash = u64::from_le_bytes(reader.take(8)?.try_into().ok()?);
        let dim = reader.u32()? as usize;
        let raw = reader.take(dim.checked_mul(4)?)?;
        let vector = raw
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        vectors.insert(hash, vector);
    }
    Some(vectors)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        if self.0.len() < count {
            return None;
        }
        let (head, rest) = self.0.split_at(count);
        self.0 = rest;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

/// Writes the vector cache (through a temporary file, so a crash leaves the old one).
fn save_vectors(file: &Path, model: &str, vectors: &HashMap<u64, Vec<f32>>) -> Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    let mut bytes = Vec::with_capacity(vectors.len() * (12 + 384 * 4) + 64);
    bytes.extend_from_slice(CACHE_MAGIC);
    bytes.extend_from_slice(&(model.len() as u32).to_le_bytes());
    bytes.extend_from_slice(model.as_bytes());
    bytes.extend_from_slice(&(vectors.len() as u32).to_le_bytes());
    for (hash, vector) in vectors {
        bytes.extend_from_slice(&hash.to_le_bytes());
        bytes.extend_from_slice(&(vector.len() as u32).to_le_bytes());
        for value in vector {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    let temp = file.with_extension("tmp");
    fs::File::create(&temp)
        .and_then(|mut out| out.write_all(&bytes))
        .with_context(|| format!("could not write {}", temp.display()))?;
    fs::rename(&temp, file).with_context(|| format!("could not write {}", file.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Embeds by counting topic words, enough to rank chunks; counts the texts it embedded.
    struct TopicEmbedder {
        id: &'static str,
        embedded: AtomicUsize,
    }

    impl TopicEmbedder {
        fn new(id: &'static str) -> Arc<Self> {
            Arc::new(Self {
                id,
                embedded: AtomicUsize::new(0),
            })
        }
    }

    const TOPICS: [&str; 5] = ["retry", "install", "invoice", "widget", "login"];

    impl Embedder for TopicEmbedder {
        fn id(&self) -> &str {
            self.id
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            self.embedded.fetch_add(texts.len(), Ordering::SeqCst);
            Ok(texts
                .iter()
                .map(|text| {
                    let text = text.to_lowercase();
                    TOPICS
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

    struct Project {
        temp: tempfile::TempDir,
    }

    impl Project {
        fn new() -> Self {
            let project = Self {
                temp: tempfile::tempdir().unwrap(),
            };
            project.write(
                "src/net.rs",
                "//! Network helpers.\n\n/// Sends the request again after a failure (retry with backoff).\npub fn send_with_backoff(attempts: usize) {}\n\npub fn unrelated() {}\n",
            );
            project.write(
                "README.md",
                "# Tool\n\nIntro text.\n\n## Install\n\nRun the installer to install it.\n",
            );
            project.write(
                ".persuader/docs/billing.md",
                "# Billing\n\nEvery invoice is sent monthly.\n",
            );
            project.write("user-docs/login.txt", "How the login works: OAuth.\n");
            project
        }

        fn root(&self) -> &Path {
            self.temp.path()
        }

        fn write(&self, relative: &str, text: &str) {
            let path = self.root().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn index(&self) -> RagIndex {
            let root = self.root().to_path_buf();
            let index = RagIndex::new(
                root.clone(),
                Some(root.join(PROJECT_DOCS_DIR)),
                Some(root.join("user-docs")),
                Some(root.join("state/rag.bin")),
            );
            #[cfg(feature = "lancedb")]
            let index = index.with_database(root.join("state/knowledge"));
            index.set_files(vec![
                PathBuf::from("src/net.rs"),
                PathBuf::from("README.md"),
                PathBuf::from(".persuader/docs/billing.md"),
                PathBuf::from("Cargo.lock"),
            ]);
            index
        }
    }

    #[test]
    fn an_agent_finds_its_own_documents_and_shares_the_vectors_of_the_rest() {
        let project = Project::new();
        project.write(".persuader/team/dba/docs/tables.md", "Invoice tables.\n");
        project.write("team/dba/docs/global.md", "Invoice basics.\n");
        let embedder = TopicEmbedder::new("topics-1");
        let shared = Arc::new(project.index().with_embedder(embedder.clone()));
        let paths = |result: &SearchResult| -> HashSet<String> {
            let good = result.hits.iter().filter(|hit| hit.score > 0.5);
            good.map(|hit| hit.chunk.path.clone()).collect()
        };
        let set = |paths: &[&str]| -> HashSet<String> {
            paths.iter().map(|path| path.to_string()).collect()
        };
        let all = shared.search("invoice", Filter::All, 9);
        assert_eq!(paths(&all), set(&[".persuader/docs/billing.md"]));

        let own = [".persuader/team/dba/docs/tables.md", "team/dba/docs/global.md"];
        let agent = shared.for_agent("dba", Areas::none());
        let result = agent.search("invoice", Filter::All, 9);
        assert!(result.semantic);
        // Only its two documents are new.
        assert_eq!(result.embedded, 2);
        assert_eq!(paths(&result), set(&own));
        assert_eq!(agent.documents().len(), 2);

        let agent = Arc::new(shared.for_agent("dba", Areas::All));
        let result = agent.search("invoice", Filter::Docs, 9);
        assert_eq!(result.embedded, 0, "the vectors are cached");
        assert_eq!(paths(&result), set(&[&own[..], &[".persuader/docs/billing.md"]].concat()));
        // The code stays searchable, and only once.
        let code = agent.search("retry", Filter::Code, 9);
        assert_eq!(code.hits[0].chunk.path, "src/net.rs");
        assert_eq!(code.chunks, shared.search("retry", Filter::Code, 9).chunks);

        // Agents of an agent's index are those of the project.
        let other = agent.for_agent("other", Areas::none());
        assert!(other.search("invoice", Filter::Docs, 9).hits.iter().all(|hit| hit.score <= 0.5));
        assert!(Arc::ptr_eq(agent.shared_index(), &shared));
    }

    #[test]
    fn markdown_is_split_at_headings_with_heading_paths() {
        let text = "Preface\n\n# Guide\n\nIntro\n\n## Install\n\nStep one\n\n```sh\n# not a heading\n```\n\n# Other\nText\n";
        let chunks = chunk_text(text, "docs/guide.md", Source::ProjectDoc);
        let titles: Vec<(&str, usize)> = chunks
            .iter()
            .map(|chunk| (chunk.title.as_str(), chunk.line))
            .collect();
        assert_eq!(
            titles,
            vec![
                ("guide.md", 1),
                ("Guide", 3),
                ("Guide > Install", 7),
                ("Other", 15)
            ]
        );
        assert!(chunks[2].text.contains("# not a heading"));
        assert_eq!(chunks[3].text, "# Other\nText");
    }

    #[test]
    fn long_sections_are_split_into_bounded_chunks() {
        let paragraph = "word ".repeat(100);
        let text = format!("# Long\n\n{}", [paragraph.as_str(); 10].join("\n\n"));
        let chunks = chunk_text(&text, "long.md", Source::RepoDoc);
        assert!(chunks.len() >= 3, "{}", chunks.len());
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.text.chars().count() <= MAX_CHUNK_CHARS * 2)
        );
        assert!(chunks.iter().all(|chunk| chunk.title == "Long"));
        // Extracted PDF text without any blank line is cut as well.
        let flat = "x".repeat(100) + "\n";
        let chunks = chunk_text(&flat.repeat(60), "flat.txt", Source::UserDoc);
        assert!(chunks.len() >= 2);
    }

    #[test]
    fn code_chunks_hold_signatures_and_doc_comments() {
        let project = Project::new();
        let chunks = chunk_code(&project.root().join("src/net.rs"), "src/net.rs");
        assert_eq!(chunks[0].title, "file documentation");
        assert_eq!(chunks[0].text, "Network helpers.");
        let send = chunks
            .iter()
            .find(|chunk| chunk.name.as_deref() == Some("send_with_backoff"))
            .unwrap();
        assert_eq!(send.line, 4);
        assert!(
            send.text.starts_with("pub fn send_with_backoff"),
            "{}",
            send.text
        );
        assert!(send.text.contains("retry with backoff"), "{}", send.text);
        let unrelated = chunks
            .iter()
            .find(|chunk| chunk.name.as_deref() == Some("unrelated"))
            .unwrap();
        assert!(!unrelated.text.contains("retry"));
    }

    #[test]
    fn search_ranks_code_and_all_document_kinds_and_caches_vectors() {
        let project = Project::new();
        let embedder = TopicEmbedder::new("topics");
        let index = project.index().with_embedder(embedder.clone());

        let result = index.search("how does the retry work", Filter::All, 3);
        assert!(result.semantic);
        assert_eq!(
            result.hits[0].chunk.name.as_deref(),
            Some("send_with_backoff")
        );
        assert_eq!(result.hits[0].chunk.source, Source::Code);
        let first = embedder.embedded.load(Ordering::SeqCst);
        assert_eq!(result.embedded, result.chunks);
        // Cargo.lock is neither code nor a document; the project document is listed once.
        assert!(result.chunks >= 6);

        let invoice = index.search("invoice", Filter::All, 1);
        assert_eq!(invoice.hits[0].chunk.source, Source::ProjectDoc);
        assert_eq!(invoice.hits[0].chunk.path, ".persuader/docs/billing.md");
        assert_eq!(invoice.embedded, 0);
        let login = index.search("login", Filter::Docs, 1);
        assert_eq!(login.hits[0].chunk.source, Source::UserDoc);
        assert_eq!(login.hits[0].chunk.path, "docs/login.txt");
        let install = index.search("install", Filter::Docs, 1);
        assert_eq!(install.hits[0].chunk.source, Source::RepoDoc);
        assert_eq!(install.hits[0].chunk.title, "Tool > Install");
        assert!(
            index
                .search("invoice", Filter::Code, 5)
                .hits
                .iter()
                .all(|hit| hit.chunk.source == Source::Code)
        );
        // Only the query was embedded after the first search.
        assert_eq!(embedder.embedded.load(Ordering::SeqCst), first + 4);

        // A changed document is embedded again, the rest comes from the cache file.
        project.write(
            ".persuader/docs/billing.md",
            "# Billing\n\nInvoices: twice a month.\n",
        );
        let fresh = TopicEmbedder::new("topics");
        let reopened = project.index().with_embedder(fresh.clone());
        let result = reopened.search("invoice", Filter::All, 1);
        assert_eq!(result.embedded, 1);
        assert_eq!(
            result.hits[0].chunk.text,
            "# Billing\n\nInvoices: twice a month."
        );

        // Another model starts over.
        let other = TopicEmbedder::new("other");
        let result = project
            .index()
            .with_embedder(other)
            .search("invoice", Filter::All, 1);
        assert_eq!(result.embedded, result.chunks);
    }

    #[test]
    fn a_search_in_a_part_keeps_the_vectors_of_the_rest() {
        let project = Project::new();
        let index = project.index().with_embedder(TopicEmbedder::new("topics"));
        index.search("retry", Filter::All, 5);
        project.write("src/net.rs", "/// A widget, now changed.\npub fn changed() {}\n");
        assert!(index.search("widget", Filter::Code, 5).embedded > 0);
        assert_eq!(index.search("retry", Filter::All, 5).embedded, 0);
    }

    #[cfg(feature = "lancedb")]
    #[test]
    fn global_documents_are_embedded_once_for_all_projects() {
        let (first, second) = (Project::new(), Project::new());
        let state = tempfile::tempdir().unwrap();
        let index = |project: &Project| {
            let mut index = project.index().with_database(state.path().into());
            index.user_docs = Some(first.root().join("user-docs"));
            index.with_embedder(TopicEmbedder::new("topics"))
        };
        let result = index(&first).search("login", Filter::Docs, 1);
        assert_eq!(result.embedded, result.chunks);
        let result = index(&second).search("login", Filter::Docs, 1);
        assert_eq!(result.embedded, result.chunks - 1);
        assert_eq!(result.hits[0].chunk.path, "docs/login.txt");
        // The project documents of the other project stay out.
        let billing = index(&second).search("invoice", Filter::Docs, 9);
        let paths = billing.hits.iter().filter(|hit| hit.score > 0.5);
        assert_eq!(paths.count(), 1);
    }

    #[cfg(feature = "lancedb")]
    #[test]
    fn documents_are_found_without_a_usable_database() {
        let project = Project::new();
        project.write("file", "in the way");
        let index = project
            .index()
            .with_database(project.root().join("file"))
            .with_embedder(TopicEmbedder::new("topics"));
        let result = index.search("invoice", Filter::All, 2);
        assert!(result.semantic);
        assert_eq!(result.hits[0].chunk.path, ".persuader/docs/billing.md");
        assert!(result.notice().unwrap().contains("without the database"));
    }

    #[test]
    fn search_falls_back_to_keywords() {
        let project = Project::new();
        let result = project.index().search("invoice monthly", Filter::All, 2);
        assert!(!result.semantic);
        assert_eq!(result.warning, None);
        assert_eq!(result.hits[0].chunk.path, ".persuader/docs/billing.md");

        let broken = project
            .index()
            .with_embedder(Arc::new(BrokenEmbedder))
            .search("invoice", Filter::All, 2);
        assert!(!broken.semantic);
        assert!(broken.warning.unwrap().contains("model not downloaded"));
        assert_eq!(broken.hits[0].chunk.path, ".persuader/docs/billing.md");
    }

    #[test]
    fn turn_context_ranks_code_in_the_map_and_adds_document_excerpts() {
        let project = Project::new();
        let index = project.index().with_embedder(TopicEmbedder::new("topics"));
        let (context, _) = index.turn_context("retry the invoice upload", 1024);
        assert!(context.mentioned.contains("src/net.rs"));
        assert!(context.mentioned.contains("send_with_backoff"));
        assert!(
            context
                .excerpts
                .starts_with("### .persuader/docs/billing.md:1 (project document, Billing)\n"),
            "{}",
            context.excerpts
        );
        assert!(!context.excerpts.contains("send_with_backoff"));

        let (tight, _) = index.turn_context("retry the invoice upload", 3);
        assert!(tight.excerpts.is_empty());
        assert!(tight.mentioned.contains("src/net.rs"));
        let (unrelated, _) = index.turn_context("hello there", 1024);
        assert_eq!(unrelated, TurnContext::default());
    }

    #[test]
    fn an_agent_and_a_profile_find_only_their_areas() {
        let project = Project::new();
        project.write(".persuader/docs/SAP/fi.md", "Invoice in SAP.\n");
        project.write(
            ".persuader/docs/sales/offer.md",
            "Invoice after the offer.\n",
        );
        project.write("user-docs/sap/rules.md", "Invoice rules.\n");
        project.write(".persuader/team/dba/docs/tables.md", "Invoice tables.\n");
        let only = |names: &[&str]| Areas::Only(names.iter().map(|it| it.to_string()).collect());
        for embedder in [Some(TopicEmbedder::new("topics-1")), None] {
            let mut index = project.index();
            if let Some(embedder) = embedder {
                index = index.with_embedder(embedder);
            }
            let shared = Arc::new(index);
            let found = |index: &RagIndex| -> Vec<String> {
                let hits = index.search("invoice", Filter::Docs, 9).hits;
                let good = hits.into_iter().filter(|hit| hit.score > 0.5);
                let mut paths: Vec<String> = good.map(|hit| hit.chunk.path).collect();
                paths.sort();
                paths
            };
            let (fi, rules) = (".persuader/docs/SAP/fi.md", "docs/sap/rules.md");
            let (offer, own) = (
                ".persuader/docs/sales/offer.md",
                ".persuader/team/dba/docs/tables.md",
            );
            assert_eq!(
                shared.areas(),
                [("sales".to_string(), 1), ("SAP".to_string(), 2)]
            );
            assert_eq!(shared.missing(&only(&["sap", "legal"])), ["legal"]);

            let agent = Arc::new(shared.for_agent("dba", only(&["sap", "sales"])));
            assert_eq!(found(&agent), [fi, offer, own, rules]);
            // The profile limits what the agent finds, and what it leaves out comes back.
            let limited = agent.with_profile(&only(&["sales", "legal"]));
            assert_eq!(found(&limited), [offer, own]);
            let code = limited.search("retry", Filter::Code, 9);
            assert_eq!(code.hits[0].chunk.path, "src/net.rs");
            assert_eq!(
                found(&limited.with_profile(&Areas::All)),
                [fi, offer, own, rules]
            );

            let chat = shared.with_profile(&only(&["sap"]));
            assert_eq!(found(&chat), [fi, rules]);
            assert!(Arc::ptr_eq(chat.shared_index(), &shared));
            assert_eq!(found(&chat.with_profile(&only(&["sales"]))), [offer]);
            assert!(found(&chat.with_profile(&Areas::none())).is_empty());
            assert!(Arc::ptr_eq(&chat.with_profile(&Areas::All), &shared));
            // A search in one area.
            let hits = shared
                .search_in("invoice", Filter::Docs, 1, &only(&["sales"]))
                .hits;
            assert_eq!(hits[0].chunk.path, offer);
        }
    }

    #[test]
    fn documents_are_added_to_an_area() {
        let project = Project::new();
        let index = project.index();
        project.write("incoming/manual.md", "# Manual\n");
        project.write("user-docs/SAP/old.md", "# Old\n");
        let add = |area, path: &str| {
            index.add_documents(Source::UserDoc, Some(area), &project.root().join(path))
        };
        // The area is there with other case.
        let copied = add("sap", "incoming/manual.md").unwrap();
        assert_eq!(copied, [project.root().join("user-docs/SAP/manual.md")]);
        let copied = add("sales", "incoming").unwrap();
        assert_eq!(
            copied,
            [project.root().join("user-docs/sales/incoming/manual.md")]
        );
        assert!(add("../out", "incoming/manual.md").is_err());
    }

    #[test]
    fn documents_are_added_listed_and_removed() {
        let project = Project::new();
        let index = project.index();
        project.write("incoming/manual.md", "# Manual\n");
        project.write("incoming/sub/notes.txt", "notes\n");
        project.write("incoming/image.png", "png");
        project.write("incoming/.hidden.md", "hidden");

        let copied = index
            .add_documents(
                Source::UserDoc,
                None,
                &project.root().join("incoming/manual.md"),
            )
            .unwrap();
        assert_eq!(copied, vec![project.root().join("user-docs/manual.md")]);
        let copied = index
            .add_documents(Source::ProjectDoc, None, &project.root().join("incoming"))
            .unwrap();
        assert_eq!(copied.len(), 2);
        let error = index
            .add_documents(
                Source::ProjectDoc,
                None,
                &project.root().join("incoming/image.png"),
            )
            .unwrap_err();
        assert!(error.to_string().contains("not a supported document"));

        let names: Vec<(Source, String)> = index
            .documents()
            .into_iter()
            .map(|doc| (doc.source, doc.name))
            .collect();
        assert_eq!(
            names,
            vec![
                (Source::ProjectDoc, "billing.md".to_string()),
                (Source::ProjectDoc, "incoming/manual.md".to_string()),
                (Source::ProjectDoc, "incoming/sub/notes.txt".to_string()),
                (Source::UserDoc, "login.txt".to_string()),
                (Source::UserDoc, "manual.md".to_string()),
            ]
        );
        // A bare file name finds the project document first.
        let removed = index.remove_document("manual.md", None).unwrap();
        assert_eq!(
            removed,
            project.root().join(".persuader/docs/incoming/manual.md")
        );
        let removed = index
            .remove_document("manual.md", Some(Source::UserDoc))
            .unwrap();
        assert_eq!(removed, project.root().join("user-docs/manual.md"));
        assert!(index.remove_document("manual.md", None).is_err());
    }

    #[test]
    fn vector_cache_round_trips_and_rejects_damage() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("rag/cache.bin");
        let mut vectors = HashMap::new();
        vectors.insert(7u64, vec![0.5f32, -1.0]);
        save_vectors(&file, "model", &vectors).unwrap();
        assert_eq!(load_vectors(&file, "model"), Some(vectors));
        assert_eq!(load_vectors(&file, "other"), None);
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, &bytes[..bytes.len() - 3]).unwrap();
        assert_eq!(load_vectors(&file, "model"), None);
    }

    #[test]
    fn filters_parse() {
        assert_eq!(Filter::parse(""), Some(Filter::All));
        assert_eq!(Filter::parse("Docs"), Some(Filter::Docs));
        assert_eq!(Filter::parse("code"), Some(Filter::Code));
        assert_eq!(Filter::parse("tests"), None);
    }

    /// The question means nothing to the model, only its words tell the passages apart.
    #[test]
    fn exact_names_are_found_whatever_they_mean() {
        let project = Project::new();
        for number in 0..20 {
            let text = format!("# Part {number}\n\nEvery invoice has a number.\n");
            project.write(&format!(".persuader/docs/part-{number}.md"), &text);
        }
        project.write(
            ".persuader/docs/errors.md",
            "# Errors\n\nORA-01555: the login lasted too long.\n",
        );
        let index = project.index().with_embedder(TopicEmbedder::new("topics"));
        let query = "what does ora-01555 mean?";
        let (context, result) = index.turn_context(query, 1000);
        assert!(result.semantic);
        assert_eq!(result.warning, None);
        assert!(context.excerpts.contains("lasted too long"), "{result:?}");
        let hits = index.search("01555", Filter::Docs, 3).hits;
        assert_eq!(hits[0].chunk.path, ".persuader/docs/errors.md");
        // Without shared words the meaning decides, on the same scale as before.
        let hits = index.search("invoices", Filter::Docs, 3).hits;
        assert!((hits[0].score - 1.0).abs() < 1e-5, "{hits:?}");
    }
}
