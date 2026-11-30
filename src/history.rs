use crate::llm::{ChatMessage, LlmBackend};
use crate::prompts::{SUMMARIZE, SUMMARY_PREFIX};
use crate::utils::estimate_tokens;
use anyhow::Result;

#[derive(Debug, Clone, Default)]
pub struct ChatSummary {
    pub messages: Vec<ChatMessage>,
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
        let old = &messages[..keep_from];
        let transcript = old
            .iter()
            .map(|message| format!("{}: {}", message.role, message.content))
            .collect::<Vec<_>>()
            .join("\n\n");
        let summary = backend
            .send(
                weak_model,
                &[
                    ChatMessage::new("system", SUMMARIZE),
                    ChatMessage::new("user", transcript),
                ],
                &[],
                false,
                None,
            )
            .await?;
        let mut result = vec![ChatMessage::new(
            "assistant",
            format!("{SUMMARY_PREFIX}{}", summary.text),
        )];
        result.extend_from_slice(&messages[keep_from..]);
        Ok(Self { messages: result })
    }
}
