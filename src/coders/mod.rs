pub mod editblock;
pub mod shell;
pub mod terminal;
pub mod udiff;
pub mod undo;
pub mod wholefile;

use anyhow::{Context, Result, anyhow};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use crate::cli::spinner::{Spinner, ThinkFilter};
use crate::context::history::ChatSummary;
use crate::context::memory::{self, MemoryStore};
use crate::context::rag::{RagIndex, TurnContext};
use crate::context::skills::SkillStore;
use crate::context::{
    self, DEFAULT_COMPACTION_THRESHOLD, DEFAULT_OFFLOAD_TOKENS, OffloadStore, PREVIEW_TOKENS,
    READ_TOOL, evict_stale_tool_context, offload_reference,
};
use crate::llm::models::{ModelSettings, WindowCheck, WindowSource, context_window};
use crate::llm::usage::{Metered, UsageMeter};
use crate::llm::{
    ChatMessage, ContextWindowExceeded, LlmBackend, LlmResponse, ToolCallRequest, ToolSpec,
    extract_text_tool_calls, flatten_tool_history, is_tool_format_error, resolve_tool_calls,
};
use crate::lsp::{self, LspManager};
use crate::prompts::{
    self, COMMIT_MESSAGE, CONTINUE_STEPS, EDITS_APPLIED_BEFORE_TOOLS, EDITS_FAILED_BEFORE_TOOLS,
    EDITS_ONLY_WITH_TOOLS, LSP_ERRORS, SUMMARY_PREFIX, TOOLS_FORMAT, fmt_system_parts,
};
use crate::folders::{Folders, innermost};
use crate::repo::GitRepo;
use crate::repo::map::{RepoMapCache, mentioned_words};
use crate::team;
use crate::tools::builtin::edit::{self, Edit};
use crate::tools::builtin::todo::{self, TODO_TOOL, Todo, TodoList};
use crate::tools::hooks::Checked;
use crate::tools::{Decision, TOOL_DECLINED, ToolContext, Toolbox};
use crate::utils::{estimate_tokens, model_path, resolve_path};
use crate::workspace::Claims;
use similar::TextDiff;

/// A reply holds edits although the model may only edit with tools.
#[derive(Debug)]
struct EditsInReply;

impl std::fmt::Display for EditsInReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("changes written in a reply are not applied, only calls of edit_file and write_file (edit-format `tools`)")
    }
}

impl std::error::Error for EditsInReply {}

const TOOL_LIMIT_INSTRUCTION: &str = "No more tool calls are possible. Answer now using the tool results above; do not call any tool. If work is left, say what is done and what comes next.";

/// Smallest size (in estimated tokens) a tool result is truncated to.
/// Result of every `memory_write` call after the first of an answer; the
/// call is not run and the user is not asked.
const MEMORY_WRITE_LIMIT_MESSAGE: &str = "Not saved: only one memory_write is allowed per answer, and the user was not asked. If something else must be remembered, merge it into a single note in a later answer.";
const MIN_TOOL_RESULT_TOKENS: usize = 256;
/// How often tool results are shrunk after a context-window error.
const MAX_TOOL_RESULT_SHRINKS: usize = 3;
/// How often a reply cut off by the output token limit is continued.
const MAX_CONTINUATIONS: usize = 5;
const CONTINUE_INSTRUCTION: &str = "Your previous reply was cut off because it hit the output token limit. Continue exactly where it stopped, even in the middle of a line or code block. Do not repeat any text, do not restart a code block or edit block, and do not add any preamble.";

/// How many files are named when a request is too large, the largest first.
const LISTED_FILES: usize = 5;

/// How many agents work at the same time when `--parallel-agents` is not given.
pub const DEFAULT_PARALLEL_AGENTS: usize = 4;

/// Appends a continuation to a cut-off reply, dropping text the model
/// repeated from the end of the reply.
fn join_continuation(text: &mut String, continuation: &str) {
    let max = text.len().min(continuation.len()).min(2_000);
    let overlap = (1..=max)
        .rev()
        .filter(|&len| {
            text.is_char_boundary(text.len() - len) && continuation.is_char_boundary(len)
        })
        .find(|&len| len >= 16 && text.ends_with(&continuation[..len]))
        .unwrap_or(0);
    text.push_str(&continuation[overlap..]);
}

/// How full the context window is, as shown to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextFill {
    pub used: usize,
    /// Size of the context window; 0: not known.
    pub size: usize,
    /// The server has not yet reported the tokens of any request.
    pub used_estimated: bool,
    /// Neither the server nor any metadata names the size.
    pub size_guessed: bool,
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
                + spec
                    .description
                    .as_deref()
                    .map(estimate_tokens)
                    .unwrap_or(0)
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

/// Receives what the coder produces while it works. Without an observer,
/// streamed text goes to stdout (the terminal REPL). The ACP server sets one
/// so that stdout stays reserved for the protocol and the editor gets
/// structured updates instead.
pub trait CoderObserver: Send + Sync {
    /// A piece of the model's reply (streamed chunks, or the line breaks
    /// between a reply and its tool calls).
    fn text(&self, chunk: &str);
    /// Text that shows the work behind the answer rather than the answer
    /// itself, such as the replies of team members (see [`crate::team`]).
    fn thought(&self, chunk: &str) {
        self.text(chunk);
    }
    /// A tool call is about to run; `title` is the name shown to the user.
    fn tool_call(&self, _call: &ToolCallRequest, _title: &str) {}
    /// The result of a call announced with [`Self::tool_call`]. Only those that ask other
    /// agents run at the same time; the id tells them apart.
    fn tool_result(&self, _call: &ToolCallRequest, _output: &str) {}
    /// An edit is about to be written to `path` (`old` is `None` for a new file).
    fn file_edit(&self, _path: &Path, _old: Option<&str>, _new: &str) {}
    /// A request was answered, or more is known about the context window.
    fn context(&self, _context: ContextFill) {}
    /// The steps of the task have changed; empty when there are none any more.
    fn todos(&self, _todos: &[Todo]) {}
    /// Tells which agent begins to work, as a thought that names it.
    fn announce(&self, text: &str) {
        self.thought(text);
    }
    /// The agent has said all it has to say for now.
    fn pause(&self) {}
    /// The agent was stopped in the middle of its work.
    fn stopped(&self) {}
    /// The observer for the tool calls and edits of another agent; `None` when this one
    /// needs not tell them apart.
    fn for_agent(&self, _agent: &str) -> Option<std::sync::Arc<dyn CoderObserver>> {
        None
    }
}

pub struct Coder {
    pub root: PathBuf,
    /// Where the options of the project are, see [`crate::cli::args::Args::options_dir`].
    pub options_dir: PathBuf,
    pub model: ModelSettings,
    pub chat_mode: String,
    pub files: Vec<PathBuf>,
    pub read_only_files: HashSet<PathBuf>,
    pub repo: Option<GitRepo>,
    /// The folders the user has opened besides `root`.
    pub folders: Folders,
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
    /// Tokens and costs of all requests, also those of the team members.
    pub usage: std::sync::Arc<UsageMeter>,
    /// Tokens in the context: those of the last request and its reply, after
    /// [`Self::update_context_used`] those of the next one. 0: not known yet.
    pub context_used: usize,
    /// Built-in tools and the external (MCP) tools with their approver.
    pub tools: Toolbox,
    /// Offer the tools that read and search the project, run commands and
    /// fetch web pages.
    pub agent_tools: bool,
    pub max_tool_calls: usize,
    /// How often the model is asked to go on when it ends its reply although
    /// steps of its list (`update_todos`) are still open.
    pub max_continuations: usize,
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
    /// Whether [`Self::token_ratio`] comes from numbers of the server.
    pub calibrated: bool,
    /// The model of the last answer, which its server has loaded.
    answered_by: Option<String>,
    /// The server was just asked for the context window, before this answer.
    window_asked: bool,
    /// Parsed files and the last rendered repository map.
    pub repo_map_cache: std::sync::Mutex<RepoMapCache>,
    /// Receives streamed text, tool calls and edits; `None` prints to stdout.
    pub observer: Option<std::sync::Arc<dyn CoderObserver>>,
    /// Language servers that check edits and back the `lsp_*` tools.
    pub lsp: Option<std::sync::Arc<LspManager>>,
    /// Show a "Thinking" spinner on stderr while waiting for the answer
    /// (terminal mode only, never with an observer).
    pub spinner: bool,
    /// Tool definitions are sent with shortened descriptions; set once the
    /// full definitions did not fit the context window.
    pub compact_tool_specs: bool,
    /// Files added since the last request.
    new_files: HashSet<PathBuf>,
    /// Files added for the current request; they stay when files of earlier
    /// turns leave the chat to fit the context window.
    turn_files: HashSet<PathBuf>,
    /// The repository map is left out of the current turn to fit the context
    /// window.
    skip_repo_map: bool,
    /// Notes kept across sessions; `None` when memory is disabled.
    pub memory: Option<MemoryStore>,
    /// Claude's skills; `None` outside of a persuader project or when disabled.
    pub skills: Option<SkillStore>,
    /// Semantic search over code and documents; `None` when disabled.
    pub rag: Option<std::sync::Arc<RagIndex>>,
    /// Most tokens of document excerpts added per turn (0: none).
    pub rag_context_tokens: usize,
    /// What the semantic search found for the current turn.
    rag_turn: TurnContext,
    /// The document excerpts are left out of the current turn to fit the
    /// context window.
    skip_rag_context: bool,
    /// A failed embedding search was reported (once per session).
    rag_warned: bool,
    /// The agent's role in team mode (rendered `TEAM_LEAD` or `TEAM_MEMBER`
    /// prompt), appended to the system prompt; empty outside team mode.
    pub team_prompt: String,
    /// The instructions of the agent profile, appended to the system prompt.
    pub profile_prompt: String,
    /// The agent profiles and the one in use.
    pub profiles: crate::profiles::Active,
    /// What the session has from extensions.
    pub extensions: crate::extensions::Loaded,
    /// The edits of this session that can be undone.
    pub undo_log: undo::UndoLog,
    /// The steps of the current task (`update_todos`); `None` for team members,
    /// whose work is a step of the lead.
    pub todos: Option<TodoList>,
    /// The Kanban board the team works on.
    pub board: Option<crate::boards::BoardLink>,
    /// What the edit tools wrote and nobody has committed yet.
    tool_edits: ToolEdits,
    /// The files this agent is changing; the members of a team work in one workspace.
    pub claims: Claims,
    /// How many agents work at the same time for this one, at most.
    pub parallel_agents: usize,
    /// What the user asked for in the current turn.
    request: String,
    round: Round,
}

