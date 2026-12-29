//! ACP extension `_persuader/undo/*`: takes back the edits of the session, see
//! [`crate::coders::undo`]. Announced as `agentCapabilities._meta.persuader.undo`.
//!
//! - `next`: the change that would be undone, `{"change": {id, files, commit, commits}}`,
//!   with a commit for each Git repository it changed (`commit` is the first), or `{"change": null}`
//! - `run` (`id`): undoes the change with this id if it is still the latest, so
//!   a repeated request cannot take back more than the user saw. Answers with
//!   what was undone and the `next` one.

use serde_json::{Value, json};

use super::rpc::{METHOD_NOT_FOUND, RpcError};
use crate::coders::Coder;
use crate::coders::undo::Change;

pub const PREFIX: &str = "_persuader/undo/";

pub fn handle(coder: &mut Coder, action: &str, params: &Value) -> Result<Value, RpcError> {
    match action {
        "next" => Ok(json!({"change": change(coder.last_change())})),
        "run" => {
            let id = params
                .get("id")
                .and_then(Value::as_u64)
                .ok_or_else(|| RpcError::invalid_params("`id` is missing"))?;
            let undone = coder
                .undo(Some(id))
                .map_err(|error| RpcError::internal(format!("{error:#}")))?;
            Ok(json!({"undone": change(Some(undone)), "change": change(coder.last_change())}))
        }
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("method `{PREFIX}{action}` is not supported"),
        )),
    }
}

fn change(change: Option<Change>) -> Value {
    change.map_or(Value::Null, |change| {
        let commits: Vec<Value> = change
            .commits
            .into_iter()
            .map(|(id, message)| json!({"id": id, "message": message}))
            .collect();
        json!({
            "id": change.id,
            "files": change.files,
            "commit": commits.first(),
            "commits": commits,
        })
    })
}
