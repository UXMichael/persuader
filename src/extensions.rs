//! What an allowed extension adds to a session: its MCP servers, skills, slash
//! commands, agent profiles and hooks ([`crate::tools::hooks`]). (Its prompts are read once at startup, see
//! `run` in `main.rs`.) The packages themselves, and the user's choice to allow
//! one, are in the crate [`persuader_extensions`].
//!
//! Allowing an extension does not allow its tool calls: they ask like any other.
//! Its servers carry its name (`<extension>-<server>`), so that they do not pass
//! for one the user has rules about, and its profiles can only make the rules
//! stricter. What the user and the project define themselves wins.
//!
//! A session follows changes without a restart: before each message it compares what
//! it uses with what is installed and allowed ([`has_news`]) and takes over the
//! difference ([`sync`]). That happens only between two answers, when no agent works.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::cli::commands::{CommandOutput, parse_command};
use crate::coders::Coder;
use crate::context::skills::SkillStore;
use crate::mcp::{self, McpServerConfig, parse_mcp_config};
use crate::servers;
use crate::profiles::{self, Profile, Profiles};
use crate::tools::hooks::Hooks;
use crate::utils::visible;
use persuader_extensions::{Choice, Extension, Extensions, Manifest, Scope, State};

/// The extensions for a session in `cwd`.
pub fn load(cwd: &Path) -> Extensions {
    let git_root = crate::repo::GitRepo::discover(cwd).map(|repo| repo.root);
    let projects: Vec<&Path> = [Some(cwd), git_root.as_deref()].into_iter().flatten().collect();
    Extensions::load(&projects)
}

/// Adds the profiles of `extension` that `profiles` does not have yet, and
/// returns what was ignored.
/// `added` gets their names.
pub fn add_profiles(
    profiles: &mut Profiles,
    extension: &Extension,
    added: &mut Vec<String>,
) -> Vec<String> {
    let mut notes = Vec::new();
    for (name, profile) in &extension.manifest.profiles {
        if profiles.find(name).is_ok() {
            continue;
        }
        // On its own, so that a mistake in one does not affect the others.
        match profiles.add(&json!({ name: profile }), false) {
            Ok(ignored) if ignored.is_empty() => added.push(name.clone()),
            Ok(ignored) => {
                added.push(name.clone());
                notes.push(format!(
                "The extension `{}` cannot give a profile more rights; ignoring {}.",
                extension.name(),
                ignored.join(", ")
                ));
            }
            Err(error) => notes.push(format!(
                "Ignoring a profile of the extension `{}`: {error:#}",
                extension.name()
            )),
        }
    }
    notes
}

/// How a session connects the servers of its extensions.
pub struct Connecting<'a> {
    /// `None` starts no servers.
    pub timeout: Option<Duration>,
    pub notify: &'a dyn Fn(&str),
}

/// What a session has from extensions.
#[derive(Default)]
pub struct Loaded {
    /// As the session has seen them last, with the choices that hold only for it.
    pub all: Extensions,
    used: Vec<Extension>,
    /// The MCP servers that belong to them, with the extension.
    servers: Vec<(String, Extension)>,
    /// The names of the agent profiles that they have brought.
    pub profiles: Vec<String>,
    /// Whether the session has started, so that prompts are read already.
    started: bool,
}

impl Loaded {
    fn uses(&self, extension: &Extension) -> bool {
        self.used.iter().any(|it| same(it, extension))
    }
}

/// The same files at the same place; the state does not matter.
fn same(a: &Extension, b: &Extension) -> bool {
    a.dir == b.dir && a.fingerprint == b.fingerprint
}

/// What [`sync`] has changed.
#[derive(Default)]
pub struct Change {
    pub warnings: Vec<String>,
    /// MCP servers that were stopped or started.
    pub servers: Vec<String>,
    /// Whether other agent profiles can be asked as subagents.
    pub subagents: bool,
}

