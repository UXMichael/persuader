//! Installs extensions from the catalog, a folder, a Git repository or a
//! persuader-server, updates and removes them. Installing only copies files: nothing
//! of an extension runs or has any effect before the user allows it.

use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{
    Extension, Extensions, MANIFEST, Scope, catalog, change_file, files_of, key_of, read_choices,
};

/// Where each extension was installed from, next to the choices.
const SOURCES_FILE: &str = "extension-sources.json";

/// How the address of an extension on a persuader-server begins:
/// `persuader+https://config.example.com/#kit`.
const SERVER: &str = "persuader+";

/// The source of the extension `name` that the server at `url` offers.
pub fn server_source(url: &str, name: &str) -> String {
    format!("{SERVER}{url}#{name}")
}

/// Loads the files of an extension from a persuader-server: its address, the name of
/// the extension and the folder to create. This crate knows no servers and no
/// tokens, so the program that uses it does that.
pub type Load<'a> = &'a dyn Fn(&str, &str, &Path) -> Result<()>;

/// Installs the extension `source` into `target`, the folder of all extensions
/// of a `scope`, and returns it. `source` is a name in the catalog, a folder,
/// or the address of a Git repository, on request with a folder in it
/// (`https://example.com/tools.git#extensions/kit`). A relative folder is one of
/// `base`.
pub fn install(source: &str, base: &Path, target: &Path, scope: Scope) -> Result<Extension> {
    install_with(source, base, target, scope, &|_, _, _| {
        bail!("this program cannot install from a persuader-server")
    })
}

fn install_with(
    source: &str,
    base: &Path,
    target: &Path,
    scope: Scope,
    load: Load,
) -> Result<Extension> {
    let source = source.trim();
    if source.is_empty() {
        bail!("name an extension of the catalog, a folder or the address of a Git repository");
    }
    fs::create_dir_all(target).with_context(|| format!("could not create {}", target.display()))?;
    let staging = Staging::new(target)?;
    let extension = fetch(source, base, &staging, scope, load)?;
    let destination = target.join(extension.name());
    if destination.exists() {
        bail!(
            "the extension `{}` is already installed; remove it first",
            extension.name()
        );
    }
    move_folder(&extension.dir, &destination)?;
    Ok(Extension {
        dir: destination,
        ..extension
    })
}

fn move_folder(from: &Path, to: &Path) -> Result<()> {
    fs::rename(from, to).with_context(|| format!("could not write {}", to.display()))
}

/// Copies the extension `source` into `staging` and reads it there.
fn fetch(
    source: &str,
    base: &Path,
    staging: &Staging,
    scope: Scope,
    load: Load,
) -> Result<Extension> {
    let folder = staging.0.join("extension");
    if let Some(files) = catalog::files(source) {
        for (path, text) in files {
            let path = folder.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, text).with_context(|| format!("could not write {}", path.display()))?;
        }
    } else if let Some(address) = source.strip_prefix(SERVER) {
        let (server, name) = address
            .split_once('#')
            .with_context(|| format!("`{source}` names no extension; add #<name>"))?;
        load(server, name, &folder)?;
        let extension = Extension::read(&folder, scope)?;
        if extension.name() != name {
            bail!("the server sent another extension, `{}`", extension.name());
        }
        return Ok(extension);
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

    Extension::read(&folder, scope)
}

impl Extensions {
    /// Like [`install`], also from a persuader-server with `load`, and remembers where
    /// the extension came from for [`Self::update`].
    pub fn install(
        &self,
        source: &str,
        base: &Path,
        target: &Path,
        scope: Scope,
        load: Load,
    ) -> Result<Extension> {
        let extension = install_with(source, base, target, scope, load)?;
        self.remember(&extension, source, base)?;
        Ok(extension)
    }

    /// Gets `extension` again from where it was installed from, or from `source`.
    /// `None` if nothing has changed. The choice of the user holds for the old files,
    /// so the new ones do nothing before the user has allowed them.
    pub fn update(
        &self,
        extension: &Extension,
        source: Option<&str>,
        base: &Path,
        load: Load,
    ) -> Result<Option<Extension>> {
        let name = extension.name();
        let source = match source {
            Some(source) => source.trim().to_string(),
            None => self.source_of(extension).with_context(|| {
                format!("it is not known where the extension `{name}` came from; name the source")
            })?,
        };
        let target = extension
            .dir
            .parent()
            .context("the extension has no folder")?;
        let staging = Staging::new(target)?;
        let new = fetch(&source, base, &staging, extension.scope, load)?;
        if new.name() != name {
            bail!("`{source}` is another extension, `{}`", new.name());
        }
        // An error here must not leave the user without the extension.
        self.remember(extension, &source, base)?;
        if new.fingerprint == extension.fingerprint && extension.is_unchanged() {
            return Ok(None);
        }
        let old = staging.0.join("old");
        move_folder(&extension.dir, &old).with_context(|| {
            format!("could not replace the extension `{name}`; if one of its programs runs, switch it off first")
        })?;
        if let Err(error) = move_folder(&new.dir, &extension.dir) {
            move_folder(&old, &extension.dir)?;
            return Err(error);
        }
        Ok(Some(Extension {
            dir: extension.dir.clone(),
            ..new
        }))
    }

    fn sources(&self) -> Option<PathBuf> {
        Some(self.choices.as_deref()?.with_file_name(SOURCES_FILE))
    }

