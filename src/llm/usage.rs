//! Tokens and estimated costs of all requests to models.
//!
//! Every request goes through [`Metered`], which adds it to the [`UsageMeter`]
//! of the session: besides the answers also commit messages, summaries and the
//! work of team members, which share the meter. The meter sums up the current
//! answer and the session and writes one line per request to a [`UsageLog`],
//! from which an overview over models, projects and days can be made, whatever
//! happens to the sessions.
//!
//! A request that fails or is cancelled is missing: only its end tells what it
//! used.

use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{ChatMessage, LlmBackend, LlmResponse, ToolSpec};
use crate::coders::{messages_tokens, tool_specs_tokens};
use crate::utils::{estimate_tokens, now_iso_8601};

/// The sum of some requests.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Usage {
    pub requests: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// The part of `prompt_tokens` the provider had in its cache.
    pub cached_tokens: u64,
    /// USD; `None` if no price is known.
    pub cost: Option<f64>,
    /// Requests that are missing in `cost`, because their price is not known.
    pub unpriced: u64,
    /// Requests with estimated tokens, because the server reported none.
    pub estimated: u64,
}

impl Usage {
    /// The usage of one request. Tokens the server did not report are estimated.
    fn of(response: &LlmResponse, messages: &[ChatMessage], tools: &[ToolSpec]) -> Self {
        let mut tokens = response.tokens;
        let estimated = tokens.input == 0;
        if estimated {
            tokens.input = (messages_tokens(messages) + tool_specs_tokens(tools)) as u64;
            let calls = response.tool_calls.iter();
            let calls =
                calls.map(|call| estimate_tokens(&call.name) + estimate_tokens(&call.arguments));
            tokens.output = (estimate_tokens(&response.text) + calls.sum::<usize>()) as u64;
        }
        let cost = response.price.as_ref().map(|price| price.cost(tokens));
        Self {
            requests: 1,
            prompt_tokens: tokens.input,
            completion_tokens: tokens.output,
            cached_tokens: tokens.cache_read,
            cost,
            unpriced: u64::from(cost.is_none()),
            estimated: u64::from(estimated),
        }
    }

    fn add(&mut self, other: &Self) {
        self.requests += other.requests;
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.cached_tokens += other.cached_tokens;
        if let Some(cost) = other.cost {
            *self.cost.get_or_insert(0.0) += cost;
        }
        self.unpriced += other.unpriced;
        self.estimated += other.estimated;
    }

    /// For the terminal, e.g. `12.3k sent, 850 received`.
    pub fn tokens_text(&self) -> String {
        let about = if self.estimated > 0 { "about " } else { "" };
        format!(
            "{about}{} sent, {} received",
            short(self.prompt_tokens),
            short(self.completion_tokens)
        )
    }

    /// E.g. `$0.012`; `None` if no price is known.
    pub fn cost_text(&self) -> Option<String> {
        let cost = self.cost?;
        let text = if cost > 0.0 && cost < 0.0001 {
            "under $0.0001".to_string()
        } else if cost > 0.0 && cost < 0.1 {
            format!("${cost:.4}")
        } else {
            format!("${cost:.2}")
        };
        Some(if self.unpriced > 0 {
            format!(
                "{text} (without {} request(s) of unknown price)",
                self.unpriced
            )
        } else {
            text
        })
    }
}

fn short(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..999_950 => format!("{:.1}k", tokens as f64 / 1e3),
        _ => format!("{:.1}M", tokens as f64 / 1e6),
    }
}

/// Where the requests are written down, one JSON object per line and one file
/// per month (UTC): `usage/2026-12.jsonl` in the state directory. It names
/// models and projects but holds nothing of the conversations.
pub struct UsageLog {
    dir: PathBuf,
    project: PathBuf,
    /// The stored session; `None` in the terminal.
    session: Option<String>,
}

impl UsageLog {
    pub fn new(dir: PathBuf, folder: &Path, session: Option<&str>) -> Self {
        // A worktree is removed when its task is done; what it cost belongs to
        // the project.
        let project = persuader_config::main_checkout(folder);
        Self {
            dir,
            // Git writes `/` on Windows, too.
            project: project
                .map_or_else(|| folder.to_path_buf(), |main| main.components().collect()),
            session: session.map(str::to_string),
        }
    }

    fn write(&self, model: &str, usage: &Usage) -> Result<()> {
        let time = now_iso_8601();
        let line = json!({
            "time": time,
            "project": self.project.to_string_lossy(),
            "session": self.session,
            "model": model,
            "promptTokens": usage.prompt_tokens,
            "completionTokens": usage.completion_tokens,
            "cachedTokens": usage.cached_tokens,
            "cost": usage.cost,
            "estimated": usage.estimated > 0,
        });
        let path = self.dir.join(format!("{}.jsonl", &time[..7]));
        let mut options = fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        fs::create_dir_all(&self.dir)
            .and_then(|()| options.open(&path))
            // In one piece: other sessions write to the same file.
            .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()))
            .with_context(|| format!("could not record the usage in {}", path.display()))
    }
}

#[derive(Default)]
struct State {
    answer: Usage,
    session: Usage,
    log: Option<UsageLog>,
    problem: Option<String>,
}

/// Sums up the requests of a session. Members of a team share that of the lead.
#[derive(Default)]
pub struct UsageMeter(Mutex<State>);

impl UsageMeter {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_log(&self, log: UsageLog) {
        self.state().log = Some(log);
    }

