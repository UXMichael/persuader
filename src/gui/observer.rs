//! `GuiObserver`: the coder's [`CoderObserver`] for the GUI. It pushes what
//! the session produces into a crossbeam channel the window (later phase)
//! drains each frame. Window-free and unit-testable by design: no egui, no
//! network, only channel pushes.
//!
//! The `egui::Context` clone and the repaint request come with the window in
//! Phase 3; everything the observer needs to record here is the sender.

#[cfg(feature = "gui")]
use std::path::Path;

#[cfg(feature = "gui")]
use crossbeam_channel::Sender;

#[cfg(feature = "gui")]
use crate::coders::CoderObserver;
#[cfg(feature = "gui")]
use crate::gui::state::{display_path, GuiEvent};
#[cfg(feature = "gui")]
use crate::llm::ToolCallRequest;

/// Pushes session events into the GUI channel. Cheap to clone (`Arc` inside,
/// the channel sender is `Send + Sync`), so the coder, the approver and the
/// window can all hold one.
#[derive(Clone)]
#[cfg(feature = "gui")]
pub(crate) struct GuiObserver {
    sender: Sender<GuiEvent>,
}

#[cfg(feature = "gui")]
impl GuiObserver {
    /// A new observer for the given channel, plus the receiver end the GUI
    /// drains (the two ends of one `bounded` channel).
    pub(crate) fn channel(
        capacity: usize,
    ) -> (Self, crossbeam_channel::Receiver<GuiEvent>) {
        let (sender, receiver) = crossbeam_channel::bounded(capacity);
        (Self { sender }, receiver)
    }

    /// An observer for an existing sender (tests and future embedding).
    #[cfg(test)]
    pub(crate) fn new(sender: Sender<GuiEvent>) -> Self {
        Self { sender }
    }

    /// The sender end, so a component that owns the receiver (the window) can
    /// still report events through the same channel, e.g. a spawn failure.
    pub(crate) fn sender(&self) -> Sender<GuiEvent> {
        self.sender.clone()
    }

    /// Pushes an event, dropping it silently when the GUI side is gone:
    /// losing the display must never stop the session.
    fn push(&self, event: GuiEvent) {
        let _ = self.sender.try_send(event);
    }
}

#[cfg(feature = "gui")]
impl CoderObserver for GuiObserver {
    fn text(&self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.push(GuiEvent::Text(chunk.to_string()));
    }

    fn thought(&self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.push(GuiEvent::Thought(chunk.to_string()));
    }

    fn tool_call(&self, call: &ToolCallRequest, title: &str) {
        self.push(GuiEvent::ToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            title: title.to_string(),
            arguments: call.arguments.clone(),
        });
    }

    fn tool_result(&self, call: &ToolCallRequest, output: &str) {
        self.push(GuiEvent::ToolResult { id: call.id.clone(), output: output.to_string() });
    }

    fn file_edit(&self, path: &Path, old: Option<&str>, new: &str) {
        self.push(GuiEvent::FileEdit {
            path: display_path(path),
            old: old.map(str::to_string),
            new: new.to_string(),
        });
    }
}



#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::*;

    fn call(id: &str, name: &str) -> ToolCallRequest {
        ToolCallRequest { id: id.into(), name: name.into(), arguments: "{}".into() }
    }

    #[test]
    fn the_five_callbacks_produce_the_expected_event_sequence() {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let observer = GuiObserver::new(sender);

        observer.text("Let ");
        observer.text("me look");
        observer.thought("team member said: hold on");
        let req = call("c1", "read");
        observer.tool_call(&req, "read");
        observer.tool_result(&req, "file content");
        observer.file_edit(Path::new("src/main.rs"), Some("old"), "new");

        let events: Vec<GuiEvent> = receiver.try_iter().collect();
        assert_eq!(
            events,
            vec![
                GuiEvent::Text("Let ".into()),
                GuiEvent::Text("me look".into()),
                GuiEvent::Thought("team member said: hold on".into()),
                GuiEvent::ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    title: "read".into(),
                    arguments: "{}".into(),
                },
                GuiEvent::ToolResult { id: "c1".into(), output: "file content".into() },
                GuiEvent::FileEdit { path: "src/main.rs".into(), old: Some("old".into()), new: "new".into() },
            ]
        );
    }

    #[test]
    fn empty_text_chunks_are_not_pushed() {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let observer = GuiObserver::new(sender);

        observer.text("");
        observer.thought("");

        assert!(receiver.is_empty(), "empty chunks carry nothing to render");
    }

    #[test]
    fn the_observer_is_send_and_sync_and_cloneable() {
        let observer = GuiObserver::new(crossbeam_channel::unbounded().0);
        let clone = observer.clone();
        // Crossing a thread boundary is the point of Send + Sync here.
        std::thread::spawn(move || clone.text("from another thread")).join().unwrap();
        drop(observer);
        // The receiver must still exist; the sender outlived the observer.
    }

    #[test]
    fn the_sender_accessor_reports_through_the_same_channel() {
        let (observer, receiver) = GuiObserver::channel(8);
        let sender = observer.sender();
        sender.try_send(GuiEvent::Text("via sender".into())).unwrap();
        drop(sender);
        // The observer keeps pushing on its own sender end.
        observer.text("via observer");
        let events: Vec<GuiEvent> = receiver.try_iter().collect();
        assert_eq!(
            events,
            vec![
                GuiEvent::Text("via sender".into()),
                GuiEvent::Text("via observer".into()),
            ]
        );
    }

    #[test]
    fn a_full_or_closed_channel_never_panics_or_blocks_the_session() {
        let (sender, receiver) = crossbeam_channel::bounded(1);
        let observer = GuiObserver::new(sender);
        observer.text("first");
        // Channel is full now; this push must drop silently, not block or panic.
        observer.text("second");
        drop(receiver);
        observer.text("third");
    }
}