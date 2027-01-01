//! Keeps `config/persuader.conf.schema.json` in sync with the command line
//! options and the shipped config files.
//!
//! The schema is only read by editors, so nothing at runtime notices when it
//! falls behind. These tests check that every option has a schema entry and
//! the other way round, and validate the default and project configs with a
//! small validator for the subset of JSON Schema 2020-12 the schema uses
//! (`$ref`, `type`, `enum`, `properties`, `additionalProperties`, `items`,
//! `required`, `anyOf`).

use crate::cli::args::Args;
use crate::cli::config::llm_config;
use clap::CommandFactory;
use persuader_config::{CONFIG_SCHEMA, DEFAULT_CONFIG, jsonc};
use serde_json::{Map, Value, json};

/// Options that only make sense on the command line.
const CLI_ONLY: [&str; 8] = [
    "add-dir",
    "board",
    "config",
    "default-edit-format",
    "init-config",
    "init-prompts",
    "help",
    "version",
];
/// Top-level schema keys that are not options of their own.
const STRUCTURAL_KEYS: [&str; 10] = [
    "$schema",
    "approvals",
    "file",
    "git",
    "llm",
    "mcp_servers",
    "lsp_servers",
    "profiles",
    "sap_adt",
    "teams",
];

fn schema() -> Value {
    serde_json::from_str(CONFIG_SCHEMA).expect("the schema is plain JSON")
}

fn top_level_properties(schema: &Value) -> &Map<String, Value> {
    schema["properties"].as_object().unwrap()
}

/// Resolves a local `$ref` such as `#/$defs/llm`.
fn resolve<'a>(root: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let pointer = reference.strip_prefix('#').expect("only local references");
            resolve(
                root,
                root.pointer(pointer).expect("reference target exists"),
            )
        }
        None => schema,
    }
}

/// Collects the violations of `value` against `schema` into `errors`.
fn validate(root: &Value, schema: &Value, value: &Value, path: &str, errors: &mut Vec<String>) {
    if schema.get("$ref").is_some() {
        validate(root, resolve(root, schema), value, path, errors);
    }
    if let Some(expected) = schema.get("type") {
        let types: Vec<&str> = match expected {
            Value::String(name) => vec![name.as_str()],
            Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        let matches = |name: &str| match name {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "number" => value.is_number(),
            "integer" => value.is_i64() || value.is_u64(),
            "null" => value.is_null(),
            _ => false,
        };
        if !types.iter().any(|name| matches(name)) {
            errors.push(format!("{path}: expected {expected}, got {value}"));
            return;
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        errors.push(format!("{path}: {value} is not one of {allowed:?}"));
    }
    if let Some(alternatives) = schema.get("anyOf").and_then(Value::as_array) {
        let any = alternatives.iter().any(|alternative| {
            let mut sub = Vec::new();
            validate(root, alternative, value, path, &mut sub);
            sub.is_empty()
        });
        if !any {
            errors.push(format!("{path}: matches none of the anyOf alternatives"));
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for key in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(key) {
                    errors.push(format!("{path}: missing required key {key}"));
                }
            }
        }
        let properties = schema.get("properties").and_then(Value::as_object);
        for (key, item) in object {
            let item_path = format!("{path}.{key}");
            match (
                properties.and_then(|p| p.get(key)),
                schema.get("additionalProperties"),
            ) {
                (Some(property), _) => validate(root, property, item, &item_path, errors),
                (None, Some(Value::Bool(false))) => {
                    errors.push(format!("{item_path}: unknown key"));
                }
                (None, Some(additional)) if additional.is_object() => {
                    validate(root, additional, item, &item_path, errors);
                }
                _ => {}
            }
        }
    }
    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (index, item) in array.iter().enumerate() {
            validate(root, items, item, &format!("{path}[{index}]"), errors);
        }
    }
}

fn violations(config: &Value) -> Vec<String> {
    let schema = schema();
    let mut errors = Vec::new();
    validate(&schema, &schema, config, "config", &mut errors);
    errors
}

#[test]
fn schema_uses_draft_2020_12_and_describes_every_key() {
    let schema = schema();
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    let mut undescribed = Vec::new();
    let mut check = |path: String, property: &Value| {
        if resolve(&schema, property).get("description").is_none()
            && property.get("description").is_none()
        {
            undescribed.push(path);
        }
    };
    for (key, property) in top_level_properties(&schema) {
        check(key.clone(), property);
    }
    for section in [
        "llm",
        "sap_adt",
        "mcp_server",
        "lsp_server",
        "team_lead",
        "team_agent",
        "profile",
    ] {
        for (key, property) in schema["$defs"][section]["properties"].as_object().unwrap() {
            check(format!("{section}.{key}"), property);
        }
    }
    // The fields of this object are explained in its description.
    undescribed.retain(|path| !path.starts_with("llm.bedrock"));
    assert!(
        undescribed.is_empty(),
        "keys without a description: {undescribed:?}"
    );
}

