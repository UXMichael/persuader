//! The egui chat window: an eframe `App` that streams one Coder session.
//!
//! Phase 3 of the GUI plan. The window owns the [`Coder`], the receiving end
//! of the observer channel and an embedded tokio runtime, because eframe owns
//! the main thread on every platform (see the plan's "Runtime placement"):
//! model work is spawned on that runtime and its progress reaches the UI only
//! through the crossbeam channel, so the egui loop never blocks.
//!
//! Per prompt: `Coder::send` runs as a task on the embedded runtime; the
//! [`GuiObserver`](crate::gui::observer::GuiObserver) attached to the Coder
//! pushes [`GuiEvent`]s; `update` drains them into [`AppState`] each frame and
//! repaints while a session runs or events arrive.
//!
//! Non-goals per the plan: session management and a file management UI.

use std::sync::Arc;

use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use crate::coders::Coder;
use crate::gui::state::{AppState, GuiEvent, SessionState};

/// Drain every queued observer event into `state`.
///
/// Returns how many events were folded. Pure apart from the channel reads, so
/// it is unit-testable without a window.
pub(crate) fn drain_events(
    rx: &crossbeam_channel::Receiver<GuiEvent>,
    state: &mut AppState,
) -> usize {
    let mut drained = 0;
    while let Ok(event) = rx.try_recv() {
        *state = state.clone().fold(&event);
        drained += 1;
    }
    drained
}

/// The egui chat application. See the [module docs](self) for the flow.
pub(crate) struct PersuaderApp {
    /// Folded session state; the render reads it, `update` writes it.
    state: AppState,
    /// The session under test. `send` needs `&mut`, so the Coder lives behind
    /// a mutex the spawned task holds only while it runs.
    coder: Arc<std::sync::Mutex<Coder>>,
    /// The observer channel the app drains each frame.
    events: crossbeam_channel::Receiver<GuiEvent>,
    /// The sending end of the same channel, so a finished turn reports its
    /// outcome through the event stream like every other event.
    sender: crossbeam_channel::Sender<GuiEvent>,
    /// The runtime the prompt tasks run on. Held by the app so dropping the
    /// window drops the runtime and the in-flight task with it.
    runtime: tokio::runtime::Runtime,
    /// A turn is in flight: set when a prompt spawns, cleared when its
    /// `Done`/`Error` event is folded. Drives the Send button and the
    /// repaint loop; the runtime field holds the actual executor.
    turn_running: bool,
    /// The current input line.
    input: String,
    /// Markdown parse cache for the transcript.
    cache: CommonMarkCache,
    /// Set when the user pressed Send; consumed by the next `update` so the
    /// widget callback itself stays trivial.
    pending_prompt: Option<String>,
}

impl PersuaderApp {
    /// Build the app around a pre-built Coder and its observer channel.
    ///
    /// Owning the Coder (rather than constructing one here) keeps this type a
    /// thin view over an already-wired session, the smallest surface Phase 3
    /// needs. The runtime is created here because eframe owns the main thread
    /// on every platform and the model call must not run on it.
    pub(crate) fn new(
        coder: Arc<std::sync::Mutex<Coder>>,
        events: crossbeam_channel::Receiver<GuiEvent>,
        sender: crossbeam_channel::Sender<GuiEvent>,
    ) -> Self {
        let runtime = tokio::runtime::Runtime::new()
            .expect("failed to create tokio runtime for the GUI");
        Self {
            state: AppState::default(),
            coder,
            events,
            sender,
            runtime,
            turn_running: false,
            input: String::new(),
            cache: CommonMarkCache::default(),
            pending_prompt: None,
        }
    }

    /// Queue the current input as a prompt. Ignored when empty or busy.
    ///
    /// "Idle" means no turn is in flight: the session state is only reset to
    /// `Running` when a prompt spawns, so `Finished`/`Failed` stay idle (the
    /// Coder keeps its history and takes the next prompt).
    fn send_prompt(&mut self) {
        let prompt = self.input.trim().to_string();
        if prompt.is_empty() || self.turn_running {
            return;
        }
        self.input.clear();
        self.pending_prompt = Some(prompt);
    }

