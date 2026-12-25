//! What agents that work at the same time share about the files of the project.
//!
//! The members of a team run as tasks of their own ([`crate::team`]) in one working
//! directory. Everything else about an agent belongs to it alone; files and the Git
//! repository are the two things they can get in each other's way with:
//!
//! - An agent claims a file before it reads it for an edit and keeps it until the
//!   change is committed ([`Claims`]). Another one that wants to edit it waits, and
//!   then edits what is there. So no change gets lost, and a commit holds only the
//!   work of one agent. Reading is always possible.
//! - Commits happen one after the other ([`Workspace::lock_repo`]).
//!
//! An agent claims all files of an edit at once and holds none while it waits:
//! [`crate::coders::Coder`] commits first. So two agents can never wait for each other.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::{Notify, OwnedMutexGuard};

use crate::lsp::uri::path_key;

/// Shared by all agents of a session.
#[derive(Default)]
pub struct Workspace {
    /// The agent that has claimed a file, by [`path_key`].
    claimed: Mutex<HashMap<String, u64>>,
    released: Notify,
    repo: Arc<tokio::sync::Mutex<()>>,
}

impl Workspace {
    fn claimed(&self) -> MutexGuard<'_, HashMap<String, u64>> {
        self.claimed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Held while the index and the branch change.
    pub async fn lock_repo(&self) -> OwnedMutexGuard<()> {
        Arc::clone(&self.repo).lock_owned().await
    }
}

/// The files one agent has claimed. Clones stand for the same agent.
#[derive(Clone)]
pub struct Claims {
    pub workspace: Arc<Workspace>,
    agent: u64,
}

impl Default for Claims {
    fn default() -> Self {
        Self::new(Arc::default())
    }
}

impl Claims {
    /// For another agent in `workspace`.
    pub fn new(workspace: Arc<Workspace>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            workspace,
            agent: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Claims all of `paths`, or none if another agent has one of them.
    pub fn take(&self, paths: &[PathBuf]) -> bool {
        let keys: Vec<String> = paths.iter().map(|path| path_key(path)).collect();
        let mut claimed = self.workspace.claimed();
        if keys
            .iter()
            .any(|key| claimed.get(key).is_some_and(|agent| *agent != self.agent))
        {
            return false;
        }
        claimed.extend(keys.into_iter().map(|key| (key, self.agent)));
        true
    }

    /// Claims all of `paths` as soon as no other agent has one of them. Call it only
    /// after [`Self::release`].
    pub async fn wait(&self, paths: &[PathBuf]) {
        loop {
            let released = self.workspace.released.notified();
            tokio::pin!(released);
            // From here on no release is missed.
            released.as_mut().enable();
            if self.take(paths) {
                return;
            }
            released.await;
        }
    }

    pub fn release(&self) {
        self.keep(&[]);
    }

    /// Releases all files but `paths`.
    pub fn keep(&self, paths: &[PathBuf]) {
        let keep: HashSet<String> = paths.iter().map(|path| path_key(path)).collect();
        let released = {
            let mut claimed = self.workspace.claimed();
            let before = claimed.len();
            claimed.retain(|path, agent| *agent != self.agent || keep.contains(path));
            claimed.len() < before
        };
        if released {
            self.workspace.released.notify_waiters();
        }
    }

    /// Whether another agent is changing the file.
    pub fn is_foreign(&self, path: &Path) -> bool {
        let claimed = self.workspace.claimed();
        claimed
            .get(&path_key(path))
            .is_some_and(|agent| *agent != self.agent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths<const N: usize>(names: [&str; N]) -> Vec<PathBuf> {
        names.map(PathBuf::from).to_vec()
    }

    #[tokio::test]
    async fn a_file_belongs_to_one_agent_until_it_is_released() {
        let first = Claims::default();
        let second = Claims::new(Arc::clone(&first.workspace));
        assert!(first.take(&paths(["a", "b"])) && first.take(&paths(["a"])));
        // All or nothing.
        assert!(!second.take(&paths(["c", "a"])));
        assert!(first.take(&paths(["c"])));
        assert!(second.is_foreign(Path::new("c")) && !first.is_foreign(Path::new("c")));

        first.keep(&paths(["a"]));
        assert!(second.take(&paths(["b", "c"])));
        let wanted = paths(["a"]);
        let waiting = second.wait(&wanted);
        tokio::pin!(waiting);
        let soon = std::time::Duration::from_millis(20);
        assert!(tokio::time::timeout(soon, &mut waiting).await.is_err());
        first.release();
        waiting.await;
        assert!(second.take(&paths(["a", "b", "c"])));
    }
}
