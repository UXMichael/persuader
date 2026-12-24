//! Terminals for the user: a shell in the folder of a task, one per task.
//!
//! The user types here, not the agent, so nothing asks for approval; the
//! agent's commands go through its own tool. A shell starts only when the user
//! opens a terminal.
//!
//! The page draws the output more slowly than a program can write it. It
//! acknowledges what it has drawn, and [`Flow`] lets the shell wait for it.

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;
use tauri::ipc::Channel;

/// Bytes sent to the page that it has not drawn yet.
const MAX_PENDING: usize = 512 << 10;
/// Time for the last output after the shell has ended. A program that goes on
/// in the background may keep the terminal open.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a terminal reports to the page, in order.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalEvent {
    /// `bytes` is what the page acknowledges.
    Output { text: String, bytes: usize },
    /// The shell has ended.
    Exited { code: u32 },
}

type OnEvent = Arc<dyn Fn(TerminalEvent) + Send + Sync>;

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Size {
    rows: u16,
    cols: u16,
}

impl From<Size> for PtySize {
    fn from(size: Size) -> Self {
        Self {
            // Some programs cannot work with an empty screen.
            rows: size.rows.max(1),
            cols: size.cols.max(2),
            ..Default::default()
        }
    }
}

#[derive(Default)]
struct Pending {
    bytes: usize,
    /// The terminal is ending: nobody waits any more.
    unlimited: bool,
    /// The user closed it: the output is only read, not shown.
    closed: bool,
}

#[derive(Default)]
struct Flow {
    pending: Mutex<Pending>,
    changed: Condvar,
}

impl Flow {
    /// Waits until the page keeps up. False when nobody wants the output.
    fn send(&self, bytes: usize) -> bool {
        let mut pending = self
            .changed
            .wait_while(lock(&self.pending), |pending| {
                pending.bytes >= MAX_PENDING && !pending.unlimited
            })
            .unwrap_or_else(PoisonError::into_inner);
        pending.bytes += bytes;
        !pending.closed
    }

    fn acknowledge(&self, bytes: usize) {
        let mut pending = lock(&self.pending);
        pending.bytes = pending.bytes.saturating_sub(bytes);
        self.changed.notify_all();
    }

    fn end(&self, closed: bool) {
        let mut pending = lock(&self.pending);
        pending.unlimited = true;
        pending.closed |= closed;
        self.changed.notify_all();
    }
}

/// Turns output into text. A character can be split between two reads.
#[derive(Default)]
struct Decoder(Vec<u8>);

impl Decoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.0.extend_from_slice(bytes);
        let mut text = String::new();
        loop {
            match std::str::from_utf8(&self.0) {
                Ok(valid) => {
                    text.push_str(valid);
                    self.0.clear();
                    return text;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    text.push_str(&String::from_utf8_lossy(&self.0[..valid]));
                    let Some(invalid) = error.error_len() else {
                        // The rest of the character follows.
                        self.0.drain(..valid);
                        return text;
                    };
                    text.push(char::REPLACEMENT_CHARACTER);
                    self.0.drain(..valid + invalid);
                }
            }
        }
    }
}

/// ConPTY asks where the cursor is before it shows anything, and waits for the
/// answer without end. The page may be gone or still loading, so it
/// is answered here, and the page, which would answer again, never sees it. Later
/// questions of programs are answered by ConPTY itself.
const CURSOR_QUESTION: &str = "\x1b[6n";
/// The screen is still empty.
const CURSOR_ANSWER: &str = "\x1b[1;1R";

/// Takes the question out of the output. True when it was there.
fn take_cursor_question(output: &mut String) -> bool {
    let Some(at) = output.find(CURSOR_QUESTION) else {
        return false;
    };
    output.replace_range(at..at + CURSOR_QUESTION.len(), "");
    true
}

struct Terminal {
    id: u64,
    folder: PathBuf,
    /// Dropping it closes the terminal, on Windows with everything in it.
    master: Box<dyn MasterPty + Send>,
    /// What the user types; a thread writes it, as the shell may not read.
    input: mpsc::Sender<String>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    flow: Arc<Flow>,
}

