//! The command behind the page "Usage"; the log is read in `persuader-models`.

use anyhow::Context;
use persuader_models::usage::{self, Overview, Period};

/// The usage of the terminal and the app. `project` leaves out the others.
#[tauri::command]
pub async fn usage_overview(period: Period, project: Option<String>) -> Result<Overview, String> {
    tokio::task::spawn_blocking(move || {
        let state = persuader_config::state_dir().context("could not find the home directory")?;
        let now = chrono::Local::now();
        usage::overview(&state.join("usage"), period, project.as_deref(), &now)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error: anyhow::Error| format!("{error:#}"))
}
