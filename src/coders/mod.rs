pub mod editblock;
pub mod shell;
pub mod udiff;
pub mod wholefile;

use anyhow::{Context, Result, anyhow};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::context::{
    self, DEFAULT_COMPACTION_THRESHOLD, DEFAULT_OFFLOAD_TOKENS, OffloadStore, PREVIEW_TOKENS,
    READ_TOOL, evict_stale_tool_context, offload_reference,
};
use crate::history::ChatSummary;
use crate::llm::{
    ChatMessage, ContextWindowExceeded, LlmBackend, LlmResponse, ToolCallRequest, ToolSpec,
    extract_text_tool_calls, flatten_tool_history, is_tool_format_error, resolve_tool_calls,
};
use crate::mcp::ToolExecutor;
use crate::models::ModelSettings;
use crate::prompts::{self, COMMIT_MESSAGE, SUMMARY_PREFIX, fmt_system_parts};
use crate::repo::GitRepo;
use crate::repomap::{RepoMapCache, mentioned_words};
use crate::utils::{estimate_tokens, model_path, resolve_path};
use similar::TextDiff;

pub const TOOL_DECLINED: &str = "User declined the tool call";
const TOOL_LIMIT_INSTRUCTION: &str = "No more tool calls are possible. Answer now using the tool results above; do not call any tool.";

/// Smallest size (in estimated tokens) a tool result is truncated to.
const MIN_TOOL_RESULT_TOKENS: usize = 256;
/// How often tool results are shrunk after a context-window error.
const MAX_TOOL_RESULT_SHRINKS: usize = 3;
/// How often a reply cut off by the output token limit is continued.
const MAX_CONTINUATIONS: usize = 5;
const CONTINUE_INSTRUCTION: &str = "Your previous reply was cut off because it hit the output token limit. Continue exactly where it stopped, even in the middle of a line or code block. Do not repeat any text, do not restart a code block or edit block, and do not add any preamble.";

/// Appends a continuation to a cut-off reply, dropping text the model
/// repeated from the end of the reply.
fn join_continuation(text: &mut String, continuation: &str) {
    let max = text.len().min(continuation.len()).min(2_000);
    let overlap = (1..=max)
        .rev()
        .filter(|&len| text.is_char_boundary(text.len() - len) && continuation.is_char_boundary(len))
        .find(|&len| len >= 16 && text.ends_with(&continuation[..len]))
        .unwrap_or(0);
    text.push_str(&continuation[overlap..]);
}

/// Estimated tokens of a request's messages, including tool calls.
pub fn messages_tokens(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .map(|message| {
            estimate_tokens(&message.content)
                + message
                    .tool_calls
                    .iter()
                    .map(|call| estimate_tokens(&call.name) + estimate_tokens(&call.arguments))
                    .sum::<usize>()
        })
        .sum()
}

/// Estimated tokens of the tool definitions sent with each request.
pub fn tool_specs_tokens(specs: &[ToolSpec]) -> usize {
    specs
        .iter()
        .map(|spec| {
            estimate_tokens(&spec.name)
                + spec.description.as_deref().map(estimate_tokens).unwrap_or(0)
                + estimate_tokens(&spec.parameters.to_string())
        })
        .sum()
}

/// Truncates tool output to about `max_tokens` estimated tokens.
pub fn truncate_tool_output(text: &str, max_tokens: usize) -> String {
    let total = estimate_tokens(text);
    if total <= max_tokens {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_tokens * 4).collect();
    format!(
        "{kept}\n\n[... tool output truncated: about {} of {total} tokens omitted to fit the context window. Request a smaller part if you need more.]",
        total.saturating_sub(max_tokens)
    )
}

