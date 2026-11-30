use anyhow::{Context, Result, anyhow};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct GitRepo {
    pub root: PathBuf,
}

impl GitRepo {
    pub fn discover(path: &Path) -> Option<Self> {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(Self {
            root: PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()),
        })
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .output()
            .context("failed to start git")?;
        if !output.status.success() {
            return Err(anyhow!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    pub fn tracked_files(&self) -> Result<Vec<PathBuf>> {
        Ok(self
            .git(&["ls-files"])?
            .lines()
            .map(PathBuf::from)
            .collect())
    }

    pub fn dirty_files(&self) -> Result<Vec<PathBuf>> {
        Ok(self
            .git(&["status", "--porcelain"])?
            .lines()
            .filter_map(|line| {
                let path = line.get(3..)?.split(" -> ").last()?;
                Some(PathBuf::from(path.trim_matches('"')))
            })
            .collect())
    }

    pub fn diff(&self) -> Result<String> {
        self.git(&["diff", "--"])
    }
    pub fn last_commit(&self) -> Result<String> {
        Ok(self.git(&["rev-parse", "HEAD"])?.trim().to_string())
    }

    pub fn commit(&self, files: &[PathBuf], message: &str) -> Result<Option<String>> {
        self.commit_with_verify(files, message, true)
    }

    pub fn commit_with_verify(
        &self,
        files: &[PathBuf],
        message: &str,
        verify: bool,
    ) -> Result<Option<String>> {
        if files.is_empty() {
            return Ok(None);
        }
        let paths: Vec<String> = files
            .iter()
            .map(|file| {
                file.strip_prefix(&self.root)
                    .unwrap_or(file)
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        for path in &paths {
            self.git(&["add", "--", path])?;
        }
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.root)
            .args(["commit", "--only", "-m", message]);
        if !verify {
            command.arg("--no-verify");
        }
        let output = command
            .arg("--")
            .args(&paths)
            .output()
            .context("failed to start git commit")?;
        if !output.status.success() {
            return Err(anyhow!(
                "git commit failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(Some(self.last_commit()?))
    }

    pub fn undo_last_persuader_commit(&self) -> Result<()> {
        let message = self.git(&["log", "-1", "--format=%s"])?;
        if !message.to_ascii_lowercase().contains("persuader") {
            return Err(anyhow!(
                "the latest commit is not identified as an persuader commit"
            ));
        }
        self.git(&["reset", "--soft", "HEAD~1"])?;
        Ok(())
    }

    pub fn is_ignored(&self, path: &Path) -> Result<bool> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["check-ignore", "-q", "--"])
            .arg(path)
            .status()
            .context("failed to start git")?;
        Ok(output.success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(root: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn commits_only_requested_paths_and_preserves_other_staged_changes() {
        let temp = tempfile::tempdir().unwrap();
        git(temp.path(), &["init", "-q"]);
        git(temp.path(), &["config", "user.name", "Persuador Test"]);
        git(
            temp.path(),
            &["config", "user.email", "persuader@example.invalid"],
        );
        fs::write(temp.path().join("edited.txt"), "before\n").unwrap();
        fs::write(temp.path().join("staged.txt"), "before\n").unwrap();
        git(temp.path(), &["add", "--all"]);
        git(temp.path(), &["commit", "-m", "initial"]);

        fs::write(temp.path().join("edited.txt"), "after\n").unwrap();
        fs::write(temp.path().join("staged.txt"), "staged change\n").unwrap();
        git(temp.path(), &["add", "--", "staged.txt"]);
        let repo = GitRepo::discover(temp.path()).unwrap();
        repo.commit(
            &[temp.path().join("edited.txt")],
            "Persuador: Update edited file",
        )
        .unwrap();

        let changed = repo
            .git(&["show", "--format=", "--name-only", "HEAD"])
            .unwrap();
        assert_eq!(changed.trim(), "edited.txt");
        assert!(
            repo.git(&["diff", "--cached", "--name-only"])
                .unwrap()
                .contains("staged.txt")
        );
    }
}
