//! Extensions: packages of MCP servers, skills, slash commands, agent profiles,
//! prompts and hooks that are installed, allowed and switched off as a whole.
//!
//! An extension is a folder with a manifest `extension.json` ([`Manifest`]) and
//! optional folders:
//!
//! - `commands/<name>.md`: a slash command `/<name>`, a text for the model,
//! - `skills/<name>/SKILL.md`: a skill as in Claude Code,
//! - `prompts/`: files that replace persuader's built-in prompts.
//!
//! They are in `extensions/` next to the user config (for all projects) and in
//! `.persuader/extensions/` of a project.
//!
//! An extension can start programs and instruct the agent, so none has any effect
//! before the user has allowed it. That holds for exactly the files they have
//! seen: the choice is kept with a fingerprint of the whole folder, outside of
//! the project (`extension-choices.json` in the state directory), and changed
//! files are asked for again. `--yes-always` and brave mode do not answer the
//! question.
//!
//! A separate crate, because the desktop app manages extensions without a
//! running agent. What an allowed one does is up to the agent.

mod catalog;
mod hooks;
mod install;

pub use hooks::{Event, Hook, Hooks};
pub use catalog::catalog;
pub use install::{Load, install, remove, server_source};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "extension.json";
const FOLDER: &str = "extensions";
const CHOICES_FILE: &str = "extension-choices.json";
const MAX_NAME: usize = 40;
/// Limits for the files of an extension, which are all read at every start.
const MAX_FILES: usize = 20_000;
const MAX_BYTES: u64 = 200 << 20;

/// The manifest `extension.json` (JSON with comments).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    /// What has to be there first, for example a program.
    #[serde(default)]
    pub requires: String,
    /// As in the config.
    #[serde(default)]
    pub mcp_servers: Map<String, Value>,
    /// As in the config.
    #[serde(default)]
    pub profiles: Map<String, Value>,
    /// Programs that check the tool calls of the agent.
    #[serde(default)]
    pub hooks: Hooks,
}

impl Manifest {
    const KEYS: [&str; 10] = [
        "$schema",
        "name",
        "version",
        "description",
        "author",
        "homepage",
        "requires",
        "mcp_servers",
        "profiles",
        "hooks",
    ];

    /// The manifest and the keys that this version of persuader does not know.
    pub(crate) fn parse(value: Value) -> Result<(Self, Vec<String>)> {
        let unknown = value
            .as_object()
            .context("it must be an object")?
            .keys()
            .filter(|key| !Self::KEYS.contains(&key.as_str()))
            .cloned()
            .collect();
        let mut manifest: Manifest = serde_json::from_value(value)?;
        check_name(&manifest.name)?;
        manifest.hooks.check()?;
        for text in [
            &mut manifest.version,
            &mut manifest.description,
            &mut manifest.author,
            &mut manifest.homepage,
            &mut manifest.requires,
        ] {
            *text = one_line(text);
        }
        if !manifest.homepage.is_empty() && !manifest.homepage.starts_with("https://") {
            bail!("`homepage` must begin with https://");
        }
        Ok((manifest, unknown))
    }

    fn read(dir: &Path) -> Result<(Self, Vec<String>)> {
        let path = dir.join(MANIFEST);
        let text = fs::read_to_string(&path)
            .with_context(|| format!("could not read {}", path.display()))?;
        persuader_config::jsonc::parse(text.trim_start_matches('\u{feff}'))
            .and_then(Self::parse)
            .with_context(|| format!("invalid manifest {}", path.display()))
    }
}

/// The name is a folder on every system and part of the names of tools.
fn check_name(name: &str) -> Result<()> {
    let usable = name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.len() <= MAX_NAME
        && name
            .chars()
            .all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-');
    let device = ["con", "prn", "aux", "nul"].contains(&name)
        || (name.len() == 4 && (name.starts_with("com") || name.starts_with("lpt")));
    if !usable || device {
        bail!(
            "`name` must begin with a letter and consist of at most {MAX_NAME} lower case letters, digits and hyphens: {name:?}"
        );
    }
    Ok(())
}