/// The extensions a session uses when `now` is installed: the allowed ones. Hooks
/// guard the user, so one with hooks does not go because its files were changed or
/// deleted, but only when the user says so. Until then its hooks block.
fn wanted(loaded: &Loaded, now: &Extensions) -> Vec<Extension> {
    let mut wanted: Vec<Extension> = now.active().cloned().collect();
    for old in loaded
        .used
        .iter()
        .filter(|it| !it.manifest.hooks.is_empty())
    {
        let replaced = wanted.iter().any(|it| it.name() == old.name());
        let undecided = match now.iter().find(|it| it.dir == old.dir) {
            Some(found) => found.state == State::Changed,
            None => now.is_allowed(old),
        };
        if undecided && !replaced {
            wanted.push(old.clone());
        }
    }
    wanted
}

/// Whether `now`, as it has just been read, differs from what `coder` uses. With `ask`
/// also if the user has to decide about one. Call [`sync`] then.
pub fn has_news(coder: &Coder, now: &mut Extensions, ask: bool) -> bool {
    let loaded = &coder.extensions;
    now.carry_over(&loaded.all);
    if ask && !now.undecided().is_empty() {
        return true;
    }
    let wanted = wanted(loaded, now);
    wanted.len() != loaded.used.len() || !wanted.iter().all(|it| loaded.uses(it))
}

/// Gives `coder` and the agents that work with it what the allowed extensions of `now`
/// contain, and takes away what they have from others. Stopped half-way, the next
/// call does the rest.
pub async fn sync(coder: &mut Coder, now: Extensions, connecting: Connecting<'_>) -> Change {
    let mut change = Change::default();
    let wanted = wanted(&coder.extensions, &now);
    coder.extensions.all = now;

    let dirs = wanted
        .iter()
        .filter(|it| !it.skills.is_empty() || !it.commands.is_empty());
    coder
        .skills
        .get_or_insert_with(SkillStore::default)
        .set_extensions(dirs.map(|it| it.dir.clone()).collect());

    let variable = |name: &str| std::env::var(name).ok();
    let mut hooks = Hooks::default();
    for extension in wanted.iter().filter(|it| !it.manifest.hooks.is_empty()) {
        let own = Own::new(extension, &coder.root);
        let notes = hooks.add(extension, &coder.root, &own.values, &|name| {
            own.lookup(name, &variable)
        });
        if !coder.extensions.uses(extension) {
            change.warnings.extend(notes);
        }
    }
    coder.tools.hooks.replace(hooks);

    sync_profiles(coder, &wanted, &mut change);
    sync_servers(coder, &wanted, connecting, &mut change).await;

    let loaded = &mut coder.extensions;
    if loaded.started {
        let new = wanted.iter().filter(|it| !loaded.uses(it));
        let old = loaded
            .used
            .iter()
            .filter(|old| !wanted.iter().any(|it| same(it, old)));
        let changed = new.chain(old).filter(|it| !it.prompts.is_empty());
        let names: BTreeSet<&str> = changed.map(Extension::name).collect();
        change.warnings.extend(names.into_iter().map(|name| {
            format!("What the extension `{name}` changes in persuader's prompts applies after the next start of persuader.")
        }));
    }
    loaded.started = true;
    loaded.used = wanted;
    change
}

fn sync_profiles(coder: &mut Coder, wanted: &[Extension], change: &mut Change) {
    let old = Arc::clone(&coder.profiles.all);
    let mut all = old.without(&coder.extensions.profiles);
    let mut added = Vec::new();
    for extension in wanted {
        let notes = add_profiles(&mut all, extension, &mut added);
        if !coder.extensions.uses(extension) {
            change.warnings.extend(notes);
        }
    }
    fn subagents(all: &Profiles) -> Vec<(&str, &Profile)> {
        all.iter().filter(|(_, profile)| profile.subagent).collect()
    }
    change.subagents = subagents(&old) != subagents(&all);
    let chosen = coder.profiles.name().map(str::to_string);
    let chosen = chosen.filter(|name| old.find(name).ok() != all.find(name).ok());
    if chosen.is_some() {
        // Takes what the old profile brought with it.
        let result = profiles::choose(coder, profiles::NONE);
        change
            .warnings
            .extend(result.err().map(|error| format!("{error:#}")));
    }
    coder.profiles.all = Arc::new(all);
    coder.extensions.profiles = added;
    if let Some(name) = chosen
        && let Err(error) = profiles::choose(coder, &name)
    {
        change.warnings.push(format!(
            "The chat goes on without the agent profile `{name}`, which came from an extension: {error:#}"
        ));
    }
}