impl Terminal {
    fn end(mut self) {
        // First, because Windows waits for the output to be read.
        self.flow.end(true);
        let _ = self.killer.kill();
    }
}

type Open = Arc<Mutex<HashMap<String, Terminal>>>;

/// The terminals of all tasks, by the id the page gave the task.
#[derive(Default)]
pub struct Terminals {
    open: Open,
    next_id: AtomicU64,
}

impl Terminals {
    /// Starts `command` in place of the current terminal of the task.
    fn start(
        &self,
        task: &str,
        folder: &Path,
        mut command: CommandBuilder,
        size: Size,
        on_event: OnEvent,
    ) -> anyhow::Result<u64> {
        self.close(task);
        command.cwd(folder);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let pair = native_pty_system().openpty(size.into())?;
        let mut child = pair.slave.spawn_command(command)?;
        // Otherwise the output would never end.
        drop(pair.slave);
        let killer = child.clone_killer();
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;

        let (input, typed) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for text in typed {
                if writer.write_all(text.as_bytes()).is_err() || writer.flush().is_err() {
                    break;
                }
            }
        });

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let flow = Arc::new(Flow::default());
        // Only ConPTY asks on its own; elsewhere the question is a program's.
        let mut asked = cfg!(windows).then(|| input.clone());
        let replaced = lock(&self.open).insert(
            task.to_string(),
            Terminal {
                id,
                folder: folder.to_path_buf(),
                master: pair.master,
                input,
                killer,
                flow: Arc::clone(&flow),
            },
        );
        // Started at the same time for the same task.
        if let Some(replaced) = replaced {
            replaced.end();
        }

        let (read, drained) = mpsc::channel::<()>();
        let (output, show) = (Arc::clone(&flow), Arc::clone(&on_event));
        std::thread::spawn(move || {
            // Dropped at the end, which `drained` notices.
            let _read = read;
            let mut decoder = Decoder::default();
            let mut buffer = vec![0; 16 << 10];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(bytes) => {
                        let mut text = decoder.push(&buffer[..bytes]);
                        if let Some(input) = &asked
                            && take_cursor_question(&mut text)
                        {
                            let _ = input.send(CURSOR_ANSWER.to_string());
                            // Whoever holds it keeps the input open.
                            asked = None;
                        }
                        if output.send(bytes) {
                            show(TerminalEvent::Output { text, bytes });
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    // On Linux the end of the last program.
                    Err(_) => break,
                }
            }
        });

        let (open, task) = (Arc::clone(&self.open), task.to_string());
        std::thread::spawn(move || {
            let code = child.wait().map_or(1, |status| status.exit_code());
            flow.end(false);
            let _ = drained.recv_timeout(DRAIN_TIMEOUT);
            let ended = {
                let mut open = lock(&open);
                match open.get(&task) {
                    Some(terminal) if terminal.id == id => open.remove(&task),
                    // Closed by the user, who needs no news about it.
                    _ => return,
                }
            };
            // On Windows only this ends the output.
            drop(ended);
            let _ = drained.recv_timeout(DRAIN_TIMEOUT);
            on_event(TerminalEvent::Exited { code });
        });
        Ok(id)
    }

    fn close(&self, task: &str) {
        let terminal = lock(&self.open).remove(task);
        if let Some(terminal) = terminal {
            terminal.end();
        }
    }

    pub fn close_all(&self) {
        let tasks: Vec<String> = lock(&self.open).keys().cloned().collect();
        for task in tasks {
            self.close(&task);
        }
    }

    /// Whether a terminal was opened in `folder` or below it.
    pub fn works_in(&self, folder: &Path) -> bool {
        lock(&self.open)
            .values()
            .any(|terminal| terminal.folder.starts_with(folder))
    }

    /// The terminal `id` of the task, unless it has ended or was replaced.
    fn with<T>(&self, task: &str, id: u64, work: impl FnOnce(&Terminal) -> T) -> Option<T> {
        let open = lock(&self.open);
        open.get(task)
            .filter(|terminal| terminal.id == id)
            .map(work)
    }
}

