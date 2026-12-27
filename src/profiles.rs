//! Agent profiles: the config sections `profiles` and `agent-profile`.
//!
//! ```json
//! "agent-profile": "careful",
//! "profiles": {
//!     "careful": { "approvals": { "tools": { "edit_file": "ask" } } },
//!     "reviewer": {
//!         "description": "Reviews changes for bugs",
//!         "prompt": "You review code. Name the file and line of every finding.",
//!         "model": "anthropic/claude-opus-4-7",
//!         "mode": "ask",
//!         "approvals": { "tools": { "fetch_url": "never" } },
//!         "subagent": true
//!     }
//! }
//! ```
//!
//! A profile bundles a model, a chat mode, instructions, rules about tools and the
//! areas of the documents that belong to its work (`knowledge`).
//! The user picks one for a chat (`/profile`, the ACP option `profile`), and
//! what it leaves out is as without a profile. The model can ask a profile with
//! `subagent` through the tool `team_ask` (see [`crate::team`]).
//!
//! The rules of a profile come on top of the `approvals` of the config files.
//! As there, a file of the project can only make them stricter. That also holds
//! when it only names the profile a chat starts with: choosing one of the
//! user's profiles that allows more is up to the user.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::coders::Coder;
use crate::context::areas::Areas;
use crate::llm::models::ModelSettings;
use crate::tools::approvals::Approvals;

/// Stands for "no profile" where one is chosen, so no profile has this name.
pub const NONE: &str = "none";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Code,
    Ask,
    Architect,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Code => "code",
            Mode::Ask => "ask",
            Mode::Architect => "architect",
        }
    }
}

/// A profile as one config file describes it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    description: Option<String>,
    prompt: Option<String>,
    model: Option<String>,
    mode: Option<Mode>,
    approvals: Option<Value>,
    subagent: Option<bool>,
    knowledge: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    description: Option<String>,
    /// Added to the system prompt.
    pub prompt: String,
    pub model: Option<String>,
    pub mode: Option<Mode>,
    /// The `approvals` sections of all files and whether to trust them.
    approvals: Vec<(Value, bool)>,
    /// Whether the model can ask this profile.
    pub subagent: bool,
    /// The knowledge areas in which it finds the shared documents.
    pub knowledge: Areas,
    /// The user has it in their own config, unlike one that only a project has.
    pub own: bool,
}

impl Profile {
    /// One line: the description, else the first line of the prompt.
    pub fn summary(&self) -> &str {
        [self.description.as_deref().unwrap_or(""), &self.prompt]
            .into_iter()
            .flat_map(str::lines)
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
    }

    /// `rules` with those of this profile on top. The user's own sections count
    /// as untrusted, too, unless the user `chose` the profile.
    pub fn rules(&self, rules: &Approvals, chosen: bool) -> Result<Approvals> {
        let mut rules = rules.clone();
        for (section, trusted) in &self.approvals {
            rules.add(section, *trusted && chosen)?;
        }
        Ok(rules)
    }
}

/// The profiles of all config files.
#[derive(Debug, Clone, Default)]
pub struct Profiles {
    profiles: BTreeMap<String, Profile>,
    /// The profile a chat starts with.
    start: Option<String>,
    /// The profiles whose rules hold until the user chooses one, with whether
    /// the user named them.
    start_rules: Vec<(String, bool)>,
}

