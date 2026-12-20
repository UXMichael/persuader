//! Repository map: a ranked, token-budgeted outline of the definitions in the repository.
//!
//! Definitions and references are extracted with tree-sitter tags queries for the compiled-in
//! grammars (see the `lang-*` cargo features); ABAP files use a statement scanner (`abap.rs`),
//! other files fall back to a regex. Files are ranked with a personalized PageRank over "file A
//! references a name defined in file B" edges, similar to aider's repo map.

mod abap;

use anyhow::Result;
use regex::Regex;
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;
use tree_sitter_tags::{TagsConfiguration, TagsContext};

/// Files larger than this are skipped (usually generated or minified).
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_SIGNATURE_CHARS: usize = 200;
const DAMPING: f64 = 0.85;
const PAGERANK_ITERATIONS: usize = 40;

/// Names so common that a shared occurrence says little about how two files are related.
const GENERIC_NAMES: &[&str] = &[
    "__init__",
    "add",
    "append",
    "apply",
    "as_ref",
    "as_str",
    "build",
    "call",
    "clear",
    "clone",
    "close",
    "constructor",
    "contains",
    "data",
    "default",
    "drop",
    "equals",
    "error",
    "expect",
    "fmt",
    "format",
    "from",
    "get",
    "hashCode",
    "init",
    "insert",
    "into",
    "is_empty",
    "iter",
    "len",
    "length",
    "log",
    "main",
    "map",
    "name",
    "new",
    "next",
    "open",
    "parse",
    "path",
    "pop",
    "print",
    "push",
    "read",
    "remove",
    "run",
    "send",
    "set",
    "size",
    "test",
    "toString",
    "to_string",
    "unwrap",
    "update",
    "value",
    "write",
];

// Extra query patterns. Patterns placed before the bundled query win when they capture the same
// name node, patterns placed after it only add tags for nodes the bundled query ignores.
#[allow(dead_code)]
const RUST_PREFIX: &str = r#"
(impl_item type: (type_identifier) @name) @definition.impl
(impl_item type: (generic_type type: (type_identifier) @name)) @definition.impl
"#;
#[allow(dead_code)]
const RUST_EXTRA: &str = r#"
(type_identifier) @name @reference.type
(use_declaration argument: (scoped_identifier name: (identifier) @name)) @reference.use
(use_list (identifier) @name) @reference.use
(use_list (scoped_identifier name: (identifier) @name)) @reference.use
(use_as_clause path: (scoped_identifier name: (identifier) @name)) @reference.use
"#;
#[allow(dead_code)]
const PYTHON_EXTRA: &str = r#"
(type (identifier) @name) @reference.type
(class_definition superclasses: (argument_list (identifier) @name)) @reference.class
(import_from_statement name: (dotted_name (identifier) @name)) @reference.import
"#;
#[allow(dead_code)]
const JAVASCRIPT_EXTRA: &str = r#"
(import_specifier name: (identifier) @name) @reference.import
"#;
#[allow(dead_code)]
const TYPED_EXTRA: &str = r#"
(type_identifier) @name @reference.type
"#;
#[allow(dead_code)]
const C_EXTRA: &str = r#"
(call_expression function: (identifier) @name) @reference.call
(call_expression function: (field_expression field: (field_identifier) @name)) @reference.call
(type_identifier) @name @reference.type
"#;
#[allow(dead_code)]
const CPP_EXTRA: &str = r#"
(call_expression function: (qualified_identifier name: (identifier) @name)) @reference.call
"#;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Lang {
    C,
    Cpp,
    Go,
    Java,
    JavaScript,
    Python,
    Rust,
    TypeScript,
    Tsx,
}

