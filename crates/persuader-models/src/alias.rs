//! Short names of models, and the provider of names without one.

/// The full id of the model `name`, `<provider>/<model>` where it is known.
pub fn resolve_model(name: &str) -> String {
    // Aliases are case-insensitive, other names keep their case: local
    // servers like Lemonade match model ids case-sensitively.
    let trimmed = name.trim();
    let key = trimmed.to_ascii_lowercase();
    let alias = match key.as_str() {
        "sonnet" => "anthropic/claude-sonnet-4-6",
        "opus" => "anthropic/claude-opus-4-7",
        "haiku" => "anthropic/claude-haiku-4-5",
        "4o" | "gpt4o" => "gpt-4o",
        "4o-mini" | "mini" => "gpt-4o-mini",
        "4" => "gpt-4-0613",
        "4-turbo" => "gpt-4-1106-preview",
        "35turbo" | "35-turbo" | "3" => "gpt-3.5-turbo",
        "4.1" => "gpt-4.1",
        "4.1-mini" => "gpt-4.1-mini",
        "4.1-nano" => "gpt-4.1-nano",
        "o1" => "o1",
        "o1-mini" => "o1-mini",
        "o3" => "o3",
        "o3-mini" => "o3-mini",
        "o4-mini" => "o4-mini",
        "deepseek" => "deepseek/deepseek-chat",
        "r1" | "deepseek-r1" => "deepseek/deepseek-reasoner",
        "flash" => "gemini/gemini-flash-latest",
        "flash-lite" => "gemini/gemini-2.5-flash-lite",
        "gemini-2.5-pro" => "gemini/gemini-2.5-pro",
        "gemini-3-pro-preview" | "gemini" => "gemini/gemini-3-pro-preview",
        "gemini-exp" => "gemini/gemini-2.5-pro-exp-03-25",
        "grok3" | "grok" => "xai/grok-3-beta",
        "quasar" => "openrouter/openrouter/quasar-alpha",
        "optimus" => "openrouter/openrouter/optimus-alpha",
        _ => trimmed,
    };
    let lower = alias.to_ascii_lowercase();
    if lower.contains('/') || lower.starts_with("gpt-") || lower.starts_with('o') {
        alias.to_string()
    } else if lower.starts_with("claude-") {
        format!("anthropic/{alias}")
    } else if lower.starts_with("deepseek-") {
        format!("deepseek/{alias}")
    } else if lower.starts_with("gemini-") {
        format!("gemini/{alias}")
    } else {
        alias.to_string()
    }
}
