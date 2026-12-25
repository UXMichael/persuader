//! The terminal while several agents work at the same time (see [`crate::team`]).
//!
//! What they show would run into a question to the user. While one is open
//! ([`ask`]), it waits.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::coders::{CoderObserver, terminal};
use crate::llm::ToolCallRequest;

/// One question at a time.
static QUESTION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// What was shown while a question is open.
static WAITING: Mutex<Option<Vec<Output>>> = Mutex::new(None);

enum Output {
    Text(String),
    /// Goes to stderr.
    Info(String),
}

impl Output {
    fn show(self) {
        match self {
            Self::Text(text) => {
                print!("{text}");
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
            Self::Info(text) => eprintln!("{text}"),
        }
    }
}

fn waiting() -> MutexGuard<'static, Option<Vec<Output>>> {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn show(output: Output) {
    let mut waiting = waiting();
    match waiting.as_mut() {
        Some(waiting) => waiting.push(output),
        None => output.show(),
    }
}

pub fn print_line(text: String) {
    show(Output::Text(format!("{text}\n")));
}

/// Shows what has waited, also when the question panics.
struct Open;

impl Drop for Open {
    fn drop(&mut self) {
        let mut waiting = waiting();
        for output in waiting.take().unwrap_or_default() {
            output.show();
        }
    }
}

/// Runs `question`, which waits for the user's input, while no other agent asks or
/// shows something.
pub async fn ask<T>(question: impl FnOnce() -> T) -> T {
    let _turn = QUESTION.lock().await;
    *waiting() = Some(Vec::new());
    let _open = Open;
    // The other agents go on: the thread that waits here is none of theirs.
    if tokio::runtime::Handle::current().runtime_flavor()
        == tokio::runtime::RuntimeFlavor::MultiThread
    {
        tokio::task::block_in_place(question)
    } else {
        question()
    }
}

/// Shows what one of several agents does. A single one prints by itself.
pub struct ConsoleObserver;

impl ConsoleObserver {
    pub fn shared() -> Arc<dyn CoderObserver> {
        Arc::new(Self)
    }
}

impl CoderObserver for ConsoleObserver {
    fn text(&self, chunk: &str) {
        show(Output::Text(chunk.to_string()));
    }

    fn tool_call(&self, call: &ToolCallRequest, title: &str) {
        if let Some(text) = terminal::call_text(call, title) {
            show(Output::Info(text));
        }
    }

    fn tool_result(&self, call: &ToolCallRequest, output: &str) {
        if let Some(text) = terminal::result_text(call, output) {
            show(Output::Info(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_waits_for_the_answer_to_a_question() {
        let count = ask(|| {
            ConsoleObserver.text("one\n");
            ConsoleObserver.text("two\n");
            waiting().as_ref().map(Vec::len)
        })
        .await;
        assert_eq!(count, Some(2));
        assert!(waiting().is_none());
    }
}
