//! What an allowed extension adds to a session: its MCP servers, skills, slash
//! commands, agent profiles and hooks ([`crate::tools::hooks`]). (Its prompts are read once at startup, see
//! `run` in `main.rs`.) The packages themselves, and the user's choice to allow
//! one, are in the crate [`persuader_extensions`].
//!
//! Allowing an extension does not allow its tool calls: they ask like any other.
//! Its servers carry its name (`<extension>-<server>`), so that they do not pass
//! for one the user has rules about, and its profiles can only make the rules
//! stricter. What the user and the project define themselves wins.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::cli::commands::CommandOutput;
use crate::coders::Coder;
use crate::context::skills::SkillStore;
use crate::mcp::{self, McpServerConfig, parse_mcp_config};
use crate::profiles::Profiles;
use crate::utils::visible;
use persuader_extensions::{Choice, Extension, Extensions, Scope, State};

/// The extensions for a session in `cwd`.
pub fn load(cwd: &Path) -> Extensions {
    let git_root = crate::repo::GitRepo::discover(cwd).map(|repo| repo.root);
    let projects: Vec<&Path> = [Some(cwd), git_root.as_deref()].into_iter().flatten().collect();
    Extensions::load(&projects)
}

/// Adds the profiles of `extension` that `profiles` does not have yet, and
/// returns what was ignored.
pub fn add_profiles(profiles: &mut Profiles, extension: &Extension) -> Vec<String> {
    let mut notes = Vec::new();
    for (name, profile) in &extension.manifest.profiles {
        if profiles.find(name).is_ok() {
            continue;
        }
        // On its own, so that a mistake in one does not affect the others.
        match profiles.add(&json!({ name: profile }), false) {
            Ok(ignored) if ignored.is_empty() => {}
            Ok(ignored) => notes.push(format!(
                "The extension `{}` cannot give a profile more rights; ignoring {}.",
                extension.name(),
                ignored.join(", ")
            )),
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

/// Gives `coder` what the allowed `extensions` contain and returns warnings.
pub async fn apply(
    coder: &mut Coder,
    extensions: &[Extension],
    connecting: Connecting<'_>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut servers = BTreeMap::new();
    let mut profiles = None;
    for extension in extensions {
        if !extension.skills.is_empty() || !extension.commands.is_empty() {
            coder
                .skills
                .get_or_insert_with(SkillStore::default)
                .add_extension(extension.name(), &extension.dir);
        }
        if !extension.manifest.profiles.is_empty() {
            let all = profiles.get_or_insert_with(|| Profiles::clone(&coder.profiles.all));
            warnings.extend(add_profiles(all, extension));
        }
        let variable = |name: &str| std::env::var(name).ok();
        if !extension.manifest.hooks.is_empty() {
            let own = Own::new(extension, &coder.root);
            let hooks = Arc::make_mut(&mut coder.tools.hooks);
            warnings.extend(hooks.add(extension, &coder.root, &own.values, &|name| {
                own.lookup(name, &variable)
            }));
        }
        if connecting.timeout.is_some() {
            let (configs, notes) = server_configs(extension, &coder.root, &variable);
            servers.extend(configs);
            warnings.extend(notes);
        }
    }
    if let Some(profiles) = profiles {
        coder.profiles.all = Arc::new(profiles);
    }
    if let Some(timeout) = connecting.timeout
        && !servers.is_empty()
    {
        let failed = mcp::connect_more(&mut coder.tools, servers, timeout, connecting.notify).await;
        warnings.extend(failed.iter().map(|(name, error)| mcp::unavailable(name, error)));
    }
    warnings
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
    let programs = if extension.manifest.mcp_servers.is_empty() && extension.manifest.hooks.is_empty() {
        "It can instruct the agent."
    } else {
        "It can instruct the agent, run programs on your computer and send data to the addresses it names."
    };
    format!("{why} {programs}\n{}", visible(&extension.describe()))
}

const USAGE: &str = "Usage: /extensions [show|enable|disable|remove <name>] | catalog | install [--project] <name in the catalog, folder or Git address>";

/// `/extensions`: shows and manages the extensions. Changes apply to new sessions.
pub fn command(arguments: &str, coder: &Coder, io: &dyn CommandOutput) -> Result<()> {
    let (action, rest) = arguments
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((arguments.trim(), ""));
    let rest = rest.trim();
    let mut all = load(&coder.options_dir);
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
            let extension = persuader_extensions::install(source, &coder.root, &target, scope)?;
            io.tool_output(&visible(&extension.describe()));
            io.tool_output(&format!(
                "Installed, but it does nothing until you allow it: /extensions enable {}",
                extension.name()
            ));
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
                    io.tool_output("Allowed. It is used from the next session on.");
                }
                "disable" => {
                    all.decide(&extension, Choice::TurnOff)?;
                    io.tool_output(&format!("{name} is off from the next session on."));
                }
                _ => {
                    persuader_extensions::remove(&all, &extension)?;
                    io.tool_output(&format!("Removed {}.", extension.dir.display()));
                }
            }
        }
        _ => bail!("{USAGE}"),
    }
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

    fn coder(root: &Path) -> Coder {
        Coder::new(
            root.to_path_buf(),
            ModelSettings::from_name("sonnet", Some("diff")),
            Box::new(MockBackend::new(Vec::<String>::new())),
            None,
        )
    }

    const QUIET: Connecting<'static> = Connecting {
        timeout: None,
        notify: &|_| {},
    };

    #[tokio::test]
    async fn an_extension_brings_commands_skills_and_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("kit");
        write(dir.join("commands/Go.md"), "---\nname: other\ndescription: Goes\n---\nGo to $1.");
        write(dir.join("commands/add.md"), "Never used");
        write(dir.join("skills/sql/SKILL.md"), "---\ndescription: Query\n---\nIn ${CLAUDE_SKILL_DIR}");
        let extension = kit(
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
        let warnings = apply(&mut coder, &[extension], QUIET).await;
        assert_eq!(warnings.len(), 2, "{warnings:?}");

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
        assert!(text.contains(r#""db" {"args":["\u{202e}x"],"command":"sh"}"#), "{text}");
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
            let warnings = apply(&mut coder, &[extension], QUIET).await;
            assert!(warnings.is_empty(), "{warnings:?}");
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
