//! `read_file`, `find_files` and `search_text`: the model looks at the
//! project itself instead of asking the user to add files to the chat.
//!
//! They run without approval, so they never leave the project folder and the
//! other folders the user has opened ([`crate::folders`]), not through symlinks
//! either. Files that Git ignores, `.env` files and `.git`
//! often hold secrets or build output: finding and searching skip them, and
//! reading one asks the user first.

use super::{Approval, BuiltinTool, integer, parse_args, string};
use crate::folders::{innermost, normalize};
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use ignore::WalkBuilder;
use ignore::overrides::{Override, OverrideBuilder};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DEFAULT_LINES: usize = 1_000;
/// Most characters of a file returned by one call.
const MAX_READ_CHARS: usize = 60_000;
/// Larger files are neither read nor searched.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_FILES: usize = 200;
const DEFAULT_MATCHES: usize = 100;
const MAX_MATCHES: usize = 500;
/// Most characters one search returns: context lines multiply the matches.
const MAX_SEARCH_CHARS: usize = 40_000;
const MAX_CONTEXT_LINES: usize = 10;
/// Longer lines (minified code) are cut in search results.
const MAX_LINE_CHARS: usize = 300;
/// A walk over a huge folder stops here and says so.
const TIME_LIMIT: Duration = Duration::from_secs(20);

pub struct ReadFile;
pub struct FindFiles;
pub struct SearchText;

/// The project folder or another one the user has opened.
#[derive(Clone)]
struct Folder {
    /// With symlinks resolved.
    root: PathBuf,
    /// The path the user has opened it with, which names its files. `None` for the
    /// project folder: its files are named relative to it.
    opened: Option<PathBuf>,
}

impl Folder {
    /// The project folder and those of `others` that can be opened.
    fn all(root: &Path, others: &[PathBuf]) -> Result<Vec<Self>> {
        let project = Self {
            root: root
                .canonicalize()
                .with_context(|| format!("cannot open the project folder {}", root.display()))?,
            opened: None,
        };
        let others = others.iter().filter_map(|path| {
            Some(Self {
                root: path.canonicalize().ok()?,
                opened: Some(path.clone()),
            })
        });
        Ok(std::iter::once(project).chain(others).collect())
    }

    /// How the model and the user see the file `relative` in this folder.
    fn name(&self, relative: &Path) -> String {
        match &self.opened {
            Some(opened) if relative.as_os_str().is_empty() => shown(opened),
            Some(opened) => shown(&opened.join(relative)),
            None => shown(relative),
        }
    }

    /// The rest of a glob that names this folder with its absolute path.
    fn glob_inside<'a>(&self, pattern: &'a str) -> Option<&'a str> {
        let opened = shown(self.opened.as_deref()?);
        pattern
            .strip_prefix(opened.trim_end_matches('/'))?
            .strip_prefix('/')
    }
}

/// A path inside of a folder the user has opened, with symlinks resolved.
pub(super) struct ProjectPath {
    folder: Folder,
    pub(super) full: PathBuf,
}

impl ProjectPath {
    pub(super) fn resolve(root: &Path, others: &[PathBuf], name: &str) -> Result<Self> {
        Self::find(root, others, name, false)
    }

    /// Also a file that does not exist yet.
    pub(super) fn resolve_new(root: &Path, others: &[PathBuf], name: &str) -> Result<Self> {
        Self::find(root, others, name, true)
    }

    fn find(root: &Path, others: &[PathBuf], name: &str, new: bool) -> Result<Self> {
        let outside = || match others {
            [] => anyhow!("`{name}` is outside the project folder"),
            _ => anyhow!("`{name}` is outside the project folder and the other open folders"),
        };
        let folders = Folder::all(root, others)?;
        // Compared as text first: on Windows even looking at a network path
        // (`\\server\share`) signs in to that server.
        let path = normalize(&root.join(name)).ok_or_else(outside)?;
        let inside = folders.iter().any(|folder| {
            let opened = folder.opened.as_deref().unwrap_or(root);
            path.starts_with(normalize(opened).unwrap_or_default())
                || path.starts_with(&folder.root)
        });
        if !inside {
            return Err(outside());
        }
        let full = match path.canonicalize() {
            Ok(full) => full,
            Err(_) if new => {
                resolve_new(&path).with_context(|| format!("cannot write `{name}`"))?
            }
            Err(error) => return Err(error).with_context(|| format!("cannot open `{name}`")),
        };
        let root = innermost(folders.iter().map(|folder| folder.root.as_path()), &full);
        let folder = folders
            .iter()
            .find(|folder| Some(folder.root.as_path()) == root)
            .ok_or_else(outside)?
            .clone();
        Ok(Self { folder, full })
    }