/// A line break in a text of the extension must not look like a line of ours.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    /// Installed by the user for all projects.
    User,
    /// Part of a project.
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Not decided yet.
    New,
    /// Allowed, but its files have changed since.
    Changed,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Until the end of the session.
    AllowOnce,
    Allow,
    RejectOnce,
    /// Until the user turns it on again, also when its files change.
    TurnOff,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Extension {
    #[serde(flatten)]
    pub manifest: Manifest,
    pub scope: Scope,
    pub dir: PathBuf,
    pub state: State,
    /// Of all files of the folder.
    pub fingerprint: String,
    /// The names of the slash commands, skills and replaced prompts.
    pub commands: Vec<String>,
    pub skills: Vec<String>,
    pub prompts: Vec<String>,
    /// Keys of the manifest that have no effect.
    pub unknown: Vec<String>,
}

impl Extension {
    /// Reads the folder; its state is [`State::New`].
    pub(crate) fn read(dir: &Path, scope: Scope) -> Result<Self> {
        let files = files_of(dir)?;
        let (manifest, unknown) = Manifest::read(dir)?;
        for wasm in manifest.hooks.iter().filter_map(|(_, hook)| hook.wasm.as_ref()) {
            // Only what the fingerprint covers.
            if !files.iter().any(|(path, _)| path == wasm) {
                bail!("there is no file `{}` for a hook in its folder", one_line(wasm));
            }
        }
        let names = |of: &dyn Fn(&str) -> Option<String>| -> Vec<String> {
            files.iter().filter_map(|(path, _)| of(path)).collect()
        };
        let plain = |name: &str| (!name.contains('/')).then(|| one_line(name));
        Ok(Self {
            manifest,
            scope,
            dir: dir.to_path_buf(),
            state: State::New,
            fingerprint: fingerprint(&files)?,
            commands: names(&|path| {
                plain(path.strip_prefix("commands/")?.strip_suffix(".md")?)
            }),
            skills: names(&|path| {
                plain(path.strip_prefix("skills/")?.strip_suffix("/SKILL.md")?)
            }),
            prompts: names(&|path| {
                Some(one_line(path.strip_prefix("prompts/")?.strip_suffix(".txt")?))
            }),
            unknown,
        })
    }

    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// Whether the files are still those that were read, and so those that the
    /// user has allowed.
    pub fn is_unchanged(&self) -> bool {
        files_of(&self.dir)
            .and_then(|files| fingerprint(&files))
            .is_ok_and(|now| now == self.fingerprint)
    }

    /// Everything the user has to know before they allow it, on several lines.
    /// Terminals must show control characters in it as text.
    pub fn describe(&self) -> String {
        let manifest = &self.manifest;
        let mut lines = vec![
            [&manifest.name, &manifest.version]
                .map(String::as_str)
                .join(" ")
                .trim()
                .to_string(),
        ];
        let mut add = |label: &str, text: &str| {
            if !text.is_empty() {
                lines.push(format!("  {label}: {text}"));
            }
        };
        add("Description", &manifest.description);
        add("Needs", &manifest.requires);
        add("Homepage", &manifest.homepage);
        add("Folder", &one_line(&self.dir.to_string_lossy()));
        for (name, server) in &manifest.mcp_servers {
            // The JSON form keeps everything visible on one line.
            add("MCP server", &format!("{} {server}", json!(name)));
        }
        for (event, hook) in manifest.hooks.iter() {
            add(event.label(), &json!(hook).to_string());
        }
        for (name, profile) in &manifest.profiles {
            add("Agent profile", &format!("{} {profile}", json!(name)));
        }
        let commands: Vec<String> = self.commands.iter().map(|it| format!("/{it}")).collect();
        add("Commands", &commands.join(", "));
        add("Skills", &self.skills.join(", "));
        add("Replaces prompts", &self.prompts.join(", "));
        add("Unknown, ignored", &one_line(&self.unknown.join(", ")));
        lines.join("\n")
    }
}