/// Shrinks the tool results of a rejected request. Returns false when they
/// cannot be reduced any further.
fn shrink_tool_results(
    messages: &mut [ChatMessage],
    spec_tokens: usize,
    exceeded: &ContextWindowExceeded,
    context_window: usize,
) -> bool {
    let tool_tokens: usize = messages
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| estimate_tokens(&message.content))
        .sum();
    if tool_tokens == 0 {
        return false;
    }
    let estimated = (messages_tokens(messages) + spec_tokens).max(1);
    let keep = match exceeded.prompt_tokens.filter(|prompt| *prompt > 0) {
        Some(prompt) => {
            // Scale the estimate to the real token count reported by the server.
            let tool_real = tool_tokens as f64 * prompt as f64 / estimated as f64;
            let excess = prompt.saturating_sub(context_window * 3 / 4) as f64;
            ((tool_real - excess) / tool_real).clamp(0.0, 0.5)
        }
        None => 0.5,
    };
    let mut changed = false;
    for message in messages.iter_mut().filter(|message| message.role == "tool") {
        let tokens = estimate_tokens(&message.content);
        let limit = ((tokens as f64 * keep) as usize).max(MIN_TOOL_RESULT_TOKENS);
        if limit < tokens {
            message.content = truncate_tool_output(&message.content, limit);
            changed = true;
        }
    }
    changed
}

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
    /// Large tool results, old tool arguments and summarized transcripts.
    pub offload: OffloadStore,
    /// Fraction of the context window at which the context is compressed.
    pub compaction_threshold: f64,
    /// Tool results above this many tokens are offloaded (0 disables).
    pub tool_offload_tokens: usize,
    /// Real tokens per estimated token, calibrated from provider usage.
    pub token_ratio: f64,
    /// Parsed files and the last rendered repository map.
    pub repo_map_cache: std::sync::Mutex<RepoMapCache>,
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
            offload: OffloadStore::default(),
            compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
            tool_offload_tokens: DEFAULT_OFFLOAD_TOKENS,
            token_ratio: 1.0,
            repo_map_cache: std::sync::Mutex::new(RepoMapCache::default()),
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
        let chat_files: Vec<PathBuf> = self
            .files
            .iter()
            .map(|file| file.strip_prefix(&self.root).unwrap_or(file).to_path_buf())
            .collect();
        let mentioned = self
            .messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .map(|message| mentioned_words(&message.content))
            .unwrap_or_default();
        let mut cache = self
            .repo_map_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.render(&self.root, &file_list, &chat_files, &mentioned, self.map_tokens)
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

    fn collect_shell_commands(&mut self, text: &str) {
        if self.suggest_shell_commands && !self.dry_run {
            self.pending_shell_commands = shell::find_shell_commands(text);
        }
    }

    pub async fn send(&mut self, user_text: &str) -> Result<String> {
        self.pending_shell_commands.clear();
        self.last_diff.clear();
        let mut turn_start = self.messages.len();
        self.messages.push(ChatMessage::new("user", user_text));
        let mut last_error = None;
        let mut compacted = false;
        if turn_start > 0 && self.exceeds_compaction_limit() {
            match self.compact_history(turn_start).await {
                Ok(kept) => {
                    self.notices.push(format!(
                        "The chat reached {:.0}% of the context window ({} tokens); the chat history was compacted into a summary.",
                        self.compaction_threshold * 100.0,
                        self.model.context_window
                    ));
                    turn_start = kept;
                    compacted = true;
                }
                Err(error) => self.notices.push(format!(
                    "Could not compact the chat history: {error:#}"
                )),
            }
        }
        for reflection in 0..=self.max_reflections {
            let response = self.complete_fitting(&mut turn_start, &mut compacted).await?;
            let response = self
                .continue_truncated(response, &mut turn_start, &mut compacted)
                .await?;
            self.messages
                .push(ChatMessage::new("assistant", &response.text));
            if self.chat_mode == "ask" || self.chat_mode == "architect" {
                self.collect_shell_commands(&response.text);
                return Ok(response.text);
            }
            match self.apply_response(&response.text) {
                Ok(changed) => {
                    if self.auto_commits && !self.dry_run && !changed.is_empty() {
                        self.auto_commit(&changed, user_text).await?;
                    }
                    self.collect_shell_commands(&response.text);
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

    /// Continues a reply that was cut off by the output token limit, so that
    /// edit blocks and whole files at its end are not silently lost.
    async fn continue_truncated(
        &mut self,
        mut response: LlmResponse,
        turn_start: &mut usize,
        compacted: &mut bool,
    ) -> Result<LlmResponse> {
        let mut continuations = 0;
        while response.truncated && response.tool_calls.is_empty() {
            if continuations == MAX_CONTINUATIONS {
                self.notices.push(format!(
                    "The reply was still cut off by the output token limit after {MAX_CONTINUATIONS} continuation(s); incomplete edits at its end were not applied."
                ));
                break;
            }
            continuations += 1;
            self.notices.push(
                "The reply hit the output token limit; asked the model to continue.".to_string(),
            );
            self.messages
                .push(ChatMessage::new("assistant", &response.text));
            self.messages
                .push(ChatMessage::new("user", CONTINUE_INSTRUCTION));
            let next = self.complete_fitting(turn_start, compacted).await;
            if self
                .messages
                .last()
                .is_some_and(|message| message.role == "user" && message.content == CONTINUE_INSTRUCTION)
            {
                self.messages.truncate(self.messages.len() - 2);
            }
            let next = next?;
            join_continuation(&mut response.text, &next.text);
            response.completion_tokens += next.completion_tokens;
            response.prompt_tokens = next.prompt_tokens;
            response.tool_calls = next.tool_calls;
            response.truncated = next.truncated;
        }
        Ok(response)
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
        let chunk_tokens = self
            .estimated(self.model.context_window / 2)
            .saturating_sub(estimate_tokens(prompts::SUMMARIZE));
        let mut summary = ChatSummary::compact(
            &self.messages[..turn_start],
            chunk_tokens,
            &self.model.weak_model,
            self.backend.as_ref(),
        )
        .await?
        .messages;
        let transcript = context::transcript(&self.messages[..turn_start]);
        if let (Some(note), Some(first)) = (self.preserve_transcript(&transcript), summary.first_mut()) {
            first.content.push_str(&note);
        }
        let kept = summary.len();
        self.messages.splice(..turn_start, summary);
        Ok(kept)
    }

    /// Converts an estimate into provider tokens using the calibrated ratio.
    fn real_tokens(&self, estimate: usize) -> usize {
        (estimate as f64 * self.token_ratio).ceil() as usize
    }

    /// Converts provider tokens into the internal estimate.
    fn estimated(&self, real: usize) -> usize {
        (real as f64 / self.token_ratio) as usize
    }

    /// Adopts the ratio between real and estimated tokens of a request.
    fn calibrate(&mut self, real: usize, estimated: usize) {
        if real > 0 && estimated > 0 {
            self.token_ratio = (real as f64 / estimated as f64).clamp(0.5, 4.0);
        }
    }

    /// Tokens at which the context gets compressed.
    fn compaction_limit(&self) -> usize {
        (self.model.context_window as f64 * self.compaction_threshold.clamp(0.1, 1.0)) as usize
    }

    fn exceeds_compaction_limit(&self) -> bool {
        self.model.context_window > 0
            && self.real_tokens(
                messages_tokens(&self.format_messages()) + tool_specs_tokens(&self.tool_specs()),
            ) > self.compaction_limit()
    }

    /// Tool results above this size are offloaded to files.
    fn offload_limit(&self) -> usize {
        if self.tool_offload_tokens == 0 {
            return usize::MAX;
        }
        if self.model.context_window == 0 {
            return self.tool_offload_tokens;
        }
        self.tool_offload_tokens
            .min((self.model.context_window / 8).max(PREVIEW_TOKENS * 2))
    }

    /// MCP tools plus the built-in reader once content was offloaded.
    fn tool_specs(&self) -> Vec<ToolSpec> {
        let Some(mcp) = self.mcp.as_ref() else {
            return Vec::new();
        };
        let mut specs = mcp.tool_specs();
        if !self.offload.is_empty() {
            specs.push(OffloadStore::tool_spec());
        }
        specs
    }

    /// Saves a transcript so the model can recover details after a summary.
    /// Returns a note for the summary message.
    fn preserve_transcript(&mut self, transcript: &str) -> Option<String> {
        self.mcp.as_ref()?;
        match self.offload.save("history", transcript) {
            Ok(id) => Some(format!(
                "\n\n(The full conversation before this summary was saved as `{id}`; use `{READ_TOOL}` to look up details.)"
            )),
            Err(error) => {
                self.notices
                    .push(format!("Could not save the chat transcript: {error:#}"));
                None
            }
        }
    }

    /// Replaces a large tool result by a file reference with a preview.
    fn offload_tool_output(&mut self, call: &ToolCallRequest, output: String) -> String {
        let tokens = self.real_tokens(estimate_tokens(&output));
        if call.name == READ_TOOL || tokens <= self.offload_limit() {
            return output;
        }
        match self.offload.save("tool", &output) {
            Ok(id) => {
                self.notices.push(format!(
                    "The output of tool `{}` (about {tokens} tokens) was offloaded to {} as `{id}`.",
                    call.name,
                    self.offload.dir().display()
                ));
                offload_reference(&id, &output, PREVIEW_TOKENS)
            }
            Err(error) => {
                self.notices
                    .push(format!("Could not offload tool output: {error:#}"));
                output
            }
        }
    }

    /// Offloads stale tool results and arguments when the request crosses
    /// the compaction threshold (or always with `force`). The latest tool
    /// exchange stays untouched.
    fn evict_stale_context(
        &mut self,
        messages: &mut [ChatMessage],
        spec_tokens: usize,
        force: bool,
    ) {
        if self.model.context_window == 0
            || (!force
                && self.real_tokens(messages_tokens(messages) + spec_tokens)
                    <= self.compaction_limit())
        {
            return;
        }
        let protect_from = messages
            .iter()
            .rposition(|message| !message.tool_calls.is_empty())
            .unwrap_or(0);
        match evict_stale_tool_context(messages, protect_from, &mut self.offload) {
            Ok(0) => {}
            Ok(count) => self.notices.push(format!(
                "The context window ({} tokens) is getting full; {count} older tool result(s)/argument(s) were offloaded to files.",
                self.model.context_window
            )),
            Err(error) => self
                .notices
                .push(format!("Could not offload old tool context: {error:#}")),
        }
    }

    async fn complete(&mut self, mut messages: Vec<ChatMessage>) -> Result<LlmResponse> {
        let mut calls_made = 0;
        let mut shrinks = 0;
        let mut flattened = false;
        loop {
            let specs = self.tool_specs();
            let spec_tokens = tool_specs_tokens(&specs);
            self.evict_stale_context(&mut messages, spec_tokens, false);
            let tools: &[ToolSpec] = if calls_made < self.max_tool_calls && !flattened {
                &specs
            } else {
                &[]
            };
            if tools.is_empty() && messages.iter().any(|message| !message.tool_calls.is_empty()) {
                messages = flatten_tool_history(&messages, TOOL_LIMIT_INSTRUCTION);
            }
            let callback = self.stream.then(|| {
                Box::new(|chunk: String| {
                    print!("{chunk}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }) as Box<dyn FnMut(String) + Send>
            });
            let mut response = match self
                .backend
                .send(&self.model.name, &messages, tools, self.stream, callback)
                .await
            {
                Ok(response) => response,
                Err(error) if !flattened && !tools.is_empty() && is_tool_format_error(&error) => {
                    // The server could not parse a tool call; retry once with
                    // the tool history as plain text and no tools.
                    flattened = true;
                    self.notices.push(format!(
                        "The server could not parse the model's tool call ({error:#}); retried without tools."
                    ));
                    continue;
                }
                Err(error) => {
                    let Some(exceeded) = error.downcast_ref::<ContextWindowExceeded>().cloned()
                    else {
                        return Err(error);
                    };
                    if let Some(size) = exceeded.context_size.filter(|size| *size > 0) {
                        self.model.context_window = size;
                    }
                    if let Some(prompt) = exceeded.prompt_tokens {
                        self.calibrate(prompt, messages_tokens(&messages) + tool_specs_tokens(tools));
                    }
                    if shrinks < MAX_TOOL_RESULT_SHRINKS
                        && shrink_tool_results(
                            &mut messages,
                            spec_tokens,
                            &exceeded,
                            self.model.context_window,
                        )
                    {
                        shrinks += 1;
                        self.notices.push(format!(
                            "The MCP tool output exceeded the context window ({} tokens); it was truncated and the request retried.",
                            self.model.context_window
                        ));
                        continue;
                    }
                    return Err(error);
                }
            };
            self.last_prompt_tokens = response.prompt_tokens;
            self.last_completion_tokens = response.completion_tokens;
            self.calibrate(
                response.prompt_tokens as usize,
                messages_tokens(&messages) + tool_specs_tokens(tools),
            );
            if response.tool_calls.is_empty() {
                let (text, calls) = extract_text_tool_calls(&response.text, tools);
                if !calls.is_empty() {
                    response.text = text;
                    response.tool_calls = calls;
                }
            } else {
                resolve_tool_calls(&mut response.tool_calls, tools);
            }
            if tools.is_empty() || response.tool_calls.is_empty() {
                return Ok(response);
            }
            for (position, call) in response.tool_calls.iter_mut().enumerate() {
                if call.id.starts_with("text_call_") {
                    call.id = format!("call_{}", calls_made + position);
                }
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
                    let output = if call.name == READ_TOOL && !self.offload.is_empty() {
                        self.offload.call(&call.arguments)
                    } else {
                        self.run_tool(call).await
                    };
                    let output = self.offload_tool_output(call, output);
                    let tokens = self.real_tokens(estimate_tokens(&output));
                    let mut budget = self.tool_result_budget(&messages, spec_tokens);
                    if self.model.context_window > 0 && tokens > budget {
                        // Make room by offloading older tool context first.
                        self.evict_stale_context(&mut messages, spec_tokens, true);
                        budget = self.tool_result_budget(&messages, spec_tokens);
                    }
                    if self.model.context_window > 0 && tokens > budget {
                        self.notices.push(format!(
                            "The output of tool `{}` (about {tokens} tokens) was truncated to fit the context window.",
                            call.name
                        ));
                        truncate_tool_output(
                            &output,
                            self.estimated(budget).max(MIN_TOOL_RESULT_TOKENS),
                        )
                    } else {
                        output
                    }
                } else {
                    "Tool call limit reached; answer without further tool calls.".to_string()
                };
                messages.push(ChatMessage::tool_result(call.id.clone(), result));
            }
        }
    }

    /// Tokens left for a new tool result in the request.
    fn tool_result_budget(&self, messages: &[ChatMessage], spec_tokens: usize) -> usize {
        let used = self.real_tokens(messages_tokens(messages) + spec_tokens);
        (self.model.context_window * 3 / 4)
            .saturating_sub(used)
            .max(MIN_TOOL_RESULT_TOKENS)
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
                for block in editblock::find_original_update_blocks(response) {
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
        // A reply without edits (an answer, a question or a request to add
        // files) is not a failed edit and must not trigger a reflection.
        if changes.is_empty() {
            return Ok(Vec::new());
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

    /// Estimated tokens of the chat history.
    pub fn history_tokens(&self) -> usize {
        messages_tokens(&self.messages)
    }

    /// Estimated tokens of the tool definitions sent with each request.
    pub fn mcp_tool_tokens(&self) -> usize {
        tool_specs_tokens(&self.tool_specs())
    }

    /// Summarizes older chat history once the request would cross the
    /// compaction threshold (or `max_chat_history_tokens`).
    pub async fn summarize_history(&mut self) -> Result<()> {
        let history = self.history_tokens();
        if history == 0 {
            return Ok(());
        }
        let fixed = messages_tokens(&self.format_messages()).saturating_sub(history)
            + self.mcp_tool_tokens();
        let limit = if self.model.context_window == 0 {
            usize::MAX
        } else {
            self.estimated(self.compaction_limit())
        };
        let mut budget = limit.saturating_sub(fixed);
        if self.max_chat_history_tokens > 0 {
            budget = budget.min(self.max_chat_history_tokens);
        }
        if history <= budget {
            return Ok(());
        }
        let note = self.preserve_transcript(&context::transcript(&self.messages));
        let mut messages = ChatSummary::fit(
            &self.messages,
            budget,
            &self.model.weak_model,
            self.backend.as_ref(),
        )
        .await?
        .messages;
        if let (Some(note), Some(first)) = (note, messages.first_mut()) {
            if first.role == "assistant" && first.content.starts_with(SUMMARY_PREFIX) {
                first.content.push_str(&note);
            }
        }
        self.messages = messages;
        self.notices.push(format!(
            "The chat history (about {history} tokens) was summarized to stay below {:.0}% of the context window.",
            self.compaction_threshold * 100.0
        ));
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
        let plan_commands = std::mem::take(&mut self.pending_shell_commands);
        let result = self
            .send(&format!("Implement the following plan:\n\n{plan}"))
            .await;
        if self.pending_shell_commands.is_empty() {
            self.pending_shell_commands = plan_commands;
        }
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
        output: Option<String>,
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
            Ok(self
                .output
                .clone()
                .unwrap_or_else(|| "fn old() {}".to_string()))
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
    async fn large_tool_output_is_offloaded_and_can_be_read_back() {
        let output: String = (1..=20_000).map(|line| format!("line {line}\n")).collect();
        let backend = Arc::new(MockBackend::with_responses([
            tool_reply("call_1", "fs__read"),
            LlmResponse {
                tool_calls: vec![ToolCallRequest {
                    id: "call_2".into(),
                    name: READ_TOOL.into(),
                    arguments: r#"{"id": "tool-1", "pattern": "^line 12345$"}"#.into(),
                }],
                ..Default::default()
            },
            text_reply(EDIT),
        ]));
        let (temp, mut coder, calls) = tool_coder(backend.clone(), Box::new(AllowTools));
        coder.offload = OffloadStore::new(temp.path().join("offload"));
        coder.mcp = Some(Box::new(FakeTools {
            output: Some(output.clone()),
            calls: calls.clone(),
        }));
        coder.model.context_window = 65_536;
        coder.send("rename the function").await.unwrap();

        let requests = backend.requests.lock().unwrap();
        let reference = &requests[1].last().unwrap().content;
        assert!(context::is_offloaded(reference));
        assert!(reference.starts_with("[Offloaded to `tool-1`"));
        assert!(estimate_tokens(reference) < PREVIEW_TOKENS + 200);
        assert_eq!(
            fs::read_to_string(temp.path().join("offload").join("tool-1.txt")).unwrap(),
            output
        );
        let tool_requests = backend.tool_requests.lock().unwrap();
        assert_eq!(tool_requests[0].len(), 1);
        assert!(tool_requests[1].iter().any(|spec| spec.name == READ_TOOL));
        let read = requests[2].last().unwrap();
        assert_eq!(read.tool_call_id.as_deref(), Some("call_2"));
        assert!(read.content.starts_with("12345: line 12345\n"));
        assert_eq!(calls.lock().unwrap().len(), 1, "the reader is not an MCP call");
        assert_eq!(coder.notices.len(), 1);
    }

    #[tokio::test]
    async fn large_tool_output_is_truncated_to_the_context_window() {
        let backend = Arc::new(MockBackend::with_responses([
            tool_reply("call_1", "fs__read"),
            text_reply(EDIT),
        ]));
        let (_temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
        coder.mcp = Some(Box::new(FakeTools {
            output: Some("x".repeat(400_000)),
            ..Default::default()
        }));
        coder.model.context_window = 65_536;
        coder.tool_offload_tokens = 0;
        coder.send("rename the function").await.unwrap();

        let requests = backend.requests.lock().unwrap();
        let result = requests[1].last().unwrap();
        assert_eq!(result.role, "tool");
        assert!(result.content.contains("tool output truncated"));
        assert!(messages_tokens(&requests[1]) <= 65_536 * 3 / 4 + 100);
        assert_eq!(coder.notices.len(), 1);
    }

    #[tokio::test]
    async fn context_window_error_after_tool_call_shrinks_tool_output_and_retries() {
        let backend = Arc::new(MockBackend::with_responses([
            tool_reply("call_1", "fs__read"),
            text_reply(EDIT),
        ]));
        *backend.error_at.lock().unwrap() = Some((1, r#"request (117570 tokens) exceeds the available context size (65536 tokens), try increasing it"#.to_string()));
        let (temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
        coder.mcp = Some(Box::new(FakeTools {
            output: Some("x".repeat(200_000)),
            ..Default::default()
        }));
        coder.model.context_window = 1_000_000;
        coder.tool_offload_tokens = 0;
        coder.send("rename the function").await.unwrap();

        assert_eq!(
            fs::read_to_string(temp.path().join("main.rs")).unwrap(),
            "fn new() {}\n"
        );
        assert_eq!(coder.model.context_window, 65_536);
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        let before = estimate_tokens(&requests[1].last().unwrap().content);
        let after = &requests[2].last().unwrap().content;
        assert!(after.contains("tool output truncated"));
        assert!(estimate_tokens(after) * 2 < before);
        assert!(coder.notices.iter().any(|notice| notice.contains("MCP tool output")));
    }

    #[tokio::test]
    async fn stale_tool_results_are_offloaded_near_the_context_limit() {
        let backend = Arc::new(MockBackend::with_responses([
            tool_reply("call_1", "fs__read"),
            tool_reply("call_2", "fs__read"),
            text_reply(EDIT),
        ]));
        let (temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
        coder.offload = OffloadStore::new(temp.path().join("offload"));
        coder.mcp = Some(Box::new(FakeTools {
            output: Some("y".repeat(16_000)),
            ..Default::default()
        }));
        coder.tool_offload_tokens = 0;
        let base = messages_tokens(&coder.format_messages()) + coder.mcp_tool_tokens();
        // Two results (4000 tokens each) cross the threshold, one does not.
        coder.model.context_window = ((base + 6_000) as f64 / 0.85) as usize;
        coder.send("rename the function").await.unwrap();

        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        let third = &requests[2];
        let results: Vec<_> = third.iter().filter(|message| message.role == "tool").collect();
        assert_eq!(results.len(), 2);
        assert!(context::is_offloaded(&results[0].content));
        assert_eq!(results[1].content, "y".repeat(16_000));
        assert!(messages_tokens(third) < messages_tokens(&requests[1]) + 1_000);
        assert!(coder.notices.iter().any(|notice| notice.contains("older tool result")));
        assert!(!coder.notices.iter().any(|notice| notice.contains("truncated")));
    }

    #[tokio::test]
    async fn history_is_summarized_before_the_threshold_and_transcript_kept() {
        let backend = Arc::new(MockBackend::new(["Partial summary.", "Short summary."]));
        let (temp, mut coder, _calls) = tool_coder(backend.clone(), Box::new(AllowTools));
        coder.offload = OffloadStore::new(temp.path().join("offload"));
        coder.messages.push(ChatMessage::new("user", "needle: the port is 4711"));
        coder.messages.push(ChatMessage::new("assistant", "z".repeat(40_000)));
        let fixed = messages_tokens(&coder.format_messages()) - coder.history_tokens()
            + coder.mcp_tool_tokens();
        coder.model.context_window = fixed + 8_000;
        coder.summarize_history().await.unwrap();

        assert_eq!(coder.messages.len(), 1);
        let summary = &coder.messages[0].content;
        assert!(summary.starts_with(&format!("{SUMMARY_PREFIX}Short summary.")));
        assert!(summary.contains("`history-1`"));
        assert!(coder.offload.call(r#"{"id": "history-1", "pattern": "needle"}"#).contains("port is 4711"));
        assert_eq!(coder.notices.len(), 1);
    }

    #[tokio::test]
    async fn send_compacts_proactively_when_the_new_turn_crosses_the_threshold() {
        let backend = Arc::new(MockBackend::new(["Summary.", "Answer."]));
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
        coder.model.context_window = messages_tokens(&coder.format_messages()) + 100;

        assert_eq!(coder.send(&"q".repeat(400)).await.unwrap(), "Answer.");
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "no rejected request was needed");
        assert_eq!(coder.messages[0].content, format!("{SUMMARY_PREFIX}Summary."));
        assert!(coder.notices[0].contains("compacted"));
    }

    #[tokio::test]
    async fn token_estimates_are_calibrated_from_reported_usage() {
        let backend = Arc::new(MockBackend::with_responses([LlmResponse {
            text: "ok".into(),
            prompt_tokens: 1,
            ..Default::default()
        }]));
        let mut coder = Coder::new(
            std::env::temp_dir(),
            ModelSettings::from_name("sonnet", None, None),
            Box::new(backend.clone()),
            None,
        );
        coder.stream = false;
        coder.chat_mode = "ask".to_string();
        coder.send("hi").await.unwrap();
        let estimated = messages_tokens(&backend.requests.lock().unwrap()[0]);
        assert!(estimated > 2);
        assert_eq!(coder.token_ratio, 0.5, "ratio is clamped");
        coder.calibrate(estimated * 2, estimated);
        assert_eq!(coder.token_ratio, 2.0);
        assert_eq!(coder.real_tokens(100), 200);
        assert_eq!(coder.estimated(200), 100);
    }

    #[test]
    fn truncate_tool_output_keeps_short_text() {
        assert_eq!(truncate_tool_output("short", 10), "short");
        let truncated = truncate_tool_output(&"ä".repeat(100), 5);
        assert!(truncated.starts_with(&"ä".repeat(20)));
        assert!(truncated.contains("about 20 of 25 tokens omitted"));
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
    async fn ask_mode_collects_suggested_shell_commands() {
        let backend = Arc::new(MockBackend::new([
            "Run this:\n```bash\ncargo test\n```",
            "```bash\ncargo test\n```",
        ]));
        let mut coder = Coder::new(
            std::env::temp_dir(),
            ModelSettings::from_name("sonnet", None, None),
            Box::new(backend.clone()),
            None,
        );
        coder.stream = false;
        coder.chat_mode = "ask".to_string();
        coder.send("how do I test?").await.unwrap();
        assert_eq!(coder.pending_shell_commands.len(), 1);
        assert_eq!(coder.pending_shell_commands[0].command, "cargo test");

        coder.suggest_shell_commands = false;
        coder.send("again").await.unwrap();
        assert!(coder.pending_shell_commands.is_empty());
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

    #[tokio::test]
    async fn replies_without_edits_do_not_trigger_reflections() {
        for format in ["whole", "udiff", "diff"] {
            let temp = tempfile::tempdir().unwrap();
            let backend = Arc::new(MockBackend::new([
                "Please add src/lib.rs to the chat so I can edit it.",
            ]));
            let mut coder = Coder::new(
                temp.path().to_path_buf(),
                ModelSettings::from_name("sonnet", None, Some(format)),
                Box::new(backend.clone()),
                None,
            );
            coder.auto_commits = false;
            coder.stream = false;
            let reply = coder.send("change the library").await.unwrap();
            assert!(reply.contains("src/lib.rs"), "{format}");
            assert_eq!(backend.requests.lock().unwrap().len(), 1, "{format}");
            assert_eq!(coder.messages.len(), 2, "{format}");
        }
    }

    #[tokio::test]
    async fn replies_cut_off_by_the_token_limit_are_continued_and_applied() {
        let temp = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::with_responses([
            LlmResponse {
                text: "tableau/Cargo.toml\n```\n[package]\nname = \"tableau\"\n```\n\ntableau/src/lib.rs\n```rust\npub fn token() -> u32 {\n    let value = 4".into(),
                truncated: true,
                ..Default::default()
            },
            LlmResponse {
                text: "2;\n    value\n}\n```".into(),
                ..Default::default()
            },
        ]));
        let mut coder = Coder::new(
            temp.path().to_path_buf(),
            ModelSettings::from_name("sonnet", None, Some("whole")),
            Box::new(backend.clone()),
            None,
        );
        coder.auto_commits = false;
        coder.stream = false;
        coder.max_reflections = 0;
        coder.send("add a tableau package").await.unwrap();

        assert_eq!(
            fs::read_to_string(temp.path().join("tableau/src/lib.rs")).unwrap(),
            "pub fn token() -> u32 {\n    let value = 42;\n    value\n}"
        );
        assert!(temp.path().join("tableau/Cargo.toml").exists());
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let last = requests[1].last().unwrap();
        assert_eq!(last.content, CONTINUE_INSTRUCTION);
        // The continuation exchange is not kept in the chat history.
        assert_eq!(coder.messages.len(), 2);
        assert!(coder.messages[1].content.ends_with("value\n}\n```"));
    }

    #[test]
    fn continuations_drop_repeated_text() {
        let mut text = "fn main() {\n    println!(\"hello world\");".to_string();
        join_continuation(&mut text, "    println!(\"hello world\");\n}\n");
        assert_eq!(text, "fn main() {\n    println!(\"hello world\");\n}\n");

        let mut text = "let value = 4".to_string();
        join_continuation(&mut text, "2;");
        assert_eq!(text, "let value = 42;");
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
