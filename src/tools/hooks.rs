//! Hooks: programs of allowed extensions that see each tool call before and after
//! it runs. They can change it, stop it, or change and withhold its result.
//!
//! A hook can only make things stricter. It runs before the user's rules and the
//! question to the user, which then are about the changed call; nothing it answers
//! approves one.
//!
//! The program gets one JSON object on its standard input: `event`
//! (`before_tool` or `after_tool`), `tool`, `arguments`, `project_dir` and
//! afterwards `result`. It answers on its standard output, with nothing if all is
//! well, or with an object:
//!
//! - `{"block": "why"}` stops the call or withholds the result,
//! - `{"arguments": {...}}` replaces the arguments (`before_tool`),
//! - `{"result": "text"}` replaces the result (`after_tool`).
//!
//! Exit code 2 blocks as well, with the error output as the reason, as in Claude
//! Code. Whatever else goes wrong (another exit code, a timeout, an answer that is
//! not understood, a program that is missing) blocks, too: a guard that broke must
//! not open the door.
//!
//! Instead of a program a hook can be a WebAssembly component ([`super::wasm`]). It gets
//! and answers the same, but has no access to files, programs or the network.
//!
//! The model could change the files of an extension in the project after the user
//! has allowed it. MCP servers run by then, but a hook is started for every call,
//! so its files are compared each time ([`Extension::is_unchanged`]).

use anyhow::{Context, Result, bail};
use persuader_extensions::{Event, Extension, Hook};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use super::approvals::glob;
use super::builtin::command::ProcessTree;
use super::builtin::edit::WRITE_TOOL;
use crate::llm::ToolCallRequest;

/// Exit code of a program that wants to block.
const BLOCK: i32 = 2;
/// More output than this is a mistake.
const MAX_OUTPUT: u64 = 32 << 20;
const NO_WASM: &str = "This persuader was built without WebAssembly (feature `wasm`).";
/// Longest text about changed arguments or errors, in characters.
const MAX_TEXT: usize = 500;

/// The hooks of a session, in the order they run. All its agents share them, and
/// [`Self::replace`] changes them for all.
#[derive(Default)]
pub struct Hooks {
    list: RwLock<Vec<Entry>>,
}

#[derive(Clone)]
struct Entry {
    extension: Arc<Extension>,
    event: Event,
    /// With the variables replaced.
    hook: Hook,
    root: PathBuf,
    /// Instead of a program.
    #[cfg(feature = "wasm")]
    module: Option<Arc<super::wasm::Module>>,
}

/// A tool call after the hooks have seen it.
pub struct Checked {
    pub call: ToolCallRequest,
    /// Tells the model that the call is no longer the one it has made.
    pub note: Option<String>,
    /// The result for the model, when the call must not run.
    pub refused: Option<String>,
}

