pub mod map;

use anyhow::{Context, Result, anyhow};
use gix::bstr::{BStr, BString, ByteSlice};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const FALLBACK_NAME: &str = "Persuader";
const FALLBACK_EMAIL: &str = "persuader@localhost";

type StagedPath = (
    String,
    Option<(gix::ObjectId, gix::object::tree::EntryKind)>,
);

#[derive(Debug, Clone)]
pub struct GitRepo {
    pub root: PathBuf,
}

/// Commits and reflog entries need a name, also where the user has set none.
fn ensure_identity(repo: &mut gix::Repository) -> Result<()> {
    if repo.committer().is_none() || repo.author().is_none() {
        use gix::config::tree::{Key, User};
        let mut config = repo.config_snapshot_mut();
        if config.string(User::NAME.logical_name().as_str()).is_none() {
            config.set_raw_value(User::NAME, FALLBACK_NAME)?;
        }
        if config.string(User::EMAIL.logical_name().as_str()).is_none() {
            config.set_raw_value(User::EMAIL, FALLBACK_EMAIL)?;
        }
        config.commit()?;
    }
    Ok(())
}

impl GitRepo {
    pub fn discover(path: &Path) -> Option<Self> {
        let repo = gix::discover(path).ok()?;
        let workdir = repo.workdir()?;
        let root = std::path::absolute(workdir).unwrap_or_else(|_| workdir.to_path_buf());
        Some(Self { root })
    }

    fn open(&self) -> Result<gix::Repository> {
        gix::open(&self.root)
            .with_context(|| format!("failed to open git repository at {}", self.root.display()))
    }

    fn relative_path(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }

    pub fn tracked_files(&self) -> Result<Vec<PathBuf>> {
        let repo = self.open()?;
        let index = repo.index_or_empty()?;
        let mut files: Vec<PathBuf> = Vec::new();
        for entry in index.entries() {
            let path = PathBuf::from(entry.path(&index).to_str_lossy().as_ref());
            if files.last() != Some(&path) {
                files.push(path);
            }
        }
        Ok(files)
    }

    pub fn dirty_files(&self) -> Result<Vec<PathBuf>> {
        let repo = self.open()?;
        let items = repo
            .status(gix::progress::Discard)?
            .untracked_files(gix::status::UntrackedFiles::Files)
            .into_iter(Vec::<BString>::new())?;
        let mut files = Vec::new();
        for item in items {
            let item = item?;
            if let gix::status::Item::IndexWorktree(
                gix::status::index_worktree::Item::DirectoryContents { entry, .. },
            ) = &item
                && entry.status != gix::dir::entry::Status::Untracked
            {
                continue;
            }
            let path = PathBuf::from(item.location().to_str_lossy().as_ref());
            if !files.contains(&path) {
                files.push(path);
            }
        }
        Ok(files)
    }

    pub fn diff(&self) -> Result<String> {
        self.diff_where(|_| true)
    }

    /// The uncommitted changes of the files that `wanted` accepts.
    pub fn diff_where(&self, wanted: impl Fn(&Path) -> bool) -> Result<String> {
        use gix::status::index_worktree::Item;
        use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};

        let repo = self.open()?;
        let items = repo
            .status(gix::progress::Discard)?
            .index_worktree_rewrites(None)
            .index_worktree_submodules(gix::status::Submodule::Given {
                ignore: gix::submodule::config::Ignore::All,
                check_dirty: false,
            })
            .untracked_files(gix::status::UntrackedFiles::None)
            .into_index_worktree_iter(Vec::<BString>::new())?;
        let mut changes = Vec::new();
        for item in items {
            if let Item::Modification {
                entry,
                rela_path,
                status: EntryStatus::Change(change),
                ..
            } = item?
                && wanted(&self.root.join(rela_path.to_str_lossy().as_ref()))
            {
                let removed = matches!(change, Change::Removed);
                if removed || matches!(change, Change::Modification { .. } | Change::Type { .. }) {
                    changes.push((rela_path, entry.id, removed));
                }
            }
        }
        changes.sort_by(|a, b| a.0.cmp(&b.0));

