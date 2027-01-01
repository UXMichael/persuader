//! Connects a model over adk-rust. Anthropic and Gemini are spoken to in their
//! own way, everybody else with the protocol of OpenAI.

use adk_core::{
    AdkError, DataDestination, DataLocality, ErrorCategory, ErrorComponent, Llm, LlmRequest,
    LlmResponseStream, NativeCompaction, NativeWebSearch, Part, SchemaAdapter, async_trait,
};
use adk_model::anthropic::AnthropicConfig;
use adk_model::openai::RequestAdapter;
use adk_model::retry::RetryConfig;
use adk_model::{
    AnthropicClient, GeminiModel, HttpTimeouts, OpenAICompatible, OpenAICompatibleConfig,
};
use anyhow::{Context, Result, anyhow};
use futures::StreamExt;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use std::sync::Arc;
use std::time::Duration;

use crate::config::LlmConfig;
use crate::target::{NO_KEY, Target, check_network};

const CONNECT: u64 = 10;
/// How long a server may say nothing.
const IDLE: u64 = 60;
const RETRIES: u32 = 3;
/// Anthropic wants a limit with every request.
const ANTHROPIC_OUTPUT: u32 = 16_384;
const GEMINI: &str = "https://generativelanguage.googleapis.com/v1beta/";

/// The model at `target`. Each request keeps to `blocked_networks` and
/// `max_response_bytes` of `config`; its `temperature` and `max_tokens` belong
/// into the requests. This function connects to nothing.
pub fn connect(target: &Target, config: &LlmConfig) -> Result<Arc<dyn Llm>> {
    let model = client(target, config)?;
    let is_limited = config.max_response_bytes.is_some()
        || config.blocked_networks.iter().flatten().next().is_some();
    if !is_limited {
        return Ok(model);
    }
    let (target, config) = (target.clone(), config.clone());
    Ok(Arc::new(Limited {
        model,
        target,
        config,
    }))
}

/// A model that is asked and answers only within the limits of the config.
struct Limited {
    model: Arc<dyn Llm>,
    target: Target,
    config: LlmConfig,
}

#[async_trait]
impl Llm for Limited {
    fn name(&self) -> &str {
        self.model.name()
    }

    async fn generate_content(
        &self,
        request: LlmRequest,
        stream: bool,
    ) -> adk_core::Result<LlmResponseStream> {
        // Each time, because a name can lead somewhere else by now.
        check_network(&self.target, &self.config)
            .await
            .map_err(|error| refused("model.persuader.network", format!("{error:#}")))?;
        let parts = self.model.generate_content(request, stream).await?;
        let Some(most) = self.config.max_response_bytes else {
            return Ok(parts);
        };
        let mut size = 0;
        Ok(Box::pin(parts.map(move |part| {
            let part = part?;
            // The last part of Anthropic repeats the whole answer.
            let repeats = part
                .provider_metadata
                .as_ref()
                .is_some_and(|data| data["content_complete"] == true);
            if !repeats {
                size += part
                    .content
                    .iter()
                    .flat_map(|it| &it.parts)
                    .map(bytes)
                    .sum::<usize>();
            }
            if size as u64 > most {
                let message =
                    format!("the answer is longer than `max_response_bytes` ({most}) in `llm`");
                return Err(refused("model.persuader.too_long", message));
            }
            Ok(part)
        })))
    }

    fn schema_adapter(&self) -> &dyn SchemaAdapter {
        self.model.schema_adapter()
    }

    fn uses_interactions_api(&self) -> bool {
        self.model.uses_interactions_api()
    }

    fn max_cost_micro_usd(&self, request: &LlmRequest) -> Option<u64> {
        self.model.max_cost_micro_usd(request)
    }

    fn context_window(&self) -> Option<u64> {
        self.model.context_window()
    }

    fn native_web_search(&self) -> Option<NativeWebSearch> {
        self.model.native_web_search()
    }

    fn native_compaction(&self) -> Option<NativeCompaction> {
        self.model.native_compaction()
    }

    fn data_locality(&self) -> DataLocality {
        self.model.data_locality()
    }

    fn data_destinations(&self) -> Vec<DataDestination> {
        self.model.data_destinations()
    }
}

fn refused(code: &'static str, message: String) -> AdkError {
    AdkError::new(
        ErrorComponent::Model,
        ErrorCategory::Forbidden,
        code,
        message,
    )
}

