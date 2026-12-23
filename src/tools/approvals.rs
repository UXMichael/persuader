//! The user's rules about tool calls: the `approvals` section of the config.
//!
//! ```json
//! "approvals": {
//!     "tools": { "edit_file": "always", "fetch_url docs.rs": "always", "idea/*": "never" },
//!     "allow_commands": ["cargo test *"],
//!     "deny_commands": ["git push *"]
//! }
//! ```
//!
//! Without a rule a tool asks as it always did ([`super::builtin::Approval`]).
//! The most specific rule of the last config that has one decides. Three
//! things are never left to a general rule:
//!
//! - Commands run without a question only when an `allow_commands` pattern
//!   covers every part of them; `"run_command": "always"` is refused.
//! - Private files and files that steer persuader ask in spite of `always`.
//! - The config of a project may come from someone else (or from the model,
//!   which can edit it), so it can only make the rules stricter.

use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::LazyLock;

use super::builtin::command::COMMAND_TOOL;

/// What happens when the model calls a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rule {
    /// Runs without a question.
    Always,
    /// Asks, also with `--yes-always` and in brave mode. For `run_command`
    /// this is no change: `allow_commands` still applies.
    Ask,
    /// The model is not offered the tool, and a call is refused.
    Never,
}

impl Rule {
    fn strictness(self) -> u8 {
        match self {
            Rule::Always => 0,
            Rule::Ask => 1,
            Rule::Never => 2,
        }
    }
}

/// What the rules say about a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandRule {
    Allowed,
    Ask,
    /// Refused because of this pattern.
    Denied(String),
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Section {
    tools: BTreeMap<String, Rule>,
    allow_commands: Vec<String>,
    deny_commands: Vec<String>,
}

#[derive(Debug, Clone)]
struct Layer {
    section: Section,
    trusted: bool,
}

/// The rules of all config files, in the order the files are read. More
/// layers, such as those of an agent profile, can be added on top.
#[derive(Debug, Clone, Default)]
pub struct Approvals {
    layers: Vec<Layer>,
}

impl Approvals {
    /// Adds an `approvals` section on top of the others. One that is not
    /// `trusted` can only make the rules stricter; returns what was ignored
    /// for that reason.
    pub fn add(&mut self, section: &Value, trusted: bool) -> Result<Vec<String>> {
        let mut section: Section =
            serde_json::from_value(section.clone()).context("could not read the rules")?;
        if section.tools.get(COMMAND_TOOL) == Some(&Rule::Always) {
            bail!(
                "`tools.{COMMAND_TOOL}` cannot be `always`; list the commands that may run in `allow_commands`"
            );
        }
        for pattern in &section.allow_commands {
            // `*` or `* --help` would cover any program.
            if matches!(pattern.trim_start().chars().next(), None | Some('*')) {
                bail!("`{pattern}` in `allow_commands` has to start with the name of a program");
            }
        }
        if section.deny_commands.iter().any(|it| it.trim().is_empty()) {
            bail!("`deny_commands` has an empty pattern");
        }
        let mut ignored = Vec::new();
        if !trusted {
            section.tools.retain(|tool, rule| {
                let keep = *rule != Rule::Always;
                if !keep {
                    ignored.push(format!("`{tool}`: `always`"));
                }
                keep
            });
            if !section.allow_commands.is_empty() {
                section.allow_commands.clear();
                ignored.push("`allow_commands`".to_string());
            }
        }
        self.layers.push(Layer { section, trusted });
        Ok(ignored)
    }

    /// The rule for a call. `name` is the tool (`server/tool` for MCP tools)
    /// and `label` the call with what it is about, e.g. `fetch_url docs.rs`.
    pub fn rule(&self, name: &str, label: &str) -> Option<Rule> {
        let mut own = None;
        let mut project: Option<Rule> = None;
        for layer in &self.layers {
            let found = layer
                .section
                .tools
                .iter()
                .filter(|(pattern, _)| glob(pattern, name) || glob(pattern, label))
                .max_by_key(|(pattern, rule)| {
                    let literal = pattern.chars().filter(|char| *char != '*').count();
                    (literal, !pattern.contains('*'), rule.strictness())
                })
                .map(|(_, rule)| *rule);
            match found {
                Some(rule) if layer.trusted => own = Some(rule),
                Some(rule) => project = stricter(project, Some(rule)),
                None => {}
            }
        }
        stricter(own, project)
    }

    /// Whether the model is not offered the tool at all.
    pub fn hides(&self, name: &str) -> bool {
        self.rule(name, name) == Some(Rule::Never)
    }

