//! The app's own settings, `gui.json` next to the user config: how the app
//! looks, which projects it knows and which models the user prefers.
//!
//! Only what the agent does not need belongs here. What the agent does is
//! configured in persuader's config files, which the terminal uses, too.

use persuader_config::{Change, default_config_path, merge_config_files, update_file};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

const SETTINGS_FILE: &str = "gui.json";
/// The projects opened longest ago are forgotten beyond this number.
const MAX_PROJECTS: usize = 30;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// The keys are the same in the file and in the frontend.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub theme: Theme,
    /// The project that opens with the app.
    pub project: Option<String>,
    /// All known projects, the one opened last first.
    pub projects: Vec<String>,
    /// Folders the user does not want to set up.
    pub setup_skipped: Vec<String>,
    pub side_panel_collapsed: bool,
    pub favorite_models: Vec<String>,
    pub hidden_models: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Loaded {
    path: PathBuf,
    settings: Settings,
    /// Why the file could not be read; the settings are the defaults then.
    error: Option<String>,
}

/// One thing the user changed.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Request {
    Theme {
        theme: Theme,
    },
    /// Null closes the project.
    OpenProject {
        path: Option<String>,
    },
    ForgetProject {
        path: String,
    },
    SkipSetup {
        path: String,
        on: bool,
    },
    CollapseSidePanel {
        on: bool,
    },
    FavoriteModel {
        model: String,
        on: bool,
    },
    HideModel {
        model: String,
        on: bool,
    },
}

/// Held while the file is read, changed and written.
#[derive(Default)]
pub struct Writing(Mutex<()>);

fn settings_path() -> Result<PathBuf, String> {
    default_config_path()
        .map(|path| path.with_file_name(SETTINGS_FILE))
        .map_err(|error| format!("{error:#}"))
}

#[tauri::command]
pub fn load_settings() -> Result<Loaded, String> {
    let path = settings_path()?;
    let (settings, error) = match read(&path) {
        Ok(settings) => (settings, None),
        Err(error) => (Settings::default(), Some(error)),
    };
    Ok(Loaded {
        path,
        settings,
        error,
    })
}

/// Changes one setting and returns all of them.
#[tauri::command]
pub fn change_settings(
    writing: tauri::State<'_, Writing>,
    change: Request,
) -> Result<Settings, String> {
    let _lock = writing.0.lock().unwrap_or_else(PoisonError::into_inner);
    change_file(&settings_path()?, |settings| settings.apply(change))
}

/// Forgets the preferences about models that start with `prefix`.
pub fn forget_models(writing: &Writing, prefix: &str) -> Result<(), String> {
    let _lock = writing.0.lock().unwrap_or_else(PoisonError::into_inner);
    change_file(&settings_path()?, |settings| {
        settings
            .favorite_models
            .retain(|model| !model.starts_with(prefix));
        settings
            .hidden_models
            .retain(|model| !model.starts_with(prefix));
    })
    .map(|_| ())
}

fn read(path: &Path) -> Result<Settings, String> {
    let value =
        merge_config_files(&[(path.to_path_buf(), false)]).map_err(|error| format!("{error:#}"))?;
    serde_json::from_value(value).map_err(|error| format!("{}: {error}", path.display()))
}

/// Writes only the keys that differ, so comments and unknown keys stay.
fn change_file(path: &Path, change: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
    let old = read(path)?;
    let mut new = old.clone();
    change(&mut new);
    let (Value::Object(before), Value::Object(after)) = (json!(old), json!(new)) else {
        return Err("the settings are no object".to_string());
    };
    let changes: Vec<Change> = after
        .into_iter()
        .filter(|(key, value)| before.get(key) != Some(value))
        .map(|(key, value)| Change::Set {
            path: vec![key],
            value,
        })
        .collect();
    if !changes.is_empty() {
        update_file(path, &changes).map_err(|error| format!("{error:#}"))?;
    }
    Ok(new)
}

