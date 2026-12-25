//! Tasks that work in a Git worktree of their own, so that several agents can
//! change the same project at the same time.
//!
//! The worktrees are in `worktrees/` of persuader's state directory, one folder
//! per project, each with a branch `persuader/<name>`. Git itself keeps the
//! list of them. The description of the branch holds the title of the task and,
//! after an empty line, what its agent is to do.
//!
//! Removing a worktree deletes files for good. [`remove`] therefore does
//! that only with the token of the [`State`] the user has seen, and refuses
//! when anything has changed since. Commits are never lost: a branch is deleted
//! only when Git considers it merged.
//!
//! gix cannot create or remove worktrees, so this needs the `git` executable.

use crate::agent::AgentState;
use crate::terminal::Terminals;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

const BRANCH_PREFIX: &str = "persuader/";
/// Longest name of a worktree; paths on Windows are limited.
const MAX_NAME: usize = 40;
/// Files named in a [`State`].
const MAX_FILES: usize = 20;
/// Longest description, in bytes: Git gets it as an argument, which Windows limits.
const MAX_DESCRIPTION: usize = 12_000;
/// Longest title made from a description, in characters.
const MAX_TITLE: usize = 80;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    /// The root of the worktree; it identifies the task.
    pub path: PathBuf,
    /// The folder in it that matches the project.
    folder: PathBuf,
    title: String,
    /// What the agent is to do; `None` for tasks that only have a title.
    description: Option<String>,
    /// `None` when no branch is checked out.
    branch: Option<String>,
}

/// The worktrees of a project.
#[derive(Debug, Serialize)]
pub struct Overview {
    /// Why it can have none.
    problem: Option<String>,
    worktrees: Vec<Worktree>,
}

/// What a worktree holds that the project does not have.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    branch: Option<String>,
    /// The branch of the project folder, which a merge changes.
    target: Option<String>,
    /// Commits that are not in the project folder's branch.
    commits: usize,
    /// Commits that no branch or tag has, so removing would lose them.
    loose_commits: usize,
    /// Files with changes that are not committed, at most `MAX_FILES`.
    files: Vec<String>,
    file_count: usize,
    /// Files and folders Git ignores, at most `MAX_FILES`.
    ignored: Vec<String>,
    ignored_count: usize,
    /// Stands for all of this; [`remove`] asks for it.
    token: String,
}

