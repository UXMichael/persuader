use crate::llm::{ChatMessage, LlmBackend};
use crate::prompts::{SUMMARIZE, SUMMARY_PREFIX};
use crate::utils::estimate_tokens;
use anyhow::Result;

/// Smallest chunk handed to the summarizer, so tiny context windows still progress.
const MIN_CHUNK_TOKENS: usize = 256;

#[derive(Debug, Clone, Default)]
pub struct ChatSummary {
    pub messages: Vec<ChatMessage>,
}

fn message_tokens(message: &ChatMessage) -> usize {
    estimate_tokens(&message.content) + estimate_tokens(&message.role)
}

fn render(message: &ChatMessage) -> String {
    format!("{}: {}", message.role, message.content)
}

/// Cuts `text` to roughly `tokens` tokens, keeping its end.
fn tail(text: &str, tokens: usize) -> String {
    let chars = text.chars().count();
    let keep = tokens.saturating_mul(4);
    if chars <= keep {
        return text.to_string();
    }
    text.chars().skip(chars - keep).collect()
}

/// Summarizes `messages` with `weak_model`. Transcripts larger than
/// `chunk_tokens` are summarized chunk by chunk, carrying the running summary
/// along, so no single summary request exceeds the budget.
pub async fn summarize(
    messages: &[ChatMessage],
    chunk_tokens: usize,
    weak_model: &str,
    backend: &dyn LlmBackend,
) -> Result<String> {
    let chunk_tokens = chunk_tokens.max(MIN_CHUNK_TOKENS);
    let mut summary = String::new();
    let mut index = 0;
    while index < messages.len() {
        let mut parts = Vec::new();
        let mut used = estimate_tokens(&summary);
        if !summary.is_empty() {
            parts.push(format!("assistant: {}{summary}", SUMMARY_PREFIX.text()));
        }
        while index < messages.len() {
            let tokens = message_tokens(&messages[index]);
            if used + tokens > chunk_tokens {
                if used == estimate_tokens(&summary) {
                    // A single message larger than the chunk: keep its end.
                    let room = chunk_tokens.saturating_sub(used).max(MIN_CHUNK_TOKENS / 2);
                    parts.push(tail(&render(&messages[index]), room));
                    index += 1;
                }
                break;
            }
            parts.push(render(&messages[index]));
            used += tokens;
            index += 1;
        }
        let response = backend
            .send(
                weak_model,
                &[
                    ChatMessage::new("system", SUMMARIZE.text()),
                    ChatMessage::new("user", parts.join("\n\n")),
                ],
                &[],
                false,
                None,
            )
            .await?;
        summary = response.text;
    }
    Ok(summary)
}

fn summary_message(summary: &str) -> ChatMessage {
    ChatMessage::new("assistant", format!("{}{summary}", SUMMARY_PREFIX.text()))
}

impl ChatSummary {
    pub async fn fit(
        messages: &[ChatMessage],
        token_budget: usize,
        weak_model: &str,
        backend: &dyn LlmBackend,
    ) -> Result<Self> {
        let total: usize = messages
            .iter()
            .map(|message| estimate_tokens(&message.content))
            .sum();
        if total <= token_budget {
            return Ok(Self {
                messages: messages.to_vec(),
            });
        }
        let mut keep_from = messages.len();
        let mut kept_tokens = 0;
        while keep_from > 0 {
            let next_tokens = estimate_tokens(&messages[keep_from - 1].content);
            if kept_tokens + next_tokens > token_budget / 2 {
                break;
            }
            kept_tokens += next_tokens;
            keep_from -= 1;
        }
        let summary = summarize(
            &messages[..keep_from],
            token_budget.max(MIN_CHUNK_TOKENS),
            weak_model,
            backend,
        )
        .await?;
        let mut result = vec![summary_message(&summary)];
        result.extend_from_slice(&messages[keep_from..]);
        Ok(Self { messages: result })
    }

    /// Replaces all of `messages` by a single summary message.
    pub async fn compact(
        messages: &[ChatMessage],
        chunk_tokens: usize,
        weak_model: &str,
        backend: &dyn LlmBackend,
    ) -> Result<Self> {
        if messages.is_empty() {
            return Ok(Self::default());
        }
        let summary = summarize(messages, chunk_tokens, weak_model, backend).await?;
        Ok(Self {
            messages: vec![summary_message(&summary)],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::MockBackend;

    #[tokio::test]
    async fn large_histories_are_summarized_in_chunks() {
        let backend = MockBackend::new(["first summary", "final summary"]);
        let long = "x".repeat(4 * 300);
        let messages = vec![
            ChatMessage::new("user", &long),
            ChatMessage::new("assistant", &long),
        ];
        let summary = ChatSummary::compact(&messages, 400, "weak", &backend)
            .await
            .unwrap();
        assert_eq!(
            summary.messages,
            vec![ChatMessage::new(
                "assistant",
                format!("{}final summary", SUMMARY_PREFIX.text())
            )]
        );
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[1][1].content.contains("first summary"));
        assert!(
            requests
                .iter()
                .all(|request| estimate_tokens(&request[1].content) <= 450)
        );
    }
}