#[test]
fn every_command_line_option_is_in_the_schema() {
    let schema = schema();
    let properties = top_level_properties(&schema);
    let sap_adt = schema["$defs"]["sap_adt"]["properties"]
        .as_object()
        .unwrap();
    let mut missing = Vec::new();
    for argument in Args::command().get_arguments() {
        let Some(long) = argument.get_long() else {
            assert!(
                properties.contains_key("file"),
                "positional files need `file`"
            );
            continue;
        };
        if CLI_ONLY.contains(&long) {
            continue;
        }
        if long == "sap-adt-password" {
            assert!(
                !sap_adt.contains_key("password"),
                "the SAP password must only come from the environment"
            );
            continue;
        }
        let found = match long.strip_prefix("sap-adt") {
            Some("") => sap_adt.contains_key("enabled"),
            Some(rest) => sap_adt.contains_key(&rest.trim_start_matches('-').replace('-', "_")),
            None => properties.contains_key(long),
        };
        if !found {
            missing.push(long.to_string());
        }
    }
    assert!(
        missing.is_empty(),
        "options missing in the schema: {missing:?}"
    );
}

#[test]
fn every_schema_key_is_an_option() {
    let schema = schema();
    let command = Args::command();
    let stale: Vec<&String> = top_level_properties(&schema)
        .keys()
        .filter(|key| !STRUCTURAL_KEYS.contains(&key.as_str()))
        .filter(|key| {
            !command
                .get_arguments()
                .any(|argument| argument.get_long() == Some(key.as_str()))
        })
        .collect();
    assert!(stale.is_empty(), "schema keys without an option: {stale:?}");
}

#[test]
fn shipped_config_matches_the_schema() {
    // The project's own `.persuader.conf.json` is local to the author's machine and no longer
    // in the repository, so only the default config is checked.
    let config = jsonc::parse(DEFAULT_CONFIG).unwrap();
    assert_eq!(violations(&config), Vec::<String>::new(), "default config");
}

#[test]
fn the_validator_reports_unknown_keys_and_wrong_types() {
    let errors = violations(&json!({
        "map_tokens": 100,
        "stream": "yes",
        "chat-mode": "chat",
        "llm": { "timeout_secs": "soon" },
        "sap_adt": { "password": "secret" },
        "mcp_servers": { "fs": { "args": ["x"] } },
    }));
    for expected in [
        "config.map_tokens: unknown key",
        "config.stream: expected",
        "config.chat-mode: \"chat\" is not one of",
        "config.llm.timeout_secs: expected",
        "config.sap_adt.password: unknown key",
        "config.mcp_servers.fs: matches none",
    ] {
        assert!(
            errors.iter().any(|error| error.starts_with(expected)),
            "{expected} not in {errors:#?}"
        );
    }
    assert!(
        violations(&json!({ "sap_adt": { "enabled": true }, "file": "src/main.rs" })).is_empty()
    );
    let team = json!({ "team": {
        "enabled": true,
        "lead": { "prompt": "Coordinate.", "model": "sonnet" },
        "agents": { "reviewer": { "prompt": "Review.", "mode": "ask", "llm": { "base_url": "http://x" } } },
    }});
    assert_eq!(violations(&team), Vec::<String>::new());
    let errors = violations(&json!({ "team": {
        "lead": { "model": "sonnet" },
        "agents": { "reviewer": { "prompt": "Review.", "mode": "architect" } },
    }}));
    assert!(
        errors.iter().any(|error| error.contains("prompt")),
        "{errors:#?}"
    );
    assert!(
        errors.iter().any(|error| error.contains("architect")),
        "{errors:#?}"
    );
}

#[test]
fn a_profile_that_matches_the_schema_can_be_read() {
    let config = json!({
        "agent-profile": "reviewer",
        "profiles": { "reviewer": {
            "description": "Reviews changes",
            "prompt": "Review.",
            "model": "opus",
            "mode": "ask",
            "subagent": true,
            "knowledge": ["sap", "Öl & Gas"],
            "approvals": { "tools": { "*": "never", "read_file": "always" }, "allow_commands": ["git diff *"] },
        }},
    });
    assert_eq!(violations(&config), Vec::<String>::new());
    let known = schema()["$defs"]["profile"]["properties"]
        .as_object()
        .unwrap()
        .len();
    assert_eq!(
        known,
        config["profiles"]["reviewer"].as_object().unwrap().len()
    );
    let mut profiles = crate::profiles::Profiles::default();
    assert!(profiles.add(&config["profiles"], true).unwrap().is_empty());
}