/// The user's shell: PowerShell on Windows, like for the agent's commands, else
/// the login shell, which also reads the PATH that apps started from the macOS
/// Dock lack.
fn shell() -> CommandBuilder {
    if cfg!(windows) {
        let program = which::which("pwsh").unwrap_or_else(|_| PathBuf::from("powershell.exe"));
        let mut command = CommandBuilder::new(program);
        command.arg("-NoLogo");
        command
    } else {
        CommandBuilder::new_default_prog()
    }
}

/// Opens a terminal in `folder`, instead of the one the task has. Returns its
/// id, which the commands below need.
#[tauri::command]
pub async fn open_terminal(
    terminals: tauri::State<'_, Terminals>,
    task: String,
    folder: PathBuf,
    size: Size,
    on_event: Channel<TerminalEvent>,
) -> Result<u64, String> {
    crate::config::ensure_project(&folder).map_err(|error| format!("{error:#}"))?;
    let on_event = Arc::new(move |event| {
        let _ = on_event.send(event);
    });
    terminals
        .start(&task, &folder, shell(), size, on_event)
        .map_err(|error| format!("could not open a terminal: {error:#}"))
}

/// Passes on what the user types.
#[tauri::command]
pub fn write_terminal(terminals: tauri::State<'_, Terminals>, task: String, id: u64, text: String) {
    terminals.with(&task, id, |terminal| terminal.input.send(text));
}

#[tauri::command]
pub fn resize_terminal(terminals: tauri::State<'_, Terminals>, task: String, id: u64, size: Size) {
    terminals.with(&task, id, |terminal| terminal.master.resize(size.into()));
}

/// The page has drawn so many bytes of output.
#[tauri::command]
pub fn acknowledge_terminal(
    terminals: tauri::State<'_, Terminals>,
    task: String,
    id: u64,
    bytes: usize,
) {
    terminals.with(&task, id, |terminal| terminal.flow.acknowledge(bytes));
}