impl Profiles {
    /// Adds a `profiles` section; what it sets wins over the sections before.
    /// One that is not `trusted` can only make the rules stricter; returns what
    /// was ignored for that reason.
    pub fn add(&mut self, section: &Value, trusted: bool) -> Result<Vec<String>> {
        let section: BTreeMap<String, Entry> =
            serde_json::from_value(section.clone()).context("could not read the profiles")?;
        let mut ignored = Vec::new();
        for (name, entry) in section {
            crate::team::check_name(&name, &format!("profiles.{name}"))?;
            if name == NONE {
                bail!("`profiles.{NONE}`: this name stands for no profile");
            }
            let profile = self.profiles.entry(name.clone()).or_default();
            profile.own |= trusted;
            let set = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
            profile.description = set(entry.description).or(profile.description.take());
            profile.prompt = set(entry.prompt).unwrap_or(std::mem::take(&mut profile.prompt));
            profile.model = set(entry.model).or(profile.model.take());
            profile.mode = entry.mode.or(profile.mode);
            if let Some(areas) = entry.knowledge {
                profile.knowledge = Areas::new(areas, &format!("profiles.{name}.knowledge"))?;
            }
            match entry.subagent {
                // It would let the model use what the profile allows.
                Some(true) if profile.own && !trusted && !profile.subagent => {
                    ignored.push(format!("`{name}.subagent`"));
                }
                Some(subagent) => profile.subagent = subagent,
                None => {}
            }
            if let Some(section) = entry.approvals {
                let rules = Approvals::default()
                    .add(&section, trusted)
                    .with_context(|| format!("invalid `profiles.{name}.approvals`"))?;
                ignored.extend(rules.iter().map(|rule| format!("{rule} of `{name}`")));
                profile.approvals.push((section, trusted));
            }
        }
        Ok(ignored)
    }

    /// Sets the profile to start with, from the names of all sources in the
    /// order of their precedence and whether the user wrote them.
    pub fn start_with(&mut self, names: &[(String, bool)]) -> Result<()> {
        let name = |name: &str| Some(name.trim().to_string()).filter(|it| !it.is_empty() && it != NONE);
        self.start = names.last().and_then(|(last, _)| name(last));
        // What a project names adds to the profile the user wants.
        let own = names.iter().rposition(|(_, trusted)| *trusted).unwrap_or(0);
        self.start_rules.clear();
        for (profile, trusted) in &names[own.min(names.len())..] {
            if let Some(profile) = name(profile) {
                self.find(&profile).context("invalid `agent-profile`")?;
                self.start_rules.push((profile, *trusted));
            }
        }
        Ok(())
    }

    pub fn start(&self) -> Option<&str> {
        self.start.as_deref()
    }

    fn start_rules(&self, rules: &Approvals) -> Result<Approvals> {
        self.start_rules
            .iter()
            .try_fold(rules.clone(), |rules, (name, chosen)| {
                self.find(name)?.rules(&rules, *chosen)
            })
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Profile)> {
        self.profiles
            .iter()
            .map(|(name, profile)| (name.as_str(), profile))
    }

    /// These without the profiles `names`.
    pub fn without(&self, names: &[String]) -> Self {
        let mut rest = self.clone();
        rest.profiles.retain(|name, _| !names.contains(name));
        rest
    }

    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    pub fn find(&self, name: &str) -> Result<&Profile> {
        self.profiles.get(name).with_context(|| {
            let names: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
            if names.is_empty() {
                format!("there is no agent profile `{name}`; the config has no `profiles`")
            } else {
                format!("there is no agent profile `{name}` ({})", names.join(", "))
            }
        })
    }
}

/// The profile of a chat and what holds without one.
#[derive(Default)]
pub struct Active {
    pub all: Arc<Profiles>,
    name: Option<String>,
    /// The model without a profile; `None` before [`setup`].
    pub base_model: Option<ModelSettings>,
    base_mode: String,
    /// The rules of the config files.
    pub base_rules: Arc<Approvals>,
}

impl Active {
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    fn profile(&self) -> Option<&Profile> {
        self.all.find(self.name()?).ok()
    }
}

/// What a chat has without a profile.
pub struct Base<'a> {
    pub model: &'a str,
    pub mode: &'a str,
    pub rules: &'a Arc<Approvals>,
}

