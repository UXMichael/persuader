pub mod editblock;
pub mod shell;
pub mod udiff;
pub mod wholefile;

use anyhow::{Context, Result, anyhow};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::history::ChatSummary;
use crate::llm::{
    ChatMessage, ContextWindowExceeded, LlmBackend, LlmResponse, ToolCallRequest, ToolSpec,
};
use crate::mcp::ToolExecutor;
use crate::models::ModelSettings;
use crate::prompts::{self, COMMIT_MESSAGE, fmt_system_parts};
use crate::repo::GitRepo;
use crate::repomap::RepoMap;
use crate::utils::{estimate_tokens, model_path, resolve_path};
use similar::TextDiff;

pub const TOOL_DECLINED: &str = "User declined the tool call";

pub trait ToolApprover: Send + Sync {
    fn approve(&self, server_tool: &str, args: &str) -> bool;
}

pub struct DenyTools;

impl ToolApprover for DenyTools {
    fn approve(&self, _server_tool: &str, _args: &str) -> bool {
        false
    }
}

pub struct Coder {
    pub root: PathBuf,
    pub model: ModelSettings,
    pub chat_mode: String,
    pub files: Vec<PathBuf>,
    pub read_only_files: HashSet<PathBuf>,
    pub repo: Option<GitRepo>,
    pub backend: Box<dyn LlmBackend>,
    pub messages: Vec<ChatMessage>,
    pub stream: bool,
    pub dry_run: bool,
    pub auto_commits: bool,
    pub dirty_commits: bool,
    pub map_tokens: usize,
    pub max_reflections: usize,
    pub max_chat_history_tokens: usize,
    pub suggest_shell_commands: bool,
    pub pending_shell_commands: Vec<shell::ShellCommand>,
    pub chat_language: String,
    pub show_diffs: bool,
    pub last_diff: String,
    pub commit_prompt: String,
    pub attribute_commit_message_author: bool,
    pub git_commit_verify: bool,
    pub auto_test: bool,
    pub test_cmd: Option<String>,
    pub last_prompt_tokens: u64,
    pub last_completion_tokens: u64,
    pub mcp: Option<Box<dyn ToolExecutor>>,
    pub tool_approver: Box<dyn ToolApprover>,
    pub max_tool_calls: usize,
    /// Messages for the user produced while sending (e.g. automatic compaction).
    pub notices: Vec<String>,
}

impl Coder {
    pub fn new(
        root: PathBuf,
        model: ModelSettings,
        backend: Box<dyn LlmBackend>,
        repo: Option<GitRepo>,
    ) -> Self {
        Self {
            root,
            model,
            chat_mode: "code".to_string(),
            files: Vec::new(),
            read_only_files: HashSet::new(),
            repo,
            backend,
            messages: Vec::new(),
            stream: true,
            dry_run: false,
            auto_commits: true,
            dirty_commits: false,
            map_tokens: 1024,
            max_reflections: 3,
            max_chat_history_tokens: 0,
            suggest_shell_commands: true,
            pending_shell_commands: Vec::new(),
            chat_language: "English".to_string(),
            show_diffs: false,
            last_diff: String::new(),
            commit_prompt: COMMIT_MESSAGE.to_string(),
            attribute_commit_message_author: false,
            git_commit_verify: true,
            auto_test: false,
            test_cmd: None,
            last_prompt_tokens: 0,
            last_completion_tokens: 0,
            mcp: None,
            tool_approver: Box::new(DenyTools),
            max_tool_calls: 10,
            notices: Vec::new(),
        }
    }

    pub fn add_file(&mut self, path: impl AsRef<Path>, read_only: bool) {
        let path = resolve_path(&self.root, &path.as_ref().to_string_lossy());
        if !self.files.contains(&path) {
            self.files.push(path.clone());
        }
        if read_only {
            self.read_only_files.insert(path);
        } else {
            self.read_only_files.remove(&path);
        }
    }

