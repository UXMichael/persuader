//! Claude's skills: instructions for a kind of task that are loaded only when
//! they are needed (<https://code.claude.com/docs/en/skills>).
//!
//! A skill is a directory with a `SKILL.md` (YAML front matter and Markdown)
//! and optional supporting files. In a persuader project ([`project_dirs`])
//! persuader reads the skills made for Claude Code:
//!
//! - personal ones from `~/.claude/skills/` (`CLAUDE_CONFIG_DIR` instead of
//!   `~/.claude` when set),
//! - project ones from `.claude/skills/` in the working directory and its
//!   parents up to the Git root.
//!
//! As in Claude Code a personal skill wins over a project one of the same
//! name. Every request carries only names and descriptions; the model loads a
//! skill with the built-in `skill` tool, the user with `/<name> [arguments]`.
//!
//! A project's skills come with the repository, so they are only text for the
//! model: `` !`command` `` placeholders are not run, `allowed-tools` grants
//! nothing, and links that lead out of the project are not followed.

use anyhow::{Context, Result, anyhow, bail};
use regex::{Captures, Regex};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

/// Built-in tool that loads a skill or one of its files.
pub const SKILL_TOOL: &str = "skill";
const SKILL_FILE: &str = "SKILL.md";
/// Longest description in the index, in characters (as in Claude Code).
const MAX_DESCRIPTION_CHARS: usize = 1_536;
/// Limits of the whole index, in characters. In between it takes 1% of the
/// context window (as in Claude Code), counted as 4 characters per token.
const INDEX_CHARS: (usize, usize) = (2_000, 16_000);
/// Most supporting files named when a skill is loaded.
const MAX_LISTED_FILES: usize = 50;
/// Largest file of a skill that is read, in bytes.
const MAX_FILE_BYTES: u64 = 1 << 20;

/// The directories whose Claude files apply to a session in `cwd`, nearest
/// first: `cwd` and its parents up to the Git root. `None` when this is no
/// persuader project, i.e. neither `cwd` nor the Git root has a config file.
pub fn project_dirs(cwd: &Path, git_root: Option<&Path>) -> Option<Vec<PathBuf>> {
    let is_project = |dir: &Path| persuader_config::project_config_file(dir).is_file();
    if !is_project(cwd) && !git_root.is_some_and(is_project) {
        return None;
    }
    let mut dirs = vec![cwd.to_path_buf()];
    if let Some(root) = git_root.and_then(|root| root.canonicalize().ok()) {
        let same = |dir: &Path| dir.canonicalize().is_ok_and(|dir| dir == root);
        if let Some(depth) = cwd.ancestors().position(same) {
            dirs = cwd
                .ancestors()
                .take(depth + 1)
                .map(Path::to_path_buf)
                .collect();
        }
    }
    Some(dirs)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Personal,
    Project,
    Extension,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Personal => "personal",
            Scope::Project => "project",
            Scope::Extension => "extension",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub scope: Scope,
    /// `description` and `when_to_use` on one line.
    pub description: String,
    pub argument_hint: String,
    /// Names of the positional arguments.
    arguments: Vec<String>,
    /// The model may load it (no `disable-model-invocation`).
    pub for_model: bool,
    /// The user may call it (no `user-invocable: false`).
    pub for_user: bool,
    /// `None` for a command of an extension, which is a single file.
    dir: Option<PathBuf>,
    body: String,
}

/// Where the skills of a session are. They are read when needed, so changed
/// skills apply without a restart.
#[derive(Debug, Clone, Default)]
pub struct SkillStore {
    personal: Option<PathBuf>,
    /// Project directories, nearest first; the last one contains the others.
    project: Vec<PathBuf>,
    /// The folders of the allowed extensions; the agents of a team share them.
    extensions: Arc<RwLock<Vec<PathBuf>>>,
}

impl SkillStore {
    pub fn new(personal: Option<PathBuf>, project: Vec<PathBuf>) -> Self {
        Self {
            personal,
            project,
            extensions: Arc::default(),
        }
    }

