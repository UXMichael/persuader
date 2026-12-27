//! ACP extensions `_persuader/memory/*` (notes) and `_persuader/docs/*`
//! (documents of the semantic search), for clients that manage them outside of
//! the chat. Announced as `memory` and `docs` in
//! `agentCapabilities._meta.persuader`.
//!
//! `scope` is `project` or `user` (all projects); a name alone may exist twice.
//!
//! - `memory/list`, `memory/search` (`query`)
//! - `memory/read` (`scope`, `name`)
//! - `memory/write` (`scope`, `description`, `text`, `name`): replaces the note
//!   `name`; without a name it creates a note and never replaces one
//! - `memory/delete` (`scope`, `name`)
//! - `docs/list`, `docs/search` (`query`; also finds the repository's docs)
//! - `docs/add` (`scope`, `paths`): copies files or folders
//! - `docs/delete` (`scope`, `name`)
//!
//! `docs/list` also names the knowledge areas ([`crate::context::areas`]) of the shared
//! documents. With `area`, `docs/add` copies into this area and `docs/search` finds only the
//! documents in it.
//!
//! With `agent`, `docs/list`, `docs/add` and `docs/delete` mean the documents that only
//! this agent of the team has: its `id` in `team/get`.
//!
//! Lists are `null` when the config switched the feature off. There is no
//! approval: these are actions of the user, not of the model.

use serde_json::{Value, json};
use std::sync::Arc;

use super::rpc::{METHOD_NOT_FOUND, RpcError};
use crate::coders::Coder;
use crate::context::areas::{self, Areas};
use crate::context::memory::{self, MemoryStore, Note, Scope};
use crate::context::rag::{Filter, RagIndex, Source, supported_formats};
use crate::team::{self, check_agent_id, document};
use crate::utils::{model_path, resolve_path};

const PREFIX: &str = "_persuader/";
const MAX_RESULTS: usize = 20;

pub fn handles(method: &str) -> bool {
    method.starts_with("_persuader/memory/") || method.starts_with("_persuader/docs/")
}

pub async fn handle(coder: &Coder, method: &str, params: &Value) -> Result<Value, RpcError> {
    let method = method.strip_prefix(PREFIX).unwrap_or(method);
    if let Some(action) = method.strip_prefix("memory/") {
        match &coder.memory {
            Some(store) => notes(store, action, params).await,
            None if action == "list" => Ok(json!({"notes": null})),
            None => Err(RpcError::internal("memory is disabled in the config")),
        }
    } else {
        let action = method.strip_prefix("docs/").unwrap_or(method);
        match &coder.rag {
            Some(rag) => {
                let rag = match params.get("agent").and_then(Value::as_str) {
                    Some(agent) => {
                        // The name becomes a part of the path.
                        check_agent_id(agent, "agent")
                            .map_err(|error| RpcError::invalid_params(format!("{error:#}")))?;
                        Arc::new(rag.for_agent(agent, Areas::none()))
                    }
                    None => Arc::clone(rag.shared_index()),
                };
                documents(coder, &rag, action, params).await
            }
            None if action == "list" => Ok(json!({"documents": null})),
            None => Err(RpcError::internal(
                "the semantic search is disabled in the config",
            )),
        }
    }
}

async fn notes(store: &MemoryStore, action: &str, params: &Value) -> Result<Value, RpcError> {
    match action {
        "list" => {
            let notes: Vec<Value> = store.notes().iter().map(note).collect();
            Ok(json!({"notes": notes}))
        }
        "search" => {
            let (store, query) = (store.clone(), text(params, "query")?.to_string());
            // Loads the embedding model on first use.
            let result = tokio::task::spawn_blocking(move || store.search(&query, MAX_RESULTS))
                .await
                .map_err(failed)?;
            let notes: Vec<Value> = result.hits.iter().map(|hit| note(&hit.note)).collect();
            Ok(json!({"notes": notes, "semantic": result.semantic, "warning": result.warning}))
        }
        "read" => {
            let content = store
                .read(text(params, "name")?, Some(scope(params)?))
                .map_err(failed)?;
            let (description, body) = memory::parse_note(&content);
            Ok(json!({"description": description, "text": body}))
        }
        "write" => {
            let scope = scope(params)?;
            let description = text(params, "description")?;
            let name = match params.get("name").and_then(Value::as_str) {
                Some(name) => name.to_string(),
                None => {
                    let name = memory::name_from_text(description);
                    if store
                        .notes()
                        .iter()
                        .any(|note| note.scope == scope && note.name == name)
                    {
                        return Err(RpcError::invalid_params(format!(
                            "there is already a note `{name}`; choose another description or edit it"
                        )));
                    }
                    name
                }
            };
            store
                .write(scope, &name, description, text(params, "text")?)
                .map_err(failed)?;
            Ok(json!({"name": name}))
        }
        "delete" => {
            store
                .remove(text(params, "name")?, Some(scope(params)?))
                .map_err(failed)?;
            Ok(json!({}))
        }
        _ => Err(unknown("memory", action)),
    }
}