        let (mut pipeline, index) = repo.filter_pipeline(None)?;
        let mut output = String::new();
        for (rela_path, id, removed) in changes {
            let old = repo.find_blob(id)?.data.clone();
            let new = if removed {
                Vec::new()
            } else {
                worktree_content(&mut pipeline, &self.root, rela_path.as_ref(), &index)?
            };
            output.push_str(&unified_diff(
                &rela_path.to_str_lossy(),
                &old,
                &new,
                removed,
            ));
        }
        Ok(output)
    }

    #[allow(dead_code)]
    pub fn last_commit(&self) -> Result<String> {
        Ok(self.open()?.head_id()?.to_string())
    }

    #[cfg(test)]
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
        let paths: Vec<String> = files.iter().map(|file| self.relative_path(file)).collect();
        let mut repo = self.open()?;
        ensure_identity(&mut repo)?;

        let head_tree = repo.head_tree_id_or_empty()?.detach();
        let mut editor = repo.edit_tree(head_tree)?;
        for (path, object) in self.stage(&repo, &paths)? {
            match object {
                Some((id, kind)) => editor.upsert(path.as_str(), kind, id)?,
                None => editor.remove(path.as_str())?,
            };
        }
        let tree = editor.write()?.detach();
        if tree == head_tree {
            return Ok(None);
        }

        let mut message = message.to_string();
        if verify {
            self.run_hook(&repo, "pre-commit", &[])?;
            let message_file = repo.git_dir().join("COMMIT_EDITMSG");
            std::fs::write(&message_file, &message)?;
            if self.run_hook(&repo, "commit-msg", &[message_file.as_os_str()])? {
                message = std::fs::read_to_string(&message_file)?;
            }
        }

        let parents: Vec<gix::ObjectId> = match repo.head_id() {
            Ok(id) => vec![id.detach()],
            Err(_) if repo.head()?.is_unborn() => Vec::new(),
            Err(err) => return Err(err.into()),
        };
        let id = repo.commit("HEAD", message, tree, parents)?;
        Ok(Some(id.to_string()))
    }

    /// Adds the worktree state of `paths` to the index, like `git add -- <paths>`,
    /// and returns the resulting object for each path (`None` if it was deleted).
    fn stage(&self, repo: &gix::Repository, paths: &[String]) -> Result<Vec<StagedPath>> {
        use gix::index::entry::{Flags, Mode, Stage, Stat};

        let snapshot = repo.index_or_empty()?;
        let mut index: gix::index::File = (**snapshot).clone();
        let (mut pipeline, _) = repo.filter_pipeline(None)?;
        let mut staged = Vec::new();
        for path in paths {
            let rela_path: &BStr = path.as_bytes().as_bstr();
            match pipeline.worktree_file_to_object(rela_path, &index)? {
                Some((id, kind, _)) => {
                    // gix only converts `std::fs::Metadata` on Windows; on unix it needs
                    // its own stat (for ctime), so read it from the path in both cases.
                    let workdir = repo.workdir().context("repository has no worktree")?;
                    let metadata = gix::index::fs::Metadata::from_path_no_follow(
                        &workdir.join(path.as_str()),
                    )?;
                    let stat = Stat::from_fs(&metadata)?;
                    let mode = Mode::from(gix::object::tree::EntryMode::from(kind));
                    index.remove_entries(|_, entry_path, entry| {
                        entry_path == rela_path && entry.stage() != Stage::Unconflicted
                    });
                    match index.entry_mut_by_path_and_stage(rela_path, Stage::Unconflicted) {
                        Some(entry) => {
                            entry.id = id;
                            entry.mode = mode;
                            entry.stat = stat;
                        }
                        None => {
                            index.dangerously_push_entry(stat, id, Flags::empty(), mode, rela_path);
                            // Or the next path is not found and gets a second entry.
                            index.sort_entries();
                        }
                    }
                    staged.push((path.clone(), Some((id, kind))));
                }
                None => {
                    index.remove_entries(|_, entry_path, _| entry_path == rela_path);
                    staged.push((path.clone(), None));
                }
            }
        }
        index.write(Default::default(), Default::default())?;
        Ok(staged)
    }

    /// Runs the hook `name` if it exists. Returns whether the hook was executed.
    fn run_hook(
        &self,
        repo: &gix::Repository,
        name: &str,
        args: &[&std::ffi::OsStr],
    ) -> Result<bool> {
        let hooks_dir = repo
            .config_snapshot()
            .string("core.hooksPath")
            .map(|path| self.root.join(path.to_str_lossy().as_ref()))
            .unwrap_or_else(|| repo.common_dir().join("hooks"));
        let hook = hooks_dir.join(name);
        if !hook.is_file() {
            return Ok(false);
        }
        let mut command = if cfg!(windows) {
            let mut command = Command::new("sh");
            command.arg(&hook);
            command
        } else {
            Command::new(&hook)
        };
        let output = command
            .args(args)
            .current_dir(&self.root)
            .output()
            .with_context(|| {
                format!(
                    "failed to run the git hook {} (a shell is required to run hooks)",
                    hook.display()
                )
            })?;
        if !output.status.success() {
            return Err(anyhow!(
                "git hook {name} failed: {}{}",
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(true)
    }

    pub fn undo_last_persuader_commit(&self) -> Result<()> {
        let mut repo = self.open()?;
        ensure_identity(&mut repo)?;
        let head = repo.head_commit()?;
        let message = head.message_raw()?.to_str_lossy().to_string();
        let subject = message.lines().next().unwrap_or_default();
        if !subject.to_ascii_lowercase().contains("persuader") {
            return Err(anyhow!(
                "the latest commit is not identified as an persuader commit"
            ));
        }
        self.move_to_parent(&repo, &head)?;
        Ok(())
    }

    /// Fails when [`Self::undo_commit`] would refuse to take back the commit `id`.
    pub fn check_undo(&self, id: &str) -> Result<()> {
        self.undoable(&self.open()?, id).map(|_| ())
    }

    /// Removes the commit `id` if it is the latest one and not pushed, and
    /// resets the index entries of `files` to its parent. The files themselves
    /// are left alone.
    pub fn undo_commit(&self, id: &str, files: &[PathBuf]) -> Result<()> {
        let mut repo = self.open()?;
        ensure_identity(&mut repo)?;
        let head = self.undoable(&repo, id)?;
        let parent = self.move_to_parent(&repo, &head)?;
        let (new, old) = (repo.find_commit(parent)?.tree()?, head.tree()?);
        let snapshot = repo.index_or_empty()?;
        let mut index: gix::index::File = (**snapshot).clone();
        for path in files.iter().map(|file| self.relative_path(file)) {
            use gix::index::entry::{Flags, Mode, Stage, Stat};
            let rela_path: &BStr = path.as_bytes().as_bstr();
            let committed = old
                .lookup_entry_by_path(&path)?
                .map(|entry| entry.id().detach());
            let staged = index
                .entry_by_path_and_stage(rela_path, Stage::Unconflicted)
                .map(|entry| entry.id);
            if staged != committed {
                // Staged by the user after the commit.
                continue;
            }
            index.remove_entries(|_, entry_path, _| entry_path == rela_path);
            if let Some(entry) = new.lookup_entry_by_path(&path)? {
                // Without file times Git compares the content.
                index.dangerously_push_entry(
                    Stat::default(),
                    entry.id().detach(),
                    Flags::empty(),
                    Mode::from(entry.mode()),
                    rela_path,
                );
                // `remove_entries` and lookups need the order.
                index.sort_entries();
            }
        }
        index.write(Default::default(), Default::default())?;
        Ok(())
    }

    /// The commit `id` if it is the latest one, not pushed and has one parent.
    fn undoable<'r>(&self, repo: &'r gix::Repository, id: &str) -> Result<gix::Commit<'r>> {
        let head = repo.head_commit()?;
        if head.id != gix::ObjectId::from_hex(id.as_bytes())? {
            return Err(anyhow!("the commit of this change is not the latest one"));
        }
        if repo.state().is_some() {
            return Err(anyhow!("a merge, rebase or similar is in progress"));
        }
        for branch in repo.references()?.remote_branches()? {
            let branch = branch.map_err(|error| anyhow!("could not read the branches: {error}"))?;
            if branch.target().try_id() == Some(&head.id) {
                return Err(anyhow!(
                    "the commit was already pushed to {}",
                    branch.name().shorten()
                ));
            }
        }
        parent_of(&head)?;
        Ok(head)
    }

    /// Moves the current branch from `head` to its parent, which is returned.
    fn move_to_parent(
        &self,
        repo: &gix::Repository,
        head: &gix::Commit<'_>,
    ) -> Result<gix::ObjectId> {
        let parent = parent_of(head)?;
        let reference = repo
            .head_name()?
            .map(|name| name.as_bstr().to_string())
            .unwrap_or_else(|| "HEAD".to_string());
        repo.reference(
            reference.as_str(),
            parent,
            gix::refs::transaction::PreviousValue::MustExistAndMatch(gix::refs::Target::Object(
                head.id,
            )),
            "reset: moving to HEAD~1",
        )?;
        Ok(parent)
    }

    pub fn is_ignored(&self, path: &Path) -> Result<bool> {
        let repo = self.open()?;
        let worktree = repo
            .worktree()
            .ok_or_else(|| anyhow!("the repository has no worktree"))?;
        let relative = self.relative_path(path);
        let index = repo.index_or_empty()?;
        if index.entry_by_path(relative.as_bytes().as_bstr()).is_some() {
            return Ok(false);
        }
        let mut excludes = worktree.excludes(None)?;
        let full_path = self.root.join(&relative);
        let mode = full_path.is_dir().then_some(gix::index::entry::Mode::DIR);
        let platform = excludes.at_entry(Path::new(&relative), mode)?;
        Ok(platform.is_excluded())
    }
}

