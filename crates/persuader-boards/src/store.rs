//! Where the boards are: `boards/<project>/<board>.json` in persuader's state
//! directory, not in the project. So they add nothing to its Git status, and a
//! project from somewhere else cannot bring work for the user's agents. Linked
//! worktrees have the boards of the main checkout.
//!
//! The app and a team change a board at the same time. Every change reads the file
//! again under a lock and replaces it as a whole.

use crate::{Board, Item};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const MAX_ID: usize = 40;

/// The boards of a project.
#[derive(Debug, Clone)]
pub struct Boards {
    dir: PathBuf,
}

/// Held by the team that works on a board: only one does at a time.
#[derive(Debug)]
pub struct WorkerLock(#[expect(dead_code, reason = "unlocks when it is dropped")] File);

impl Boards {
    /// The boards of the project in `folder`.
    pub fn of(folder: &Path) -> Result<Self> {
        let state = persuader_config::state_dir().context("could not find the home directory")?;
        Ok(Self::in_state_dir(&state, folder))
    }

    pub fn in_state_dir(state: &Path, folder: &Path) -> Self {
        let main = persuader_config::main_checkout(folder);
        let folder = main.as_deref().unwrap_or(folder);
        // Without another spelling of the same path.
        let full = folder
            .canonicalize()
            .unwrap_or_else(|_| folder.to_path_buf());
        let name = full.file_name().unwrap_or_default().to_string_lossy();
        let key = Sha256::digest(full.to_string_lossy().as_bytes());
        let key: String = key
            .iter()
            .take(6)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let dir = state
            .join("boards")
            .join(format!("{}-{key}", slug(&name, "project")));
        Self { dir }
    }

    /// All boards by name, and what is wrong with files that cannot be read.
    pub fn list(&self) -> Result<(Vec<Board>, Vec<String>)> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Default::default()),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not read {}", self.dir.display()));
            }
        };
        let (mut boards, mut problems) = (Vec::new(), Vec::new());
        for entry in entries {
            let path = entry?.path();
            let id = path.file_stem().unwrap_or_default().to_string_lossy();
            if path.extension().is_none_or(|extension| extension != "json")
                || check_id(&id).is_err()
            {
                continue;
            }
            match self.read(&id) {
                Ok(board) => boards.push(board),
                // Deleted since the folder was read.
                Err(_) if !path.exists() => {}
                Err(error) => problems.push(format!("{error:#}")),
            }
        }
        boards.sort_by_key(|board| (board.name.to_lowercase(), board.id.clone()));
        Ok((boards, problems))
    }

    pub fn read(&self, id: &str) -> Result<Board> {
        self.existing(id)?;
        let lock = self.lock_file(id)?;
        lock.lock_shared().context("could not lock the board")?;
        self.load(id)
    }

    /// Changes a board. When `change` fails, nothing is written.
    pub fn update<T>(&self, id: &str, change: impl FnOnce(&mut Board) -> Result<T>) -> Result<T> {
        self.existing(id)?;
        let lock = self.lock_file(id)?;
        lock.lock().context("could not lock the board")?;
        let old = self.load(id)?;
        let mut board = old.clone();
        let result = change(&mut board)?;
        if board != old {
            board.revision += 1;
            self.save(&board)?;
        }
        Ok(result)
    }

    /// Creates a board with a file named after it.
    pub fn create(&self, name: &str, team: Option<String>, separate: bool) -> Result<Board> {
        self.add(Board::new(String::new(), name, team, separate)?)
    }

    /// Gives a board with all its items to another project, whose `team` works on it from
    /// now on, `separate` or not. It waits for the user to start it. Not while a team is
    /// working on the board.
    pub fn transfer(
        &self,
        id: &str,
        to: &Self,
        team: Option<String>,
        separate: bool,
    ) -> Result<Board> {
        ensure!(
            self.dir != to.dir,
            "the board already belongs to this project"
        );
        self.existing(id)?;
        let _worker = self.work(id)?;
        let lock = self.lock_file(id)?;
        lock.lock().context("could not lock the board")?;
        let old = self.load(id)?;
        // The new one first: if something goes wrong there are two boards, not none.
        let board = to.add(Board {
            team,
            separate,
            active: false,
            problem: None,
            // With the changes it stays in the old project.
            worktree: None,
            revision: old.revision + 1,
            ..old
        })?;
        fs::remove_file(self.file(id))
            .context("could not remove the board from its old project")?;
        Ok(board)
    }

    /// Writes a new board into a file named after it.
    fn add(&self, mut board: Board) -> Result<Board> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("could not create {}", self.dir.display()))?;
        let slug = slug(&board.name, "board");
        for number in 1..1000 {
            board.id = match number {
                1 => slug.clone(),
                _ => format!("{slug}-{number}"),
            };
            let lock = self.lock_file(&board.id)?;
            // Someone has this board. Waiting for them could last forever: two transfers in
            // opposite directions would wait for each other.
            if lock.try_lock().is_err() {
                continue;
            }
            if !self.file(&board.id).exists() {
                self.save(&board)?;
                return Ok(board);
            }
        }
        bail!("there are too many boards with this name")
    }

    /// Deletes a board with all its items, unless a team is working on it.
    pub fn delete(&self, id: &str) -> Result<()> {
        self.existing(id)?;
        let _worker = self.work(id)?;
        let lock = self.lock_file(id)?;
        lock.lock().context("could not lock the board")?;
        // The empty lock files stay: another process may be waiting for one.
        fs::remove_file(self.file(id)).context("could not delete the board")
    }

    /// Makes this process the one whose team works on the board.
    pub fn work(&self, id: &str) -> Result<WorkerLock> {
        self.existing(id)?;
        let file = self.open_lock(&format!("{id}.worker"))?;
        match file.try_lock() {
            Ok(()) => Ok(WorkerLock(file)),
            Err(TryLockError::WouldBlock) => {
                bail!("a team is already working on this board in another window or terminal")
            }
            Err(TryLockError::Error(error)) => Err(error).context("could not lock the board"),
        }
    }

    /// Moves the next item to "in progress", see [`Board::claim`].
    pub fn claim(&self, id: &str) -> Result<Option<Item>> {
        self.update(id, |board| Ok(board.claim()))
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn existing(&self, id: &str) -> Result<()> {
        check_id(id)?;
        ensure!(self.file(id).is_file(), "there is no board `{id}`");
        Ok(())
    }

    fn lock_file(&self, id: &str) -> Result<File> {
        self.open_lock(id)
    }

    /// Not the board's own file: that is replaced, and Windows does not let others
    /// read a locked file.
    fn open_lock(&self, name: &str) -> Result<File> {
        let path = self.dir.join(format!("{name}.lock"));
        File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("could not open {}", path.display()))
    }

    fn load(&self, id: &str) -> Result<Board> {
        let path = self.file(id);
        let text = fs::read_to_string(&path)
            .with_context(|| format!("could not read {}", path.display()))?;
        let mut board: Board = serde_json::from_str(&text)
            .with_context(|| format!("{} is damaged", path.display()))?;
        board.id = id.to_string();
        Ok(board)
    }

    fn save(&self, board: &Board) -> Result<()> {
        let path = self.file(&board.id);
        let new = path.with_extension("new");
        let text = serde_json::to_string_pretty(board)?;
        fs::write(&new, text)
            .and_then(|()| fs::rename(&new, &path))
            .with_context(|| format!("could not write {}", path.display()))
    }
}

