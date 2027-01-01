pub mod adk;
pub mod claude_cli;
pub mod connection;
pub mod model_info;
pub mod models;
pub mod usage;

use adk::AdkBackend;
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use model_info::ServedWindow;
use persuader_models::config::LlmConfig;
use persuader_models::library::Library;
use persuader_models::price::{Price, Tokens};
use persuader_models::providers;
#[cfg(test)]
use std::collections::VecDeque;
#[cfg(test)]
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: Option<String>,
    pub parameters: serde_json::Value,
}

/// Longest tool description kept by [`ToolSpec::compacted`], in characters.
const COMPACT_TOOL_DESCRIPTION_CHARS: usize = 300;
/// Longest parameter description kept by [`ToolSpec::compacted`].
const COMPACT_PARAMETER_DESCRIPTION_CHARS: usize = 120;
/// JSON Schema keys that only document a parameter and can be left out.
const DOCUMENTATION_SCHEMA_KEYS: [&str; 4] =
    ["examples", "title", "$comment", "markdownDescription"];

impl ToolSpec {
    /// The tool with shortened descriptions, for requests whose full tool
    /// definitions do not fit the context window. Some MCP servers describe
    /// their tools in thousands of tokens; names, parameter names, types and
    /// required lists stay untouched, so the tool can still be called.
    pub fn compacted(&self) -> ToolSpec {
        let mut parameters = self.parameters.clone();
        compact_schema(&mut parameters);
        ToolSpec {
            name: self.name.clone(),
            description: self
                .description
                .as_deref()
                .map(|text| shorten_description(text, COMPACT_TOOL_DESCRIPTION_CHARS)),
            parameters,
        }
    }
}

