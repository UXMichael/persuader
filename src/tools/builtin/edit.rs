//! `edit_file` and `write_file`: the model changes files with a tool call
//! instead of an edit block in its reply.
//!
//! These tools only prepare an [`Edit`]. The coder asks the user, writes it
//! and keeps the undo steps, commits and language server checks
//! (`Coder::edit_with_tool`).
//!
//! Unlike an edit block, a tool call cannot leave the folders the user has opened or
//! change `.git`. Files that steer persuader or Claude ask even when the
//! user's rules let the tool run without a question: otherwise the model
//! could, for example, write itself a memory note or an MCP server.

use super::files::{ProjectPath, is_private, read_text};
use super::{BuiltinTool, parse_args, string};
use crate::context::memory::PROJECT_INSTRUCTION_FILES;
use crate::llm::{ToolCallRequest, ToolSpec};
use crate::tools::ToolContext;
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::Value;
use similar::TextDiff;
use std::path::{Path, PathBuf};

pub const EDIT_TOOL: &str = "edit_file";
pub const WRITE_TOOL: &str = "write_file";

/// Folders and files that decide what persuader or Claude does.
const STEERING_FOLDERS: [&str; 2] = [".persuader", ".claude"];
const STEERING_FILES: [&str; 4] = [
    persuader_config::CONFIG_FILE,
    ".persuader.conf.toml",
    ".persuader.toml",
    ".mcp.json",
];

/// Whether the call changes a file and is carried out by the coder.
pub fn is_edit(name: &str) -> bool {
    matches!(name, EDIT_TOOL | WRITE_TOOL)
}

/// The change of a file that a tool call asks for.
#[derive(Debug)]
pub struct Edit {
    pub path: PathBuf,
    /// The path in the project, or the absolute one in another folder, with `/` on every
    /// system.
    pub shown: String,
    /// `None`: the file is created.
    pub old: Option<String>,
    pub new: String,
    /// Always asks, unless `--yes-always` or brave mode is on.
    pub sensitive: bool,
}

impl Edit {
    /// Prepares the change without writing anything.
    /// `others`: the folders the user has opened besides the project folder `root`.
    pub fn plan(root: &Path, others: &[PathBuf], call: &ToolCallRequest) -> Result<Self> {
        let args = parse_args(&call.arguments)
            .map_err(|error| anyhow!("{}", error.trim_start_matches("Error: ")))?;
        let text = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .with_context(|| format!("missing `{key}`"))
        };
        let name = string(&args, "path").context("missing `path`")?;
        let path = ProjectPath::resolve_new(root, others, name)?;
        let exists = path.full.exists();
        let relative = path.relative().to_path_buf();
        if relative.as_os_str().is_empty() {
            bail!("`{name}` is a folder");
        }
        if has_part(&relative, &[".git"]) {
            bail!("files in `.git` cannot be changed");
        }
        let old = if exists {
            Some(read_exact(&path.full).with_context(|| format!("cannot change `{name}`"))?)
        } else {
            None
        };
        let new = if call.name == WRITE_TOOL {
            let content = text("content")?;
            match &old {
                Some(old) => with_line_endings_of(old, content),
                None => content.to_string(),
            }
        } else {
            let old = old.as_deref().with_context(|| {
                format!("`{name}` does not exist; create it with `{WRITE_TOOL}`")
            })?;
            let all = args.get("replace_all").and_then(Value::as_bool);
            replace(
                old,
                text("old_text")?,
                text("new_text")?,
                all.unwrap_or_default(),
            )
            .with_context(|| format!("`{name}` was not changed"))?
        };
        if old.as_ref() == Some(&new) {
            bail!("`{name}` already has this content");
        }
        let private = relative.iter().any(|part| is_private(Path::new(part)))
            || (exists && path.is_protected());
        Ok(Self {
            // Not the resolved root: the files in the chat are named with this one.
            path: path.opened(root),
            shown: path.name(),
            old,
            new,
            sensitive: private || steers(&relative),
        })
    }

    /// The change as a unified diff.
    pub fn diff(&self) -> String {
        let old = self.old.as_deref().unwrap_or_default();
        TextDiff::from_lines(old, self.new.as_str())
            .unified_diff()
            .to_string()
    }

    /// Whether Git ignores the written file or it may hold secrets, so that it
    /// must not be committed.
    pub fn is_private(&self, root: &Path, others: &[PathBuf]) -> bool {
        ProjectPath::resolve(root, others, &self.shown).map_or(true, |path| path.is_protected())
    }
}