/// Runs git in `dir` and returns its output.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    command
        // Build output of a project easily exceeds the limit of Windows.
        .args(["-c", "core.longpaths=true"])
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("LC_ALL", "C");
    // They would lead to another repository.
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        command.env_remove(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            anyhow!("`git` was not found; install Git to work with worktrees")
        }
        _ => anyhow!("could not run git: {error}"),
    })?;
    if !output.status.success() {
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
        let mut reason = text(&output.stderr);
        if reason.is_empty() {
            reason = text(&output.stdout);
        }
        bail!("git {}: {reason}", args.first().unwrap_or(&""));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_line(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(git(dir, args)?.trim().to_string())
}

/// FNV-1a: stable across versions, which the names of folders depend on.
fn hash(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A name for a branch and a folder on every system.
fn slug(title: &str) -> String {
    let mut slug = String::new();
    for c in title.to_lowercase().chars() {
        match c {
            'ä' => slug.push_str("ae"),
            'ö' => slug.push_str("oe"),
            'ü' => slug.push_str("ue"),
            'ß' => slug.push_str("ss"),
            c if c.is_ascii_alphanumeric() => slug.push(c),
            _ if !slug.is_empty() && !slug.ends_with('-') => slug.push('-'),
            _ => {}
        }
        if slug.len() >= MAX_NAME {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    // Windows reserves con, nul, com1 and the like.
    if slug.len() < 5 {
        return format!("task-{slug}").trim_end_matches('-').to_string();
    }
    slug.to_string()
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// The folder for the worktrees of `project`.
fn home(base: &Path, project: &Path) -> PathBuf {
    let full = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    let name = full.file_name().unwrap_or_default().to_string_lossy();
    let key = hash(full.to_string_lossy().bytes()) as u32;
    base.join(format!("{}-{key:08x}", slug(&name)))
}

/// Where the project is inside of its repository; empty for the root.
fn prefix(project: &Path) -> Result<String> {
    git_line(project, &["rev-parse", "--show-prefix"])
}

/// The title and the description of the task in the worktree at `path`.
fn task_of(project: &Path, branch: Option<&str>, path: &Path) -> (String, Option<String>) {
    let described = branch.and_then(|branch| {
        git_line(
            project,
            &["config", &format!("branch.{branch}.description")],
        )
        .ok()
    });
    let Some(text) = described.filter(|text| !text.is_empty()) else {
        let name = path.file_name().unwrap_or_default();
        return (name.to_string_lossy().into_owned(), None);
    };
    match text.split_once('\n') {
        Some((title, description)) => {
            let description = description.trim();
            let description = (!description.is_empty()).then(|| description.to_string());
            (title.trim().to_string(), description)
        }
        None => (text, None),
    }
}

/// The first line of the description that says something, shortened at a word.
fn title_from(description: &str) -> String {
    let line = description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty());
    let line = one_line(line.unwrap_or_default());
    if line.chars().count() <= MAX_TITLE {
        return line;
    }
    let cut: String = line.chars().take(MAX_TITLE).collect();
    let end = cut.rfind(' ').unwrap_or(cut.len());
    format!("{}…", &cut[..end])
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn list(base: &Path, project: &Path) -> Result<Vec<Worktree>> {
    let home = home(base, project);
    let prefix = prefix(project)?;
    let text = git(project, &["worktree", "list", "--porcelain"])?;
    let mut worktrees = Vec::new();
    for block in text.replace("\r\n", "\n").split("\n\n") {
        let value = |key: &str| block.lines().find_map(|line| line.strip_prefix(key));
        let Some(path) = value("worktree ").map(PathBuf::from) else {
            continue;
        };
        let ours = path.parent().is_some_and(|parent| same_path(parent, &home));
        // A folder that was deleted by hand stays in Git's list for a while.
        if !ours || !path.is_dir() {
            continue;
        }
        // Git may write the same path in another way.
        let path = home.join(path.file_name().unwrap_or_default());
        let branch = value("branch ").map(|name| name.trim_start_matches("refs/heads/"));
        let (title, description) = task_of(project, branch, &path);
        worktrees.push(Worktree {
            folder: folder_in(&path, &prefix),
            title,
            description,
            branch: branch.map(str::to_string),
            path,
        });
    }
    Ok(worktrees)
}

fn folder_in(path: &Path, prefix: &str) -> PathBuf {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        path.to_path_buf()
    } else {
        path.join(prefix)
    }
}

/// The worktree of `project` at `path`. Everything below works only on the
/// worktrees made here, whatever path the page sends.
fn find(base: &Path, project: &Path, path: &Path) -> Result<Worktree> {
    list(base, project)?
        .into_iter()
        .find(|worktree| worktree.path == path)
        .ok_or_else(|| anyhow!("{} is no worktree of this project", path.display()))
}

/// Without a title the description gives one.
fn create(base: &Path, project: &Path, title: &str, description: &str) -> Result<Worktree> {
    let description = description.replace("\r\n", "\n").trim().to_string();
    ensure!(
        description.len() <= MAX_DESCRIPTION,
        "the description is too long; put the details into a file of the project"
    );
    let title = match one_line(title) {
        title if title.is_empty() => title_from(&description),
        title => title,
    };
    ensure!(!title.is_empty(), "describe the task or enter a name");
    // They cannot be passed to Git.
    ensure!(
        !title.contains('\0') && !description.contains('\0'),
        "the description has characters that are not text"
    );
    let prefix = prefix(project)?;
    git(project, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .map_err(|_| anyhow!("the repository has no commit yet, which a worktree starts from"))?;
    let home = home(base, project);
    fs::create_dir_all(&home).with_context(|| format!("could not create {}", home.display()))?;
    let slug = slug(&title);
    let (path, branch) = (1..1000)
        .map(|number| match number {
            1 => slug.clone(),
            _ => format!("{slug}-{number}"),
        })
        .map(|name| (home.join(&name), format!("{BRANCH_PREFIX}{name}")))
        .find(|(path, branch)| {
            let reference = format!("refs/heads/{branch}");
            !path.exists()
                && git(project, &["show-ref", "--verify", "--quiet", &reference]).is_err()
        })
        .ok_or_else(|| anyhow!("there are too many tasks with this name"))?;
    let target = path.to_string_lossy();
    // The agent never pushes, and `git push` should ask for the name.
    git(
        project,
        &[
            "worktree",
            "add",
            "--no-track",
            "-b",
            &branch,
            &target,
            "HEAD",
        ],
    )?;
    let folder = folder_in(&path, &prefix);
    if !folder.is_dir() {
        // Nobody has worked in it yet.
        let _ = git(project, &["worktree", "remove", &target]);
        let _ = git(project, &["branch", "-d", &branch]);
        bail!("the project folder is not in the last commit, so a worktree would not have it");
    }
    let text = format!("{title}\n\n{description}");
    git(
        project,
        &[
            "config",
            &format!("branch.{branch}.description"),
            text.trim_end(),
        ],
    )?;
    Ok(Worktree {
        path,
        folder,
        title,
        description: (!description.is_empty()).then_some(description),
        branch: Some(branch),
    })
}

fn current_branch(dir: &Path) -> Option<String> {
    git_line(dir, &["symbolic-ref", "--short", "--quiet", "HEAD"]).ok()
}

fn count(dir: &Path, args: &[&str]) -> Result<usize> {
    let args = [&["rev-list", "--count"], args].concat();
    Ok(git_line(dir, &args)?.parse()?)
}

fn state(project: &Path, worktree: &Worktree) -> Result<State> {
    let path = &worktree.path;
    let status = git(
        path,
        &[
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
            "--ignore-submodules=none",
            "--no-renames",
        ],
    )?;
    let head = git_line(path, &["rev-parse", "HEAD"])?;
    let mut seen = format!("{head}\0{status}").into_bytes();
    let (mut files, mut ignored) = (Vec::new(), Vec::new());
    for entry in status.split('\0').filter(|entry| entry.len() > 3) {
        let (kind, name) = (&entry[..2], &entry[3..]);
        if kind == "!!" {
            ignored.push(name.to_string());
            continue;
        }
        files.push(name.to_string());
        // A file that changed again looks the same in the status.
        if let Ok(data) = path.join(name).symlink_metadata() {
            let time = data
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .unwrap_or_default();
            seen.extend(format!("{} {}\0", data.len(), time.as_nanos()).into_bytes());
        }
    }
    let project_head = git_line(project, &["rev-parse", "HEAD"])?;
    let (file_count, ignored_count) = (files.len(), ignored.len());
    files.truncate(MAX_FILES);
    ignored.truncate(MAX_FILES);
    Ok(State {
        branch: worktree.branch.clone(),
        target: current_branch(project),
        commits: count(path, &["HEAD", &format!("^{project_head}")])?,
        // Without a branch only the worktree knows them.
        loose_commits: match worktree.branch {
            Some(_) => 0,
            None => count(
                path,
                &["HEAD", "--not", "--branches", "--tags", "--remotes"],
            )?,
        },
        files,
        file_count,
        ignored,
        ignored_count,
        token: format!("{:016x}", hash(seen)),
    })
}

/// Deletes the worktree if it is still as in the [`State`] with this token.
/// Returns the branch if it stays because it has commits of its own.
fn remove(project: &Path, worktree: &Worktree, token: &str) -> Result<Option<String>> {
    let path = &worktree.path;
    let state = state(project, worktree)?;
    ensure!(
        state.token == token,
        "the files of the task have changed meanwhile; look at them again"
    );
    // Their repositories are inside of the worktree's one and would go, too.
    let git_dir = git_line(path, &["rev-parse", "--absolute-git-dir"])?;
    ensure!(
        !Path::new(&git_dir).join("modules").exists(),
        "the worktree has submodules, which may hold commits of their own; remove it with Git"
    );
    let target = path.to_string_lossy();
    let mut args = vec!["worktree", "remove"];
    // Without it Git checks once more that nothing is lost.
    if state.file_count > 0 {
        args.push("--force");
    }
    args.push(&target);
    git(project, &args)?;
    Ok(worktree
        .branch
        .clone()
        .filter(|branch| match branch.strip_prefix(BRANCH_PREFIX) {
            // `-d` refuses to delete what is not merged.
            Some(_) => git(project, &["branch", "-d", branch]).is_err(),
            None => true,
        }))
}

/// Merges the commits of the worktree into the branch of the project folder;
/// returns how many. A merge with conflicts is taken back.
fn merge(project: &Path, worktree: &Worktree) -> Result<usize> {
    let state = state(project, worktree)?;
    let branch = worktree
        .branch
        .as_deref()
        .context("the worktree is on no branch")?;
    let target = state
        .target
        .as_deref()
        .context("the project folder is on no branch")?;
    ensure!(
        state.file_count == 0,
        "the task has changes that are not committed; commit them first, for example with /commit"
    );
    if state.commits == 0 {
        return Ok(0);
    }
    // Aborting must only ever take back the merge started here.
    for (name, what) in [
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ] {
        ensure!(
            git(project, &["rev-parse", "--verify", "--quiet", name]).is_err(),
            "a {what} is in progress in the project folder; finish it first"
        );
    }
    let changed = git(project, &["status", "--porcelain", "--untracked-files=no"])?;
    ensure!(
        changed.is_empty(),
        "the project folder has changes that are not committed; commit or stash them first"
    );
    let message = format!("Merge task '{}' into {target}", worktree.title);
    let Err(error) = git(project, &["merge", "--no-edit", "-m", &message, branch]) else {
        return Ok(state.commits);
    };
    let conflicts = git(project, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    if git(project, &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"]).is_ok() {
        git(project, &["merge", "--abort"])
            .context("the merge failed and could not be taken back")?;
    }
    if conflicts.trim().is_empty() {
        return Err(error);
    }
    let files: Vec<&str> = conflicts.lines().collect();
    bail!(
        "{target} was changed in the same places: {}. Nothing was merged. Merge {target} into the \
         task first, for example by asking its agent to",
        files.join(", ")
    )
}

fn base() -> Result<PathBuf> {
    let state = persuader_config::state_dir().context("could not find the home directory")?;
    Ok(state.join("worktrees"))
}

/// Runs `work`, which waits for git, off the threads that serve the window.
async fn run<T: Send + 'static>(
    project: PathBuf,
    work: impl FnOnce(&Path, &Path) -> Result<T> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || {
        crate::config::ensure_project(&project)?;
        work(&base()?, &project)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| format!("{error:#}"))
}

/// The worktree of a Kanban board: the one at `path`, or a new one with this title.
pub fn for_board(project: &Path, path: Option<&str>, title: &str) -> Result<Worktree> {
    let base = base()?;
    if let Some(path) = path
        && let Ok(worktree) = find(&base, project, Path::new(path))
    {
        return Ok(worktree);
    }
    create(&base, project, title, "")
}

#[tauri::command]
pub async fn list_worktrees(project: PathBuf) -> Result<Overview, String> {
    run(project, |base, project| {
        let inside = git_line(project, &["rev-parse", "--is-inside-work-tree"]);
        Ok(match inside.and_then(|_| list(base, project)) {
            Ok(worktrees) => Overview {
                problem: None,
                worktrees,
            },
            Err(error) => Overview {
                problem: Some(format!("{error:#}")),
                worktrees: Vec::new(),
            },
        })
    })
    .await
}

#[tauri::command]
pub async fn create_worktree(
    project: PathBuf,
    title: String,
    description: String,
) -> Result<Worktree, String> {
    run(project, move |base, project| {
        create(base, project, &title, &description)
    })
    .await
}

#[tauri::command]
pub async fn worktree_state(project: PathBuf, path: PathBuf) -> Result<State, String> {
    run(project, move |base, project| {
        state(project, &find(base, project, &path)?)
    })
    .await
}

/// Needs the token of the state the user agreed to lose.
#[tauri::command]
pub async fn remove_worktree(
    agents: tauri::State<'_, AgentState>,
    terminals: tauri::State<'_, Terminals>,
    project: PathBuf,
    path: PathBuf,
    token: String,
) -> Result<Option<String>, String> {
    if agents.works_in(&path).await {
        return Err("an agent still works in the worktree; stop it first".to_string());
    }
    if terminals.works_in(&path) {
        return Err("a terminal is still open in the worktree; close it first".to_string());
    }
    run(project, move |base, project| {
        remove(project, &find(base, project, &path)?, &token)
    })
    .await
}

#[tauri::command]
pub async fn merge_worktree(project: PathBuf, path: PathBuf) -> Result<usize, String> {
    run(project, move |base, project| {
        merge(project, &find(base, project, &path)?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Setup {
        _temp: tempfile::TempDir,
        base: PathBuf,
        project: PathBuf,
    }

    /// A repository with one commit and a folder for its worktrees.
    fn setup() -> Setup {
        let temp = tempfile::tempdir().unwrap();
        let (base, project) = (temp.path().join("state"), temp.path().join("Shop"));
        fs::create_dir_all(project.join("app")).unwrap();
        git(&project, &["init", "-q", "-b", "main"]).unwrap();
        for (key, value) in [("name", "Test"), ("email", "test@example.invalid")] {
            git(&project, &["config", &format!("user.{key}"), value]).unwrap();
        }
        git(&project, &["config", "commit.gpgsign", "false"]).unwrap();
        // Git for Windows would change the line endings.
        git(&project, &["config", "core.autocrlf", "false"]).unwrap();
        fs::write(project.join("app/a.txt"), "one\n").unwrap();
        fs::write(project.join(".gitignore"), "build/\n").unwrap();
        commit(&project, "initial");
        Setup {
            _temp: temp,
            base,
            project,
        }
    }

    fn commit(dir: &Path, message: &str) {
        git(dir, &["add", "-A"]).unwrap();
        git(dir, &["commit", "-q", "-m", message]).unwrap();
    }

    #[test]
    fn worktrees_are_created_listed_and_removed_with_their_branch() {
        let Setup { base, project, .. } = &setup();
        let first = create(base, project, "  Größe\n ändern! ", "").unwrap();
        assert_eq!(first.title, "Größe ändern!");
        assert_eq!(first.branch.as_deref(), Some("persuader/groesse-aendern"));
        assert!(first.folder.join("app/a.txt").is_file());
        let second = create(base, project, "Größe ändern", "").unwrap();
        assert!(second.path.ends_with("groesse-aendern-2"));
        assert_eq!(list(base, project).unwrap(), [first.clone(), second]);
        // The user's own worktrees are none of the app's business.
        let own = project.with_file_name("own");
        let target = own.to_string_lossy();
        git(project, &["worktree", "add", "-q", "--detach", &target]).unwrap();
        assert_eq!(list(base, project).unwrap().len(), 2);
        assert!(find(base, project, &own).is_err());

        let seen = state(project, &first).unwrap();
        assert_eq!((seen.commits, seen.file_count), (0, 0));
        assert_eq!(remove(project, &first, &seen.token).unwrap(), None);
        assert!(!first.path.exists());
        assert!(
            git(
                project,
                &["rev-parse", "--verify", "persuader/groesse-aendern"]
            )
            .is_err()
        );
        assert_eq!(list(base, project).unwrap().len(), 1);
    }

    #[test]
    fn the_description_of_a_task_is_kept() {
        let Setup { base, project, .. } = &setup();
        let text = "Add an \"export\" button.\r\n\r\n- as CSV; # not Excel\n- größer\\n";
        let task = create(base, project, "", text).unwrap();
        assert_eq!(task.title, "Add an \"export\" button.");
        let description = "Add an \"export\" button.\n\n- as CSV; # not Excel\n- größer\\n";
        assert_eq!(task.description.as_deref(), Some(description));
        let named = create(base, project, "Export", "Add a button").unwrap();
        assert_eq!(named.title, "Export");
        // Tasks of older versions only have a title.
        let old = create(base, project, "Old", "").unwrap();
        assert_eq!(old.description, None);
        assert_eq!(list(base, project).unwrap(), [task, named, old]);

        assert!(create(base, project, " ", "\n").is_err());
        assert!(create(base, project, "", &"x".repeat(MAX_DESCRIPTION + 1)).is_err());
        assert_eq!(list(base, project).unwrap().len(), 3);
        let title = title_from(&"größer ".repeat(30));
        assert!(title.ends_with("größer…") && title.chars().count() <= MAX_TITLE);
    }

    #[test]
    fn uncommitted_work_is_removed_only_as_the_user_has_seen_it() {
        let Setup { base, project, .. } = &setup();
        let task = create(base, project, "Lose nothing", "").unwrap();
        let clean = state(project, &task).unwrap();
        fs::write(task.path.join("new.txt"), "draft").unwrap();
        fs::create_dir(task.path.join("build")).unwrap();
        fs::write(task.path.join("build/out"), "x").unwrap();
        assert!(remove(project, &task, &clean.token).is_err());

        let seen = state(project, &task).unwrap();
        assert_eq!(seen.files, ["new.txt"]);
        assert_eq!(seen.ignored, ["build/"]);
        // The same file, changed once more.
        fs::write(task.path.join("new.txt"), "a longer draft").unwrap();
        let error = remove(project, &task, &seen.token).unwrap_err();
        assert!(error.to_string().contains("changed meanwhile"), "{error}");
        assert!(task.path.join("new.txt").is_file());

        let seen = state(project, &task).unwrap();
        remove(project, &task, &seen.token).unwrap();
        assert!(!task.path.exists());
    }

    #[test]
    fn commits_survive_the_worktree() {
        let Setup { base, project, .. } = &setup();
        let mut task = create(base, project, "Keep the branch", "").unwrap();
        fs::write(task.path.join("new.txt"), "x").unwrap();
        commit(&task.path, "work");
        let branch = task.branch.clone().unwrap();
        let seen = state(project, &task).unwrap();
        assert_eq!((seen.commits, seen.loose_commits), (1, 0));
        assert_eq!(remove(project, &task, &seen.token).unwrap(), Some(branch));

        // Without a branch the commits would be gone, which the state says.
        task = create(base, project, "Detached", "").unwrap();
        git(&task.path, &["checkout", "-q", "--detach"]).unwrap();
        fs::write(task.path.join("new.txt"), "x").unwrap();
        commit(&task.path, "loose");
        let task = find(base, project, &task.path).unwrap();
        assert_eq!(task.branch, None);
        assert_eq!(state(project, &task).unwrap().loose_commits, 1);
    }

    #[test]
    fn a_merge_takes_the_commits_over_or_leaves_everything_as_it_was() {
        let Setup { base, project, .. } = &setup();
        let task = create(base, project, "Merge me", "").unwrap();
        assert_eq!(merge(project, &task).unwrap(), 0);
        fs::write(task.path.join("app/a.txt"), "two\n").unwrap();
        let error = merge(project, &task).unwrap_err().to_string();
        assert!(error.contains("not committed"), "{error}");
        commit(&task.path, "work");

        // Changes of the user are never mixed in.
        fs::write(project.join("app/a.txt"), "mine\n").unwrap();
        assert!(merge(project, &task).is_err());
        assert_eq!(
            fs::read_to_string(project.join("app/a.txt")).unwrap(),
            "mine\n"
        );
        commit(project, "conflict");
        let error = merge(project, &task).unwrap_err().to_string();
        assert!(error.contains("app/a.txt"), "{error}");
        assert_eq!(git(project, &["status", "--porcelain"]).unwrap(), "");
        assert_eq!(
            fs::read_to_string(project.join("app/a.txt")).unwrap(),
            "mine\n"
        );

        git(project, &["reset", "-q", "--hard", "HEAD~1"]).unwrap();
        assert_eq!(merge(project, &task).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(project.join("app/a.txt")).unwrap(),
            "two\n"
        );
        assert_eq!(state(project, &task).unwrap().commits, 0);
    }

    #[test]
    fn a_project_below_the_root_keeps_its_place() {
        let Setup { base, project, .. } = &setup();
        let app = project.join("app");
        let task = create(base, &app, "Part", "").unwrap();
        assert_eq!(task.folder, task.path.join("app"));
        assert_eq!(list(base, &app).unwrap(), [task]);
        assert!(list(base, project).unwrap().is_empty());
        fs::create_dir(project.join("fresh")).unwrap();
        let error = create(base, &project.join("fresh"), "x", "").unwrap_err();
        assert!(error.to_string().contains("last commit"), "{error}");
        assert!(list(base, &project.join("fresh")).unwrap().is_empty());
    }

    #[test]
    fn names_work_on_every_system() {
        assert_eq!(slug("Fix: Safari/Export?"), "fix-safari-export");
        assert_eq!(slug("con"), "task-con");
        assert_eq!(slug("日本"), "task");
        assert!(slug(&"long ".repeat(30)).len() <= MAX_NAME + 1);
        // Existing folders are found again only if this never changes.
        assert_eq!(hash(*b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
