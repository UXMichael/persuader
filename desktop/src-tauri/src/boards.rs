//! Commands behind the page "Boards". The boards and their rules are in the crate
//! `persuader-boards`, because the agents change them, too. The page starts a
//! `persuader --acp --board <board>` for a board with work.

use crate::worktrees::{self, Worktree};
use anyhow::Result;
use persuader_boards::{Board, Boards, Change};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    #[serde(flatten)]
    board: Board,
    /// Whether the team has something to do and may do it.
    has_work: bool,
    /// Items in progress that wait for their parts.
    waiting: Vec<u64>,
}

impl From<Board> for Shown {
    fn from(board: Board) -> Self {
        let ids = board.items.iter().map(|item| item.id);
        Self {
            has_work: board.has_work(),
            waiting: ids.filter(|id| board.is_waiting(*id)).collect(),
            board,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Overview {
    boards: Vec<Shown>,
    /// Files that cannot be read and why.
    problems: Vec<String>,
}

/// Runs `work` off the threads that serve the window: another process may hold a lock.
async fn run<T: Send + 'static>(
    project: PathBuf,
    work: impl FnOnce(&Boards, &Path) -> Result<T> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || {
        crate::config::ensure_project(&project)?;
        work(&Boards::of(&project)?, &project)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| format!("{error:#}"))
}

#[tauri::command]
pub async fn list_boards(project: PathBuf) -> Result<Overview, String> {
    run(project, |boards, _| {
        let (boards, problems) = boards.list()?;
        Ok(Overview {
            boards: boards.into_iter().map(Shown::from).collect(),
            problems,
        })
    })
    .await
}

/// `separate`: the team works in a Git worktree of its own.
#[tauri::command]
pub async fn create_board(
    project: PathBuf,
    name: String,
    team: Option<String>,
    separate: bool,
) -> Result<Shown, String> {
    run(project, move |boards, _| {
        boards.create(&name, team, separate).map(Shown::from)
    })
    .await
}

#[tauri::command]
pub async fn change_board(
    project: PathBuf,
    board: String,
    change: Change,
) -> Result<Shown, String> {
    run(project, move |boards, _| {
        boards.update(&board, |board| {
            board.apply(change)?;
            Ok(())
        })?;
        boards.read(&board).map(Shown::from)
    })
    .await
}

/// Gives a board to the project `target`, where it may get another name for its file.
#[tauri::command]
pub async fn move_board(
    project: PathBuf,
    board: String,
    target: PathBuf,
    team: Option<String>,
    separate: bool,
) -> Result<Shown, String> {
    run(project, move |boards, _| {
        crate::config::ensure_project(&target)?;
        boards
            .transfer(&board, &Boards::of(&target)?, team, separate)
            .map(Shown::from)
    })
    .await
}

/// Its worktree stays, with everything the team has done in it.
#[tauri::command]
pub async fn delete_board(project: PathBuf, board: String) -> Result<(), String> {
    run(project, move |boards, _| boards.delete(&board)).await
}

/// Where the team of the board works: its worktree, which is created if there is none,
/// or `None` for the project folder.
#[tauri::command]
pub async fn board_worktree(project: PathBuf, board: String) -> Result<Option<Worktree>, String> {
    run(project, move |boards, project| {
        let known = boards.read(&board)?;
        if !known.separate {
            return Ok(None);
        }
        let worktree = worktrees::for_board(project, known.worktree.as_deref(), &known.name)?;
        let path = worktree.path.to_string_lossy().into_owned();
        // The app takes a new revision as a change that the team should see.
        if known.worktree.as_ref() != Some(&path) {
            boards.update(&board, |board| {
                board.worktree = Some(path);
                Ok(())
            })?;
        }
        Ok(Some(worktree))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_page_sees_the_work_and_what_waits() {
        let temp = tempfile::tempdir().unwrap();
        let boards = Boards::in_state_dir(&temp.path().join("state"), temp.path());
        let board = boards.create("Shop", Some("web".into()), true).unwrap();
        let shown = |board: Board| serde_json::to_value(Shown::from(board)).unwrap();
        assert_eq!(shown(board)["hasWork"], false);
        let add = json!({"kind": "add", "lane": "ready", "draft": {"kind": "epic", "title": "x"}});
        boards
            .update("board-shop", |board| {
                board.apply(serde_json::from_value(add).unwrap())
            })
            .unwrap();
        let value = shown(boards.read("board-shop").unwrap());
        assert_eq!(value["hasWork"], true);
        assert_eq!(value["items"][0]["author"], json!({"kind": "user"}));
        assert_eq!(value["items"][0]["lane"], "ready");
        assert_eq!(
            (&value["separate"], &value["waiting"]),
            (&json!(true), &json!([]))
        );
    }
}
