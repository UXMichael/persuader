//! Stored sessions for `session/load`, `session/list` and `session/delete`.
//!
//! Every session of an ACP client is written to `sessions/` in the state
//! directory, one file per session with one JSON value per line:
//!
//! 1. what `session/list` shows, so that listing reads only one line per file
//! 2. the state of the coder: mode, files in the chat, messages for the model
//! 3. the `session/update`s to replay, one per line
//!
//! The updates are kept apart from the messages because the model's history is
//! trimmed and summarized, while the user expects to see what was said.
//! Tool permissions and undo steps are not stored: they end with the session.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cli::commands::parse_command;
use crate::coders::Coder;
use crate::llm::ChatMessage;

/// The oldest sessions beyond this number are deleted.
const MAX_SESSIONS: usize = 100;
/// The oldest updates beyond this size are dropped.
const MAX_BYTES: usize = 4 << 20;
/// An edit with more text is stored without its diff.
const MAX_DIFF_BYTES: usize = 256 << 10;
const MAX_TITLE_CHARS: usize = 80;

/// The directory of the stored sessions.
#[derive(Clone)]
pub struct Store(pub PathBuf);

/// A session read from its file.
pub struct Stored {
    title: Option<String>,
    shortened: bool,
    state: Value,
    pub updates: Vec<Value>,
}