    /// Continues a stored session.
    pub fn restore(&self, session: Usage) {
        self.state().session = session;
    }

    pub fn start_answer(&self) {
        self.state().answer = Usage::default();
    }

    /// Since [`Self::start_answer`].
    pub fn answer(&self) -> Usage {
        self.state().answer.clone()
    }

    pub fn session(&self) -> Usage {
        self.state().session.clone()
    }

    /// Why the log could not be written, reported once.
    pub fn take_problem(&self) -> Option<String> {
        self.state().problem.take()
    }

    fn record(&self, model: &str, usage: &Usage) {
        let mut state = self.state();
        state.answer.add(usage);
        state.session.add(usage);
        let written = state.log.as_ref().map(|log| log.write(model, usage));
        if let Some(Err(error)) = written {
            state.log = None;
            state.problem = Some(format!("{error:#}"));
        }
    }
}

/// A backend whose requests are counted.
pub struct Metered<'a> {
    pub backend: &'a dyn LlmBackend,
    pub meter: &'a UsageMeter,
}

#[async_trait]
impl LlmBackend for Metered<'_> {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        stream: bool,
        on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        let response = self
            .backend
            .send(model, messages, tools, stream, on_chunk)
            .await?;
        self.meter
            .record(model, &Usage::of(&response, messages, tools));
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::MockBackend;
    use persuader_models::info::ModelInfo;
    use persuader_models::library::Library;
    use persuader_models::price::Tokens;

    fn priced(input: u64, output: u64) -> LlmResponse {
        let info = ModelInfo::from_value(json!({"m": {
            "input_cost_per_token": 1e-6, "output_cost_per_token": 1e-5}}))
        .unwrap();
        LlmResponse {
            tokens: Tokens {
                input,
                output,
                ..Default::default()
            },
            price: Library::default().price(&info, "m", false),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn requests_are_summed_up_and_written_down() {
        let temp = tempfile::tempdir().unwrap();
        let unreported = LlmResponse {
            text: "x".repeat(40),
            ..Default::default()
        };
        let backend = MockBackend::with_responses([priced(1000, 100), unreported]);
        let meter = UsageMeter::default();
        meter.set_log(UsageLog {
            dir: temp.path().join("usage"),
            project: "/project".into(),
            session: None,
        });
        let metered = Metered {
            backend: &backend,
            meter: &meter,
        };
        let messages = [ChatMessage::new("user", "y".repeat(80))];
        metered
            .send("m", &messages, &[], false, None)
            .await
            .unwrap();
        assert_eq!(meter.answer(), meter.session());
        meter.start_answer();
        metered
            .send("local/n", &messages, &[], false, None)
            .await
            .unwrap();
        // This one fails: nothing is known about it.
        assert!(
            metered
                .send("m", &messages, &[], false, None)
                .await
                .is_err()
        );

        let answer = Usage {
            requests: 1,
            prompt_tokens: 20,
            completion_tokens: 10,
            unpriced: 1,
            estimated: 1,
            ..Default::default()
        };
        assert_eq!(meter.answer(), answer);
        assert_eq!(answer.tokens_text(), "about 20 sent, 10 received");
        assert_eq!(answer.cost_text(), None);
        let session = meter.session();
        assert_eq!((session.requests, session.prompt_tokens), (2, 1020));
        assert_eq!(
            session.cost_text().unwrap(),
            "$0.0020 (without 1 request(s) of unknown price)"
        );

        let files: Vec<_> = fs::read_dir(temp.path().join("usage")).unwrap().collect();
        let text = fs::read_to_string(files[0].as_ref().unwrap().path()).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["model"], "m");
        assert_eq!(lines[0]["project"], "/project");
        assert_eq!(lines[1]["cost"], serde_json::Value::Null);
        assert_eq!(lines[1]["estimated"], true);
    }

    #[test]
    fn a_worktree_is_logged_as_its_project() {
        let temp = tempfile::tempdir().unwrap();
        let (main, task) = (temp.path().join("main"), temp.path().join("task"));
        let admin = main.join(".git/worktrees/task");
        fs::create_dir_all(&admin).unwrap();
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        fs::create_dir(&task).unwrap();
        fs::write(task.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        let project = |folder: &Path| UsageLog::new(PathBuf::new(), folder, None).project;
        assert_eq!(project(&task), main);
        assert_eq!(project(&main), main);
    }

    #[test]
    fn an_unusable_log_is_reported_once() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        fs::write(&file, "").unwrap();
        let meter = UsageMeter::default();
        meter.set_log(UsageLog {
            dir: file,
            project: PathBuf::new(),
            session: None,
        });
        meter.record("m", &Usage::default());
        assert!(meter.take_problem().unwrap().contains("could not record"));
        meter.record("m", &Usage::default());
        assert_eq!(meter.take_problem(), None);
    }

    #[test]
    fn numbers_are_short() {
        let texts = [999, 1_000, 999_949, 999_950].map(short);
        assert_eq!(texts, ["999", "1.0k", "999.9k", "1.0M"]);
        let cost = |cost| {
            let usage = Usage {
                cost: Some(cost),
                ..Default::default()
            };
            usage.cost_text().unwrap()
        };
        assert_eq!(cost(0.0), "$0.00");
        assert_eq!(cost(0.00001), "under $0.0001");
        assert_eq!(cost(0.0123), "$0.0123");
        assert_eq!(cost(1.239), "$1.24");
    }
}