/// Ends the terminal of the task and what runs in it.
#[tauri::command]
pub async fn close_terminal(
    terminals: tauri::State<'_, Terminals>,
    task: String,
) -> Result<(), ()> {
    terminals.close(&task);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Size = Size { rows: 24, cols: 80 };

    fn events() -> (OnEvent, mpsc::Receiver<TerminalEvent>) {
        let (sender, receiver) = mpsc::channel();
        let on_event = Arc::new(move |event| {
            let _ = sender.send(event);
        });
        (on_event, receiver)
    }

    #[test]
    fn characters_split_between_reads_stay_whole() {
        let mut decoder = Decoder::default();
        let bytes = "a€b".as_bytes();
        assert_eq!(decoder.push(&bytes[..2]), "a");
        assert_eq!(decoder.push(&bytes[2..]), "€b");
        assert_eq!(decoder.push(b"x\xffy"), "x\u{fffd}y");
    }

    #[test]
    fn the_question_for_the_cursor_is_not_shown() {
        let mut output = "\x1b[?9001h\x1b[6nPS>\x1b[6n".to_string();
        assert!(take_cursor_question(&mut output));
        assert_eq!(output, "\x1b[?9001hPS>\x1b[6n");
        assert!(!take_cursor_question(&mut "PS>".to_string()));
    }

    /// Without the answer ConPTY stays silent.
    #[cfg(windows)]
    #[test]
    fn a_shell_starts_on_windows_without_an_answer_from_the_page() {
        let temp = tempfile::tempdir().unwrap();
        let (sender, done) = mpsc::channel();
        let folder = temp.path().to_path_buf();
        std::thread::spawn(move || {
            let terminals = Terminals::default();
            let cmd = || CommandBuilder::new("cmd.exe");
            // Closed and replaced at once, as React does it in development.
            let (on_event, _first) = events();
            terminals
                .start("a", &folder, cmd(), SIZE, on_event)
                .unwrap();
            terminals.close("a");
            let (on_event, _second) = events();
            terminals
                .start("a", &folder, cmd(), SIZE, on_event)
                .unwrap();
            let (on_event, events) = events();
            let id = terminals
                .start("a", &folder, cmd(), SIZE, on_event)
                .unwrap();
            terminals.with("a", id, |terminal| {
                let text = "echo made> made & exit 3\r".to_string();
                terminal.input.send(text).unwrap();
            });
            let _ = sender.send(finish(&events));
        });
        let (output, code) = done.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(code, 3, "{output}");
        assert!(output.contains("echo made"), "{output}");
        assert!(!output.contains(CURSOR_QUESTION), "{output}");
        assert!(temp.path().join("made").exists());
    }

    #[test]
    fn output_waits_for_the_page_until_the_terminal_ends() {
        let flow = Arc::new(Flow::default());
        assert!(flow.send(MAX_PENDING));
        let (sender, sent) = mpsc::channel();
        let other = Arc::clone(&flow);
        std::thread::spawn(move || {
            for _ in 0..2 {
                let _ = sender.send(other.send(MAX_PENDING));
            }
        });
        let wait = Duration::from_millis(50);
        assert!(sent.recv_timeout(wait).is_err());
        flow.acknowledge(MAX_PENDING);
        assert_eq!(sent.recv(), Ok(true));
        assert!(sent.recv_timeout(wait).is_err());
        flow.end(true);
        assert_eq!(sent.recv(), Ok(false));
    }

    /// Reads until the shell has ended; returns the output and the exit code.
    fn finish(events: &mpsc::Receiver<TerminalEvent>) -> (String, u32) {
        let mut output = String::new();
        loop {
            match events.recv_timeout(Duration::from_secs(10)).unwrap() {
                TerminalEvent::Output { text, .. } => output.push_str(&text),
                TerminalEvent::Exited { code } => return (output, code),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_works_in_the_folder_of_the_task() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let terminals = Terminals::default();
        let (on_event, events) = events();
        let id = terminals
            .start("a", &folder, CommandBuilder::new("sh"), SIZE, on_event)
            .unwrap();
        assert!(terminals.works_in(&folder) && !terminals.works_in(&folder.join("x")));
        let size = Size {
            rows: 30,
            cols: 100,
        };
        terminals.with("a", id, |terminal| {
            terminal.master.resize(size.into()).unwrap();
            let text = "pwd; stty size; touch made; exit 3\n".to_string();
            terminal.input.send(text).unwrap();
        });
        let (output, code) = finish(&events);
        assert_eq!(code, 3);
        assert!(output.contains(&*folder.to_string_lossy()), "{output}");
        assert!(output.contains("30 100"), "{output}");
        assert!(folder.join("made").exists());
        assert!(!terminals.works_in(&folder));
    }

    #[cfg(unix)]
    #[test]
    fn a_closed_terminal_ends_its_program_and_reports_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let terminals = Terminals::default();
        let mut command = CommandBuilder::new("sh");
        command.args([
            "-c",
            "echo x >> log; echo ready; while true; do sleep 0.05; echo x >> log; done",
        ]);
        let (on_event, events) = events();
        let first = terminals
            .start("a", temp.path(), command, SIZE, on_event)
            .unwrap();
        let TerminalEvent::Output { text, .. } = events.recv().unwrap() else {
            panic!("ended");
        };
        assert!(text.contains("ready"));

        // The next one takes its place; what is meant for the old one is dropped.
        let (on_event, next) = self::events();
        let command = CommandBuilder::new("cat");
        terminals
            .start("a", temp.path(), command, SIZE, on_event)
            .unwrap();
        assert!(terminals.with("a", first, |_| ()).is_none());
        std::thread::sleep(Duration::from_millis(600));
        let size = || std::fs::metadata(temp.path().join("log")).unwrap().len();
        let before = size();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(size(), before);
        let exited = |event| matches!(event, TerminalEvent::Exited { .. });
        assert!(!events.try_iter().any(exited));
        terminals.close_all();
        assert!(!terminals.works_in(temp.path()));
        std::thread::sleep(Duration::from_millis(600));
        assert!(!next.try_iter().any(exited));
    }
}