    /// Uses the skills and commands of the extensions in `dirs` and of no others.
    /// They come after those of the same name from elsewhere.
    pub fn set_extensions(&self, dirs: Vec<PathBuf>) {
        *self
            .extensions
            .write()
            .unwrap_or_else(PoisonError::into_inner) = dirs;
    }

    /// The user's personal skills and those of `project` ([`project_dirs`]).
    pub fn for_project(project: Vec<PathBuf>) -> Self {
        let claude = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| Some(persuader_config::home_dir()?.join(".claude")));
        Self::new(claude.map(|dir| dir.join("skills")), project)
    }

    /// All skills, sorted by name.
    pub fn skills(&self) -> Vec<Skill> {
        let boundary = self.project.last().and_then(|dir| dir.canonicalize().ok());
        let personal = self
            .personal
            .iter()
            .map(|dir| (Scope::Personal, dir.clone()));
        let project = self
            .project
            .iter()
            .map(|dir| (Scope::Project, dir.join(".claude").join("skills")));
        let mut skills: Vec<Skill> = Vec::new();
        let extension_dirs = self
            .extensions
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let extensions = extension_dirs
            .iter()
            .map(|dir| (Scope::Extension, dir.join("skills")));
        for (scope, dir) in personal.chain(project).chain(extensions) {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
            dirs.sort();
            for dir in dirs {
                // Links may lead to other directories, but a project must not
                // reach files outside of it.
                let Ok(real) = dir.canonicalize() else {
                    continue;
                };
                if scope == Scope::Project
                    && !boundary.as_ref().is_some_and(|root| real.starts_with(root))
                {
                    continue;
                }
                let Ok(text) = read_inside(&dir, SKILL_FILE) else {
                    continue;
                };
                let Some(skill) = parse(&text, scope, dir, None) else {
                    continue;
                };
                if !skills.iter().any(|other| other.name == skill.name) {
                    skills.push(skill);
                }
            }
        }
        for dir in &extension_dirs {
            for command in commands(&dir.join("commands")) {
                if !skills.iter().any(|other| other.name == command.name) {
                    skills.push(command);
                }
            }
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        skills
    }

    /// The skill `name`, in any letter case.
    pub fn find(&self, name: &str) -> Option<Skill> {
        let name = name.trim().trim_start_matches('/');
        self.skills()
            .into_iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(name))
    }

    /// One line per skill the model may load; empty without any. Descriptions
    /// are shortened when they take too much of the context window (tokens,
    /// 0: unknown), but every name is listed.
    pub fn index(&self, context_window: usize) -> String {
        let mut skills = self.skills();
        skills.retain(|skill| skill.for_model);
        let budget = (context_window / 25).clamp(INDEX_CHARS.0, INDEX_CHARS.1);
        let size = |limit: usize| -> usize {
            skills
                .iter()
                .map(|skill| skill.name.len() + 4 + skill.description.chars().count().min(limit))
                .sum()
        };
        let mut limit = MAX_DESCRIPTION_CHARS;
        while limit > 0 && size(limit) > budget {
            limit = if limit > 20 { limit * 3 / 4 } else { 0 };
        }
        skills
            .iter()
            .map(|skill| match shorten(&skill.description, limit) {
                text if text.is_empty() => format!("- {}", skill.name),
                text => format!("- {}: {text}", skill.name),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The skill as the model reads it, with `arguments` filled in.
    pub fn render(&self, skill: &Skill, arguments: &str) -> String {
        let project = self.project.first().map(PathBuf::as_path);
        let mut text = match &skill.dir {
            Some(dir) => format!("Skill `{}`, base directory: {}\n", skill.name, dir.display()),
            None => format!("Command `/{}`\n", skill.name),
        };
        let files = skill.dir.as_deref().map(files).unwrap_or_default();
        if !files.is_empty() {
            text.push_str(&format!(
                "Files of the skill, to read with the `{SKILL_TOOL}` tool (`file`): {}\n",
                files.join(", ")
            ));
        }
        if has_commands(&skill.body) {
            text.push_str(
                "Commands written as !`command` were not run. If you need their output, ask the user for it.\n",
            );
        }
        text.push('\n');
        text.push_str(substitute(skill, arguments, project).trim());
        text
    }

    /// For the `skill` tool: the skill, or its supporting file `file`.
    pub fn load(&self, name: &str, arguments: &str, file: Option<&str>) -> Result<String> {
        let skill = self
            .find(name)
            .filter(|skill| skill.for_model)
            .ok_or_else(|| anyhow!("there is no skill `{name}`; the system prompt lists them"))?;
        match file.filter(|file| !file.trim().is_empty()) {
            Some(file) => {
                let dir = skill.dir.as_deref().context("it has no files")?;
                read_inside(dir, file.trim())
            }
            None => Ok(self.render(&skill, arguments)),
        }
    }
}

/// Reads `file` in `dir`, also through links, as long as it stays in there.
fn read_inside(dir: &Path, file: &str) -> Result<String> {
    let root = dir
        .canonicalize()
        .with_context(|| format!("could not open {}", dir.display()))?;
    let path = root
        .join(file)
        .canonicalize()
        .with_context(|| format!("the skill has no file `{file}`"))?;
    if !path.starts_with(&root) {
        bail!("`{file}` is not in the directory of the skill");
    }
    let meta = fs::metadata(&path)?;
    if !meta.is_file() {
        bail!("`{file}` is not a file");
    }
    if meta.len() > MAX_FILE_BYTES {
        bail!("`{file}` is too large");
    }
    fs::read_to_string(&path).with_context(|| format!("could not read `{file}` as text"))
}

/// The supporting files below `dir`, relative and with `/`.
fn files(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            // The type of the entry itself: links are not followed.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && entry.file_name() != ".git" {
                pending.push(path);
            } else if kind.is_file()
                && let Ok(relative) = path.strip_prefix(dir)
                && relative != Path::new(SKILL_FILE)
            {
                found.push(crate::utils::model_path(relative));
            }
        }
        if found.len() > MAX_LISTED_FILES * 20 {
            break;
        }
    }
    found.sort();
    if found.len() > MAX_LISTED_FILES {
        found.truncate(MAX_LISTED_FILES);
        found.push("...".to_string());
    }
    found
}