#[test]
fn the_schema_and_the_program_refuse_the_same_knowledge_areas() {
    use crate::context::areas::check_area;
    let schema = schema();
    let pattern = schema["$defs"]["knowledge"]["items"]["pattern"]
        .as_str()
        .unwrap();
    let pattern = regex::Regex::new(pattern).unwrap();
    for name in [
        "sap",
        "v1.2",
        "a",
        "Öl & Gas",
        "",
        " ",
        ".",
        "..",
        "a/b",
        "a\\b",
        "C:",
        "a.",
        " a",
    ] {
        let valid = check_area(name, "knowledge").is_ok();
        assert_eq!(pattern.is_match(name), valid, "`{name}`");
    }
}

#[test]
fn the_schema_key_is_not_reported_as_unknown() {
    let config = json!({ "$schema": "./config/persuader.conf.schema.json", "map-tokens": 5 });
    let matches = Args::command().try_get_matches_from(["persuader"]).unwrap();
    let (tokens, unknown) = super::config_to_args(&config, &matches);
    assert!(unknown.is_empty(), "{unknown:?}");
    assert_eq!(tokens, ["--map-tokens", "5"]);
}

#[test]
fn the_schema_lists_the_tools_that_can_ask_with_what_they_do_by_default() {
    use crate::tools::approvals::Approvals;
    let schema = schema();
    let section = &schema["$defs"]["approvals"];
    let tools = section["properties"]["tools"]["properties"]
        .as_object()
        .unwrap();
    let mut listed: Vec<&str> = tools.keys().map(String::as_str).collect();
    listed.sort_unstable();
    let mut expected: Vec<&str> = crate::tools::builtin::all()
        .iter()
        .map(|tool| tool.name())
        // These only read persuader's own state, or change the board that the user has
        // given to the team.
        .filter(|name| {
            !["skill", "semantic_search", "read_offloaded_context"].contains(name)
                && !name.starts_with("board_")
                && !name.starts_with("lsp_")
                && !name.starts_with("memory_")
        })
        .chain([crate::context::memory::WRITE_TOOL])
        .collect();
    expected.sort_unstable();
    assert_eq!(listed, expected);
    // Every value the schema offers is accepted.
    for (name, tool) in tools {
        for rule in resolve(&schema, tool)["enum"].as_array().unwrap() {
            let section = json!({"tools": {name: rule}});
            assert!(
                Approvals::default().add(&section, true).is_ok(),
                "{section}"
            );
        }
    }
    assert_eq!(
        violations(&json!({"approvals": {"tools": {"run_command": "always", "idea/*": "never"}}}))
            .len(),
        1
    );
}

#[test]
fn the_llm_settings_and_their_schema_have_the_same_keys() {
    let schema = schema();
    let filled = json!({
        "model": "openai/gpt-5", "api_key": "key", "base_url": "http://a/v1", "model_hint": "openai",
        "timeout_secs": 1, "connect_timeout_secs": 1, "max_retries": 0, "max_response_bytes": 1,
        "blocked_networks": ["10.0.0.0/8"], "temperature": 0.5, "max_tokens": 1, "load_env": false,
        "headers": {"a": "b"},
        "providers": [{"name": "a", "base_url": "http://a/v1", "auth_header": "x-key",
            "model_prefixes": ["a/"]}],
        "bedrock": {"region": "a", "cross_region_prefix": "a", "access_key_id": "a",
            "secret_access_key": "a", "session_token": "a"},
    });
    let config = llm_config(&json!({ "llm": filled })).unwrap();
    // Nothing is lost on the way.
    assert_eq!(serde_json::to_value(&config).unwrap(), filled);
    let mut errors = Vec::new();
    let section = &schema["$defs"]["llm"];
    validate(&schema, section, &filled, "llm", &mut errors);
    assert!(errors.is_empty(), "{errors:?}");
    let properties = section["properties"].as_object().unwrap();
    let missing: Vec<_> = properties
        .iter()
        .filter(|(key, property)| {
            property.get("deprecated").is_none()
                && *key != "extra_headers"
                && filled.get(key).is_none()
        })
        .map(|(key, _)| key)
        .collect();
    assert!(missing.is_empty(), "keys without an effect: {missing:?}");
}
