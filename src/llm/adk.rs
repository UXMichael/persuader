//! Sends requests over adk-rust: turns the chat into its types and back, and
//! reads the parts of an answer as they come.

use adk_core::{
    AdkError, Content, FinishReason, FunctionResponseData, GenerateContentConfig,
    INVALID_TOOL_ARGUMENTS_KEY, LlmRequest, Part, UsageMetadata, invalid_tool_arguments,
};
use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use persuader_models::config::LlmConfig;
use persuader_models::connect::connect;
use persuader_models::price::Tokens;
use persuader_models::target::target;
use serde_json::{Value, json};

use super::{ChatMessage, LlmBackend, LlmResponse, ToolCallRequest, ToolSpec, llm_error};

/// Sends requests as the `llm` object of the config or a profile says.
pub struct AdkBackend {
    pub config: LlmConfig,
}

#[async_trait]
impl LlmBackend for AdkBackend {
    async fn send(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        stream: bool,
        mut on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        let prefix = if stream {
            "LLM stream failed"
        } else {
            "LLM request failed"
        };
        let target = target(model, &self.config, |name| std::env::var(name).ok())?;
        let llm = connect(&target, &self.config)?;
        let request = request(&target.model, messages, tools, &self.config);
        let mut parts = llm
            .generate_content(request, stream)
            .await
            .map_err(|error| failed(prefix, &error))?;
        let mut answer = Answer::default();
        while let Some(part) = parts.next().await {
            let part = match part {
                Ok(part) => part,
                Err(error) if answer.is_enough(&error) => break,
                Err(error) => return Err(failed(prefix, &error)),
            };
            if let Some(code) = part.error_code {
                let message = part.error_message.unwrap_or_default();
                return Err(llm_error(prefix, format!("{message} ({code})")));
            }
            let text = answer.add(part);
            if let Some(callback) = on_chunk.as_mut()
                && !text.is_empty()
            {
                callback(text);
            }
        }
        Ok(answer.finish())
    }
}

fn failed(prefix: &str, error: &AdkError) -> anyhow::Error {
    llm_error(prefix, &error.message)
}

/// The messages and tools in the types of adk-rust.
fn request(
    model: &str,
    messages: &[ChatMessage],
    tools: &[ToolSpec],
    config: &LlmConfig,
) -> LlmRequest {
    let mut request = LlmRequest::new(model, contents(messages));
    for tool in tools {
        let mut declaration = json!({"name": tool.name, "parameters": tool.parameters});
        if let Some(description) = &tool.description {
            declaration["description"] = json!(description);
        }
        request.tools.insert(tool.name.clone(), declaration);
    }
    request.config = Some(GenerateContentConfig {
        temperature: config.temperature.map(|it| it as f32),
        max_output_tokens: config.max_tokens.and_then(|it| i32::try_from(it).ok()),
        ..Default::default()
    });
    request
}

fn contents(messages: &[ChatMessage]) -> Vec<Content> {
    let mut contents: Vec<Content> = Vec::new();
    for message in messages {
        if message.role == "tool" {
            let id = message.tool_call_id.clone();
            let response = Part::FunctionResponse {
                function_response: FunctionResponseData::new(
                    called(&contents, id.as_deref()),
                    Value::String(message.content.clone()),
                ),
                id,
                annotations: None,
            };
            match contents.last_mut() {
                // Results of one answer belong together.
                Some(last) if last.role == "function" => last.parts.push(response),
                _ => contents.push(Content {
                    role: "function".into(),
                    parts: vec![response],
                }),
            }
            continue;
        }
        let role = match message.role.as_str() {
            "assistant" => "model",
            "system" => "system",
            _ => "user",
        };
        let mut content = Content::new(role);
        if !message.content.is_empty() || message.tool_calls.is_empty() {
            content = content.with_text(&message.content);
        }
        content
            .parts
            .extend(message.tool_calls.iter().map(|call| Part::FunctionCall {
                name: call.name.clone(),
                args: arguments(&call.arguments),
                id: Some(call.id.clone()),
                thought_signature: None,
            }));
        contents.push(content);
    }
    contents
}

/// The name of the tool whose call has this id; some providers want it with the result.
fn called(contents: &[Content], id: Option<&str>) -> String {
    let calls = contents.iter().rev().flat_map(|content| &content.parts);
    calls
        .filter_map(|part| match part {
            Part::FunctionCall { name, id: own, .. } if own.as_deref() == id => Some(name.clone()),
            _ => None,
        })
        .next()
        .unwrap_or_else(|| "tool".into())
}

