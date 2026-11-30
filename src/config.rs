use anyhow::{Context, Result, anyhow};
use clap::{ArgAction, ArgMatches, CommandFactory, parser::ValueSource};
use serde_yaml::{Mapping, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const DEFAULT_CONFIG: &str = include_str!("../config/persuader.conf.yml");
const CONFIG_FILE: &str = "persuader.conf.yml";

pub fn default_config_path() -> Result<PathBuf> {
    if let Some(directory) = std::env::var_os("PERSUADER_RUST_CONFIG_DIR") {
        return Ok(PathBuf::from(directory).join(CONFIG_FILE));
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

    Ok(directory.join(CONFIG_FILE))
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
            paths.push((root.join(".persuader.conf.yml"), false));
        }
        let cwd_config = cwd.join(".persuader.conf.yml");
        if git_root != Some(cwd) {
            paths.push((cwd_config, false));
        }
    }

    merge_config_files(&paths)
}

fn merge_config_files(paths: &[(PathBuf, bool)]) -> Result<Value> {
    let mut result = Value::Mapping(Mapping::new());
    for (path, required) in paths {
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if !required && error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not read config {}", path.display()));
            }
        };
        let value: Value = serde_yaml::from_str(&contents)
            .with_context(|| format!("invalid YAML in config {}", path.display()))?;
        if !value.is_mapping() {
            return Err(anyhow!(
                "config {} must contain a YAML mapping",
                path.display()
            ));
        }
        merge_yaml(&mut result, value);
    }
    Ok(result)
}

fn merge_yaml(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Mapping(base), Value::Mapping(overlay)) => {
            for (key, value) in overlay {
                if let Some(existing) = base.get_mut(&key) {
                    merge_yaml(existing, value);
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
    let command = crate::args::Args::command();
    let model_choice_is_explicit = has_explicit_value(matches, "model")
        || [
            "opus", "sonnet", "haiku", "four_o", "mini", "deepseek", "o1_mini",
        ]
        .iter()
        .any(|id| has_explicit_value(matches, id));
    let Some(entries) = config.as_mapping() else {
        return (args, unknown);
    };

    for (key, value) in entries {
        let Some(key) = key.as_str() else {
            unknown.push(format!("{key:?}"));
            continue;
        };
        if key == "config" || key == "mcp_servers" {
            continue;
        }
        if (key == "model"
            || [
                "opus", "sonnet", "haiku", "four_o", "mini", "deepseek", "o1_mini",
            ]
            .contains(&key))
            && model_choice_is_explicit
        {
            continue;
        }

        if key == "file" {
            if has_explicit_value(matches, "files") {
                continue;
            }
            if !append_positional_values(value, &mut args) {
                unknown.push(key.to_string());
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
            unknown.push(key.to_string());
            continue;
        };
        let id = argument.get_id().as_str();
        if has_explicit_value(matches, id) {
            continue;
        }
        let Some(long) = argument.get_long() else {
            unknown.push(key.to_string());
            continue;
        };
        if !append_option_values(long, argument.get_action(), value, invert_bool, &mut args) {
            unknown.push(key.to_string());
        }
    }
    (args, unknown)
}

fn has_explicit_value(matches: &ArgMatches, id: &str) -> bool {
    matches
        .value_source(id)
        .is_some_and(|source| source != ValueSource::DefaultValue)
}

fn append_positional_values(value: &Value, args: &mut Vec<String>) -> bool {
    match value {
        Value::Sequence(values) => values
            .iter()
            .map(yaml_scalar)
            .collect::<Option<Vec<_>>>()
            .is_some_and(|values| {
                args.extend(values);
                true
            }),
        value => yaml_scalar(value).is_some_and(|value| {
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
        Value::Sequence(values) if matches!(action, ArgAction::Append) => {
            let Some(values) = values.iter().map(yaml_scalar).collect::<Option<Vec<_>>>() else {
                return false;
            };
            for value in values {
                args.push(option.clone());
                args.push(value);
            }
            true
        }
        Value::Sequence(_) => false,
        value => yaml_scalar(value).is_some_and(|value| {
            args.push(option);
            args.push(value);
            true
        }),
    }
}

fn yaml_scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::Args;
    use clap::{CommandFactory, Parser};
    use std::ffi::OsString;

    #[test]
    fn project_config_overrides_default_config() {
        let temp = tempfile::tempdir().unwrap();
        let default_path = temp.path().join("default.yml");
        let project_path = temp.path().join("project.yml");
        fs::write(&default_path, "model: sonnet\nmap-tokens: 100\n").unwrap();
        fs::write(&project_path, "model: opus\nmap-tokens: 200\n").unwrap();

        let config = merge_config_files(&[(default_path, true), (project_path, true)]).unwrap();

        assert_eq!(config["model"].as_str(), Some("opus"));
        assert_eq!(config["map-tokens"].as_u64(), Some(200));
    }

    #[test]
    fn converts_bool_list_git_and_file_configuration() {
        let config: Value = serde_yaml::from_str(
            "lazy: true\ngit: false\nread: [README.md, Cargo.toml]\nfile: [src/main.rs]\n",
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
        let config: Value = serde_yaml::from_str(
            "mcp_servers:\n  fs:\n    command: npx\nmax-tool-calls: 3\nmcp: false\n",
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
    fn project_mcp_servers_override_user_servers_by_name() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user.yml");
        let project = temp.path().join("project.yml");
        fs::write(
            &user,
            "mcp_servers:\n  fs:\n    command: a\n  docs:\n    url: http://x\n",
        )
        .unwrap();
        fs::write(&project, "mcp_servers:\n  fs:\n    command: b\n").unwrap();
        let config = merge_config_files(&[(user, true), (project, true)]).unwrap();
        assert_eq!(config["mcp_servers"]["fs"]["command"].as_str(), Some("b"));
        assert_eq!(
            config["mcp_servers"]["docs"]["url"].as_str(),
            Some("http://x")
        );
    }

    #[test]
    fn explicit_cli_values_override_config() {
        let config: Value = serde_yaml::from_str("model: opus\nmap-tokens: 200\n").unwrap();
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
    fn cli_model_and_shortcut_override_model_config() {
        let config: Value = serde_yaml::from_str("model: sonnet\nopus: true\n").unwrap();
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

        assert_eq!(args.selected_model(), "custom");

        let raw = [OsString::from("persuader"), OsString::from("--4o")];
        let matches = Args::command()
            .try_get_matches_from(raw.iter().cloned())
            .unwrap();
        let config: Value = serde_yaml::from_str("model: sonnet\n").unwrap();
        let (tokens, _) = config_to_args(&config, &matches);
        let mut argv = vec![raw[0].clone()];
        argv.extend(tokens.into_iter().map(OsString::from));
        argv.extend(raw[1..].iter().cloned());
        let args = Args::try_parse_from(argv).unwrap();

        assert_eq!(args.selected_model(), "4o");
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
        let config: Value = serde_yaml::from_str("map-tokens: 200\n").unwrap();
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
        assert!(default_contents.contains("model: sonnet"));

        fs::write(&path, "model: custom\n").unwrap();
        ensure_default_config_at(path.clone()).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "model: custom\n");
    }

    #[test]
    fn malformed_yaml_reports_the_config_path() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("broken.yml");
        fs::write(&path, "model: [broken\n").unwrap();
        let error = merge_config_files(&[(path.clone(), true)]).unwrap_err();
        assert!(format!("{error:#}").contains(&path.display().to_string()));
    }
}