fn has_commands(body: &str) -> bool {
    let inline = Regex::new(r"(?m)(^|\s)!`[^`]+`").expect("valid regex");
    inline.is_match(body) || body.contains("```!")
}

/// Replaces the placeholders of Claude Code in one pass, so that arguments
/// that look like placeholders stay as they are. A positional placeholder
/// without an argument stays, too: it is often part of a shell example.
fn substitute(skill: &Skill, arguments: &str, project: Option<&Path>) -> String {
    let arguments = arguments.trim();
    let values = split_arguments(arguments);
    let mut names: Vec<String> = skill
        .arguments
        .iter()
        .map(|name| regex::escape(name))
        .collect();
    // The longest name first, or `$a` would match in `$a-b`.
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    names.push("ARGUMENTS".to_string());
    let pattern = format!(
        r"(?P<escape>\\)?\$(?:\{{(?P<dir>CLAUDE_SKILL_DIR|CLAUDE_PROJECT_DIR)\}}|ARGUMENTS\[(?P<index>\d+)\]|(?P<number>\d+)|(?P<name>{})\b)",
        names.join("|")
    );
    let Ok(regex) = Regex::new(&pattern) else {
        return skill.body.clone();
    };
    let mut used = false;
    let text = regex.replace_all(&skill.body, |found: &Captures<'_>| {
        let whole = found[0].to_string();
        if let Some(dir) = found.name("dir") {
            let path = match dir.as_str() {
                "CLAUDE_SKILL_DIR" => skill.dir.as_deref(),
                _ => project,
            };
            return path.map_or(whole, |path| path.to_string_lossy().into_owned());
        }
        if found.name("escape").is_some() {
            return whole[1..].to_string();
        }
        let name = found.name("name").map(|name| name.as_str());
        if name == Some("ARGUMENTS") {
            used = true;
            return arguments.to_string();
        }
        let index = match name {
            Some(name) => skill.arguments.iter().position(|other| other == name),
            None => found
                .name("index")
                .or_else(|| found.name("number"))
                .and_then(|number| number.as_str().parse().ok()),
        };
        match index.and_then(|index: usize| values.get(index)) {
            Some(value) => {
                used = true;
                value.clone()
            }
            None => whole,
        }
    });
    if used || arguments.is_empty() {
        text.into_owned()
    } else {
        format!("{}\n\nARGUMENTS: {arguments}", text.trim_end())
    }
}