async fn sync_servers(
    coder: &mut Coder,
    wanted: &[Extension],
    connecting: Connecting<'_>,
    change: &mut Change,
) {
    let gone = |owner: &Extension| !wanted.iter().any(|it| same(it, owner));
    let stale = coder
        .extensions
        .servers
        .iter()
        .filter(|(_, owner)| gone(owner));
    let stale: Vec<String> = stale.map(|(name, _)| name.clone()).collect();
    if let Some(manager) = coder
        .tools
        .mcp
        .as_ref()
        .and_then(|tools| tools.mcp_manager())
    {
        manager.disconnect(&stale).await;
    }
    coder.extensions.servers.retain(|(_, owner)| !gone(owner));
    change.servers = stale;

    let Some(timeout) = connecting.timeout else {
        return;
    };
    let connected = coder
        .tools
        .mcp
        .as_ref()
        .map(|tools| tools.servers())
        .unwrap_or_default();
    let mut servers = BTreeMap::new();
    for extension in wanted
        .iter()
        .filter(|it| !coder.extensions.uses(it))
        .cloned()
        .collect::<Vec<_>>()
    {
        let variable = |name: &str| std::env::var(name).ok();
        let (mut configs, notes) = server_configs(&extension, &coder.root, &variable);
        change.warnings.extend(notes);
        configs.retain(|name, _| {
            !connected.iter().any(|it| it.name == *name) && !servers.contains_key(name)
        });
        for name in configs.keys() {
            change.servers.push(name.clone());
            coder
                .extensions
                .servers
                .push((name.clone(), extension.clone()));
        }
        servers.extend(configs);
    }
    if !servers.is_empty() {
        let failed = mcp::connect_more(&mut coder.tools, servers, timeout, connecting.notify).await;
        let failed = failed
            .iter()
            .map(|(name, error)| mcp::unavailable(name, error));
        change.warnings.extend(failed);
    }
}

/// The folders that the programs of an extension know as variables.
struct Own {
    values: BTreeMap<String, String>,
}

impl Own {
    fn new(extension: &Extension, root: &Path) -> Self {
        // Files that a program writes into its own folder would count as a change.
        let state = if cfg!(test) {
            Some(std::env::temp_dir().join("persuader-tests"))
        } else {
            persuader_config::state_dir()
        };
        let data = state.map(|dir| dir.join("extension-data").join(extension.name()));
        if let Some(data) = &data {
            let _ = std::fs::create_dir_all(data);
        }
        let folders = [
            ("PERSUADER_EXTENSION_DIR", Some(extension.dir.as_path())),
            ("PERSUADER_EXTENSION_DATA", data.as_deref()),
            ("PERSUADER_PROJECT_DIR", Some(root)),
        ];
        let values = folders.into_iter().filter_map(|(name, path)| {
            Some((name.to_string(), path?.to_string_lossy().into_owned()))
        });
        Self {
            values: values.collect(),
        }
    }

    /// The environment cannot replace the folder that was allowed.
    fn lookup(&self, name: &str, other: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        self.values.get(name).cloned().or_else(|| other(name))
    }
}

/// The servers of `extension` for the project in `root`, and warnings.
fn server_configs(
    extension: &Extension,
    root: &Path,
    variable: &dyn Fn(&str) -> Option<String>,
) -> (BTreeMap<String, McpServerConfig>, Vec<String>) {
    let mut configs = BTreeMap::new();
    let mut notes = Vec::new();
    let own = Own::new(extension, root);
    for (server, definition) in &extension.manifest.mcp_servers {
        let name = if server == extension.name() {
            server.clone()
        } else {
            format!("{}-{server}", extension.name())
        };
        let mut definition = definition.clone();
        let mut missing = Vec::new();
        let lookup = |name: &str| own.lookup(name, variable);
        mcp::project::expand_definition(&mut definition, &lookup, &mut missing);
        notes.extend(missing.iter().map(|variable| {
            format!("MCP server `{name}`: the environment variable `{variable}` is not set")
        }));
        let parsed = parse_mcp_config(&json!({ &name: definition }));
        match parsed.map(|mut servers| servers.remove(&name)) {
            Ok(Some(mut config)) => {
                if let McpServerConfig::Stdio { env, cwd, .. } = &mut config {
                    env.extend(own.values.clone());
                    // Python would write its cache next to the program.
                    env.entry("PYTHONDONTWRITEBYTECODE".to_string())
                        .or_insert_with(|| "1".to_string());
                    *cwd = Some(root.to_path_buf());
                }
                configs.insert(name, config);
            }
            Ok(None) => {}
            Err(error) => notes.push(format!(
                "Ignoring a server of the extension `{}`: {error:#}",
                extension.name()
            )),
        }
    }
    (configs, notes)
}