impl Lang {
    fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "c" | "h" => Self::C,
            "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" | "h++" => Self::Cpp,
            "go" => Self::Go,
            "java" => Self::Java,
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "py" | "pyi" => Self::Python,
            "rs" => Self::Rust,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            _ => return None,
        })
    }

    /// Grammar, tags query and locals query; `None` if the grammar is not compiled in.
    fn queries(self) -> Option<(tree_sitter::Language, String, &'static str)> {
        match self {
            #[cfg(feature = "lang-c")]
            Self::C => Some((
                tree_sitter_c::LANGUAGE.into(),
                format!("{}\n{C_EXTRA}", tree_sitter_c::TAGS_QUERY),
                "",
            )),
            #[cfg(feature = "lang-cpp")]
            Self::Cpp => Some((
                tree_sitter_cpp::LANGUAGE.into(),
                format!("{}\n{C_EXTRA}\n{CPP_EXTRA}", tree_sitter_cpp::TAGS_QUERY),
                "",
            )),
            #[cfg(feature = "lang-go")]
            Self::Go => Some((
                tree_sitter_go::LANGUAGE.into(),
                tree_sitter_go::TAGS_QUERY.to_string(),
                "",
            )),
            #[cfg(feature = "lang-java")]
            Self::Java => Some((
                tree_sitter_java::LANGUAGE.into(),
                format!("{}\n{TYPED_EXTRA}", tree_sitter_java::TAGS_QUERY),
                "",
            )),
            #[cfg(feature = "lang-javascript")]
            Self::JavaScript => Some((
                tree_sitter_javascript::LANGUAGE.into(),
                format!("{}\n{JAVASCRIPT_EXTRA}", tree_sitter_javascript::TAGS_QUERY),
                tree_sitter_javascript::LOCALS_QUERY,
            )),
            #[cfg(feature = "lang-python")]
            Self::Python => Some((
                tree_sitter_python::LANGUAGE.into(),
                format!("{}\n{PYTHON_EXTRA}", tree_sitter_python::TAGS_QUERY),
                "",
            )),
            #[cfg(feature = "lang-rust")]
            Self::Rust => Some((
                tree_sitter_rust::LANGUAGE.into(),
                format!(
                    "{RUST_PREFIX}\n{}\n{RUST_EXTRA}",
                    tree_sitter_rust::TAGS_QUERY
                ),
                "",
            )),
            // The TypeScript query only covers TypeScript-specific syntax and is meant to be
            // combined with the JavaScript query.
            #[cfg(feature = "lang-typescript")]
            Self::TypeScript | Self::Tsx => Some((
                if self == Self::Tsx {
                    tree_sitter_typescript::LANGUAGE_TSX.into()
                } else {
                    tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
                },
                format!(
                    "{}\n{}\n{JAVASCRIPT_EXTRA}\n{TYPED_EXTRA}",
                    tree_sitter_javascript::TAGS_QUERY,
                    tree_sitter_typescript::TAGS_QUERY
                ),
                tree_sitter_typescript::LOCALS_QUERY,
            )),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }
}

thread_local! {
    // `TagsConfiguration` is neither `Send` nor `Sync`, so configurations are compiled per thread.
    static CONFIGS: RefCell<HashMap<Lang, Option<Rc<TagsConfiguration>>>> = RefCell::new(HashMap::new());
    static CONTEXT: RefCell<TagsContext> = RefCell::new(TagsContext::new());
}

fn tags_config(lang: Lang) -> Option<Rc<TagsConfiguration>> {
    CONFIGS.with(|configs| {
        configs
            .borrow_mut()
            .entry(lang)
            .or_insert_with(|| {
                let (language, tags, locals) = lang.queries()?;
                TagsConfiguration::new(language, &tags, locals)
                    .ok()
                    .map(Rc::new)
            })
            .clone()
    })
}

/// A definition in the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub file: PathBuf,
    /// 1-based line of the name.
    pub line: usize,
    /// Syntax kind, e.g. `function`, `method`, `class`, `impl`.
    pub kind: String,
    /// The definition's header, whitespace-collapsed and without its body.
    pub signature: String,
    /// 1-based line range of the whole definition, used for nesting.
    pub start_line: usize,
    pub end_line: usize,
}

impl Tag {
    /// Containers (Rust `impl` blocks) give context to nested definitions but define no name.
    fn is_container(&self) -> bool {
        self.kind == "impl"
    }

    fn encloses(&self, other: &Tag) -> bool {
        self.start_line <= other.start_line
            && self.end_line >= other.end_line
            && (self.start_line, other.end_line) != (other.start_line, self.end_line)
    }
}

#[derive(Debug, Default, Clone)]
struct FileTags {
    definitions: Vec<Tag>,
    references: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct RepoMap {
    pub tags: Vec<Tag>,
    pub ranks: HashMap<PathBuf, f64>,
    references: HashMap<PathBuf, Vec<String>>,
    tag_ranks: Vec<f64>,
    chat_files: HashSet<PathBuf>,
}

impl RepoMap {
    pub fn build(root: &Path, files: &[PathBuf]) -> Result<Self> {
        let mut map = Self::default();
        for file in files {
            let (path, relative) = paths(root, file);
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if metadata.is_file() && metadata.len() <= MAX_FILE_BYTES {
                map.add_file(relative, &extract(&path, file));
            }
        }
        map.rank(&[], &HashSet::new());
        Ok(map)
    }

    fn add_file(&mut self, relative: PathBuf, tags: &FileTags) {
        self.tags.extend(tags.definitions.iter().map(|tag| Tag {
            file: relative.clone(),
            ..tag.clone()
        }));
        self.references.insert(relative, tags.references.clone());
    }

