use super::jsonc;
use anyhow::{Context, Result, anyhow};
use clap::{ArgAction, ArgMatches, CommandFactory, parser::ValueSource};
use liter_llm::LlmConfig;
use serde_json::{Map, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const DEFAULT_CONFIG: &str = include_str!("../../config/persuader.conf.json");
/// Name of the user config and of project configs (JSON with comments, see
/// [`jsonc`]).
const CONFIG_FILE: &str = ".persuader.conf.json";
/// Earlier TOML config names, newest first: `.persuader.conf.toml` (0.5.3) and
/// `.persuader.toml` (before 0.5.3). Still read when no file with the current
/// name exists, so existing user and project configs keep working.
const LEGACY_CONFIG_FILES: [&str; 2] = [".persuader.conf.toml", ".persuader.toml"];
/// Points editors to `config/persuader.conf.schema.json` (JSON Schema 2020-12,
/// a description for every key); persuader itself ignores it. The schema is
/// kept in sync with the options by the tests in `config_schema_tests.rs`.
const SCHEMA_KEY: &str = "$schema";
/// Table holding the liter-llm client configuration ([`LlmConfig`]).
const LLM_TABLE: &str = "llm";

pub fn default_config_path() -> Result<PathBuf> {
    if let Some(directory) = std::env::var_os("PERSUADER_RUST_CONFIG_DIR") {
        return Ok(config_file_in(&PathBuf::from(directory)));
    }

    #[cfg(windows)]
    let directory = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join("AppData").join("Roaming")))
        .ok_or_else(|| anyhow!("could not determine the user config directory"))?
        .join("persuader");

    #[cfg(target_os = "macos")]
    let directory = home_dir()
        .ok_or_else(|| anyhow!("could not determine the user config directory"))?
        .join("Library")
        .join("Application Support")
        .join("persuader");

    #[cfg(not(any(windows, target_os = "macos")))]
    let directory = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".config")))
        .ok_or_else(|| anyhow!("could not determine the user config directory"))?
        .join("persuader");

    Ok(config_file_in(&directory))
}

/// The config file in `directory`: [`CONFIG_FILE`], or the newest of
/// [`LEGACY_CONFIG_FILES`] when only an old name exists there.
fn config_file_in(directory: &Path) -> PathBuf {
    let path = directory.join(CONFIG_FILE);
    if path.exists() {
        return path;
    }
    LEGACY_CONFIG_FILES
        .iter()
        .map(|name| directory.join(name))
        .find(|legacy| legacy.exists())
        .unwrap_or(path)
}

pub fn ensure_default_config() -> Result<PathBuf> {
    ensure_default_config_at(default_config_path()?)
}

fn ensure_default_config_at(path: PathBuf) -> Result<PathBuf> {
    if path.exists() {
        return Ok(path);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create config directory {}", parent.display()))?;
    }
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => file
            .write_all(DEFAULT_CONFIG.as_bytes())
            .with_context(|| format!("could not write default config {}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("could not create config {}", path.display()));
        }
    }
    Ok(path)
}

pub fn load_config(
    cwd: &Path,
    git_root: Option<&Path>,
    explicit_config: Option<&Path>,
) -> Result<Value> {
    let default_path = ensure_default_config()?;
    let mut paths = vec![(default_path, true)];

    if let Some(explicit) = explicit_config {
        let explicit = if explicit.is_absolute() {
            explicit.to_path_buf()
        } else {
            cwd.join(explicit)
        };
        paths.push((explicit, true));
    } else {
        if let Some(root) = git_root {
            paths.push((config_file_in(root), false));
        }
        let cwd_config = config_file_in(cwd);
        if git_root != Some(cwd) {
            paths.push((cwd_config, false));
        }
    }

    merge_config_files(&paths)
}

fn merge_config_files(paths: &[(PathBuf, bool)]) -> Result<Value> {
    let mut result = Value::Object(Map::new());
    for (path, required) in paths {
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if !required && error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not read config {}", path.display()));
            }
        };
        let value = parse_config(path, &contents)?;
        merge_tables(&mut result, value);
    }
    Ok(result)
}

/// Parses a config file: TOML for `*.toml` files (the format up to 0.5.3,
/// still accepted), JSON with comments for everything else.
fn parse_config(path: &Path, contents: &str) -> Result<Value> {
    let is_toml = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"));
    if is_toml {
        toml::from_str(contents)
            .with_context(|| format!("invalid TOML in config {}", path.display()))
    } else {
        jsonc::parse(contents).with_context(|| format!("invalid JSON in config {}", path.display()))
    }
}

