//! Keeps apart what agents say that work at the same time.
//!
//! Text arrives in small pieces. The agent that speaks is shown at once; what others
//! say meanwhile waits until it calls a tool or has finished. So every paragraph stays
//! in one piece, and one agent alone streams as always.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::cli::spinner::ThinkFilter;
use crate::coders::CoderObserver;
use crate::llm::ToolCallRequest;

/// Something an agent said while another one was speaking.
struct Waiting {
    agent: String,
    text: String,
    /// The text begins with who speaks.
    named: bool,
    ended: bool,
}

#[derive(Default)]
struct State {
    speaker: Option<String>,
    /// Whose text was shown last.
    last: Option<String>,
    waiting: Vec<Waiting>,
}

/// Where all agents of a team speak.
pub struct Voices {
    observer: Arc<dyn CoderObserver>,
    state: Mutex<State>,
}

impl Voices {
    pub fn new(observer: Arc<dyn CoderObserver>) -> Arc<Self> {
        Arc::new(Self {
            observer,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn show(&self, state: &mut State, agent: &str, text: &str, named: bool) {
        let other = state.last.as_deref().is_some_and(|last| last != agent);
        if other && !named {
            self.observer.thought(&format!("\n\n[{agent}]\n\n"));
        }
        self.observer.thought(text);
        state.last = Some(agent.to_string());
    }

    fn say(&self, agent: &str, text: &str, named: bool) {
        if text.is_empty() {
            return;
        }
        let mut state = self.state();
        if state
            .speaker
            .as_deref()
            .is_none_or(|speaker| speaker == agent)
        {
            state.speaker = Some(agent.to_string());
            self.show(&mut state, agent, text, named);
            return;
        }
        let open = state
            .waiting
            .iter_mut()
            .find(|waiting| waiting.agent == agent && !waiting.ended);
        match open {
            Some(waiting) => waiting.text.push_str(text),
            None => state.waiting.push(Waiting {
                agent: agent.to_string(),
                text: text.to_string(),
                named,
                ended: false,
            }),
        }
    }

    /// The agent does something else now, so that the others can be shown.
    fn pause(&self, agent: &str) {
        let mut state = self.state();
        if state.speaker.as_deref() != Some(agent) {
            for waiting in &mut state.waiting {
                waiting.ended |= waiting.agent == agent;
            }
            return;
        }
        self.next(&mut state);
    }

    /// Shows what has waited, up to an agent that has not finished: it speaks now.
    fn next(&self, state: &mut State) {
        state.speaker = None;
        while state.speaker.is_none() && !state.waiting.is_empty() {
            let waiting = state.waiting.remove(0);
            self.show(state, &waiting.agent, &waiting.text, waiting.named);
            if !waiting.ended {
                state.speaker = Some(waiting.agent);
            }
        }
    }

    /// The agent was stopped; nobody has to hear the rest.
    fn forget(&self, agent: &str) {
        let mut state = self.state();
        state.waiting.retain(|waiting| waiting.agent != agent);
        if state.speaker.as_deref() == Some(agent) {
            self.next(&mut state);
        }
    }
}

/// The observer of the member `agent`: its text is shown as thought.
pub struct MemberObserver {
    voices: Arc<Voices>,
    /// Gets everything but the text.
    observer: Arc<dyn CoderObserver>,
    agent: String,
    /// Hides reasoning, in the terminal.
    filter: Option<Mutex<ThinkFilter>>,
}

impl MemberObserver {
    pub fn new(voices: &Arc<Voices>, agent: &str) -> Self {
        let observer = voices.observer.for_agent(agent);
        Self {
            voices: Arc::clone(voices),
            observer: observer.unwrap_or_else(|| Arc::clone(&voices.observer)),
            agent: agent.to_string(),
            filter: None,
        }
    }

    pub fn without_reasoning(mut self) -> Self {
        self.filter = Some(Mutex::default());
        self
    }

    fn filter(&self) -> Option<MutexGuard<'_, ThinkFilter>> {
        let filter = self.filter.as_ref()?;
        Some(filter.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl CoderObserver for MemberObserver {
    fn text(&self, chunk: &str) {
        let visible = self.filter().map(|mut filter| filter.push(chunk));
        self.thought(visible.as_deref().unwrap_or(chunk));
    }

    fn thought(&self, chunk: &str) {
        self.voices.say(&self.agent, chunk, false);
    }

    fn announce(&self, text: &str) {
        self.voices.say(&self.agent, text, true);
    }

    fn pause(&self) {
        if let Some(mut filter) = self.filter() {
            let rest = std::mem::take(&mut *filter).finish();
            self.thought(&rest);
        }
        self.voices.pause(&self.agent);
    }

    fn stopped(&self) {
        self.voices.forget(&self.agent);
    }

    fn tool_call(&self, call: &ToolCallRequest, title: &str) {
        self.pause();
        self.observer.tool_call(call, title);
    }

    fn tool_result(&self, call: &ToolCallRequest, output: &str) {
        self.observer.tool_result(call, output);
    }

    fn file_edit(&self, path: &Path, old: Option<&str>, new: &str) {
        self.observer.file_edit(path, old, new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Heard(Mutex<String>);

    impl CoderObserver for Heard {
        fn text(&self, chunk: &str) {
            self.0.lock().unwrap().push_str(chunk);
        }
    }

    #[test]
    fn agents_do_not_interrupt_each_other() {
        let heard = Arc::new(Heard::default());
        let voices = Voices::new(heard.clone());
        let take = || std::mem::take(&mut *heard.0.lock().unwrap());
        let [a, b, c] = ["a", "b", "c"].map(|name| MemberObserver::new(&voices, name));
        a.announce("[lead → a] ");
        b.announce("[lead → b] ");
        a.text("one ");
        b.text("two ");
        c.text("three");
        c.pause();
        a.text("four");
        assert_eq!(take(), "[lead → a] one four");
        // From now on `b` is shown at once, and `c` waits for it.
        a.pause();
        b.text("five");
        assert_eq!(take(), "[lead → b] two five");
        a.text("six");
        b.pause();
        assert_eq!(take(), "\n\n[c]\n\nthree\n\n[a]\n\nsix");
        b.text("never shown");
        b.stopped();
        a.stopped();
        c.text("seven");
        assert_eq!(take(), "\n\n[c]\n\nseven");
    }

    #[test]
    fn the_terminal_hides_the_reasoning_of_every_reply() {
        let heard = Arc::new(Heard::default());
        let member = MemberObserver::new(&Voices::new(heard.clone()), "a").without_reasoning();
        for _ in 0..2 {
            member.text("<think>hm</think>ok ");
            member.pause();
        }
        assert_eq!(*heard.0.lock().unwrap(), "ok ok ");
    }
}