/// What happened since the user's message or the last request to go on.
#[derive(Default)]
struct Round {
    tool_calls: usize,
    /// The user declined the last tool call.
    declined: bool,
    /// The model made or changed its list of steps; kept for the whole turn.
    planned: bool,
}

/// `output` with what the model has to know about its call.
fn with_note(note: Option<String>, output: String) -> String {
    match note {
        Some(note) => format!("{note}\n\n{output}"),
        None => output,
    }
}

/// Edits of the tools are committed together at the end of an answer: a commit
/// (and its message from the model) for every small edit would be too much.
#[derive(Default)]
struct ToolEdits {
    /// Files to commit.
    files: Vec<PathBuf>,
    /// The undo step they belong to.
    step: Option<u64>,
}

impl Coder {
    pub fn new(
        root: PathBuf,
        model: ModelSettings,
        backend: Box<dyn LlmBackend>,
        repo: Option<GitRepo>,
    ) -> Self {
        Self {
            options_dir: root.clone(),
            root,
            model,
            chat_mode: "code".to_string(),
            files: Vec::new(),
            read_only_files: HashSet::new(),
            repo,
            folders: Folders::default(),
            backend,
            messages: Vec::new(),
            stream: true,
            spinner: false,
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
            commit_prompt: COMMIT_MESSAGE.text().to_string(),
            attribute_commit_message_author: false,
            git_commit_verify: true,
            auto_test: false,
            test_cmd: None,
            last_prompt_tokens: 0,
            last_completion_tokens: 0,
            usage: std::sync::Arc::default(),
            context_used: 0,
            tools: Toolbox::default(),
            agent_tools: false,
            max_tool_calls: 25,
            max_continuations: 10,
            notices: Vec::new(),
            offload: OffloadStore::default(),
            compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
            tool_offload_tokens: DEFAULT_OFFLOAD_TOKENS,
            token_ratio: 1.0,
            calibrated: false,
            answered_by: None,
            window_asked: false,
            repo_map_cache: std::sync::Mutex::new(RepoMapCache::default()),
            observer: None,
            lsp: None,
            compact_tool_specs: false,
            new_files: HashSet::new(),
            turn_files: HashSet::new(),
            skip_repo_map: false,
            memory: None,
            skills: None,
            todos: Some(TodoList::default()),
            board: None,
            rag: None,
            rag_context_tokens: 1024,
            rag_turn: TurnContext::default(),
            skip_rag_context: false,
            rag_warned: false,
            team_prompt: String::new(),
            profile_prompt: String::new(),
            profiles: crate::profiles::Active::default(),
            extensions: crate::extensions::Loaded::default(),
            undo_log: undo::UndoLog::default(),
            tool_edits: ToolEdits::default(),
            claims: Claims::default(),
            parallel_agents: DEFAULT_PARALLEL_AGENTS,
            request: String::new(),
            round: Round::default(),
        }
    }

    pub fn add_file(&mut self, path: impl AsRef<Path>, read_only: bool) {
        let path = resolve_path(&self.root, &path.as_ref().to_string_lossy());
        if !self.files.contains(&path) {
            self.files.push(path.clone());
        }
        self.new_files.insert(path.clone());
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
        if let Some(todos) = &self.todos
            && !todos.get().is_empty()
        {
            todos.set(Vec::new());
            self.show_todos();
        }
    }

