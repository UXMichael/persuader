//! User-facing descriptions of errors from sending a chat request.

use anyhow::anyhow;

use crate::coders::Coder;
use crate::llm::ContextWindowExceeded;
use crate::llm::model_info;
use crate::utils::estimate_tokens;

pub fn describe_send_error(
    error: anyhow::Error,
    coder: &Coder,
    api_key_configured: bool,
) -> String {
    match error.downcast_ref::<ContextWindowExceeded>() {
        Some(exceeded) => context_window_message(exceeded, coder),
        None => format!(
            "{:#}",
            with_api_key_hint(error, &coder.model.name, api_key_configured)
        ),
    }
}

fn context_window_message(exceeded: &ContextWindowExceeded, coder: &Coder) -> String {
    if !exceeded.parts.is_empty() {
        return unsent_message(exceeded, coder);
    }
    let mut lines = vec![format!(
        "The chat session is larger than the context window of {}!",
        coder.model.name
    )];
    if let Some(prompt) = exceeded.prompt_tokens {
        lines.push(format!("Request size: {prompt} tokens"));
    }
    lines.push(format!(
        "Context window: {} tokens",
        exceeded.context_size.unwrap_or(coder.model.context_window)
    ));
    let files_tokens = estimate_tokens(&coder.context_text());
    let history_tokens = coder.history_tokens();
    let tool_tokens = coder.tool_tokens();
    lines.push(format!(
        "Estimated files and repository map: {files_tokens} tokens"
    ));
    lines.push(format!("Estimated chat history: {history_tokens} tokens"));
    if tool_tokens > 0 {
        lines.push(format!("Estimated tool definitions: {tool_tokens} tokens"));
    }
    let known = files_tokens + history_tokens + tool_tokens;
    if let Some(prompt) = exceeded.prompt_tokens.filter(|prompt| *prompt > known * 2) {
        lines.push(format!(
            "About {} tokens of the request are not explained by the chat; they most likely come from MCP tool output or the system prompt.",
            prompt.saturating_sub(known)
        ));
    }
    lines.push("Even after compacting the chat history, shortening the tool definitions, leaving out the repository map, removing files of earlier turns and truncating MCP tool output the request does not fit.".to_string());
    lines.push("The last message was not added to the chat history.".to_string());
    lines.extend(advice(coder));
    lines.join("\n")
}

/// persuader itself has found the request too large; shows what needs the room.
fn unsent_message(exceeded: &ContextWindowExceeded, coder: &Coder) -> String {
    let mut lines = vec![format!(
        "The request was not sent: it needs about {} tokens, but the context window of {} has {}. This takes the room:",
        exceeded.prompt_tokens.unwrap_or_default(),
        coder.model.name,
        coder.model.context_window
    )];
    let mut parts: Vec<_> = exceeded.parts.iter().collect();
    parts.sort_by_key(|(_, tokens)| std::cmp::Reverse(*tokens));
    lines.extend(
        parts
            .iter()
            .map(|(what, tokens)| format!("- {what}: about {tokens} tokens")),
    );
    lines.push("The last message was not added to the chat history.".to_string());
    lines.extend(advice(coder));
    lines.join("\n")
}

/// What the user can do about a request that is too large.
fn advice(coder: &Coder) -> Vec<String> {
    let mut lines = vec!["To reduce the context:".to_string()];
    // In ACP mode the editor has no slash commands; a new session starts over.
    let editor = coder.observer.is_some();
    if editor {
        lines.push("- Attach fewer or smaller files to the prompt".to_string());
    } else {
        lines.push("- Use /drop to remove unneeded files from the chat".to_string());
    }
    if coder
        .tools
        .mcp
        .as_ref()
        .is_some_and(|tools| !tools.tool_specs().is_empty())
    {
        lines.push(
            "- Ask for smaller MCP tool results or disable MCP servers with many tools (\"mcp\": false)"
                .to_string(),
        );
    }
    if editor {
        lines.push("- Start a new chat session to clear the chat history".to_string());
    } else {
        lines.push("- Use /clear to clear the chat history".to_string());
    }
    lines.push("- Lower --map-tokens or break your code into smaller files".to_string());
    lines.push(
        "- For local servers, increase the context size (e.g. llama.cpp --ctx-size)".to_string(),
    );
    lines.push(format!(
        "The context window can be configured in {} or via --model-metadata-file.",
        model_info::METADATA_FILE
    ));
    lines
}

fn with_api_key_hint(error: anyhow::Error, model: &str, api_key_configured: bool) -> anyhow::Error {
    let keys_available = [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "DEEPSEEK_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
    ]
    .iter()
    .any(|key| std::env::var_os(key).is_some());
    if !api_key_configured
        && !keys_available
        && !model.contains("ollama")
        && !model.contains("local")
        && !crate::llm::claude_cli::is_claude_cli(model)
    {
        anyhow!(
            "{error:#}. No API key was found; pass --api-key or set the provider API-key environment variable"
        )
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_cli_errors_get_no_api_key_hint() {
        let error = with_api_key_hint(anyhow!("not signed in"), "claude-cli/sonnet", false);
        assert_eq!(format!("{error:#}"), "not signed in");
    }
}