/// The extensions of the user and of a project.
#[derive(Debug, Clone, Default)]
pub struct Extensions {
    list: Vec<Extension>,
    /// Folders that cannot be used and why.
    pub problems: Vec<String>,
    choices: Option<PathBuf>,
    /// Choices for this session only: folder, fingerprint and whether it is on.
    once: Vec<(PathBuf, String, bool)>,
}

/// The folder for the extensions of the user.
pub fn user_dir() -> Result<PathBuf> {
    let config = persuader_config::default_config_path()?;
    let dir = config.parent().context("there is no user config directory")?;
    Ok(dir.join(FOLDER))
}

/// The folder for the extensions of the project in `dir`.
pub fn project_dir(dir: &Path) -> PathBuf {
    persuader_config::project_path(dir, Path::new(".persuader").join(FOLDER))
}

impl Extensions {
    /// Reads the extensions of the user and of the project folders `projects`,
    /// the nearest first. Among those of the same name the user's wins.
    pub fn load(projects: &[&Path]) -> Self {
        let user = user_dir().ok();
        let mut dirs: Vec<(PathBuf, Scope)> = user.into_iter().map(|dir| (dir, Scope::User)).collect();
        dirs.extend(projects.iter().map(|dir| (project_dir(dir), Scope::Project)));
        Self::read(&dirs, persuader_config::state_dir().as_deref())
    }

    pub fn read(dirs: &[(PathBuf, Scope)], state_dir: Option<&Path>) -> Self {
        let choices = state_dir.map(|dir| dir.join(CHOICES_FILE));
        let stored = choices.as_deref().map(read_choices).unwrap_or_default();
        let mut found = Self {
            choices,
            ..Self::default()
        };
        let mut seen = Vec::new();
        for (dir, scope) in dirs {
            // The working directory often is the Git root.
            if seen.contains(&dir) {
                continue;
            }
            seen.push(dir);
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut folders: Vec<PathBuf> = entries
                .flatten()
                // Those with a dot are being installed or belong to a tool.
                .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            folders.sort();
            for folder in folders {
                match Extension::read(&folder, *scope) {
                    Ok(extension) if found.find(extension.name()).is_some() => {
                        found.problems.push(format!(
                            "The extension {} is not used: there is another one named `{}`.",
                            folder.display(),
                            extension.name()
                        ));
                    }
                    Ok(mut extension) => {
                        extension.state = state_of(&extension, &stored);
                        found.list.push(extension);
                    }
                    Err(error) => found.problems.push(format!(
                        "The extension {} cannot be used: {error:#}",
                        folder.display()
                    )),
                }
            }
        }
        found
    }

    pub fn iter(&self) -> impl Iterator<Item = &Extension> {
        self.list.iter()
    }

    pub fn find(&self, name: &str) -> Option<&Extension> {
        self.list.iter().find(|it| it.name() == name)
    }

    /// Those that work.
    pub fn active(&self) -> impl Iterator<Item = &Extension> {
        self.list.iter().filter(|it| it.state == State::On)
    }

    /// Those to ask the user about.
    pub fn undecided(&self) -> Vec<Extension> {
        let open = |it: &&Extension| matches!(it.state, State::New | State::Changed);
        self.list.iter().filter(open).cloned().collect()
    }