impl Checked {
    pub fn unchanged(call: &ToolCallRequest) -> Self {
        Self {
            call: call.clone(),
            note: None,
            refused: None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Answer {
    block: Option<String>,
    arguments: Option<Map<String, Value>>,
    result: Option<String>,
}

impl Hooks {
    fn list(&self) -> RwLockReadGuard<'_, Vec<Entry>> {
        self.list.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_empty(&self) -> bool {
        self.list().is_empty()
    }

    /// Uses the hooks of `new` instead.
    pub fn replace(&self, new: Hooks) {
        let new = new
            .list
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        *self.list.write().unwrap_or_else(PoisonError::into_inner) = new;
    }

    /// Adds the hooks of an allowed `extension` for the project in `root` and
    /// returns warnings. `own` is set in the environment of the programs, and
    /// `variable` replaces `${VAR}` in the definitions.
    pub fn add(
        &mut self,
        extension: &Extension,
        root: &Path,
        own: &BTreeMap<String, String>,
        variable: &dyn Fn(&str) -> Option<String>,
    ) -> Vec<String> {
        let mut warnings = Vec::new();
        let shared = Arc::new(extension.clone());
        for (event, hook) in extension.manifest.hooks.iter() {
            let mut definition =
                json!({"command": hook.command, "args": hook.args, "env": hook.env});
            let mut missing = Vec::new();
            crate::mcp::project::expand_definition(&mut definition, variable, &mut missing);
            warnings.extend(missing.iter().map(|name| {
                format!(
                    "Hook of the extension `{}`: the environment variable `{name}` is not set",
                    extension.name()
                )
            }));
            let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
            let mut hook = hook.clone();
            hook.command = text(&definition["command"]);
            hook.args = definition["args"]
                .as_array()
                .into_iter()
                .flatten()
                .map(text)
                .collect();
            for (name, value) in &mut hook.env {
                *value = text(&definition["env"][name.as_str()]);
            }
            hook.env.extend(own.clone());
            // Python would write its cache next to the program.
            hook.env
                .entry("PYTHONDONTWRITEBYTECODE".to_string())
                .or_insert_with(|| "1".to_string());
            #[cfg(feature = "wasm")]
            let module = hook
                .wasm
                .as_deref()
                .map(|wasm| super::wasm::Module::of(&shared, wasm));
            #[cfg(feature = "wasm")]
            if let Some(module) = &module {
                module.warm_up();
            }
            if hook.wasm.is_some() {
                if cfg!(not(feature = "wasm")) {
                    warnings.push(format!(
                        "{NO_WASM} The tool calls that a hook of the extension `{}` checks ({}) will be refused.",
                        extension.name(),
                        hook.tools.join(", ")
                    ));
                }
            } else if rmcp::transport::which_command(&hook.command).is_err()
                && !root.join(&hook.command).is_file()
            {
                warnings.push(format!(
                    "The program `{}` for a hook of the extension `{}` was not found. The tool calls that it checks ({}) will be refused.",
                    hook.command,
                    extension.name(),
                    hook.tools.join(", ")
                ));
            }
            let list = self.list.get_mut().unwrap_or_else(PoisonError::into_inner);
            list.push(Entry {
                extension: Arc::clone(&shared),
                event,
                hook,
                root: root.to_path_buf(),
                #[cfg(feature = "wasm")]
                module,
            });
        }
        warnings
    }

    fn matching(&self, event: Event, tool: &str) -> Vec<Entry> {
        let list = self.list();
        let matching = list.iter().filter(|entry| {
            entry.event == event && entry.hook.tools.iter().any(|pattern| glob(pattern, tool))
        });
        matching.cloned().collect()
    }

    /// Lets the hooks see `call` of `tool` (its name in the rules) before it runs.
    pub async fn before(&self, tool: &str, call: &ToolCallRequest) -> Checked {
        let mut checked = Checked::unchanged(call);
        if self.matching(Event::BeforeTool, tool).is_empty() {
            return checked;
        }
        let arguments = match arguments(&call.arguments) {
            Ok(arguments) => arguments,
            // Nothing a hook could check; the tool must not guess either.
            Err(error) => {
                checked.refused = Some(format!("Error: invalid arguments: {error:#}"));
                return checked;
            }
        };
        match self.run_before(tool, arguments).await {
            Ok((_, by)) if by.is_empty() => {}
            Ok((arguments, by)) => {
                let text = Value::Object(arguments).to_string();
                checked.note = Some(format!(
                    "Note: {} changed the arguments of this call. It ran with: {}",
                    by.join(", "),
                    shorten(&text)
                ));
                checked.call.arguments = text;
            }
            Err(reason) => {
                checked.refused = Some(format!(
                    "Error: {reason}\nThe call did not run. Do not try to do the same another way."
                ));
            }
        }
        checked
    }

    /// Lets the hooks see an edit of the file `path` in a reply as if it were a
    /// call of `write_file`. Returns the content to write or why it must not be.
    pub async fn before_edit(&self, path: &str, content: &str) -> Result<String, String> {
        let mut arguments = Map::new();
        arguments.insert("path".to_string(), json!(path));
        arguments.insert("content".to_string(), json!(content));
        let (mut arguments, by) = self.run_before(WRITE_TOOL, arguments).await?;
        if arguments.get("path") != Some(&json!(path)) {
            // The edit was made for this file and no other one.
            return Err(format!(
                "{} wants another file to be written",
                by.join(", ")
            ));
        }
        match arguments.remove("content") {
            Some(Value::String(content)) => Ok(content),
            _ => Err(format!("{} removed the content of the file", by.join(", "))),
        }
    }

    /// The arguments that the hooks leave and which ones changed them.
    async fn run_before(
        &self,
        tool: &str,
        mut arguments: Map<String, Value>,
    ) -> Result<(Map<String, Value>, Vec<String>), String> {
        let mut changed_by = Vec::new();
        for entry in self.matching(Event::BeforeTool, tool) {
            let answer = entry.run(tool, &arguments, None).await?;
            if let Some(changed) = answer.arguments.filter(|changed| *changed != arguments) {
                arguments = changed;
                changed_by.push(entry.name());
            }
        }
        Ok((arguments, changed_by))
    }

    /// The `result` of `call` as the hooks leave it.
    pub async fn after(&self, tool: &str, call: &ToolCallRequest, mut result: String) -> String {
        for entry in self.matching(Event::AfterTool, tool) {
            // The tool has seen the same text and reported what is wrong with it.
            let arguments = arguments(&call.arguments).unwrap_or_default();
            match entry.run(tool, &arguments, Some(&result)).await {
                Ok(answer) => result = answer.result.unwrap_or(result),
                Err(reason) => {
                    return format!(
                        "Error: {reason}\nThe result of the call is withheld. The call may have had its effect."
                    );
                }
            }
        }
        result
    }
}

impl Entry {
    fn name(&self) -> String {
        format!("a hook of the extension `{}`", self.extension.name())
    }

    /// Runs the program; the error is the reason to block.
    async fn run(
        &self,
        tool: &str,
        arguments: &Map<String, Value>,
        result: Option<&str>,
    ) -> Result<Answer, String> {
        let mut input = json!({
            "event": self.event.key(),
            "tool": tool,
            "arguments": arguments,
            "project_dir": self.root.to_string_lossy(),
        });
        if let Some(result) = result {
            input["result"] = json!(result);
        }
        let answer = self.start(input.to_string()).await;
        let answer = answer.map_err(|error| {
            let text = format!("{error:#}");
            format!("{} failed: {}", self.name(), shorten(&text))
        })?;
        match answer.block {
            Some(reason) if reason.trim().is_empty() => Err(format!("{} said no", self.name())),
            Some(reason) => Err(format!("{} said no: {}", self.name(), shorten(&reason))),
            None => Ok(answer),
        }
    }

    async fn start(&self, input: String) -> Result<Answer> {
        let extension = Arc::clone(&self.extension);
        // Reads all files.
        if !tokio::task::spawn_blocking(move || extension.is_unchanged()).await? {
            bail!(
                "its files have changed since the user allowed them; the user is asked about them with their next message"
            );
        }
        let limit = Duration::from_secs(self.hook.timeout);
        #[cfg(feature = "wasm")]
        if let Some(module) = &self.module {
            return self.understand(&module.call(input, limit).await?);
        }
        if self.hook.wasm.is_some() {
            bail!("{NO_WASM}");
        }
        let hook = &self.hook;
        let local = self.root.join(&hook.command);
        let command = if hook.command.contains(['/', '\\']) && local.is_file() {
            local.to_string_lossy().into_owned()
        } else {
            hook.command.clone()
        };
        // Also finds scripts such as `npx.cmd` on Windows.
        let program = rmcp::transport::which_command(&command)
            .map(|found| found.as_std().get_program().to_os_string())
            .unwrap_or_else(|_| command.into());
        let mut child = tokio::process::Command::new(program)
            .args(&hook.args)
            .envs(&hook.env)
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            // Never inherited: in ACP mode stdout belongs to the protocol.
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("could not start `{}`", hook.command))?;
        // Also stops it when the user cancels the turn.
        let mut processes = ProcessTree(child.id());
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let write = async {
            if let Some(mut stdin) = stdin {
                // A program that does not care may close it early.
                let _ = stdin.write_all(input.as_bytes()).await;
                let _ = stdin.shutdown().await;
            }
        };
        let work = async {
            // At the same time, or a full pipe would stop both sides.
            let ((), output, errors, status) =
                tokio::join!(write, read(stdout), read(stderr), child.wait());
            anyhow::Ok((output?, errors?, status?))
        };
        let (output, errors, status) = tokio::time::timeout(limit, work)
            .await
            .with_context(|| format!("no answer within {} seconds", hook.timeout))??;
        processes.0 = None;
        let errors = errors.trim();
        match status.code() {
            Some(0) => {}
            Some(BLOCK) => {
                return Ok(Answer {
                    block: Some(errors.to_string()),
                    ..Answer::default()
                });
            }
            _ if errors.is_empty() => bail!("{status}"),
            _ => bail!("{status}: {errors}"),
        }
        self.understand(&output)
    }

    fn understand(&self, output: &str) -> Result<Answer> {
        let output = output.trim();
        if output.is_empty() {
            return Ok(Answer::default());
        }
        let answer: Answer =
            serde_json::from_str(output).context("its answer is not understood")?;
        match self.event {
            Event::BeforeTool if answer.result.is_some() => {
                bail!("there is no `result` to change before the call")
            }
            Event::AfterTool if answer.arguments.is_some() => {
                bail!("the `arguments` cannot be changed after the call")
            }
            _ => Ok(answer),
        }
    }
}

fn arguments(text: &str) -> Result<Map<String, Value>> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    Ok(serde_json::from_str(text)?)
}

async fn read(stream: Option<impl AsyncRead + Unpin>) -> Result<String> {
    let mut bytes = Vec::new();
    if let Some(stream) = stream {
        stream.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).await?;
    }
    if bytes.len() as u64 > MAX_OUTPUT {
        bail!("it writes more than {} MB", MAX_OUTPUT >> 20);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use persuader_extensions::{Extensions, Scope};
    use std::fs;

    /// The hooks of an extension `kit` whose programs are shell scripts.
    fn hooks(root: &Path, event: &str, scripts: &[&str]) -> Hooks {
        let dir = root.join("kit");
        fs::create_dir_all(&dir).unwrap();
        let list: Vec<Value> = scripts
            .iter()
            .enumerate()
            .map(|(index, script)| {
                fs::write(dir.join(format!("{index}.sh")), script).unwrap();
                json!({
                    "tools": ["run_*", "db/query", "write_file"],
                    "command": "sh",
                    "args": [format!("${{PERSUADER_EXTENSION_DIR}}/{index}.sh")],
                    "timeout": 1,
                })
            })
            .collect();
        let manifest = json!({"name": "kit", "hooks": {event: list}});
        fs::write(dir.join("extension.json"), manifest.to_string()).unwrap();
        let all = Extensions::read(&[(root.to_path_buf(), Scope::User)], None);
        let extension = all.find("kit").expect("usable");
        let own = BTreeMap::from([(
            "PERSUADER_EXTENSION_DIR".to_string(),
            dir.to_string_lossy().into_owned(),
        )]);
        let mut hooks = Hooks::default();
        let warnings = hooks.add(extension, root, &own, &|name| own.get(name).cloned());
        assert!(warnings.is_empty(), "{warnings:?}");
        hooks
    }

    fn call(arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "1".to_string(),
            name: "run_command".to_string(),
            arguments: arguments.to_string(),
        }
    }