/// The parent that undoing the commit goes back to.
fn parent_of(commit: &gix::Commit<'_>) -> Result<gix::ObjectId> {
    let mut parents = commit.parent_ids();
    let parent = parents
        .next()
        .ok_or_else(|| anyhow!("the latest commit has no parent to reset to"))?;
    if parents.next().is_some() {
        return Err(anyhow!("the latest commit is a merge"));
    }
    Ok(parent.detach())
}

fn worktree_content(
    pipeline: &mut gix::filter::Pipeline<'_>,
    root: &Path,
    rela_path: &BStr,
    index: &gix::index::State,
) -> Result<Vec<u8>> {
    use gix::filter::plumbing::pipeline::convert::ToGitOutcome;

    let relative = PathBuf::from(rela_path.to_str_lossy().as_ref());
    let full_path = root.join(&relative);
    let metadata = std::fs::symlink_metadata(&full_path)?;
    if metadata.is_symlink() {
        let target = std::fs::read_link(&full_path)?;
        return Ok(target.to_string_lossy().replace('\\', "/").into_bytes());
    }
    let file = std::fs::File::open(&full_path)
        .with_context(|| format!("failed to read {}", full_path.display()))?;
    let mut content = Vec::new();
    match pipeline.convert_to_git(file, &relative, index)? {
        ToGitOutcome::Unchanged(mut file) => {
            file.read_to_end(&mut content)?;
        }
        ToGitOutcome::Buffer(buffer) => content.extend_from_slice(buffer),
        ToGitOutcome::Process(mut read) => {
            read.read_to_end(&mut content)?;
        }
    }
    Ok(content)
}

