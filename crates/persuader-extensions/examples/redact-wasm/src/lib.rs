//! Replaces keys in the results of tools, as an example of a hook that is a WebAssembly component.

use regex_lite::Regex;
use serde_json::{Value, json};

wit_bindgen::generate!({ path: "../../wit", world: "hook" });

struct Redact;

impl exports::persuader::hook::handler::Guest for Redact {
    fn handle(input: String) -> Result<String, String> {
        let input: Value = serde_json::from_str(&input).map_err(|error| error.to_string())?;
        let result = input["result"].as_str().ok_or("there is no `result`")?;
        let keys =
            Regex::new(r"\b(?:AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{36,}|sk-[A-Za-z0-9_-]{20,})")
                .map_err(|error| error.to_string())?;
        let text = keys.replace_all(result, "[redacted]");
        if text == result {
            // All is well.
            return Ok(String::new());
        }
        Ok(json!({ "result": text }).to_string())
    }
}

export!(Redact);