    /// Ranks files and definitions. Files in the chat and names or files mentioned by the user
    /// are weighted higher; chat files themselves are left out of the rendered map.
    pub fn rank(&mut self, chat_files: &[PathBuf], mentioned: &HashSet<String>) {
        let chat_files: HashSet<PathBuf> = chat_files.iter().cloned().collect();
        let paths: Vec<PathBuf> = self
            .tags
            .iter()
            .map(|tag| tag.file.clone())
            .chain(self.references.keys().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let index: HashMap<&PathBuf, usize> = paths
            .iter()
            .enumerate()
            .map(|(i, path)| (path, i))
            .collect();

        let mut defines: HashMap<&str, BTreeSet<usize>> = HashMap::new();
        let mut references: HashMap<&str, BTreeMap<usize, usize>> = HashMap::new();
        for tag in &self.tags {
            let file = index[&tag.file];
            if tag.is_container() {
                // `impl Foo` in one file uses the type `Foo` defined in another.
                *references
                    .entry(&tag.name)
                    .or_default()
                    .entry(file)
                    .or_default() += 1;
            } else {
                defines.entry(&tag.name).or_default().insert(file);
            }
        }
        for (path, names) in &self.references {
            let file = index[path];
            for name in names {
                *references.entry(name).or_default().entry(file).or_default() += 1;
            }
        }

        struct Edge<'a> {
            from: usize,
            to: usize,
            weight: f64,
            name: &'a str,
        }
        let mut edges = Vec::new();
        for (name, definers) in &defines {
            let Some(referencers) = references.get(name) else {
                continue;
            };
            let mut multiplier = 1.0;
            if mentioned.contains(*name) {
                multiplier *= 10.0;
            }
            if is_descriptive(name) {
                multiplier *= 10.0;
            }
            if name.starts_with('_') {
                multiplier *= 0.1;
            }
            if definers.len() > 5 {
                multiplier *= 0.1;
            }
            if GENERIC_NAMES.contains(name) || name.len() < 3 {
                multiplier *= 0.05;
            }
            for (&from, &count) in referencers {
                let mut weight = multiplier * (count as f64).sqrt() / definers.len() as f64;
                if chat_files.contains(&paths[from]) {
                    weight *= 50.0;
                }
                for &to in definers {
                    if to != from {
                        edges.push(Edge {
                            from,
                            to,
                            weight,
                            name,
                        });
                    }
                }
            }
        }

        let count = paths.len();
        let mut personalization: Vec<f64> = paths
            .iter()
            .map(|path| {
                let model = crate::utils::model_path(path);
                let file_name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if chat_files.contains(path)
                    || mentioned.contains(&model)
                    || mentioned.contains(file_name)
                {
                    1.0
                } else {
                    0.0
                }
            })
            .collect();
        let total: f64 = personalization.iter().sum();
        if total == 0.0 {
            personalization = vec![1.0 / count.max(1) as f64; count];
        } else {
            personalization.iter_mut().for_each(|value| *value /= total);
        }

        let mut outgoing = vec![0.0; count];
        for edge in &edges {
            outgoing[edge.from] += edge.weight;
        }
        let mut file_ranks = vec![1.0 / count.max(1) as f64; count];
        for _ in 0..PAGERANK_ITERATIONS {
            let dangling: f64 = (0..count)
                .filter(|&i| outgoing[i] == 0.0)
                .map(|i| file_ranks[i])
                .sum();
            let mut next: Vec<f64> = personalization
                .iter()
                .map(|value| (1.0 - DAMPING + DAMPING * dangling) * value)
                .collect();
            for edge in &edges {
                next[edge.to] +=
                    DAMPING * file_ranks[edge.from] * edge.weight / outgoing[edge.from];
            }
            file_ranks = next;
        }

        // Spread each file's rank over the definitions it references.
        let mut definition_ranks: HashMap<(usize, &str), f64> = HashMap::new();
        for edge in &edges {
            *definition_ranks.entry((edge.to, edge.name)).or_default() +=
                file_ranks[edge.from] * edge.weight / outgoing[edge.from];
        }
        let tag_ranks: Vec<f64> = self
            .tags
            .iter()
            .map(|tag| {
                let file = index[&tag.file];
                let rank = definition_ranks
                    .get(&(file, tag.name.as_str()))
                    .copied()
                    .unwrap_or_default()
                    + file_ranks[file] * 1e-3;
                if mentioned.contains(&tag.name) {
                    rank * 10.0
                } else {
                    rank
                }
            })
            .collect();
        let ranks = paths.iter().cloned().zip(file_ranks).collect();
        self.tag_ranks = tag_ranks;
        self.ranks = ranks;
        self.chat_files = chat_files;
    }

