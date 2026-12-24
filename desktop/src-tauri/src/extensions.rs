//! Commands behind the page "Extensions": what is installed for the user and the
//! open project, the catalog, and changes. The packages and the user's choices
//! are in the crate `persuader-extensions`, because the agent reads them, too; a
//! running agent sees a change when it is started again.

use anyhow::{Context, Result};
use persuader_extensions::{Choice, Extension, Extensions, Manifest, Scope};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub struct Overview {
    installed: Vec<Extension>,
    /// Folders that cannot be used and why.
    problems: Vec<String>,
    catalog: Vec<Manifest>,
}

fn load(project: Option<&Path>) -> Extensions {
    let root = project.and_then(git_root);
    let folders: Vec<&Path> = [project, root].into_iter().flatten().collect();
    Extensions::load(&folders)
}

fn git_root(project: &Path) -> Option<&Path> {
    project.ancestors().find(|dir| dir.join(".git").exists())
}

fn overview(project: Option<&Path>) -> Overview {
    let all = load(project);
    Overview {
        installed: all.iter().cloned().collect(),
        problems: all.problems,
        catalog: persuader_extensions::catalog(),
    }
}

/// Runs `change` with the installed extensions and returns the new state.
async fn run(
    project: Option<PathBuf>,
    change: impl FnOnce(Extensions, Option<&Path>) -> Result<()> + Send + 'static,
) -> Result<Overview, String> {
    let work = move || {
        let project = project.as_deref();
        change(load(project), project)?;
        Ok(overview(project))
    };
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: anyhow::Error| format!("{error:#}"))
}

fn find(all: &Extensions, dir: &Path) -> Result<Extension> {
    let found = all.iter().find(|extension| extension.dir == dir);
    found.cloned().context("the extension is no longer installed")
}

#[tauri::command]
pub async fn list_extensions(project: Option<PathBuf>) -> Result<Overview, String> {
    run(project, |_, _| Ok(())).await
}

/// Copies the extension; it does nothing until the user allows it.
#[tauri::command]
pub async fn install_extension(
    project: Option<PathBuf>,
    source: String,
    scope: Scope,
) -> Result<Overview, String> {
    run(project, move |_, project| {
        let target = match scope {
            Scope::User => persuader_extensions::user_dir()?,
            Scope::Project => {
                let project = project.context("no project is open")?;
                persuader_extensions::project_dir(git_root(project).unwrap_or(project))
            }
        };
        let base = project.unwrap_or(Path::new("."));
        persuader_extensions::install(&source, base, &target, scope).map(|_| ())
    })
    .await
}

/// Allows the extension in `dir` as the user has seen it (`fingerprint`).
#[tauri::command]
pub async fn allow_extension(
    project: Option<PathBuf>,
    dir: PathBuf,
    fingerprint: String,
) -> Result<Overview, String> {
    run(project, move |mut all, _| {
        let seen = Extension {
            fingerprint,
            ..find(&all, &dir)?
        };
        all.decide(&seen, Choice::Allow)
    })
    .await
}

#[tauri::command]
pub async fn turn_off_extension(
    project: Option<PathBuf>,
    dir: PathBuf,
) -> Result<Overview, String> {
    run(project, move |mut all, _| {
        let extension = find(&all, &dir)?;
        all.decide(&extension, Choice::TurnOff)
    })
    .await
}

#[tauri::command]
pub async fn remove_extension(
    project: Option<PathBuf>,
    dir: PathBuf,
) -> Result<Overview, String> {
    run(project, move |all, _| {
        persuader_extensions::remove(&all, &find(&all, &dir)?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_project_extension_is_installed_with_the_git_root_and_found_from_below() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join(".git")).unwrap();
        let below = temp.path().join("app");
        std::fs::create_dir(&below).unwrap();
        let project = Some(below.clone());
        let source = "testing".to_string();
        let seen = install_extension(project.clone(), source, Scope::Project).await.unwrap();
        let ours = |view: &Overview| {
            let dir = temp.path().join(".persuader/extensions/testing");
            view.installed.iter().find(|it| it.dir == dir).cloned()
        };
        let extension = ours(&seen).unwrap();
        let value = serde_json::to_value(&extension).unwrap();
        assert_eq!((&value["scope"], &value["state"]), (&"project".into(), &"new".into()));
        assert_eq!(value["skills"][0], "test-design");
        assert!(seen.catalog.iter().any(|entry| entry.name == "testing"));

        // Only what the user has seen can be allowed.
        let stale = allow_extension(project.clone(), extension.dir.clone(), "x".into()).await;
        assert!(stale.unwrap_err().contains("have changed"));
        let other = remove_extension(project.clone(), below.clone()).await;
        assert!(other.is_err() && below.exists());
        assert!(install_extension(None, "testing".into(), Scope::Project).await.is_err());
    }
}