    /// Whether `command` may run.
    pub fn command(&self, command: &str) -> CommandRule {
        let sections = || self.layers.iter().map(|layer| &layer.section);
        let parts = denied_forms(command);
        for pattern in sections().flat_map(|section| &section.deny_commands) {
            let wanted = pattern.to_lowercase();
            if parts.iter().any(|part| covers(&wanted, part)) {
                return CommandRule::Denied(pattern.clone());
            }
        }
        let allowed: Vec<&String> = sections()
            .flat_map(|section| &section.allow_commands)
            .collect();
        let covered = simple_parts(command).is_some_and(|parts| {
            parts
                .iter()
                .all(|part| allowed.iter().any(|pattern| covers(pattern, part)))
        });
        if covered {
            CommandRule::Allowed
        } else {
            CommandRule::Ask
        }
    }
}

/// The patterns that would let `command` run without a question, for the user
/// to add; none when no pattern can.
pub fn patterns_for(command: &str) -> Vec<String> {
    simple_parts(command)
        .filter(|parts| parts.iter().all(|part| !part.contains('*')))
        .unwrap_or_default()
}

fn stricter(a: Option<Rule>, b: Option<Rule>) -> Option<Rule> {
    a.into_iter().chain(b).max_by_key(|rule| rule.strictness())
}