    /// Applies the user's choice about `extension` as they have seen it.
    /// Refuses to allow one whose files have changed in the meantime.
    pub fn decide(&mut self, extension: &Extension, choice: Choice) -> Result<()> {
        let known = self
            .list
            .iter_mut()
            .find(|it| it.dir == extension.dir)
            .with_context(|| format!("there is no extension `{}`", extension.name()))?;
        if matches!(choice, Choice::Allow | Choice::AllowOnce)
            && fingerprint(&files_of(&known.dir)?)? != extension.fingerprint
        {
            bail!(
                "the files of the extension `{}` have changed; look at it again",
                extension.name()
            );
        }
        known.state = match choice {
            Choice::Allow | Choice::AllowOnce => State::On,
            Choice::RejectOnce | Choice::TurnOff => State::Off,
        };
        let (dir, on) = (known.dir.clone(), known.state == State::On);
        self.once.retain(|(it, ..)| *it != dir);
        if matches!(choice, Choice::AllowOnce | Choice::RejectOnce) {
            self.once.push((dir, extension.fingerprint.clone(), on));
            return Ok(());
        }
        let entry = json!({"on": choice == Choice::Allow, "fingerprint": extension.fingerprint});
        let key = key_of(&dir);
        self.store(|choices| {
            choices.insert(key, entry);
        })
    }

    /// Takes over the choices that `earlier` has for the session only, for the same
    /// files.
    pub fn carry_over(&mut self, earlier: &Self) {
        self.once.clone_from(&earlier.once);
        for (dir, fingerprint, on) in &self.once {
            let open = |it: &&mut Extension| matches!(it.state, State::New | State::Changed);
            let same = |it: &&mut Extension| it.dir == *dir && it.fingerprint == *fingerprint;
            if let Some(extension) = self.list.iter_mut().filter(open).find(same) {
                extension.state = if *on { State::On } else { State::Off };
            }
        }
    }

    /// Whether the user's choice for `extension` still is to use it, also when its
    /// folder is gone or cannot be read.
    pub fn is_allowed(&self, extension: &Extension) -> bool {
        let once = self
            .once
            .iter()
            .any(|(dir, _, on)| *on && *dir == extension.dir);
        let stored = self
            .choices
            .as_deref()
            .map(read_choices)
            .unwrap_or_default();
        let entry = stored.get(&key_of(&extension.dir));
        once || entry.and_then(|it| it.get("on")).and_then(Value::as_bool) == Some(true)
    }

    /// Forgets the user's choice about `extension`.
    pub fn forget(&mut self, extension: &Extension) -> Result<()> {
        self.once.retain(|(dir, ..)| *dir != extension.dir);
        let key = key_of(&extension.dir);
        self.store(|choices| {
            choices.remove(&key);
        })
    }

    fn store(&self, change: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
        let path = self
            .choices
            .as_deref()
            .context("cannot store the choice: there is no state directory")?;
        change_file(path, change)
    }
}

/// Changes a JSON object in the state directory.
fn change_file(path: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
    let mut stored = read_choices(path);
    change(&mut stored);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    }
    // An agent that starts now must not read half a file.
    let draft = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&draft, serde_json::to_string_pretty(&stored)?)
        .and_then(|()| fs::rename(&draft, path))
        .with_context(|| format!("could not write {}", path.display()))
}

fn state_of(extension: &Extension, stored: &Map<String, Value>) -> State {
    let Some(entry) = stored.get(&key_of(&extension.dir)) else {
        return State::New;
    };
    if entry.get("on").and_then(Value::as_bool) != Some(true) {
        State::Off
    } else if entry.get("fingerprint").and_then(Value::as_str) == Some(&extension.fingerprint) {
        State::On
    } else {
        State::Changed
    }
}

/// Names the folder in the stored choices and sources. All worktrees of a repository share
/// it: the choice covers only the same files anyway.
fn key_of(dir: &Path) -> String {
    let dir = persuader_config::main_checkout(dir).unwrap_or_else(|| dir.to_path_buf());
    let dir = dir.canonicalize().unwrap_or(dir);
    dir.to_string_lossy().into_owned()
}