fn bytes(part: &Part) -> usize {
    match part {
        Part::Text { text } => text.len(),
        Part::Thinking { thinking, .. } => thinking.len(),
        Part::FunctionCall { args, .. } => args.to_string().len(),
        _ => 0,
    }
}

fn client(target: &Target, config: &LlmConfig) -> Result<Arc<dyn Llm>> {
    let seconds = |value: Option<u64>, usual| Duration::from_secs(value.unwrap_or(usual));
    let timeouts = HttpTimeouts::new(
        seconds(config.connect_timeout_secs, CONNECT),
        seconds(config.timeout_secs, IDLE),
    );
    let retry = match config.max_retries.unwrap_or(RETRIES) {
        0 => RetryConfig::disabled(),
        times => RetryConfig::default().with_max_retries(times),
    };
    let words = |error: adk_core::AdkError| anyhow!("{}", error.message);
    let needed = || target.key.clone().context(NO_KEY);
    Ok(match target.provider.as_str() {
        "anthropic" => {
            let limit = config
                .max_tokens
                .and_then(|limit| u32::try_from(limit).ok());
            let mut settings = AnthropicConfig::new(needed()?, &target.model)
                .with_max_tokens(limit.unwrap_or(ANTHROPIC_OUTPUT))
                .with_prompt_caching(true);
            if target.own_url {
                // adk-rust adds the version itself.
                settings = settings.with_base_url(target.url.trim_end_matches("/v1"));
            }
            let client = AnthropicClient::new(settings)
                .and_then(|client| client.with_timeouts(timeouts))
                .map_err(words)?;
            Arc::new(
                client
                    .with_default_headers(headers(config)?)
                    .with_retry_config(retry),
            )
        }
        "gemini" if !target.own_url => Arc::new(
            GeminiModel::new_with_base_url_and_timeouts(needed()?, &target.model, GEMINI, timeouts)
                .map_err(words)?
                .with_retry_config(retry),
        ),
        provider => {
            // Without a key no header is sent.
            let key = target.key.clone().unwrap_or_default();
            let headers = headers(config)?;
            let settings = OpenAICompatibleConfig::new(key, &target.model)
                .with_provider_name(provider)
                .with_base_url(&target.url);
            let client = OpenAICompatible::new(settings)
                .and_then(|client| client.with_timeouts(timeouts))
                .and_then(|client| client.with_default_headers(headers))
                .map_err(words)?;
            Arc::new(
                client
                    .with_retry_config(retry)
                    .with_request_adapter(adapter(target)?),
            )
        }
    })
}

/// What `headers` of the config adds to every request.
fn headers(config: &LlmConfig) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in config.headers.iter().flatten() {
        let name: HeaderName = name
            .parse()
            .with_context(|| format!("invalid header `{name}`"))?;
        // The value can be a secret, so the error does not show it.
        let mut value: HeaderValue = value
            .parse()
            .map_err(|_| anyhow!("invalid value of the header `{name}`"))?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Ok(headers)
}

/// Fits a request to servers that know less than OpenAI.
fn adapter(target: &Target) -> Result<RequestAdapter> {
    let max_tokens = target.max_tokens;
    let is_openai = target.provider == "openai" && !target.own_url;
    let own_header = match (&target.auth_header, &target.key) {
        (Some(name), Some(key)) => {
            let name: HeaderName = name
                .parse()
                .with_context(|| format!("invalid `auth_header`: `{name}`"))?;
            let mut key: HeaderValue = key
                .parse()
                .map_err(|_| anyhow!("the API key has characters that a header cannot hold"))?;
            key.set_sensitive(true);
            Some((name, key))
        }
        _ => None,
    };
    Ok(Arc::new(move |body, headers| {
        if let Some((name, key)) = &own_header {
            headers.remove(AUTHORIZATION);
            headers.insert(name.clone(), key.clone());
        }
        let Some(body) = body.as_object_mut() else {
            return Ok(());
        };
        if max_tokens && let Some(limit) = body.remove("max_completion_tokens") {
            body.insert("max_tokens".into(), limit);
        }
        if !is_openai {
            // Some servers refuse what they do not know.
            body.remove("parallel_tool_calls");
        }
        Ok(())
    }))
}
