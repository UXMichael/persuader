//! Undo for the edits of this session, used by `/undo` and ACP clients.
//!
//! Each set of edits that is written together is one step, and so are the
//! edits that the tools of one answer make. The steps are in the order of their
//! commits, also when several agents work at the same time. A step keeps the
//! content of its files before and after, because the parent commit is not
//! enough to go back to: a commit also contains what the user had changed in
//! those files but not committed yet. It also works without Git.
//!
//! Undoing changes nothing at all unless every file still has the content
//! persuader wrote and the commit is still the latest one and not pushed. A step with
//! files of several folders ([`crate::folders`]) has a commit in each of their
//! repositories, and all of them have to be.

use anyhow::{Context, Result, anyhow, bail};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::{fs, io};

use super::Coder;
use crate::llm::ChatMessage;
use crate::prompts::UNDONE;
use crate::repo::GitRepo;
use crate::utils::model_path;

/// Older steps are forgotten; they hold whole files.
const MAX_STEPS: usize = 50;

pub struct FileChange {
    pub path: PathBuf,
    /// `None`: the file was created.
    pub before: Option<Vec<u8>>,
    pub after: Vec<u8>,
}

struct Commit {
    repo: GitRepo,
    id: String,
    files: Vec<PathBuf>,
    message: String,
}

struct Step {
    id: u64,
    files: Vec<FileChange>,
    /// One for each Git repository with files of the step.
    commits: Vec<Commit>,
}

/// What a step changed, for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: u64,
    /// Relative to the root of the chat.
    pub files: Vec<String>,
    /// Id and message of each commit: one for every Git repository it changed.
    pub commits: Vec<(String, String)>,
}

#[derive(Default)]
struct Steps {
    steps: VecDeque<Step>,
    next_id: u64,
}

/// The steps of a session; the members of a team share it.
#[derive(Clone, Default)]
pub struct UndoLog(Arc<Mutex<Steps>>);

impl UndoLog {
    fn lock(&self) -> MutexGuard<'_, Steps> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds the files that were written together and returns the id of the step.
    /// They join the step `join` if that is not committed. Agents do not edit the same
    /// file before a commit (see [`crate::workspace`]), so steps of others that came
    /// after it do not matter.
    pub fn record(&self, mut files: Vec<FileChange>, join: Option<u64>) -> Option<u64> {
        let mut log = self.lock();
        let joined = log
            .steps
            .iter()
            .rposition(|step| Some(step.id) == join && step.commits.is_empty())
            .and_then(|index| log.steps.remove(index));
        let id = if let Some(step) = joined {
            for earlier in step.files {
                match files.iter_mut().find(|file| file.path == earlier.path) {
                    Some(file) => file.before = earlier.before,
                    None => files.push(earlier),
                }
            }
            step.id
        } else {
            log.next_id
        };
        files.retain(|file| file.before.as_ref() != Some(&file.after));
        if files.is_empty() {
            return None;
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        if log.steps.len() == MAX_STEPS {
            log.steps.pop_front();
        }
        log.next_id = log.next_id.max(id + 1);
        log.steps.push_back(Step {
            id,
            files,
            commits: Vec::new(),
        });
        Some(id)
    }

    /// Notes that `files` were committed, and the latest step with them, which
    /// becomes the last one.
    pub fn committed(&self, repo: GitRepo, id: String, files: Vec<PathBuf>, message: &str) {
        let mut log = self.lock();
        let step = log.steps.iter().rposition(|step| {
            step.commits.iter().all(|commit| commit.repo.root != repo.root)
                // Files that Git ignores are in the step, but not in the commit.
                && step.files.iter().any(|file| files.contains(&file.path))
        });
        if let Some(mut step) = step.and_then(|index| log.steps.remove(index)) {
            step.commits.push(Commit {
                repo,
                id,
                files,
                message: message.to_string(),
            });
            log.steps.push_back(step);
        }
    }
}

/// The content of a file, `None` when it does not exist.
pub fn content(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

impl Coder {
    fn describe_step(&self, step: &Step) -> Change {
        Change {
            id: step.id,
            files: step
                .files
                .iter()
                .map(|file| model_path(file.path.strip_prefix(&self.root).unwrap_or(&file.path)))
                .collect(),
            commits: step
                .commits
                .iter()
                .map(|commit| (commit.id.clone(), commit.message.clone()))
                .collect(),
        }
    }

    /// The change [`Self::undo`] would take back.
    pub fn last_change(&self) -> Option<Change> {
        let log = self.undo_log.lock();
        log.steps.back().map(|step| self.describe_step(step))
    }

    /// Takes back the latest change of this session: restores its files and
    /// removes its commit. `expected` is the id of the change the user saw.
    pub fn undo(&mut self, expected: Option<u64>) -> Result<Change> {
        let log = self.undo_log.clone();
        let mut log = log.lock();
        let step = log
            .steps
            .back()
            .context("there is no change of this session to undo")?;
        if expected.is_some_and(|id| id != step.id) {
            bail!("this is not the latest change any more");
        }
        let change = self.describe_step(step);
        for (file, shown) in step.files.iter().zip(&change.files) {
            if content(&file.path)?.as_ref() != Some(&file.after) {
                bail!("{shown} was changed after this edit; nothing was undone");
            }
        }
        // All or nothing, also when they are in several repositories.
        for commit in &step.commits {
            commit
                .repo
                .check_undo(&commit.id)
                .context("nothing was undone")?;
        }
        for (index, commit) in step.commits.iter().enumerate() {
            let undone = commit.repo.undo_commit(&commit.id, &commit.files);
            undone.with_context(|| match index {
                0 => "nothing was undone".to_string(),
                _ => format!(
                    "the commit in {} was not taken back",
                    commit.repo.root.display()
                ),
            })?;
        }
        for file in &step.files {
            match &file.before {
                Some(before) => fs::write(&file.path, before),
                None => fs::remove_file(&file.path),
            }
            .map_err(|error| anyhow!("could not restore {}: {error}", file.path.display()))?;
        }
        log.steps.pop_back();
        self.tool_edits = Default::default();
        self.messages.push(ChatMessage::new(
            "user",
            UNDONE.text().replace("{files}", &change.files.join("\n")),
        ));
        Ok(change)
    }
}