    /// The path in its folder.
    pub(super) fn relative(&self) -> &Path {
        self.full
            .strip_prefix(&self.folder.root)
            .unwrap_or(&self.full)
    }

    /// The path without symlinks resolved, as the files in the chat are named.
    /// `project` is the project folder.
    pub(super) fn opened(&self, project: &Path) -> PathBuf {
        let folder = self.folder.opened.as_deref().unwrap_or(project);
        folder.join(self.relative())
    }

    /// The path for the model and the user.
    pub(super) fn name(&self) -> String {
        self.folder.name(self.relative())
    }

    /// Whether finding and searching skip this path.
    pub(super) fn is_protected(&self) -> bool {
        if self.relative().as_os_str().is_empty() {
            return false;
        }
        // Walks only the folders that lead to the path, so that the same
        // rules apply as in `walk`.
        let target = self.full.clone();
        !walker(&self.folder.root, &self.folder.root)
            .filter_entry(move |entry| {
                target.starts_with(entry.path()) && !is_private(entry.path())
            })
            .build()
            .flatten()
            .any(|entry| entry.path() == self.full)
    }
}

/// The path of a file to create: the folder that exists, resolved, and the rest.
fn resolve_new(path: &Path) -> Result<PathBuf> {
    // A link to nowhere is not followed; writing to it could leave the project.
    if path.symlink_metadata().is_ok() {
        bail!("it is a link to a file that does not exist");
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        bail!("not a file name");
    };
    if cfg!(windows) {
        // Windows drops the ending or reads another stream of the file, so the
        // checks would see another name than the one that is written.
        let name = name.to_string_lossy();
        if name.ends_with(['.', ' ']) || name.contains(':') {
            bail!("`{name}` is not a file name on Windows");
        }
    }
    let parent = match parent.canonicalize() {
        Ok(parent) if parent.is_dir() => parent,
        Ok(_) => bail!("{} is not a folder", parent.display()),
        Err(_) => resolve_new(parent)?,
    };
    Ok(parent.join(name))
}

/// `.git` and `.env` files, but not templates such as `.env.example`.
pub(super) fn is_private(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let template = ["example", "sample", "template"]
        .iter()
        .any(|ending| name.ends_with(ending));
    name == ".git" || name == ".env" || (name.starts_with(".env.") && !template)
}

/// Walks `start` and leaves out what Git ignores, also outside a repository.
fn walker(root: &Path, start: &Path) -> WalkBuilder {
    let mut builder = WalkBuilder::new(start);
    builder
        .hidden(false)
        .require_git(false)
        // Rules above the project only count when it is part of a larger
        // repository.
        .parents(start != root || !root.join(".git").exists())
        .sort_by_file_path(|a, b| a.cmp(b));
    builder
}

/// The files under `start` in `folder` that match `glob`, as (path, name). `others` are
/// folders to leave out, because they are walked on their own.
fn walk(
    folder: Folder,
    start: &Path,
    glob: Option<Override>,
    others: Vec<PathBuf>,
) -> impl Iterator<Item = (PathBuf, String)> + use<> {
    walker(&folder.root, start)
        .filter_entry(move |entry| {
            !is_private(entry.path())
                && (entry.depth() == 0 || !others.iter().any(|other| other == entry.path()))
        })
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(move |entry| {
            let path = entry.into_path();
            let relative = path.strip_prefix(&folder.root).ok()?;
            if let Some(glob) = &glob
                && !glob.matched(relative, false).is_whitelist()
            {
                return None;
            }
            let name = folder.name(relative);
            Some((path, name))
        })
}

/// What finding and searching go through in one of the folders.
struct Search {
    folder: Folder,
    start: PathBuf,
    glob: Option<Override>,
    /// Folders in it that have a search of their own.
    others: Vec<PathBuf>,
}