/// Splits at whitespace outside of quotes. Backslashes stay, because they
/// separate directories on Windows.
fn split_arguments(text: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut current: Option<String> = None;
    let mut quote = None;
    for char in text.chars() {
        match quote {
            Some(open) if char == open => quote = None,
            Some(_) => current.get_or_insert_default().push(char),
            // An apostrophe within a word is no quote.
            None if char == '"' || (char == '\'' && current.is_none()) => {
                quote = Some(char);
                current.get_or_insert_default();
            }
            None if char.is_whitespace() => values.extend(current.take()),
            None => current.get_or_insert_default().push(char),
        }
    }
    values.extend(current);
    values
}

/// The commands of an extension: the files `<name>.md` in `dir`, with the front
/// matter of a skill. Only the user calls them.
fn commands(dir: &Path) -> Vec<Skill> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
    names.sort();
    names
        .iter()
        .filter_map(|file| {
            let file = file.to_str()?;
            let name = file.strip_suffix(".md")?;
            let text = read_inside(dir, file).ok()?;
            let command = parse(&text, Scope::Extension, dir.to_path_buf(), Some(name))?;
            Some(Skill {
                for_model: false,
                for_user: true,
                dir: None,
                ..command
            })
        })
        .collect()
}

/// `name` wins over the one in the text.
fn parse(text: &str, scope: Scope, dir: PathBuf, name: Option<&str>) -> Option<Skill> {
    let (fields, body) = front_matter(text);
    let field = |key: &str| {
        fields
            .get(key)
            .map(|field| field.text.trim().to_string())
            .unwrap_or_default()
    };
    let usable = |name: &String| {
        !name.is_empty()
            && !name
                .chars()
                .any(|char| char.is_whitespace() || char.is_control())
    };
    let name = name
        .map(str::to_string)
        .or_else(|| Some(field("name")))
        .filter(usable)
        .or_else(|| Some(dir.file_name()?.to_string_lossy().into_owned()).filter(usable))?;
    let mut description = field("description");
    if description.is_empty() {
        // Claude Code falls back to the first paragraph.
        description = body
            .lines()
            .map(|line| line.trim_start_matches('#').trim())
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .to_string();
    }
    let description = format!("{description} {}", field("when_to_use"));
    Some(Skill {
        name,
        scope,
        description: description.split_whitespace().collect::<Vec<_>>().join(" "),
        argument_hint: field("argument-hint"),
        arguments: fields.get("arguments").map(Field::list).unwrap_or_default(),
        for_model: !field("disable-model-invocation").eq_ignore_ascii_case("true"),
        for_user: !field("user-invocable").eq_ignore_ascii_case("false"),
        dir: Some(dir),
        body: body.to_string(),
    })
}

/// A value of the front matter.
#[derive(Debug, Default)]
struct Field {
    text: String,
    items: Vec<String>,
}

impl Field {
    /// A list, or a string separated by spaces or commas.
    fn list(&self) -> Vec<String> {
        if !self.items.is_empty() {
            return self.items.clone();
        }
        self.text
            .split([' ', ','])
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect()
    }
}

/// Splits the YAML front matter off. Reads the part of YAML that skills use
/// (strings on one or more lines, block strings, lists of strings), and more
/// leniently than a YAML parser: descriptions often contain an unquoted `: `.
fn front_matter(text: &str) -> (HashMap<String, Field>, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let mut offset = 0;
    let mut lines = Vec::new();
    let mut closed = false;
    for (number, line) in text.split_inclusive('\n').enumerate() {
        offset += line.len();
        let line = line.trim_end();
        match (number, line) {
            (0, "---") => {}
            (0, _) => return (HashMap::new(), text),
            (_, "---") => {
                closed = true;
                break;
            }
            _ => lines.push(line),
        }
    }
    if !closed {
        return (HashMap::new(), text);
    }
    let mut fields = HashMap::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        index += 1;
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.starts_with([' ', '\t', '#', '-']) {
            continue;
        }
        let start = index;
        while index < lines.len()
            && (lines[index].is_empty() || lines[index].starts_with([' ', '\t', '-']))
        {
            index += 1;
        }
        fields.insert(
            key.trim().to_string(),
            value_of(value.trim(), &lines[start..index]),
        );
    }
    (fields, &text[offset..])
}