fn unified_diff(path: &str, old: &[u8], new: &[u8], removed: bool) -> String {
    let mut output = format!("diff --git a/{path} b/{path}\n");
    if removed {
        output.push_str("deleted file\n");
    }
    if old.contains(&0) || new.contains(&0) {
        output.push_str(&format!("Binary files a/{path} and b/{path} differ\n"));
        return output;
    }
    let old = String::from_utf8_lossy(old);
    let new = String::from_utf8_lossy(new);
    let new_header = if removed {
        "/dev/null".to_string()
    } else {
        format!("b/{path}")
    };
    output.push_str(
        &similar::TextDiff::from_lines(old.as_ref(), new.as_ref())
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{path}"), &new_header)
            .to_string(),
    );
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn init_repo(root: &Path) -> GitRepo {
        gix::init(root).unwrap();
        let config = root.join(".git").join("config");
        let mut content = fs::read_to_string(&config).unwrap();
        content.push_str("[user]\n\tname = Persuador Test\n\temail = persuader@example.invalid\n");
        fs::write(&config, content).unwrap();
        GitRepo::discover(root).unwrap()
    }

    fn blob_at(repo: &gix::Repository, tree: gix::ObjectId, path: &str) -> String {
        let tree = repo.find_tree(tree).unwrap();
        let entry = tree.lookup_entry_by_path(path).unwrap().unwrap();
        String::from_utf8(repo.find_blob(entry.object_id()).unwrap().data.clone()).unwrap()
    }

    #[test]
    fn a_repository_without_a_user_gets_a_name() {
        let temp = tempfile::tempdir().unwrap();
        gix::init(temp.path()).unwrap();
        // Without the config of the user who runs the tests.
        let isolated = gix::open::Options::isolated();
        let mut repo = gix::open_opts(temp.path(), isolated).unwrap();
        assert!(repo.committer().is_none());
        ensure_identity(&mut repo).unwrap();
        assert_eq!(repo.committer().unwrap().unwrap().name, FALLBACK_NAME);
        assert!(repo.author().is_some());
    }

    #[test]
    fn a_linked_worktree_commits_to_its_own_branch() {
        let temp = tempfile::tempdir().unwrap();
        let (main, task) = (temp.path().join("main"), temp.path().join("task"));
        let repo = init_repo(&main);
        fs::write(main.join("a.txt"), "before\n").unwrap();
        let initial = repo
            .commit(&[main.join("a.txt")], "initial")
            .unwrap()
            .unwrap();
        let output = Command::new("git")
            .args(["worktree", "add", "-q", "-b", "task"])
            .arg(&task)
            .current_dir(&main)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let linked = GitRepo::discover(&task).unwrap();
        fs::write(task.join("a.txt"), "after\n").unwrap();
        let commit = linked
            .commit(&[linked.root.join("a.txt")], "persuader: change")
            .unwrap()
            .unwrap();
        assert_eq!(linked.last_commit().unwrap(), commit);
        assert_eq!(repo.last_commit().unwrap(), initial);
        assert!(repo.dirty_files().unwrap().is_empty());
        assert!(linked.dirty_files().unwrap().is_empty());

        linked
            .undo_commit(&commit, &[linked.root.join("a.txt")])
            .unwrap();
        assert_eq!(linked.last_commit().unwrap(), initial);
    }

    #[test]
    fn commits_only_requested_paths_and_preserves_other_staged_changes() {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(temp.path());
        fs::write(temp.path().join("edited.txt"), "before\n").unwrap();
        fs::write(temp.path().join("staged.txt"), "before\n").unwrap();
        let initial = repo
            .commit(
                &[
                    temp.path().join("edited.txt"),
                    temp.path().join("staged.txt"),
                ],
                "initial",
            )
            .unwrap()
            .unwrap();

        fs::write(temp.path().join("edited.txt"), "after\n").unwrap();
        fs::write(temp.path().join("staged.txt"), "staged change\n").unwrap();
        repo.stage(&repo.open().unwrap(), &["staged.txt".to_string()])
            .unwrap();
        let commit = repo
            .commit(
                &[temp.path().join("edited.txt")],
                "Persuader: Update edited file",
            )
            .unwrap()
            .unwrap();
        assert_ne!(commit, initial);

        let git = repo.open().unwrap();
        let head_tree = git.head_tree_id().unwrap().detach();
        assert_eq!(blob_at(&git, head_tree, "edited.txt"), "after\n");
        assert_eq!(blob_at(&git, head_tree, "staged.txt"), "before\n");
        let index = git.index_or_empty().unwrap();
        let staged = index
            .entry_by_path("staged.txt".as_bytes().as_bstr())
            .unwrap();
        assert_eq!(
            git.find_blob(staged.id).unwrap().data.as_slice(),
            b"staged change\n"
        );
        assert_eq!(
            repo.dirty_files().unwrap(),
            vec![PathBuf::from("staged.txt")]
        );
        assert_eq!(repo.last_commit().unwrap(), commit);

        repo.undo_last_persuader_commit().unwrap();
        assert_eq!(repo.last_commit().unwrap(), initial);
        assert!(repo.undo_last_persuader_commit().is_err());
    }

    #[test]
    fn a_new_file_and_a_known_one_are_committed_together() {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(temp.path());
        let [new, known] = ["a.txt", "b.txt"].map(|name| temp.path().join(name));
        fs::write(&known, "one\n").unwrap();
        repo.commit(std::slice::from_ref(&known), "initial")
            .unwrap();
        fs::write(&new, "new\n").unwrap();
        fs::write(&known, "two\n").unwrap();
        repo.commit(&[new, known], "both").unwrap();
        assert!(repo.dirty_files().unwrap().is_empty());
        assert_eq!(repo.tracked_files().unwrap().len(), 2);
    }

    #[test]
    fn lists_tracked_files_diffs_and_ignores() {
        let temp = tempfile::tempdir().unwrap();
        let repo = init_repo(temp.path());
        fs::create_dir(temp.path().join("src")).unwrap();
        fs::write(temp.path().join("src").join("lib.rs"), "one\ntwo\n").unwrap();
        fs::write(temp.path().join(".gitignore"), "*.log\n").unwrap();
        repo.commit(
            &[
                temp.path().join("src/lib.rs"),
                temp.path().join(".gitignore"),
            ],
            "initial",
        )
        .unwrap();
        assert_eq!(
            repo.tracked_files().unwrap(),
            vec![PathBuf::from(".gitignore"), PathBuf::from("src/lib.rs")]
        );
        assert!(repo.diff().unwrap().is_empty());

        fs::write(temp.path().join("src").join("lib.rs"), "one\nthree\n").unwrap();
        fs::write(temp.path().join("debug.log"), "log\n").unwrap();
        fs::write(temp.path().join("new.txt"), "new\n").unwrap();
        let diff = repo.diff().unwrap();
        assert!(diff.contains("--- a/src/lib.rs"), "{diff}");
        assert!(diff.contains("-two\n+three\n"), "{diff}");
        assert!(!diff.contains("new.txt"), "{diff}");

        let mut dirty = repo.dirty_files().unwrap();
        dirty.sort();
        assert_eq!(
            dirty,
            vec![PathBuf::from("new.txt"), PathBuf::from("src/lib.rs")]
        );
        assert!(repo.is_ignored(&temp.path().join("debug.log")).unwrap());
        assert!(!repo.is_ignored(&temp.path().join("new.txt")).unwrap());
        assert!(
            repo.commit(&[temp.path().join("debug.log")], "Persuador: noop")
                .is_ok()
        );
        assert!(repo.commit(&[], "Persuador: nothing").unwrap().is_none());
    }
}