/// Goes through all folders, or through the one that `pattern` names.
fn searches(root: &Path, others: &[PathBuf], pattern: Option<&str>) -> Result<Vec<Search>> {
    let folders = Folder::all(root, others)?;
    let all: Vec<PathBuf> = folders.iter().map(|folder| folder.root.clone()).collect();
    let named = pattern.and_then(|pattern| {
        folders
            .iter()
            .filter_map(|folder| Some((folder.clone(), folder.glob_inside(pattern)?)))
            // The innermost one leaves the shortest rest.
            .min_by_key(|(_, rest)| rest.len())
    });
    let searches = match named {
        Some((folder, rest)) => vec![(folder, Some(rest))],
        None => folders
            .into_iter()
            .map(|folder| (folder, pattern))
            .collect(),
    };
    searches
        .into_iter()
        .map(|(folder, pattern)| {
            Ok(Search {
                start: folder.root.clone(),
                glob: pattern
                    .map(|pattern| glob(&folder.root, pattern))
                    .transpose()?,
                others: all.clone(),
                folder,
            })
        })
        .collect()
}

/// Only used as a matcher: as the walk's own override, a glob would bring
/// ignored files back.
fn glob(root: &Path, pattern: &str) -> Result<Override> {
    let pattern = pattern.trim_start_matches("./");
    if pattern.starts_with('!') {
        bail!("a glob cannot start with `!`");
    }
    let mut builder = OverrideBuilder::new(root);
    builder
        .add(pattern)
        .with_context(|| format!("invalid glob `{pattern}`"))?;
    Ok(builder.build()?)
}

/// Paths are shown with `/` on every system, as the edit formats expect them.
pub(super) fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

pub(super) fn read_text(path: &Path) -> Result<String> {
    let metadata = path.metadata()?;
    if !metadata.is_file() {
        bail!("not a file; list a folder with `find_files`");
    }
    if metadata.len() > MAX_FILE_BYTES {
        bail!("the file is larger than {} MB", MAX_FILE_BYTES >> 20);
    }
    let bytes = std::fs::read(path)?;
    if bytes.iter().take(8_192).any(|byte| *byte == 0) {
        bail!("this is a binary file");
    }
    Ok(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    })
}

/// Runs file work off the async threads and reports errors as text.
async fn blocking(work: impl FnOnce() -> Result<String> + Send + 'static) -> String {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => format!("Error: {error:#}"),
        Err(error) => format!("Error: the tool failed: {error}"),
    }
}

#[async_trait]
impl BuiltinTool for ReadFile {
    fn name(&self) -> &'static str {
        "read_file"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some(
                "Read a text file of the project. Returns the exact text below one line with the path and the line range. Files ignored by Git and .env files need the user's approval."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path relative to the project folder, or absolute in another open folder"},
                    "offset": {"type": "integer", "description": "1-based first line (default 1)"},
                    "limit": {"type": "integer", "description": "Number of lines (default 1000)"}
                },
                "required": ["path"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.agent_tools
    }

    fn title(&self, args: &Value) -> String {
        format!("read_file {}", string(args, "path").unwrap_or_default())
    }

    fn approval(&self, context: &ToolContext<'_>, args: &Value) -> Approval {
        // A path that cannot be resolved is not read either.
        match string(args, "path")
            .map(|name| ProjectPath::resolve(context.root, context.folders, name))
        {
            Some(Ok(path)) if path.is_protected() => {
                Approval::AskAnyway(format!("read_file {}", path.name()))
            }
            _ => Approval::NotNeeded,
        }
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let args = match parse_args(args_json) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let Some(name) = string(&args, "path").map(str::to_string) else {
            return "Error: missing `path`".to_string();
        };
        let offset = integer(&args, "offset").unwrap_or(1).max(1);
        let limit = integer(&args, "limit").unwrap_or(DEFAULT_LINES).max(1);
        let root = context.root.to_path_buf();
        let others = context.folders.to_vec();
        blocking(move || {
            let path = ProjectPath::resolve(&root, &others, &name)?;
            let text = read_text(&path.full).with_context(|| format!("cannot read `{name}`"))?;
            excerpt(&path.name(), &text, offset, limit)
        })
        .await
    }
}