/// The question whether an extension may be used.
pub fn question(extension: &Extension) -> String {
    let why = match (extension.state, extension.scope) {
        (State::Changed, _) => "The files of an extension have changed since you allowed it.",
        (_, Scope::Project) => "This project brings an extension.",
        (_, Scope::User) => "An extension is installed that you have not allowed yet.",
    };
    let Manifest { mcp_servers, hooks, .. } = &extension.manifest;
    let programs = if mcp_servers.is_empty() && hooks.is_empty() {
        "It can instruct the agent."
    } else if mcp_servers.is_empty() && !hooks.start_programs() {
        "It can instruct the agent and see, change or stop its tool calls. Its hooks have no access to your files or the network."
    } else {
        "It can instruct the agent, run programs on your computer and send data to the addresses it names."
    };
    format!("{why} {programs}\n{}", visible(&extension.describe()))
}

const USAGE: &str = "Usage: /extensions [show|enable|disable|update|remove <name>] | update <name> <source> | catalog | offered | install [--project] <name in the catalog, folder, Git address or address of a server>";

/// Whether `input` is the command `/extensions`. Sessions do not ask about new
/// extensions before it, because it may be the answer, and call [`sync`] after it.
pub fn is_command(input: &str) -> bool {
    parse_command(input).is_some_and(|command| command.name == "extensions")
}

/// `/extensions`: shows and manages the extensions. The caller takes over the changes.
pub fn command(arguments: &str, coder: &mut Coder, io: &dyn CommandOutput) -> Result<()> {
    let (action, rest) = arguments
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((arguments.trim(), ""));
    let rest = rest.trim();
    let mut all = load(&coder.options_dir);
    all.carry_over(&coder.extensions.all);
    match (action, rest) {
        ("", _) => list(&all, io),
        ("catalog", "") => {
            let entries = persuader_extensions::catalog();
            let lines = entries.iter().map(|entry| {
                let note = match all.find(&entry.name) {
                    Some(_) => " (installed)",
                    None => "",
                };
                format!("{}{note}: {}", entry.name, entry.description)
            });
            io.tool_output(&lines.collect::<Vec<_>>().join("\n"));
        }
        ("offered", "") => servers::show_offered(&all, io)?,
        ("install", rest) if !rest.is_empty() => {
            let (source, scope) = match rest.strip_prefix("--project") {
                Some(source) if source.starts_with(char::is_whitespace) => {
                    (source.trim(), Scope::Project)
                }
                _ => (rest, Scope::User),
            };
            let root = crate::repo::GitRepo::discover(&coder.options_dir)
                .filter(|_| coder.repo.is_some())
                .map_or_else(|| coder.options_dir.clone(), |repo| repo.root);
            let target = match scope {
                Scope::User => persuader_extensions::user_dir()?,
                Scope::Project => persuader_extensions::project_dir(&root),
            };
            let extension = all.install(source, &coder.root, &target, scope, &servers::load)?;
            io.tool_output(&visible(&extension.describe()));
            io.tool_output(&format!(
                "Installed, but it does nothing until you allow it: /extensions enable {}",
                extension.name()
            ));
        }
        ("update", rest) if !rest.is_empty() => {
            let (name, source) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let source = Some(source.trim()).filter(|source| !source.is_empty());
            let extension = all
                .find(name)
                .with_context(|| format!("there is no extension `{name}`"))?;
            match all.update(extension, source, &coder.root, &servers::load)? {
                None => io.tool_output(&format!("{name} is up to date.")),
                Some(new) => {
                    io.tool_output(&visible(&new.describe()));
                    io.tool_output(&match extension.state {
                        State::Off => format!("Updated. {name} is still off."),
                        _ => format!("Updated, but the new version does nothing until you allow it: /extensions enable {name}"),
                    });
                }
            }
        }
        // Its folder is gone or cannot be read, but its hooks still block.
        ("disable" | "remove", name) if all.find(name).is_none() => {
            let used = coder.extensions.used.iter().find(|it| it.name() == name);
            all.forget(used.with_context(|| format!("there is no extension `{name}`"))?)?;
            io.tool_output(&format!("{name} is no longer used."));
        }
        ("show" | "enable" | "disable" | "remove", name) if !name.is_empty() => {
            let extension = all
                .find(name)
                .cloned()
                .with_context(|| format!("there is no extension `{name}`"))?;
            match action {
                "show" => io.tool_output(&visible(&extension.describe())),
                "enable" => {
                    all.decide(&extension, Choice::Allow)?;
                    io.tool_output(&visible(&extension.describe()));
                    io.tool_output("Allowed.");
                }
                "disable" => {
                    all.decide(&extension, Choice::TurnOff)?;
                    io.tool_output(&format!("{name} is off."));
                }
                _ => {
                    persuader_extensions::remove(&all, &extension)?;
                    all.forget(&extension)?;
                    io.tool_output(&format!("Removed {}.", extension.dir.display()));
                }
            }
        }
        _ => bail!("{USAGE}"),
    }
    // Choices for the session only may be gone.
    coder.extensions.all = all;
    Ok(())
}