/// The text of a file that is written again: other than for reading, nothing
/// in it may be replaced.
fn read_exact(path: &Path) -> Result<String> {
    let text = read_text(path)?;
    if text.contains('\u{fffd}') && std::fs::read(path)? != text.as_bytes() {
        bail!("the file is not UTF-8 text");
    }
    Ok(text)
}

fn has_part(path: &Path, names: &[&str]) -> bool {
    path.iter()
        .any(|part| names.iter().any(|name| part.eq_ignore_ascii_case(name)))
}

fn steers(relative: &Path) -> bool {
    let file = relative.file_name().unwrap_or_default();
    has_part(relative, &STEERING_FOLDERS)
        || STEERING_FILES
            .iter()
            .chain(&PROJECT_INSTRUCTION_FILES)
            .any(|name| file.eq_ignore_ascii_case(name))
}

/// `text` with the line endings of a file that only uses `\r\n`.
fn with_line_endings_of(file: &str, text: &str) -> String {
    let windows = file.contains("\r\n") && !file.replace("\r\n", "").contains('\n');
    if windows && !text.contains('\r') {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

fn replace(file: &str, old: &str, new: &str, all: bool) -> Result<String> {
    if old.is_empty() {
        bail!("`old_text` is empty; use `{WRITE_TOOL}` to write the whole file");
    }
    let old = with_line_endings_of(file, old);
    let new = with_line_endings_of(file, new);
    match file.matches(&old).count() {
        0 => bail!("`old_text` is not in the file; read it again and copy the text exactly"),
        1 => Ok(file.replacen(&old, &new, 1)),
        _ if all => Ok(file.replace(&old, &new)),
        count => bail!(
            "`old_text` is in the file {count} times; add lines around it to name one place, or set `replace_all`"
        ),
    }
}

pub struct EditFile;
pub struct WriteFile;

/// The coder carries out the calls; this only happens without one.
const NO_CODER: &str = "Error: files cannot be changed here";

#[async_trait]
impl BuiltinTool for EditFile {
    fn name(&self) -> &'static str {
        EDIT_TOOL
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some(
                "Replace text in a file of the project. `old_text` must be in the file exactly once, including indentation. The user may have to approve the change."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path relative to the project folder, or absolute in another open folder"},
                    "old_text": {"type": "string", "description": "The text to replace, copied from the file"},
                    "new_text": {"type": "string", "description": "The text that takes its place"},
                    "replace_all": {"type": "boolean", "description": "Replace every occurrence (default false)"}
                },
                "required": ["path", "old_text", "new_text"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.agent_tools && context.can_edit
    }

    fn title(&self, args: &Value) -> String {
        format!("{EDIT_TOOL} {}", string(args, "path").unwrap_or_default())
    }

    async fn call(&self, _context: &ToolContext<'_>, _args_json: &str) -> String {
        NO_CODER.to_string()
    }
}

#[async_trait]
impl BuiltinTool for WriteFile {
    fn name(&self) -> &'static str {
        WRITE_TOOL
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some(
                "Create a file of the project or replace its whole content. Change a part of a file with `edit_file` instead. The user may have to approve the change."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path relative to the project folder, or absolute in another open folder"},
                    "content": {"type": "string", "description": "The whole content of the file"}
                },
                "required": ["path", "content"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.agent_tools && context.can_edit
    }

    fn title(&self, args: &Value) -> String {
        format!("{WRITE_TOOL} {}", string(args, "path").unwrap_or_default())
    }

    async fn call(&self, _context: &ToolContext<'_>, _args_json: &str) -> String {
        NO_CODER.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn plan(root: &Path, name: &str, arguments: Value) -> Result<Edit> {
        Edit::plan(
            root,
            &[],
            &ToolCallRequest {
                id: "1".to_string(),
                name: name.to_string(),
                arguments: arguments.to_string(),
            },
        )
    }

    #[test]
    fn text_is_replaced_only_where_it_is_unique() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("a.txt"), "one\r\ntwo\r\ntwo\r\n").unwrap();
        let edit = |old: &str, new: &str, all: bool| {
            let args =
                json!({"path": "a.txt", "old_text": old, "new_text": new, "replace_all": all});
            plan(root, EDIT_TOOL, args)
        };
        // The model writes `\n`, the file keeps its line endings.
        let change = edit("one\ntwo\n", "1\n", false).unwrap();
        assert_eq!(change.new, "1\r\ntwo\r\n");
        assert_eq!(change.shown, "a.txt");
        assert!(!change.sensitive);
        assert_eq!(edit("two", "2", true).unwrap().new, "one\r\n2\r\n2\r\n");
        for (old, message) in [
            ("two", "2 times"),
            ("three", "not in the file"),
            ("", "empty"),
        ] {
            let error = format!("{:#}", edit(old, "x", false).unwrap_err());
            assert!(error.contains(message), "{error}");
        }
        assert!(edit("one", "one", false).is_err());
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "one\r\ntwo\r\ntwo\r\n",
            "planning writes nothing"
        );
    }

    #[test]
    fn edits_stay_in_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(temp.path().join("secret"), "x").unwrap();
        fs::write(root.join("binary"), [0, 1]).unwrap();
        fs::write(root.join("latin1"), [b'a', 0xe4]).unwrap();
        let write = |path: &str| plan(&root, WRITE_TOOL, json!({"path": path, "content": "y"}));
        for path in [
            "../secret",
            "../new",
            ".",
            "",
            ".git/config",
            "a/../.git/hooks/x",
            ".GIT/x",
            "binary",
            "latin1",
            "binary/x",
        ] {
            assert!(write(path).is_err(), "{path}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(temp.path(), root.join("out")).unwrap();
            symlink(temp.path().join("nowhere"), root.join("dangling")).unwrap();
            for path in ["out/secret", "out/new", "dangling", "dangling/x"] {
                assert!(write(path).is_err(), "{path}");
            }
        }
        let new = write("a/b/c.txt").unwrap();
        assert_eq!((new.shown.as_str(), new.old), ("a/b/c.txt", None));
        assert_eq!(new.path, root.join("a/b/c.txt"));
        assert!(!root.join("a").exists());
    }

    #[test]
    fn private_and_steering_files_are_sensitive() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join(".gitignore"), "out/\n").unwrap();
        fs::create_dir(root.join("out")).unwrap();
        fs::write(root.join("out/a"), "x").unwrap();
        let sensitive = |path: &str| {
            plan(root, WRITE_TOOL, json!({"path": path, "content": "y"}))
                .unwrap()
                .sensitive
        };
        for path in [
            ".env",
            "a/.env.local",
            "out/a",
            ".persuader/memory/x.md",
            ".claude/settings.json",
            ".mcp.json",
            "sub/.Persuader.conf.json",
            "claude.md",
        ] {
            assert!(sensitive(path), "{path}");
        }
        assert!(!sensitive("src/main.rs") && !sensitive(".env.example"));
    }

    #[test]
    fn files_of_other_open_folders_are_changed_by_their_absolute_path() {
        let (temp, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folders = [library.path().to_path_buf()];
        let plan = |name: &str| {
            let path = library.path().join(name);
            let arguments = json!({"path": path, "content": "x"}).to_string();
            let call = ToolCallRequest {
                id: "1".to_string(),
                name: WRITE_TOOL.to_string(),
                arguments,
            };
            Edit::plan(temp.path(), &folders, &call)
        };
        let edit = plan("new.rs").unwrap();
        assert_eq!(edit.path, library.path().join("new.rs"));
        assert_eq!(edit.shown, crate::utils::model_path(&edit.path));
        assert!(!edit.sensitive);
        // The same files as in the project folder ask in spite of the rules.
        assert!(plan("AGENTS.md").unwrap().sensitive);
        assert!(plan(".git/config").is_err() && plan("../other.rs").is_err());
    }
}