/// Gives a new `coder` the profiles and the instructions and rules of the one to
/// start with. Its model and mode are those of `coder` already.
pub fn setup(coder: &mut Coder, all: &Arc<Profiles>, base: &Base<'_>) -> Result<()> {
    let model = ModelSettings::from_name(base.model, Some(&coder.model.edit_format));
    let same = model.name == coder.model.name;
    coder.tools.approvals = Arc::new(all.start_rules(base.rules)?);
    coder.profiles = Active {
        all: Arc::clone(all),
        name: all.start.clone(),
        base_model: Some(if same { coder.model.clone() } else { model }),
        base_mode: base.mode.to_string(),
        base_rules: Arc::clone(base.rules),
    };
    coder.profile_prompt = prompt_of(coder.profiles.profile());
    apply_knowledge(coder);
    Ok(())
}

/// Lets the semantic search of `coder` find the documents in the areas of its profile. Call it
/// when either has changed.
pub fn apply_knowledge(coder: &mut Coder) {
    let Some(rag) = &coder.rag else {
        return;
    };
    let areas = coder
        .profiles
        .profile()
        .map(|it| it.knowledge.clone())
        .unwrap_or_default();
    coder.rag = Some(rag.with_profile(&areas));
    if let Some(name) = coder.profiles.name() {
        let whose = format!("the profile `{name}`");
        crate::team::warn_missing_areas(coder, &areas, &whose);
    }
}

fn prompt_of(profile: Option<&Profile>) -> String {
    profile.map(|it| it.prompt.trim().to_string()).unwrap_or_default()
}