/// Arguments that are no JSON object would break the request of some servers.
fn arguments(text: &str) -> Value {
    if text.trim().is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() => value,
        _ => invalid_tool_arguments("the arguments are no JSON object", text),
    }
}

/// An answer while it is read.
#[derive(Default)]
struct Answer {
    text: String,
    calls: Vec<ToolCallRequest>,
    usage: Option<UsageMetadata>,
    truncated: bool,
}

impl Answer {
    /// Takes the next part. Returns the text that is new.
    fn add(&mut self, part: adk_core::LlmResponse) -> String {
        // The last part of some providers repeats the whole answer.
        let complete = !part.partial
            && part
                .provider_metadata
                .as_ref()
                .is_some_and(|data| data["content_complete"] == true);
        self.truncated |= part.finish_reason == Some(FinishReason::MaxTokens);
        self.usage = part.usage_metadata.or(self.usage.take());
        let mut text = String::new();
        let mut calls = Vec::new();
        for part in part.content.into_iter().flat_map(|content| content.parts) {
            match part {
                Part::Text { text: more } => text.push_str(&more),
                Part::FunctionCall { name, args, id, .. } if !name.is_empty() => {
                    // What the model really wrote, for the message it gets back.
                    let raw = args[INVALID_TOOL_ARGUMENTS_KEY]["raw"].as_str();
                    calls.push(ToolCallRequest {
                        id: id.unwrap_or_default(),
                        name,
                        arguments: raw.map_or_else(|| args.to_string(), str::to_string),
                    });
                }
                // persuader does not show what a model thinks.
                _ => {}
            }
        }
        if complete {
            self.calls = calls;
            let new = text.strip_prefix(self.text.as_str()).unwrap_or_default();
            let new = new.to_string();
            self.text = text;
            return new;
        }
        self.calls.extend(calls);
        self.text.push_str(&text);
        text
    }

    /// Whether the answer counts although it ended with `error`: some servers
    /// close the stream without saying that it is finished. A connection that
    /// broke is something else.
    fn is_enough(&self, error: &AdkError) -> bool {
        !self.text.is_empty()
            && error.code.ends_with(".incomplete_stream")
            && error
                .message
                .ends_with("ended before the response finished")
    }

