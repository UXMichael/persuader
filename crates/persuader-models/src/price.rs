//! What a request costs, from the prices of the model library and the metadata.
//!
//! The result is an estimate: discounts, batch prices and other terms of the
//! user's contract are not known here.

use serde_json::{Map, Value};

use crate::info::ModelInfo;
use crate::library::{CLAUDE_CLI, Library, TOKENS_PER_PRICE};

/// USD per token.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Rates {
    input: f64,
    output: f64,
    /// Input tokens the provider had in its cache, or wrote to it.
    cache_read: f64,
    cache_write: f64,
}

/// The prices of a model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Price {
    base: Rates,
    /// Other rates for requests with more input tokens, largest size first.
    long: Vec<(u64, Rates)>,
}

/// The tokens of one request. The cached ones are part of `input`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Price {
    /// USD
    pub fn cost(&self, tokens: Tokens) -> f64 {
        let long = self.long.iter().find(|(size, _)| tokens.input > *size);
        let rates = long.map_or(&self.base, |(_, rates)| rates);
        let cached = tokens.cache_read + tokens.cache_write;
        tokens.input.saturating_sub(cached) as f64 * rates.input
            + tokens.cache_read as f64 * rates.cache_read
            + tokens.cache_write as f64 * rates.cache_write
            + tokens.output as f64 * rates.output
    }

    /// The same prices for all requests, USD per million tokens.
    fn flat(input: f64, output: f64) -> Self {
        let input = input / TOKENS_PER_PRICE;
        Self {
            base: Rates {
                input,
                output: output / TOKENS_PER_PRICE,
                cache_read: input,
                cache_write: input,
            },
            long: Vec::new(),
        }
    }

    /// Reads an entry of the LiteLLM database. `None` without both prices.
    fn from_entry(entry: &Map<String, Value>) -> Option<Self> {
        let rates = |suffix: &str, base: Option<&Rates>| {
            let rate = |key: &str| entry.get(&format!("{key}{suffix}")).and_then(Value::as_f64);
            let input = rate("input_cost_per_token").or(base.map(|base| base.input))?;
            Some(Rates {
                input,
                output: rate("output_cost_per_token").or(base.map(|base| base.output))?,
                cache_read: rate("cache_read_input_token_cost").unwrap_or(input),
                cache_write: rate("cache_creation_input_token_cost").unwrap_or(input),
            })
        };
        let base = rates("", None)?;
        let mut long: Vec<(u64, Rates)> = entry
            .keys()
            .filter_map(|key| {
                let suffix = key.strip_prefix("input_cost_per_token")?;
                let size = suffix.strip_prefix("_above_")?.strip_suffix("k_tokens")?;
                Some((
                    size.parse::<u64>().ok()? * 1000,
                    rates(suffix, Some(&base))?,
                ))
            })
            .collect();
        long.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
        Some(Self { base, long })
    }
}

impl Library {
    /// The price of `model`, or `None` if it is not known. What the user
    /// entered wins. `own_server`: the config sends requests of models without
    /// a profile to an address of its own, where the provider's prices do not
    /// apply.
    pub fn price(&self, info: &ModelInfo, model: &str, own_server: bool) -> Option<Price> {
        let (provider, name, own_server) = match self.profile_of(model) {
            Some((_, profile, name)) => {
                (Some(&*profile.provider), name, profile.base_url.is_some())
            }
            None => match model.split_once('/') {
                Some((provider, name)) => (Some(provider), name, own_server),
                None => (None, model, own_server),
            },
        };
        if provider == Some(CLAUDE_CLI) {
            // Part of the user's subscription.
            return None;
        }
        let entry = if own_server {
            // Only the user can have described a model of this server.
            info.exact(model)
        } else {
            match provider {
                Some(provider) => info.of_provider(provider, name),
                None => info.get(name),
            }
        };
        let known = entry.and_then(Price::from_entry);
        let own = self.models.get(model);
        let (input, output) = own.map_or((None, None), |own| (own.input_price, own.output_price));
        if input.is_none() && output.is_none() {
            return known;
        }
        let per_million = |rate: fn(&Rates) -> f64| {
            let known = known.as_ref()?;
            Some(rate(&known.base) * TOKENS_PER_PRICE)
        };
        Some(Price::flat(
            input.or_else(|| per_million(|rates| rates.input))?,
            output.or_else(|| per_million(|rates| rates.output))?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn info() -> ModelInfo {
        ModelInfo::from_value(json!({
            "gpt-x": {"litellm_provider": "openai", "input_cost_per_token": 2e-6,
                "output_cost_per_token": 1e-5, "cache_read_input_token_cost": 5e-7,
                "input_cost_per_token_batches": 1e-6,
                "input_cost_per_token_above_272k_tokens": 4e-6},
            "openai/mine": {"input_cost_per_token": 1e-6, "output_cost_per_token": 1e-6},
            "free": {"litellm_provider": "openai", "input_cost_per_token": 1e-6},
        }))
        .unwrap()
    }

    fn library() -> Library {
        serde_json::from_value(json!({
            "profiles": {
                "work": {"provider": "openai"},
                "lab": {"provider": "openai", "base_url": "http://lab/v1"},
            },
            "models": {
                "lab/llama": {"input_price": 0.0, "output_price": 0.0},
                "work/gpt-x": {"output_price": 20.0},
            },
        }))
        .unwrap()
    }

    fn cost(model: &str, own_server: bool, input: u64, cache_read: u64) -> Option<f64> {
        let tokens = Tokens {
            input,
            output: 1000,
            cache_read,
            cache_write: 0,
        };
        let price = library().price(&info(), model, own_server)?;
        Some((price.cost(tokens) * 1e9).round() / 1e9)
    }

    #[test]
    fn cached_input_and_long_requests_have_their_own_prices() {
        assert_eq!(cost("openai/gpt-x", false, 1000, 0), Some(0.012));
        assert_eq!(cost("gpt-x", false, 1000, 0), Some(0.012));
        assert_eq!(cost("gpt-x", false, 1000, 400), Some(0.0114));
        assert_eq!(cost("gpt-x", false, 272_000, 0), Some(0.554));
        assert_eq!(cost("gpt-x", false, 300_000, 0), Some(1.21));
    }

    #[test]
    fn the_users_prices_win_and_other_servers_have_none() {
        assert_eq!(cost("work/gpt-x", false, 1000, 400), Some(0.022));
        assert_eq!(cost("lab/llama", false, 1000, 0), Some(0.0));
        assert_eq!(cost("lab/gpt-x", false, 1000, 0), None);
        assert_eq!(cost("openai/gpt-x", true, 1000, 0), None);
        assert_eq!(cost("openai/mine", true, 1000, 0), Some(0.002));
        for model in ["claude-cli/gpt-x", "groq/gpt-x", "openai/free", "nobody"] {
            assert_eq!(cost(model, false, 1000, 0), None, "{model}");
        }
    }
}