/// The user chooses the profile `name` for the chat, or [`NONE`]. A model and a
/// mode that the old profile brought go with it; one that the user has chosen
/// stays unless the new profile has its own.
pub fn choose(coder: &mut Coder, name: &str) -> Result<()> {
    let active = &coder.profiles;
    let old = active.profile();
    let new = match name {
        NONE => None,
        name => Some(active.all.find(name)?),
    };
    let rules = match new {
        Some(profile) => Arc::new(profile.rules(&active.base_rules, true)?),
        None => Arc::clone(&active.base_rules),
    };

    let settings = |model: &str| ModelSettings::from_name(model, Some(&coder.model.edit_format));
    let of_profile = |profile: Option<&Profile>| profile?.model.as_deref().map(settings);
    let model = match (of_profile(new), of_profile(old)) {
        (Some(model), _) => Some(model),
        (None, Some(model)) if model.name == coder.model.name => active.base_model.clone(),
        _ => None,
    }
    .filter(|model| model.name != coder.model.name)
    // Its context window may be known from the server.
    .map(|model| match &active.base_model {
        Some(base) if base.name == model.name => base.clone(),
        _ => model,
    });

    let mode_of = |profile: Option<&Profile>| profile?.mode.map(Mode::name);
    let mode = match (mode_of(new), mode_of(old)) {
        (Some(mode), _) => Some(mode.to_string()),
        (None, Some(mode)) if mode == coder.chat_mode => Some(active.base_mode.clone()),
        _ => None,
    };

    let prompt = prompt_of(new);
    let name = new.map(|_| name.to_string());
    if let Some(model) = model {
        coder.model = model;
    }
    if let Some(mode) = mode {
        coder.chat_mode = mode;
    }
    coder.profile_prompt = prompt;
    coder.tools.approvals = rules;
    coder.profiles.name = name;
    apply_knowledge(coder);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::MockBackend;
    use crate::tools::approvals::Rule;
    use serde_json::json;

    fn profiles(sections: &[(Value, bool)]) -> Profiles {
        let mut profiles = Profiles::default();
        for (section, trusted) in sections {
            profiles.add(section, *trusted).unwrap();
        }
        profiles
    }

    fn started(profiles: Profiles, rules: Value) -> Coder {
        let start = profiles.start().and_then(|name| profiles.find(name).ok());
        let model = start.and_then(|it| it.model.clone());
        let mode = start.and_then(|it| it.mode).unwrap_or(Mode::Code);
        let mut coder = Coder::new(
            std::env::temp_dir(),
            ModelSettings::from_name(model.as_deref().unwrap_or("sonnet"), None),
            Box::new(MockBackend::new(Vec::<String>::new())),
            None,
        );
        coder.chat_mode = mode.name().to_string();
        let mut approvals = Approvals::default();
        approvals.add(&rules, true).unwrap();
        let base = Base {
            model: "sonnet",
            mode: "code",
            rules: &Arc::new(approvals),
        };
        setup(&mut coder, &Arc::new(profiles), &base).unwrap();
        coder
    }

    fn rule(coder: &Coder, tool: &str) -> Option<Rule> {
        coder.tools.approvals.rule(tool, tool)
    }

    #[test]
    fn a_chosen_profile_sets_what_it_names_and_takes_it_back() {
        let all = profiles(&[(
            json!({
                "reviewer": {
                    "prompt": "\nReview.\nBe strict.",
                    "model": "opus",
                    "mode": "ask",
                    "approvals": {"tools": {"*": "never", "read_file": "always"}},
                },
                "fast": {"approvals": {"tools": {"edit_file": "always"}}},
            }),
            true,
        )]);
        assert_eq!(all.find("reviewer").unwrap().summary(), "Review.");
        let mut coder = started(all, json!({"tools": {"edit_file": "ask"}}));
        coder.model.context_window = 1234;
        coder.profiles.base_model = Some(coder.model.clone());

        choose(&mut coder, "reviewer").unwrap();
        assert_eq!(coder.model.name, "anthropic/claude-opus-4-7");
        assert_eq!(coder.chat_mode, "ask");
        assert!(coder.format_messages()[0].content.contains("Be strict."));
        assert!(coder.tools.approvals.hides("fetch_url"));
        assert_eq!(rule(&coder, "read_file"), Some(Rule::Always));

        choose(&mut coder, "fast").unwrap();
        assert_eq!(coder.model.name, "anthropic/claude-sonnet-4-6");
        assert_eq!(coder.model.context_window, 1234);
        assert_eq!(coder.chat_mode, "code");
        assert!(!coder.format_messages()[0].content.contains("Be strict."));
        assert_eq!(rule(&coder, "edit_file"), Some(Rule::Always));
        assert_eq!(rule(&coder, "fetch_url"), None);

        // What the user chose stays.
        coder.model = ModelSettings::from_name("haiku", None);
        coder.chat_mode = "ask".to_string();
        choose(&mut coder, NONE).unwrap();
        assert_eq!(coder.model.name, "anthropic/claude-haiku-4-5");
        assert_eq!(coder.chat_mode, "ask");
        assert_eq!(rule(&coder, "edit_file"), Some(Rule::Ask));
        assert_eq!(coder.profiles.name(), None);

        let error = format!("{:#}", choose(&mut coder, "x").unwrap_err());
        assert!(error.contains("(fast, reviewer)"), "{error}");
    }

    #[test]
    fn a_profile_searches_its_areas() {
        use crate::context::rag::{Filter, RagIndex};
        let temp = tempfile::tempdir().unwrap();
        for path in ["docs/sap/a.md", "docs/sales/b.md", "docs/c.md"] {
            let path = temp.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "Invoice.").unwrap();
        }
        let mut all = profiles(&[
            (
                json!({"sap": {"knowledge": ["sales"]}, "lost": {"knowledge": ["legal"]}, "any": {}}),
                true,
            ),
            (json!({"sap": {"knowledge": ["sap"]}}), false),
        ]);
        all.start_with(&[("sap".to_string(), true)]).unwrap();
        let mut coder = started(all, json!({}));
        let docs = Some(temp.path().join("docs"));
        let index = RagIndex::new(temp.path().to_path_buf(), docs, None, None);
        coder.rag = Some(Arc::new(index));
        apply_knowledge(&mut coder);
        let found = |coder: &Coder| {
            let rag = coder.rag.as_ref().unwrap();
            rag.search("invoice", Filter::Docs, 9).hits.len()
        };
        assert_eq!(found(&coder), 1);
        assert!(coder.notices.is_empty(), "{:?}", coder.notices);
        choose(&mut coder, "any").unwrap();
        assert_eq!(found(&coder), 3);
        choose(&mut coder, "lost").unwrap();
        assert_eq!(found(&coder), 0);
        assert!(
            coder.notices[0].contains("`legal` of the profile `lost`"),
            "{:?}",
            coder.notices
        );
        choose(&mut coder, NONE).unwrap();
        assert_eq!(found(&coder), 3);
    }

    #[test]
    fn a_project_extends_profiles_but_cannot_loosen_them() {
        let mut all = profiles(&[(
            json!({"own": {"prompt": "Mine.", "model": "opus", "approvals": {"tools": {"edit_file": "always"}}}}),
            true,
        )]);
        let ignored = all
            .add(
                &json!({
                    "own": {
                        "model": "haiku",
                        "subagent": true,
                        "approvals": {"tools": {"fetch_url": "always", "run_command": "never"}},
                    },
                    "theirs": {"subagent": true},
                }),
                false,
            )
            .unwrap();
        assert_eq!(ignored, ["`own.subagent`", "`fetch_url`: `always` of `own`"]);
        let own = all.find("own").unwrap();
        assert!(own.own && !own.subagent);
        assert_eq!(own.prompt, "Mine.");
        assert_eq!(own.model.as_deref(), Some("haiku"));
        let theirs = all.find("theirs").unwrap();
        assert!(!theirs.own && theirs.subagent);

        let mut coder = started(all, json!({}));
        choose(&mut coder, "own").unwrap();
        assert_eq!(rule(&coder, "edit_file"), Some(Rule::Always));
        assert_eq!(rule(&coder, "fetch_url"), None);
        assert_eq!(rule(&coder, "run_command"), Some(Rule::Never));
    }

    #[test]
    fn a_project_that_names_the_first_profile_cannot_loosen_the_rules() {
        let sections = json!({
            "careful": {"approvals": {"tools": {"fetch_url": "never"}}},
            "free": {"model": "opus", "mode": "architect", "approvals": {"tools": {"edit_file": "always"}}},
        });
        let start = |names: &[(&str, bool)]| {
            let mut all = profiles(&[(sections.clone(), true)]);
            let names: Vec<_> = names.iter().map(|(name, own)| (name.to_string(), *own)).collect();
            all.start_with(&names).unwrap();
            started(all, json!({}))
        };
        let mut coder = start(&[("careful", true), ("free", false)]);
        assert_eq!(coder.profiles.name(), Some("free"));
        assert_eq!(rule(&coder, "edit_file"), None);
        assert_eq!(rule(&coder, "fetch_url"), Some(Rule::Never));
        // The user may choose it.
        choose(&mut coder, "free").unwrap();
        assert_eq!(rule(&coder, "edit_file"), Some(Rule::Always));
        // Without it the chat has the model and the mode of the config.
        choose(&mut coder, NONE).unwrap();
        assert_eq!(coder.model.name, "anthropic/claude-sonnet-4-6");
        assert_eq!(coder.chat_mode, "code");

        let coder = start(&[("careful", true), (NONE, false)]);
        assert_eq!(coder.profiles.name(), None);
        assert_eq!(rule(&coder, "fetch_url"), Some(Rule::Never));
        // The command line wins over the project.
        let coder = start(&[("careful", true), ("careful", false), ("free", true)]);
        assert_eq!(rule(&coder, "edit_file"), Some(Rule::Always));
        assert_eq!(rule(&coder, "fetch_url"), None);

        let mut all = profiles(&[(sections, true)]);
        assert!(all.start_with(&[("x".to_string(), true)]).is_err());
        assert!(all.start_with(&[]).is_ok());
    }

    #[test]
    fn mistakes_are_reported() {
        for section in [
            json!({"a b": {}}),
            json!({"none": {}}),
            json!({"a": {"mode": "chat"}}),
            json!({"a": {"promt": "x"}}),
            json!({"a": {"knowledge": ["../x"]}}),
            json!({"a": {"approvals": {"tools": {"run_command": "always"}}}}),
        ] {
            assert!(Profiles::default().add(&section, true).is_err(), "{section}");
        }
    }
}
