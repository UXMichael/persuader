//! ACP session config options: the chat mode and the model of a session.
//!
//! The mode is offered here in addition to the session modes, because clients
//! that know config options show only these. The model holds for the session;
//! the config stays as it is.

use serde_json::{Value, json};

use super::rpc::RpcError;
use super::{MODES, SessionFactory};
use crate::coders::Coder;

/// The complete options with their current values.
///
/// Offered are the session's model, the configured one and those the user
/// entered in the model library. [`set`] takes other models, too: the servers
/// have more than fit into a list, and the desktop app asks them itself.
pub fn state(coder: &Coder, default_model: &str, factory: &dyn SessionFactory) -> Value {
    let mut models = vec![coder.model.name.clone(), default_model.to_string()];
    models.extend(factory.library().models.into_keys());
    let mut offered: Vec<Value> = Vec::new();
    for model in models {
        let option = json!({"value": model, "name": model});
        if !offered.contains(&option) {
            offered.push(option);
        }
    }
    let modes: Vec<Value> = MODES
        .iter()
        .map(|(id, name, description)| json!({"value": id, "name": name, "description": description}))
        .collect();
    json!([
        {
            "id": "mode",
            "name": "Mode",
            "category": "mode",
            "type": "select",
            "currentValue": coder.chat_mode,
            "options": modes,
        },
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": coder.model.name,
            "options": offered,
        },
    ])
}

/// Handles `session/set_config_option`.
pub async fn set(
    coder: &mut Coder,
    params: &Value,
    factory: &dyn SessionFactory,
) -> Result<(), RpcError> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or("").trim();
    let value = text("value");
    match text("configId") {
        "mode" if MODES.iter().any(|(id, _, _)| *id == value) => {
            coder.chat_mode = value.to_string();
            Ok(())
        }
        "model" if !value.is_empty() => {
            factory.switch_model(coder, value).await;
            Ok(())
        }
        "mode" | "model" => Err(RpcError::invalid_params(format!(
            "`{value}` cannot be chosen"
        ))),
        id => Err(RpcError::invalid_params(format!("unknown option `{id}`"))),
    }
}
