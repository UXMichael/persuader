//! Window-free session state for the GUI: the event stream the observer
//! pushes and a pure fold from events into renderable state. The egui side
//! (later phases) drains events through this module; nothing here touches
//! egui, the window or the network, which is what keeps it unit-testable.

use std::collections::HashMap;

/// One thing the session told the GUI, shaped after the ACP update types so
/// the GUI could later become a plain ACP client of the same protocol.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum GuiEvent {
    /// A piece of the model's reply (a streamed chunk).
    Text(String),
    /// Text showing the work behind the answer (e.g. a team member's reply).
    Thought(String),
    /// A tool call is about to run, identified by `id` and shown as `title`.
    ToolCall {
        /// The request id the matching result carries.
        id: String,
        /// The tool name.
        name: String,
        /// The name shown to the user (MCP tools read `server/tool`).
        title: String,
        /// The raw arguments as the model sent them.
        arguments: String,
    },
    /// The result of the tool call with the same id.
    ToolResult {
        /// The request id the call was announced with.
        id: String,
        /// The tool output.
        output: String,
    },
    /// An edit was written to `path` (`old` is `None` for a new file).
    FileEdit {
        /// The edited file.
        path: String,
        /// The previous content, when the file existed.
        old: Option<String>,
        /// The new content.
        new: String,
    },
    /// The session finished successfully.
    Done,
    /// The session failed with this error.
    Error(String),
}

/// A streamed text piece of one message: the plain answer plus the work text
/// (`thought` events) the GUI can show behind it.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct StreamText {
    /// The answer text as streamed so far.
    pub text: String,
    /// The work text as streamed so far.
    pub thought: String,
}

/// A tool call with the state its result (if any) brought.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ToolCallEntry {
    /// The name shown to the user.
    pub title: String,
    /// The tool name.
    pub name: String,
    /// The raw arguments.
    pub arguments: String,
    /// The output, once the result arrived.
    pub output: Option<String>,
}

/// One recorded file edit.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FileEditEntry {
    /// The edited file.
    pub path: String,
    /// The previous content, when the file existed.
    pub old: Option<String>,
    /// The new content.
    pub new: String,
}

/// The end state of the session, once seen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum SessionState {
    /// Still working.
    #[default]
    Running,
    /// [`GuiEvent::Done`] arrived.
    Finished,
    /// [`GuiEvent::Error`] arrived; carries the message.
    Failed(String),
}

/// Everything the GUI knows about the session: folds [`GuiEvent`]s into
/// renderable state. `fold` is pure so tests can drive it without a window.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct AppState {
    /// The streamed answer of the current reply.
    pub current: StreamText,
    /// Replies that stopped streaming (a tool call or the end of the turn
    /// started the next one), in order.
    pub messages: Vec<StreamText>,
    /// Tool calls by request id, kept for pairing results.
    pub tool_calls: HashMap<String, ToolCallEntry>,
    /// Tool call ids in announcement order.
    pub tool_order: Vec<String>,
    /// File edits in the order they arrived.
    pub file_edits: Vec<FileEditEntry>,
    /// How the session ended, if it did.
    pub session: SessionState,
}

impl AppState {
    /// Folds one event into `state`. Pure: no I/O, no clocks, no window.
    ///
    /// Text and thought events append to the current reply. A tool call
    /// closes the current reply (it becomes a finished message) so streamed
    /// text before and after a tool call stays separated; an empty current
    /// reply is dropped instead of becoming an empty message.
    pub(crate) fn fold(mut self, event: &GuiEvent) -> Self {
        match event {
            GuiEvent::Text(chunk) => self.current.text.push_str(chunk),
            GuiEvent::Thought(chunk) => self.current.thought.push_str(chunk),
            GuiEvent::ToolCall { id, name, title, arguments } => {
                if self.current.text.is_empty() && self.current.thought.is_empty() {
                    // Nothing streamed yet; nothing to close.
                } else {
                    self.messages.push(std::mem::take(&mut self.current));
                }
                self.tool_order.push(id.clone());
                self.tool_calls.insert(
                    id.clone(),
                    ToolCallEntry {
                        title: title.clone(),
                        name: name.clone(),
                        arguments: arguments.clone(),
                        output: None,
                    },
                );
            }
            GuiEvent::ToolResult { id, output } => {
                if let Some(entry) = self.tool_calls.get_mut(id) {
                    entry.output = Some(output.clone());
                }
            }
            GuiEvent::FileEdit { path, old, new } => {
                self.file_edits.push(FileEditEntry {
                    path: path.clone(),
                    old: old.clone(),
                    new: new.clone(),
                });
            }
            GuiEvent::Done => {
                if self.current.text.is_empty() && self.current.thought.is_empty() {
                    // Nothing was streamed for the closing reply.
                } else {
                    self.messages.push(std::mem::take(&mut self.current));
                }
                self.session = SessionState::Finished;
            }
            GuiEvent::Error(message) => {
                if self.current.text.is_empty() && self.current.thought.is_empty() {
                    // Nothing was streamed before the failure.
                } else {
                    self.messages.push(std::mem::take(&mut self.current));
                }
                self.session = SessionState::Failed(message.clone());
            }
        }
        self
    }
}