    /// Renders as many of the highest ranked definitions as fit into `token_budget`.
    pub fn render(&self, token_budget: usize) -> String {
        let mut order: Vec<usize> = (0..self.tags.len())
            .filter(|&i| {
                !self.tags[i].is_container() && !self.chat_files.contains(&self.tags[i].file)
            })
            .collect();
        order.sort_by(|&a, &b| {
            let rank = |i: usize| self.tag_ranks.get(i).copied().unwrap_or_default();
            rank(b)
                .total_cmp(&rank(a))
                .then_with(|| self.tags[a].file.cmp(&self.tags[b].file))
                .then_with(|| self.tags[a].line.cmp(&self.tags[b].line))
        });
        let mut by_file: HashMap<&PathBuf, Vec<usize>> = HashMap::new();
        for (i, tag) in self.tags.iter().enumerate() {
            by_file.entry(&tag.file).or_default().push(i);
        }
        // Binary search for the largest prefix of the ranking that fits.
        let (mut low, mut high) = (0, order.len());
        let mut best = String::new();
        while low < high {
            let middle = (low + high).div_ceil(2);
            let text = self.render_tags(&order[..middle], &by_file);
            if crate::utils::estimate_tokens(&text) <= token_budget {
                best = text;
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        best
    }

    fn render_tags(&self, selected: &[usize], by_file: &HashMap<&PathBuf, Vec<usize>>) -> String {
        let mut files: Vec<&PathBuf> = Vec::new();
        let mut chosen: HashMap<&PathBuf, BTreeSet<usize>> = HashMap::new();
        for &i in selected {
            let file = &self.tags[i].file;
            if !chosen.contains_key(file) {
                files.push(file);
            }
            chosen.entry(file).or_default().insert(i);
        }
        let mut rendered = String::new();
        for file in files {
            let siblings = &by_file[file];
            let mut shown: BTreeSet<usize> = chosen[file].clone();
            // Show enclosing classes and impl blocks as context for nested definitions.
            for &i in &chosen[file] {
                shown.extend(
                    siblings
                        .iter()
                        .filter(|&&other| self.tags[other].encloses(&self.tags[i])),
                );
            }
            let mut shown: Vec<usize> = shown.into_iter().collect();
            shown.sort_by_key(|&i| {
                (
                    self.tags[i].start_line,
                    std::cmp::Reverse(self.tags[i].end_line),
                    i,
                )
            });
            rendered.push_str(&format!("{}:\n", crate::utils::model_path(file)));
            let mut last_line = String::new();
            for &i in &shown {
                let tag = &self.tags[i];
                let depth = shown
                    .iter()
                    .filter(|&&other| other != i && self.tags[other].encloses(tag))
                    .count();
                let line = format!("{}{}\n", "  ".repeat(depth + 1), tag.signature);
                if line != last_line {
                    rendered.push_str(&line);
                }
                last_line = line;
            }
        }
        rendered
    }
}

/// Reuses parsed files between turns and the last rendered map while nothing changed.
#[derive(Debug, Default)]
pub struct RepoMapCache {
    files: HashMap<PathBuf, (Option<SystemTime>, u64, Arc<FileTags>)>,
    last: Option<(u64, String)>,
}

impl RepoMapCache {
    pub fn render(
        &mut self,
        root: &Path,
        files: &[PathBuf],
        chat_files: &[PathBuf],
        mentioned: &HashSet<String>,
        token_budget: usize,
    ) -> String {
        let mut hasher = DefaultHasher::new();
        let mut current = Vec::new();
        for file in files {
            let (path, relative) = paths(root, file);
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
                continue;
            }
            let stamp = (metadata.modified().ok(), metadata.len());
            (&relative, stamp).hash(&mut hasher);
            let tags = match self.files.get(&relative) {
                Some((modified, len, tags)) if (*modified, *len) == stamp => tags.clone(),
                _ => {
                    let tags = Arc::new(extract(&path, file));
                    self.files
                        .insert(relative.clone(), (stamp.0, stamp.1, tags.clone()));
                    tags
                }
            };
            current.push((relative, tags));
        }
        let mut chat: Vec<&PathBuf> = chat_files.iter().collect();
        chat.sort();
        let mut words: Vec<&String> = mentioned.iter().collect();
        words.sort();
        (chat, words, token_budget).hash(&mut hasher);
        let key = hasher.finish();
        if let Some((last_key, text)) = &self.last
            && *last_key == key
        {
            return text.clone();
        }

        let seen: HashSet<&PathBuf> = current.iter().map(|(path, _)| path).collect();
        self.files.retain(|path, _| seen.contains(path));
        let mut map = RepoMap::default();
        for (relative, tags) in &current {
            map.add_file(relative.clone(), tags);
        }
        map.rank(chat_files, mentioned);
        let text = map.render(token_budget);
        self.last = Some((key, text.clone()));
        text
    }
}

/// Identifiers and file names in a user message, used to personalize the ranking. Identifiers
/// with capitals are added in lowercase as well, because ABAP names are stored lowercased
/// (`ZCL_FOO` in a message matches the class `zcl_foo`).
pub fn mentioned_words(text: &str) -> HashSet<String> {
    let mut words: HashSet<String> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| word.len() >= 3)
        .flat_map(|word| {
            let lower = word.to_ascii_lowercase();
            let lower = (lower != word).then_some(lower);
            std::iter::once(word.to_string()).chain(lower)
        })
        .collect();
    words.extend(
        text.split_whitespace()
            .map(|word| word.trim_matches(|c: char| "`'\"()[]{}<>,;:!?".contains(c)))
            .map(|word| word.trim_end_matches('.').replace('\\', "/"))
            .filter(|word| word.contains('.') || word.contains('/')),
    );
    words
}

/// Source files without a tags query that the regex fallback still reads well enough for the
/// semantic search index ([`crate::context::rag`]).
const REGEX_SOURCE_EXTENSIONS: &[&str] = &[
    "cs", "kt", "kts", "swift", "rb", "php", "scala", "lua", "dart", "ex", "exs", "vb", "fs",
];

/// Whether `file` is source code whose definitions can be extracted (by extension).
pub fn is_source_file(file: &Path) -> bool {
    abap::is_abap(file)
        || Lang::from_path(file).is_some()
        || file
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                REGEX_SOURCE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
            })
}