impl Store {
    /// Ids come from the client, so they must not lead to other files.
    fn path(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty()
            || id.len() > 100
            || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            bail!("invalid session id");
        }
        Ok(self.0.join(format!("{id}.jsonl")))
    }

    /// Path and time of the last change, newest first.
    fn files(&self) -> Vec<(PathBuf, SystemTime)> {
        let mut files: Vec<_> = fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            .filter_map(|path| Some((path.clone(), path.metadata().ok()?.modified().ok()?)))
            .collect();
        files.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
        files
    }

    /// The `SessionInfo`s, newest first; `cwd` keeps those of one directory.
    pub fn list(&self, cwd: Option<&Path>) -> Vec<Value> {
        self.files()
            .into_iter()
            .filter_map(|(path, _)| {
                let mut line = String::new();
                BufReader::new(fs::File::open(path).ok()?)
                    .read_line(&mut line)
                    .ok()?;
                let head: Value = serde_json::from_str(&line).ok()?;
                let info = head.get("info")?;
                let stored = Path::new(info.get("cwd")?.as_str()?);
                cwd.is_none_or(|cwd| same_dir(cwd, stored))
                    .then(|| info.clone())
            })
            .collect()
    }

    /// `None` when there is no such session.
    pub fn load(&self, id: &str) -> Result<Option<Stored>> {
        let path = self.path(id)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        let mut lines = text.lines().map(serde_json::from_str::<Value>);
        let mut next = || {
            lines
                .next()
                .context("the stored session is incomplete")?
                .context("the stored session is damaged")
        };
        let (head, state) = (next()?, next()?);
        let updates = lines
            .collect::<Result<_, _>>()
            .context("the stored session is damaged")?;
        Ok(Some(Stored {
            title: head["info"]["title"].as_str().map(str::to_string),
            shortened: head["shortened"] == true,
            state,
            updates,
        }))
    }

    /// Deletes a session; one that does not exist is no error.
    pub fn delete(&self, id: &str) -> Result<()> {
        let path = self.path(id)?;
        match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(error).with_context(|| format!("could not delete {}", path.display()))
            }
            _ => Ok(()),
        }
    }

    /// Replaces the file at once, so a crash never leaves half a session.
    fn write(&self, id: &str, text: &str) -> Result<()> {
        let path = self.path(id)?;
        fs::create_dir_all(&self.0)?;
        if !path.exists() {
            for (old, _) in self.files().into_iter().skip(MAX_SESSIONS - 1) {
                let _ = fs::remove_file(old);
            }
        }
        let temp = path.with_extension("tmp");
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // A conversation can quote private files.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&temp)?.write_all(text.as_bytes())?;
        fs::rename(&temp, &path)?;
        Ok(())
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

impl Stored {
    /// Sets mode, files and messages; files that are gone are left out.
    pub fn restore(&self, coder: &mut Coder) {
        if let Some(mode) = self.state["mode"].as_str() {
            coder.chat_mode = mode.to_string();
        }
        let list = |key: &str| self.state[key].as_array().into_iter().flatten();
        coder.files.clear();
        coder.read_only_files.clear();
        for file in list("files") {
            if let Some(path) = file["path"].as_str().map(PathBuf::from)
                && path.is_file()
            {
                coder.add_file(path, file["readOnly"] == true);
            }
        }
        coder.messages = list("messages")
            .filter_map(|message| {
                Some(ChatMessage::new(
                    message["role"].as_str()?,
                    message["content"].as_str()?,
                ))
            })
            .collect();
    }

    /// The model that was chosen for this session.
    pub fn model(&self) -> Option<String> {
        self.state["model"].as_str().map(str::to_string)
    }

    /// The number the next tool call id starts from.
    pub fn next_tool_call(&self) -> u64 {
        self.state["nextToolCall"].as_u64().unwrap_or(0)
    }
}

#[derive(Default)]
struct Recorded {
    title: Option<String>,
    shortened: bool,
    updates: Vec<Value>,
}

/// Collects what one session shows and writes it to its file.
pub struct Recorder {
    /// `None`: this session is not stored (any more).
    store: Mutex<Option<Store>>,
    recorded: Mutex<Recorded>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Recorder {
    pub fn new(store: Option<Store>, stored: Option<Stored>) -> Self {
        let recorded = stored.map(|stored| Recorded {
            title: stored.title,
            shortened: stored.shortened,
            updates: stored.updates,
        });
        Self {
            store: Mutex::new(store),
            recorded: Mutex::new(recorded.unwrap_or_default()),
        }
    }

    /// The updates that show the conversation so far.
    pub fn replay(&self) -> Vec<Value> {
        let recorded = lock(&self.recorded);
        let note = recorded
            .shortened
            .then(|| chunk("agent_message_chunk", "*Earlier messages are not stored.*"));
        note.into_iter()
            .chain(recorded.updates.iter().cloned())
            .collect()
    }

    /// Adds the user's message; returns the title when it sets a new one.
    pub fn user_message(&self, text: &str) -> Option<String> {
        self.record(&chunk("user_message_chunk", text));
        let mut recorded = lock(&self.recorded);
        if recorded.title.is_some() || parse_command(text).is_some() {
            return None;
        }
        let line = text.lines().find(|line| !line.trim().is_empty())?.trim();
        let mut title: String = line.chars().take(MAX_TITLE_CHARS).collect();
        if title.len() < line.len() {
            title.push('…');
        }
        recorded.title = Some(title.clone());
        Some(title)
    }

    pub fn record(&self, update: &Value) {
        if lock(&self.store).is_none() {
            return;
        }
        let kind = update["sessionUpdate"].as_str().unwrap_or("");
        let updates = &mut lock(&self.recorded).updates;
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let text = update["content"]["text"].as_str().unwrap_or("");
                if let Some(last) = updates.last_mut()
                    && last["sessionUpdate"] == kind
                    && let Value::String(all) = &mut last["content"]["text"]
                {
                    all.push_str(text);
                    return;
                }
                updates.push(update.clone());
            }
            "user_message_chunk" | "tool_call_update" => updates.push(update.clone()),
            "tool_call" => {
                let diff = &update["content"][0];
                let size = |key: &str| diff[key].as_str().map_or(0, str::len);
                let mut update = update.clone();
                if size("oldText") + size("newText") > MAX_DIFF_BYTES {
                    let text = json!({"type": "text", "text": "The diff was too large to store."});
                    update["content"] = json!([{"type": "content", "content": text}]);
                }
                updates.push(update);
            }
            // The rest describes the state, not the conversation.
            _ => {}
        }
    }

    /// Stops storing this session, which was deleted.
    pub fn forget(&self) {
        *lock(&self.store) = None;
    }

    /// Writes the session if anything was said in it. The model is stored only
    /// if it is not the default: others follow the config.
    pub fn save(
        &self,
        id: &str,
        cwd: &Path,
        coder: &Coder,
        default_model: &str,
        next_tool_call: u64,
    ) -> Result<()> {
        let store = lock(&self.store);
        let Some(store) = store.as_ref() else {
            return Ok(());
        };
        let mut recorded = lock(&self.recorded);
        if recorded.updates.is_empty() {
            return Ok(());
        }
        let mut lines: Vec<String> = recorded.updates.iter().map(Value::to_string).collect();
        let mut size: usize = lines.iter().map(String::len).sum();
        let dropped = lines
            .iter()
            .take_while(|line| {
                let drop = size > MAX_BYTES;
                if drop {
                    size -= line.len();
                }
                drop
            })
            .count();
        if dropped > 0 {
            lines.drain(..dropped);
            recorded.updates.drain(..dropped);
            recorded.shortened = true;
        }
        let head = json!({
            "version": 1,
            "shortened": recorded.shortened,
            "info": {
                "sessionId": id,
                "cwd": cwd.to_string_lossy(),
                "title": recorded.title,
                "updatedAt": now(),
            },
        });
        let files: Vec<Value> = coder
            .files
            .iter()
            .map(|file| {
                json!({
                    "path": file.to_string_lossy(),
                    "readOnly": coder.read_only_files.contains(file),
                })
            })
            .collect();
        let messages: Vec<Value> = coder
            .messages
            .iter()
            .map(|message| json!({"role": message.role, "content": message.content}))
            .collect();
        let state = json!({
            "mode": coder.chat_mode,
            "model": Some(&coder.model.name).filter(|model| *model != default_model),
            "files": files,
            "messages": messages,
            "nextToolCall": next_tool_call,
        });
        let text = format!("{head}\n{state}\n{}\n", lines.join("\n"));
        store
            .write(id, &text)
            .with_context(|| format!("could not store the session in {}", store.0.display()))
    }
}

