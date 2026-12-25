//! What a request costs, from the prices of the model library, the metadata and
//! liter-llm's catalog. liter-llm calculates, this module chooses the price.
//!
//! The result is an estimate: discounts, batch prices and other terms of the
//! user's contract are not known here.

use liter_llm::cost::{ModelPricing, PricingSource, PricingTier, usage_cost_with_source};
use liter_llm::{PromptTokensDetails, Usage};
use serde_json::{Map, Value};

use crate::info::ModelInfo;
use crate::library::{CLAUDE_CLI, Library, Model, TOKENS_PER_PRICE};

/// The prices of a model, which liter-llm's cost calculation takes instead of
/// those of its own catalog.
#[derive(Debug, Clone, Default)]
pub struct Price(ModelPricing);

impl PricingSource for Price {
    fn price(&self, _model: &str) -> Option<ModelPricing> {
        Some(self.0.clone())
    }
}

/// The tokens of one request. The cached ones are part of `input`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl From<Tokens> for Usage {
    fn from(tokens: Tokens) -> Self {
        Self {
            prompt_tokens: tokens.input,
            completion_tokens: tokens.output,
            total_tokens: tokens.input + tokens.output,
            prompt_tokens_details: Some(PromptTokensDetails {
                cached_tokens: tokens.cache_read,
                cache_creation_tokens: tokens.cache_write,
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

impl Price {
    /// USD
    pub fn cost(&self, tokens: Tokens) -> Option<f64> {
        // The name does not matter: this source has the price of one model.
        usage_cost_with_source(Some(self), "", &tokens.into())
    }

    /// The same prices for all requests, USD per token.
    fn flat(input: f64, output: f64) -> Self {
        let mut pricing = ModelPricing::default();
        pricing.input_cost_per_token = input;
        pricing.output_cost_per_token = output;
        Self(pricing)
    }

    /// Reads an entry of the LiteLLM database. `None` without both prices.
    fn from_entry(entry: &Map<String, Value>) -> Option<Self> {
        let rate = |key: &str| entry.get(key).and_then(Value::as_f64);
        let mut price = Self::flat(
            rate("input_cost_per_token")?,
            rate("output_cost_per_token")?,
        );
        let pricing = &mut price.0;
        pricing.cache_read_input_token_cost = rate("cache_read_input_token_cost");
        pricing.cache_creation_input_token_cost = rate("cache_creation_input_token_cost");
        pricing.tiers = entry
            .keys()
            .filter_map(|key| {
                let suffix = key.strip_prefix("input_cost_per_token")?;
                let size = suffix.strip_prefix("_above_")?.strip_suffix("k_tokens")?;
                let rate = |key: &str| rate(&format!("{key}{suffix}"));
                let mut tier = PricingTier::default();
                // "Above" excludes the size itself, liter-llm's minimum includes it.
                tier.min_context_tokens = size.parse::<u64>().ok()? * 1000 + 1;
                tier.input_cost_per_token = rate("input_cost_per_token")?;
                tier.output_cost_per_token =
                    rate("output_cost_per_token").unwrap_or(pricing.output_cost_per_token);
                tier.cache_read_input_token_cost = rate("cache_read_input_token_cost");
                tier.cache_creation_input_token_cost = rate("cache_creation_input_token_cost");
                Some(tier)
            })
            .collect();
        Some(price)
    }

    /// The price in liter-llm's built-in catalog, which needs no download.
    fn of_catalog(model: &str) -> Option<Self> {
        let pricing = liter_llm::cost::model_pricing(model)?;
        (pricing.price_known != Some(false)).then(|| Self(pricing.clone()))
    }
}

/// USD per token of input and output in liter-llm's catalog.
pub(crate) fn catalog_rates(model: &str) -> Option<(f64, f64)> {
    let Price(pricing) = Price::of_catalog(model)?;
    Some((pricing.input_cost_per_token, pricing.output_cost_per_token))
}

impl Library {
    /// What the user said about `model`. On a server of the user's own the same
    /// model can have several ids: that of a profile and that of the config with
    /// the same address. What was entered for one of them counts for all.
    /// `base_url`: where the config sends requests of models without a profile.
    pub fn described(&self, model: &str, base_url: Option<&str>) -> Model {
        let own = self.models.get(model).cloned().unwrap_or_default();
        let target = self.server_of(model, base_url);
        if target.is_none() {
            return own;
        }
        self.models
            .iter()
            .filter(|(id, _)| self.server_of(id, base_url) == target)
            .fold(own, |own, (_, other)| own.or(other.clone()))
    }

    /// The address of the user's own server `model` runs on, and its name there.
    fn server_of<'a>(
        &'a self,
        model: &'a str,
        base_url: Option<&'a str>,
    ) -> Option<(&'a str, &'a str)> {
        let (url, name) = match self.profile_of(model) {
            Some((_, profile, name)) => (profile.base_url.as_deref(), name),
            None => match model.split_once('/') {
                Some((CLAUDE_CLI, _)) => return None,
                Some((_, name)) => (base_url, name),
                None => (base_url, model),
            },
        };
        Some((url?.trim_end_matches('/'), name))
    }

    /// The price of `model`, or `None` if it is not known. What the user
    /// entered wins. `base_url`: where the config sends requests of models
    /// without a profile; the provider's prices do not apply there.
    pub fn price(&self, info: &ModelInfo, model: &str, base_url: Option<&str>) -> Option<Price> {
        let (provider, name) = match self.profile_of(model) {
            Some((_, profile, name)) => (Some(&*profile.provider), name),
            None => match model.split_once('/') {
                Some((provider, name)) => (Some(provider), name),
                None => (None, model),
            },
        };
        if provider == Some(CLAUDE_CLI) {
            // Part of the user's subscription.
            return None;
        }
        let known = if self.server_of(model, base_url).is_some() {
            // Only the user can have described a model of this server.
            info.exact(model).and_then(Price::from_entry)
        } else {
            match provider {
                Some(provider) => info
                    .of_provider(provider, name)
                    .and_then(Price::from_entry)
                    .or_else(|| Price::of_catalog(&format!("{provider}/{name}"))),
                None => info
                    .get(name)
                    .and_then(Price::from_entry)
                    .or_else(|| Price::of_catalog(name)),
            }
        };
        let own = self.described(model, base_url);
        if own.input_price.is_none() && own.output_price.is_none() {
            return known;
        }
        let known = known.as_ref().map(|price| &price.0);
        let per_token = |price: f64| price / TOKENS_PER_PRICE;
        Some(Price::flat(
            own.input_price
                .map(per_token)
                .or(known.map(|known| known.input_cost_per_token))?,
            own.output_price
                .map(per_token)
                .or(known.map(|known| known.output_cost_per_token))?,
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

    fn cost(model: &str, base_url: Option<&str>, input: u64, cache_read: u64) -> Option<f64> {
        let tokens = Tokens {
            input,
            output: 1000,
            cache_read,
            cache_write: 0,
        };
        let price = library().price(&info(), model, base_url)?;
        Some((price.cost(tokens)? * 1e9).round() / 1e9)
    }

    #[test]
    fn cached_input_and_long_requests_have_their_own_prices() {
        assert_eq!(cost("openai/gpt-x", None, 1000, 0), Some(0.012));
        assert_eq!(cost("gpt-x", None, 1000, 0), Some(0.012));
        assert_eq!(cost("gpt-x", None, 1000, 400), Some(0.0114));
        assert_eq!(cost("gpt-x", None, 272_000, 0), Some(0.554));
        assert_eq!(cost("gpt-x", None, 300_000, 0), Some(1.21));
    }

    #[test]
    fn the_users_prices_win_and_other_servers_have_none() {
        assert_eq!(cost("work/gpt-x", None, 1000, 400), Some(0.022));
        assert_eq!(cost("lab/llama", None, 1000, 0), Some(0.0));
        assert_eq!(cost("lab/gpt-x", None, 1000, 0), None);
        assert_eq!(cost("openai/gpt-x", Some("http://other/v1"), 1000, 0), None);
        assert_eq!(
            cost("openai/mine", Some("http://other/v1"), 1000, 0),
            Some(0.002)
        );
        for model in ["claude-cli/gpt-x", "groq/gpt-x", "openai/free", "nobody"] {
            assert_eq!(cost(model, None, 1000, 0), None, "{model}");
        }
    }

    #[test]
    fn a_price_counts_for_every_id_of_the_same_model_on_the_same_server() {
        let mut library = library();
        let entry = json!({"input_price": 0.4, "output_price": 0.4});
        let entry: Model = serde_json::from_value(entry).unwrap();
        library.models.insert("lab/Qwen".into(), entry.clone());
        library.models.insert("lemonade/Phi".into(), entry.clone());
        library.models.insert("work/own".into(), entry);
        let priced = |model: &str, url| library.price(&info(), model, url).is_some();
        // The config has the address of the profile `lab`.
        assert!(priced("lemonade/Qwen", Some("http://lab/v1")));
        assert!(priced("lemonade/Qwen", Some("http://lab/v1/")));
        assert!(priced("lab/Phi", Some("http://lab/v1")));
        // Another server, another model, or an account of the provider.
        assert!(!priced("lemonade/Qwen", Some("http://other/v1")));
        assert!(!priced("lemonade/Qwen", None));
        assert!(!priced("lemonade/Gemma", Some("http://lab/v1")));
        assert!(!priced("openai/own", None));
        assert!(!priced("claude-cli/Qwen", Some("http://lab/v1")));
    }

    #[test]
    fn the_catalog_of_liter_llm_fills_gaps_of_the_metadata() {
        let price = |model, url| Library::default().price(&ModelInfo::default(), model, url);
        assert!(price("openai/gpt-4o", None).is_some());
        assert!(price("openai/gpt-4o", Some("http://lab/v1")).is_none());
        let shown = Model::known(&ModelInfo::default(), "openai", "gpt-4o");
        assert!(shown.input_price.is_some() && shown.output_price.is_some());
    }
}
