//! `board_*`: what the agents of a team do with the Kanban board they work on
//! ([`crate::boards`]). Offered only while a work item is in progress.
//!
//! They need no approval: the user let the team work on this board, sees every
//! change of it, and the tools reach nothing else. How many items a plan can have is
//! limited in `persuader_boards`.

use super::{BuiltinTool, integer, parse_args, string};
use crate::boards::{BoardLink, Report, describe, overview};
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use anyhow::{Context, Result};
use async_trait::async_trait;
use persuader_boards::{Draft, Kind};
use serde_json::{Value, json};

fn spec(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: Some(description.to_string()),
        parameters: json!({"type": "object", "properties": properties, "required": required}),
    }
}

fn is_working(context: &ToolContext<'_>) -> bool {
    context.board.is_some_and(|board| board.current().is_some())
}

fn leads(context: &ToolContext<'_>) -> bool {
    is_working(context) && context.board.is_some_and(BoardLink::is_lead)
}

/// Runs a call; the error is the result for the model.
fn run(
    context: &ToolContext<'_>,
    args_json: &str,
    work: impl FnOnce(&BoardLink, &Value) -> Result<String>,
) -> String {
    let args = match parse_args(args_json) {
        Ok(args) => args,
        Err(error) => return error,
    };
    let result = context
        .board
        .context("there is no board")
        .and_then(|board| work(board, &args));
    result.unwrap_or_else(|error| format!("Error: {error:#}"))
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    string(args, key).with_context(|| format!("missing `{key}`"))
}

pub struct ReadBoard;

#[async_trait]
impl BuiltinTool for ReadBoard {
    fn name(&self) -> &'static str {
        "board_read"
    }

    fn spec(&self) -> ToolSpec {
        spec(
            self.name(),
            "Show the Kanban board you work on: all work items by lane, or one with its description and comments.",
            json!({"item": {"type": "integer", "description": "Number of a work item; without it the whole board"}}),
            &[],
        )
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        is_working(context)
    }

    fn title(&self, args: &Value) -> String {
        match integer(args, "item") {
            Some(item) => format!("{} #{item}", self.name()),
            None => self.name().to_string(),
        }
    }

    fn unbounded_output(&self) -> bool {
        true
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        run(context, args_json, |link, args| {
            let board = link.board()?;
            match integer(args, "item") {
                Some(item) => Ok(describe(&board, board.item(item as u64)?)),
                None => Ok(overview(&board)),
            }
        })
    }
}

pub struct CommentItem;

#[async_trait]
impl BuiltinTool for CommentItem {
    fn name(&self) -> &'static str {
        "board_comment"
    }

    fn spec(&self) -> ToolSpec {
        spec(
            self.name(),
            "Add a comment to the work item in progress, so that the user sees what was done, decided or found out.",
            json!({"text": {"type": "string", "description": "The comment, in Markdown"}}),
            &["text"],
        )
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        is_working(context)
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        run(context, args_json, |board, args| {
            board.comment(required(args, "text")?)?;
            Ok("The comment is on the work item.".to_string())
        })
    }
}

pub struct CreateItem;

#[async_trait]
impl BuiltinTool for CreateItem {
    fn name(&self) -> &'static str {
        "board_create_item"
    }

    fn spec(&self) -> ToolSpec {
        let kinds = Kind::ALL.map(Kind::id);
        spec(
            self.name(),
            "Split the work item in progress: add one of the work items it consists of. Your team gets them one after the other in the order you create them.",
            json!({
                "type": {"type": "string", "enum": kinds},
                "title": {"type": "string", "description": "What is to be done, in a few words"},
                "description": {"type": "string", "description": "All that is needed to do it without this conversation, and when it is finished"}
            }),
            &["type", "title", "description"],
        )
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        leads(context)
    }

    fn title(&self, args: &Value) -> String {
        match string(args, "title") {
            Some(title) => format!("{} {title}", self.name()),
            None => self.name().to_string(),
        }
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        run(context, args_json, |board, args| {
            let kind = serde_json::from_value::<Kind>(args["type"].clone()).with_context(|| {
                format!(
                    "`type` must be one of {}",
                    Kind::ALL.map(Kind::id).join(", ")
                )
            })?;
            let id = board.plan(Draft {
                kind,
                title: required(args, "title")?.to_string(),
                description: string(args, "description").unwrap_or_default().to_string(),
            })?;
            Ok(format!("Created #{id} in the lane Ready."))
        })
    }
}

pub struct ReportItem;

#[async_trait]
impl BuiltinTool for ReportItem {
    fn name(&self) -> &'static str {
        "board_report"
    }

    fn spec(&self) -> ToolSpec {
        spec(
            self.name(),
            "Say that the work item in progress is finished, or that you cannot go on without the user. Call it last.",
            json!({
                "status": {"type": "string", "enum": ["done", "blocked"]},
                "comment": {"type": "string", "description": "done: what changed and how to check it. blocked: what you need from the user. In Markdown"}
            }),
            &["status", "comment"],
        )
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        leads(context)
    }

    fn title(&self, args: &Value) -> String {
        match string(args, "status") {
            Some(status) => format!("{} {status}", self.name()),
            None => self.name().to_string(),
        }
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        run(context, args_json, |board, args| {
            let (report, result) = match string(args, "status") {
                Some("done") => (
                    Report::Done,
                    "The work item goes to the review when your answer ends.",
                ),
                Some("blocked") => (Report::Blocked, "The user is asked. End your answer now."),
                _ => anyhow::bail!("`status` must be done or blocked"),
            };
            board.report(report, required(args, "comment")?)?;
            Ok(result.to_string())
        })
    }
}