impl Settings {
    fn apply(&mut self, change: Request) {
        match change {
            Request::Theme { theme } => self.theme = theme,
            Request::OpenProject { path } => {
                if let Some(path) = &path {
                    self.projects.retain(|known| known != path);
                    self.projects.insert(0, path.clone());
                    self.projects.truncate(MAX_PROJECTS);
                }
                self.project = path;
            }
            Request::ForgetProject { path } => {
                self.projects.retain(|known| *known != path);
                self.setup_skipped.retain(|known| *known != path);
                if self.project.as_ref() == Some(&path) {
                    self.project = None;
                }
            }
            Request::SkipSetup { path, on } => toggle(&mut self.setup_skipped, path, on),
            Request::CollapseSidePanel { on } => self.side_panel_collapsed = on,
            // A favorite is always shown.
            Request::FavoriteModel { model, on } => {
                if on {
                    toggle(&mut self.hidden_models, model.clone(), false);
                }
                toggle(&mut self.favorite_models, model, on);
            }
            Request::HideModel { model, on } => {
                if on {
                    toggle(&mut self.favorite_models, model.clone(), false);
                }
                toggle(&mut self.hidden_models, model, on);
            }
        }
    }
}

/// Puts `entry` in the list or takes it out.
fn toggle(list: &mut Vec<String>, entry: String, on: bool) {
    list.retain(|other| *other != entry);
    if on {
        list.push(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn change(path: &Path, request: Value) -> Settings {
        let request: Request = serde_json::from_value(request).unwrap();
        change_file(path, |settings| settings.apply(request)).unwrap()
    }

    #[test]
    fn changes_keep_comments_and_unknown_keys() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(SETTINGS_FILE);
        assert_eq!(read(&path).unwrap(), Settings::default());
        fs::write(
            &path,
            "{\n  // at night\n  \"theme\": \"dark\",\n  \"later\": 1\n}\n",
        )
        .unwrap();
        let settings = change(&path, json!({"kind": "collapseSidePanel", "on": true}));
        assert_eq!(settings.theme, Theme::Dark);
        assert_eq!(read(&path).unwrap(), settings);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("// at night") && text.contains("\"later\": 1"));
        assert!(!text.contains("projects"), "{text}");
    }

    #[test]
    fn a_broken_file_is_reported_and_not_written_over() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(SETTINGS_FILE);
        fs::write(&path, "{ \"theme\": \"pink\" }").unwrap();
        assert!(read(&path).unwrap_err().contains(SETTINGS_FILE));
        assert!(change_file(&path, |settings| settings.theme = Theme::Dark).is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{ \"theme\": \"pink\" }"
        );
    }

    #[test]
    fn projects_are_remembered_in_the_order_of_use() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(SETTINGS_FILE);
        for project in ["/a", "/b", "/a"] {
            change(&path, json!({"kind": "openProject", "path": project}));
        }
        change(
            &path,
            json!({"kind": "skipSetup", "path": "/a", "on": true}),
        );
        let closed = change(&path, json!({"kind": "openProject", "path": null}));
        assert_eq!((closed.project, closed.projects.len()), (None, 2));
        change(&path, json!({"kind": "openProject", "path": "/a"}));
        let settings = change(&path, json!({"kind": "forgetProject", "path": "/a"}));
        assert_eq!(settings.projects, ["/b"]);
        assert!(settings.project.is_none() && settings.setup_skipped.is_empty());
    }

    #[test]
    fn a_model_is_either_a_favorite_or_hidden() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(SETTINGS_FILE);
        change(
            &path,
            json!({"kind": "favoriteModel", "model": "a/b", "on": true}),
        );
        let settings = change(
            &path,
            json!({"kind": "hideModel", "model": "a/b", "on": true}),
        );
        assert_eq!(settings.hidden_models, ["a/b"]);
        assert!(settings.favorite_models.is_empty());
        let settings = change(
            &path,
            json!({"kind": "favoriteModel", "model": "a/b", "on": true}),
        );
        assert!(settings.hidden_models.is_empty());
    }
}
