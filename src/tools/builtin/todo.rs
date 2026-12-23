//! `update_todos` keeps the list of steps of a longer task, which the user sees
//! while the agent works (in ACP as `plan`).
//!
//! One tool replaces the whole list instead of several that change parts of it:
//! small models lose track of ids. The list belongs to the session. Tool calls
//! are not part of the later history, so what is still open is repeated in the
//! system prompt.

use super::{BuiltinTool, parse_args};
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub const TODO_TOOL: &str = "update_todos";

const MAX_TODOS: usize = 50;
const MAX_TEXT_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[serde(alias = "todo", alias = "open")]
    Pending,
    #[serde(alias = "in-progress")]
    InProgress,
    #[serde(alias = "done")]
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    #[serde(alias = "content")]
    pub text: String,
    pub status: Status,
}

/// The list of a session, in the order of the work.
#[derive(Debug, Default)]
pub struct TodoList(Mutex<Vec<Todo>>);

impl TodoList {
    fn lock(&self) -> MutexGuard<'_, Vec<Todo>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self) -> Vec<Todo> {
        self.lock().clone()
    }

    pub fn set(&self, todos: Vec<Todo>) {
        *self.lock() = todos;
    }

    /// Forgets the list if nothing is left to do. Returns whether there was one.
    pub fn clear_completed(&self) -> bool {
        let mut todos = self.lock();
        let completed =
            !todos.is_empty() && todos.iter().all(|todo| todo.status == Status::Completed);
        if completed {
            todos.clear();
        }
        completed
    }
}

/// One line per entry, for the model and the terminal.
pub fn lines(todos: &[Todo]) -> String {
    todos
        .iter()
        .map(|Todo { text, status }| {
            let mark = match status {
                Status::Pending => "[ ]",
                Status::InProgress => "[>]",
                Status::Completed => "[x]",
            };
            format!("{mark} {text}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse(args_json: &str) -> Result<Vec<Todo>, String> {
    let mut args = parse_args(args_json)?;
    let todos: Vec<Todo> = serde_json::from_value(args["todos"].take())
        .map_err(|error| format!("Error: invalid `todos`: {error}"))?;
    if todos.len() > MAX_TODOS {
        return Err(format!(
            "Error: more than {MAX_TODOS} entries; use larger steps"
        ));
    }
    todos
        .into_iter()
        .map(|Todo { text, status }| {
            let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if line.is_empty() {
                return Err("Error: an entry has no `text`".to_string());
            }
            Ok(Todo {
                text: line.chars().take(MAX_TEXT_CHARS).collect(),
                status,
            })
        })
        .collect()
}

pub struct UpdateTodos;

#[async_trait]
impl BuiltinTool for UpdateTodos {
    fn name(&self) -> &'static str {
        TODO_TOOL
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TODO_TOOL.to_string(),
            description: Some(
                "Show the user the steps of a task with three or more steps and how far you are. Every call replaces the whole list. Mark a step `in_progress` before you start it and `completed` as soon as it is done."
                    .to_string(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "description": "All steps in order, also the completed ones; an empty list removes it",
                        "items": {
                            "type": "object",
                            "properties": {
                                "text": {"type": "string", "description": "The step in a few words"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                            },
                            "required": ["text", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.agent_tools && context.todos.is_some()
    }

    fn title(&self, args: &Value) -> String {
        match args["todos"].as_array() {
            Some(todos) => format!("{TODO_TOOL} ({})", todos.len()),
            None => TODO_TOOL.to_string(),
        }
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let Some(list) = context.todos else {
            return "Error: there is no list".to_string();
        };
        match parse(args_json) {
            Ok(todos) => {
                let done = todos
                    .iter()
                    .filter(|todo| todo.status == Status::Completed)
                    .count();
                let text = format!(
                    "The user sees the list: {done} of {} completed.",
                    todos.len()
                );
                list.set(todos);
                text
            }
            Err(error) => error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_checked_and_shown_line_by_line() {
        let todos = parse(
            r#"{"todos": [{"text": "Read\n the code", "status": "completed"},
                {"content": "Fix it", "status": "in-progress"}, {"text": "Test", "status": "pending"}]}"#,
        )
        .unwrap();
        assert_eq!(lines(&todos), "[x] Read the code\n[>] Fix it\n[ ] Test");
        for wrong in [
            "{}",
            r#"{"todos": [{"text": " ", "status": "pending"}]}"#,
            r#"{"todos": [{"text": "x", "status": "maybe"}]}"#,
        ] {
            assert!(parse(wrong).unwrap_err().starts_with("Error:"), "{wrong}");
        }
        assert_eq!(parse(r#"{"todos": []}"#).unwrap(), []);
    }

    #[test]
    fn only_a_finished_list_is_forgotten() {
        let list = TodoList::default();
        assert!(!list.clear_completed());
        let todo = |status| Todo {
            text: "x".to_string(),
            status,
        };
        list.set(vec![todo(Status::Completed), todo(Status::Pending)]);
        assert!(!list.clear_completed());
        list.set(vec![todo(Status::Completed)]);
        assert!(list.clear_completed() && list.get().is_empty());
    }
}