fn chunk(kind: &str, text: &str) -> Value {
    json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}})
}

fn now() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    iso_8601(now.map_or(0, |now| now.as_secs()))
}

/// Seconds since 1970 as ISO 8601 in UTC.
fn iso_8601(seconds: u64) -> String {
    // Years that start in March have the leap day at their end; an era is the
    // 400 years after which the calendar repeats.
    let days = seconds / 86_400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = era * 400 + year + u64::from(month <= 2);
    let (hour, minute) = (seconds / 3_600 % 24, seconds / 60 % 60);
    let second = seconds % 60;
    format!("{year:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_iso_8601() {
        assert_eq!(iso_8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_8601(951_782_399), "2000-02-28T23:59:59Z");
        assert_eq!(iso_8601(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_8601(1_798_761_599), "2026-12-31T23:59:59Z");
    }

    #[test]
    fn ids_cannot_leave_the_directory() {
        let store = Store(PathBuf::from("sessions"));
        for id in ["", "../x", "a/b", "a\\b", "c:x", "a.b"] {
            assert!(store.path(id).is_err(), "{id}");
        }
        assert!(store.path("persuader-1f-2").is_ok());
    }

    #[test]
    fn long_sessions_lose_their_start_and_large_diffs() {
        let recorder = Recorder::new(Some(Store(PathBuf::new())), None);
        let big = "x".repeat(MAX_DIFF_BYTES + 1);
        recorder.record(&json!({
            "sessionUpdate": "tool_call",
            "content": [{"type": "diff", "oldText": null, "newText": big}],
        }));
        assert_eq!(recorder.replay()[0]["content"][0]["type"], "content");

        let temp = tempfile::tempdir().unwrap();
        let store = Store(temp.path().join("sessions"));
        let recorder = Recorder::new(Some(store.clone()), None);
        recorder.user_message("first");
        for _ in 0..3 {
            recorder.user_message(&"y".repeat(MAX_BYTES / 2 - 200));
        }
        let coder = Coder::new(
            temp.path().to_path_buf(),
            crate::llm::models::ModelSettings::from_name("sonnet", None),
            Box::new(crate::llm::MockBackend::new(Vec::<String>::new())),
            None,
        );
        recorder.save("a", temp.path(), &coder, "", 0).unwrap();
        let stored = store.load("a").unwrap().unwrap();
        assert_eq!(stored.updates.len(), 2);
        // The title is still the one of the first message.
        assert_eq!(store.list(None)[0]["title"], "first");
        let replay = Recorder::new(None, Some(stored)).replay();
        assert!(replay[0].to_string().contains("not stored"));
    }

    #[test]
    fn only_the_newest_sessions_are_kept() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store(temp.path().to_path_buf());
        for number in 0..MAX_SESSIONS + 2 {
            store.write(&format!("s{number}"), "{}\n").unwrap();
        }
        assert_eq!(store.files().len(), MAX_SESSIONS);
    }
}
