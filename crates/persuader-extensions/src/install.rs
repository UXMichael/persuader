//! Installs extensions from the catalog, a folder or a Git repository, and
//! removes them. Installing only copies files: nothing of an extension runs or
//! has any effect before the user allows it.

use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Extension, Extensions, MANIFEST, Scope, catalog, files_of, key_of};

/// Installs the extension `source` into `target`, the folder of all extensions
/// of a `scope`, and returns it. `source` is a name in the catalog, a folder,
/// or the address of a Git repository, on request with a folder in it
/// (`https://example.com/tools.git#extensions/kit`). A relative folder is one of
/// `base`.
pub fn install(source: &str, base: &Path, target: &Path, scope: Scope) -> Result<Extension> {
    let source = source.trim();
    if source.is_empty() {
        bail!("name an extension of the catalog, a folder or the address of a Git repository");
    }
    fs::create_dir_all(target).with_context(|| format!("could not create {}", target.display()))?;
    let staging = Staging::new(target)?;
    let folder = staging.0.join("extension");
    if let Some(files) = catalog::files(source) {
        for (path, text) in files {
            let path = folder.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, text).with_context(|| format!("could not write {}", path.display()))?;
        }
    } else if is_address(source) {
        let (address, inside) = source.split_once('#').unwrap_or((source, ""));
        let clone = staging.0.join("clone");
        git_clone(address, &clone)?;
        // The history is not part of the extension.
        remove_all(&clone.join(".git"))?;
        copy(&inside_of(&clone, inside)?, &folder)?;
    } else {
        let path = base.join(source);
        if !path.is_dir() {
            bail!(
                "`{source}` is neither in the catalog nor a folder nor the address of a Git repository"
            );
        }
        copy(&path, &folder)?;
    }

    let extension = Extension::read(&folder, scope)?;
    let destination = target.join(extension.name());
    if destination.exists() {
        bail!(
            "the extension `{}` is already installed; remove it first",
            extension.name()
        );
    }
    fs::rename(&folder, &destination)
        .with_context(|| format!("could not write {}", destination.display()))?;
    Ok(Extension {
        dir: destination,
        ..extension
    })
}

/// Deletes the files of `extension` and forgets the choice about it.
pub fn remove(all: &Extensions, extension: &Extension) -> Result<()> {
    let dir = &extension.dir;
    if !dir.join(MANIFEST).is_file() {
        bail!("{} is not an extension", dir.display());
    }
    let key = key_of(dir);
    remove_all(dir)?;
    all.store(|choices| {
        choices.remove(&key);
    })
}

fn is_address(source: &str) -> bool {
    ["https://", "ssh://", "file://", "git@"]
        .iter()
        .any(|start| source.starts_with(start))
}

/// A folder next to the extensions, so that the finished one only has to be
/// renamed. It goes away with this value.
struct Staging(PathBuf);

impl Staging {
    fn new(target: &Path) -> Result<Self> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let name = format!(
            ".installing-{}-{}",
            std::process::id(),
            now.map_or(0, |now| now.as_nanos())
        );
        let dir = target.join(name);
        fs::create_dir(&dir).with_context(|| format!("could not create {}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = remove_all(&self.0);
    }
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if !from.join(MANIFEST).is_file() {
        bail!("there is no {MANIFEST} in {}", from.display());
    }
    for (relative, path) in files_of(from)? {
        if relative.starts_with(".git/") {
            continue;
        }
        let target = to.join(&relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&path, &target).with_context(|| format!("could not copy {}", path.display()))?;
    }
    Ok(())
}

/// The folder `inside` of a clone.
fn inside_of(clone: &Path, inside: &str) -> Result<PathBuf> {
    let root = clone.canonicalize()?;
    let folder = root
        .join(inside.trim_matches('/'))
        .canonicalize()
        .with_context(|| format!("the repository has no folder `{inside}`"))?;
    if !folder.starts_with(&root) {
        bail!("`{inside}` is not in the repository");
    }
    Ok(folder)
}

fn git_clone(address: &str, target: &Path) -> Result<()> {
    let mut command = Command::new("git");
    command
        .args(["-c", "core.longpaths=true"])
        // A server that stops answering ends the installation.
        .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=30"])
        .args(["clone", "--quiet", "--depth", "1", "--"])
        .arg(address)
        .arg(target)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        // They would lead to another repository.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            anyhow!("`git` was not found; install Git or name a folder")
        }
        _ => anyhow!("could not run git: {error}"),
    })?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        bail!("could not load {address}: {}", reason.trim());
    }
    Ok(())
}

