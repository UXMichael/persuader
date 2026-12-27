//! The hooks of a manifest: programs or WebAssembly components that see the tool calls of the agent before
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
    /// Started without a shell, whose syntax would depend on the system. Empty with `wasm`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// Instead of `command`: a WebAssembly component in the folder of the extension, which has no access
    /// to files, programs or the network (`wit/hook.wit`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm: Option<String>,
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

    /// Whether one of them starts a program, which can do everything the user can.
    pub fn start_programs(&self) -> bool {
        self.iter().any(|(_, hook)| hook.wasm.is_none())
    }

    pub(crate) fn check(&self) -> Result<()> {
        for (event, hook) in self.iter() {
            let key = event.key();
            match (hook.command.trim().is_empty(), &hook.wasm) {
                (true, None) => bail!("a hook in `{key}` has neither `command` nor `wasm`"),
                (false, Some(_)) => bail!("a hook in `{key}` has both `command` and `wasm`"),
                (true, Some(_)) if !hook.args.is_empty() || !hook.env.is_empty() => {
                    bail!("a hook in `{key}` with `wasm` can have neither `args` nor `env`")
                }
                _ => {}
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
