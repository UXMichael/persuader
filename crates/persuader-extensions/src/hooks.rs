//! The hooks of a manifest: programs that see the tool calls of the agent before
//! or after they run. What they are told and may answer is up to the agent
//! (`src/tools/hooks.rs` of persuader).

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const DEFAULT_TIMEOUT_SECS: u64 = 10;
const MAX_TIMEOUT_SECS: u64 = 600;

/// When a hook runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    BeforeTool,
    AfterTool,
}

impl Event {
    /// The key in the manifest, which the program is told, too.
    pub fn key(self) -> &'static str {
        match self {
            Event::BeforeTool => "before_tool",
            Event::AfterTool => "after_tool",
        }
    }

    /// What such a hook can do, for the user.
    pub fn label(self) -> &'static str {
        match self {
            Event::BeforeTool => "Checks tool calls, can change or stop them",
            Event::AfterTool => "Reads results of tools, can change or withhold them",
        }
    }
}

/// An unknown event is an error, not ignored: the user would rely on a check that
/// never happens.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hooks {
    pub before_tool: Vec<Hook>,
    pub after_tool: Vec<Hook>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    /// Names of tools as in the rules of `approvals`; `*` stands for any characters.
    #[serde(default = "every_tool")]
    pub tools: Vec<String>,
    /// Started without a shell, whose syntax would depend on the system.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Seconds.
    #[serde(default = "default_timeout")]
    pub timeout: u64,
}

fn every_tool() -> Vec<String> {
    vec!["*".to_string()]
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

impl Hooks {
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    pub fn iter(&self) -> impl Iterator<Item = (Event, &Hook)> {
        let before = self
            .before_tool
            .iter()
            .map(|hook| (Event::BeforeTool, hook));
        before.chain(self.after_tool.iter().map(|hook| (Event::AfterTool, hook)))
    }

    pub(crate) fn check(&self) -> Result<()> {
        for (event, hook) in self.iter() {
            let key = event.key();
            if hook.command.trim().is_empty() {
                bail!("a hook in `{key}` has no `command`");
            }
            if hook.tools.is_empty() || hook.tools.iter().any(|tool| tool.trim().is_empty()) {
                bail!("`tools` of a hook in `{key}` must name tools; leave it out for all of them");
            }
            if !(1..=MAX_TIMEOUT_SECS).contains(&hook.timeout) {
                bail!("`timeout` of a hook in `{key}` must be 1 to {MAX_TIMEOUT_SECS} seconds");
            }
        }
        Ok(())
    }
}