async fn documents(
    coder: &Coder,
    rag: &Arc<RagIndex>,
    action: &str,
    params: &Value,
) -> Result<Value, RpcError> {
    let source = || {
        scope(params).map(|scope| match scope {
            Scope::Project => Source::ProjectDoc,
            Scope::User => Source::UserDoc,
        })
    };
    let area = params.get("area").and_then(Value::as_str);
    if let Some(area) = area {
        areas::check_area(area, "area")
            .map_err(|error| RpcError::invalid_params(format!("{error:#}")))?;
    }
    match action {
        "list" => {
            let documents: Vec<Value> = rag.documents().iter().map(document).collect();
            Ok(json!({
                "documents": documents,
                "areas": team::areas(rag),
                "formats": supported_formats(),
            }))
        }
        "search" => {
            rag.set_files(coder.repo_files());
            let (rag, query) = (Arc::clone(rag), text(params, "query")?.to_string());
            let areas = area.map_or(Areas::All, |area| Areas::Only(vec![area.to_string()]));
            let result = tokio::task::spawn_blocking(move || {
                rag.search_in(&query, Filter::Docs, MAX_RESULTS, &areas)
            })
            .await
            .map_err(failed)?;
            let excerpts: Vec<Value> = result
                .hits
                .iter()
                .map(|hit| {
                    json!({
                        "location": hit.chunk.location(),
                        "title": hit.chunk.title,
                        "text": hit.chunk.text,
                    })
                })
                .collect();
            Ok(
                json!({"excerpts": excerpts, "semantic": result.semantic, "warning": result.warning}),
            )
        }
        "add" => {
            let source = source()?;
            let paths: Vec<&str> = params
                .get("paths")
                .and_then(Value::as_array)
                .and_then(|paths| paths.iter().map(Value::as_str).collect())
                .ok_or_else(|| RpcError::invalid_params("`paths` must be a list of paths"))?;
            let mut added = 0;
            for path in paths {
                let path = resolve_path(&coder.root, path);
                added += rag
                    .add_documents(source, area, &path)
                    .map_err(failed)?
                    .len();
            }
            Ok(json!({"added": added}))
        }
        "delete" => {
            let (source, name) = (source()?, text(params, "name")?);
            // `remove_document` would also accept a file name in a subfolder.
            if !rag
                .documents()
                .iter()
                .any(|document| document.source == source && document.name == name)
            {
                return Err(RpcError::invalid_params(format!("no document `{name}`")));
            }
            rag.remove_document(name, Some(source)).map_err(failed)?;
            Ok(json!({}))
        }
        _ => Err(unknown("docs", action)),
    }
}

fn note(note: &Note) -> Value {
    json!({
        "scope": note.scope.name(),
        "name": note.name,
        "description": note.description,
        "path": model_path(&note.path),
    })
}

fn text<'a>(params: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| RpcError::invalid_params(format!("`{key}` is missing")))
}

fn scope(params: &Value) -> Result<Scope, RpcError> {
    Scope::parse(text(params, "scope")?)
        .ok_or_else(|| RpcError::invalid_params("`scope` must be `project` or `user`"))
}

fn failed(error: impl Into<anyhow::Error>) -> RpcError {
    RpcError::internal(format!("{:#}", error.into()))
}

fn unknown(area: &str, action: &str) -> RpcError {
    RpcError::new(
        METHOD_NOT_FOUND,
        format!("method `{PREFIX}{area}/{action}` is not supported"),
    )
}