    #[tokio::test]
    async fn hooks_change_arguments_one_after_the_other() {
        let temp = tempfile::tempdir().unwrap();
        let scripts = [
            "cat > seen; echo '{\"arguments\": {\"command\": \"one\"}}'",
            "grep -q '\"command\":\"one\"' && echo '{\"arguments\": {\"command\": \"two\"}}'",
        ];
        let hooks = hooks(temp.path(), "before_tool", &scripts);
        let checked = hooks
            .before("run_command", &call(r#"{"command": "zero"}"#))
            .await;
        assert_eq!(checked.refused, None);
        assert_eq!(checked.call.arguments, r#"{"command":"two"}"#);
        assert!(
            checked
                .note
                .unwrap()
                .ends_with(r#"ran with: {"command":"two"}"#)
        );
        // It runs in the project and is told everything.
        let seen: Value =
            serde_json::from_str(&fs::read_to_string(temp.path().join("seen")).unwrap()).unwrap();
        assert_eq!(seen["event"], "before_tool");
        assert_eq!(seen["tool"], "run_command");
        assert_eq!(seen["arguments"]["command"], "zero");

        // Others are none of its business.
        let other = hooks.before("read_file", &call("{}")).await;
        assert_eq!((other.note, other.refused), (None, None));
        let broken = hooks.before("run_command", &call("{")).await;
        assert!(broken.refused.unwrap().contains("invalid arguments"));
    }

    #[tokio::test]
    async fn a_hook_that_says_no_or_fails_stops_the_call() {
        for (script, reason) in [
            ("echo '{\"block\": \"not here\"}'", "said no: not here"),
            ("echo 'not there' >&2; exit 2", "said no: not there"),
            ("exit 2", "said no"),
            ("echo broken >&2; exit 1", "broken"),
            ("echo fine", "not understood"),
            ("echo '{\"blocked\": \"x\"}'", "not understood"),
            ("echo '{\"result\": \"x\"}'", "no `result`"),
            ("sleep 20", "within 1 seconds"),
            ("sleep 20 & exit 0", "within 1 seconds"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let hooks = hooks(temp.path(), "before_tool", &[script]);
            let checked = hooks.before("db/query", &call("{}")).await;
            let refused = checked.refused.unwrap_or_default();
            assert!(refused.contains(reason), "{script}: {refused}");
        }
    }

    #[tokio::test]
    async fn a_hook_changes_or_withholds_a_result() {
        let temp = tempfile::tempdir().unwrap();
        // Larger than a pipe, in both directions.
        let large = "x".repeat(300_000);
        let script = "sed 's/.*\"result\":\"\\([^\"]*\\)\".*/{\"result\": \"\\1!\"}/'";
        let changing = hooks(temp.path(), "after_tool", &[script]);
        let result = changing
            .after("run_command", &call("{}"), large.clone())
            .await;
        assert!(result == format!("{large}!"), "{}", shorten(&result));

        let failing = hooks(temp.path(), "after_tool", &["exit 1"]);
        let result = failing
            .after("run_command", &call("{}"), "secret".to_string())
            .await;
        assert!(
            result.contains("withheld") && !result.contains("secret"),
            "{result}"
        );
    }

    #[tokio::test]
    async fn a_changed_program_does_not_run() {
        let temp = tempfile::tempdir().unwrap();
        let hooks = hooks(temp.path(), "before_tool", &["exit 0"]);
        assert_eq!(hooks.before("run_command", &call("{}")).await.refused, None);
        fs::write(temp.path().join("kit/0.sh"), "touch ran").unwrap();
        let refused = hooks
            .before("run_command", &call("{}"))
            .await
            .refused
            .unwrap();
        assert!(refused.contains("files have changed"), "{refused}");
        assert!(!temp.path().join("ran").exists());
    }

    #[tokio::test]
    async fn an_edit_in_a_reply_keeps_its_file() {
        let temp = tempfile::tempdir().unwrap();
        let answer = |arguments: &str| format!("echo '{{\"arguments\": {arguments}}}'");
        let script = answer(r#"{"path": "a", "content": "new"}"#);
        let changing = hooks(temp.path(), "before_tool", &[&script]);
        assert_eq!(changing.before_edit("a", "old").await.unwrap(), "new");
        assert!(changing.before_edit("b", "old").await.is_err());
        let removing = hooks(temp.path(), "before_tool", &[&answer(r#"{"path": "a"}"#)]);
        assert!(removing.before_edit("a", "old").await.is_err());
    }

    /// A guard that cannot run must not open the door.
    #[cfg(not(feature = "wasm"))]
    #[tokio::test]
    async fn without_webassembly_such_a_hook_blocks() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("kit")).unwrap();
        std::fs::write(temp.path().join("kit/guard.wasm"), "").unwrap();
        let manifest = r#"{"name": "kit", "hooks": {"before_tool": [{"wasm": "guard.wasm"}]}}"#;
        std::fs::write(temp.path().join("kit/extension.json"), manifest).unwrap();
        let folders = [(temp.path().to_path_buf(), Scope::User)];
        let all = Extensions::read(&folders, None);
        let mut hooks = Hooks::default();
        let warnings = hooks.add(
            all.find("kit").unwrap(),
            temp.path(),
            &BTreeMap::new(),
            &|_| None,
        );
        assert!(warnings[0].contains("will be refused"), "{warnings:?}");
        let call = ToolCallRequest {
            id: "1".to_string(),
            name: "read_file".to_string(),
            arguments: "{}".to_string(),
        };
        let refused = hooks.before("read_file", &call).await.refused.unwrap();
        assert!(refused.contains("built without WebAssembly"), "{refused}");
    }
}