fn value_of(first: &str, more: &[&str]) -> Field {
    let more: Vec<&str> = more.iter().map(|line| line.trim()).collect();
    if first.starts_with(['|', '>']) && first.len() <= 3 {
        let separator = if first.starts_with('|') { "\n" } else { " " };
        return Field {
            text: more.join(separator).trim().to_string(),
            items: Vec::new(),
        };
    }
    if first.is_empty() && more.iter().any(|line| line.starts_with("- ")) {
        let items = more.iter().filter_map(|line| line.strip_prefix("- "));
        return Field {
            text: String::new(),
            items: items.map(scalar).collect(),
        };
    }
    let mut text = first.to_string();
    for line in more.iter().filter(|line| !line.is_empty()) {
        text.push(' ');
        text.push_str(line);
    }
    let items = match text
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
    {
        Some(list) => list.split(',').map(scalar).collect(),
        None => Vec::new(),
    };
    Field {
        text: scalar(&text),
        items,
    }
}

/// Removes quotes, or the comment behind an unquoted string.
fn scalar(text: &str) -> String {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix('"')
        && let Some(end) = rest.rfind('"')
    {
        return rest[..end].replace("\\\"", "\"").replace("\\n", "\n");
    }
    if let Some(rest) = text.strip_prefix('\'')
        && let Some(end) = rest.rfind('\'')
    {
        return rest[..end].replace("''", "'");
    }
    text.split(" #").next().unwrap_or(text).trim().to_string()
}