/// Reads the `[llm]` table as liter-llm's own [`LlmConfig`]; a missing table
/// yields the library defaults.
pub fn llm_config(config: &Value) -> Result<LlmConfig> {
    match config.get(LLM_TABLE) {
        None | Some(Value::Null) => Ok(LlmConfig::default()),
        Some(table) => serde_json::from_value(table.clone())
            .with_context(|| format!("invalid [{LLM_TABLE}] configuration")),
    }
}

fn merge_tables(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (key, value) in overlay {
                if let Some(existing) = base.get_mut(&key) {
                    merge_tables(existing, value);
                } else {
                    base.insert(key, value);
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

pub fn config_to_args(config: &Value, matches: &ArgMatches) -> (Vec<String>, Vec<String>) {
    let mut args = Vec::new();
    let mut unknown = Vec::new();
    let command = crate::cli::args::Args::command();
    let model_choice_is_explicit = has_explicit_value(matches, "model");
    let Some(entries) = config.as_object() else {
        return (args, unknown);
    };

    // `[llm] model` names the model unless a top-level `model` key does.
    let llm_model = config
        .get(LLM_TABLE)
        .and_then(|table| table.get("model"))
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty());
    if let Some(model) = llm_model
        && !entries.contains_key("model")
        && !model_choice_is_explicit
    {
        args.push("--model".to_string());
        args.push(model.to_string());
    }

    for (display, lookup, value) in flatten_integrated_tools(entries, &mut unknown) {
        let key = lookup.as_str();
        if key == SCHEMA_KEY
            || key == "config"
            || key == "mcp_servers"
            || key == "lsp_servers"
            || key == LLM_TABLE
        {
            continue;
        }
        if key == "model" && model_choice_is_explicit {
            continue;
        }

        if key == "file" {
            if has_explicit_value(matches, "files") {
                continue;
            }
            if !append_positional_values(value, &mut args) {
                unknown.push(display.clone());
            }
            continue;
        }

        let (lookup_key, invert_bool) = if key == "git" {
            ("no-git", true)
        } else {
            (key, false)
        };
        let Some(argument) = command
            .get_arguments()
            .find(|argument| argument.get_long() == Some(lookup_key))
        else {
            unknown.push(display.clone());
            continue;
        };
        let id = argument.get_id().as_str();
        if has_explicit_value(matches, id) {
            continue;
        }
        let Some(long) = argument.get_long() else {
            unknown.push(display.clone());
            continue;
        };
        if !append_option_values(long, argument.get_action(), value, invert_bool, &mut args) {
            unknown.push(display.clone());
        }
    }
    (args, unknown)
}

/// Config sections of the integrated MCP servers. Their keys map to the
/// options `--<section>` (`enabled`) and `--<section>-<key>`, so
/// `"sap_adt": { "url": "..." }` is `--sap-adt-url ...`. A plain boolean
/// (`"sap_adt": true`) maps to `--<section>`.
const INTEGRATED_TOOL_SECTIONS: [&str; 1] = ["sap_adt"];

/// Keys that must not come from a config file (a project config could be
/// committed); they are only read from the environment.
const ENV_ONLY_KEYS: [&str; 1] = ["sap_adt.password"];

/// The team section: `enabled` maps to `--team`, the agents are read as a
/// whole into `Args::team_config`.
const TEAM_SECTION: &str = "team";
/// Keys of the team section that are not options.
const TEAM_TABLES: [&str; 2] = ["lead", "agents"];

/// The top-level entries as `(name for messages, option name, value)`, with
/// the integrated tool sections expanded to their options.
fn flatten_integrated_tools<'a>(
    entries: &'a Map<String, Value>,
    unknown: &mut Vec<String>,
) -> Vec<(String, String, &'a Value)> {
    let mut items = Vec::new();
    for (key, value) in entries {
        let section = INTEGRATED_TOOL_SECTIONS.contains(&key.as_str());
        match value {
            Value::Object(table) if key == TEAM_SECTION => {
                for (name, value) in table {
                    let display = format!("{key}.{name}");
                    if name == "enabled" {
                        items.push((display, TEAM_SECTION.to_string(), value));
                    } else if !TEAM_TABLES.contains(&name.as_str()) {
                        unknown.push(display);
                    }
                }
            }
            Value::Object(table) if section => {
                let option = key.replace('_', "-");
                for (name, value) in table {
                    let display = format!("{key}.{name}");
                    if ENV_ONLY_KEYS.contains(&display.as_str()) {
                        unknown.push(format!("{display} (use the environment variable)"));
                        continue;
                    }
                    let lookup = if name == "enabled" {
                        option.clone()
                    } else {
                        format!("{option}-{}", name.replace('_', "-"))
                    };
                    items.push((display, lookup, value));
                }
            }
            _ if section => items.push((key.clone(), key.replace('_', "-"), value)),
            _ => items.push((key.clone(), key.clone(), value)),
        }
    }
    items
}

fn has_explicit_value(matches: &ArgMatches, id: &str) -> bool {
    matches
        .value_source(id)
        .is_some_and(|source| source != ValueSource::DefaultValue)
}

fn append_positional_values(value: &Value, args: &mut Vec<String>) -> bool {
    match value {
        Value::Array(values) => values
            .iter()
            .map(config_scalar)
            .collect::<Option<Vec<_>>>()
            .is_some_and(|values| {
                args.extend(values);
                true
            }),
        value => config_scalar(value).is_some_and(|value| {
            args.push(value);
            true
        }),
    }
}

fn append_option_values(
    long: &str,
    action: &ArgAction,
    value: &Value,
    invert_bool: bool,
    args: &mut Vec<String>,
) -> bool {
    let option = format!("--{long}");
    if let Some(value) = value.as_bool() {
        let value = if invert_bool { !value } else { value };
        match action {
            ArgAction::SetTrue => {
                if value {
                    args.push(option);
                }
            }
            ArgAction::SetFalse => {
                if !value {
                    args.push(option);
                }
            }
            ArgAction::Set | ArgAction::Append => {
                args.push(option);
                args.push(value.to_string());
            }
            _ => return false,
        }
        return true;
    }

    if invert_bool {
        return false;
    }
    match value {
        Value::Array(values) if matches!(action, ArgAction::Append) => {
            let Some(values) = values.iter().map(config_scalar).collect::<Option<Vec<_>>>() else {
                return false;
            };
            for value in values {
                args.push(option.clone());
                args.push(value);
            }
            true
        }
        Value::Array(_) => false,
        value => config_scalar(value).is_some_and(|value| {
            args.push(option);
            args.push(value);
            true
        }),
    }
}

fn config_scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

#[cfg(test)]
#[path = "config_schema_tests.rs"]
mod schema_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::Args;
    use clap::{CommandFactory, Parser};
    use std::ffi::OsString;

    #[test]
    fn project_config_overrides_default_config() {
        let temp = tempfile::tempdir().unwrap();
        let default_path = temp.path().join("default.toml");
        let project_path = temp.path().join("project.toml");
        fs::write(&default_path, "model = \"sonnet\"\nmap-tokens = 100\n").unwrap();
        fs::write(&project_path, "model = \"opus\"\nmap-tokens = 200\n").unwrap();

        let config = merge_config_files(&[(default_path, true), (project_path, true)]).unwrap();

        assert_eq!(config["model"].as_str(), Some("opus"));
        assert_eq!(config["map-tokens"].as_u64(), Some(200));
    }

    #[test]
    fn converts_bool_list_git_and_file_configuration() {
        let config: Value = toml::from_str(
            "lazy = true\ngit = false\nread = [\"README.md\", \"Cargo.toml\"]\nfile = [\"src/main.rs\"]\n",
        )
        .unwrap();
        let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        let mut argv = vec![OsString::from("persuader")];
        argv.extend(tokens.into_iter().map(OsString::from));
        let args = Args::try_parse_from(argv).unwrap();

        assert!(args.lazy.unwrap());
        assert!(args.no_git);
        assert_eq!(args.read, ["README.md", "Cargo.toml"]);
        assert_eq!(args.files, ["src/main.rs"]);
        assert!(unknown.is_empty());
    }

    #[test]
    fn mcp_servers_are_not_reported_as_unsupported() {
        let config: Value = toml::from_str(
            "max-tool-calls = 3\nmcp = false\n[mcp_servers.fs]\ncommand = \"npx\"\n[llm]\nmax_retries = 1\n",
        )
        .unwrap();
        let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        assert!(unknown.is_empty(), "unexpected unknown keys: {unknown:?}");
        let mut argv = vec![OsString::from("persuader")];
        argv.extend(tokens.into_iter().map(OsString::from));
        let args = Args::try_parse_from(argv).unwrap();
        assert_eq!(args.max_tool_calls, 3);
        assert!(!args.mcp);
    }

    #[test]
    fn integrated_tool_sections_map_to_their_options() {
        let config: Value = toml::from_str(
            r#"
[sap_adt]
enabled = true
url = "https://sap.example.com:44300"
user = "DEVELOPER"
client = "100"
insecure_tls = true
edit = false
password = "do-not-store"
unknown_key = 1
"#,
        )
        .unwrap();
        let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        assert_eq!(
            unknown,
            vec![
                "sap_adt.password (use the environment variable)".to_string(),
                "sap_adt.unknown_key".to_string()
            ]
        );
        let mut argv = vec![OsString::from("persuader")];
        argv.extend(tokens.into_iter().map(OsString::from));
        let args = Args::try_parse_from(argv).unwrap();
        assert!(args.sap_adt);
        assert_eq!(
            args.sap_adt_url.as_deref(),
            Some("https://sap.example.com:44300")
        );
        assert_eq!(args.sap_adt_user.as_deref(), Some("DEVELOPER"));
        assert_eq!(args.sap_adt_client.as_deref(), Some("100"));
        assert!(args.sap_adt_insecure_tls);
        assert!(!args.sap_adt_edit);

        // A plain boolean enables the section.
        let config: Value = toml::from_str("sap_adt = true\n").unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        assert!(unknown.is_empty());
        assert_eq!(tokens, vec!["--sap-adt", "true"]);
    }

    #[test]
    fn team_section_maps_enabled_and_keeps_the_agents_out_of_the_options() {
        let config = serde_json::json!({
            "team": {
                "enabled": true,
                "lead": { "prompt": "Coordinate." },
                "agents": { "coder": { "prompt": "Write code." } },
                "typo": 1,
            }
        });
        let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        assert_eq!(tokens, vec!["--team", "true"]);
        assert_eq!(unknown, vec!["team.typo".to_string()]);
    }

    #[test]
    fn project_mcp_servers_override_user_servers_by_name() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user.toml");
        let project = temp.path().join("project.toml");
        fs::write(
            &user,
            "[mcp_servers.fs]\ncommand = \"a\"\n[mcp_servers.docs]\nurl = \"http://x\"\n",
        )
        .unwrap();
        fs::write(&project, "[mcp_servers.fs]\ncommand = \"b\"\n").unwrap();
        let config = merge_config_files(&[(user, true), (project, true)]).unwrap();
        assert_eq!(config["mcp_servers"]["fs"]["command"].as_str(), Some("b"));
        assert_eq!(
            config["mcp_servers"]["docs"]["url"].as_str(),
            Some("http://x")
        );
    }

    #[test]
    fn explicit_cli_values_override_config() {
        let config: Value = toml::from_str("model = \"opus\"\nmap-tokens = 200\n").unwrap();
        let raw = [
            OsString::from("persuader"),
            OsString::from("--model"),
            OsString::from("custom"),
        ];
        let matches = Args::command()
            .try_get_matches_from(raw.iter().cloned())
            .unwrap();
        let (tokens, _) = config_to_args(&config, &matches);
        let mut argv = vec![raw[0].clone()];
        argv.extend(tokens.into_iter().map(OsString::from));
        argv.extend(raw[1..].iter().cloned());
        let args = Args::try_parse_from(argv).unwrap();

        assert_eq!(args.model, "custom");
        assert_eq!(args.map_tokens, 200);
    }

    #[test]
    fn gui_boolean_maps_to_the_flag_and_an_explicit_cli_value_wins() {
        let config: Value = toml::from_str("gui = true\n").unwrap();
        let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        assert!(unknown.is_empty(), "unexpected unknown keys: {unknown:?}");
        assert!(tokens.contains(&"--gui".to_string()));

        // An explicit --gui on the command line wins: config_to_args skips
        // the key entirely (the CLI flag stays in argv instead).
        let raw = [
            OsString::from("persuader"),
            OsString::from("--gui"),
        ];
        let matches = Args::command()
            .try_get_matches_from(raw.iter().cloned())
            .unwrap();
        let (tokens, _) = config_to_args(&config, &matches);
        assert!(!tokens.contains(&"--gui".to_string()), "the CLI value wins");
    }

    #[test]
    fn cli_model_overrides_model_config() {
        let config: Value = toml::from_str("model = \"sonnet\"\n").unwrap();
        let raw = [
            OsString::from("persuader"),
            OsString::from("--model"),
            OsString::from("custom"),
        ];
        let matches = Args::command()
            .try_get_matches_from(raw.iter().cloned())
            .unwrap();
        let (tokens, _) = config_to_args(&config, &matches);
        let mut argv = vec![raw[0].clone()];
        argv.extend(tokens.into_iter().map(OsString::from));
        argv.extend(raw[1..].iter().cloned());
        let args = Args::try_parse_from(argv).unwrap();

        assert_eq!(args.model, "custom");
    }

    #[test]
    fn removed_model_shortcuts_are_unknown() {
        assert!(Args::try_parse_from(["persuader", "--opus"]).is_err());
        let config: Value = toml::from_str("opus = true\n").unwrap();
        let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        assert!(tokens.is_empty());
        assert_eq!(unknown, ["opus"]);
    }

    #[test]
    fn removed_options_are_unknown() {
        for flag in [
            "--openai-api-key",
            "--openai-api-base",
            "--anthropic-api-key",
            "--weak-model",
        ] {
            assert!(
                Args::try_parse_from(["persuader", flag, "x"]).is_err(),
                "{flag}"
            );
        }
        let config: Value =
            toml::from_str("openai-api-base = \"http://localhost:1234/v1\"\n").unwrap();
        let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        assert!(tokens.is_empty());
        assert_eq!(unknown, ["openai-api-base"]);
    }

    #[test]
    fn environment_values_override_config() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "config::tests::environment_override_probe",
                "--nocapture",
            ])
            .env("PERSUADER_MAP_TOKENS", "321")
            .env("PERSUADER_CONFIG_ENV_PROBE", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "environment precedence probe failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn environment_override_probe() {
        if std::env::var_os("PERSUADER_CONFIG_ENV_PROBE").is_none() {
            return;
        }
        let config: Value = toml::from_str("map-tokens = 200\n").unwrap();
        let raw = [OsString::from("persuader")];
        let matches = Args::command()
            .try_get_matches_from(raw.iter().cloned())
            .unwrap();
        let (tokens, _) = config_to_args(&config, &matches);
        let mut argv = vec![raw[0].clone()];
        argv.extend(tokens.into_iter().map(OsString::from));
        let args = Args::try_parse_from(argv).unwrap();

        assert_eq!(args.map_tokens, 321);
    }

    #[test]
    fn default_config_is_created_once_without_overwriting_user_edits() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("persuader").join(CONFIG_FILE);
        ensure_default_config_at(path.clone()).unwrap();
        let default_contents = fs::read_to_string(&path).unwrap();
        assert!(default_contents.contains("\"model\": \"ollama/qwen2.5-coder:7b\""));

        fs::write(&path, "model = \"custom\"\n").unwrap();
        ensure_default_config_at(path.clone()).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "model = \"custom\"\n");
    }

    #[test]
    fn config_files_with_the_old_name_are_still_found() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(config_file_in(temp.path()), temp.path().join(CONFIG_FILE));

        let oldest = temp.path().join(LEGACY_CONFIG_FILES[1]);
        fs::write(&oldest, "model = \"opus\"\n[llm]\ntimeout_secs = 5\n").unwrap();
        assert_eq!(config_file_in(temp.path()), oldest);
        let config = merge_config_files(&[(oldest, true)]).unwrap();
        assert_eq!(config["model"].as_str(), Some("opus"));
        assert_eq!(config["llm"]["timeout_secs"].as_u64(), Some(5));

        let newer = temp.path().join(LEGACY_CONFIG_FILES[0]);
        fs::write(&newer, "model = \"haiku\"\n").unwrap();
        assert_eq!(config_file_in(temp.path()), newer);

        let current = temp.path().join(CONFIG_FILE);
        fs::write(&current, "{ \"model\": \"sonnet\" }\n").unwrap();
        assert_eq!(config_file_in(temp.path()), current);
    }

    #[test]
    fn json_configs_with_comments_are_merged_with_toml_configs() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user.toml");
        let project = temp.path().join(CONFIG_FILE);
        fs::write(&user, "model = \"sonnet\"\nmap-tokens = 100\n").unwrap();
        fs::write(
            &project,
            "{\n  // a local model\n  \"map-tokens\": 200,\n  \"llm\": { \"timeout_secs\": 600, },\n}\n",
        )
        .unwrap();
        let config = merge_config_files(&[(user, true), (project, true)]).unwrap();
        assert_eq!(config["model"].as_str(), Some("sonnet"));
        assert_eq!(config["map-tokens"].as_u64(), Some(200));
        assert_eq!(config["llm"]["timeout_secs"].as_u64(), Some(600));
    }

    #[test]
    fn malformed_configs_report_the_config_path() {
        let temp = tempfile::tempdir().unwrap();
        for (name, contents) in [
            ("broken.toml", "model = [broken\n"),
            ("broken.json", "{ \"model\": }"),
        ] {
            let path = temp.path().join(name);
            fs::write(&path, contents).unwrap();
            let error = merge_config_files(&[(path.clone(), true)]).unwrap_err();
            assert!(format!("{error:#}").contains(&path.display().to_string()));
        }
    }

    #[test]
    fn default_config_is_valid_and_uses_liter_llm_defaults() {
        let config = jsonc::parse(DEFAULT_CONFIG).unwrap();
        let llm = llm_config(&config).unwrap();
        let defaults = liter_llm::ClientConfigBuilder::new("").build();
        assert_eq!(llm.model, "ollama/qwen2.5-coder:7b");
        assert_eq!(llm.timeout_secs, Some(defaults.timeout.as_secs()));
        assert_eq!(
            llm.connect_timeout_secs,
            Some(defaults.connect_timeout.as_secs())
        );
        assert_eq!(llm.max_retries, Some(defaults.max_retries));
        assert_eq!(llm.load_env, Some(defaults.load_env));
        assert!(llm.api_key.is_none() && llm.base_url.is_none());
        // Commented-out examples for another local server.
        assert!(
            DEFAULT_CONFIG.contains("\n        // \"base_url\": \"http://localhost:1234/v1\",\n")
        );
        assert!(DEFAULT_CONFIG.contains("\n        // \"api_key\": \"secret-api-key\",\n"));

        let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
        let (tokens, unknown) = config_to_args(&config, &matches);
        assert!(unknown.is_empty(), "unexpected unknown keys: {unknown:?}");
        let mut argv = vec![OsString::from("persuader")];
        argv.extend(tokens.into_iter().map(OsString::from));
        let args = Args::try_parse_from(argv).unwrap();
        assert_eq!(args.model, "ollama/qwen2.5-coder:7b");
        assert_eq!(args.map_tokens, 1024);
    }

    #[test]
    fn llm_table_is_read_as_liter_llm_config_and_merged_per_key() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user.toml");
        let project = temp.path().join("project.toml");
        fs::write(
            &user,
            "[llm]\nmodel = \"openai/gpt-4o\"\ntimeout_secs = 60\nmax_retries = 3\n",
        )
        .unwrap();
        fs::write(
            &project,
            "[llm]\nbase_url = \"http://localhost:1234/v1\"\ntimeout_secs = 600\n\n[[llm.providers]]\nname = \"local\"\nbase_url = \"http://localhost:8080/v1\"\nmodel_prefixes = [\"local/\"]\n",
        )
        .unwrap();
        let config = merge_config_files(&[(user, true), (project, true)]).unwrap();
        let llm = llm_config(&config).unwrap();
        assert_eq!(llm.model, "openai/gpt-4o");
        assert_eq!(llm.base_url.as_deref(), Some("http://localhost:1234/v1"));
        assert_eq!(llm.timeout_secs, Some(600));
        assert_eq!(llm.max_retries, Some(3));
        assert_eq!(llm.providers()[0].model_prefixes, ["local/"]);

        assert_eq!(llm_config(&Value::Null).unwrap(), LlmConfig::default());
        let invalid: Value = toml::from_str("[llm]\ntimeout_secs = \"soon\"\n").unwrap();
        assert!(llm_config(&invalid).is_err());
    }

    #[test]
    fn top_level_and_cli_models_override_the_llm_model() {
        let parse = |config: &str, cli: &[&str]| {
            let config: Value = toml::from_str(config).unwrap();
            let mut raw = vec![OsString::from("persuader")];
            raw.extend(cli.iter().map(OsString::from));
            let matches = Args::command()
                .try_get_matches_from(raw.iter().cloned())
                .unwrap();
            let (tokens, _) = config_to_args(&config, &matches);
            let mut argv = vec![raw[0].clone()];
            argv.extend(tokens.into_iter().map(OsString::from));
            argv.extend(raw[1..].iter().cloned());
            Args::try_parse_from(argv).unwrap().model
        };
        let llm = "[llm]\nmodel = \"openai/qwen3\"\n";
        assert_eq!(parse(llm, &[]), "openai/qwen3");
        assert_eq!(parse(&format!("model = \"opus\"\n{llm}"), &[]), "opus");
        assert_eq!(parse(llm, &["--model", "custom"]), "custom");
    }
}