/// Like `remove_dir_all`, also for the read-only files that Git writes, which
/// Windows does not delete.
fn remove_all(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    #[cfg(windows)]
    for (_, path) in files_of(dir).unwrap_or_default() {
        if let Ok(meta) = fs::metadata(&path) {
            let mut permissions = meta.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = fs::set_permissions(&path, permissions);
            }
        }
    }
    fs::remove_dir_all(dir).with_context(|| format!("could not delete {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Choice, State};

    #[test]
    fn installed_removed_and_forgotten() {
        let temp = tempfile::tempdir().unwrap();
        let (target, state) = (temp.path().join("extensions"), temp.path().join("state"));
        let read = || Extensions::read(&[(target.clone(), Scope::User)], Some(&state));
        let install = |source: &str| install(source, temp.path(), &target, Scope::User);

        let review = install(" code-review ").unwrap();
        assert_eq!(review.dir, target.join("code-review"));
        assert_eq!(review.commands, ["review"]);
        // Installed is not allowed.
        let mut all = read();
        assert_eq!(all.find("code-review"), Some(&review));
        assert_eq!(review.state, State::New);
        all.decide(&review, Choice::Allow).unwrap();
        assert_eq!(read().active().count(), 1);
        let error = install("code-review").unwrap_err();
        assert!(error.to_string().contains("already installed"), "{error}");

        remove(&read(), &review).unwrap();
        assert_eq!(read().iter().count(), 0);
        install("code-review").unwrap();
        assert_eq!(read().find("code-review").unwrap().state, State::New);
        // Nothing is left behind.
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
    }

    #[test]
    fn folders_and_repositories_can_be_installed() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("tools");
        let kit = repo.join("extensions/kit");
        fs::create_dir_all(kit.join("commands")).unwrap();
        fs::write(kit.join(MANIFEST), r#"{"name": "kit"}"#).unwrap();
        fs::write(kit.join("commands/go.md"), "Go").unwrap();
        let target = temp.path().join("target");
        let install = |source: &str| install(source, temp.path(), &target, Scope::Project);

        let installed = install("tools/extensions/kit").unwrap();
        assert_eq!((installed.name(), installed.commands.len()), ("kit", 1));
        for (source, expected) in [
            ("tools", "no extension.json"),
            ("missing", "neither in the catalog"),
            ("", "name an extension"),
        ] {
            let error = format!("{:#}", install(source).unwrap_err());
            assert!(error.contains(expected), "{error}");
        }

        let git = |args: &[&str]| {
            let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
            let status = Command::new("git").arg("-C").arg(&repo).args(identity).args(args).output();
            assert!(status.unwrap().status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["-c", "commit.gpgsign=false", "commit", "-qm", "x"]);
        fs::remove_dir_all(target.join("kit")).unwrap();
        let path = repo.to_string_lossy().replace('\\', "/");
        let address = format!("file://{}{path}", if path.starts_with('/') { "" } else { "/" });
        install(&format!("{address}#extensions/kit")).unwrap();
        assert!(target.join("kit/commands/go.md").is_file());
        for source in [format!("{address}#../target/kit"), address.clone(), format!("{address}x")] {
            assert!(install(&source).is_err(), "{source}");
        }
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
    }
}