/// Turns an absolute path into the string the GUI shows, so Windows
/// backslashes appear as slashes everywhere in the event stream.
pub(crate) fn display_path(path: &std::path::Path) -> String {
    crate::utils::model_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_text_accumulates_in_the_current_reply() {
        let state = AppState::default()
            .fold(&GuiEvent::Text("Hel".into()))
            .fold(&GuiEvent::Text("lo".into()))
            .fold(&GuiEvent::Thought("thinking".into()));
        assert_eq!(
            state.current,
            StreamText { text: "Hello".into(), thought: "thinking".into() }
        );
        assert!(state.messages.is_empty(), "nothing closed the reply yet");
    }

    #[test]
    fn a_tool_call_closes_the_streamed_reply() {
        let state = AppState::default()
            .fold(&GuiEvent::Text("let me check".into()))
            .fold(&GuiEvent::ToolCall {
                id: "1".into(),
                name: "read".into(),
                title: "read".into(),
                arguments: "{}".into(),
            });
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.messages[0].text, "let me check");
        assert!(state.current.text.is_empty(), "a new reply started");
    }

    #[test]
    fn an_empty_reply_is_dropped_when_a_tool_call_arrives() {
        let state = AppState::default().fold(&GuiEvent::ToolCall {
            id: "1".into(),
            name: "read".into(),
            title: "read".into(),
            arguments: "{}".into(),
        });
        assert!(state.messages.is_empty(), "no empty message for silence");
    }

    #[test]
    fn tool_results_pair_with_their_call_by_id() {
        let state = AppState::default()
            .fold(&GuiEvent::ToolCall {
                id: "c1".into(),
                name: "mcp__fs__read".into(),
                title: "fs/read".into(),
                arguments: "{\"path\":\"x\"}".into(),
            })
            .fold(&GuiEvent::ToolResult { id: "c1".into(), output: "content".into() });
        let entry = &state.tool_calls["c1"];
        assert_eq!(entry.title, "fs/read");
        assert_eq!(entry.output.as_deref(), Some("content"));
        assert_eq!(state.tool_order, vec!["c1".to_string()]);
    }

    #[test]
    fn a_tool_result_without_a_call_is_ignored() {
        let state = AppState::default().fold(&GuiEvent::ToolResult {
            id: "unknown".into(),
            output: "orphan".into(),
        });
        assert!(state.tool_calls.is_empty());
    }

    #[test]
    fn file_edits_are_recorded_in_order() {
        let state = AppState::default()
            .fold(&GuiEvent::FileEdit {
                path: "src/main.rs".into(),
                old: Some("a".into()),
                new: "b".into(),
            })
            .fold(&GuiEvent::FileEdit { path: "src/gui.rs".into(), old: None, new: "c".into() });
        assert_eq!(
            state.file_edits,
            vec![
                FileEditEntry { path: "src/main.rs".into(), old: Some("a".into()), new: "b".into() },
                FileEditEntry { path: "src/gui.rs".into(), old: None, new: "c".into() },
            ]
        );
    }

    #[test]
    fn done_closes_the_reply_and_sets_the_session_state() {
        let state = AppState::default()
            .fold(&GuiEvent::Text("done!".into()))
            .fold(&GuiEvent::Done);
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.messages[0].text, "done!");
        assert_eq!(state.session, SessionState::Finished);
    }

    #[test]
    fn error_records_the_message_and_closes_the_reply() {
        let state = AppState::default()
            .fold(&GuiEvent::Text("partial".into()))
            .fold(&GuiEvent::Error("boom".into()));
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.session, SessionState::Failed("boom".into()));
    }
}