    fn finish(self) -> LlmResponse {
        let usage = self.usage.unwrap_or_default();
        let tokens = |count: i32| u64::try_from(count).unwrap_or(0);
        let mut calls = self.calls;
        for (position, call) in calls.iter_mut().enumerate() {
            if call.id.is_empty() {
                call.id = format!("call_{position}");
            }
        }
        LlmResponse {
            text: self.text,
            tokens: Tokens {
                input: tokens(usage.prompt_token_count),
                output: tokens(usage.candidates_token_count),
                cache_read: tokens(usage.cache_read_input_token_count.unwrap_or(0)),
                cache_write: tokens(usage.cache_creation_input_token_count.unwrap_or(0)),
            },
            price: None,
            tool_calls: calls,
            truncated: self.truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::ContextWindowExceeded;
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// How a server answers.
    enum Reply {
        Events(Vec<Value>),
        /// Without `[DONE]`.
        Open(Vec<Value>),
        /// Announces more than it sends.
        Cut(Vec<Value>),
        Json(&'static str, Value),
    }

    impl Reply {
        fn text(&self) -> String {
            let events = |events: &[Value]| -> String {
                events
                    .iter()
                    .map(|event| match event["type"].as_str() {
                        // Anthropic names its events.
                        Some(name) => format!("event: {name}\ndata: {event}\n\n"),
                        None => format!("data: {event}\n\n"),
                    })
                    .collect()
            };
            let (status, kind, body, missing) = match self {
                Self::Events(it) => ("200 OK", "event-stream", events(it) + "data: [DONE]\n\n", 0),
                Self::Open(it) => ("200 OK", "event-stream", events(it), 0),
                Self::Cut(it) => ("200 OK", "event-stream", events(it), 100),
                Self::Json(status, body) => (*status, "json", body.to_string(), 0),
            };
            format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/{kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len() + missing
            )
        }
    }

    type Requests = Arc<Mutex<Vec<(String, Value)>>>;

    /// A server on this computer; the last reply stays. Returns its address and
    /// the requests with their headers.
    async fn server(replies: Vec<Reply>) -> (String, Requests) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let requests = Requests::default();
        let seen = requests.clone();
        tokio::spawn(async move {
            let mut index = 0;
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(stream.read_u8().await.unwrap());
                }
                let head = String::from_utf8(head).unwrap().to_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "));
                let mut body = vec![0; length.map_or(0, |it| it.parse().unwrap())];
                stream.read_exact(&mut body).await.unwrap();
                let body = serde_json::from_slice(&body).unwrap();
                seen.lock().unwrap().push((head, body));
                let reply = replies.get(index).or(replies.last()).unwrap().text();
                stream.write_all(reply.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
                index += 1;
            }
        });
        (url, requests)
    }

    fn delta(delta: Value, finish: Option<&str>) -> Value {
        json!({"id": "a", "object": "chat.completion.chunk", "created": 1, "model": "m",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
    }

    fn text(text: &str) -> Value {
        delta(json!({"content": text}), None)
    }

    fn call(index: u32, id: Option<&str>, name: Option<&str>, arguments: &str) -> Value {
        let mut call = json!({"index": index, "function": {"arguments": arguments}});
        if let Some(id) = id {
            call["id"] = json!(id);
        }
        if let Some(name) = name {
            call["function"]["name"] = json!(name);
        }
        delta(json!({"tool_calls": [call]}), None)
    }

    fn config(url: &str, more: Value) -> LlmConfig {
        let mut value = json!({"base_url": url, "api_key": "secret", "max_retries": 0});
        for (key, part) in more.as_object().into_iter().flatten() {
            value[key] = part.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    async fn ask(url: &str, more: Value) -> Result<LlmResponse> {
        let config = config(url, more);
        let messages = [ChatMessage::new("user", "hi")];
        let backend = AdkBackend { config };
        backend.send("openai/m", &messages, &[], true, None).await
    }

    async fn answer(reply: Reply) -> Result<LlmResponse> {
        let (url, _) = server(vec![reply]).await;
        ask(&url, json!({})).await
    }

    fn spec() -> ToolSpec {
        ToolSpec {
            name: "fs__read".into(),
            description: Some("Read a file".into()),
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        }
    }

    #[tokio::test]
    async fn streams_text_and_tokens_and_sends_what_the_config_says() {
        let usage = json!({"id": "a", "object": "chat.completion.chunk", "created": 1,
            "model": "m", "choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 5,
            "total_tokens": 105, "prompt_tokens_details": {"cached_tokens": 40}}});
        let events = vec![
            text("Hel"),
            text("lo"),
            delta(json!({}), Some("stop")),
            usage,
        ];
        let (url, requests) = server(vec![Reply::Events(events)]).await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let backend = AdkBackend {
            config: config(
                &url,
                json!({"temperature": 0.5, "max_tokens": 99, "headers": {"x-team": "a"}}),
            ),
        };
        let response = backend
            .send(
                "openai/org/m",
                &[
                    ChatMessage::new("system", "be kind"),
                    ChatMessage::new("user", "hi"),
                ],
                &[spec()],
                true,
                Some(Box::new(move |chunk| sink.lock().unwrap().push(chunk))),
            )
            .await
            .unwrap();
        assert_eq!(response.text, "Hello");
        assert_eq!(*seen.lock().unwrap(), ["Hel", "lo"]);
        let tokens = response.tokens;
        assert_eq!(
            (tokens.input, tokens.output, tokens.cache_read),
            (100, 5, 40)
        );
        assert!(!response.truncated);

        let (head, body) = requests.lock().unwrap()[0].clone();
        assert!(head.starts_with("post /v1/chat/completions "), "{head}");
        assert!(head.contains("authorization: bearer secret") && head.contains("x-team: a"));
        assert_eq!(body["model"], "org/m");
        assert_eq!(
            (&body["temperature"], &body["max_tokens"]),
            (&json!(0.5), &json!(99))
        );
        assert_eq!(
            body["messages"][0],
            json!({"role": "system", "content": "be kind"})
        );
        assert_eq!(body["messages"][1]["content"], "hi");
        assert_eq!(body["stream_options"]["include_usage"], true);
        let tool = &body["tools"][0]["function"];
        assert_eq!(
            (&tool["name"], &tool["description"]),
            (&json!("fs__read"), &json!("Read a file"))
        );
        assert_eq!(tool["parameters"]["properties"]["path"]["type"], "string");
        assert!(body.get("parallel_tool_calls").is_none());
    }

    #[tokio::test]
    async fn requests_without_streaming_work_too() {
        let reply = json!({"id": "a", "object": "chat.completion", "created": 1, "model": "m",
            "choices": [{"index": 0, "finish_reason": "length",
                "message": {"role": "assistant", "content": "Hello"}}],
            "usage": {"prompt_tokens": 7, "completion_tokens": 2, "total_tokens": 9}});
        let (url, requests) = server(vec![Reply::Json("200 OK", reply)]).await;
        let backend = AdkBackend {
            config: config(&url, json!({})),
        };
        let messages = [ChatMessage::new("user", "hi")];
        let response = backend
            .send("openai/m", &messages, &[], false, None)
            .await
            .unwrap();
        assert_eq!(
            (response.text.as_str(), response.tokens.input),
            ("Hello", 7)
        );
        assert!(response.truncated);
        let (_, body) = requests.lock().unwrap()[0].clone();
        assert!(body.get("tools").is_none() && body.get("tool_choice").is_none());
        assert_ne!(body["stream"], true);
    }

    #[tokio::test]
    async fn servers_that_do_not_say_that_they_are_finished_are_accepted() {
        for reply in [
            Reply::Events(vec![text("Hel"), text("lo")]),
            Reply::Open(vec![text("Hel"), text("lo")]),
        ] {
            assert_eq!(answer(reply).await.unwrap().text, "Hello");
        }
        assert!(answer(Reply::Open(vec![])).await.is_err());
        // The connection broke in the middle of the answer.
        let broken = answer(Reply::Cut(vec![text("Hel")])).await.unwrap_err();
        assert!(broken.to_string().contains("interrupted"), "{broken}");
    }

    #[tokio::test]
    async fn tool_calls_are_put_together_and_get_an_id() {
        let response = answer(Reply::Events(vec![
            call(0, Some("call_a"), Some("fs__read"), ""),
            call(1, None, Some("docs__search"), ""),
            call(0, None, None, "{\"pa"),
            call(1, None, None, "{\"q\":\"x\"}"),
            call(0, None, None, "th\":\"a\"}"),
            delta(json!({}), Some("tool_calls")),
        ]))
        .await
        .unwrap();
        let wanted = |id: &str, name: &str, arguments: &str| ToolCallRequest {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        };
        assert_eq!(
            response.tool_calls,
            [
                wanted("call_a", "fs__read", r#"{"path":"a"}"#),
                wanted("call_1", "docs__search", r#"{"q":"x"}"#),
            ]
        );
        // Kept, so that the model can be told what was wrong.
        let broken = answer(Reply::Events(vec![
            call(0, Some("c"), Some("fs__read"), "{\"pa"),
            delta(json!({}), Some("tool_calls")),
        ]));
        assert_eq!(broken.await.unwrap().tool_calls[0].arguments, "{\"pa");
    }

    #[tokio::test]
    async fn a_request_that_is_too_long_is_recognized() {
        let error = json!({"error": {"code": 400, "type": "exceed_context_size_error",
            "message": "request (9000 tokens) exceeds the available context size (8192 tokens)",
            "n_prompt_tokens": 9000, "n_ctx": 8192}});
        let error = answer(Reply::Json("400 Bad Request", error))
            .await
            .unwrap_err();
        let error = error.downcast_ref::<ContextWindowExceeded>().unwrap();
        assert_eq!(
            (error.prompt_tokens, error.context_size),
            (Some(9000), Some(8192))
        );
    }

    #[tokio::test]
    async fn limits_of_the_config_are_kept() {
        let long = || Reply::Events(vec![text("0123456789"), delta(json!({}), Some("stop"))]);
        let (url, _) = server(vec![long()]).await;
        let error = ask(&url, json!({"max_response_bytes": 5}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("max_response_bytes"), "{error}");
        assert!(ask(&url, json!({"max_response_bytes": 10})).await.is_ok());

        let busy = || {
            Reply::Json(
                "503 Service Unavailable",
                json!({"error": {"message": "busy"}}),
            )
        };
        let (url, requests) = server(vec![busy()]).await;
        assert!(ask(&url, json!({"max_retries": 0})).await.is_err());
        assert_eq!(requests.lock().unwrap().len(), 1);
        let (url, requests) = server(vec![busy(), long()]).await;
        assert!(ask(&url, json!({"max_retries": 1})).await.is_ok());
        assert_eq!(requests.lock().unwrap().len(), 2);

        let (url, requests) = server(vec![long()]).await;
        let blocked = json!({"blocked_networks": ["127.0.0.0/8"]});
        let error = ask(&url, blocked).await.unwrap_err();
        assert!(error.to_string().contains("blocked_networks"), "{error}");
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_key_goes_where_the_server_wants_it() {
        let done = Reply::Events(vec![text("ok"), delta(json!({}), Some("stop"))]);
        let (url, requests) = server(vec![done]).await;
        let messages = [ChatMessage::new("user", "hi")];
        let own = json!({"api_key": "secret", "providers": [
            {"name": "mine", "base_url": url, "auth_header": "x-own-key"}]});
        // A local server without a key.
        let local = json!({"base_url": url, "load_env": false});
        for (model, config) in [("mine/m", own), ("openai/m", local)] {
            let config = serde_json::from_value(config).unwrap();
            let backend = AdkBackend { config };
            backend
                .send(model, &messages, &[], true, None)
                .await
                .unwrap();
        }
        let requests = requests.lock().unwrap();
        assert!(requests[0].0.contains("x-own-key: secret"));
        assert!(
            requests
                .iter()
                .all(|(head, _)| !head.contains("authorization:"))
        );
        assert!(!requests[1].0.contains("secret"));
    }

    #[tokio::test]
    async fn the_history_of_tools_is_sent_back() {
        let done = Reply::Events(vec![text("ok"), delta(json!({}), Some("stop"))]);
        let (url, requests) = server(vec![done]).await;
        let calls = [("call_1", r#"{"path":"a"}"#), ("call_2", "{\"pa")];
        let calls = calls.map(|(id, arguments)| ToolCallRequest {
            id: id.into(),
            name: "fs__read".into(),
            arguments: arguments.into(),
        });
        let messages = [
            ChatMessage::new("user", "hi"),
            ChatMessage::assistant_tool_calls("", calls.to_vec()),
            ChatMessage::tool_result("call_1", "contents"),
            ChatMessage::tool_result("call_2", "no JSON"),
            ChatMessage::new("user", "go on"),
        ];
        let backend = AdkBackend {
            config: config(&url, json!({})),
        };
        backend
            .send("openai/m", &messages, &[], true, None)
            .await
            .unwrap();
        let (_, body) = requests.lock().unwrap()[0].clone();
        let sent = body["messages"].as_array().unwrap();
        assert_eq!(sent.len(), 5, "{sent:#?}");
        let sent_call = &sent[1]["tool_calls"][0];
        assert_eq!(sent_call["id"], "call_1");
        assert_eq!(sent_call["function"]["arguments"], r#"{"path":"a"}"#);
        // Valid JSON, whatever the model wrote.
        let broken = sent[1]["tool_calls"][1]["function"]["arguments"]
            .as_str()
            .unwrap();
        assert!(serde_json::from_str::<Value>(broken).unwrap().is_object());
        assert_eq!(sent[2]["tool_call_id"], "call_1");
        assert_eq!(
            (&sent[2]["role"], &sent[2]["content"]),
            (&json!("tool"), &json!("contents"))
        );
        assert_eq!(sent[3]["content"], "no JSON");
    }

    #[tokio::test]
    async fn anthropic_is_spoken_to_in_its_own_way() {
        let events = vec![
            json!({"type": "message_start", "message": {"id": "m", "type": "message",
                "role": "assistant", "model": "claude-sonnet-4-5", "content": [],
                "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 10, "cache_read_input_tokens": 30, "output_tokens": 1}}}),
            json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": "Hel"}}),
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": "lo"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1,
                "content_block": {"type": "tool_use", "id": "t1", "name": "fs__read", "input": {}}}),
            json!({"type": "content_block_delta", "index": 1,
                "delta": {"type": "input_json_delta", "partial_json": "{\"path\":\"a\"}"}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "message_delta",
                "delta": {"stop_reason": "tool_use", "stop_sequence": null},
                "usage": {"output_tokens": 9}}),
            json!({"type": "message_stop"}),
        ];
        let (url, requests) = server(vec![Reply::Open(events)]).await;
        let backend = AdkBackend {
            config: config(&url, json!({})),
        };
        let messages = [
            ChatMessage::new("system", "be kind"),
            ChatMessage::new("user", "hi"),
        ];
        let model = "anthropic/claude-sonnet-4-5";
        let response = backend
            .send(model, &messages, &[spec()], true, None)
            .await
            .unwrap();
        // The last part repeats the answer, which must not count twice.
        assert_eq!(response.text, "Hello");
        assert_eq!(response.tool_calls.len(), 1);
        assert_eq!(response.tool_calls[0].arguments, r#"{"path":"a"}"#);
        let tokens = response.tokens;
        assert_eq!(
            (tokens.input, tokens.output, tokens.cache_read),
            (40, 9, 30)
        );
        let (head, body) = requests.lock().unwrap()[0].clone();
        assert!(head.starts_with("post /v1/messages "), "{head}");
        assert!(head.contains("x-api-key: secret"));
        assert!(body["system"].to_string().contains("be kind"));
    }
}
