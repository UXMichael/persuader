//! Linked Git worktrees (`git worktree add`) share the project files of the
//! main checkout.
//!
//! A new worktree holds only what is committed. The project config, notes and
//! documents often are not, and what is written there is gone with the
//! worktree. So a path that a linked worktree does not have itself is the one
//! of the main checkout.

use std::fs;
use std::path::{Path, PathBuf};

/// The folder of the main checkout that matches `directory` in a linked
/// worktree. `None` elsewhere, also in a submodule and for a bare repository.
pub fn main_checkout(directory: &Path) -> Option<PathBuf> {
    let root = directory
        .ancestors()
        .find(|path| path.join(".git").exists())?;
    // A file in linked worktrees and submodules, else a folder.
    let link = fs::read_to_string(root.join(".git")).ok()?;
    // `<main>/.git/worktrees/<name>`, on request relative to the worktree.
    let git_dir = root.join(link.trim().strip_prefix("gitdir:")?.trim());
    if !git_dir.join("commondir").is_file() {
        return None;
    }
    let common = git_dir
        .parent()
        .filter(|path| path.ends_with("worktrees"))?
        .parent()
        .filter(|path| path.ends_with(".git"))?;
    let inside = directory.strip_prefix(root).ok()?;
    // Joining an empty path would add a separator.
    let main = common.parent()?;
    Some(if inside.as_os_str().is_empty() {
        main.to_path_buf()
    } else {
        main.join(inside)
    })
}

/// `relative` below `directory`, or below the main checkout when `directory` is
/// in a linked worktree that does not have it.
pub fn project_path(directory: &Path, relative: impl AsRef<Path>) -> PathBuf {
    let own = directory.join(&relative);
    if own.exists() {
        return own;
    }
    main_checkout(directory).map_or(own, |main| main.join(relative))
}

/// Like [`crate::config_file_in`], for a folder of a project.
pub fn project_config_file(directory: &Path) -> PathBuf {
    let own = crate::config_file_in(directory);
    if own.exists() {
        return own;
    }
    main_checkout(directory).map_or(own, |main| crate::config_file_in(&main))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `git worktree add` creates, as far as it matters here.
    fn link(main: &Path, worktree: &Path, git_dir: &str) {
        let admin = main.join(".git/worktrees/task");
        fs::create_dir_all(&admin).unwrap();
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        fs::create_dir_all(worktree.join("app")).unwrap();
        fs::write(worktree.join(".git"), format!("gitdir: {git_dir}\n")).unwrap();
    }

    #[test]
    fn a_worktree_uses_what_only_the_main_checkout_has() {
        let temp = tempfile::tempdir().unwrap();
        let (main, worktree) = (temp.path().join("main"), temp.path().join("task"));
        let admin = main.join(".git/worktrees/task");
        link(&main, &worktree, &admin.to_string_lossy());
        assert_eq!(main_checkout(&worktree), Some(main.clone()));
        assert_eq!(main_checkout(&worktree.join("app")), Some(main.join("app")));
        assert_eq!(main_checkout(&main), None);
        assert_eq!(main_checkout(temp.path()), None);

        // Also when neither has the file: it outlives the worktree there.
        let config = project_config_file(&worktree);
        assert_eq!(config, main.join(crate::CONFIG_FILE));
        assert_eq!(project_path(&worktree, "notes"), main.join("notes"));
        fs::write(worktree.join(crate::CONFIG_FILE), "{}").unwrap();
        fs::create_dir(worktree.join("notes")).unwrap();
        let config = project_config_file(&worktree);
        assert_eq!(config, worktree.join(crate::CONFIG_FILE));
        assert_eq!(project_path(&worktree, "notes"), worktree.join("notes"));
    }

    #[test]
    fn relative_links_are_followed_and_submodules_stand_alone() {
        let temp = tempfile::tempdir().unwrap();
        let (main, worktree) = (temp.path().join("main"), temp.path().join("task"));
        link(&main, &worktree, "../main/.git/worktrees/task");
        let found = main_checkout(&worktree).unwrap();
        assert_eq!(found.canonicalize().unwrap(), main.canonicalize().unwrap());

        let submodule = main.join("sub");
        fs::create_dir_all(main.join(".git/modules/sub")).unwrap();
        fs::create_dir_all(&submodule).unwrap();
        fs::write(submodule.join(".git"), "gitdir: ../.git/modules/sub").unwrap();
        assert_eq!(main_checkout(&submodule), None);
    }
}