/// Lines `offset..offset + limit` of a file below a line that names them.
fn excerpt(name: &str, text: &str, offset: usize, limit: usize) -> Result<String> {
    let total = text.lines().count();
    if total == 0 {
        return Ok(format!("{name} is empty"));
    }
    if offset > total {
        bail!("`{name}` has only {total} lines");
    }
    let mut body = String::new();
    let mut chars = 0;
    let mut last = offset - 1;
    let mut cut = false;
    for line in text.split_inclusive('\n').skip(offset - 1).take(limit) {
        let length = line.chars().count();
        if chars + length > MAX_READ_CHARS {
            if body.is_empty() {
                body.extend(line.chars().take(MAX_READ_CHARS));
                last += 1;
                cut = true;
            }
            break;
        }
        chars += length;
        body.push_str(line);
        last += 1;
    }
    let mut header = format!("{name}, lines {offset}-{last} of {total}");
    if cut {
        header.push_str(&format!(
            "; line {last} is cut after {MAX_READ_CHARS} characters"
        ));
    }
    if last < total {
        header.push_str(&format!("; continue with offset {}", last + 1));
    }
    Ok(format!("{header}\n{body}"))
}

#[async_trait]
impl BuiltinTool for FindFiles {
    fn name(&self) -> &'static str {
        "find_files"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some(
                "List the files of the project whose path matches a glob, without files ignored by Git."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Glob relative to the project folder. Without a slash it matches names in every folder: `*.rs`, `src/**/*.{ts,tsx}`, `docs/**`"}
                },
                "required": ["pattern"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.agent_tools
    }

    fn title(&self, args: &Value) -> String {
        format!("find_files {}", string(args, "pattern").unwrap_or_default())
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let args = match parse_args(args_json) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let Some(pattern) = string(&args, "pattern").map(str::to_string) else {
            return "Error: missing `pattern`".to_string();
        };
        let root = context.root.to_path_buf();
        let others = context.folders.to_vec();
        blocking(move || {
            let searches = searches(&root, &others, Some(&pattern))?;
            let deadline = Instant::now() + TIME_LIMIT;
            let mut found = Vec::new();
            let mut total = 0;
            let mut stopped = false;
            // The time limit also counts for files that do not match.
            'searches: for search in searches {
                let (root, glob) = (search.folder.root, search.glob);
                let folder = Folder {
                    root: root.clone(),
                    ..search.folder
                };
                for (path, name) in walk(folder, &root, None, search.others) {
                    if Instant::now() > deadline {
                        stopped = true;
                        break 'searches;
                    }
                    let relative = path.strip_prefix(&root).unwrap_or(&path);
                    if glob
                        .as_ref()
                        .is_some_and(|glob| !glob.matched(relative, false).is_whitelist())
                    {
                        continue;
                    }
                    total += 1;
                    if found.len() < MAX_FILES {
                        found.push(name);
                    }
                }
            }
            let mut text = if found.is_empty() {
                format!("No file matches `{pattern}`.")
            } else {
                found.join("\n")
            };
            if total > found.len() {
                text.push_str(&format!(
                    "\n({} more files; use a narrower pattern)",
                    total - found.len()
                ));
            }
            if stopped {
                text.push_str("\n(Stopped at the time limit; the list is incomplete.)");
            }
            Ok(text)
        })
        .await
    }
}

#[async_trait]
impl BuiltinTool for SearchText {
    fn name(&self) -> &'static str {
        "search_text"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some(
                "Search the text files of the project line by line with a regular expression, without files ignored by Git. Returns the matching lines with line numbers, grouped by file."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Regular expression (Rust syntax, no look-around)"},
                    "path": {"type": "string", "description": "Search only this file or folder"},
                    "glob": {"type": "string", "description": "Search only files that match, e.g. `*.rs`"},
                    "ignore_case": {"type": "boolean", "description": "Ignore upper and lower case (default false)"},
                    "context": {"type": "integer", "description": "Lines shown around each match (default 0)"},
                    "limit": {"type": "integer", "description": "Most matches (default 100)"}
                },
                "required": ["pattern"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.agent_tools
    }

    fn title(&self, args: &Value) -> String {
        format!(
            "search_text {}",
            string(args, "pattern").unwrap_or_default()
        )
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let args = match parse_args(args_json) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let Some(pattern) = string(&args, "pattern").map(str::to_string) else {
            return "Error: missing `pattern`".to_string();
        };
        let root = context.root.to_path_buf();
        let others = context.folders.to_vec();
        blocking(move || search(&root, &others, &pattern, &args)).await
    }
}