/// Ids come from the page and the command line and become a part of a path.
fn check_id(id: &str) -> Result<()> {
    let valid = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    ensure!(valid, "`{id}` is no board");
    Ok(())
}

/// `name` as a file name on every system.
fn slug(name: &str, prefix: &str) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        match c {
            'ä' => slug.push_str("ae"),
            'ö' => slug.push_str("oe"),
            'ü' => slug.push_str("ue"),
            'ß' => slug.push_str("ss"),
            c if c.is_ascii_alphanumeric() => slug.push(c),
            _ if !slug.is_empty() && !slug.ends_with('-') => slug.push('-'),
            _ => {}
        }
        if slug.len() >= MAX_ID {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    // Windows reserves con, nul, com1 and the like.
    if slug.len() < 5 {
        return format!("{prefix}-{slug}").trim_end_matches('-').to_string();
    }
    slug.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Author, Change, Draft, Kind, Lane};

    fn add(title: &str) -> Change {
        Change::Add {
            draft: Draft {
                kind: Kind::Bug,
                title: title.into(),
                description: String::new(),
            },
            lane: Lane::Ready,
        }
    }

    #[test]
    fn boards_are_created_changed_and_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let boards = Boards::in_state_dir(&temp.path().join("state"), temp.path());
        assert!(boards.list().unwrap().0.is_empty());
        let web = boards.create(" Web  Shop ", None, false).unwrap();
        assert_eq!(
            (web.id.as_str(), web.name.as_str()),
            ("web-shop", "Web Shop")
        );
        assert_eq!(
            boards.create("Web Shop", None, false).unwrap().id,
            "web-shop-2"
        );
        assert_eq!(boards.create("NUL", None, false).unwrap().id, "board-nul");
        assert!(boards.create("  ", None, false).is_err());

        boards
            .update("web-shop", |board| board.apply(add("x")))
            .unwrap();
        let failed = boards.update("web-shop", |board| {
            board.apply(add("y"))?;
            board.apply(add(""))
        });
        assert!(failed.is_err());
        let board = boards.read("web-shop").unwrap();
        assert_eq!((board.items.len(), board.revision), (1, 1));
        assert_eq!(board.items[0].author, Author::User);

        boards.delete("web-shop").unwrap();
        assert!(boards.read("web-shop").is_err());
        assert_eq!(boards.list().unwrap().0.len(), 2);
        for id in ["../web", "", "a/b", "A"] {
            assert!(boards.read(id).is_err(), "{id}");
        }
    }

    #[test]
    fn a_board_moves_to_another_project() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let of = |name: &str| Boards::in_state_dir(&state, &temp.path().join(name));
        let (shop, api) = (of("shop"), of("api"));
        shop.create("first", Some("web".into()), true).unwrap();
        api.create("first", None, false).unwrap();
        shop.update("first", |board| {
            board.worktree = Some("/w".into());
            board.apply(add("x"))
        })
        .unwrap();

        let working = shop.work("first").unwrap();
        assert!(shop.transfer("first", &api, None, true).is_err());
        drop(working);
        assert!(shop.transfer("first", &shop, None, true).is_err());
        let board = shop
            .transfer("first", &api, Some("server".into()), false)
            .unwrap();
        assert_eq!((board.id.as_str(), board.items.len()), ("first-2", 1));
        assert_eq!(
            (board.team.as_deref(), board.active),
            (Some("server"), false)
        );
        assert_eq!((board.separate, &board.worktree), (false, &None));
        assert_eq!(api.read("first-2").unwrap(), board);
        assert!(shop.list().unwrap().0.is_empty());
        assert!(api.read("first").unwrap().items.is_empty());
    }

    #[test]
    fn a_damaged_file_does_not_hide_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let boards = Boards::in_state_dir(&temp.path().join("state"), temp.path());
        boards.create("first", None, false).unwrap();
        fs::write(boards.file("other"), "{").unwrap();
        let (found, problems) = boards.list().unwrap();
        assert_eq!((found.len(), problems.len()), (1, 1));
        // What cannot be read is not overwritten.
        assert!(boards.update("other", |_| Ok(())).is_err());
    }

    #[test]
    fn only_one_team_works_on_a_board() {
        let temp = tempfile::tempdir().unwrap();
        let boards = Boards::in_state_dir(&temp.path().join("state"), temp.path());
        boards.create("first", None, false).unwrap();
        let lock = boards.work("first").unwrap();
        assert!(boards.work("first").is_err());
        assert!(boards.delete("first").is_err());
        // The user can still change it.
        boards
            .update("first", |board| board.apply(add("x")))
            .unwrap();
        drop(lock);
        boards.work("first").unwrap();
    }

    #[test]
    fn changes_at_the_same_time_are_all_kept() {
        let temp = tempfile::tempdir().unwrap();
        let boards = Boards::in_state_dir(&temp.path().join("state"), temp.path());
        boards.create("first", None, false).unwrap();
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let boards = &boards;
                scope.spawn(move || {
                    for number in 0..10 {
                        let change = add(&format!("{thread} {number}"));
                        boards.update("first", |board| board.apply(change)).unwrap();
                    }
                });
            }
        });
        let board = boards.read("first").unwrap();
        assert_eq!((board.items.len(), board.revision), (40, 40));
    }

    #[test]
    fn a_worktree_has_the_boards_of_its_project() {
        let temp = tempfile::tempdir().unwrap();
        let (main, worktree) = (temp.path().join("main"), temp.path().join("task"));
        let admin = main.join(".git/worktrees/task");
        fs::create_dir_all(&admin).unwrap();
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .unwrap();
        let state = temp.path().join("state");
        let of = |folder: &Path| Boards::in_state_dir(&state, folder).dir;
        assert_eq!(of(&worktree), of(&main));
        assert_ne!(of(&main), of(temp.path()));
    }
}