fn shorten(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some(_) if limit == 0 => String::new(),
        Some((end, _)) => format!("{}...", text[..end].trim_end()),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, path: &str, text: &str) {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn skill(front: &str, body: &str) -> Skill {
        let text = format!("---\n{front}\n---\n{body}");
        parse(&text, Scope::Project, PathBuf::from("/skills/demo"), None).unwrap()
    }

    #[test]
    fn claude_files_apply_only_in_a_persuader_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let nested = root.join("a/b");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(project_dirs(&nested, Some(root)), None);
        write(root, persuader_config::CONFIG_FILE, "{}");
        assert_eq!(
            project_dirs(&nested, Some(root)),
            Some(vec![nested.clone(), root.join("a"), root.to_path_buf()])
        );
        // Without a repository only the working directory counts.
        assert_eq!(project_dirs(&nested, None), None);
        assert_eq!(project_dirs(root, None), Some(vec![root.to_path_buf()]));
    }

    #[test]
    fn personal_skills_win_and_nearer_project_skills_beat_the_root() {
        let temp = tempfile::tempdir().unwrap();
        let (personal, root) = (temp.path().join("home"), temp.path().join("repo"));
        let nested = root.join("app");
        for (dir, name, from) in [
            (personal.clone(), "a", "personal"),
            (root.join(".claude/skills"), "a", "root"),
            (root.join(".claude/skills"), "b", "root"),
            (nested.join(".claude/skills"), "b", "nested"),
        ] {
            let text = format!("---\ndescription: from {from}\n---\nDo it.");
            write(&dir, &format!("{name}/SKILL.md"), &text);
        }
        let store = SkillStore::new(Some(personal), vec![nested, root]);
        assert_eq!(store.index(0), "- a: from personal\n- b: from nested");
        assert_eq!(store.find("/B").unwrap().scope, Scope::Project);
        assert!(SkillStore::default().index(0).is_empty());
    }

    #[test]
    fn front_matter_is_read_leniently() {
        let demo = skill(
            "name: review\ndescription: >-\n  Reviews code.\n\n  Use when: asked\nwhen_to_use: \"for \\\"PRs\\\"\"\narguments: [file, mode]\ndisable-model-invocation: true # only me",
            "Body",
        );
        assert_eq!(demo.name, "review");
        assert_eq!(
            demo.description,
            "Reviews code. Use when: asked for \"PRs\""
        );
        assert_eq!(demo.arguments, ["file", "mode"]);
        assert!(!demo.for_model && demo.for_user);

        let demo = skill(
            "description: Deploys: staging\n  or production\narguments:\n  - target\nuser-invocable: false\r",
            "Body",
        );
        assert_eq!(demo.name, "demo");
        assert_eq!(demo.description, "Deploys: staging or production");
        assert_eq!(demo.arguments, ["target"]);
        assert!(demo.for_model && !demo.for_user);

        let (fields, body) = front_matter("# Title\n---\nno front matter");
        assert!(fields.is_empty() && body.starts_with("# Title"));
    }

    #[test]
    fn placeholders_are_filled_like_in_claude_code() {
        let demo = skill(
            "arguments: file",
            r"$ARGUMENTS|$0|$ARGUMENTS[1]|$file|$7|\$0|\$ARGUMENTS|${CLAUDE_SKILL_DIR}/x",
        );
        assert_eq!(
            substitute(&demo, r#" "a b" $0 "#, None),
            r#""a b" $0|a b|$0|a b|$7|$0|$ARGUMENTS|/skills/demo/x"#
        );
        // Without a placeholder the arguments go to the end.
        let plain = skill("description: x", "Fix `awk '{print $1}'`");
        assert_eq!(
            substitute(&plain, "now", None),
            "Fix `awk '{print $1}'`\n\nARGUMENTS: now"
        );
        assert_eq!(substitute(&plain, "", None), "Fix `awk '{print $1}'`");
        assert_eq!(
            split_arguments("don't 'a b' C:\\x"),
            ["don't", "a b", "C:\\x"]
        );
    }

    #[test]
    fn skills_load_with_their_files_but_nothing_else() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let skills = root.join(".claude/skills");
        write(&skills, "demo/SKILL.md", "Now: !`git status`");
        write(&skills, "demo/docs/more.md", "Details");
        write(
            &skills,
            "mine/SKILL.md",
            "---\ndisable-model-invocation: true\n---\nx",
        );
        write(&root, "secret.txt", "secret");
        let store = SkillStore::new(None, vec![root]);

        let text = store.load("demo", "", None).unwrap();
        assert!(text.contains("docs/more.md"), "{text}");
        assert!(text.contains("were not run") && text.contains("!`git status`"));
        let file = |name| store.load("demo", "", Some(name));
        assert_eq!(file("docs/more.md").unwrap(), "Details");
        for outside in ["../../../secret.txt", "docs", "missing.md"] {
            assert!(file(outside).is_err(), "{outside}");
        }
        assert!(store.load("mine", "", None).is_err());
        assert_eq!(store.index(0), "- demo: Now: !`git status`");
    }

    #[cfg(unix)]
    #[test]
    fn project_skills_cannot_link_out_of_the_project() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        write(temp.path(), "outside/SKILL.md", "outside");
        write(&root, ".agents/skills/shared/SKILL.md", "shared");
        write(&root, ".claude/skills/file/x.md", "x");
        let skills = root.join(".claude/skills");
        symlink(temp.path().join("outside"), skills.join("dir")).unwrap();
        symlink(
            temp.path().join("outside/SKILL.md"),
            skills.join("file/SKILL.md"),
        )
        .unwrap();
        symlink(root.join(".agents/skills/shared"), skills.join("shared")).unwrap();
        let store = SkillStore::new(None, vec![root]);
        assert_eq!(store.index(0), "- shared: shared");
    }

    #[test]
    fn a_long_index_keeps_every_name() {
        let temp = tempfile::tempdir().unwrap();
        for number in 0..40 {
            let text = format!("---\ndescription: {}\n---\nx", "word ".repeat(400));
            write(temp.path(), &format!("s{number:02}/SKILL.md"), &text);
        }
        let store = SkillStore::new(Some(temp.path().to_path_buf()), Vec::new());
        let index = store.index(32_000);
        assert_eq!(index.lines().count(), 40);
        assert!(index.len() < 2_300, "{}", index.len());
        assert!(store.index(1_000_000).len() > 10_000);
    }
}
