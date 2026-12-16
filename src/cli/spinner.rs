//! "Thinking" indicator shown while the model works on an answer.
//!
//! The spinner runs on its own thread so it keeps turning while the async
//! request waits, and it draws on stderr so stdout stays clean for piped
//! output. It clears its line with spaces and `\r` instead of ANSI escape
//! codes, which older Windows consoles do not understand.
//!
//! [`ThinkFilter`] hides `<think>...</think>` reasoning that local models
//! (Qwen3, DeepSeek R1 on Ollama or LM Studio) stream as ordinary text; the
//! spinner keeps running until the actual answer starts.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const INTERVAL: Duration = Duration::from_millis(80);

/// A running spinner. Stopping (or dropping) it erases its line.
pub struct Spinner {
    stopped: Arc<AtomicBool>,
    /// Held while drawing or clearing, so the two never interleave.
    line: Arc<Mutex<usize>>,
    thread: Option<JoinHandle<()>>,
}

impl Spinner {
    pub fn start(label: &str) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let line = Arc::new(Mutex::new(0usize));
        let label = label.to_string();
        let thread = {
            let stopped = Arc::clone(&stopped);
            let line = Arc::clone(&line);
            std::thread::spawn(move || {
                let started = Instant::now();
                for frame in FRAMES.iter().cycle() {
                    {
                        let Ok(mut width) = line.lock() else { return };
                        if stopped.load(Ordering::SeqCst) {
                            return;
                        }
                        let text = frame_text(*frame, &label, started.elapsed());
                        let padding = (*width).saturating_sub(text.chars().count());
                        let mut stderr = std::io::stderr().lock();
                        let _ = write!(stderr, "\r{text}{}", " ".repeat(padding));
                        let _ = stderr.flush();
                        *width = text.chars().count();
                    }
                    std::thread::sleep(INTERVAL);
                }
            })
        };
        Self {
            stopped,
            line,
            thread: Some(thread),
        }
    }

    /// Stops the spinner and erases its line. Calling it again does nothing.
    pub fn stop(&mut self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut width) = self.line.lock()
            && *width > 0
        {
            let mut stderr = std::io::stderr().lock();
            let _ = write!(stderr, "\r{}\r", " ".repeat(*width));
            let _ = stderr.flush();
            *width = 0;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.stop();
    }
}

fn frame_text(frame: char, label: &str, elapsed: Duration) -> String {
    format!("{frame} {label}... ({}s)", elapsed.as_secs())
}

/// Splits streamed text into reasoning (`<think>...</think>` at the start of
/// the answer) and the visible answer.
#[derive(Debug, Default)]
pub struct ThinkFilter {
    state: ThinkState,
    pending: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum ThinkState {
    /// Not yet known whether the answer starts with a think block.
    #[default]
    Start,
    Thinking,
    Answer,
}

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

impl ThinkFilter {
    /// Takes the next streamed fragment and returns the text to show now.
    pub fn push(&mut self, fragment: &str) -> String {
        if self.state == ThinkState::Answer {
            return fragment.to_string();
        }
        self.pending.push_str(fragment);
        loop {
            match self.state {
                ThinkState::Start => {
                    let trimmed = self.pending.trim_start();
                    if let Some(rest) = trimmed.strip_prefix(OPEN) {
                        self.pending = rest.to_string();
                        self.state = ThinkState::Thinking;
                    } else if !trimmed.is_empty() && !OPEN.starts_with(trimmed) {
                        self.state = ThinkState::Answer;
                        return std::mem::take(&mut self.pending);
                    } else {
                        return String::new();
                    }
                }
                ThinkState::Thinking => match self.pending.find(CLOSE) {
                    Some(end) => {
                        let rest = self.pending[end + CLOSE.len()..].trim_start().to_string();
                        self.pending.clear();
                        self.state = ThinkState::Answer;
                        return rest;
                    }
                    None => {
                        // Keep only what could be the start of the closing tag.
                        let keep = (1..CLOSE.len())
                            .rev()
                            .find(|len| self.pending.ends_with(&CLOSE[..*len]))
                            .unwrap_or(0);
                        let cut = self.pending.len() - keep;
                        self.pending.drain(..cut);
                        return String::new();
                    }
                },
                ThinkState::Answer => return std::mem::take(&mut self.pending),
            }
        }
    }

    /// Text held back at the end of the stream (a short answer that looked
    /// like the start of `<think>`).
    pub fn finish(&mut self) -> String {
        match self.state {
            ThinkState::Start => {
                self.state = ThinkState::Answer;
                std::mem::take(&mut self.pending)
            }
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(fragments: &[&str]) -> String {
        let mut filter = ThinkFilter::default();
        let mut shown: String = fragments.iter().map(|f| filter.push(f)).collect();
        shown.push_str(&filter.finish());
        shown
    }

    #[test]
    fn plain_answers_pass_through() {
        assert_eq!(run(&["Hello", " world"]), "Hello world");
        assert_eq!(run(&["<", "b>bold</b>"]), "<b>bold</b>");
        assert_eq!(run(&["<thi"]), "<thi");
    }

    #[test]
    fn think_blocks_are_hidden_even_when_split() {
        assert_eq!(
            run(&["<th", "ink>I should ", "say hi</th", "ink>\n\nHi!"]),
            "Hi!"
        );
        assert_eq!(run(&["\n<think>x</think>", "Answer"]), "Answer");
        let mut filter = ThinkFilter::default();
        assert_eq!(filter.push("<think>hmm"), "");
        assert_eq!(filter.push("</think>ok"), "ok");
        assert_eq!(
            filter.push(" <think>later</think>"),
            " <think>later</think>"
        );
    }

    #[test]
    fn spinner_text_shows_label_and_seconds() {
        assert_eq!(
            frame_text('⠋', "Thinking", Duration::from_millis(3200)),
            "⠋ Thinking... (3s)"
        );
        let mut spinner = Spinner::start("Thinking");
        spinner.stop();
        spinner.stop();
    }
}