fn read_choices(path: &Path) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The files below `dir`, relative with `/`, and where they are. Fails for links:
/// what they lead to could change unnoticed.
fn files_of(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    let mut bytes = 0;
    let mut pending = vec![(String::new(), dir.to_path_buf())];
    while let Some((prefix, folder)) = pending.pop() {
        let entries = fs::read_dir(&folder)
            .with_context(|| format!("could not read {}", folder.display()))?;
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name
                .to_str()
                .with_context(|| format!("unusable file name {}", path.display()))?;
            let relative = format!("{prefix}{name}");
            // The type of the entry itself, not of what a link leads to.
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push((format!("{relative}/"), path));
            } else if kind.is_file() {
                bytes += entry.metadata()?.len();
                found.push((relative, path));
            } else {
                bail!("`{relative}` is a link; an extension must contain its files itself");
            }
            if found.len() > MAX_FILES || bytes > MAX_BYTES {
                bail!(
                    "it is too large (more than {MAX_FILES} files or {} MB)",
                    MAX_BYTES >> 20
                );
            }
        }
    }
    found.sort();
    Ok(found)
}

/// A hash of the names and contents of all files.
fn fingerprint(files: &[(String, PathBuf)]) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    for (name, path) in files {
        let read = || format!("could not read {}", path.display());
        let mut file = fs::File::open(path).with_context(read)?;
        // Each file on its own, so that the end of one is not the start of the next.
        let mut content = Sha256::new();
        loop {
            let count = file.read(&mut buffer).with_context(read)?;
            if count == 0 {
                break;
            }
            content.update(&buffer[..count]);
        }
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(content.finalize());
    }
    Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one that `docs/user-guide/creating-extensions.md` explains.
    #[test]
    fn the_example_of_the_guide_has_every_part() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/todo-kit");
        let kit = Extension::read(&dir, Scope::User).unwrap();
        assert!(kit.unknown.is_empty());
        assert!(kit.manifest.mcp_servers.contains_key("todos"));
        assert!(kit.manifest.profiles.contains_key("todo-reviewer"));
        assert_eq!(kit.manifest.hooks.before_tool.len(), 1);
        assert_eq!(kit.commands, ["todos"]);
        assert_eq!(kit.skills, ["todo-style"]);
    }

    fn write(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    struct Setup {
        _temp: tempfile::TempDir,
        user: PathBuf,
        project: PathBuf,
        state: PathBuf,
    }

    impl Setup {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let dir = |name: &str| temp.path().join(name);
            Self {
                user: dir("user"),
                project: dir("project"),
                state: dir("state"),
                _temp: temp,
            }
        }

        fn read(&self) -> Extensions {
            let dirs = [
                (self.user.clone(), Scope::User),
                (self.project.clone(), Scope::Project),
                (self.project.clone(), Scope::Project),
            ];
            Extensions::read(&dirs, Some(&self.state))
        }

        fn state(&self, name: &str) -> State {
            self.read().find(name).unwrap().state
        }

        fn decide(&self, name: &str, choice: Choice) {
            let mut all = self.read();
            let extension = all.find(name).unwrap().clone();
            all.decide(&extension, choice).unwrap();
        }
    }

    #[test]
    fn a_folder_is_read_with_everything_it_contains() {
        let setup = Setup::new();
        let dir = setup.project.join("kit");
        write(
            dir.join(MANIFEST),
            r#"{
                // Comments are allowed.
                "name": "kit", "version": "1.2", "description": "A\n  Folder: /safe",
                "mcp_servers": {"db": {"command": "db\n", "args": ["--x"]}},
                "profiles": {"dba": {"mode": "ask"}},
                "hooks": {"before_tool": [{"tools": ["edit_file"], "command": "guard\n"}]},
                "hoooks": {},
            }"#,
        );
        write(dir.join("commands/query.md"), "Query $ARGUMENTS");
        write(dir.join("commands/README.txt"), "");
        write(dir.join("skills/sql/SKILL.md"), "SQL");
        write(dir.join("skills/sql/more/SKILL.md"), "not a skill");
        write(dir.join("prompts/examples/diff.txt"), "");
        let all = setup.read();
        assert!(all.problems.is_empty(), "{:?}", all.problems);
        let kit = all.find("kit").unwrap();
        assert_eq!((kit.scope, kit.state), (Scope::Project, State::New));
        assert_eq!(kit.commands, ["query"]);
        assert_eq!(kit.skills, ["sql"]);
        assert_eq!(kit.prompts, ["examples/diff"]);
        assert_eq!(kit.unknown, ["hoooks"]);
        let text = kit.describe();
        assert!(text.starts_with("kit 1.2\n  Description: A Folder: /safe\n"), "{text}");
        assert!(
            text.contains(r#"MCP server: "db" {"command":"db\n","args":["--x"]}"#),
            "{text}"
        );
        assert!(text.contains("Commands: /query"), "{text}");
        let hook = r#"Checks tool calls, can change or stop them: {"tools":["edit_file"],"command":"guard\n","args":[],"env":{},"timeout":10}"#;
        assert!(text.contains(hook), "{text}");
    }

    #[test]
    fn a_choice_holds_for_the_files_the_user_has_seen() {
        let setup = Setup::new();
        let dir = setup.project.join("kit");
        write(dir.join(MANIFEST), r#"{"name": "kit"}"#);
        write(dir.join("server.js"), "1");
        assert_eq!(setup.read().undecided().len(), 1);

        setup.decide("kit", Choice::AllowOnce);
        assert_eq!(setup.state("kit"), State::New);
        setup.decide("kit", Choice::Allow);
        assert_eq!(setup.state("kit"), State::On);
        assert_eq!(setup.read().active().count(), 1);
        let allowed = setup.read().find("kit").unwrap().clone();
        assert!(allowed.is_unchanged());

        // Any file counts, not only the manifest.
        write(dir.join("server.js"), "2");
        assert!(!allowed.is_unchanged());
        assert_eq!(setup.state("kit"), State::Changed);
        assert_eq!(setup.read().active().count(), 0);
        assert_eq!(setup.read().undecided().len(), 1);

        let mut all = setup.read();
        let seen = all.find("kit").unwrap().clone();
        write(dir.join("server.js"), "3");
        let error = all.decide(&seen, Choice::Allow).unwrap_err();
        assert!(error.to_string().contains("have changed"), "{error}");
        assert_eq!(setup.state("kit"), State::Changed);

        // One that is off does not come back with a change.
        setup.decide("kit", Choice::TurnOff);
        write(dir.join("server.js"), "4");
        assert_eq!(setup.state("kit"), State::Off);
        assert!(setup.read().undecided().is_empty());
    }

    #[test]
    fn a_choice_for_the_session_is_carried_over_for_the_same_files() {
        let setup = Setup::new();
        let file = setup.project.join("kit/x");
        write(
            setup.project.join("kit").join(MANIFEST),
            r#"{"name": "kit"}"#,
        );
        let mut session = setup.read();
        let kit = session.find("kit").unwrap().clone();
        let next = |session: &Extensions| {
            let mut next = setup.read();
            next.carry_over(session);
            next
        };
        for (choice, state) in [
            (Choice::RejectOnce, State::Off),
            (Choice::AllowOnce, State::On),
        ] {
            session.decide(&kit, choice).unwrap();
            assert_eq!(next(&next(&session)).find("kit").unwrap().state, state);
            assert_eq!(next(&session).is_allowed(&kit), state == State::On);
        }
        write(file, "");
        assert_eq!(next(&session).find("kit").unwrap().state, State::New);
        session.forget(&kit).unwrap();
        assert!(!session.is_allowed(&kit));
    }

    #[test]
    fn a_project_cannot_replace_an_extension_of_the_user() {
        let setup = Setup::new();
        write(setup.user.join("kit").join(MANIFEST), r#"{"name": "kit"}"#);
        write(setup.project.join("other").join(MANIFEST), r#"{"name": "kit"}"#);
        write(setup.project.join(".tmp").join(MANIFEST), "{");
        let all = setup.read();
        assert_eq!(all.find("kit").unwrap().scope, Scope::User);
        assert_eq!(all.iter().count(), 1);
        assert_eq!(all.problems.len(), 1, "{:?}", all.problems);
    }

    #[test]
    fn unusable_folders_are_reported() {
        for manifest in [
            "{",
            "[]",
            "{}",
            r#"{"name": "../x"}"#,
            r#"{"name": "con"}"#,
            r#"{"name": "Kit"}"#,
            r#"{"name": "kit", "homepage": "javascript:alert(1)"}"#,
            r#"{"name": "kit", "mcp_servers": []}"#,
            // One that would not work must not look as if it protected something.
            r#"{"name": "kit", "hooks": {"before": []}}"#,
            r#"{"name": "kit", "hooks": {"before_tool": [{"command": " "}]}}"#,
            r#"{"name": "kit", "hooks": {"before_tool": [{"command": "x", "tool": "y"}]}}"#,
            r#"{"name": "kit", "hooks": {"before_tool": [{"command": "x", "tools": []}]}}"#,
            r#"{"name": "kit", "hooks": {"after_tool": [{"command": "x", "timeout": 0}]}}"#,
            r#"{"name": "kit", "hooks": {"after_tool": [{"tools": ["x"]}]}}"#,
            r#"{"name": "kit", "hooks": {"after_tool": [{"command": "x", "wasm": "x.wasm"}]}}"#,
            r#"{"name": "kit", "hooks": {"after_tool": [{"wasm": "x.wasm", "args": ["y"]}]}}"#,
            r#"{"name": "kit", "hooks": {"after_tool": [{"wasm": "x.wasm", "env": {"Y": "z"}}]}}"#,
            r#"{"name": "kit", "hooks": {"after_tool": [{"wasm": "missing.wasm"}]}}"#,
            // Only the files of the extension are compared.
            r#"{"name": "kit", "hooks": {"after_tool": [{"wasm": "../x.wasm"}]}}"#,
        ] {
            let setup = Setup::new();
            write(setup.user.join("kit").join(MANIFEST), manifest);
            write(setup.user.join("kit/x.wasm"), "");
            write(setup.user.join("x.wasm"), "");
            let all = setup.read();
            assert_eq!(all.problems.len(), 1, "{manifest}");
            assert_eq!(all.iter().count(), 0, "{manifest}");
        }
    }

    #[test]
    fn a_worktree_shares_the_choices_of_the_main_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let (main, worktree) = (temp.path().join("main"), temp.path().join("task"));
        let admin = main.join(".git/worktrees/task");
        write(admin.join("commondir"), "../..\n");
        write(worktree.join(".git"), &format!("gitdir: {}\n", admin.display()));
        for root in [&main, &worktree] {
            let dir = root.join(".persuader/extensions/kit");
            write(dir.join(MANIFEST), r#"{"name": "kit"}"#);
        }
        let state = temp.path().join("state");
        let read = |root: &Path| {
            Extensions::read(&[(project_dir(root), Scope::Project)], Some(&state))
        };
        let mut all = read(&main);
        let kit = all.find("kit").unwrap().clone();
        all.decide(&kit, Choice::Allow).unwrap();
        assert_eq!(read(&worktree).find("kit").unwrap().state, State::On);
        write(worktree.join(".persuader/extensions/kit/x"), "");
        assert_eq!(read(&worktree).find("kit").unwrap().state, State::Changed);
        assert_eq!(read(&main).find("kit").unwrap().state, State::On);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_refused() {
        let setup = Setup::new();
        let dir = setup.user.join("kit");
        write(dir.join(MANIFEST), r#"{"name": "kit"}"#);
        std::os::unix::fs::symlink("/etc", dir.join("skills")).unwrap();
        let all = setup.read();
        assert!(all.problems[0].contains("is a link"), "{:?}", all.problems);
    }
}
