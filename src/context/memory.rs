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
//! There is no embedding search on purpose: a memory holds tens to a few
//! hundred notes, whose index fits the context and lets the model choose.

use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::path::{Path, PathBuf};

/// Built-in tool that reads a note.
pub const READ_TOOL: &str = "memory_read";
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

/// The project and user memory directories. A directory is created when the
/// first note is written to it.
#[derive(Debug, Clone, Default)]
pub struct MemoryStore {
    project: Option<PathBuf>,
    user: Option<PathBuf>,
}

impl MemoryStore {
    pub fn new(project: Option<PathBuf>, user: Option<PathBuf>) -> Self {
        Self { project, user }
    }

    /// Project notes under `root`, user notes next to the user config file.
    pub fn for_project(root: &Path) -> Self {
        let user = crate::cli::config::default_config_path()
            .ok()
            .and_then(|config| config.parent().map(|dir| dir.join("memory")));
        Self::new(Some(root.join(PROJECT_DIR)), user)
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
            lines.push(format!("- ... {skipped} more note(s) not listed"));
        }
        lines.join("\n")
    }

    /// The text of the note `name`; project notes win over user notes.
    pub fn read(&self, name: &str, scope: Option<Scope>) -> Result<String> {
        let name = slug(name);
        let note = self
            .notes()
            .into_iter()
            .find(|note| note.name == name && scope.is_none_or(|scope| scope == note.scope))
            .ok_or_else(|| {
                let names: Vec<String> = self.notes().into_iter().map(|note| note.name).collect();
                anyhow!(
                    "no memory note `{name}`; available: {}",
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
        let name = slug(name);
        let note = self
            .notes()
            .into_iter()
            .find(|note| note.name == name && scope.is_none_or(|scope| scope == note.scope))
            .ok_or_else(|| anyhow!("no memory note `{name}`"))?;
        fs::remove_file(&note.path)
            .with_context(|| format!("could not delete {}", note.path.display()))?;
        Ok(note.path)
    }
}

/// Splits a note into its description and body. Without front matter the
/// first non-empty line is the description.
fn parse_note(text: &str) -> (String, String) {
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
