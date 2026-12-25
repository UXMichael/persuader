//! Shows the calls of the agent tools in the terminal, on stderr, so that the
//! stdout of a one-shot run stays the answer. In ACP mode the observer
//! shows them instead.

use crate::llm::ToolCallRequest;
use crate::tools::TOOL_DECLINED;
use crate::tools::builtin::command::COMMAND_TOOL;
use crate::tools::builtin::todo::{self, Todo};
use crate::utils::visible;

/// Lines shown of a command's output; the model gets more.
const OUTPUT_LINES: usize = 20;

/// Names a call that runs without a question. The approver already shows the
/// others.
pub fn call_text(call: &ToolCallRequest, title: &str) -> Option<String> {
    let silent = matches!(
        call.name.as_str(),
        "read_file" | "find_files" | "search_text"
    );
    silent.then(|| visible(title).to_string())
}

pub fn show_call(call: &ToolCallRequest, title: &str) {
    if let Some(text) = call_text(call, title) {
        eprintln!("{text}");
    }
}

/// The end of a command's output, where errors and summaries are.
pub fn result_text(call: &ToolCallRequest, output: &str) -> Option<String> {
    let shown = call.name == COMMAND_TOOL && output != TOOL_DECLINED;
    shown.then(|| visible(&last_lines(output)).to_string())
}

pub fn show_result(call: &ToolCallRequest, output: &str) {
    if let Some(text) = result_text(call, output) {
        eprintln!("{text}");
    }
}

/// Shows the steps of the task, unless there are none any more.
pub fn show_todos(todos: &[Todo]) {
    if !todos.is_empty() {
        eprintln!("{}", visible(&todo::lines(todos)));
    }
}

/// The first line (the exit code) and the last ones.
fn last_lines(output: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    if lines.len() <= OUTPUT_LINES + 1 {
        return output.to_string();
    }
    let hidden = lines.len() - 1 - OUTPUT_LINES;
    format!(
        "{}\n[... {hidden} lines ...]\n{}",
        lines[0],
        lines[hidden + 1..].join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_output_shows_the_exit_code_and_the_end() {
        let output: Vec<String> = (0..=30).map(|line| line.to_string()).collect();
        let shown = last_lines(&output.join("\n"));
        assert!(shown.starts_with("0\n[... 10 lines ...]\n11\n") && shown.ends_with("\n30"));
        assert_eq!(last_lines("Exit code 0\nok"), "Exit code 0\nok");
    }
}