/// Whether `pattern` matches the whole `text`; `*` stands for any characters.
pub(super) fn glob(pattern: &str, text: &str) -> bool {
    let mut pieces = pattern.split('*');
    let first = pieces.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut pieces: Vec<&str> = pieces.collect();
    let Some(last) = pieces.pop() else {
        return rest.is_empty();
    };
    for piece in pieces {
        match rest.find(piece) {
            Some(at) => rest = &rest[at + piece.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Like [`glob`] with single spaces; `cargo test *` also covers `cargo test`.
fn covers(pattern: &str, command: &str) -> bool {
    let pattern = single_spaces(pattern);
    glob(&pattern, command)
        || pattern
            .strip_suffix(" *")
            .is_some_and(|pattern| glob(pattern, command))
}

fn single_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The commands that `;`, `&&`, `||`, `|`, `&` or a new line separate, or
/// `None` when the line does more than call programs with plain arguments: a
/// variable, a nested command, a block or a redirect could do anything, in
/// bash as well as in PowerShell.
///
/// It also separates inside of quotes. Such a piece rarely matches a pattern,
/// so the user is asked once too often, but never too rarely.
fn simple_parts(command: &str) -> Option<Vec<String>> {
    // Sends errors to the output, which is read anyway.
    static MERGED_OUTPUT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r" 2>&1(\s|\||;|$)").expect("valid regex"));
    let command = MERGED_OUTPUT.replace_all(command, " $1");
    let risky = |char: char| {
        "`$<>(){}#%^@".contains(char)
            || (char.is_control() && !matches!(char, '\n' | '\r' | '\t'))
            // PowerShell reads typographic quotes like plain ones.
            || ('\u{2000}'..='\u{206f}').contains(&char)
    };
    if command.contains(risky) {
        return None;
    }
    let parts: Vec<String> = command
        .split([';', '&', '|', '\n', '\r'])
        .map(single_spaces)
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then_some(parts)
}

/// The parts of a command as `deny_commands` sees them: also those in
/// substitutions and blocks, in lower case, without quotes, without the folder
/// of the program and without what only starts another program. This stops
/// mistakes, not a determined attacker, who can always hide a command.
fn denied_forms(command: &str) -> Vec<String> {
    command
        .to_lowercase()
        .split([
            ';', '&', '|', '\n', '\r', '(', ')', '{', '}', '`', '<', '>', '$',
        ])
        .filter_map(|part| {
            let part = part.replace(['"', '\''], "");
            let mut words = part.split_whitespace().skip_while(|word| {
                matches!(
                    *word,
                    "sudo" | "env" | "command" | "exec" | "nohup" | "time"
                ) || (word.contains('=') && !word.starts_with('-'))
            });
            let program = words.next()?;
            let program = program.rsplit(['/', '\\']).next().unwrap_or(program);
            let program = program.strip_suffix(".exe").unwrap_or(program);
            Some(
                std::iter::once(program)
                    .chain(words)
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn approvals(layers: &[(Value, bool)]) -> Approvals {
        let mut approvals = Approvals::default();
        for (section, trusted) in layers {
            approvals.add(section, *trusted).unwrap();
        }
        approvals
    }

    #[test]
    fn the_most_specific_rule_decides() {
        let rules = approvals(&[(
            json!({"tools": {
                "*": "ask",
                "idea/*": "always",
                "idea/run_*": "never",
                "fetch_url": "ask",
                "fetch_url *.rust-lang.org": "always",
            }}),
            true,
        )]);
        let rule = |name: &str, label: &str| rules.rule(name, label);
        assert_eq!(rule("edit_file", "edit_file a.rs"), Some(Rule::Ask));
        assert_eq!(rule("idea/find", "idea/find"), Some(Rule::Always));
        assert_eq!(rule("idea/run_test", "idea/run_test"), Some(Rule::Never));
        assert_eq!(
            rule("fetch_url", "fetch_url doc.rust-lang.org"),
            Some(Rule::Always)
        );
        assert_eq!(rule("fetch_url", "fetch_url evil.org"), Some(Rule::Ask));
        assert!(rules.hides("idea/run_test") && !rules.hides("fetch_url"));
        assert_eq!(Approvals::default().rule("edit_file", "edit_file"), None);
    }

    #[test]
    fn a_project_can_only_make_the_rules_stricter() {
        let user = json!({
            "tools": {"edit_file": "always", "fetch_url": "never"},
            "allow_commands": ["cargo test *"],
            "deny_commands": ["git push *"],
        });
        let project = json!({
            "tools": {"edit_file": "ask", "fetch_url": "ask", "write_file": "always"},
            "allow_commands": ["rm *"],
            "deny_commands": ["cargo test --release"],
        });
        let mut rules = approvals(&[(user, true)]);
        let ignored = rules.add(&project, false).unwrap();
        assert_eq!(ignored, ["`write_file`: `always`", "`allow_commands`"]);
        assert_eq!(rules.rule("edit_file", "edit_file"), Some(Rule::Ask));
        assert_eq!(rules.rule("fetch_url", "fetch_url"), Some(Rule::Never));
        assert_eq!(rules.rule("write_file", "write_file"), None);
        assert_eq!(rules.command("cargo test"), CommandRule::Allowed);
        assert_eq!(rules.command("rm a"), CommandRule::Ask);
        for command in ["cargo test --release", "git push origin"] {
            assert!(matches!(rules.command(command), CommandRule::Denied(_)));
        }
        // Also when the user's own rule is read later.
        rules
            .add(&json!({"tools": {"fetch_url": "always"}}), true)
            .unwrap();
        assert_eq!(rules.rule("fetch_url", "fetch_url"), Some(Rule::Ask));
    }

    #[test]
    fn mistakes_are_reported() {
        for section in [
            json!({"tools": {"run_command": "always"}}),
            json!({"tools": {"edit_file": "allways"}}),
            json!({"allow_commands": ["*"]}),
            json!({"deny_commands": [" "]}),
            json!({"alow_commands": []}),
        ] {
            assert!(
                Approvals::default().add(&section, true).is_err(),
                "{section}"
            );
        }
    }

    #[test]
    fn every_part_of_an_allowed_command_needs_a_pattern() {
        let rules = approvals(&[(
            json!({"allow_commands": ["cargo test *", "git status", "grep *", "cd *"]}),
            true,
        )]);
        for command in [
            "cargo test",
            "cargo  test -p x",
            "cd crates && cargo test 2>&1 | grep \"FAILED\"",
            "git status\ncargo test",
            "cargo test -- 'a;grep b'",
        ] {
            assert_eq!(rules.command(command), CommandRule::Allowed, "{command}");
        }
        for command in [
            "",
            "cargo testx",
            "git status --short",
            "cargo test; rm -rf .",
            "cargo test & rm -rf .",
            "cargo test\nrm -rf .",
            "cargo test\r\nrm -rf .",
            "cargo test | sh",
            "cargo test $(rm -rf .)",
            "cargo test `rm -rf .`",
            "cargo test > Cargo.toml",
            "cargo test 2>&1x",
            "cargo test $HOME",
            "cargo test <(rm x)",
            "PATH=. cargo test",
            "./cargo test",
            "cargo test \u{201d}; rm",
        ] {
            assert_eq!(rules.command(command), CommandRule::Ask, "{command:?}");
        }
    }

    #[test]
    fn suggested_patterns_allow_the_command() {
        let command = "cd a && cargo  test 2>&1";
        let patterns = patterns_for(command);
        assert_eq!(patterns, ["cd a", "cargo test"]);
        let rules = approvals(&[(json!({"allow_commands": patterns}), true)]);
        assert_eq!(rules.command(command), CommandRule::Allowed);
        for command in ["echo $HOME", "ls *.rs", ""] {
            assert!(patterns_for(command).is_empty(), "{command}");
        }
    }

    #[test]
    fn denied_commands_are_found_in_every_part() {
        let rules = approvals(&[(
            json!({
                "tools": {"run_command": "ask"},
                "allow_commands": ["git *"],
                "deny_commands": ["git push *", "rm -rf *"],
            }),
            true,
        )]);
        for command in [
            "git push",
            "cd a && git push --force",
            "echo $(git push)",
            "sudo GIT_TRACE=1 /usr/bin/git 'push' x",
            "C:\\Git\\GIT.exe push",
            "RM  -rf /",
        ] {
            let result = rules.command(command);
            assert!(matches!(result, CommandRule::Denied(_)), "{command}");
        }
        // `ask` for the tool is what happens to all other commands.
        assert_eq!(rules.command("git status"), CommandRule::Allowed);
    }
}