/// Removes documentation keys and shortens descriptions in a JSON Schema.
/// A property named `description` (inside `properties`) is kept.
fn compact_schema(schema: &mut serde_json::Value) {
    match schema {
        serde_json::Value::Object(object) => {
            for key in DOCUMENTATION_SCHEMA_KEYS {
                object.remove(key);
            }
            for (key, value) in object.iter_mut() {
                match value {
                    serde_json::Value::String(text) if key == "description" => {
                        *text = shorten_description(text, COMPACT_PARAMETER_DESCRIPTION_CHARS);
                    }
                    serde_json::Value::Object(properties) if key == "properties" => {
                        properties.values_mut().for_each(compact_schema);
                    }
                    _ => compact_schema(value),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(compact_schema),
        _ => {}
    }
}

/// The first paragraph of `text`, cut at a sentence or word end within `max`
/// characters.
fn shorten_description(text: &str, max: usize) -> String {
    let paragraph = text.trim().split("\n\n").next().unwrap_or("").trim();
    if paragraph.chars().count() <= max {
        return paragraph.to_string();
    }
    let end = paragraph
        .char_indices()
        .nth(max)
        .map_or(paragraph.len(), |(index, _)| index);
    let head = &paragraph[..end];
    let cut = head
        .rfind(". ")
        .map(|index| index + 1)
        .filter(|index| *index > max / 3)
        .or_else(|| head.rfind(char::is_whitespace))
        .unwrap_or(end);
    format!("{}…", head[..cut].trim_end())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    pub tool_calls: Vec<ToolCallRequest>,
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn assistant_tool_calls(content: impl Into<String>, calls: Vec<ToolCallRequest>) -> Self {
        Self {
            tool_calls: calls,
            ..Self::new("assistant", content)
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(tool_call_id.into()),
            ..Self::new("tool", content)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LlmResponse {
    pub text: String,
    /// All 0 when the server does not report them.
    pub tokens: Tokens,
    /// The price of the model, if it is known.
    pub price: Option<Price>,
    pub tool_calls: Vec<ToolCallRequest>,
    /// The model stopped because it hit the output token limit, so `text`
    /// is incomplete.
    pub truncated: bool,
}

/// The request did not fit into the model's context window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextWindowExceeded {
    /// Tokens of the rejected request, when the provider reported them.
    pub prompt_tokens: Option<usize>,
    /// Context size of the model/server, when the provider reported it.
    pub context_size: Option<usize>,
    /// What takes how many tokens (estimated), when persuader itself found the
    /// request too large and did not send it.
    pub parts: Vec<(String, usize)>,
}

impl std::fmt::Display for ContextWindowExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "context window exceeded")?;
        match (self.prompt_tokens, self.context_size) {
            (Some(prompt), Some(context)) => {
                write!(
                    f,
                    ": request has {prompt} tokens, context size is {context} tokens"
                )
            }
            (None, Some(context)) => write!(f, ": context size is {context} tokens"),
            (Some(prompt), None) => write!(f, ": request has {prompt} tokens"),
            (None, None) => Ok(()),
        }
    }
}

impl std::error::Error for ContextWindowExceeded {}

const CONTEXT_ERROR_MARKERS: &[&str] = &[
    "context window exceeded",
    "context_window_exceeded",
    "context_length_exceeded",
    "exceed_context_size",
    "exceeds the available context size",
    "maximum context length",
    "context length exceeded",
    "exceeds the context window",
    "prompt is too long",
    "input is too long",
    "reduce the length of the messages",
    // FastFlowLM, which runs the FLM models of Lemonade
    "max length reached",
];

fn capture_number(text: &str, pattern: &str) -> Option<usize> {
    regex::Regex::new(pattern)
        .ok()?
        .captures(text)?
        .get(1)?
        .as_str()
        .parse()
        .ok()
}

/// Recognizes provider errors caused by an exhausted context window.
pub fn context_window_error(message: &str) -> Option<ContextWindowExceeded> {
    let lower = message.to_ascii_lowercase();
    CONTEXT_ERROR_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
        .then(|| context_window_details(&lower))
}

/// Reads the token counts reported in a (lowercase) context window error.
fn context_window_details(lower: &str) -> ContextWindowExceeded {
    let prompt_tokens = capture_number(lower, r#""n_prompt_tokens"\s*:\s*(\d+)"#)
        .or_else(|| capture_number(lower, r"request \((\d+) tokens\)"))
        .or_else(|| capture_number(lower, r"resulted in (\d+) tokens"))
        .or_else(|| capture_number(lower, r"prompt is too long: (\d+) tokens"));
    let context_size = capture_number(lower, r#""n_ctx"\s*:\s*(\d+)"#)
        .or_else(|| capture_number(lower, r"context size \((\d+) tokens\)"))
        .or_else(|| capture_number(lower, r"maximum context length is (\d+) tokens"))
        .or_else(|| capture_number(lower, r"tokens > (\d+) maximum"));
    ContextWindowExceeded {
        prompt_tokens,
        context_size,
        parts: Vec::new(),
    }
}

fn llm_error(prefix: &str, error: impl std::fmt::Display) -> anyhow::Error {
    let message = error.to_string();
    match context_window_error(&message) {
        Some(error) => anyhow::Error::new(error),
        None => anyhow!("{prefix}: {message}"),
    }
}

fn normalize_tool_name(name: &str) -> String {
    name.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// Maps a tool name as written by the model (e.g. `jetbrains_execute_tool`,
/// `jetbrains/execute_tool` or `execute_tool`) to an offered tool.
pub fn resolve_tool_name(name: &str, tools: &[ToolSpec]) -> Option<String> {
    let name = name.trim();
    if let Some(tool) = tools.iter().find(|tool| tool.name == name) {
        return Some(tool.name.clone());
    }
    let wanted = normalize_tool_name(name);
    if wanted.is_empty() {
        return None;
    }
    let unique = |matches: Vec<&ToolSpec>| (matches.len() == 1).then(|| matches[0].name.clone());
    unique(
        tools
            .iter()
            .filter(|tool| normalize_tool_name(&tool.name) == wanted)
            .collect(),
    )
    .or_else(|| {
        let suffix = format!("_{wanted}");
        unique(
            tools
                .iter()
                .filter(|tool| normalize_tool_name(&tool.name).ends_with(&suffix))
                .collect(),
        )
    })
}

/// Repairs the names of native tool calls that do not match an offered tool.
pub fn resolve_tool_calls(calls: &mut [ToolCallRequest], tools: &[ToolSpec]) {
    for call in calls {
        if let Some(name) = resolve_tool_name(&call.name, tools) {
            call.name = name;
        }
    }
}

fn arguments_string(value: Option<&serde_json::Value>) -> String {
    match value {
        None | Some(serde_json::Value::Null) => "{}".to_string(),
        Some(serde_json::Value::String(text)) => {
            match serde_json::from_str::<serde_json::Value>(text) {
                Ok(parsed) if parsed.is_object() => parsed.to_string(),
                _ => text.clone(),
            }
        }
        Some(value) => value.to_string(),
    }
}

/// Reads tool calls from a JSON value like `{"name": .., "arguments": {..}}`,
/// `{"function": {"name": .., "arguments": ..}}` or a list of those.
fn json_tool_calls(value: &serde_json::Value, tools: &[ToolSpec]) -> Option<Vec<(String, String)>> {
    match value {
        serde_json::Value::Array(items) if !items.is_empty() => items
            .iter()
            .map(|item| json_tool_calls(item, tools))
            .collect::<Option<Vec<_>>>()
            .map(|calls| calls.into_iter().flatten().collect()),
        serde_json::Value::Object(map) => {
            if let Some(calls) = map.get("tool_calls") {
                return json_tool_calls(calls, tools);
            }
            if let Some(function) = map.get("function").filter(|value| value.is_object()) {
                return json_tool_calls(function, tools);
            }
            let name = map
                .get("name")
                .or_else(|| map.get("tool"))
                .or_else(|| map.get("tool_name"))
                .and_then(serde_json::Value::as_str)?;
            let name = resolve_tool_name(name, tools)?;
            let arguments = map
                .get("arguments")
                .or_else(|| map.get("parameters"))
                .or_else(|| map.get("args"))
                .or_else(|| map.get("input"));
            Some(vec![(name, arguments_string(arguments))])
        }
        _ => None,
    }
}

/// Parses the Qwen3/XML style `<function=name><parameter=key>value</parameter></function>`.
fn xml_tool_call(body: &str, tools: &[ToolSpec]) -> Option<(String, String)> {
    let function = regex::Regex::new(r"(?s)<function=([^>\s]+)\s*>(.*?)(?:</function>|$)").ok()?;
    let captures = function.captures(body)?;
    let name = resolve_tool_name(&captures[1], tools)?;
    let parameter =
        regex::Regex::new(r"(?s)<parameter=([^>\s]+)\s*>\s*(.*?)\s*</parameter>").ok()?;
    let mut arguments = serde_json::Map::new();
    for parameter in parameter.captures_iter(&captures[2]) {
        let raw = &parameter[2];
        let value = match serde_json::from_str::<serde_json::Value>(raw) {
            Ok(value) if !value.is_string() && !value.is_number() => value,
            _ => serde_json::Value::String(raw.to_string()),
        };
        arguments.insert(parameter[1].to_string(), value);
    }
    Some((name, serde_json::Value::Object(arguments).to_string()))
}

/// Rewrites native tool exchanges as plain assistant/user text. Servers like
/// LM Studio fail ("does not match the expected peg-native format") when a
/// request without tools contains tool messages and the model keeps calling
/// tools; plain text plus a final instruction makes the model answer.
pub fn flatten_tool_history(messages: &[ChatMessage], instruction: &str) -> Vec<ChatMessage> {
    let mut flat: Vec<ChatMessage> = Vec::new();
    for message in messages {
        if !message.tool_calls.is_empty() {
            let mut content = message.content.trim().to_string();
            for call in &message.tool_calls {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&format!(
                    "[Called tool `{}` with {}]",
                    call.name, call.arguments
                ));
            }
            flat.push(ChatMessage::new("assistant", content));
        } else if message.role == "tool" {
            let text = format!("Tool result:\n{}", message.content);
            match flat.last_mut() {
                Some(last) if last.role == "user" && last.content.starts_with("Tool result:") => {
                    last.content.push_str("\n\n");
                    last.content.push_str(&text);
                }
                _ => flat.push(ChatMessage::new("user", text)),
            }
        } else {
            flat.push(message.clone());
        }
    }
    match flat.last_mut() {
        Some(last) if last.role == "user" => {
            last.content.push_str("\n\n");
            last.content.push_str(instruction);
        }
        _ => flat.push(ChatMessage::new("user", instruction)),
    }
    flat
}

/// Whether `error` is a server-side failure to parse the model's tool call
/// output (e.g. LM Studio's peg-native parser).
pub fn is_tool_format_error(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("peg-native")
        || text.contains("does not match the expected")
        || text.contains("failed to parse tool call")
}

/// Finds JSON tool call objects embedded in prose (outside code fences).
fn embedded_json_tool_calls(text: &str, tools: &[ToolSpec]) -> (String, Vec<(String, String)>) {
    let mut calls = Vec::new();
    if !["\"name\"", "\"function\"", "\"tool"]
        .iter()
        .any(|key| text.contains(key))
    {
        return (text.to_string(), calls);
    }
    let mut ranges = Vec::new();
    let mut position = 0;
    while let Some(offset) = text[position..].find(['{', '[']) {
        let start = position + offset;
        let mut values =
            serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde_json::Value>();
        match values.next() {
            Some(Ok(value)) => {
                let end = start + values.byte_offset();
                if let Some(found) = json_tool_calls(&value, tools) {
                    calls.extend(found);
                    ranges.push(start..end);
                    position = end;
                    continue;
                }
                position = start + 1;
            }
            _ => position = start + 1,
        }
    }
    let mut remaining = text.to_string();
    for range in ranges.into_iter().rev() {
        remaining.replace_range(range, "");
    }
    (remaining, calls)
}

/// Tool calls a model wrote into its text instead of using the native tool
/// call protocol (which some servers fail to recognize). Returns the text
/// without the tool calls and the calls; only names of offered tools are
/// accepted.
pub fn extract_text_tool_calls(text: &str, tools: &[ToolSpec]) -> (String, Vec<ToolCallRequest>) {
    if tools.is_empty() {
        return (text.to_string(), Vec::new());
    }
    let patterns = [
        r"(?s)<tool_call>\s*(.*?)\s*(?:</tool_call>|$)",
        r"(?s)<\|tool_call\|>\s*(.*?)\s*(?:<\|/tool_call\|>|$)",
        r"(?s)```(?:json|tool_call|tool_code)?[ \t]*\r?\n\s*(.*?)\s*```",
    ];
    let mut calls = Vec::new();
    let mut remaining = text.to_string();
    for pattern in patterns {
        let Ok(regex) = regex::Regex::new(pattern) else {
            continue;
        };
        let mut found = Vec::new();
        for captures in regex.captures_iter(&remaining) {
            let body = captures[1].trim();
            let parsed = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|value| json_tool_calls(&value, tools))
                .or_else(|| xml_tool_call(body, tools).map(|call| vec![call]));
            if let Some(parsed) = parsed {
                found.push(captures.get(0).unwrap().range());
                calls.extend(parsed);
            }
        }
        for range in found.into_iter().rev() {
            remaining.replace_range(range, "");
        }
    }
    if calls.is_empty() {
        let (text, found) = embedded_json_tool_calls(&remaining, tools);
        if found.is_empty() {
            if let Some(call) = xml_tool_call(&remaining, tools) {
                calls.push(call);
                remaining.clear();
            }
        } else {
            calls = found;
            remaining = text;
        }
    }
    let calls = calls
        .into_iter()
        .enumerate()
        .map(|(position, (name, arguments))| ToolCallRequest {
            id: format!("text_call_{position}"),
            name,
            arguments,
        })
        .collect();
    (remaining.trim().to_string(), calls)
}

#[async_trait]
pub trait LlmBackend: Send + Sync {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        stream: bool,
        on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse>;

    /// Asks the server of `model` for its context window.
    async fn context_window(&self, _model: &str) -> ServedWindow {
        ServedWindow::NotReported
    }
}

/// Picks the backend by the model's provider: the Claude Code CLI for `claude-cli` models
/// (see [`claude_cli`]), adk-rust for all others. The model can change at runtime (`/model`),
/// so the choice is made per request.
///
/// Models of a profile in the model library go to the server of the profile. The library is
/// read again for every request, too: the desktop app can change it while the agent runs.
pub struct ProviderBackend {
    config: LlmConfig,
    claude_cli: claude_cli::ClaudeCliBackend,
}

impl ProviderBackend {
    pub fn new(config: LlmConfig) -> Self {
        Self {
            config,
            claude_cli: claude_cli::ClaudeCliBackend,
        }
    }
}

#[async_trait]
impl LlmBackend for ProviderBackend {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        stream: bool,
        on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        if claude_cli::is_claude_cli(model) {
            self.claude_cli
                .send(model, messages, tools, stream, on_chunk)
                .await
        } else {
            let (routed, config) = route(model, &self.config)?;
            let mut response = AdkBackend { config }
                .send(&routed, messages, tools, stream, on_chunk)
                .await?;
            response.price = price(model, &self.config);
            Ok(response)
        }
    }

    async fn context_window(&self, model: &str) -> ServedWindow {
        served_context_window(model, &self.config).await
    }
}

/// The price of `model`, if the model library or the metadata know it.
fn price(model: &str, base: &LlmConfig) -> Option<Price> {
    let library = Library::load_user().unwrap_or_default();
    let nothing = model_info::ModelInfo::default();
    let info = model_info::global().unwrap_or(&nothing);
    library.price(info, model, base.base_url.as_deref())
}

/// The model id with its provider and the configuration for `model`: those of its profile
/// in the user's model library, else `base` (see [`Library::route`]).
pub fn route(model: &str, base: &LlmConfig) -> Result<(String, LlmConfig)> {
    match Library::load_user() {
        Ok(library) => library.route(model, base),
        // A mistake in the library only matters for the models that need it.
        Err(error) if !known_provider(model) => Err(error),
        Err(_) => Ok((model.to_string(), base.clone())),
    }
}

/// Whether the prefix of `model` cannot name a profile.
fn known_provider(model: &str) -> bool {
    model
        .split_once('/')
        .is_none_or(|(prefix, _)| providers::find(prefix).is_some())
}

/// The context window the server of `model` reports, see
/// [`model_info::query_provider_context_window`].
pub async fn served_context_window(model: &str, base: &LlmConfig) -> ServedWindow {
    if claude_cli::is_claude_cli(model) {
        // The Claude Code CLI is no HTTP server to ask; model metadata applies.
        return ServedWindow::NotReported;
    }
    let Ok((model, config)) = route(model, base) else {
        return ServedWindow::NotReported;
    };
    let url = config.base_url.as_deref();
    let served =
        model_info::query_provider_context_window(&model, url, config.api_key.as_deref()).await;
    match persuader_config::state_dir() {
        Some(dir) => model_info::with_memory(served, &model, url, &dir),
        None => served,
    }
}

#[cfg(test)]
#[derive(Default)]
pub struct MockBackend {
    replies: Mutex<VecDeque<LlmResponse>>,
    pub requests: Mutex<Vec<Vec<ChatMessage>>>,
    pub tool_requests: Mutex<Vec<Vec<ToolSpec>>>,
    /// Provider error returned (once) before any queued reply.
    pub error: Mutex<Option<String>>,
    /// Provider error returned (once) for the request with the given index.
    pub error_at: Mutex<Option<(usize, String)>>,
    /// What the server says about its context window, one per question.
    pub windows: Mutex<VecDeque<ServedWindow>>,
}

#[cfg(test)]
impl MockBackend {
    pub fn new(replies: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::with_responses(replies.into_iter().map(|text| LlmResponse {
            text: text.into(),
            ..Default::default()
        }))
    }

    pub fn with_responses(replies: impl IntoIterator<Item = LlmResponse>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            ..Default::default()
        }
    }
}

#[cfg(test)]
#[async_trait]
impl LlmBackend for MockBackend {
    async fn send(
        &self,
        _model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        _stream: bool,
        mut on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        let index = {
            let mut requests = self
                .requests
                .lock()
                .map_err(|_| anyhow!("mock request lock poisoned"))?;
            requests.push(messages.to_vec());
            requests.len() - 1
        };
        {
            let mut error_at = self
                .error_at
                .lock()
                .map_err(|_| anyhow!("mock error lock poisoned"))?;
            if error_at.as_ref().is_some_and(|(at, _)| *at == index) {
                let (_, error) = error_at.take().unwrap();
                drop(error_at);
                self.tool_requests
                    .lock()
                    .map_err(|_| anyhow!("mock request lock poisoned"))?
                    .push(tools.to_vec());
                return Err(llm_error("LLM request failed", error));
            }
        }
        self.tool_requests
            .lock()
            .map_err(|_| anyhow!("mock request lock poisoned"))?
            .push(tools.to_vec());
        if let Some(error) = self
            .error
            .lock()
            .map_err(|_| anyhow!("mock error lock poisoned"))?
            .take()
        {
            return Err(llm_error("LLM request failed", error));
        }
        let response = self
            .replies
            .lock()
            .map_err(|_| anyhow!("mock reply lock poisoned"))?
            .pop_front()
            .ok_or_else(|| anyhow!("mock backend has no queued reply"))?;
        if let Some(callback) = on_chunk.as_mut() {
            if !response.text.is_empty() {
                callback(response.text.clone());
            }
        }
        Ok(response)
    }

    async fn context_window(&self, _model: &str) -> ServedWindow {
        let mut windows = self.windows.lock().unwrap();
        windows.pop_front().unwrap_or(ServedWindow::NotReported)
    }
}

#[cfg(test)]
#[async_trait]
impl<T: LlmBackend> LlmBackend for std::sync::Arc<T> {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        stream: bool,
        on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        self.as_ref()
            .send(model, messages, tools, stream, on_chunk)
            .await
    }

    async fn context_window(&self, model: &str) -> ServedWindow {
        self.as_ref().context_window(model).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ide_tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "jetbrains__execute_tool".into(),
            description: None,
            parameters: serde_json::json!({"type": "object"}),
        }]
    }

    #[test]
    fn resolves_tool_names_written_by_models() {
        let tools = ide_tools();
        for name in [
            "jetbrains__execute_tool",
            "jetbrains_execute_tool",
            "jetbrains/execute_tool",
            "execute_tool",
        ] {
            assert_eq!(
                resolve_tool_name(name, &tools).as_deref(),
                Some("jetbrains__execute_tool"),
                "{name}"
            );
        }
        assert_eq!(
            resolve_tool_name("tool", &tools),
            Some("jetbrains__execute_tool".into())
        );
        assert_eq!(resolve_tool_name("read_file", &tools), None);
    }

    #[test]
    fn extracts_tool_calls_from_text() {
        let tools = ide_tools();
        let expected = r#"{"command":"list_directory_tree --maxDepth 2"}"#;
        let texts = [
            r#"{"name": "jetbrains_execute_tool", "arguments": {"command": "list_directory_tree --maxDepth 2"}}"#.to_string(),
            "Sure.\n<tool_call>\n{\"name\": \"jetbrains__execute_tool\", \"arguments\": {\"command\": \"list_directory_tree --maxDepth 2\"}}\n</tool_call>".to_string(),
            "Sure.\n```json\n{\"name\": \"jetbrains_execute_tool\", \"arguments\": \"{\\\"command\\\": \\\"list_directory_tree --maxDepth 2\\\"}\"}\n```".to_string(),
            "I will call it.\n<tools>\n{\"name\": \"jetbrains_execute_tool\", \"arguments\": {\"command\": \"list_directory_tree --maxDepth 2\"}}\n</tools>".to_string(),
            "<tool_call>\n<function=jetbrains__execute_tool>\n<parameter=command>\nlist_directory_tree --maxDepth 2\n</parameter>\n</function>\n</tool_call>".to_string(),
        ];
        for text in texts {
            let (_, calls) = extract_text_tool_calls(&text, &tools);
            assert_eq!(calls.len(), 1, "{text}");
            assert_eq!(calls[0].name, "jetbrains__execute_tool");
            assert_eq!(calls[0].arguments, expected, "{text}");
        }
    }

    #[test]
    fn keeps_plain_text_and_unknown_tools() {
        let tools = ide_tools();
        let text = "Use `{\"a\": 1}` and {\"name\": \"other_tool\", \"arguments\": {}}.";
        let (rest, calls) = extract_text_tool_calls(text, &tools);
        assert!(calls.is_empty());
        assert_eq!(rest, text);
        assert!(extract_text_tool_calls(text, &[]).1.is_empty());
    }

    #[test]
    fn flattens_tool_history_into_text() {
        let call = ToolCallRequest {
            id: "call_0".into(),
            name: "jetbrains__execute_tool".into(),
            arguments: "{}".into(),
        };
        let messages = vec![
            ChatMessage::new("user", "question"),
            ChatMessage::assistant_tool_calls("", vec![call]),
            ChatMessage::tool_result("call_0", "tree"),
        ];
        let flat = flatten_tool_history(&messages, "Answer now.");
        assert_eq!(flat.len(), 3);
        assert!(
            flat.iter()
                .all(|m| m.tool_calls.is_empty() && m.tool_call_id.is_none())
        );
        assert_eq!(flat[1].role, "assistant");
        assert_eq!(flat[2].role, "user");
        assert!(flat[2].content.contains("tree") && flat[2].content.ends_with("Answer now."));
    }

    #[test]
    fn detects_tool_format_errors() {
        let error = anyhow::anyhow!(
            r#"LLM stream failed: bad request: {{"code":500,"message":"The model produced output that does not match the expected peg-native format"}}"#
        );
        assert!(is_tool_format_error(&error));
        assert!(!is_tool_format_error(&anyhow::anyhow!(
            "connection refused"
        )));
    }

    #[test]
    fn recognizes_llama_cpp_context_errors() {
        let message = r#"context window exceeded: Engine protocol predict request returned 400: {"error":{"code":400,"message":"request (94066 tokens) exceeds the available context size (65536 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":94066,"n_ctx":65536}}"#;
        let error = context_window_error(message).unwrap();
        assert_eq!(error.prompt_tokens, Some(94_066));
        assert_eq!(error.context_size, Some(65_536));
        let error = llm_error("LLM stream failed", message);
        assert!(error.downcast_ref::<ContextWindowExceeded>().is_some());
    }

    #[test]
    fn recognizes_openai_context_errors_and_ignores_others() {
        let error = context_window_error("This model's maximum context length is 8192 tokens. However, your messages resulted in 9000 tokens.").unwrap();
        assert_eq!(error.prompt_tokens, Some(9000));
        assert_eq!(error.context_size, Some(8192));
        assert!(context_window_error("401 invalid api key").is_none());
        let error = llm_error("LLM request failed", "401 invalid api key");
        assert!(error.downcast_ref::<ContextWindowExceeded>().is_none());
        assert_eq!(error.to_string(), "LLM request failed: 401 invalid api key");
    }

    #[test]
    fn compacted_tool_specs_keep_the_call_shape_but_shorten_the_docs() {
        let long = "Queries a data source. ".repeat(40);
        let spec = ToolSpec {
            name: "tableau__query".into(),
            description: Some(format!("{long}\n\nExamples:\n{}", "x ".repeat(500))),
            parameters: serde_json::json!({
                "type": "object",
                "title": "Query",
                "properties": {
                    "description": {"type": "string", "description": "y ".repeat(200)},
                    "limit": {"type": "integer", "examples": [1, 2], "description": "Row limit."},
                    "filters": {"type": "array", "items": {"type": "object", "description": "z ".repeat(100)}}
                },
                "required": ["description"]
            }),
        };
        let compact = spec.compacted();
        assert_eq!(compact.name, spec.name);
        let description = compact.description.clone().unwrap();
        assert!(description.chars().count() <= COMPACT_TOOL_DESCRIPTION_CHARS + 1);
        assert!(description.starts_with("Queries a data source.") && description.ends_with('…'));
        let parameters = &compact.parameters;
        assert!(parameters.get("title").is_none());
        assert_eq!(parameters["required"], serde_json::json!(["description"]));
        // A parameter named `description` stays a parameter.
        assert_eq!(parameters["properties"]["description"]["type"], "string");
        assert!(
            parameters["properties"]["description"]["description"]
                .as_str()
                .unwrap()
                .chars()
                .count()
                <= COMPACT_PARAMETER_DESCRIPTION_CHARS + 1
        );
        assert!(parameters["properties"]["limit"].get("examples").is_none());
        assert_eq!(
            parameters["properties"]["limit"]["description"],
            "Row limit."
        );
        assert!(
            parameters["properties"]["filters"]["items"]["description"]
                .as_str()
                .unwrap()
                .ends_with('…')
        );
        assert!(
            crate::coders::tool_specs_tokens(std::slice::from_ref(&compact))
                < crate::coders::tool_specs_tokens(std::slice::from_ref(&spec)) / 3
        );
    }
}
