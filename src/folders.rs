//! Folders the user has opened besides the project folder: libraries of their own, a
//! design system, whatever the project is built with.
//!
//! The project folder stays the place that relative paths, commands, the config, notes,
//! skills and extensions belong to. In the other folders the agent finds, reads,
//! searches and edits files with the same rules, and names them by their absolute path.
//! Their changes are committed in their own Git repositories.
//!
//! Only the user opens a folder: with `--add-dir`, or in an ACP client, which sends
//! `additionalDirectories`. A config file cannot, as reading files asks nobody and a
//! project could open any folder of the computer that way.

use std::path::{Component, Path, PathBuf};

use crate::repo::GitRepo;

#[derive(Debug, Clone, Default)]
pub struct Folders {
    paths: Vec<PathBuf>,
    /// The Git repositories of the folders, each one once.
    repos: Vec<GitRepo>,
}

impl Folders {
    /// The folders among `paths` that exist and are not `root` itself, and a message for
    /// each one that does not. Relative paths start in `root`. `git`: whether Git is used.
    pub fn open(root: &Path, paths: &[PathBuf], git: bool) -> (Self, Vec<String>) {
        let mut folders = Self::default();
        let mut problems = Vec::new();
        let resolved = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let mut known = vec![resolved(root)];
        for path in paths {
            let path = root.join(path);
            let path = std::path::absolute(&path).unwrap_or(path);
            // The model names files by it.
            let path = normalize(&path).unwrap_or(path);
            if !path.is_dir() {
                problems.push(format!(
                    "The folder {} does not exist and is left out.",
                    path.display()
                ));
                continue;
            }
            let key = resolved(&path);
            if known.contains(&key) {
                continue;
            }
            known.push(key);
            if let Some(repo) = GitRepo::discover(&path).filter(|_| git)
                && !folders.repos.iter().any(|other| other.root == repo.root)
            {
                folders.repos.push(repo);
            }
            folders.paths.push(path);
        }
        (folders, problems)
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub fn repos(&self) -> &[GitRepo] {
        &self.repos
    }
}

/// The innermost of `roots` that `path` is in.
pub fn innermost<'a>(roots: impl IntoIterator<Item = &'a Path>, path: &Path) -> Option<&'a Path> {
    roots
        .into_iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
}

/// Removes `.` and `..` without looking at the disk.
pub fn normalize(path: &Path) -> Option<PathBuf> {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normal.pop() {
                    return None;
                }
            }
            other => normal.push(other),
        }
    }
    Some(normal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn folders_are_opened_once_and_missing_ones_are_named() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("app");
        let library = temp.path().join("library");
        fs::create_dir_all(library.join("docs")).unwrap();
        fs::create_dir_all(&root).unwrap();
        gix::init(&library).unwrap();
        let paths = [
            root.clone(),
            PathBuf::from("../library"),
            library.clone(),
            library.join("docs"),
            temp.path().join("gone"),
        ];
        let (folders, problems) = Folders::open(&root, &paths, true);
        assert_eq!(folders.paths(), [library.clone(), library.join("docs")]);
        assert_eq!(folders.repos().len(), 1);
        assert!(problems.len() == 1 && problems[0].contains("gone"));
        assert!(Folders::open(&root, &paths, false).0.repos().is_empty());
    }

    #[test]
    fn a_path_belongs_to_the_innermost_folder() {
        let roots = [Path::new("/a"), Path::new("/a/b"), Path::new("/c")];
        let of = |path: &str| innermost(roots, Path::new(path));
        assert_eq!(of("/a/b/x"), Some(roots[1]));
        assert_eq!(of("/a/bc"), Some(roots[0]));
        assert_eq!(of("/d"), None);
    }
}