    /// Spawn the queued prompt on the embedded runtime.
    ///
    /// The task locks the Coder, streams one turn and finishes; the observer
    /// events come back through the channel regardless of which thread runs
    /// first. The turn closes on the `Done`/`Error` event the task itself
    /// pushes last.
    fn spawn_prompt(&mut self, prompt: String) {
        // Clone everything the task needs first, so nothing borrows `self`
        // once the task moves.
        let coder = self.coder.clone();
        // The turn outcome pushes through the second sender end, because the
        // receiver end held by the app cannot send.
        let events = self.sender.clone();
        let runtime = self.runtime.handle().clone();
        // Spawn on the embedded runtime, not tokio's global one: the app owns
        // this executor and dropping the window drops it (and the turn with
        // it), per the plan's runtime placement.
        runtime.spawn(async move {
            // `Coder::send` is a local future (`MutexGuard` is not `Send`), so
            // the spawned task is only a Send wrapper: `block_in_place` runs
            // the blocking `block_on` on this worker thread, and the lock is
            // taken and dropped entirely inside it — nothing non-Send is held
            // across an await.
            tokio::task::block_in_place(move || {
                tokio::runtime::Handle::current().block_on(async move {
                    let mut coder = match coder.lock() {
                        Ok(coder) => coder,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    let outcome = coder.send(&prompt).await;
                    // Close the turn: `Done` ends the session state and lets
                    // the app stop repainting. A failure never reaches the
                    // observer, so it goes through the same channel.
                    match outcome {
                        Ok(_) => {
                            let _ = events.send(GuiEvent::Done);
                        }
                        Err(error) => {
                            let _ = events.send(GuiEvent::Error(error.to_string()));
                        }
                    }
                })
            });
        });
        // The task itself is always accepted (multi-thread runtime, no limit);
        // a real turn failure surfaces as an Error event from inside the task.
    }

    /// Render the conversation as Markdown.
    fn render_transcript(&mut self, ui: &mut egui::Ui) {
        if self.state.messages.is_empty() && self.state.current.text.is_empty() {
            ui.colored_label(
                egui::Color32::GRAY,
                "No conversation yet. Type a prompt below and press Send.",
            );
            return;
        }
        for message in &self.state.messages {
            CommonMarkViewer::new().show(ui, &mut self.cache, &message.text);
        }
        // The reply still streaming: render it in a group so it reads as one
        // block while it grows.
        if !self.state.current.text.is_empty() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                CommonMarkViewer::new().show(ui, &mut self.cache, &self.state.current.text);
            });
        }
    }

    /// Render the status line and the input controls.
    fn render_status_and_input(&mut self, ui: &mut egui::Ui) {
        let (color, label) = match &self.state.session {
            SessionState::Running => (egui::Color32::YELLOW, "running...".to_string()),
            SessionState::Finished => (egui::Color32::GREEN, "done".to_string()),
            SessionState::Failed(error) => (egui::Color32::RED, format!("failed: {error}")),
        };
        ui.horizontal(|ui| {
            ui.colored_label(color, label);
        });
        ui.separator();

        // Input line; Send is enabled only while the session is idle.
        let text_response = ui.text_edit_multiline(&mut self.input);
        let send = ui.add_enabled(!self.turn_running, egui::Button::new("Send"));
        let enter_submitted =
            text_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if send.clicked() || enter_submitted {
            self.send_prompt();
        }
    }
}

impl eframe::App for PersuaderApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Drain observer events before rendering so the frame shows the latest
        // state; one drain per frame coalesces the event bursts (plan section 9).
        let drained = drain_events(&self.events, &mut self.state);

        // A Done/Error event closes the in-flight turn: it ends the session
        // state and stops the repaint loop. Checked before the spawn below so
        // a queued prompt always starts a fresh turn.
        if matches!(self.state.session, SessionState::Finished | SessionState::Failed(_)) {
            self.turn_running = false;
        }

        // Handle a queued prompt: flip to Running and spawn the turn.
        if let Some(prompt) = self.pending_prompt.take() {
            self.state.session = SessionState::Running;
            self.turn_running = true;
            self.spawn_prompt(prompt);
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                self.render_transcript(ui);
            });
        self.render_status_and_input(ui);

        // Keep repainting while a session runs or events are arriving, so the
        // transcript streams without waiting for user input.
        if drained > 0 || self.turn_running {
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The drain helper folds every queued event and reports the count.
    #[test]
    fn drain_events_folds_all_queued_events() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut state = AppState::default();

        assert_eq!(drain_events(&rx, &mut state), 0, "empty channel drains nothing");

        tx.try_send(GuiEvent::Text("hello".into())).unwrap();
        tx.try_send(GuiEvent::Text(" world".into())).unwrap();
        assert_eq!(drain_events(&rx, &mut state), 2);
        assert_eq!(state.current.text, "hello world");
        assert!(rx.is_empty());
    }

    /// A Done event closes a Running session.
    #[test]
    fn drain_events_done_finishes_session() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut state = AppState::default();
        state.session = SessionState::Running;

        tx.try_send(GuiEvent::Done).unwrap();
        assert_eq!(drain_events(&rx, &mut state), 1);
        assert_eq!(state.session, SessionState::Finished);
    }
}