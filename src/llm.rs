use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use futures::StreamExt;
use liter_llm::types::{
    AssistantContent, AssistantMessage, ChatCompletionRequest, ChatCompletionTool, FunctionCall,
    FunctionDefinition, Message, StreamToolCall, SystemMessage, ToolCall, ToolChoice,
    ToolChoiceMode, ToolMessage, ToolType, UserContent, UserMessage,
};
use liter_llm::{ClientConfigBuilder, DefaultClient, LlmClient};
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
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub tool_calls: Vec<ToolCallRequest>,
}

/// The request did not fit into the model's context window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextWindowExceeded {
    /// Tokens of the rejected request, when the provider reported them.
    pub prompt_tokens: Option<usize>,
    /// Context size of the model/server, when the provider reported it.
    pub context_size: Option<usize>,
}

impl std::fmt::Display for ContextWindowExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "context window exceeded")?;
        match (self.prompt_tokens, self.context_size) {
            (Some(prompt), Some(context)) => {
                write!(f, ": request has {prompt} tokens, context size is {context} tokens")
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
    if !CONTEXT_ERROR_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return None;
    }
    let prompt_tokens = capture_number(&lower, r#""n_prompt_tokens"\s*:\s*(\d+)"#)
        .or_else(|| capture_number(&lower, r"request \((\d+) tokens\)"))
        .or_else(|| capture_number(&lower, r"resulted in (\d+) tokens"))
        .or_else(|| capture_number(&lower, r"prompt is too long: (\d+) tokens"));
    let context_size = capture_number(&lower, r#""n_ctx"\s*:\s*(\d+)"#)
        .or_else(|| capture_number(&lower, r"context size \((\d+) tokens\)"))
        .or_else(|| capture_number(&lower, r"maximum context length is (\d+) tokens"))
        .or_else(|| capture_number(&lower, r"tokens > (\d+) maximum"));
    Some(ContextWindowExceeded {
        prompt_tokens,
        context_size,
    })
}

fn llm_error(prefix: &str, error: impl std::fmt::Display) -> anyhow::Error {
    let message = error.to_string();
    match context_window_error(&message) {
        Some(error) => anyhow::Error::new(error),
        None => anyhow!("{prefix}: {message}"),
    }
}

pub fn convert_message(message: &ChatMessage) -> Message {
    match message.role.as_str() {
        "system" => Message::System(SystemMessage {
            content: UserContent::Text(message.content.clone()),
            name: None,
            cache_control: None,
        }),
        "assistant" => {
            let tool_calls = (!message.tool_calls.is_empty()).then(|| {
                message
                    .tool_calls
                    .iter()
                    .map(|call| ToolCall {
                        id: call.id.clone(),
                        call_type: ToolType::Function,
                        function: FunctionCall {
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        },
                    })
                    .collect()
            });
            let content = if tool_calls.is_some() && message.content.is_empty() {
                None
            } else {
                Some(AssistantContent::Text(message.content.clone()))
            };
            Message::Assistant(AssistantMessage {
                content,
                tool_calls,
                ..Default::default()
            })
        }
        "tool" => Message::Tool(ToolMessage {
            content: UserContent::Text(message.content.clone()),
            tool_call_id: message.tool_call_id.clone().unwrap_or_default(),
            name: None,
            is_error: None,
        }),
        _ => Message::User(UserMessage {
            content: UserContent::Text(message.content.clone()),
            name: None,
        }),
    }
}

pub fn convert_tools(tools: &[ToolSpec]) -> Option<Vec<ChatCompletionTool>> {
    (!tools.is_empty()).then(|| {
        tools
            .iter()
            .map(|tool| ChatCompletionTool {
                tool_type: ToolType::Function,
                function: FunctionDefinition {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    parameters: Some(tool.parameters.clone()),
                    strict: None,
                },
                cache_control: None,
            })
            .collect()
    })
}

pub fn build_request(model: &str, messages: &[ChatMessage], tools: &[ToolSpec]) -> ChatCompletionRequest {
    let tools = convert_tools(tools);
    ChatCompletionRequest {
        model: model.to_string(),
        messages: messages.iter().map(convert_message).collect(),
        tool_choice: tools.as_ref().map(|_| ToolChoice::Mode(ToolChoiceMode::Auto)),
        tools,
        ..Default::default()
    }
}

#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    calls: Vec<(u32, ToolCallRequest)>,
}

impl ToolCallAccumulator {
    pub fn push(&mut self, fragment: &StreamToolCall) {
        let position = match self.calls.iter().position(|(index, _)| *index == fragment.index) {
            Some(position) => position,
            None => {
                self.calls.push((
                    fragment.index,
                    ToolCallRequest {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    },
                ));
                self.calls.len() - 1
            }
        };
        let call = &mut self.calls[position].1;
        if let Some(id) = fragment.id.as_deref().filter(|id| !id.is_empty()) {
            call.id = id.to_string();
        }
        if let Some(function) = &fragment.function {
            if let Some(name) = function.name.as_deref().filter(|name| !name.is_empty()) {
                call.name = name.to_string();
            }
            if let Some(arguments) = &function.arguments {
                call.arguments.push_str(arguments);
            }
        }
    }

    pub fn finish(mut self) -> Vec<ToolCallRequest> {
        self.calls.sort_by_key(|(index, _)| *index);
        self.calls
            .into_iter()
            .filter(|(_, call)| !call.name.is_empty())
            .enumerate()
            .map(|(position, (_, mut call))| {
                if call.id.is_empty() {
                    call.id = format!("call_{position}");
                }
                call
            })
            .collect()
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
                content.push_str(&format!("[Called tool `{}` with {}]", call.name, call.arguments));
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
    if !["\"name\"", "\"function\"", "\"tool"].iter().any(|key| text.contains(key)) {
        return (text.to_string(), calls);
    }
    let mut ranges = Vec::new();
    let mut position = 0;
    while let Some(offset) = text[position..].find(['{', '[']) {
        let start = position + offset;
        let mut values = serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde_json::Value>();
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
}

pub struct LiterBackend {
    pub api_key: Option<String>,
    pub api_base: Option<String>,
    /// Request timeout; for streams the longest allowed silence between chunks
    /// (including the wait for the first token).
    pub timeout: Option<std::time::Duration>,
}

impl LiterBackend {
    pub fn new(api_key: Option<String>, api_base: Option<String>) -> Self {
        Self {
            api_key,
            api_base,
            timeout: None,
        }
    }

    pub fn with_timeout(mut self, secs: u64) -> Self {
        self.timeout = (secs > 0).then(|| std::time::Duration::from_secs(secs));
        self
    }
}

#[async_trait]
impl LlmBackend for LiterBackend {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        stream: bool,
        mut on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        let mut builder = self
            .api_key
            .as_deref()
            .map(ClientConfigBuilder::new)
            .unwrap_or_else(ClientConfigBuilder::from_env);
        if let Some(base) = &self.api_base {
            builder = builder.base_url(base);
        }
        if let Some(timeout) = self.timeout {
            builder = builder.timeout(timeout);
        }
        let client = DefaultClient::new(builder.build(), Some(model))
            .context("could not initialize LLM client")?;
        let request = build_request(model, messages, tools);
        if stream {
            let mut chunks = client
                .chat_stream(request)
                .await
                .map_err(|error| llm_error("LLM stream failed", error))?;
            let mut text = String::new();
            let mut prompt_tokens = 0;
            let mut completion_tokens = 0;
            let mut accumulator = ToolCallAccumulator::default();
            while let Some(chunk) = chunks.next().await {
                let chunk = chunk.map_err(|error| llm_error("LLM stream failed", error))?;
                if let Some(usage) = chunk.usage {
                    prompt_tokens = usage.prompt_tokens;
                    completion_tokens = usage.completion_tokens;
                }
                for choice in chunk.choices {
                    for fragment in choice.delta.tool_calls.iter().flatten() {
                        accumulator.push(fragment);
                    }
                    if let Some(fragment) = choice.delta.content {
                        text.push_str(&fragment);
                        if let Some(callback) = on_chunk.as_mut() {
                            callback(fragment);
                        }
                    }
                }
            }
            Ok(LlmResponse {
                text,
                prompt_tokens,
                completion_tokens,
                tool_calls: accumulator.finish(),
            })
        } else {
            let response = client
                .chat(request)
                .await
                .map_err(|error| llm_error("LLM request failed", error))?;
            let message = response.choices.first().map(|choice| &choice.message);
            let text = message
                .and_then(|message| message.content.as_ref())
                .and_then(|content| content.as_text())
                .unwrap_or_default();
            let tool_calls = message
                .and_then(|message| message.tool_calls.as_ref())
                .map(|calls| {
                    calls
                        .iter()
                        .map(|call| ToolCallRequest {
                            id: call.id.clone(),
                            name: call.function.name.clone(),
                            arguments: call.function.arguments.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let usage = response.usage.unwrap_or_default();
            Ok(LlmResponse {
                text,
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                tool_calls,
            })
        }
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use liter_llm::types::StreamFunctionCall;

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
        for name in ["jetbrains__execute_tool", "jetbrains_execute_tool", "jetbrains/execute_tool", "execute_tool"] {
            assert_eq!(resolve_tool_name(name, &tools).as_deref(), Some("jetbrains__execute_tool"), "{name}");
        }
        assert_eq!(resolve_tool_name("tool", &tools), Some("jetbrains__execute_tool".into()));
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
        assert!(flat.iter().all(|m| m.tool_calls.is_empty() && m.tool_call_id.is_none()));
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
        assert!(!is_tool_format_error(&anyhow::anyhow!("connection refused")));
    }

    fn spec() -> ToolSpec {
        ToolSpec {
            name: "fs__read".into(),
            description: Some("Read a file".into()),
            parameters: serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        }
    }

    #[test]
    fn request_without_tools_has_no_tool_fields() {
        let request = build_request("m", &[ChatMessage::new("user", "hi")], &[]);
        assert!(request.tools.is_none());
        assert!(request.tool_choice.is_none());
        let body = serde_json::to_value(&request).unwrap();
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
    }

    #[test]
    fn request_with_tools_sets_auto_choice() {
        let request = build_request("m", &[ChatMessage::new("user", "hi")], &[spec()]);
        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].function.name, "fs__read");
        assert_eq!(tools[0].function.description.as_deref(), Some("Read a file"));
        assert_eq!(tools[0].function.parameters, Some(spec().parameters));
        assert_eq!(request.tool_choice, Some(ToolChoice::Mode(ToolChoiceMode::Auto)));
    }

    #[test]
    fn converts_tool_call_and_result_messages() {
        let call = ToolCallRequest {
            id: "call_1".into(),
            name: "fs__read".into(),
            arguments: "{\"path\":\"a\"}".into(),
        };
        match convert_message(&ChatMessage::assistant_tool_calls("", vec![call])) {
            Message::Assistant(message) => {
                assert!(message.content.is_none());
                let calls = message.tool_calls.unwrap();
                assert_eq!(calls[0].id, "call_1");
                assert_eq!(calls[0].function.name, "fs__read");
                assert_eq!(calls[0].function.arguments, "{\"path\":\"a\"}");
            }
            other => panic!("unexpected message {other:?}"),
        }
        match convert_message(&ChatMessage::tool_result("call_1", "contents")) {
            Message::Tool(message) => {
                assert_eq!(message.tool_call_id, "call_1");
                assert_eq!(message.content, UserContent::Text("contents".into()));
            }
            other => panic!("unexpected message {other:?}"),
        }
        match convert_message(&ChatMessage::new("assistant", "plain")) {
            Message::Assistant(message) => {
                assert_eq!(message.content, Some(AssistantContent::Text("plain".into())));
                assert!(message.tool_calls.is_none());
            }
            other => panic!("unexpected message {other:?}"),
        }
    }

    fn fragment(index: u32, id: Option<&str>, name: Option<&str>, args: Option<&str>) -> StreamToolCall {
        StreamToolCall {
            index,
            id: id.map(Into::into),
            call_type: id.map(|_| ToolType::Function),
            function: Some(StreamFunctionCall {
                name: name.map(Into::into),
                arguments: args.map(Into::into),
            }),
            thought_signature: None,
        }
    }

    #[test]
    fn accumulates_fragmented_stream_tool_calls() {
        let mut accumulator = ToolCallAccumulator::default();
        accumulator.push(&fragment(0, Some("call_a"), Some("fs__read"), Some("")));
        accumulator.push(&fragment(1, Some("call_b"), Some("docs__search"), None));
        accumulator.push(&fragment(0, None, None, Some("{\"pa")));
        accumulator.push(&fragment(1, None, None, Some("{\"q\":\"x\"}")));
        accumulator.push(&fragment(0, None, None, Some("th\":\"a\"}")));
        let calls = accumulator.finish();
        assert_eq!(
            calls,
            vec![
                ToolCallRequest {
                    id: "call_a".into(),
                    name: "fs__read".into(),
                    arguments: "{\"path\":\"a\"}".into(),
                },
                ToolCallRequest {
                    id: "call_b".into(),
                    name: "docs__search".into(),
                    arguments: "{\"q\":\"x\"}".into(),
                },
            ]
        );
    }

    #[test]
    fn deserialized_stream_chunks_accumulate() {
        let chunks = [
            r#"{"index":0,"id":"call_1","type":"function","function":{"name":"fs__read","arguments":""}}"#,
            r#"{"index":0,"function":{"arguments":"{\"path\":"}}"#,
            r#"{"index":0,"function":{"arguments":"\"src\"}"}}"#,
        ];
        let mut accumulator = ToolCallAccumulator::default();
        for chunk in chunks {
            accumulator.push(&serde_json::from_str::<StreamToolCall>(chunk).unwrap());
        }
        let calls = accumulator.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].arguments, "{\"path\":\"src\"}");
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
    fn missing_stream_ids_are_generated() {
        let mut accumulator = ToolCallAccumulator::default();
        accumulator.push(&fragment(0, None, Some("fs__read"), Some("{}")));
        assert_eq!(accumulator.finish()[0].id, "call_0");
    }
}