    /// Where `extension` was installed from, if that is known.
    pub fn source_of(&self, extension: &Extension) -> Option<String> {
        let sources = read_choices(&self.sources()?);
        Some(sources.get(&key_of(&extension.dir))?.as_str()?.to_string())
    }

    fn remember(&self, extension: &Extension, source: &str, base: &Path) -> Result<()> {
        let source = source.trim();
        let source = if catalog::files(source).is_some() || is_address(source) {
            source.to_string()
        } else {
            // It does not depend on where the user is then.
            let folder = base.join(source);
            let folder = std::path::absolute(&folder).unwrap_or(folder);
            folder.to_string_lossy().into_owned()
        };
        let path = self.sources().context("there is no state directory")?;
        change_file(&path, |sources| {
            sources.insert(key_of(&extension.dir), source.into());
        })
    }
}

/// Deletes the files of `extension` and forgets the choice about it.
pub fn remove(all: &Extensions, extension: &Extension) -> Result<()> {
    let dir = &extension.dir;
    if !dir.join(MANIFEST).is_file() {
        bail!("{} is not an extension", dir.display());
    }
    let key = key_of(dir);
    remove_all(dir)?;
    if let Some(sources) = all.sources().filter(|path| path.is_file()) {
        change_file(&sources, |sources| {
            sources.remove(&key);
        })?;
    }
    all.store(|choices| {
        choices.remove(&key);
    })
}

fn is_address(source: &str) -> bool {
    [SERVER, "https://", "ssh://", "file://", "git@"]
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

    fn no_server(_: &str, _: &str, _: &Path) -> Result<()> {
        bail!("no server")
    }

    #[test]
    fn a_server_brings_the_extension_and_its_updates() {
        let temp = tempfile::tempdir().unwrap();
        let (target, state) = (temp.path().join("extensions"), temp.path().join("state"));
        let read = || Extensions::read(&[(target.clone(), Scope::User)], Some(&state));
        // The server offers `kit` in this version, whatever name it is asked for.
        let version = std::cell::Cell::new("1.0.0");
        let load = |server: &str, _: &str, folder: &Path| {
            assert_eq!(server, "https://config.example.com/");
            fs::create_dir(folder)?;
            let manifest = format!(r#"{{"name": "kit", "version": "{}"}}"#, version.get());
            Ok(fs::write(folder.join(MANIFEST), manifest)?)
        };
        let source = server_source("https://config.example.com/", "kit");
        let base = Path::new("elsewhere");

        let kit = read().install(&source, base, &target, Scope::User, &load).unwrap();
        assert_eq!((kit.state, read().source_of(&kit)), (State::New, Some(source)));
        read().decide(&kit, Choice::Allow).unwrap();
        assert_eq!(read().update(&kit, None, base, &load).unwrap(), None);
        version.set("1.1.0");
        assert!(read().update(&kit, None, base, &no_server).is_err());
        assert!(kit.is_unchanged());
        let new = read().update(&kit, None, base, &load).unwrap().unwrap();
        assert_eq!(new.manifest.version, "1.1.0");
        assert_eq!(read().find("kit").unwrap().state, State::Changed);

        remove(&read(), &new).unwrap();
        for (source, expected) in [
            ("persuader+https://config.example.com/#other", "another extension"),
            ("persuader+https://config.example.com/", "names no extension"),
        ] {
            let error = read().install(source, base, &target, Scope::User, &load).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    }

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
    fn an_update_needs_a_new_choice() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir_all(&source).unwrap();
        let write = |file: &str, text: &str| fs::write(source.join(file), text).unwrap();
        write(MANIFEST, r#"{"name": "kit", "version": "1.0.0"}"#);
        write("old.txt", "");
        let (target, state) = (temp.path().join("extensions"), temp.path().join("state"));
        let read = || Extensions::read(&[(target.clone(), Scope::User)], Some(&state));
        let update = |source: Option<&str>| {
            let all = read();
            all.update(all.find("kit").unwrap(), source, Path::new("elsewhere"), &no_server)
        };

        // Installed without a note where it came from.
        install("source", temp.path(), &target, Scope::User).unwrap();
        let error = format!("{:#}", update(None).unwrap_err());
        assert!(error.contains("name the source"), "{error}");
        assert_eq!(update(Some(source.to_str().unwrap())).unwrap(), None);
        assert_eq!(update(None).unwrap(), None);

        let mut all = read();
        let old = all.find("kit").unwrap().clone();
        all.decide(&old, Choice::Allow).unwrap();
        write(MANIFEST, r#"{"name": "kit", "version": "1.1.0"}"#);
        fs::remove_file(source.join("old.txt")).unwrap();
        let new = update(None).unwrap().unwrap();
        assert_eq!(
            (new.manifest.version.as_str(), &new.dir),
            ("1.1.0", &old.dir)
        );
        assert!(!new.dir.join("old.txt").exists());
        assert_eq!(read().find("kit").unwrap().state, State::Changed);

        let error = format!("{:#}", update(Some("testing")).unwrap_err());
        assert!(error.contains("another extension, `testing`"), "{error}");
        fs::remove_file(source.join(MANIFEST)).unwrap();
        assert!(update(None).is_err());
        assert!(new.is_unchanged());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);

        // Removing forgets the source, too.
        remove(&read(), &new).unwrap();
        install("testing", temp.path(), &target, Scope::User).unwrap();
        let sources = fs::read_to_string(state.join(SOURCES_FILE)).unwrap();
        assert_eq!(sources, "{}");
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