/// The definitions in the file at `path` (`file` is its name as listed, used to pick the parser).
pub fn definitions(path: &Path, file: &Path) -> Vec<Tag> {
    extract(path, file).definitions
}

fn paths(root: &Path, file: &Path) -> (PathBuf, PathBuf) {
    let path = if file.is_absolute() {
        file.to_path_buf()
    } else {
        root.join(file)
    };
    let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
    (path, relative)
}

fn is_descriptive(name: &str) -> bool {
    let has_lower = name.chars().any(|c| c.is_lowercase());
    let has_upper = name.chars().any(|c| c.is_uppercase());
    name.len() >= 8 && (name.contains('_') || name.contains('-') || (has_lower && has_upper))
}

fn extract(path: &Path, file: &Path) -> FileTags {
    let Ok(source) = fs::read(path) else {
        return FileTags::default();
    };
    if abap::is_abap(file) {
        return abap::extract(&String::from_utf8_lossy(&source));
    }
    Lang::from_path(file)
        .and_then(tags_config)
        .and_then(|config| extract_with_tree_sitter(&config, &source))
        .unwrap_or_else(|| extract_with_regex(&String::from_utf8_lossy(&source)))
}

fn extract_with_tree_sitter(config: &TagsConfiguration, source: &[u8]) -> Option<FileTags> {
    let line_starts: Vec<usize> = std::iter::once(0).chain(memchr_lines(source)).collect();
    let line_of = |byte: usize| line_starts.partition_point(|&start| start <= byte);
    CONTEXT.with(|context| {
        let mut context = context.borrow_mut();
        let (tags, _has_error) = context.generate_tags(config, source, None).ok()?;
        let mut result = FileTags::default();
        for tag in tags.flatten() {
            let name = String::from_utf8_lossy(&source[tag.name_range.clone()]).to_string();
            if !tag.is_definition {
                result.references.push(name);
                continue;
            }
            result.definitions.push(Tag {
                name,
                file: PathBuf::new(),
                line: tag.span.start.row + 1,
                kind: config.syntax_type_name(tag.syntax_type_id).to_string(),
                signature: signature(source, tag.line_range.start),
                start_line: line_of(tag.range.start),
                end_line: line_of(tag.range.end.saturating_sub(1).max(tag.range.start)),
            });
        }
        // Inline test modules (Rust `mod tests`) are noise for the map.
        let test_modules: Vec<(usize, usize)> = result
            .definitions
            .iter()
            .filter(|tag| tag.kind == "module" && matches!(tag.name.as_str(), "test" | "tests"))
            .map(|tag| (tag.start_line, tag.end_line))
            .collect();
        result.definitions.retain(|tag| {
            !test_modules
                .iter()
                .any(|(start, end)| *start <= tag.start_line && tag.end_line <= *end)
        });
        Some(result)
    })
}