    pub fn drop_file(&mut self, path: &str) {
        let resolved = resolve_path(&self.root, path);
        self.files.retain(|candidate| candidate != &resolved);
        self.read_only_files.remove(&resolved);
    }

    pub fn reset(&mut self) {
        self.messages.clear();
    }

    pub fn context_text(&self) -> String {
        let mut context = String::new();
        let map = self.repo_map_text();
        if !map.is_empty() {
            context.push_str("Repository map:\n");
            context.push_str(&map);
            context.push('\n');
        }
        context.push_str(&self.files_content(None));
        context
    }

    fn repo_map_text(&self) -> String {
        if !self.model.use_repo_map || self.map_tokens == 0 {
            return String::new();
        }
        let file_list = self
            .repo
            .as_ref()
            .and_then(|repo| repo.tracked_files().ok())
            .unwrap_or_default();
        RepoMap::build(&self.root, &file_list)
            .map(|map| map.render(self.map_tokens))
            .unwrap_or_default()
    }

    fn files_content(&self, read_only: Option<bool>) -> String {
        let mut context = String::new();
        for file in &self.files {
            let is_read_only = self.read_only_files.contains(file);
            if read_only.is_some_and(|expected| expected != is_read_only) {
                continue;
            }
            let path = model_path(file.strip_prefix(&self.root).unwrap_or(file));
            let mode = if is_read_only { " (read-only)" } else { "" };
            context.push_str(&format!("\nFile: {path}{mode}\n"));
            match fs::read_to_string(file) {
                Ok(content) => {
                    let fence = crate::utils::fence_for(&content);
                    context.push_str(fence);
                    context.push('\n');
                    context.push_str(&content);
                    if !content.ends_with('\n') {
                        context.push('\n');
                    }
                    context.push_str(fence);
                    context.push('\n');
                }
                Err(_) => context.push_str("(new file)\n"),
            }
        }
        context
    }

    pub fn format_messages(&self) -> Vec<ChatMessage> {
        let context_prompts = prompts::context_prompts(&self.chat_mode);
        let options = prompts::PromptOptions {
            suggest_shell_commands: self.suggest_shell_commands,
            lazy: self.model.lazy,
            overeager: self.model.overeager,
            language: &self.chat_language,
            file_fence: "```",
        };
        let (mut system, reminder) = if self.model.reminder == "user" {
            fmt_system_parts(&self.model.edit_format, &self.chat_mode, options)
        } else {
            (
                prompts::fmt_system(&self.model.edit_format, &self.chat_mode, options),
                String::new(),
            )
        };
        if self.model.reminder != "user" && !reminder.is_empty() {
            system.push_str("\n\n");
            system.push_str(&reminder);
        }
        let mut messages = vec![ChatMessage::new("system", system)];
        let examples = prompts::examples(&self.model.edit_format, &self.chat_mode, "```");
        if self.model.examples_as_sys_msg && !examples.is_empty() {
            messages[0].content.push_str("\n\nExample conversation:\n");
            for example in examples {
                messages[0]
                    .content
                    .push_str(&format!("\n{}: {}", example.role, example.content));
            }
        } else {
            messages.extend(examples);
        }

        let repo_map = self.repo_map_text();
        if !repo_map.is_empty() {
            messages.push(ChatMessage::new(
                "user",
                format!(
                    "{}\nRepository map:\n{repo_map}",
                    context_prompts.repo_content_prefix
                ),
            ));
            messages.push(ChatMessage::new(
                "assistant",
                prompts::REPO_CONTENT_ASSISTANT_REPLY,
            ));
        }

        let read_only = self.files_content(Some(true));
        if !read_only.is_empty() {
            messages.push(ChatMessage::new(
                "user",
                format!("{}\n{read_only}", context_prompts.read_only_files_prefix),
            ));
            messages.push(ChatMessage::new(
                "assistant",
                prompts::READ_ONLY_ASSISTANT_REPLY,
            ));
        }

        let editable = self.files_content(Some(false));
        if !editable.is_empty() {
            messages.push(ChatMessage::new(
                "user",
                format!("{}\n\n{editable}", context_prompts.files_content_prefix),
            ));
            messages.push(ChatMessage::new(
                "assistant",
                context_prompts.files_content_assistant_reply,
            ));
        } else if self.files.is_empty() {
            let map_notice = !repo_map.is_empty()
                && !context_prompts.files_no_full_files_with_repo_map.is_empty();
            let notice = if map_notice {
                context_prompts.files_no_full_files_with_repo_map
            } else {
                context_prompts.files_no_full_files
            };
            if !notice.is_empty() {
                messages.push(ChatMessage::new("user", notice));
                if map_notice
                    && !context_prompts
                        .files_no_full_files_with_repo_map_reply
                        .is_empty()
                {
                    messages.push(ChatMessage::new(
                        "assistant",
                        context_prompts.files_no_full_files_with_repo_map_reply,
                    ));
                }
            }
        }
        messages.extend(self.messages.iter().cloned());
        if self.model.reminder == "user" && !reminder.is_empty() {
            if let Some(message) = messages
                .iter_mut()
                .rev()
                .find(|message| message.role == "user")
            {
                message.content.push_str("\n\n");
                message.content.push_str(&reminder);
            }
        }
        messages
    }

