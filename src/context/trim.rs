//! Deterministic trimming of earlier replies, the cheap step before an LLM
//! summary (the "smart compaction" idea of AiderDesk).
//!
//! Two parts of old assistant replies cost many tokens and are not needed
//! any more once the turn is over:
//!
//! - reasoning (`<think>...</think>`) of local reasoning models such as
//!   Qwen3, often larger than the answer itself;
//! - edit blocks and code: the edits are already applied (and committed),
//!   the current file content is in the chat or can be read again, so an old
//!   SEARCH/REPLACE block or whole file only misleads the model.
//!
//! The prose of the reply stays, so the model still knows what was done and
//! why. Trimming needs no LLM call and is idempotent.

use crate::llm::ChatMessage;
use crate::utils::estimate_tokens;

/// Code blocks with more body lines are collapsed; shorter ones (a command,
/// a signature) stay.
pub const COLLAPSE_LINES: usize = 8;

const OPEN_THINK: &str = "<think>";
const CLOSE_THINK: &str = "</think>";

/// Trims reasoning and code from the assistant messages and returns the
/// estimated tokens saved.
pub fn trim_history(messages: &mut [ChatMessage]) -> usize {
    let mut saved = 0;
    for message in messages
        .iter_mut()
        .filter(|message| message.role == "assistant")
    {
        let trimmed = trim_reply(&message.content);
        if trimmed != message.content {
            saved += estimate_tokens(&message.content).saturating_sub(estimate_tokens(&trimmed));
            message.content = trimmed;
        }
    }
    saved
}

/// One earlier reply without reasoning and with long code collapsed.
pub fn trim_reply(text: &str) -> String {
    collapse_code(&strip_reasoning(text))
}

/// Removes complete `<think>...</think>` blocks.
fn strip_reasoning(text: &str) -> String {
    let mut rest = text;
    let mut out = String::with_capacity(text.len());
    while let Some(start) = rest.find(OPEN_THINK) {
        let Some(len) = rest[start..].find(CLOSE_THINK) else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[start + len + CLOSE_THINK.len()..];
    }
    out.push_str(rest);
    if out.len() == text.len() {
        return out;
    }
    out.trim_start().to_string()
}

/// Replaces fenced code blocks longer than [`COLLAPSE_LINES`] lines, fenced
/// blocks that hold edits, and unfenced SEARCH/REPLACE blocks by a one-line
/// note.
fn collapse_code(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if let Some((marker, run)) = fence_opener(line) {
            let close = (index + 1..lines.len()).find(|&i| is_fence_close(lines[i], marker, run));
            let end = close.unwrap_or(lines.len());
            let body = &lines[index + 1..end];
            if body.len() > COLLAPSE_LINES || body.iter().any(|line| is_edit_line(line)) {
                out.push(omitted(body.len()));
            } else {
                out.extend(
                    lines[index..close.map_or(end, |close| close + 1)]
                        .iter()
                        .map(|line| line.to_string()),
                );
            }
            index = close.map_or(end, |close| close + 1);
        } else if line.contains("<<<<<<< SEARCH") {
            let end = (index..lines.len())
                .find(|&i| lines[i].trim_start().starts_with(">>>>>>> REPLACE"))
                .unwrap_or(lines.len() - 1);
            out.push(omitted(end + 1 - index));
            index = end + 1;
        } else {
            out.push(line.to_string());
            index += 1;
        }
    }
    let mut result = out.join("\n");
    if text.ends_with('\n') && !result.is_empty() {
        result.push('\n');
    }
    result
}

/// The fence character and its run length when `line` opens a code block.
fn fence_opener(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = trimmed.chars().take_while(|c| *c == marker).count();
    (run >= 3).then_some((marker, run))
}

fn is_fence_close(line: &str, marker: char, run: usize) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= run && trimmed.chars().all(|c| c == marker)
}

/// Lines that only occur in edit formats (SEARCH/REPLACE, unified diff).
fn is_edit_line(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("<<<<<<< SEARCH")
        || line.starts_with(">>>>>>> REPLACE")
        || line.starts_with("@@ ")
        || line.starts_with("+++ ")
}

fn omitted(lines: usize) -> String {
    format!(
        "[{lines} lines of code or edits from this earlier reply omitted; the edits were applied. Re-read a file before editing it again.]"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_is_removed_and_the_answer_kept() {
        assert_eq!(
            trim_reply("<think>\nlong reasoning\n</think>\n\nThe answer."),
            "The answer."
        );
        assert_eq!(
            trim_reply("Before <think>a</think>after <think>b</think>end"),
            "Before after end"
        );
        // An unclosed block (cut-off reasoning) and plain text stay as they are.
        assert_eq!(trim_reply("<think>cut off"), "<think>cut off");
        assert_eq!(trim_reply("Plain answer.\n"), "Plain answer.\n");
    }

    #[test]
    fn edit_blocks_and_long_code_are_collapsed_short_code_stays() {
        let reply = "I renamed the function.\n\nsrc/a.rs\n```rust\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE\n```\n\nRun it with:\n```sh\ncargo test\n```\n";
        let trimmed = trim_reply(reply);
        assert!(trimmed.starts_with("I renamed the function.\n\nsrc/a.rs\n[5 lines of code"));
        assert!(trimmed.contains("Run it with:\n```sh\ncargo test\n```\n"));
        assert!(!trimmed.contains("fn old"));

        let long = format!("Whole file:\n~~~~\n{}~~~~\nDone.", "line\n".repeat(20));
        assert_eq!(
            trim_reply(&long),
            format!("Whole file:\n{}\nDone.", omitted(20))
        );

        let unfenced = "src/b.py\n<<<<<<< SEARCH\nx\n=======\ny\n>>>>>>> REPLACE\nok";
        assert_eq!(
            trim_reply(unfenced),
            format!("src/b.py\n{}\nok", omitted(5))
        );

        let diff = "```diff\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n```";
        assert_eq!(trim_reply(diff), omitted(5));
    }

    #[test]
    fn only_assistant_messages_are_trimmed_and_trimming_is_idempotent() {
        let mut messages = vec![
            ChatMessage::new("user", "<think>user text stays</think>"),
            ChatMessage::new("assistant", "<think>reasoning</think>Answer"),
        ];
        assert!(trim_history(&mut messages) > 0);
        assert_eq!(messages[0].content, "<think>user text stays</think>");
        assert_eq!(messages[1].content, "Answer");
        assert_eq!(trim_history(&mut messages), 0);
    }
}
