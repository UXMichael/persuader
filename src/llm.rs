use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use futures::StreamExt;
use liter_llm::types::{
    AssistantContent, AssistantMessage, ChatCompletionRequest, Message, SystemMessage, UserContent,
    UserMessage,
};
use liter_llm::{ClientConfigBuilder, DefaultClient, LlmClient};
#[cfg(test)]
use std::collections::VecDeque;
#[cfg(test)]
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LlmResponse {
    pub text: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

#[async_trait]
pub trait LlmBackend: Send + Sync {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
        stream: bool,
        on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse>;
}

pub struct LiterBackend {
    pub api_key: Option<String>,
    pub api_base: Option<String>,
}

impl LiterBackend {
    pub fn new(api_key: Option<String>, api_base: Option<String>) -> Self {
        Self { api_key, api_base }
    }
}

#[async_trait]
impl LlmBackend for LiterBackend {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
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
        let client = DefaultClient::new(builder.build(), Some(model))
            .context("could not initialize LLM client")?;
        let converted = messages
            .iter()
            .map(|message| match message.role.as_str() {
                "system" => Message::System(SystemMessage {
                    content: UserContent::Text(message.content.clone()),
                    name: None,
                }),
                "assistant" => Message::Assistant(AssistantMessage {
                    content: Some(AssistantContent::Text(message.content.clone())),
                    ..Default::default()
                }),
                _ => Message::User(UserMessage {
                    content: UserContent::Text(message.content.clone()),
                    name: None,
                }),
            })
            .collect();
        let request = ChatCompletionRequest {
            model: model.to_string(),
            messages: converted,
            ..Default::default()
        };
        if stream {
            let mut chunks = client
                .chat_stream(request)
                .await
                .map_err(|error| anyhow!("LLM stream failed: {error}"))?;
            let mut text = String::new();
            let mut prompt_tokens = 0;
            let mut completion_tokens = 0;
            while let Some(chunk) = chunks.next().await {
                let chunk = chunk.map_err(|error| anyhow!("LLM stream failed: {error}"))?;
                if let Some(usage) = chunk.usage {
                    prompt_tokens = usage.prompt_tokens;
                    completion_tokens = usage.completion_tokens;
                }
                for choice in chunk.choices {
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
            })
        } else {
            let response = client
                .chat(request)
                .await
                .map_err(|error| anyhow!("LLM request failed: {error}"))?;
            let text = response
                .choices
                .first()
                .and_then(|choice| choice.message.content.as_ref())
                .and_then(|content| content.as_text())
                .unwrap_or_default();
            let usage = response.usage.unwrap_or_default();
            Ok(LlmResponse {
                text,
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
            })
        }
    }
}

#[cfg(test)]
#[derive(Default)]
pub struct MockBackend {
    replies: Mutex<VecDeque<String>>,
    pub requests: Mutex<Vec<Vec<ChatMessage>>>,
}

#[cfg(test)]
impl MockBackend {
    pub fn new(replies: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().map(Into::into).collect()),
            requests: Mutex::new(Vec::new()),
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
        _stream: bool,
        mut on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        self.requests
            .lock()
            .map_err(|_| anyhow!("mock request lock poisoned"))?
            .push(messages.to_vec());
        let text = self
            .replies
            .lock()
            .map_err(|_| anyhow!("mock reply lock poisoned"))?
            .pop_front()
            .ok_or_else(|| anyhow!("mock backend has no queued reply"))?;
        if let Some(callback) = on_chunk.as_mut() {
            callback(text.clone());
        }
        Ok(LlmResponse {
            text,
            ..Default::default()
        })
    }
}
