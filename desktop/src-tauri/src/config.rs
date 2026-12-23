//! Commands behind the settings view: read the config files one by one (the
//! frontend shows where a value comes from) and change single values.

use anyhow::{Context, Result, ensure};
use persuader_config::Change;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// Which config file a [`Layer`] is, from lowest to highest precedence.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerId {
    User,
    /// The Git root, when the project folder is below it.
    Repository,
    Project,
}

/// One config file with the values it sets itself.
#[derive(Debug, Serialize)]
pub struct Layer {
    id: LayerId,
    path: PathBuf,
    exists: bool,
    /// An old TOML config: persuader reads it, but it cannot be edited.
    legacy: bool,
    values: Value,
    /// Why the file could not be read.
    error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    layers: Vec<Layer>,
    /// The Git root the open project belongs to, if any.
    repository: Option<PathBuf>,
    /// Names (never values) of the `PERSUADER_*` variables that are set.
    environment: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ChangeRequest {
    Set { path: Vec<String>, value: Value },
    Remove { path: Vec<String> },
}

impl From<ChangeRequest> for Change {
    fn from(request: ChangeRequest) -> Self {
        match request {
            ChangeRequest::Set { path, value } => Change::Set { path, value },
            ChangeRequest::Remove { path } => Change::Remove { path },
        }
    }
}

#[tauri::command]
pub fn load_config(project: Option<PathBuf>) -> Result<Snapshot, String> {
    snapshot(project.as_deref()).map_err(message)
}

/// Writes `changes` to one config file and returns the new state.
#[tauri::command]
pub fn save_config(
    project: Option<PathBuf>,
    layer: LayerId,
    changes: Vec<ChangeRequest>,
) -> Result<Snapshot, String> {
    let save = || {
        let user = persuader_config::ensure_default_config()?;
        save(&user, project.as_deref(), layer, changes)?;
        snapshot(project.as_deref())
    };
    save().map_err(message)
}

fn message(error: anyhow::Error) -> String {
    format!("{error:#}")
}

fn snapshot(project: Option<&Path>) -> Result<Snapshot> {
    let user = persuader_config::ensure_default_config()?;
    let mut environment: Vec<String> = std::env::vars_os()
        .filter(|(_, value)| !value.is_empty())
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| name.starts_with("PERSUADER_"))
        .collect();
    environment.sort();
    Ok(Snapshot {
        layers: locations(&user, project)?
            .into_iter()
            .map(|(id, path)| read_layer(id, path))
            .collect(),
        repository: project.and_then(git_root).map(Path::to_path_buf),
        environment,
    })
}

pub fn ensure_project(project: &Path) -> Result<()> {
    ensure!(
        project.is_absolute() && project.is_dir(),
        "{} is not a folder",
        project.display()
    );
    Ok(())
}

fn git_root(project: &Path) -> Option<&Path> {
    // A file in worktrees and submodules, else a folder.
    project.ancestors().find(|path| path.join(".git").exists())
}

/// The config files persuader would read when started in `project`.
fn locations(user: &Path, project: Option<&Path>) -> Result<Vec<(LayerId, PathBuf)>> {
    let mut locations = vec![(LayerId::User, user.to_path_buf())];
    if let Some(project) = project {
        ensure_project(project)?;
        if let Some(root) = git_root(project).filter(|root| *root != project) {
            locations.push((LayerId::Repository, persuader_config::config_file_in(root)));
        }
        locations.push((LayerId::Project, persuader_config::config_file_in(project)));
    }
    Ok(locations)
}

fn read_layer(id: LayerId, path: PathBuf) -> Layer {
    let (values, error) = match persuader_config::merge_config_files(&[(path.clone(), false)]) {
        Ok(values) if values.is_object() => (values, None),
        Ok(_) => (
            Value::Object(Map::new()),
            Some("the config is not a JSON object".to_string()),
        ),
        Err(error) => (Value::Object(Map::new()), Some(message(error))),
    };
    Layer {
        id,
        exists: path.exists(),
        legacy: path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("toml")),
        path,
        values,
        error,
    }
}

fn save(
    user: &Path,
    project: Option<&Path>,
    layer: LayerId,
    changes: Vec<ChangeRequest>,
) -> Result<()> {
    // The file comes from the layer, never as a path from the frontend.
    let (_, path) = locations(user, project)?
        .into_iter()
        .find(|(id, _)| *id == layer)
        .context("this config file does not belong to the open project")?;
    let changes: Vec<Change> = changes.into_iter().map(Change::from).collect();
    persuader_config::update_file(&path, &changes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn layers_follow_the_precedence_of_the_cli() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user.json");
        let root = temp.path().join("repo");
        let nested = root.join("nested");
        fs::create_dir_all(&nested).unwrap();
        let ids = |project: Option<&Path>| -> Vec<LayerId> {
            let locations = locations(&user, project).unwrap();
            locations.into_iter().map(|(id, _)| id).collect()
        };
        assert_eq!(ids(None), [LayerId::User]);
        assert_eq!(git_root(&nested), None);
        fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(ids(Some(&root)), [LayerId::User, LayerId::Project]);
        assert_eq!(git_root(&root), Some(root.as_path()));
        assert_eq!(git_root(&nested), Some(root.as_path()));
        assert_eq!(
            ids(Some(&nested)),
            [LayerId::User, LayerId::Repository, LayerId::Project]
        );
        assert!(locations(&user, Some(&root.join("missing"))).is_err());
        assert!(locations(&user, Some(Path::new("relative"))).is_err());
    }

    #[test]
    fn changes_from_the_frontend_are_written_to_the_chosen_file_only() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user.json");
        fs::write(&user, "{ \"rag\": true }").unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let changes = || -> Vec<ChangeRequest> {
            serde_json::from_value(json!([
                { "kind": "set", "path": ["llm", "model"], "value": "openai/x" },
                { "kind": "remove", "path": ["rag"] },
            ]))
            .unwrap()
        };
        save(&user, Some(&project), LayerId::Project, changes()).unwrap();
        assert_eq!(fs::read_to_string(&user).unwrap(), "{ \"rag\": true }");
        let layer = read_layer(
            LayerId::Project,
            project.join(persuader_config::CONFIG_FILE),
        );
        assert!(layer.exists && !layer.legacy && layer.error.is_none());
        assert_eq!(layer.values, json!({ "llm": { "model": "openai/x" } }));
        // Without a project there is no project file to write to.
        assert!(save(&user, None, LayerId::Project, changes()).is_err());
    }

    #[test]
    fn unreadable_files_are_reported_instead_of_failing_the_whole_view() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("broken.json");
        fs::write(&path, "{ \"a\": }").unwrap();
        let layer = read_layer(LayerId::User, path);
        assert!(layer.exists && layer.error.is_some());
        let layer = read_layer(LayerId::Project, temp.path().join("missing.json"));
        assert!(!layer.exists && layer.error.is_none());
    }
}