    pub async fn send(&mut self, user_text: &str) -> Result<String> {
        self.pending_shell_commands.clear();
        self.last_diff.clear();
        let mut turn_start = self.messages.len();
        self.messages.push(ChatMessage::new("user", user_text));
        let mut last_error = None;
        let mut compacted = false;
        for reflection in 0..=self.max_reflections {
            let response = self.complete_fitting(&mut turn_start, &mut compacted).await?;
            self.messages
                .push(ChatMessage::new("assistant", &response.text));
            if self.chat_mode == "ask" || self.chat_mode == "architect" {
                return Ok(response.text);
            }
            match self.apply_response(&response.text) {
                Ok(changed) => {
                    if self.auto_commits && !self.dry_run {
                        self.auto_commit(&changed, user_text).await?;
                    }
                    if self.suggest_shell_commands && !self.dry_run {
                        self.pending_shell_commands = shell::find_shell_commands(&response.text);
                    }
                    return Ok(response.text);
                }
                Err(error) => {
                    last_error = Some(error.to_string());
                    if reflection < self.max_reflections {
                        self.messages.push(ChatMessage::new("user", format!("The edits could not be applied: {}. Re-read the files and return corrected edits.", last_error.as_deref().unwrap_or("unknown error"))));
                    }
                }
            }
        }
        Err(anyhow!(
            "failed to apply model edits after {} reflection(s): {}",
            self.max_reflections,
            last_error.unwrap_or_else(|| "unknown error".to_string())
        ))
    }

