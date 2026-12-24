//! persuader's config files: where they are, how they are read and merged, and
//! how single values are changed without losing the user's comments.
//!
//! A separate crate so that other frontends (a desktop app) can manage the
//! config without starting the agent. It knows nothing about command line
//! options or the LLM client; the CLI maps the merged config to those itself.

mod edit;
pub mod jsonc;
mod worktree;

pub use edit::{Change, apply_changes, update_file};
pub use worktree::{main_checkout, project_config_file, project_path};

use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The default user config, written on first start.
pub const DEFAULT_CONFIG: &str = include_str!("../../../config/persuader.conf.json");
/// Name of the user config and of project configs (JSON with comments, see
/// [`jsonc`]).
pub const CONFIG_FILE: &str = ".persuader.conf.json";
/// Earlier TOML config names, newest first: `.persuader.conf.toml` (0.5.3) and
/// `.persuader.toml` (before 0.5.3). Still read when no file with the current
/// name exists, so existing user and project configs keep working.
const LEGACY_CONFIG_FILES: [&str; 2] = [".persuader.conf.toml", ".persuader.toml"];
/// JSON Schema 2020-12 of the config, with a description for every key.
pub const CONFIG_SCHEMA: &str = include_str!("../../../config/persuader.conf.schema.json");

/// Path of the user config (`PERSUADER_RUST_CONFIG_DIR` overrides its directory).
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

/// Directory for what persuader keeps between sessions: `PERSUADER_STATE_DIR`
/// or `~/.persuader`.
pub fn state_dir() -> Option<PathBuf> {
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    env("PERSUADER_STATE_DIR").map(PathBuf::from).or_else(|| {
        env("HOME")
            .or_else(|| env("USERPROFILE"))
            .map(|home| PathBuf::from(home).join(".persuader"))
    })
}

/// The config file in `directory`: [`CONFIG_FILE`], or the newest of
/// [`LEGACY_CONFIG_FILES`] when only an old name exists there.
pub fn config_file_in(directory: &Path) -> PathBuf {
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

/// Writes the default user config unless one exists, and returns its path.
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

/// A config file that was read.
#[derive(Debug, Clone)]
pub struct ConfigLayer {
    pub path: PathBuf,
    pub value: Value,
    /// The user's own file (the user config, or the one named with `--config`),
    /// unlike a file of the project, which may come from someone else.
    pub trusted: bool,
}

/// Reads the user config and the project configs (Git root, then `cwd`), or
/// `explicit_config` instead of them. Later files win.
pub fn load_layers(
    cwd: &Path,
    git_root: Option<&Path>,
    explicit_config: Option<&Path>,
) -> Result<Vec<ConfigLayer>> {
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
            paths.push((project_config_file(root), false));
        }
        let cwd_config = project_config_file(cwd);
        if git_root != Some(cwd) {
            paths.push((cwd_config, false));
        }
    }

    read_layers(&paths)
}

/// Reads `(path, own)` files. Those of the user are required, too.
fn read_layers(paths: &[(PathBuf, bool)]) -> Result<Vec<ConfigLayer>> {
    let mut layers = Vec::new();
    for (path, own) in paths {
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if !own && error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not read config {}", path.display()));
            }
        };
        layers.push(ConfigLayer {
            path: path.clone(),
            value: parse_config(path, &contents)?,
            trusted: *own,
        });
    }
    Ok(layers)
}

/// Merges the files; later ones win per key.
pub fn merge_layers(layers: &[ConfigLayer]) -> Value {
    let mut result = Value::Object(Map::new());
    for layer in layers {
        merge_tables(&mut result, layer.value.clone());
    }
    result
}

/// Reads `(path, required)` files and merges them; later files win per key.
pub fn merge_config_files(paths: &[(PathBuf, bool)]) -> Result<Value> {
    Ok(merge_layers(&read_layers(paths)?))
}

/// Parses a config file: TOML for `*.toml` files (the format up to 0.5.3,
/// still accepted), JSON with comments for everything else.
fn parse_config(path: &Path, contents: &str) -> Result<Value> {
    if is_toml(path) {
        toml::from_str(contents)
            .with_context(|| format!("invalid TOML in config {}", path.display()))
    } else {
        jsonc::parse(contents).with_context(|| format!("invalid JSON in config {}", path.display()))
    }
}

fn is_toml(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"))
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

/// The user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