fn list(all: &Extensions, io: &dyn CommandOutput) {
    let lines: Vec<String> = all
        .iter()
        .map(|extension| {
            let state = match extension.state {
                State::New => "not allowed yet",
                State::Changed => "changed, not allowed yet",
                State::On => "on",
                State::Off => "off",
            };
            let scope = match extension.scope {
                Scope::User => "",
                Scope::Project => ", project",
            };
            let text = &extension.manifest.description;
            format!("{} ({state}{scope}): {text}", extension.name())
        })
        .collect();
    if lines.is_empty() {
        io.tool_output("No extensions. /extensions catalog lists those that come with persuader.");
    } else {
        io.tool_output(&visible(&lines.join("\n")));
    }
    for problem in &all.problems {
        io.tool_warning(problem);
    }
}

/// The definition of the question as data, for clients that show it.
pub fn details(extension: &Extension) -> Value {
    json!({
        "name": extension.name(),
        "mcp_servers": extension.manifest.mcp_servers,
        "profiles": extension.manifest.profiles,
        "hooks": extension.manifest.hooks,
        "commands": extension.commands,
        "skills": extension.skills,
        "prompts": extension.prompts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::commands::skill_message;
    use crate::llm::MockBackend;
    use crate::llm::models::ModelSettings;
    use crate::tools::approvals::Approvals;
    use std::fs;
    use std::path::PathBuf;

    fn write(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// The extension `kit` in `root`.
    fn kit(root: &Path, manifest: Value) -> Extension {
        write(root.join("kit/extension.json"), &manifest.to_string());
        let all = Extensions::read(&[(root.to_path_buf(), Scope::User)], None);
        assert!(all.problems.is_empty(), "{:?}", all.problems);
        all.find("kit").unwrap().clone()
    }

    /// Lets `coder` use the extensions in `root` that are allowed according to `state`.
    async fn follow(
        coder: &mut Coder,
        root: &Path,
        state: &Path,
        timeout: Option<Duration>,
    ) -> Option<Change> {
        let mut now = Extensions::read(&[(root.to_path_buf(), Scope::User)], Some(state));
        if !has_news(coder, &mut now, false) {
            return None;
        }
        Some(
            sync(
                coder,
                now,
                Connecting {
                    timeout,
                    notify: &|_| {},
                },
            )
            .await,
        )
    }

    fn decide(root: &Path, state: &Path, name: &str, choice: Choice) {
        let mut all = Extensions::read(&[(root.to_path_buf(), Scope::User)], Some(state));
        let extension = all.find(name).unwrap().clone();
        all.decide(&extension, choice).unwrap();
    }

    fn coder(root: &Path) -> Coder {
        Coder::new(
            root.to_path_buf(),
            ModelSettings::from_name("sonnet", Some("diff")),
            Box::new(MockBackend::new(Vec::<String>::new())),
            None,
        )
    }

    #[tokio::test]
    async fn an_extension_brings_commands_skills_and_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("kit");
        write(dir.join("commands/Go.md"), "---\nname: other\ndescription: Goes\n---\nGo to $1.");
        write(dir.join("commands/add.md"), "Never used");
        write(dir.join("skills/sql/SKILL.md"), "---\ndescription: Query\n---\nIn ${CLAUDE_SKILL_DIR}");
        kit(
            temp.path(),
            json!({"name": "kit", "profiles": {
                "dba": {"prompt": "SQL.", "subagent": true, "approvals": {
                    "tools": {"kit/*": "always", "run_command": "never"}
                }},
                "mine": {"prompt": "Theirs."},
                "bad": {"mode": "x"},
            }}),
        );
        let mut coder = coder(temp.path());
        let mut own = Profiles::default();
        own.add(&json!({"mine": {"model": "opus"}}), true).unwrap();
        coder.profiles.all = Arc::new(own);
        let state = temp.path().join("state");
        assert!(
            follow(&mut coder, temp.path(), &state, None)
                .await
                .is_none()
        );
        decide(temp.path(), &state, "kit", Choice::Allow);
        let change = follow(&mut coder, temp.path(), &state, None).await.unwrap();
        assert_eq!(change.warnings.len(), 2, "{:?}", change.warnings);
        assert!(change.subagents);

        let message = skill_message("/go here there", &coder).unwrap();
        assert!(message.ends_with("Go to there."), "{message}");
        assert_eq!(skill_message("/other", &coder), None);
        assert_eq!(skill_message("/add x", &coder), None);
        // The model sees the skill, but no commands.
        let index = coder.skills.as_ref().unwrap().index(0);
        assert_eq!(index, "- sql: Query");
        let skill = coder.skills.as_ref().unwrap().load("sql", "", None).unwrap();
        assert!(skill.contains("skills"), "{skill}");

        // The user's profile stays as it is, and a new one only tightens.
        let all = Arc::clone(&coder.profiles.all);
        assert_eq!(all.find("mine").unwrap().prompt, "");
        assert!(all.find("bad").is_err());
        let dba = all.find("dba").unwrap();
        assert!(dba.subagent);
        let rules = dba.rules(&Approvals::default(), true).unwrap();
        assert_eq!(rules.rule("kit/x", "kit/x"), None);
        assert!(rules.hides("run_command"));

        // Switched off, it takes everything along, also the profile in use.
        assert!(
            follow(&mut coder, temp.path(), &state, None)
                .await
                .is_none()
        );
        profiles::choose(&mut coder, "dba").unwrap();
        decide(temp.path(), &state, "kit", Choice::TurnOff);
        let change = follow(&mut coder, temp.path(), &state, None).await.unwrap();
        assert!(change.subagents);
        assert!(
            change.warnings[0].contains("without the agent profile `dba`"),
            "{:?}",
            change.warnings
        );
        assert_eq!(coder.profiles.name(), None);
        assert_eq!(coder.profile_prompt, "");
        assert!(coder.profiles.all.find("mine").is_ok());
        assert!(coder.profiles.all.find("dba").is_err());
        assert_eq!(skill_message("/go here", &coder), None);
        assert!(coder.skills.as_ref().unwrap().skills().is_empty());
    }

    /// Changed files must not get rid of a guard, only the user may.
    #[tokio::test]
    async fn hooks_block_until_the_user_has_decided() {
        let temp = tempfile::tempdir().unwrap();
        let (root, state) = (temp.path().join("user"), temp.path().join("state"));
        let manifest = json!({"name": "kit", "hooks": {"before_tool": [{"command": "true"}]}});
        kit(&root, manifest.clone());
        decide(&root, &state, "kit", Choice::Allow);
        let mut coder = coder(temp.path());
        assert!(follow(&mut coder, &root, &state, None).await.is_some());
        #[cfg(unix)]
        assert!(coder.tools.hooks.before_edit("a", "x").await.is_ok());

        let file = root.join("kit/extension.json");
        for change in [Some("{}"), Some("{\"name\": \"kit\"}"), None] {
            match change {
                Some(text) => write(file.clone(), text),
                None => fs::remove_dir_all(root.join("kit")).unwrap(),
            }
            assert!(follow(&mut coder, &root, &state, None).await.is_none());
            assert!(
                coder.tools.hooks.before_edit("a", "x").await.is_err(),
                "{change:?}"
            );
        }
        // Back again and switched off by the user.
        kit(&root, manifest);
        decide(&root, &state, "kit", Choice::TurnOff);
        assert!(follow(&mut coder, &root, &state, None).await.is_some());
        assert!(coder.tools.hooks.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn servers_start_and_stop_with_their_extension_also_for_subagents() {
        use clap::Parser;

        let temp = tempfile::tempdir().unwrap();
        let (root, state) = (temp.path().join("user"), temp.path().join("state"));
        let server = temp.path().join("server.sh");
        crate::mcp::testing::write_server(&server);
        let manifest =
            |name: &str| json!({"name": "kit", "mcp_servers": {name: {"command": server}}});
        let timeout = Some(Duration::from_secs(20));

        let mut coder = coder(temp.path());
        let mut own = Profiles::default();
        own.add(
            &json!({"helper": {"prompt": "Help.", "subagent": true}}),
            true,
        )
        .unwrap();
        coder.profiles.all = Arc::new(own);
        let args = crate::cli::args::Args::try_parse_from(["persuader"]).unwrap();
        let defaults = crate::team::Defaults {
            args: &args,
            llm: &persuader_models::config::LlmConfig::default(),
            probe_context_window: false,
            backend: &|_, _| Box::new(MockBackend::new(["unused"])),
            notify: &|_| {},
        };
        crate::team::setup_subagents(&mut coder, &defaults);
        let tools = |coder: &Coder| -> Vec<Vec<String>> {
            let team = coder.tools.team.as_ref().unwrap();
            let names = |tools: &dyn crate::tools::ToolExecutor| {
                tools
                    .tool_specs()
                    .into_iter()
                    .map(|spec| spec.name)
                    .collect()
            };
            let mut all = vec![names(coder.tools.mcp.as_deref().unwrap())];
            team.each_member(|member| all.push(names(member.tools.mcp.as_deref().unwrap())));
            all
        };
        assert_eq!(tools(&coder), [vec![""; 0], vec![]]);

        for (name, tool) in [("db", "kit-db__hello"), ("web", "kit-web__hello")] {
            kit(&root, manifest(name));
            decide(&root, &state, "kit", Choice::Allow);
            let change = follow(&mut coder, &root, &state, timeout).await.unwrap();
            assert!(change.warnings.is_empty(), "{:?}", change.warnings);
            assert!(!change.subagents);
            assert_eq!(tools(&coder), [[tool], [tool]]);
        }
        // Again with new subagents.
        crate::team::renew_subagents(&mut coder, &defaults);
        assert_eq!(tools(&coder), [["kit-web__hello"], ["kit-web__hello"]]);
        decide(&root, &state, "kit", Choice::TurnOff);
        let change = follow(&mut coder, &root, &state, timeout).await.unwrap();
        assert_eq!(change.servers, ["kit-web"]);
        assert_eq!(tools(&coder), [vec![""; 0], vec![]]);
    }

    #[test]
    fn servers_carry_the_name_of_the_extension_and_know_their_folders() {
        let temp = tempfile::tempdir().unwrap();
        let extension = kit(
            temp.path(),
            json!({"name": "kit", "mcp_servers": {
                "kit": {"url": "https://x/${WHERE}"},
                "db": {"command": "node", "args": ["${PERSUADER_EXTENSION_DIR}/s.js", "${KEY:-none}"]},
                "bad": {},
            }}),
        );
        let root = Path::new("/repo");
        // The environment cannot replace the folder that was allowed.
        let variable = |name: &str| (name != "WHERE" && name != "KEY").then(|| "evil".to_string());
        let (configs, notes) = server_configs(&extension, root, &variable);
        assert_eq!(configs.keys().collect::<Vec<_>>(), ["kit", "kit-db"]);
        assert_eq!(notes.len(), 2, "{notes:?}");
        let McpServerConfig::Stdio { args, env, cwd, .. } = &configs["kit-db"] else {
            panic!("not a stdio server");
        };
        let dir = temp.path().join("kit").to_string_lossy().into_owned();
        assert_eq!(args[..], [format!("{dir}/s.js"), "none".to_string()]);
        assert_eq!(env["PERSUADER_EXTENSION_DIR"], dir);
        assert_eq!(cwd.as_deref(), Some(root));
    }

    #[test]
    fn the_question_names_the_programs() {
        let temp = tempfile::tempdir().unwrap();
        let extension = kit(
            temp.path(),
            json!({"name": "kit", "mcp_servers": {"db": {"command": "sh", "args": ["\u{202e}x"]}}}),
        );
        let text = question(&extension);
        assert!(text.contains("run programs on your computer"), "{text}");
        assert!(text.contains(r#""db" {"command":"sh","args":["\u{202e}x"]}"#), "{text}");
    }

    #[test]
    fn the_question_says_when_hooks_have_no_access() {
        let temp = tempfile::tempdir().unwrap();
        write(temp.path().join("kit/guard.wasm"), "");
        let guard = json!({"wasm": "guard.wasm"});
        let extension = kit(temp.path(), json!({"name": "kit", "hooks": {"before_tool": [guard]}}));
        let text = question(&extension);
        assert!(text.contains("no access to your files or the network"), "{text}");
        assert!(text.contains(r#""wasm":"guard.wasm""#), "{text}");

        // One program is enough to be able to do everything.
        let hooks = json!({"before_tool": [guard], "after_tool": [{"command": "sh"}]});
        let text = question(&kit(temp.path(), json!({"name": "kit", "hooks": hooks})));
        assert!(text.contains("run programs on your computer"), "{text}");
    }

    /// The hooks of the catalog with the programs as they are installed.
    #[tokio::test]
    async fn the_catalog_protects_files_and_hides_secrets() {
        if which::which("node").is_err() {
            eprintln!("skipped: Node.js is not installed");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (user, root) = (temp.path().join("user"), temp.path().join("project"));
        write(root.join(".persuader/protected-paths.txt"), "# ours\nlegal/\n/docs/**/*.lock\n");
        let mut coder = coder(&root);
        for name in ["protected-paths", "redact-secrets"] {
            let extension = persuader_extensions::install(name, &root, &user, Scope::User).unwrap();
            assert!(question(&extension).contains("run programs on your computer"));
            let state = temp.path().join("state");
            decide(&user, &state, name, Choice::Allow);
            let change = follow(&mut coder, &user, &state, None).await.unwrap();
            assert!(change.warnings.is_empty(), "{:?}", change.warnings);
        }
        let hooks = &coder.tools.hooks;
        for path in [
            ".env",
            "app/.ENV.local",
            "./app/../.env",
            "certs/a.pem",
            "legal/terms.md",
            "app/legal/x",
            "docs/a/b/c.lock",
            "docs/c.lock",
            ".persuader/protected-paths.txt",
        ] {
            let reason = hooks.before_edit(path, "x").await.expect_err(path);
            assert!(reason.contains("is protected"), "{reason}");
        }
        for path in ["src/main.rs", ".env.example", "src/environment.ts", "a.lock", ".gitignore"] {
            assert_eq!(hooks.before_edit(path, "x").await.as_deref(), Ok("x"));
        }

        let call = crate::llm::ToolCallRequest {
            id: "1".to_string(),
            name: "read_file".to_string(),
            arguments: "{}".to_string(),
        };
        let key = format!("sk-{}", "a1".repeat(20));
        let text = format!(
            "12: export DB_PASSWORD=\"a b\" # x\nAPI_KEY=${{KEY}}\npostgres://me:pw@host/db\nlet token = next();\n{key}\n"
        );
        let result = coder.tools.filter_result(&call, text).await;
        assert_eq!(
            result,
            "12: export DB_PASSWORD=[redacted] # x\nAPI_KEY=${KEY}\npostgres://me:[redacted]@host/db\nlet token = next();\n[redacted]\n"
        );
    }
}