fn search(root: &Path, others: &[PathBuf], pattern: &str, args: &Value) -> Result<String> {
    let regex = regex::RegexBuilder::new(pattern)
        .case_insensitive(args.get("ignore_case").and_then(Value::as_bool) == Some(true))
        .build()
        .context("invalid `pattern`")?;
    let files = string(args, "glob");
    let searches = match string(args, "path") {
        None => searches(root, others, files)?,
        Some(path) => {
            let start = ProjectPath::resolve(root, others, path)?;
            if start.is_protected() {
                bail!(
                    "`{}` is ignored by Git or private and is not searched",
                    start.name()
                );
            }
            let files = files.map(|files| start.folder.glob_inside(files).unwrap_or(files));
            vec![Search {
                glob: files
                    .map(|files| glob(&start.folder.root, files))
                    .transpose()?,
                start: start.full,
                folder: start.folder,
                others: Vec::new(),
            }]
        }
    };
    let context = integer(args, "context").unwrap_or(0).min(MAX_CONTEXT_LINES);
    let limit = integer(args, "limit")
        .unwrap_or(DEFAULT_MATCHES)
        .clamp(1, MAX_MATCHES);

    let deadline = Instant::now() + TIME_LIMIT;
    let mut result = String::new();
    let mut matches = 0;
    let mut too_large = 0;
    let mut note = None;
    let files = searches
        .into_iter()
        .flat_map(|search| walk(search.folder, &search.start, search.glob, search.others));
    for (path, name) in files {
        if Instant::now() > deadline {
            note = Some("Stopped at the time limit; the result is incomplete.");
            break;
        }
        if path
            .metadata()
            .is_ok_and(|file| file.len() > MAX_FILE_BYTES)
        {
            too_large += 1;
            continue;
        }
        // Binary and unreadable files have nothing to show.
        let Ok(text) = read_text(&path) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        let mut hits: Vec<usize> = (0..lines.len())
            .filter(|index| regex.is_match(lines[*index]))
            .collect();
        if hits.is_empty() {
            continue;
        }
        let full = matches + hits.len() > limit;
        hits.truncate(limit - matches);
        matches += hits.len();
        if !hits.is_empty() {
            result.push_str(&file_matches(&name, &lines, &hits, context));
        }
        if full || result.len() > MAX_SEARCH_CHARS {
            note = Some("There may be more matches; narrow the search with `path` or `glob`.");
            break;
        }
    }
    if let Some((end, _)) = result.char_indices().nth(MAX_SEARCH_CHARS) {
        result.truncate(end);
        result.push_str("\n[...]\n");
    }
    if matches == 0 {
        result = format!("Nothing matches `{pattern}`.\n");
    }
    if let Some(note) = note {
        result.push_str(&format!("({note})\n"));
    }
    if too_large > 0 {
        result.push_str(&format!(
            "({too_large} files over {} MB were not searched.)\n",
            MAX_FILE_BYTES >> 20
        ));
    }
    Ok(result.trim_end().to_string())
}