    /// Completes the current chat. When the request exceeds the context window,
    /// the reported context size is adopted, the history before the current
    /// turn is compacted into a summary and the request is retried once. If it
    /// still does not fit, the current turn is dropped and the error returned.
    async fn complete_fitting(
        &mut self,
        turn_start: &mut usize,
        compacted: &mut bool,
    ) -> Result<LlmResponse> {
        loop {
            let error = match self.complete(self.format_messages()).await {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            let Some(exceeded) = error.downcast_ref::<ContextWindowExceeded>() else {
                return Err(error);
            };
            if let Some(size) = exceeded.context_size.filter(|size| *size > 0) {
                self.model.context_window = size;
            }
            if !*compacted && *turn_start > 0 {
                *compacted = true;
                match self.compact_history(*turn_start).await {
                    Ok(kept) => {
                        self.notices.push(format!(
                            "The chat exceeded the context window ({} tokens); the chat history was compacted into a summary.",
                            self.model.context_window
                        ));
                        *turn_start = kept;
                        continue;
                    }
                    Err(compact_error) => self.notices.push(format!(
                        "Could not compact the chat history: {compact_error:#}"
                    )),
                }
            }
            self.messages.truncate(*turn_start);
            return Err(error);
        }
    }

    /// Replaces the messages before `turn_start` by a summary and returns the
    /// new start index of the current turn.
    pub async fn compact_history(&mut self, turn_start: usize) -> Result<usize> {
        let turn_start = turn_start.min(self.messages.len());
        if turn_start == 0 {
            return Ok(0);
        }
        let chunk_tokens = (self.model.context_window / 2)
            .saturating_sub(estimate_tokens(prompts::SUMMARIZE));
        let summary = ChatSummary::compact(
            &self.messages[..turn_start],
            chunk_tokens,
            &self.model.weak_model,
            self.backend.as_ref(),
        )
        .await?
        .messages;
        let kept = summary.len();
        self.messages.splice(..turn_start, summary);
        Ok(kept)
    }

    async fn complete(&mut self, mut messages: Vec<ChatMessage>) -> Result<LlmResponse> {
        let specs = self
            .mcp
            .as_ref()
            .map(|mcp| mcp.tool_specs())
            .unwrap_or_default();
        let mut calls_made = 0;
        loop {
            let tools: &[ToolSpec] = if calls_made < self.max_tool_calls {
                &specs
            } else {
                &[]
            };
            let callback = self.stream.then(|| {
                Box::new(|chunk: String| {
                    print!("{chunk}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }) as Box<dyn FnMut(String) + Send>
            });
            let response = self
                .backend
                .send(&self.model.name, &messages, tools, self.stream, callback)
                .await?;
            self.last_prompt_tokens = response.prompt_tokens;
            self.last_completion_tokens = response.completion_tokens;
            if tools.is_empty() || response.tool_calls.is_empty() {
                return Ok(response);
            }
            if self.stream && !response.text.is_empty() {
                println!();
            }
            messages.push(ChatMessage::assistant_tool_calls(
                response.text.clone(),
                response.tool_calls.clone(),
            ));
            for call in &response.tool_calls {
                let result = if calls_made < self.max_tool_calls {
                    calls_made += 1;
                    self.run_tool(call).await
                } else {
                    "Tool call limit reached; answer without further tool calls.".to_string()
                };
                messages.push(ChatMessage::tool_result(call.id.clone(), result));
            }
        }
    }

    async fn run_tool(&self, call: &ToolCallRequest) -> String {
        let Some(mcp) = self.mcp.as_ref() else {
            return format!("Error: unknown tool `{}`", call.name);
        };
        let Some(display) = mcp.display_name(&call.name) else {
            return format!("Error: unknown tool `{}`", call.name);
        };
        if !self.tool_approver.approve(&display, &call.arguments) {
            return TOOL_DECLINED.to_string();
        }
        match mcp.call(&call.name, &call.arguments).await {
            Ok(text) => text,
            Err(error) => format!("Error: {error:#}"),
        }
    }

    fn apply_response(&mut self, response: &str) -> Result<Vec<PathBuf>> {
        let mut changes: HashMap<PathBuf, String> = HashMap::new();
        match self.model.edit_format.as_str() {
            "whole" | "wholefile" => {
                for (name, content) in wholefile::parse_whole_files(response) {
                    let path = resolve_path(&self.root, &name);
                    self.ensure_writable(&path)?;
                    changes.insert(path, content);
                }
            }
            "udiff" => {
                for diff in udiff::parse_udiff(response) {
                    let path = resolve_path(&self.root, &diff.filename);
                    self.ensure_writable(&path)?;
                    let original = fs::read_to_string(&path).unwrap_or_default();
                    changes.insert(path, udiff::apply_udiff(&original, &diff.patch)?);
                }
            }
            _ => {
                let blocks = editblock::find_original_update_blocks(response);
                if blocks.is_empty() {
                    return Err(anyhow!("the response contained no SEARCH/REPLACE blocks"));
                }
                for block in blocks {
                    if block.filename.is_empty() {
                        return Err(anyhow!("edit block is missing a filename"));
                    }
                    let path = resolve_path(&self.root, &block.filename);
                    self.ensure_writable(&path)?;
                    let original = changes
                        .get(&path)
                        .cloned()
                        .or_else(|| fs::read_to_string(&path).ok())
                        .unwrap_or_default();
                    let updated =
                        editblock::replace_block(&original, &block.search, &block.replace)
                            .with_context(|| format!("while editing {}", block.filename))?;
                    changes.insert(path, updated);
                }
            }
        }
        if changes.is_empty() {
            return Err(anyhow!(
                "the response did not contain any applicable file changes"
            ));
        }
        let paths: Vec<PathBuf> = changes.keys().cloned().collect();
        if self.show_diffs {
            let mut diffs = Vec::new();
            for (path, updated) in &changes {
                let original = fs::read_to_string(path).unwrap_or_default();
                let relative = model_path(path.strip_prefix(&self.root).unwrap_or(path));
                let diff = TextDiff::from_lines(&original, updated)
                    .unified_diff()
                    .header(&format!("a/{relative}"), &format!("b/{relative}"))
                    .to_string();
                diffs.push(diff);
            }
            self.last_diff = diffs.join("\n");
        }
        if !self.dry_run {
            for (path, content) in changes {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&path, content)
                    .with_context(|| format!("could not write {}", path.display()))?;
            }
        }
        Ok(paths)
    }

    fn ensure_writable(&self, path: &Path) -> Result<()> {
        if self.read_only_files.contains(path) {
            return Err(anyhow!("{} is marked read-only", path.display()));
        }
        Ok(())
    }

    async fn auto_commit(&self, changed: &[PathBuf], request: &str) -> Result<()> {
        let Some(repo) = &self.repo else {
            return Ok(());
        };
        let diff = repo.diff().unwrap_or_default();
        let language_instruction = if self.chat_language.eq_ignore_ascii_case("English") {
            String::new()
        } else {
            format!(" is in {}", self.chat_language)
        };
        let commit_system = self
            .commit_prompt
            .replace("{language_instruction}", &language_instruction);
        let commit_prompt = [
            ChatMessage::new("system", &commit_system),
            ChatMessage::new(
                "user",
                format!(
                    "Request: {request}\nChanged files: {}\n\nDiff:\n{diff}",
                    changed
                        .iter()
                        .map(|path| model_path(path.strip_prefix(&self.root).unwrap_or(path)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
        ];
        let message = self
            .backend
            .send(&self.model.weak_model, &commit_prompt, &[], false, None)
            .await
            .map(|response| response.text.trim().to_string())
            .unwrap_or_else(|_| "Apply requested changes".to_string());
        let message = if message.is_empty() {
            "Apply requested changes".to_string()
        } else {
            message
        };
        let message = if self.attribute_commit_message_author {
            format!("persuader: {message}")
        } else {
            format!("persuader: {message}")
        };
        let mut files = changed.to_vec();
        if self.dirty_commits {
            for path in repo.dirty_files()? {
                let full_path = if path.is_absolute() {
                    path
                } else {
                    self.root.join(path)
                };
                if !files.contains(&full_path) {
                    files.push(full_path);
                }
            }
        }
        if self.git_commit_verify {
            repo.commit(&files, &message)?;
        } else {
            repo.commit_with_verify(&files, &message, false)?;
        }
        Ok(())
    }

    pub async fn summarize_history(&mut self) -> Result<()> {
        let context_budget = self
            .model
            .context_window
            .saturating_sub(self.map_tokens + estimate_tokens(&self.context_text()));
        let budget = if self.max_chat_history_tokens == 0 {
            context_budget
        } else {
            context_budget.min(self.max_chat_history_tokens)
        };
        if self
            .messages
            .iter()
            .map(|message| estimate_tokens(&message.content))
            .sum::<usize>()
            > budget
        {
            self.messages = ChatSummary::fit(
                &self.messages,
                budget,
                &self.model.weak_model,
                self.backend.as_ref(),
            )
            .await?
            .messages;
        }
        Ok(())
    }

    pub async fn implement_architect_plan(&mut self, plan: &str) -> Result<String> {
        let previous_name =
            std::mem::replace(&mut self.model.name, self.model.editor_model.clone());
        let previous_format = std::mem::replace(
            &mut self.model.edit_format,
            self.model.editor_edit_format.clone(),
        );
        let previous_mode = std::mem::replace(&mut self.chat_mode, "code".to_string());
        let result = self
            .send(&format!("Implement the following plan:\n\n{plan}"))
            .await;
        self.model.name = previous_name;
        self.model.edit_format = previous_format;
        self.chat_mode = previous_mode;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::MockBackend;
    use crate::models::ModelSettings;
    use async_trait::async_trait;
    use std::fs;
    use std::sync::{Arc, Mutex};

    struct AllowTools;

    impl ToolApprover for AllowTools {
        fn approve(&self, _server_tool: &str, _args: &str) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct FakeTools {
        calls: Arc<Mutex<Vec<(String, String)>>>,
    }

    #[async_trait]
    impl ToolExecutor for FakeTools {
        fn tool_specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "fs__read".into(),
                description: Some("Read a file".into()),
                parameters: serde_json::json!({"type": "object"}),
            }]
        }

        fn display_name(&self, exposed_name: &str) -> Option<String> {
            (exposed_name == "fs__read").then(|| "fs/read".to_string())
        }

        async fn call(&self, exposed_name: &str, args_json: &str) -> Result<String> {
            self.calls
                .lock()
                .unwrap()
                .push((exposed_name.to_string(), args_json.to_string()));
            Ok("fn old() {}".to_string())
        }

        fn describe(&self) -> String {
            "fs (1 tools)".to_string()
        }
    }

    fn tool_reply(id: &str, name: &str) -> LlmResponse {
        LlmResponse {
            tool_calls: vec![ToolCallRequest {
                id: id.into(),
                name: name.into(),
                arguments: "{\"path\":\"main.rs\"}".into(),
            }],
            ..Default::default()
        }
    }

    fn text_reply(text: &str) -> LlmResponse {
        LlmResponse {
            text: text.into(),
            ..Default::default()
        }
    }

    const EDIT: &str =
        "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE";

    fn tool_coder(
        backend: Arc<MockBackend>,
        approver: Box<dyn ToolApprover>,
    ) -> (tempfile::TempDir, Coder, Arc<Mutex<Vec<(String, String)>>>) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("main.rs"), "fn old() {}\n").unwrap();
        let tools = FakeTools::default();
        let calls = tools.calls.clone();
        let mut coder = Coder::new(
            temp.path().to_path_buf(),
            ModelSettings::from_name("sonnet", None, Some("diff")),
            Box::new(backend),
            None,
        );
        coder.auto_commits = false;
        coder.stream = false;
        coder.mcp = Some(Box::new(tools));
        coder.tool_approver = approver;
        coder.add_file("main.rs", false);
        (temp, coder, calls)
    }

    #[tokio::test]
    async fn approved_tool_call_result_is_sent_back_before_edits_apply() {
        let backend = Arc::new(MockBackend::with_responses([
            tool_reply("call_1", "fs__read"),
            text_reply(EDIT),
        ]));
        let (temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
        coder.send("rename the function").await.unwrap();

        assert_eq!(
            fs::read_to_string(temp.path().join("main.rs")).unwrap(),
            "fn new() {}\n"
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![("fs__read".to_string(), "{\"path\":\"main.rs\"}".to_string())]
        );
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let second = &requests[1];
        let assistant = &second[second.len() - 2];
        assert_eq!(assistant.role, "assistant");
        assert_eq!(assistant.tool_calls[0].id, "call_1");
        let result = second.last().unwrap();
        assert_eq!(result.role, "tool");
        assert_eq!(result.tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(result.content, "fn old() {}");
        assert_eq!(backend.tool_requests.lock().unwrap()[0][0].name, "fs__read");
        assert!(coder.messages.iter().all(|message| message.role != "tool"));
        assert!(
            coder
                .messages
                .iter()
                .all(|message| message.tool_calls.is_empty())
        );
        assert_eq!(coder.messages.last().unwrap().content, EDIT);
    }

    #[tokio::test]
    async fn declined_tool_call_is_not_executed() {
        let backend = Arc::new(MockBackend::with_responses([
            tool_reply("call_1", "fs__read"),
            text_reply(EDIT),
        ]));
        let (_temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(DenyTools));
        coder.send("rename the function").await.unwrap();

        assert!(calls.lock().unwrap().is_empty());
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests[1].last().unwrap().content, TOOL_DECLINED);
    }

    #[tokio::test]
    async fn unknown_tool_returns_error_text() {
        let backend = Arc::new(MockBackend::with_responses([
            tool_reply("call_1", "nope__tool"),
            text_reply(EDIT),
        ]));
        let (_temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
        coder.send("rename the function").await.unwrap();

        assert!(calls.lock().unwrap().is_empty());
        let requests = backend.requests.lock().unwrap();
        assert_eq!(
            requests[1].last().unwrap().content,
            "Error: unknown tool `nope__tool`"
        );
    }

    #[tokio::test]
    async fn tool_call_limit_sends_a_final_request_without_tools() {
        let backend = Arc::new(MockBackend::with_responses([
            tool_reply("call_1", "fs__read"),
            tool_reply("call_2", "fs__read"),
            text_reply(EDIT),
        ]));
        let (temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
        coder.max_tool_calls = 2;
        coder.send("rename the function").await.unwrap();

        assert_eq!(calls.lock().unwrap().len(), 2);
        let tool_requests = backend.tool_requests.lock().unwrap();
        assert_eq!(tool_requests.len(), 3);
        assert_eq!(tool_requests[0].len(), 1);
        assert_eq!(tool_requests[1].len(), 1);
        assert!(tool_requests[2].is_empty());
        assert_eq!(
            fs::read_to_string(temp.path().join("main.rs")).unwrap(),
            "fn new() {}\n"
        );
    }

    #[tokio::test]
    async fn without_mcp_no_tools_are_sent() {
        let backend = Arc::new(MockBackend::new(["Just an answer."]));
        let mut coder = Coder::new(
            std::env::temp_dir(),
            ModelSettings::from_name("sonnet", None, None),
            Box::new(backend.clone()),
            None,
        );
        coder.stream = false;
        coder.chat_mode = "ask".to_string();
        coder.send("hi").await.unwrap();
        assert!(backend.tool_requests.lock().unwrap()[0].is_empty());
    }

    #[tokio::test]
    async fn context_window_errors_compact_the_history_and_retry() {
        let backend = Arc::new(MockBackend::new(["Summary of earlier.", "First answer."]));
        *backend.error.lock().unwrap() = Some(r#"Engine protocol predict request returned 400: {"error":{"code":400,"message":"request (94066 tokens) exceeds the available context size (65536 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":94066,"n_ctx":65536}}"#.to_string());
        let mut coder = Coder::new(
            std::env::temp_dir(),
            ModelSettings::from_name("sonnet", None, None),
            Box::new(backend.clone()),
            None,
        );
        coder.stream = false;
        coder.chat_mode = "ask".to_string();
        coder.messages.push(ChatMessage::new("user", "earlier"));
        coder.messages.push(ChatMessage::new("assistant", "earlier answer"));

        assert_eq!(coder.send("huge request").await.unwrap(), "First answer.");
        assert_eq!(coder.model.context_window, 65_536);
        assert_eq!(
            coder.messages,
            vec![
                ChatMessage::new(
                    "assistant",
                    format!("{}Summary of earlier.", prompts::SUMMARY_PREFIX)
                ),
                ChatMessage::new("user", "huge request"),
                ChatMessage::new("assistant", "First answer."),
            ]
        );
        assert_eq!(coder.notices.len(), 1);
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[1][1].content.contains("earlier answer"));
        assert!(!requests[2].iter().any(|message| message.content == "earlier"));
    }

    #[tokio::test]
    async fn context_window_errors_without_history_drop_the_turn() {
        let backend = Arc::new(MockBackend::new(["Second answer."]));
        *backend.error.lock().unwrap() = Some(r#"context window exceeded: Engine protocol predict request returned 400: {"error":{"code":400,"message":"request (94066 tokens) exceeds the available context size (65536 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":94066,"n_ctx":65536}}"#.to_string());
        let mut coder = Coder::new(
            std::env::temp_dir(),
            ModelSettings::from_name("sonnet", None, None),
            Box::new(backend.clone()),
            None,
        );
        coder.stream = false;
        coder.chat_mode = "ask".to_string();

        let error = coder.send("huge request").await.unwrap_err();
        let exceeded = error.downcast_ref::<ContextWindowExceeded>().unwrap();
        assert_eq!(exceeded.prompt_tokens, Some(94_066));
        assert_eq!(coder.model.context_window, 65_536);
        assert!(coder.messages.is_empty());
        assert!(coder.notices.is_empty());

        assert_eq!(coder.send("small request").await.unwrap(), "Second answer.");
        assert_eq!(coder.messages.len(), 2);
    }

    #[tokio::test]
    async fn applies_mock_edits_and_reflects_after_a_failed_edit() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("main.rs");
        fs::write(&file, "fn old() {}\n").unwrap();
        let backend = MockBackend::new([
            "### main.rs\n<<<<<<< SEARCH\nnot present\n=======\nfn bad() {}\n>>>>>>> REPLACE",
            "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE",
        ]);
        let mut coder = Coder::new(
            temp.path().to_path_buf(),
            ModelSettings::from_name("sonnet", None, Some("diff")),
            Box::new(backend),
            None,
        );
        coder.auto_commits = false;
        coder.stream = false;
        coder.max_reflections = 1;
        coder.add_file("main.rs", false);
        coder.send("rename the function").await.unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "fn new() {}\n");
        assert_eq!(
            coder
                .messages
                .iter()
                .filter(|message| message.role == "assistant")
                .count(),
            2
        );
    }

    #[test]
    fn formats_prompt_examples_reminders_and_context_as_messages() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("main.rs");
        fs::write(&file, "fn main() {}\n").unwrap();
        let mut coder = Coder::new(
            temp.path().to_path_buf(),
            ModelSettings::from_name("sonnet", None, None),
            Box::new(MockBackend::default()),
            None,
        );
        coder.add_file("main.rs", false);
        let messages = coder.format_messages();
        assert!(messages[0].content.contains("SEARCH/REPLACE block"));
        assert!(
            messages
                .iter()
                .any(|message| message.content.contains("<<<<<<< SEARCH"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.content.contains("File: main.rs"))
        );
        assert!(messages.iter().any(|message| message.role == "assistant"
            && message.content == prompts::FILES_CONTENT_ASSISTANT_REPLY));
    }

    #[tokio::test]
    async fn architect_plan_is_sent_to_the_editor_and_restores_the_original_mode() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("main.rs");
        fs::write(&file, "fn old() {}\n").unwrap();
        let backend = MockBackend::new([
            "Plan: rename old to new.",
            "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE",
        ]);
        let mut settings = ModelSettings::from_name("sonnet", None, Some("diff"));
        settings.editor_model = "gpt-4o".to_string();
        settings.editor_edit_format = "diff".to_string();
        let mut coder = Coder::new(temp.path().to_path_buf(), settings, Box::new(backend), None);
        coder.auto_commits = false;
        coder.stream = false;
        coder.chat_mode = "architect".to_string();
        coder.add_file("main.rs", false);

        let plan = coder.send("Rename old to new.").await.unwrap();
        coder.implement_architect_plan(&plan).await.unwrap();

        assert_eq!(fs::read_to_string(file).unwrap(), "fn new() {}\n");
        assert_eq!(coder.model.name, "anthropic/claude-sonnet-4-6");
        assert_eq!(coder.chat_mode, "architect");
    }
}