fn memchr_lines(source: &[u8]) -> impl Iterator<Item = usize> + '_ {
    source
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n')
        .map(|(i, _)| i + 1)
}

/// The definition header starting at `start`: up to the body (`{`), a `;`, a trailing `:`
/// (Python) or the end of the line, continuing over lines while brackets are open.
fn signature(source: &[u8], start: usize) -> String {
    let end = source.len().min(start + 1000);
    let bytes = &source[start..end];
    let mut depth = 0i32;
    let mut stop = bytes.len();
    for (i, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' if depth <= 0 => {
                stop = i;
                break;
            }
            b';' if depth <= 0 => {
                stop = i + 1;
                break;
            }
            b'\n' if depth <= 0 => {
                stop = i;
                break;
            }
            b':' if depth <= 0 && matches!(bytes.get(i + 1), None | Some(b'\n' | b'\r')) => {
                stop = i + 1;
                break;
            }
            _ => {}
        }
    }
    let text = String::from_utf8_lossy(&bytes[..stop]);
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > MAX_SIGNATURE_CHARS {
        let cut: String = collapsed.chars().take(MAX_SIGNATURE_CHARS).collect();
        format!("{cut}…")
    } else {
        collapsed
    }
}

fn extract_with_regex(source: &str) -> FileTags {
    static DEFINITION: OnceLock<Regex> = OnceLock::new();
    static IDENTIFIER: OnceLock<Regex> = OnceLock::new();
    let definition = DEFINITION.get_or_init(|| {
        Regex::new(
            r"(?m)^\s*(?:(?:pub|export|public|private|protected|static|async|abstract|final)\s+)*(?:fn|struct|enum|trait|type|const|static|def|class|function|interface|module|func|sub)\s+([A-Za-z_$][\w$]*)",
        )
        .expect("valid definition regex")
    });
    let identifier = IDENTIFIER.get_or_init(|| {
        Regex::new(r"\b[A-Za-z_][A-Za-z0-9_]{2,}\b").expect("valid identifier regex")
    });
    let mut result = FileTags::default();
    for captures in definition.captures_iter(source) {
        let (Some(whole), Some(name)) = (captures.get(0), captures.get(1)) else {
            continue;
        };
        let line = source[..name.start()]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1;
        let line_start = source[..whole.end()].rfind('\n').map_or(0, |i| i + 1);
        result.definitions.push(Tag {
            name: name.as_str().to_string(),
            file: PathBuf::new(),
            line,
            kind: "definition".to_string(),
            signature: signature(source.as_bytes(), line_start),
            start_line: line,
            end_line: line,
        });
    }
    let defined: HashSet<&str> = result
        .definitions
        .iter()
        .map(|tag| tag.name.as_str())
        .collect();
    result.references = identifier
        .find_iter(source)
        .map(|m| m.as_str())
        .filter(|word| !defined.contains(word))
        .map(str::to_string)
        .collect();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, name: &str, content: &str) -> PathBuf {
        let path = root.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
        PathBuf::from(name)
    }

    #[test]
    fn extracts_and_ranks_definition_tags() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("a.rs"),
            "pub struct Widget;\npub fn make() { Widget; }",
        )
        .unwrap();
        fs::write(temp.path().join("b.rs"), "pub fn use_it() { Widget; }").unwrap();
        let map = RepoMap::build(temp.path(), &["a.rs".into(), "b.rs".into()]).unwrap();
        assert!(map.tags.iter().any(|tag| tag.name == "Widget"));
        assert!(!map.render(100).is_empty());
    }

    #[test]
    fn abap_map_nests_methods_under_classes_and_matches_names_case_insensitively() {
        let temp = tempfile::tempdir().unwrap();
        let files = vec![
            write(
                temp.path(),
                "src/zcl_flight_store.clas.abap",
                "CLASS zcl_flight_store DEFINITION PUBLIC.\n  PUBLIC SECTION.\n    METHODS load_flights IMPORTING iv_carrier TYPE s_carr_id.\nENDCLASS.\nCLASS zcl_flight_store IMPLEMENTATION.\n  METHOD load_flights.\n  ENDMETHOD.\nENDCLASS.\n",
            ),
            write(
                temp.path(),
                "src/zflight_report.prog.abap",
                "REPORT zflight_report.\nDATA(lo_store) = NEW ZCL_FLIGHT_STORE( ).\nlo_store->LOAD_FLIGHTS( 'LH' ).\n",
            ),
            write(
                temp.path(),
                "src/zcl_unused.clas.abap",
                "CLASS zcl_unused DEFINITION.\nENDCLASS.\n",
            ),
        ];
        let map = RepoMap::build(temp.path(), &files).unwrap();
        let store = PathBuf::from("src/zcl_flight_store.clas.abap");
        let unused = PathBuf::from("src/zcl_unused.clas.abap");
        assert!(map.ranks[&store] > map.ranks[&unused]);

        let rendered = map.render(1000);
        assert!(
            rendered.starts_with(
                "src/zcl_flight_store.clas.abap:\n  CLASS zcl_flight_store DEFINITION PUBLIC\n    METHODS load_flights IMPORTING iv_carrier TYPE s_carr_id\n"
            ),
            "{rendered}"
        );
        assert!(mentioned_words("Fix ZCL_FLIGHT_STORE please").contains("zcl_flight_store"));
    }

    #[test]
    #[cfg(feature = "lang-rust")]
    fn rust_map_shows_signatures_nested_under_impl_and_ranks_used_files_first() {
        let temp = tempfile::tempdir().unwrap();
        let files = vec![
            write(
                temp.path(),
                "src/widget.rs",
                "/// A widget.\n#[derive(Debug)]\npub struct Widget {\n    width: usize,\n}\n\nimpl Widget {\n    pub fn render(\n        &self,\n        width: usize,\n    ) -> String {\n        String::new()\n    }\n}\n\n#[cfg(test)]\nmod tests {\n    fn test_helper() -> Widget {\n        Widget { width: 1 }\n    }\n}\n",
            ),
            write(
                temp.path(),
                "src/main.rs",
                "use crate::widget::Widget;\n\nfn show(widget: &Widget) -> String {\n    widget.render(80)\n}\n",
            ),
            write(temp.path(), "src/unused.rs", "pub fn lonely_helper() {}\n"),
        ];
        let map = RepoMap::build(temp.path(), &files).unwrap();
        let widget = PathBuf::from("src/widget.rs");
        let unused = PathBuf::from("src/unused.rs");
        assert!(map.ranks[&widget] > map.ranks[&unused]);

        let rendered = map.render(1000);
        assert!(rendered.starts_with("src/widget.rs:\n"), "{rendered}");
        assert!(rendered.contains("\n  pub struct Widget\n"), "{rendered}");
        assert!(rendered.contains("\n  impl Widget\n"), "{rendered}");
        assert!(
            rendered.contains("\n    pub fn render( &self, width: usize, ) -> String\n"),
            "{rendered}"
        );
        assert!(!rendered.contains("derive"), "{rendered}");
        assert!(!rendered.contains("test_helper"), "{rendered}");
        assert!(!rendered.contains("///"), "{rendered}");
    }

    #[test]
    #[cfg(feature = "lang-python")]
    fn chat_files_are_omitted_and_mentions_boost_ranking() {
        let temp = tempfile::tempdir().unwrap();
        let files = vec![
            write(
                temp.path(),
                "a.py",
                "def parse_config_file(path):\n    return path\n",
            ),
            write(
                temp.path(),
                "b.py",
                "def render_dashboard(data):\n    return data\n",
            ),
            write(
                temp.path(),
                "app.py",
                "from a import parse_config_file\nfrom b import render_dashboard\n\nrender_dashboard(parse_config_file('x'))\n",
            ),
        ];
        let mut map = RepoMap::build(temp.path(), &files).unwrap();
        let mentioned = mentioned_words("Please change render_dashboard to sort rows");
        map.rank(&[PathBuf::from("app.py")], &mentioned);
        let rendered = map.render(1000);
        assert!(!rendered.contains("app.py"), "{rendered}");
        assert!(
            rendered.starts_with("b.py:\n  def render_dashboard(data):\n"),
            "{rendered}"
        );
        assert!(rendered.contains("a.py:"), "{rendered}");
    }

    #[test]
    #[cfg(all(feature = "lang-python", feature = "lang-typescript"))]
    fn python_and_typescript_definitions_are_extracted() {
        let temp = tempfile::tempdir().unwrap();
        let files = vec![
            write(
                temp.path(),
                "shapes.py",
                "class Circle:\n    \"\"\"A circle.\"\"\"\n\n    def area(self) -> float:\n        return 1.0\n",
            ),
            write(
                temp.path(),
                "app.ts",
                "import { Circle } from \"./shapes\";\n\nexport interface Shape {\n  area(): number;\n}\n\nexport class Renderer {\n  render(shapes: Shape[]): string {\n    return \"\";\n  }\n}\n\nexport function main(): void {\n  new Renderer();\n}\n",
            ),
        ];
        let map = RepoMap::build(temp.path(), &files).unwrap();
        let names: HashSet<(&str, &str)> = map
            .tags
            .iter()
            .map(|tag| (tag.file.to_str().unwrap(), tag.name.as_str()))
            .collect();
        for expected in [
            ("shapes.py", "Circle"),
            ("shapes.py", "area"),
            ("app.ts", "Shape"),
            ("app.ts", "Renderer"),
            ("app.ts", "render"),
            ("app.ts", "main"),
        ] {
            assert!(
                names.contains(&expected),
                "missing {expected:?} in {names:?}"
            );
        }
        let rendered = map.render(1000);
        assert!(
            rendered.contains("  class Circle:\n    def area(self) -> float:\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("  export class Renderer\n    render(shapes: Shape[]): string\n"),
            "{rendered}"
        );
    }

    #[test]
    fn every_compiled_grammar_has_a_working_tags_query() {
        let samples: &[(Lang, &str, &str, &str)] = &[
            (
                Lang::C,
                "x.c",
                "struct Point { int x; };\nint area(struct Point p) { return helper(p); }\n",
                "helper",
            ),
            (
                Lang::Cpp,
                "x.cpp",
                "class Shape { public: int area(); };\nint Shape::area() { return util::compute(); }\n",
                "compute",
            ),
            (
                Lang::Go,
                "x.go",
                "package main\n\ntype Point struct{}\n\nfunc Area(p Point) int { return helper(p) }\n",
                "helper",
            ),
            (
                Lang::Java,
                "X.java",
                "class Shape {\n  int area(Point p) { return helper(p); }\n}\n",
                "Point",
            ),
            (
                Lang::JavaScript,
                "x.js",
                "import { helper } from './h';\nclass Shape { area() { return helper(); } }\n",
                "helper",
            ),
            (
                Lang::Python,
                "x.py",
                "class Shape:\n    def area(self) -> Point:\n        return helper()\n",
                "Point",
            ),
            (
                Lang::Rust,
                "x.rs",
                "struct Shape;\nimpl Shape {\n    fn area(&self) -> Point { helper() }\n}\n",
                "Point",
            ),
            (
                Lang::TypeScript,
                "x.ts",
                "class Shape {\n  area(p: Point): number { return helper(p); }\n}\n",
                "Point",
            ),
            (
                Lang::Tsx,
                "x.tsx",
                "export function View(p: Props) { return <div>{helper(p)}</div>; }\n",
                "Props",
            ),
        ];
        for (lang, file, source, reference) in samples {
            if lang.queries().is_none() {
                continue;
            }
            let config =
                tags_config(*lang).unwrap_or_else(|| panic!("query for {lang:?} does not compile"));
            let tags = extract_with_tree_sitter(&config, source.as_bytes()).unwrap();
            assert!(!tags.definitions.is_empty(), "{file}: no definitions");
            assert!(
                tags.references.iter().any(|name| name == reference),
                "{file}: missing reference {reference} in {:?}",
                tags.references
            );
        }
    }

    #[test]
    fn unknown_languages_fall_back_to_regex() {
        let temp = tempfile::tempdir().unwrap();
        let files = vec![write(
            temp.path(),
            "lib.rb",
            "class Greeter\n  def greet_user(name)\n  end\nend\n",
        )];
        let map = RepoMap::build(temp.path(), &files).unwrap();
        assert!(
            map.tags
                .iter()
                .any(|tag| tag.name == "greet_user" && tag.line == 2)
        );
        assert!(map.render(1000).contains("  def greet_user(name)\n"));
    }

    #[test]
    fn render_respects_token_budget() {
        let temp = tempfile::tempdir().unwrap();
        let source: String = (0..200)
            .map(|i| {
                format!("pub fn function_number_{i}(argument: usize) -> usize {{ argument }}\n")
            })
            .collect();
        let files = vec![write(temp.path(), "many.rs", &source)];
        let map = RepoMap::build(temp.path(), &files).unwrap();
        let rendered = map.render(100);
        assert!(!rendered.is_empty());
        assert!(crate::utils::estimate_tokens(&rendered) <= 100);
        assert!(rendered.lines().count() < 200);
    }

    #[test]
    fn cache_reuses_results_and_notices_changes() {
        let temp = tempfile::tempdir().unwrap();
        let files = vec![write(temp.path(), "a.rs", "pub fn first_function() {}\n")];
        let mut cache = RepoMapCache::default();
        let none = HashSet::new();
        let first = cache.render(temp.path(), &files, &[], &none, 1000);
        assert!(first.contains("first_function"));
        assert_eq!(cache.render(temp.path(), &files, &[], &none, 1000), first);
        fs::write(
            temp.path().join("a.rs"),
            "pub fn second_function_renamed() {}\n",
        )
        .unwrap();
        let second = cache.render(temp.path(), &files, &[], &none, 1000);
        assert!(second.contains("second_function_renamed"), "{second}");
    }
}