/// `12: match` and `13- context` below the file name; `--` marks a gap.
fn file_matches(name: &str, lines: &[&str], hits: &[usize], context: usize) -> String {
    let mut text = format!("{name}\n");
    let mut next = None;
    for (position, hit) in hits.iter().enumerate() {
        let first = hit.saturating_sub(context).max(next.unwrap_or(0));
        // The lines after a match end where the next match begins.
        let end = (hit + context + 1)
            .min(lines.len())
            .min(hits.get(position + 1).copied().unwrap_or(usize::MAX));
        if context > 0 && next.is_some_and(|next| first > next) {
            text.push_str("--\n");
        }
        for (index, line) in lines.iter().enumerate().take(end).skip(first) {
            let mark = if index == *hit { ':' } else { '-' };
            let shown: String = line.chars().take(MAX_LINE_CHARS).collect();
            let more = if shown.len() < line.len() {
                " [...]"
            } else {
                ""
            };
            text.push_str(&format!("{}{mark} {shown}{more}\n", index + 1));
        }
        next = Some(end);
    }
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::OffloadStore;
    use std::fs;

    fn project() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for (name, text) in [
            (".gitignore", "target/\nsecret.txt\n"),
            (".env", "KEY=needle\n"),
            (".env.example", "KEY=\n"),
            (".git/config", "needle\n"),
            ("secret.txt", "needle\n"),
            ("target/out.rs", "needle\n"),
            (
                "src/main.rs",
                "fn main() {\n    needle();\n}\n\nfn Needle() {}\n",
            ),
            ("src/deep/lib.rs", "// nothing\n"),
            ("README.md", "a needle\n"),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fs::write(root.join("image.bin"), b"needle\0").unwrap();
        temp
    }

    async fn call(tool: &dyn BuiltinTool, root: &Path, args: Value) -> String {
        let offload = OffloadStore::default();
        tool.call(&context(&offload, root), &args.to_string()).await
    }

    fn context<'a>(offload: &'a OffloadStore, root: &'a Path) -> ToolContext<'a> {
        ToolContext {
            offload,
            lsp: None,
            root,
            folders: &[],
            memory: None,
            rag: None,
            agent_tools: true,
            can_edit: false,
            skills: None,
            todos: None,
            board: None,
        }
    }

    fn asks(root: &Path, path: &str) -> bool {
        let offload = OffloadStore::default();
        let args = serde_json::json!({ "path": path });
        ReadFile.approval(&context(&offload, root), &args) != Approval::NotNeeded
    }

    #[tokio::test]
    async fn reads_line_ranges_with_the_exact_text() {
        let temp = project();
        let args = serde_json::json!({"path": "src/main.rs", "offset": 2, "limit": 1});
        assert_eq!(
            call(&ReadFile, temp.path(), args).await,
            "src/main.rs, lines 2-2 of 5; continue with offset 3\n    needle();\n"
        );
        fs::write(temp.path().join("crlf.txt"), "a\r\nb").unwrap();
        let args = serde_json::json!({"path": "./src/../crlf.txt"});
        assert_eq!(
            call(&ReadFile, temp.path(), args).await,
            "crlf.txt, lines 1-2 of 2\na\r\nb"
        );
        for (args, error) in [
            (serde_json::json!({}), "missing `path`"),
            (serde_json::json!({"path": "image.bin"}), "binary"),
            (serde_json::json!({"path": "src"}), "find_files"),
            (serde_json::json!({"path": "nope.rs"}), "cannot open"),
            (
                serde_json::json!({"path": "README.md", "offset": 9}),
                "only 1 lines",
            ),
        ] {
            let result = call(&ReadFile, temp.path(), args).await;
            assert!(
                result.starts_with("Error: ") && result.contains(error),
                "{result}"
            );
        }
    }

    #[test]
    fn long_files_are_cut_at_a_line() {
        let text = format!("{}\n", "x".repeat(999)).repeat(100);
        let result = excerpt("a", &text, 1, 1_000).unwrap();
        assert!(result.starts_with("a, lines 1-60 of 100; continue with offset 61\n"));
        let result = excerpt("a", &"x".repeat(MAX_READ_CHARS + 1), 1, 1).unwrap();
        assert!(result.starts_with("a, lines 1-1 of 1; line 1 is cut"));
    }

    #[tokio::test]
    async fn never_leaves_the_project() {
        let temp = project();
        let root = temp.path().join("src");
        let absolute = temp.path().join("README.md");
        for path in [
            "../README.md",
            "deep/../../README.md",
            absolute.to_str().unwrap(),
        ] {
            let args = serde_json::json!({ "path": path });
            let result = call(&ReadFile, &root, args.clone()).await;
            assert!(result.contains("outside the project"), "{result}");
            let args = serde_json::json!({"path": path, "pattern": "needle"});
            let result = call(&SearchText, &root, args).await;
            assert!(result.contains("outside the project"), "{result}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&absolute, root.join("link.md")).unwrap();
            let args = serde_json::json!({"path": "link.md"});
            let result = call(&ReadFile, &root, args).await;
            assert!(result.contains("outside the project"), "{result}");
            let args = serde_json::json!({"pattern": "a needle"});
            let result = call(&SearchText, &root, args).await;
            assert!(result.starts_with("Nothing matches"), "{result}");
        }
    }

    #[test]
    fn asks_before_reading_ignored_and_private_files() {
        let temp = project();
        for path in ["secret.txt", "target/out.rs", ".env", ".git/config"] {
            assert!(asks(temp.path(), path), "{path}");
        }
        for path in ["src/main.rs", ".env.example", ".gitignore"] {
            assert!(!asks(temp.path(), path), "{path}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("secret.txt", temp.path().join("harmless.txt")).unwrap();
            assert!(asks(temp.path(), "harmless.txt"));
        }
    }

    #[tokio::test]
    async fn finds_files_by_glob_without_ignored_ones() {
        let temp = project();
        for (pattern, expected) in [
            ("*.rs", "src/deep/lib.rs\nsrc/main.rs"),
            ("./src/*.rs", "src/main.rs"),
            ("src/**/*.{rs,ts}", "src/deep/lib.rs\nsrc/main.rs"),
            ("secret.txt", "No file matches `secret.txt`."),
            (".env*", ".env.example"),
        ] {
            let args = serde_json::json!({ "pattern": pattern });
            assert_eq!(call(&FindFiles, temp.path(), args).await, expected);
        }
        let args = serde_json::json!({"pattern": "!*.rs"});
        assert!(
            call(&FindFiles, temp.path(), args)
                .await
                .starts_with("Error")
        );
    }

    #[tokio::test]
    async fn searches_with_context_glob_path_and_limit() {
        let temp = project();
        let search = async |args| call(&SearchText, temp.path(), args).await;
        assert_eq!(
            search(serde_json::json!({"pattern": "needle"})).await,
            "README.md\n1: a needle\n\nsrc/main.rs\n2:     needle();"
        );
        assert_eq!(
            search(serde_json::json!({"pattern": "needle", "ignore_case": true, "glob": "*.rs", "context": 1})).await,
            "src/main.rs\n1- fn main() {\n2:     needle();\n3- }\n4- \n5: fn Needle() {}"
        );
        assert_eq!(
            search(
                serde_json::json!({"pattern": "needle|main", "path": "src/main.rs", "limit": 1})
            )
            .await,
            "src/main.rs\n1: fn main() {\n\n(There may be more matches; narrow the search with `path` or `glob`.)"
        );
        let ignored = search(serde_json::json!({"pattern": "needle", "path": "target"})).await;
        assert!(
            ignored.starts_with("Error: `target` is ignored"),
            "{ignored}"
        );
        let invalid = search(serde_json::json!({"pattern": "("})).await;
        assert!(invalid.starts_with("Error: invalid `pattern`"), "{invalid}");
    }

    #[tokio::test]
    async fn other_open_folders_are_read_and_searched_by_their_absolute_path() {
        let temp = project();
        let library = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(library.path().join("src")).unwrap();
        fs::write(library.path().join("src/button.rs"), "needle\n").unwrap();
        fs::write(library.path().join(".env"), "KEY=needle\n").unwrap();
        fs::write(outside.path().join("a.txt"), "needle\n").unwrap();
        // One more folder inside of the project must not list its files twice.
        let folders = [library.path().to_path_buf(), temp.path().join("src/deep")];
        let offload = OffloadStore::default();
        let context = ToolContext {
            folders: &folders,
            ..context(&offload, temp.path())
        };
        let run = async |tool: &dyn BuiltinTool, args: Value| {
            tool.call(&context, &args.to_string()).await
        };
        let button = shown(&library.path().join("src/button.rs"));
        let args = |path: &str| serde_json::json!({ "path": path });
        let read = run(&ReadFile, args(&button)).await;
        assert!(read.starts_with(&format!("{button}, lines 1-1")), "{read}");
        let secret = shown(&library.path().join(".env"));
        assert_eq!(
            ReadFile.approval(&context, &args(&secret)),
            Approval::AskAnyway(format!("read_file {secret}"))
        );
        let read = run(&ReadFile, args(&shown(&outside.path().join("a.txt")))).await;
        assert!(read.contains("outside"), "{read}");

        let deep = shown(&temp.path().join("src/deep/lib.rs"));
        let found = run(&FindFiles, serde_json::json!({"pattern": "*.rs"})).await;
        assert_eq!(found, format!("src/main.rs\n{button}\n{deep}"));
        let pattern = format!("{}/**/*.rs", shown(library.path()));
        let found = run(&FindFiles, serde_json::json!({ "pattern": pattern })).await;
        assert_eq!(found, button);

        let all = run(&SearchText, serde_json::json!({"pattern": "needle"})).await;
        assert!(
            all.contains("src/main.rs\n") && all.contains(&button),
            "{all}"
        );
        let args = serde_json::json!({"pattern": "needle", "path": "."});
        assert!(!run(&SearchText, args).await.contains(&button));
        let args = serde_json::json!({"pattern": "needle", "path": shown(library.path())});
        assert_eq!(run(&SearchText, args).await, format!("{button}\n1: needle"));
    }
}
