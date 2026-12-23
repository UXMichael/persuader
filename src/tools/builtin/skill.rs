//! `skill` loads one of Claude's skills ([`crate::context::skills`]) or a
//! supporting file of it. Reading is all it does: nothing in a skill is run.

use super::BuiltinTool;
use crate::context::skills::SKILL_TOOL;
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use async_trait::async_trait;

pub struct LoadSkill;

#[async_trait]
impl BuiltinTool for LoadSkill {
    fn name(&self) -> &'static str {
        SKILL_TOOL
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SKILL_TOOL.to_string(),
            description: Some(
                "Load the instructions of a skill (listed in the system prompt) before you work on a task it is made for, or read one of the skill's files."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Skill name from the list"},
                    "arguments": {"type": "string", "description": "Arguments for the skill, if it takes any"},
                    "file": {"type": "string", "description": "Read this file of the skill instead, as a path relative to the skill, e.g. `reference.md`"}
                },
                "required": ["name"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context
            .skills
            .is_some_and(|store| store.skills().iter().any(|skill| skill.for_model))
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let Some(store) = context.skills else {
            return "Error: skills are disabled".to_string();
        };
        let args: serde_json::Value = match serde_json::from_str(args_json) {
            Ok(args) => args,
            Err(error) => return format!("Error: invalid arguments: {error}"),
        };
        let text = |key: &str| args.get(key).and_then(|value| value.as_str());
        let Some(name) = text("name") else {
            return "Error: missing `name`".to_string();
        };
        match store.load(name, text("arguments").unwrap_or(""), text("file")) {
            Ok(text) => text,
            Err(error) => format!("Error: {error:#}"),
        }
    }
}
