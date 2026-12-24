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

/// The language of the app's texts; the frontend has them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    System,
    En,
    De,
}

/// The keys are the same in the file and in the frontend.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub theme: Theme,
    pub language: Language,
    /// The project in front when the app opens.
    pub project: Option<String>,
    /// All projects that open with the app; `project` is one of them.
    pub open_projects: Vec<String>,
    /// All known projects, the one opened last first.
    pub projects: Vec<String>,
    /// Folders the user does not want to set up.
    pub setup_skipped: Vec<String>,
    pub side_panel_collapsed: bool,
    pub task_list_collapsed: bool,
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
    Language {
        language: Language,
    },
    /// Opens a project or brings it to the front.
    OpenProject {
        path: String,
    },
    CloseProject {
        path: String,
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
    CollapseTaskList {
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
    let mut settings: Settings =
        serde_json::from_value(value).map_err(|error| format!("{}: {error}", path.display()))?;
    // Files from before several projects could be open name only one.
    if let Some(project) = &settings.project
        && !settings.open_projects.contains(project)
    {
        settings.open_projects.push(project.clone());
    }
    Ok(settings)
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
    fn close(&mut self, path: &str) {
        self.open_projects.retain(|open| open != path);
        if self.project.as_deref() == Some(path) {
            self.project = self.open_projects.last().cloned();
        }
    }

    fn apply(&mut self, change: Request) {
        match change {
            Request::Theme { theme } => self.theme = theme,
            Request::Language { language } => self.language = language,
            Request::OpenProject { path } => {
                self.projects.retain(|known| *known != path);
                self.projects.insert(0, path.clone());
                self.projects.truncate(MAX_PROJECTS);
                if !self.open_projects.contains(&path) {
                    self.open_projects.push(path.clone());
                }
                self.project = Some(path);
            }
            Request::CloseProject { path } => self.close(&path),
            Request::ForgetProject { path } => {
                self.projects.retain(|known| *known != path);
                self.setup_skipped.retain(|known| *known != path);
                self.close(&path);
            }
            Request::SkipSetup { path, on } => toggle(&mut self.setup_skipped, path, on),
            Request::CollapseSidePanel { on } => self.side_panel_collapsed = on,
            Request::CollapseTaskList { on } => self.task_list_collapsed = on,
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
        assert_eq!(settings.language, Language::System);
        let settings = change(&path, json!({"kind": "language", "language": "de"}));
        assert_eq!(settings.language, Language::De);
        assert_eq!(read(&path).unwrap(), settings);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("// at night") && text.contains("\"later\": 1"));
        assert!(
            text.contains("\"language\": \"de\"") && !text.contains("projects"),
            "{text}"
        );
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
        let closed = change(&path, json!({"kind": "closeProject", "path": "/a"}));
        assert_eq!(closed.open_projects, ["/b"]);
        assert_eq!(closed.project.as_deref(), Some("/b"));
        let closed = change(&path, json!({"kind": "closeProject", "path": "/b"}));
        assert_eq!((closed.project, closed.projects.len()), (None, 2));
        change(&path, json!({"kind": "openProject", "path": "/a"}));
        let settings = change(&path, json!({"kind": "forgetProject", "path": "/a"}));
        assert_eq!(settings.projects, ["/b"]);
        assert!(settings.project.is_none() && settings.setup_skipped.is_empty());
    }

    #[test]
    fn the_one_project_of_an_older_file_is_open() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(SETTINGS_FILE);
        fs::write(&path, r#"{"project": "/a"}"#).unwrap();
        assert_eq!(read(&path).unwrap().open_projects, ["/a"]);
        let both = change(&path, json!({"kind": "openProject", "path": "/b"}));
        assert_eq!(both.open_projects, ["/a", "/b"]);
        assert_eq!(read(&path).unwrap(), both);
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
