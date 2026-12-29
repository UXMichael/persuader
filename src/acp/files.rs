//! ACP extension `_persuader/files/*`: the files in the chat.
//!
//! ACP lets a client attach files to a prompt, but has no way to see, drop or
//! protect them afterwards. Names starting with `_` are reserved for such
//! extensions; `initialize` announces this one in
//! `agentCapabilities._meta.persuader.files`. All methods take the `sessionId`:
//!
//! - `list`: the files in the chat
//! - `add` (`paths`, `readOnly`): adds files or changes whether the model may
//!   edit them; adds nothing when one of them is not usable
//! - `drop` (`paths`): takes files out of the chat
//! - `project`: the paths of the project's files, to choose from; those of other open
//!   folders are absolute
//!
//! `list`, `add` and `drop` answer with the files now in the chat. Requests
//! are handled in order, so they wait for a running prompt turn.

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::rpc::{METHOD_NOT_FOUND, RpcError};
use crate::coders::Coder;
use crate::repo::GitRepo;
use crate::utils::{estimate_tokens, model_path, resolve_path};

pub const PREFIX: &str = "_persuader/files/";

/// Most files listed for a project without Git, which may be any folder.
const MAX_WALKED_FILES: usize = 20_000;

pub fn handle(coder: &mut Coder, action: &str, params: &Value) -> Result<Value, RpcError> {
    match action {
        "list" => {}
        "add" => {
            let read_only = params
                .get("readOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let files = paths(params)?
                .into_iter()
                .map(|path| usable_file(&coder.root, path))
                .collect::<Result<Vec<_>, _>>()?;
            for file in files {
                coder.add_file(file, read_only);
            }
        }
        "drop" => {
            for path in paths(params)? {
                coder.drop_file(path);
            }
        }
        "project" => {
            return Ok(json!({"paths": all_files(coder)}));
        }
        _ => {
            return Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!("method `{PREFIX}{action}` is not supported"),
            ));
        }
    }
    Ok(json!({"files": chat_files(coder)}))
}

fn paths(params: &Value) -> Result<Vec<&str>, RpcError> {
    params
        .get("paths")
        .and_then(Value::as_array)
        .and_then(|paths| paths.iter().map(Value::as_str).collect())
        .ok_or_else(|| RpcError::invalid_params("`paths` must be a list of paths"))
}

/// The absolute path of a file whose text can go into the chat.
fn usable_file(root: &Path, path: &str) -> Result<PathBuf, RpcError> {
    let resolved = resolve_path(root, path);
    let resolved = std::path::absolute(&resolved).unwrap_or(resolved);
    let content = fs::read(&resolved)
        .map_err(|error| RpcError::invalid_params(format!("cannot read {path}: {error}")))?;
    if std::str::from_utf8(&content).is_err() {
        return Err(RpcError::invalid_params(format!(
            "{path} is not a UTF-8 text file"
        )));
    }
    Ok(resolved)
}

/// The files in the chat with their estimated size; `tokens` is `null` for a
/// file that does not exist (yet) or cannot be read.
fn chat_files(coder: &Coder) -> Vec<Value> {
    coder
        .files
        .iter()
        .map(|file| {
            json!({
                "path": model_path(file.strip_prefix(&coder.root).unwrap_or(file)),
                "readOnly": coder.read_only_files.contains(file),
                "tokens": fs::read_to_string(file).ok().map(|text| estimate_tokens(&text)),
            })
        })
        .collect()
}

fn all_files(coder: &Coder) -> Vec<String> {
    let mut files = project_files(&coder.root, coder.repo.as_ref());
    for folder in coder.folders.paths() {
        let inside = project_files(folder, coder.repo_of(folder));
        files.extend(inside.iter().map(|file| model_path(&folder.join(file))));
    }
    files
}

/// The files below `root`, relative to it: with Git what is tracked or new and
/// not ignored, else everything outside of hidden and build folders.
pub(crate) fn project_files(root: &Path, repo: Option<&GitRepo>) -> Vec<String> {
    let Some(repo) = repo else {
        return walk(root);
    };
    let changed = repo.dirty_files().unwrap_or_default();
    let mut files: BTreeSet<PathBuf> = repo
        .tracked_files()
        .unwrap_or_default()
        .into_iter()
        .collect();
    for path in changed {
        if repo.root.join(&path).is_file() {
            files.insert(path);
        } else {
            files.remove(&path);
        }
    }
    files
        .iter()
        .filter_map(|path| {
            let path = repo.root.join(path);
            Some(model_path(path.strip_prefix(root).ok()?))
        })
        .collect()
}

fn walk(root: &Path) -> Vec<String> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // Links are skipped, they may lead out of the project or in circles.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_file() {
                let path = entry.path();
                files.push(model_path(path.strip_prefix(root).unwrap_or(&path)));
                if files.len() == MAX_WALKED_FILES {
                    pending.clear();
                    break;
                }
            } else if kind.is_dir()
                && !name.starts_with('.')
                && name != "node_modules"
                && name != "target"
            {
                pending.push(entry.path());
            }
        }
    }
    files.sort();
    files
}