    /// Shows the steps of the task to the user.
    fn show_todos(&self) {
        let todos = self.todos.as_ref().map(TodoList::get).unwrap_or_default();
        match &self.observer {
            Some(observer) => observer.todos(&todos),
            None => terminal::show_todos(&todos),
        }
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

    /// The Git repositories of the project and the other open folders, each one once.
    pub fn repos(&self) -> impl Iterator<Item = &GitRepo> {
        let main = self.repo.as_ref();
        let others = self.folders.repos().iter();
        main.into_iter()
            .chain(others.filter(move |repo| main.is_none_or(|main| main.root != repo.root)))
    }

    /// The Git repository that `path` is in.
    pub fn repo_of(&self, path: &Path) -> Option<&GitRepo> {
        let root = innermost(self.repos().map(|repo| repo.root.as_path()), path)?;
        self.repos().find(|repo| repo.root == root)
    }

    /// The files of the repository (tracked by Git), relative to the root, and those of
    /// the other open folders with their absolute path.
    pub fn repo_files(&self) -> Vec<PathBuf> {
        let tracked = |repo: &GitRepo| repo.tracked_files().unwrap_or_default();
        let mut files = self.repo.as_ref().map(tracked).unwrap_or_default();
        let main = self.repo.as_ref().map(|repo| &repo.root);
        for repo in self.repos().filter(|repo| Some(&repo.root) != main) {
            let others = tracked(repo).into_iter().map(|file| repo.root.join(file));
            // Only the folders are open, which can be a part of the repository.
            files.extend(others.filter(|file| {
                let folders = self.folders.paths().iter();
                innermost(folders.map(PathBuf::as_path), file).is_some()
            }));
        }
        files
    }

    fn repo_map_text(&self) -> String {
        if !self.model.use_repo_map || self.map_tokens == 0 || self.skip_repo_map {
            return String::new();
        }
        let file_list = self.repo_files();
        let chat_files: Vec<PathBuf> = self
            .files
            .iter()
            .map(|file| file.strip_prefix(&self.root).unwrap_or(file).to_path_buf())
            .collect();
        let mut mentioned = self
            .messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .map(|message| mentioned_words(&message.content))
            .unwrap_or_default();
        mentioned.extend(self.rag_turn.mentioned.iter().cloned());
        let mut cache = self
            .repo_map_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.render(
            &self.root,
            &file_list,
            &chat_files,
            &mentioned,
            self.map_tokens,
        )
    }

    /// Document excerpts of the current turn, unless left out to fit.
    fn rag_excerpts(&self) -> &str {
        if self.skip_rag_context {
            ""
        } else {
            &self.rag_turn.excerpts
        }
    }

    /// Searches code and documents for the user's message: code hits rank
    /// higher in the repo map, document hits become excerpts.
    async fn search_turn(&mut self, user_text: &str) {
        self.rag_turn = TurnContext::default();
        let Some(rag) = self.rag.clone() else {
            return;
        };
        // Also for `semantic_search` calls of this turn.
        rag.set_files(self.repo_files());
        if user_text.trim().chars().count() < 3 {
            return;
        }
        let (query, tokens) = (user_text.to_string(), self.rag_context_tokens);
        // Reading files, loading the model and embedding block.
        let search = tokio::task::spawn_blocking(move || rag.turn_context(&query, tokens)).await;
        let Ok((context, result)) = search else {
            return;
        };
        if result.embedded >= 50 {
            self.notices.push(format!(
                "Semantic search: indexed {} new or changed chunks ({} in total).",
                result.embedded, result.chunks
            ));
        }
        if let Some(notice) = result.notice()
            && !self.rag_warned
        {
            self.rag_warned = true;
            self.notices.push(notice);
        }
        self.rag_turn = context;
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
        let context_prompts = prompts::context_prompts(&self.model.edit_format, &self.chat_mode);
        let options = prompts::PromptOptions {
            // The model runs commands itself then; asked for suggestions, too,
            // it writes them down for the user instead of calling the tool.
            suggest_shell_commands: self.suggest_shell_commands && !self.offers_agent_tools(),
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
        let memory_index = self
            .memory
            .as_ref()
            .map(MemoryStore::index)
            .unwrap_or_default();
        if !memory_index.is_empty() {
            system.push_str("\n\n");
            system.push_str(
                prompts::MEMORY_INDEX
                    .text()
                    .trim_end()
                    .replace("{memory_index}", &memory_index)
                    .as_str(),
            );
        }
        if !self.folders.paths().is_empty() {
            let list = |path: &PathBuf| format!("- {}", model_path(path));
            let folders: Vec<String> = self.folders.paths().iter().map(list).collect();
            system.push_str("\n\n");
            system.push_str(
                &prompts::FOLDERS
                    .text()
                    .trim_end()
                    .replace("{root}", &model_path(&self.root))
                    .replace("{folders}", &folders.join("\n")),
            );
        }
        if self.offers_agent_tools() {
            system.push_str("\n\n");
            system.push_str(&prompts::agent_tools(&self.model.edit_format));
            let todos = self.todos.as_ref().map(TodoList::get).unwrap_or_default();
            if !todos.is_empty() {
                let text = prompts::OPEN_TODOS.text().trim_end();
                system.push_str("\n\n");
                system.push_str(&text.replace("{todos}", &todo::lines(&todos)));
            }
        }
        let skills = self
            .skills
            .as_ref()
            .map(|skills| skills.index(self.model.context_window))
            .unwrap_or_default();
        if !skills.is_empty() {
            system.push_str("\n\n");
            system.push_str(
                prompts::SKILLS_INDEX
                    .text()
                    .trim_end()
                    .replace("{skills}", &skills)
                    .as_str(),
            );
        }
        if !self.team_prompt.trim().is_empty() {
            system.push_str("\n\n");
            system.push_str(self.team_prompt.trim_end());
        }
        if !self.profile_prompt.trim().is_empty() {
            system.push_str("\n\n");
            system.push_str(self.profile_prompt.trim_end());
        }
        let mut messages = vec![ChatMessage::new("system", system)];
        let examples = prompts::examples(&self.model.edit_format, &self.chat_mode, "```");
        if self.model.examples_as_sys_msg && !examples.is_empty() {
            messages[0].content.push_str("\n\n");
            messages[0]
                .content
                .push_str(prompts::EXAMPLES_SYSTEM_PREFIX.text().trim_end());
            messages[0].content.push('\n');
            for example in examples {
                messages[0]
                    .content
                    .push_str(&format!("\n{}: {}", example.role, example.content));
            }
        } else if !examples.is_empty() {
            messages.extend(examples);
            // Else the model takes the examples for earlier requests of the user.
            messages.push(ChatMessage::new(
                "user",
                prompts::EXAMPLES_END.text().trim_end(),
            ));
            messages.push(ChatMessage::new(
                "assistant",
                prompts::EXAMPLES_END_REPLY.text().trim_end(),
            ));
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
                prompts::REPO_CONTENT_ASSISTANT_REPLY.text(),
            ));
        }

        let excerpts = self.rag_excerpts();
        if !excerpts.is_empty() {
            messages.push(ChatMessage::new(
                "user",
                prompts::RAG_CONTEXT_PREFIX
                    .text()
                    .trim_end()
                    .replace("{excerpts}", excerpts.trim_end()),
            ));
            messages.push(ChatMessage::new(
                "assistant",
                prompts::RAG_CONTEXT_REPLY.text(),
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
                prompts::READ_ONLY_ASSISTANT_REPLY.text(),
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
        // Left over from an answer that was cancelled.
        self.commit_tool_edits().await;
        self.pending_shell_commands.clear();
        self.last_diff.clear();
        if self.todos.as_ref().is_some_and(TodoList::clear_completed) {
            self.show_todos();
        }
        self.turn_files = std::mem::take(&mut self.new_files);
        self.skip_repo_map = false;
        self.skip_rag_context = false;
        self.request = user_text.to_string();
        self.round = Round::default();
        self.check_window().await;
        self.window_asked = false;
        let mut turn_start = self.messages.len();
        self.messages.push(ChatMessage::new("user", user_text));
        self.search_turn(user_text).await;
        let mut compacted = false;
        self.make_room(&mut turn_start, &mut compacted).await;
        let mut reflection = 0;
        let mut continuations = 0;
        loop {
            let response = self
                .complete_fitting(&mut turn_start, &mut compacted)
                .await?;
            let response = self
                .continue_truncated(response, &mut turn_start, &mut compacted)
                .await?;
            self.messages
                .push(ChatMessage::new("assistant", &response.text));
            if self.chat_mode == "ask" || self.chat_mode == "architect" {
                self.collect_shell_commands(&response.text);
                return Ok(response.text);
            }
            let changes = self.checked_changes(&response.text).await;
            // Diagnostics need written files: not in dry-run mode.
            let checked =
                !self.dry_run && changes.as_ref().is_ok_and(|changes| !changes.is_empty());
            let lsp = self.lsp.clone().filter(|_| checked);
            let baseline = match (&lsp, &changes) {
                (Some(lsp), Ok(changes)) => {
                    let paths: Vec<PathBuf> = changes.keys().cloned().collect();
                    Some(lsp.baseline(&paths).await)
                }
                _ => None,
            };
            match changes.and_then(|changes| self.write_changes(changes, false)) {
                Ok(changed) => {
                    let committed = if self.auto_commits && !self.dry_run && !changed.is_empty() {
                        self.auto_commit(&changed, user_text).await
                    } else {
                        Ok(())
                    };
                    self.claims.release();
                    committed?;
                    if let (Some(lsp), Some(baseline)) = (lsp, baseline) {
                        let errors = self.new_errors(&lsp, &changed, &baseline).await;
                        self.notices.extend(lsp.take_notices());
                        if !errors.is_empty() {
                            let report = lsp.format_diagnostics(&errors, lsp::MAX_REPORTED);
                            if reflection < self.max_reflections {
                                self.notices.push(format!(
                                    "The language server found {} new error(s); asking the model to fix them:\n{}",
                                    errors.len(),
                                    report.trim_end()
                                ));
                                self.messages.push(ChatMessage::new(
                                    "user",
                                    LSP_ERRORS.text().replace("{errors}", report.trim_end()),
                                ));
                                reflection += 1;
                                continue;
                            }
                            self.notices.push(format!(
                                "The language server still reports {} error(s) after {} reflection(s):\n{}",
                                errors.len(),
                                self.max_reflections,
                                report.trim_end()
                            ));
                        }
                    }
                    if !self.goes_on(&response.text, !changed.is_empty(), continuations) {
                        self.collect_shell_commands(&response.text);
                        return Ok(response.text);
                    }
                    continuations += 1;
                    self.show_unfinished(&response.text);
                    self.round = Round {
                        planned: true,
                        ..Round::default()
                    };
                    // Some servers refuse a message without text.
                    if let Some(last) = self.messages.last_mut()
                        && last.content.trim().is_empty()
                    {
                        last.content = "(no text)".to_string();
                    }
                    // What was done so far is an earlier turn: it may be
                    // summarized, and it stays when the next request fails.
                    turn_start = self.messages.len();
                    self.messages
                        .push(ChatMessage::new("user", CONTINUE_STEPS.text().trim_end()));
                    compacted = false;
                    reflection = 0;
                    self.make_room(&mut turn_start, &mut compacted).await;
                }
                Err(error) => {
                    self.claims.release();
                    if error.is::<EditsInReply>() {
                        if reflection == self.max_reflections {
                            self.notices
                                .push(format!("Edits in the last reply were ignored: {error}."));
                            return Ok(response.text);
                        }
                        self.messages.push(ChatMessage::new(
                            "user",
                            EDITS_ONLY_WITH_TOOLS.text().trim_end(),
                        ));
                        reflection += 1;
                        continue;
                    }
                    if reflection == self.max_reflections {
                        return Err(anyhow!(
                            "failed to apply model edits after {} reflection(s): {error}",
                            self.max_reflections
                        ));
                    }
                    self.messages.push(ChatMessage::new("user", format!("The edits could not be applied: {error}. Re-read the files and return corrected edits.")));
                    reflection += 1;
                }
            }
        }
    }

    /// Whether the model has to be asked to go on: only the user sees a reply
    /// without tool calls as an end, many models just show their next edit or
    /// what they are about to do. When it ends with open steps, a notice says so.
    fn goes_on(&mut self, reply: &str, edited: bool, continuations: usize) -> bool {
        // An unfinished list of an earlier task is no reason to go on with it.
        if !self.round.planned || self.dry_run || !self.offers_agent_tools() {
            return false;
        }
        let todos = self.todos.as_ref().map(TodoList::get).unwrap_or_default();
        let open = todos
            .iter()
            .filter(|todo| todo.status != todo::Status::Completed)
            .count();
        // The user can see that a question waits for them.
        if open == 0 || (!edited && reply.trim_end().ends_with('?')) {
            return false;
        }
        let progress = (edited || self.round.tool_calls > 0) && !self.round.declined;
        if progress && continuations < self.max_continuations {
            return true;
        }
        let limit = if progress && continuations > 0 {
            format!(" after going on {continuations} time(s) by itself (see `max-continuations`)")
        } else {
            String::new()
        };
        self.notices.push(format!(
            "The agent stopped{limit} with {open} of {} steps open. Write \"continue\" to go on.",
            todos.len()
        ));
        false
    }

    /// Sets a reply after which the model goes on apart from the next one.
    /// Without streaming nobody has seen it yet, as only the last is returned.
    fn show_unfinished(&self, reply: &str) {
        let text = if self.stream { "" } else { reply };
        match &self.observer {
            Some(observer) => observer.text(&format!("{text}\n\n")),
            None => println!("{text}\n"),
        }
    }

    /// Trims and then summarizes the chat before the current turn when the chat
    /// takes too much of the context window.
    async fn make_room(&mut self, turn_start: &mut usize, compacted: &mut bool) {
        if *turn_start > 0 && self.exceeds_compaction_limit() {
            let saved = self.trim_history(*turn_start);
            if saved > 0 {
                self.notices.push(format!(
                    "The chat reached {:.0}% of the context window ({} tokens); reasoning and code of earlier replies were removed from the history (about {saved} tokens).",
                    self.compaction_threshold * 100.0,
                    self.model.context_window
                ));
            }
        }
        if *turn_start > 0 && self.exceeds_compaction_limit() {
            match self.compact_history(*turn_start).await {
                Ok(kept) => {
                    self.notices.push(format!(
                        "The chat reached {:.0}% of the context window ({} tokens); the chat history was compacted into a summary.",
                        self.compaction_threshold * 100.0,
                        self.model.context_window
                    ));
                    *turn_start = kept;
                    *compacted = true;
                }
                Err(error) => self
                    .notices
                    .push(format!("Could not compact the chat history: {error:#}")),
            }
        }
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
            if self.messages.last().is_some_and(|message| {
                message.role == "user" && message.content == CONTINUE_INSTRUCTION
            }) {
                self.messages.truncate(self.messages.len() - 2);
            }
            let next = next?;
            join_continuation(&mut response.text, &next.text);
            response.tokens.output += next.tokens.output;
            response.tokens.input = next.tokens.input;
            response.tool_calls = next.tool_calls;
            response.truncated = next.truncated;
        }
        Ok(response)
    }

    /// Asks the server for the context window as long as it has not answered,
    /// and once more after the first answer of a model. The question at the
    /// start fails easily: a server that computes or loads a model is slow.
    async fn check_window(&mut self) {
        let used = self.answered_by.as_ref() == Some(&self.model.name);
        let ask = match self.model.window_check {
            WindowCheck::Open => !self.window_asked,
            WindowCheck::BeforeUse => used,
            WindowCheck::Done => false,
        };
        if !ask {
            return;
        }
        self.window_asked = true;
        let before = self.context_fill();
        let served = self.backend.context_window(&self.model.name).await;
        self.model.adopt_window(served, used);
        if let Some(observer) = &self.observer
            && self.context_used > 0
            && self.context_fill() != before
        {
            observer.context(self.context_fill());
        }
    }

    /// Completes the current chat so that it fits the context window. Before
    /// sending, a request that is estimated to be too large is made smaller
    /// with [`Self::shrink_request`]; one that still does not fit is not sent.
    /// When the server rejects it, the reported context size is adopted and the
    /// request shrunk further and retried. If nothing is left to remove, the
    /// current turn is dropped and the error returned.
    ///
    /// A guessed window refuses nothing and removes no files: the real one may
    /// be much larger, so that the server has to decide.
    async fn complete_fitting(
        &mut self,
        turn_start: &mut usize,
        compacted: &mut bool,
    ) -> Result<LlmResponse> {
        let guess = self.model.window_source == WindowSource::Guess;
        while self.model.context_window > 0 && self.request_tokens() > self.request_limit() {
            if !self.shrink_request(turn_start, compacted, !guess).await {
                break;
            }
        }
        let tokens = self.request_tokens();
        if self.model.context_window > 0 && tokens > self.model.context_window {
            if !guess {
                let error = self.too_large(tokens, self.request_parts(*turn_start));
                self.messages.truncate(*turn_start);
                return Err(error);
            }
            self.notices.push(format!(
                "The request has about {tokens} tokens. The server did not say how large the context window of {} is, so persuader assumes {} tokens and sent it anyway. You can enter the size in the model library or in {}.",
                self.model.name,
                self.model.context_window,
                crate::llm::model_info::METADATA_FILE
            ));
        }
        loop {
            let mut error = match self.complete(self.format_messages()).await {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            let Some(exceeded) = error.downcast_ref::<ContextWindowExceeded>() else {
                return Err(error);
            };
            self.adopt_rejection(exceeded);
            if self.shrink_request(turn_start, compacted, true).await {
                continue;
            }
            let parts = self.request_parts(*turn_start);
            if let Some(exceeded) = error.downcast_mut::<ContextWindowExceeded>()
                && !exceeded.parts.is_empty()
            {
                exceeded.parts.extend(parts);
            }
            self.messages.truncate(*turn_start);
            return Err(error);
        }
    }

    /// Takes over the context size with which the server refused a request.
    fn adopt_rejection(&mut self, exceeded: &ContextWindowExceeded) {
        let size = exceeded.context_size.filter(|size| *size > 0);
        // With parts the request was not sent, and the size is our own.
        if let Some(size) = size.filter(|_| exceeded.parts.is_empty()) {
            self.model.limit_window(size);
        }
    }

    /// The error for a request that is not sent, because it cannot fit.
    fn too_large(&self, tokens: usize, parts: Vec<(String, usize)>) -> anyhow::Error {
        anyhow::Error::new(ContextWindowExceeded {
            prompt_tokens: Some(tokens),
            context_size: Some(self.model.context_window),
            parts,
        })
    }

    /// What takes how many (estimated) tokens of the next request.
    fn request_parts(&self, turn_start: usize) -> Vec<(String, usize)> {
        let tokens = |text: &str| self.real_tokens(estimate_tokens(text));
        let (earlier, turn) = self.messages.split_at(turn_start.min(self.messages.len()));
        let mut files: Vec<(String, usize)> = self
            .files
            .iter()
            .filter_map(|file| {
                let content = fs::read_to_string(file).ok()?;
                let name = model_path(file.strip_prefix(&self.root).unwrap_or(file));
                Some((name, tokens(&content)))
            })
            .collect();
        files.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        let mut parts: Vec<(String, usize)> = Vec::new();
        let rest: usize = files.iter().skip(LISTED_FILES).map(|(_, size)| size).sum();
        let more = files.len().saturating_sub(LISTED_FILES);
        for (name, size) in files.into_iter().take(LISTED_FILES) {
            parts.push((format!("File {name}"), size));
        }
        parts.extend([
            (format!("{more} more file(s)"), rest),
            ("Repository map".into(), tokens(&self.repo_map_text())),
            ("Document excerpts".into(), tokens(self.rag_excerpts())),
            (
                "Earlier chat".into(),
                self.real_tokens(messages_tokens(earlier)),
            ),
            (
                "Your message and what followed".into(),
                self.real_tokens(messages_tokens(turn)),
            ),
            (
                "Tool definitions".into(),
                self.real_tokens(self.tool_tokens()),
            ),
        ]);
        let known: usize = parts.iter().map(|(_, size)| size).sum();
        parts.push((
            "System prompt and instructions".into(),
            self.request_tokens().saturating_sub(known),
        ));
        parts.retain(|(_, size)| *size > 0);
        parts
    }

    /// Estimated provider tokens of the next request: messages plus tool
    /// definitions.
    fn request_tokens(&self) -> usize {
        self.real_tokens(
            messages_tokens(&self.format_messages()) + tool_specs_tokens(&self.tool_specs()),
        )
    }

    /// Counts what the chat takes of the context window now. Between two
    /// answers that is less than during one: tool results are not kept, and
    /// files can come and go.
    pub fn update_context_used(&mut self) {
        self.context_used = self.request_tokens();
    }

    /// How full the context window is, and how sure that is.
    pub fn context_fill(&self) -> ContextFill {
        ContextFill {
            used: self.context_used,
            size: self.model.context_window,
            used_estimated: !self.calibrated,
            size_guessed: self.model.window_source == WindowSource::Guess,
        }
    }

    /// The backend for all requests, so that each is counted.
    fn metered(&self) -> Metered<'_> {
        Metered {
            backend: self.backend.as_ref(),
            meter: &self.usage,
        }
    }

    /// Most tokens a request may have; the rest of the context window is
    /// left for the reply.
    fn request_limit(&self) -> usize {
        self.model.context_window - self.model.context_window / 8
    }

    /// Makes the next request smaller, one step per call, cheapest loss
    /// first:
    /// 1. remove reasoning and code from earlier replies (no LLM call),
    /// 2. compact the chat history before the current turn into a summary,
    /// 3. shorten the tool definitions (kept for the session),
    /// 4. leave the repository map out of this turn,
    /// 5. with `drop_files`: remove files of earlier turns from the chat,
    ///    largest first, until the estimate fits.
    ///
    /// A single request cannot be split: the model needs the whole context to
    /// answer. Returns false when no step is left.
    async fn shrink_request(
        &mut self,
        turn_start: &mut usize,
        compacted: &mut bool,
        drop_files: bool,
    ) -> bool {
        let window = self.model.context_window;
        if !*compacted && *turn_start > 0 {
            let saved = self.trim_history(*turn_start);
            if saved > 0 {
                self.notices.push(format!(
                    "The request did not fit the context window ({window} tokens); reasoning and code of earlier replies were removed from the history (about {saved} tokens)."
                ));
                return true;
            }
        }
        if !*compacted && *turn_start > 0 {
            *compacted = true;
            match self.compact_history(*turn_start).await {
                Ok(kept) => {
                    self.notices.push(format!(
                        "The request did not fit the context window ({window} tokens); the chat history was compacted into a summary."
                    ));
                    *turn_start = kept;
                    return true;
                }
                Err(error) => self
                    .notices
                    .push(format!("Could not compact the chat history: {error:#}")),
            }
        }
        if !self.compact_tool_specs {
            let before = self.real_tokens(tool_specs_tokens(&self.tool_specs()));
            self.compact_tool_specs = true;
            let after = self.real_tokens(tool_specs_tokens(&self.tool_specs()));
            if after < before {
                self.notices.push(format!(
                    "The request did not fit the context window ({window} tokens); the tool definitions were shortened from about {before} to {after} tokens for this session."
                ));
                return true;
            }
        }
        if !self.skip_rag_context && !self.rag_excerpts().is_empty() {
            self.skip_rag_context = true;
            self.notices.push(format!(
                "The request did not fit the context window ({window} tokens); the document excerpts were left out of this request."
            ));
            return true;
        }
        if !self.skip_repo_map && !self.repo_map_text().is_empty() {
            self.skip_repo_map = true;
            self.notices.push(format!(
                "The request did not fit the context window ({window} tokens); the repository map was left out of this request."
            ));
            return true;
        }
        if drop_files {
            return self.drop_earlier_files();
        }
        false
    }

    /// Removes files that were added before the current turn from the chat,
    /// largest first, until the request is estimated to fit (at least one).
    fn drop_earlier_files(&mut self) -> bool {
        let mut candidates: Vec<(PathBuf, usize)> = self
            .files
            .iter()
            .filter(|file| !self.turn_files.contains(*file))
            .map(|file| {
                let size = fs::read_to_string(file)
                    .map(|content| self.real_tokens(estimate_tokens(&content)))
                    .unwrap_or(0);
                (file.clone(), size)
            })
            .collect();
        if candidates.is_empty() {
            return false;
        }
        candidates.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        let excess = self.request_tokens().saturating_sub(self.request_limit());
        let mut removed = 0;
        let mut dropped = Vec::new();
        for (file, size) in candidates {
            if !dropped.is_empty() && removed >= excess {
                break;
            }
            removed += size;
            dropped.push(model_path(file.strip_prefix(&self.root).unwrap_or(&file)));
            self.files.retain(|candidate| candidate != &file);
            self.read_only_files.remove(&file);
        }
        self.notices.push(format!(
            "The request did not fit the context window ({} tokens); removed {} file(s) of earlier turns from the chat (about {removed} tokens): {}. Add them again when they are needed.",
            self.model.context_window,
            dropped.len(),
            dropped.join(", ")
        ));
        true
    }

    /// Removes reasoning and code from the replies before `turn_start`
    /// ([`context::trim`]); returns the estimated provider tokens saved.
    fn trim_history(&mut self, turn_start: usize) -> usize {
        let end = turn_start.min(self.messages.len());
        let saved = context::trim::trim_history(&mut self.messages[..end]);
        self.real_tokens(saved)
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
            .saturating_sub(estimate_tokens(prompts::SUMMARIZE.text()));
        let mut summary = ChatSummary::compact(
            &self.messages[..turn_start],
            chunk_tokens,
            &self.model.name,
            &self.metered(),
        )
        .await?
        .messages;
        let transcript = context::transcript(&self.messages[..turn_start]);
        if let (Some(note), Some(first)) =
            (self.preserve_transcript(&transcript), summary.first_mut())
        {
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
            self.calibrated = true;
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

    /// Whether the model can read files and run commands with tools.
    fn offers_agent_tools(&self) -> bool {
        self.agent_tools && self.max_tool_calls > 0
    }

    /// External tools plus the built-in tools available right now.
    fn tool_specs(&self) -> Vec<ToolSpec> {
        let specs = self.tools.specs(&ToolContext {
            offload: &self.offload,
            lsp: self.lsp.as_deref(),
            root: &self.root,
            folders: self.folders.paths(),
            memory: self.memory.as_ref(),
            rag: self.rag.as_ref(),
            agent_tools: self.agent_tools,
            can_edit: self.chat_mode == "code",
            skills: self.skills.as_ref(),
            todos: self.todos.as_ref(),
            board: self.board.as_ref(),
        });
        if self.compact_tool_specs {
            specs.iter().map(ToolSpec::compacted).collect()
        } else {
            specs
        }
    }

    /// Saves a transcript so the model can recover details after a summary.
    /// Returns a note for the summary message.
    fn preserve_transcript(&mut self, transcript: &str) -> Option<String> {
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
        if !self.tools.offloads_output(&call.name) || tokens <= self.offload_limit() {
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

    /// Offloads the large arguments of all calls, which have run by now.
    fn offload_finished_calls(&mut self, messages: &mut [ChatMessage]) -> bool {
        let mut count = 0;
        for message in messages {
            match context::offload_arguments(message, &mut self.offload) {
                Ok(offloaded) => count += offloaded,
                Err(error) => {
                    self.notices
                        .push(format!("Could not offload old tool context: {error:#}"));
                    break;
                }
            }
        }
        if count > 0 {
            self.notices.push(format!(
                "The context window ({} tokens) is getting full; the text of {count} finished tool call(s) was offloaded to files.",
                self.model.context_window
            ));
        }
        count > 0
    }

    /// Makes the tool calls and results of the current answer fit before the
    /// next request, latest exchange included: what the model wrote with a tool
    /// has no limit. Fails when the request would still be too large.
    fn fit_tool_context(&mut self, messages: &mut [ChatMessage], spec_tokens: usize) -> Result<()> {
        let size = |coder: &Self, messages: &[ChatMessage]| {
            coder.real_tokens(messages_tokens(messages) + spec_tokens)
        };
        if self.model.context_window == 0 || size(self, messages) <= self.request_limit() {
            return Ok(());
        }
        self.offload_finished_calls(messages);
        let tokens = size(self, messages);
        if tokens > self.request_limit() {
            let exceeded = ContextWindowExceeded {
                prompt_tokens: Some(tokens),
                context_size: None,
                parts: Vec::new(),
            };
            if shrink_tool_results(messages, spec_tokens, &exceeded, self.model.context_window) {
                self.notices.push(format!(
                    "The tool results did not fit the context window ({} tokens); they were truncated.",
                    self.model.context_window
                ));
            }
        }
        let tokens = size(self, messages);
        if tokens <= self.model.context_window || self.model.window_source == WindowSource::Guess {
            return Ok(());
        }
        let first = messages
            .iter()
            .position(|message| !message.tool_calls.is_empty())
            .unwrap_or(messages.len());
        let own = self.real_tokens(messages_tokens(&messages[first..]));
        let part = "Tool calls and results of this answer".to_string();
        Err(self.too_large(tokens, vec![(part, own)]))
    }

    async fn complete(&mut self, messages: Vec<ChatMessage>) -> Result<LlmResponse> {
        let result = self.complete_with_tools(messages).await;
        self.commit_tool_edits().await;
        result
    }

    async fn complete_with_tools(&mut self, mut messages: Vec<ChatMessage>) -> Result<LlmResponse> {
        let mut calls_made = 0;
        // With edits only by tools they would use up the calls to look at files.
        let own_edits = self.model.edit_format == TOOLS_FORMAT;
        let mut edits_made = 0;
        let mut format_errors = 0;
        let mut memory_writes = 0;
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
            if messages.iter().any(|it| !it.tool_calls.is_empty()) {
                self.fit_tool_context(&mut messages, tool_specs_tokens(tools))?;
            }
            if tools.is_empty()
                && messages
                    .iter()
                    .any(|message| !message.tool_calls.is_empty())
            {
                messages = flatten_tool_history(&messages, TOOL_LIMIT_INSTRUCTION);
            }
            let display = (self.spinner && self.observer.is_none()).then(|| {
                std::sync::Arc::new(std::sync::Mutex::new(ThinkingDisplay {
                    spinner: Some(Spinner::start("Thinking")),
                    filter: ThinkFilter::default(),
                }))
            });
            let callback = self
                .stream
                .then(|| match (self.observer.clone(), display.clone()) {
                    (Some(observer), _) => Box::new(move |chunk: String| observer.text(&chunk))
                        as Box<dyn FnMut(String) + Send>,
                    (None, Some(display)) => Box::new(move |chunk: String| {
                        if let Ok(mut display) = display.lock() {
                            let visible = display.filter.push(&chunk);
                            display.print(&visible);
                        }
                    })
                        as Box<dyn FnMut(String) + Send>,
                    (None, None) => Box::new(|chunk: String| {
                        print!("{chunk}");
                        let _ = std::io::Write::flush(&mut std::io::stdout());
                    }) as Box<dyn FnMut(String) + Send>,
                });
            let result = self
                .metered()
                .send(&self.model.name, &messages, tools, self.stream, callback)
                .await;
            if let Some(display) = display
                && let Ok(mut display) = display.lock()
            {
                let rest = display.filter.finish();
                display.print(&rest);
                display.spinner = None;
            }
            let mut response = match result {
                Ok(response) => response,
                Err(error) if !flattened && !tools.is_empty() && is_tool_format_error(&error) => {
                    // Without tools the model could not edit in this format,
                    // and the next answer may well be readable.
                    if own_edits && format_errors == 0 {
                        format_errors += 1;
                        continue;
                    }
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
                    self.adopt_rejection(&exceeded);
                    if let Some(prompt) = exceeded.prompt_tokens {
                        self.calibrate(
                            prompt,
                            messages_tokens(&messages) + tool_specs_tokens(tools),
                        );
                    }
                    if shrinks < MAX_TOOL_RESULT_SHRINKS
                        && self.offload_finished_calls(&mut messages)
                    {
                        shrinks += 1;
                        continue;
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
            self.answered_by = Some(self.model.name.clone());
            self.last_prompt_tokens = response.tokens.input;
            self.last_completion_tokens = response.tokens.output;
            self.calibrate(
                response.tokens.input as usize,
                messages_tokens(&messages) + tool_specs_tokens(tools),
            );
            self.context_used = if response.tokens.input > 0 {
                (response.tokens.input + response.tokens.output) as usize
            } else {
                let sent = messages_tokens(&messages) + tool_specs_tokens(tools);
                self.real_tokens(sent + estimate_tokens(&response.text))
            };
            if let Some(observer) = &self.observer {
                observer.context(self.context_fill());
            }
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
            let mut ids = HashSet::new();
            for (position, call) in response.tool_calls.iter_mut().enumerate() {
                // Some servers give all calls the same id.
                if call.id.starts_with("text_call_") || !ids.insert(call.id.clone()) {
                    call.id = format!("call_{}", calls_made + position);
                    ids.insert(call.id.clone());
                }
            }
            if self.stream && !response.text.is_empty() {
                match &self.observer {
                    Some(observer) => observer.text("\n\n"),
                    None => println!(),
                }
            }
            messages.push(ChatMessage::assistant_tool_calls(
                response.text.clone(),
                response.tool_calls.clone(),
            ));
            // Edits that come with tool calls are written before the tools
            // run, so a tool (or a team member asked with `team_ask`) sees them.
            let mut edit_note = self.apply_edits_before_tools(&response.text).await;
            // Of the calls that follow and also ask an agent; these run at the same time.
            let mut replies: VecDeque<String> = VecDeque::new();
            for (index, call) in response.tool_calls.iter().enumerate() {
                let result = if call.name == memory::WRITE_TOOL && memory_writes > 0 {
                    // Weak models save every step of an answer as a note,
                    // which would ask the user again and again.
                    MEMORY_WRITE_LIMIT_MESSAGE.to_string()
                } else if own_edits && edit::is_edit(&call.name) && edits_made < self.max_tool_calls
                {
                    edits_made += 1;
                    self.round.tool_calls += 1;
                    let output = self.run_tool(call).await;
                    self.round.declined = output.ends_with(TOOL_DECLINED);
                    output
                } else if calls_made < self.max_tool_calls {
                    if call.name == memory::WRITE_TOOL {
                        memory_writes += 1;
                    }
                    calls_made += 1;
                    self.round.tool_calls += 1;
                    self.round.planned |= call.name == TODO_TOOL;
                    let output = if self.asks_agent(call) {
                        if replies.is_empty() {
                            let left = self.max_tool_calls + 1 - calls_made;
                            let calls = response.tool_calls[index..].iter().take(left);
                            let calls: Vec<ToolCallRequest> =
                                calls.take_while(|call| self.asks_agent(call)).cloned().collect();
                            replies = self.ask_agents(calls).await.into();
                        }
                        replies.pop_front().unwrap_or_default()
                    } else {
                        self.run_tool(call).await
                    };
                    self.round.declined = output.ends_with(TOOL_DECLINED);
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
                let result = match edit_note.take() {
                    Some(note) => format!("{note}\n\n{result}"),
                    None => result,
                };
                messages.push(ChatMessage::tool_result(call.id.clone(), result));
            }
        }
    }

    /// Runs one call and shows it with its result, which is returned for the model.
    async fn run_tool(&mut self, call: &ToolCallRequest) -> String {
        let Checked {
            call,
            note,
            refused,
        } = self.tools.check(call).await;
        let call = &call;
        let context = ToolContext {
            offload: &self.offload,
            lsp: self.lsp.as_deref(),
            root: &self.root,
            folders: self.folders.paths(),
            memory: self.memory.as_ref(),
            rag: self.rag.as_ref(),
            agent_tools: self.agent_tools,
            can_edit: self.chat_mode == "code",
            skills: self.skills.as_ref(),
            todos: self.todos.as_ref(),
            board: self.board.as_ref(),
        };
        // The list itself says more than the call that changed it.
        let is_todos = call.name == TODO_TOOL && context.todos.is_some();
        if !is_todos {
            self.show_call(call);
        }
        let output = if let Some(refused) = refused {
            refused
        } else {
            let output = if edit::is_edit(&call.name) && context.agent_tools && context.can_edit {
                self.edit_with_tool(call).await
            } else {
                self.tools.call(&context, call).await
            };
            // Before it is shown or offloaded to a file.
            let output = self.tools.filter_result(call, output).await;
            with_note(note, output)
        };
        if is_todos {
            self.show_todos();
        } else {
            self.show_result(call, &output);
        }
        output
    }

    fn show_call(&self, call: &ToolCallRequest) {
        let title = self.tools.title(call);
        match &self.observer {
            Some(observer) => observer.tool_call(call, &title),
            None => terminal::show_call(call, &title),
        }
    }

    fn show_result(&self, call: &ToolCallRequest, output: &str) {
        match &self.observer {
            Some(observer) => observer.tool_result(call, output),
            None => terminal::show_result(call, output),
        }
    }

    fn asks_agent(&self, call: &ToolCallRequest) -> bool {
        call.name == team::TOOL && self.tools.team.is_some()
    }

    /// Lets other agents work on `calls` at the same time and returns their replies in
    /// the order of the calls. It needs no approval: what these agents do still asks.
    async fn ask_agents(&mut self, calls: Vec<ToolCallRequest>) -> Vec<String> {
        // Their edits are steps and commits of their own, maybe in the same files.
        self.commit_tool_edits().await;
        let mut replies = vec![String::new(); calls.len()];
        let mut checked = Vec::new();
        for (index, call) in calls.iter().enumerate() {
            let Checked {
                call,
                note,
                refused,
            } = self.tools.check(call).await;
            self.show_call(&call);
            match refused.or_else(|| self.tools.forbidden(&call)) {
                Some(refused) => {
                    self.show_result(&call, &refused);
                    replies[index] = refused;
                }
                None => checked.push((index, call, note)),
            }
        }
        let Some(link) = &self.tools.team else {
            return replies;
        };
        let requests = checked.iter().map(|(_, call, _)| call.arguments.clone());
        let caller = team::Caller {
            model: self.model.clone(),
            rules: std::sync::Arc::clone(&self.tools.approvals),
            can_edit: self.chat_mode == "code",
            observed: self.observer.is_some(),
        };
        let mut answers = link.ask(requests.collect(), &caller, self.parallel_agents);
        while let Some((request, reply)) = answers.next().await {
            let (index, call, note) = &mut checked[request];
            let reply = self.tools.filter_result(call, reply).await;
            let reply = with_note(note.take(), reply);
            self.show_result(call, &reply);
            replies[*index] = reply;
        }
        replies
    }

    /// Applies the edits in a reply that also calls tools (code mode only)
    /// and returns a note for the model about the outcome, or `None` when the
    /// reply holds no edits. Without this the edits would be lost, because only
    /// the final reply of a turn is parsed for edits.
    async fn apply_edits_before_tools(&mut self, text: &str) -> Option<String> {
        if self.chat_mode != "code" || text.trim().is_empty() {
            return None;
        }
        let request = self.request.clone();
        let result = match self.checked_changes(text).await {
            Ok(changes) if changes.is_empty() => return None,
            Ok(changes) => self.write_changes(changes, false),
            Err(error) => Err(error),
        };
        let note = match result {
            Ok(changed) => {
                if self.auto_commits
                    && !self.dry_run
                    && let Err(error) = self.auto_commit(&changed, &request).await
                {
                    self.notices
                        .push(format!("Could not commit the edits: {error:#}"));
                }
                let files: Vec<String> = changed
                    .iter()
                    .map(|path| model_path(path.strip_prefix(&self.root).unwrap_or(path)))
                    .collect();
                Some(
                    EDITS_APPLIED_BEFORE_TOOLS
                        .text()
                        .trim_end()
                        .replace("{files}", &files.join(", ")),
                )
            }
            Err(error) => Some(
                EDITS_FAILED_BEFORE_TOOLS
                    .text()
                    .trim_end()
                    .replace("{error}", &format!("{error:#}")),
            ),
        };
        self.claims.release();
        note
    }

    /// Runs `edit_file` or `write_file` and returns the result for the model.
    async fn edit_with_tool(&mut self, call: &ToolCallRequest) -> String {
        let result = self.try_edit_with_tool(call).await;
        // The others stay out of a file only while a change of it is not committed.
        self.claims.keep(&self.tool_edits.files);
        result.unwrap_or_else(|error| format!("Error: {error:#}"))
    }

    async fn try_edit_with_tool(&mut self, call: &ToolCallRequest) -> Result<String> {
        let path = Edit::plan(&self.root, self.folders.paths(), call)?.path;
        self.claim(std::slice::from_ref(&path)).await;
        // Another agent may have changed the file before it was claimed.
        let edit = Edit::plan(&self.root, self.folders.paths(), call)?;
        self.ensure_writable(&edit.path)?;
        if let Decision::Refused(message) = self.tools.decide_edit(call, &edit).await {
            return Ok(message);
        }
        // The user may have edited the file while the question was open.
        let current = undo::content(&edit.path)?;
        if current.as_deref() != edit.old.as_deref().map(str::as_bytes) {
            return Err(anyhow!(
                "{} was changed in the meantime; read it again",
                edit.shown
            ));
        }
        let paths = [edit.path.clone()];
        let lsp = self.lsp.clone().filter(|_| !self.dry_run);
        let baseline = match &lsp {
            Some(lsp) => Some(lsp.baseline(&paths).await),
            None => None,
        };
        let changes = HashMap::from([(edit.path.clone(), edit.new.clone())]);
        self.write_changes(changes, true)?;
        if self.dry_run {
            return Ok(format!(
                "{} was not written: this is a dry run.",
                edit.shown
            ));
        }
        // Secrets and build output stay out of the repository.
        if !edit.is_private(&self.root, self.folders.paths()) && !self.tool_edits.files.contains(&edit.path) {
            self.tool_edits.files.push(edit.path.clone());
        }
        let done = if edit.old.is_some() {
            "Changed"
        } else {
            "Created"
        };
        let mut result = format!("{done} {}.", edit.shown);
        if let (Some(lsp), Some(baseline)) = (lsp, baseline) {
            let errors = self.new_errors(&lsp, &paths, &baseline).await;
            self.notices.extend(lsp.take_notices());
            if !errors.is_empty() {
                let report = lsp.format_diagnostics(&errors, lsp::MAX_REPORTED);
                result.push_str("\n\n");
                result.push_str(&LSP_ERRORS.text().replace("{errors}", report.trim_end()));
            }
        }
        Ok(result)
    }

    /// Commits what the edit tools wrote since the last commit. After that other
    /// agents can edit these files.
    async fn commit_tool_edits(&mut self) {
        let ToolEdits { files, .. } = std::mem::take(&mut self.tool_edits);
        if !files.is_empty() && self.auto_commits && !self.dry_run {
            let request = self.request.clone();
            if let Err(error) = self.auto_commit(&files, &request).await {
                self.notices
                    .push(format!("Could not commit the edits: {error:#}"));
            }
        }
        self.claims.release();
    }

    /// Keeps other agents from editing `paths` until this one has committed. Waits
    /// for those who are at it, and holds no file meanwhile.
    async fn claim(&mut self, paths: &[PathBuf]) {
        if !self.claims.take(paths) {
            self.commit_tool_edits().await;
            self.claims.wait(paths).await;
        }
    }

    /// The errors that the edit of `paths` caused. Those in files that another agent
    /// is changing right now are its own.
    async fn new_errors(
        &self,
        lsp: &LspManager,
        paths: &[PathBuf],
        baseline: &lsp::Baseline,
    ) -> Vec<lsp::Diagnostic> {
        let mut errors = lsp.new_errors(paths, baseline).await;
        errors.retain(|error| !self.claims.is_foreign(&error.path));
        errors
    }

    /// Tokens left for a new tool result in the request.
    fn tool_result_budget(&self, messages: &[ChatMessage], spec_tokens: usize) -> usize {
        let used = self.real_tokens(messages_tokens(messages) + spec_tokens);
        (self.model.context_window * 3 / 4)
            .saturating_sub(used)
            .max(MIN_TOOL_RESULT_TOKENS)
    }

    /// The edits of a reply after the hooks have seen them: for these each is a
    /// call of `write_file`, or a guard for files could be passed by.
    ///
    /// The files stay claimed, so that no other agent changes them before they are
    /// written and committed.
    async fn checked_changes(&mut self, response: &str) -> Result<HashMap<PathBuf, String>> {
        let mut changes = self.plan_changes(response)?;
        if changes.is_empty() {
            return Ok(changes);
        }
        self.commit_tool_edits().await;
        let mut paths: Vec<PathBuf> = Vec::new();
        while !changes.keys().all(|path| paths.contains(path)) {
            paths.extend(changes.keys().cloned());
            self.claim(&paths).await;
            // Another agent may have changed a file before it was claimed.
            changes = self.plan_changes(response)?;
        }
        if self.tools.hooks.is_empty() {
            return Ok(changes);
        }
        for (path, content) in &mut changes {
            let shown = model_path(path.strip_prefix(&self.root).unwrap_or(path));
            let checked = self.tools.hooks.before_edit(&shown, content).await;
            match checked {
                Ok(new) => *content = new,
                Err(reason) => {
                    self.notices.push(format!("{shown} was not changed: {reason}"));
                    return Err(anyhow!("{shown}: {reason}"));
                }
            }
        }
        Ok(changes)
    }

    /// Parses the edits of a reply into the new content of each file.
    fn plan_changes(&self, response: &str) -> Result<HashMap<PathBuf, String>> {
        let mut changes: HashMap<PathBuf, String> = HashMap::new();
        match self.model.edit_format.as_str() {
            TOOLS_FORMAT => {
                if editblock::find_original_update_blocks(response)
                    .iter()
                    .any(|block| !block.filename.is_empty())
                {
                    return Err(EditsInReply.into());
                }
            }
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
                        match editblock::replace_block(&original, &block.search, &block.replace) {
                            Ok(updated) => updated,
                            // Repeated from a reply whose edits were already
                            // applied before its tool calls ran.
                            Err(_)
                                if !block.replace.trim().is_empty()
                                    && original.contains(block.replace.trim_end()) =>
                            {
                                continue;
                            }
                            Err(error) => {
                                return Err(error)
                                    .with_context(|| format!("while editing {}", block.filename));
                            }
                        };
                    changes.insert(path, updated);
                }
            }
        }
        Ok(changes)
    }

    /// Writes planned changes (unless dry run) and returns the changed paths.
    /// `by_tool`: they belong to the other edits of the tools in this answer.
    fn write_changes(
        &mut self,
        changes: HashMap<PathBuf, String>,
        by_tool: bool,
    ) -> Result<Vec<PathBuf>> {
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
        if let Some(observer) = &self.observer {
            for (path, updated) in &changes {
                let original = fs::read_to_string(path).ok();
                observer.file_edit(path, original.as_deref(), updated);
            }
        }
        if !self.dry_run {
            let mut written = Vec::new();
            let result: Result<()> = changes.into_iter().try_for_each(|(path, content)| {
                let before = undo::content(&path)?;
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&path, &content)
                    .with_context(|| format!("could not write {}", path.display()))?;
                written.push(undo::FileChange {
                    path,
                    before,
                    after: content.into_bytes(),
                });
                Ok(())
            });
            // What was written before a failure can be undone, too.
            if by_tool {
                self.tool_edits.step = self.undo_log.record(written, self.tool_edits.step);
            } else {
                self.undo_log.record(written, None);
            }
            result?;
        }
        Ok(paths)
    }

    fn ensure_writable(&self, path: &Path) -> Result<()> {
        if self.read_only_files.contains(path) {
            return Err(anyhow!("{} is marked read-only", path.display()));
        }
        // An edit block may name any file. In the user config it could allow
        // itself everything from the next start on.
        if is_user_config(path) {
            return Err(anyhow!(
                "{} is persuader's own config; only the user changes it",
                path.display()
            ));
        }
        Ok(())
    }

    /// Commits `changed`, in every Git repository that has some of these files.
    async fn auto_commit(&self, changed: &[PathBuf], request: &str) -> Result<()> {
        let mut parts: Vec<(&GitRepo, Vec<PathBuf>)> = Vec::new();
        for path in changed {
            let folders = self.folders.paths().iter().map(PathBuf::as_path);
            let repo = match self.repo_of(path) {
                Some(repo) => repo,
                // In a folder without Git there is nothing to commit.
                None if innermost(folders, path).is_some() => continue,
                None => match &self.repo {
                    Some(repo) => repo,
                    None => continue,
                },
            };
            match parts.iter_mut().find(|(other, _)| other.root == repo.root) {
                Some((_, files)) => files.push(path.clone()),
                None => parts.push((repo, vec![path.clone()])),
            }
        }
        if parts.is_empty() {
            return Ok(());
        }
        let mut commits = Vec::new();
        for (repo, mut files) in parts {
            let message = self.commit_message(repo, &files, request).await;
            if self.dirty_commits {
                for path in repo.dirty_files()? {
                    let full_path = repo.root.join(path);
                    if !files.contains(&full_path) && !self.claims.is_foreign(&full_path) {
                        files.push(full_path);
                    }
                }
            }
            commits.push((repo.clone(), files, message));
        }
        // Held for all of them: the steps to undo are in the order of the commits in
        // every repository.
        let lock = self.claims.workspace.lock_repo().await;
        let undo_log = self.undo_log.clone();
        let verify = self.git_commit_verify;
        // Git hooks can take long; other agents go on meanwhile. A commit that has
        // begun is completed, also when the turn is cancelled.
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let mut result = Ok(());
            for (repo, files, message) in commits {
                match repo.commit_with_verify(&files, &message, verify) {
                    Ok(Some(id)) => undo_log.committed(repo, id, files, &message),
                    Ok(None) => {}
                    // The other repositories get their commit all the same.
                    Err(error) if result.is_ok() => result = Err(error),
                    Err(_) => {}
                }
            }
            result
        })
        .await
        .context("the commit was interrupted")?
    }

    /// Lets the model describe the changes in `repo`.
    async fn commit_message(&self, repo: &GitRepo, changed: &[PathBuf], request: &str) -> String {
        let diff = repo
            .diff_where(|path| !self.claims.is_foreign(path))
            .unwrap_or_default();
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
            .metered()
            .send(&self.model.name, &commit_prompt, &[], false, None)
            .await
            .map(|response| response.text.trim().to_string())
            .unwrap_or_else(|_| "Apply requested changes".to_string());
        let message = if message.is_empty() {
            "Apply requested changes".to_string()
        } else {
            message
        };
        if self.attribute_commit_message_author {
            format!("persuader: {message}")
        } else {
            format!("persuader: {message}")
        }
    }

    /// Messages for the user, including those of the language servers.
    pub fn take_notices(&mut self) -> Vec<String> {
        if let Some(lsp) = &self.lsp {
            self.notices.extend(lsp.take_notices());
        }
        self.notices.extend(self.usage.take_problem());
        std::mem::take(&mut self.notices)
    }

    /// Estimated tokens of the chat history.
    pub fn history_tokens(&self) -> usize {
        messages_tokens(&self.messages)
    }

    /// Estimated tokens of the tool definitions sent with each request.
    pub fn tool_tokens(&self) -> usize {
        tool_specs_tokens(&self.tool_specs())
    }

    /// Summarizes older chat history once the request would cross the
    /// compaction threshold (or `max_chat_history_tokens`).
    pub async fn summarize_history(&mut self) -> Result<()> {
        if self.messages.is_empty() {
            return Ok(());
        }
        // A window that is only guessed would cost the history for nothing.
        self.check_window().await;
        let history = self.history_tokens();
        let fixed =
            messages_tokens(&self.format_messages()).saturating_sub(history) + self.tool_tokens();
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
        let mut messages =
            ChatSummary::fit(&self.messages, budget, &self.model.name, &self.metered())
                .await?
                .messages;
        if let (Some(note), Some(first)) = (note, messages.first_mut()) {
            if first.role == "assistant" && first.content.starts_with(SUMMARY_PREFIX.text()) {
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
        let mut previous = self.model.clone();
        self.model.edit_format = self.model.editor_edit_format.clone();
        let same = self.model.editor_model == self.model.name;
        if !same {
            // Another model has another window; `send` asks its server.
            self.model.name = self.model.editor_model.clone();
            (self.model.context_window, self.model.window_source) =
                context_window(&self.model.name);
            self.model.window_check = WindowCheck::Open;
        }
        let previous_mode = std::mem::replace(&mut self.chat_mode, "code".to_string());
        let plan_commands = std::mem::take(&mut self.pending_shell_commands);
        let result = self
            .send(&format!("Implement the following plan:\n\n{plan}"))
            .await;
        if self.pending_shell_commands.is_empty() {
            self.pending_shell_commands = plan_commands;
        }
        if same {
            // What was learned about the window stays.
            previous.context_window = self.model.context_window;
            previous.window_source = self.model.window_source;
            previous.window_check = self.model.window_check;
        }
        self.model = previous;
        self.chat_mode = previous_mode;
        result
    }
}

/// Whether `path` is the user config, also through a link or `..`.
fn is_user_config(path: &Path) -> bool {
    let Ok(config) = persuader_config::default_config_path() else {
        return false;
    };
    match (path.canonicalize(), config.canonicalize()) {
        (Ok(path), Ok(config)) => path == config,
        _ => path == config,
    }
}

#[cfg(test)]
mod tests;

/// Spinner plus `<think>` filter for one streamed terminal answer.
struct ThinkingDisplay {
    spinner: Option<Spinner>,
    filter: ThinkFilter,
}

impl ThinkingDisplay {
    /// Prints visible answer text, stopping the spinner first.
    fn print(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(mut spinner) = self.spinner.take() {
            spinner.stop();
        }
        print!("{text}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }
}
