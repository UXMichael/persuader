use super::*;
use crate::llm::{LlmResponse, MockBackend};
use clap::Parser;
use std::fs;
use std::sync::Mutex;

fn call(id: &str, agent: &str, message: &str) -> LlmResponse {
    LlmResponse {
        tool_calls: vec![ToolCallRequest {
            id: id.into(),
            name: TOOL.into(),
            arguments: json!({"agent": agent, "message": message}).to_string(),
        }],
        ..Default::default()
    }
}

fn text(text: &str) -> LlmResponse {
    LlmResponse {
        text: text.into(),
        ..Default::default()
    }
}

fn coder(root: &Path, backend: &Arc<MockBackend>) -> Coder {
    let mut coder = Coder::new(
        root.to_path_buf(),
        ModelSettings::from_name("sonnet", Some("diff")),
        Box::new(Arc::clone(backend)),
        None,
    );
    coder.auto_commits = false;
    coder.stream = false;
    coder
}

/// The last request's last message: the result of the latest tool call.
fn last_tool_result(backend: &MockBackend) -> String {
    let requests = backend.requests.lock().unwrap();
    let last = requests.last().unwrap().last().unwrap();
    assert_eq!(last.role, "tool");
    last.content.clone()
}

const EDIT: &str =
    "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE";

fn team_config() -> Value {
    json!({
        "enabled": true,
        "lead": { "prompt": "Split the work." },
        "agents": {
            "reviewer": { "prompt": "Review changes.\nBe strict.", "mode": "ask", "model": "gpt-4o" },
            "coder": { "description": "Writes the code", "prompt": "Write code." },
        }
    })
}

#[test]
fn parses_the_lead_and_the_members_sorted_by_name() {
    let config = TeamConfig::parse(&team_config()).unwrap();
    assert_eq!(config.lead_name, DEFAULT_LEAD_NAME);
    assert_eq!(config.lead.prompt, "Split the work.");
    let names: Vec<&str> = config
        .agents
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(names, ["coder", "reviewer"]);
    assert_eq!(config.agents[1].1.mode.as_deref(), Some("ask"));
    assert_eq!(config.agents[1].1.model.as_deref(), Some("gpt-4o"));
    assert!(config.agents[0].1.llm.is_none());
    assert_eq!(description(&config.agents[0].1), "Writes the code");
    assert_eq!(description(&config.agents[1].1), "Review changes.");

    let mut named = team_config();
    named["lead"]["name"] = json!("boss");
    named["agents"]["coder"]["llm"] = json!({"base_url": "http://localhost:1234/v1"});
    let config = TeamConfig::parse(&named).unwrap();
    assert_eq!(config.lead_name, "boss");
    assert_eq!(
        config.agents[0].1.llm.as_ref().unwrap().base_url.as_deref(),
        Some("http://localhost:1234/v1")
    );
}

#[test]
fn rejects_a_team_without_lead_prompts_or_members() {
    let cases = [
        (Value::Null, "no `team` section"),
        (
            json!({"agents": {"a": {"prompt": "x"}}}),
            "needs a team lead",
        ),
        (
            json!({"lead": {"prompt": " "}, "agents": {"a": {"prompt": "x"}}}),
            "`team.lead.prompt` is empty",
        ),
        (json!({"lead": {"prompt": "x"}}), "at least one member"),
        (
            json!({"lead": {"prompt": "x"}, "agents": {"a": {}}}),
            "`team.agents.a` needs a `prompt`",
        ),
        (
            json!({"lead": {"prompt": "x"}, "agents": {"a": {"prompt": "x", "mode": "architect"}}}),
            "must be one of code, ask",
        ),
        (
            json!({"lead": {"prompt": "x"}, "agents": {"teamlead": {"prompt": "x"}}}),
            "name of the team lead",
        ),
        (
            json!({"lead": {"prompt": "x"}, "agents": {"a b": {"prompt": "x"}}}),
            "agent names may only contain",
        ),
        (
            json!({"lead": {"prompt": "x", "mode": "code"}, "agents": {"a": {"prompt": "x"}}}),
            "`team.lead.mode` is not a known key",
        ),
        (
            json!({"lead": {"prompt": "x"}, "agents": {"a": {"prompt": "x", "llm": {"timeout_secs": "soon"}}}}),
            "invalid `team.agents.a.llm`",
        ),
    ];
    for (section, expected) in cases {
        let error = format!("{:#}", TeamConfig::parse(&section).unwrap_err());
        assert!(error.contains(expected), "{expected:?} not in {error:?}");
    }
}

#[tokio::test]
async fn the_lead_delegates_a_task_and_gets_the_members_reply() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("main.rs"), "fn old() {}\n").unwrap();
    let lead_backend = Arc::new(MockBackend::with_responses([
        call("call_1", "coder", "Rename old to new in main.rs."),
        text("The coder renamed the function."),
    ]));
    let coder_backend = Arc::new(MockBackend::with_responses([text(EDIT)]));
    let mut lead = coder(temp.path(), &lead_backend);
    let mut member = coder(temp.path(), &coder_backend);
    member.chat_mode = "code".into();
    lead.tools.team = Some(Team::assemble(
        "teamlead",
        vec![("coder".into(), "Writes code".into(), member)],
    ));

    let reply = lead.send("rename the function").await.unwrap();

    assert_eq!(reply, "The coder renamed the function.");
    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\n"
    );
    assert_eq!(last_tool_result(&lead_backend), EDIT);
    let member_requests = coder_backend.requests.lock().unwrap();
    let request = &member_requests[0].last().unwrap().content;
    assert!(request.contains("Request from teamlead:"), "{request}");
    assert!(
        request.contains("Rename old to new in main.rs."),
        "{request}"
    );
    let spec = &lead_backend.tool_requests.lock().unwrap()[0];
    let team_ask = spec.iter().find(|spec| spec.name == TOOL).unwrap();
    assert!(
        team_ask
            .description
            .as_deref()
            .unwrap()
            .contains("- coder: Writes code")
    );
}

#[tokio::test]
async fn members_ask_each_other_but_never_an_agent_that_is_waiting() {
    let temp = tempfile::tempdir().unwrap();
    let lead_backend = Arc::new(MockBackend::with_responses([
        call("call_1", "architect", "Design the parser."),
        text("Done."),
    ]));
    // architect asks coder, coder tries to ask architect back.
    let architect_backend = Arc::new(MockBackend::with_responses([
        call("call_2", "coder", "Can the lexer stay?"),
        text("Design: keep the lexer."),
    ]));
    let coder_backend = Arc::new(MockBackend::with_responses([
        call("call_3", "architect", "What do you mean?"),
        text("Yes, it can stay."),
    ]));
    let mut lead = coder(temp.path(), &lead_backend);
    lead.tools.team = Some(Team::assemble(
        "teamlead",
        vec![
            (
                "architect".into(),
                "Designs".into(),
                coder(temp.path(), &architect_backend),
            ),
            (
                "coder".into(),
                "Codes".into(),
                coder(temp.path(), &coder_backend),
            ),
        ],
    ));

    assert_eq!(lead.send("build a parser").await.unwrap(), "Done.");

    let busy = last_tool_result(&coder_backend);
    assert!(
        busy.contains("`architect` is waiting for a reply"),
        "{busy}"
    );
    assert_eq!(last_tool_result(&architect_backend), "Yes, it can stay.");
    assert_eq!(last_tool_result(&lead_backend), "Design: keep the lexer.");
    // A member is offered the others, not itself.
    let specs = &coder_backend.tool_requests.lock().unwrap()[0];
    let team_ask = specs.iter().find(|spec| spec.name == TOOL).unwrap();
    assert_eq!(
        team_ask.parameters["properties"]["agent"]["enum"],
        json!(["architect"])
    );
}

#[tokio::test]
async fn invalid_requests_are_answered_with_errors() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::new(["unused"]));
    let link = Team::assemble(
        "teamlead",
        vec![("coder".into(), "Codes".into(), coder(temp.path(), &backend))],
    );
    for (args, expected) in [
        ("not json", "Error: invalid arguments"),
        (r#"{"message": "x"}"#, "Error: missing `agent`"),
        (r#"{"agent": "coder"}"#, "Error: missing `message`"),
        (
            r#"{"agent": "teamlead", "message": "x"}"#,
            "Error: you cannot ask yourself",
        ),
        (
            r#"{"agent": "tester", "message": "x"}"#,
            "Error: unknown team member `tester`",
        ),
    ] {
        let result = link.ask(args).await;
        assert!(result.starts_with(expected), "{args}: {result}");
    }
    assert!(backend.requests.lock().unwrap().is_empty());
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<String>>,
}

impl CoderObserver for Recorder {
    fn text(&self, chunk: &str) {
        self.events.lock().unwrap().push(format!("text:{chunk}"));
    }

    fn thought(&self, chunk: &str) {
        self.events.lock().unwrap().push(format!("thought:{chunk}"));
    }
}

#[tokio::test]
async fn setup_builds_members_with_their_roles_models_and_the_shared_observer() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("CLAUDE.md"), "rules\n").unwrap();
    let args = Args::try_parse_from(["persuader"]).unwrap();
    let backend = Arc::new(MockBackend::new(["unused"]));
    let mut lead = coder(temp.path(), &backend);
    lead.add_file("CLAUDE.md", true);
    let recorder = Arc::new(Recorder::default());
    lead.observer = Some(recorder.clone());
    let config = TeamConfig::parse(&team_config()).unwrap();
    let llm = liter_llm::LlmConfig::default();

    setup(
        &mut lead,
        &config,
        &Defaults {
            args: &args,
            llm: &llm,
            probe_context_window: false,
            backend: &|_, _| Box::new(MockBackend::new(["unused"])),
        },
    )
    .await;

    assert!(lead.team_prompt.contains("You are teamlead"));
    assert!(lead.team_prompt.contains("- coder: Writes the code"));
    assert!(lead.team_prompt.contains("- reviewer: Review changes."));
    assert!(lead.team_prompt.contains("Split the work."));
    assert!(
        lead.format_messages()[0]
            .content
            .contains("Split the work.")
    );
    let link = lead.tools.team.as_ref().unwrap();
    assert!(link.describe().contains("reviewer (gpt-4o)"));
    let team = link.team().unwrap();
    let coder = team.members[0].coder.try_lock().unwrap();
    let reviewer = team.members[1].coder.try_lock().unwrap();
    // Without its own model a member uses the default one.
    assert_eq!(coder.model.name, lead.model.name);
    assert_eq!(coder.chat_mode, "code");
    assert_eq!(reviewer.model.name, "gpt-4o");
    assert_eq!(reviewer.chat_mode, "ask");
    assert!(!reviewer.suggest_shell_commands);
    assert!(reviewer.team_prompt.contains("You are reviewer"));
    assert!(reviewer.team_prompt.contains("led by teamlead"));
    assert!(reviewer.team_prompt.contains("- coder: Writes the code"));
    assert!(!reviewer.team_prompt.contains("- reviewer:"));
    assert!(reviewer.team_prompt.contains("Be strict."));
    assert!(
        reviewer
            .read_only_files
            .iter()
            .any(|file| file.ends_with("CLAUDE.md"))
    );
    reviewer.observer.as_ref().unwrap().text("checking");
    assert_eq!(*recorder.events.lock().unwrap(), ["thought:checking"]);
}

#[tokio::test]
async fn the_lead_uses_its_own_model_when_configured() {
    let temp = tempfile::tempdir().unwrap();
    let args = Args::try_parse_from(["persuader"]).unwrap();
    let backend = Arc::new(MockBackend::new(["unused"]));
    let mut lead = coder(temp.path(), &backend);
    let default_model = lead.model.name.clone();
    let mut section = team_config();
    section["lead"]["model"] = json!("gpt-4o");
    let config = TeamConfig::parse(&section).unwrap();
    let llm = liter_llm::LlmConfig::default();
    setup(
        &mut lead,
        &config,
        &Defaults {
            args: &args,
            llm: &llm,
            probe_context_window: false,
            backend: &|_, _| Box::new(MockBackend::new(["unused"])),
        },
    )
    .await;
    assert_eq!(lead.model.name, "gpt-4o");
    let team = lead.tools.team.as_ref().unwrap().team().unwrap();
    // Members without a model keep the default model, not the lead's.
    assert_eq!(
        team.members[0].coder.try_lock().unwrap().model.name,
        default_model
    );
}

#[tokio::test]
async fn a_member_that_edits_and_asks_in_one_reply_shows_the_edited_file() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("main.rs"), "fn old() {}\n").unwrap();
    let lead_backend = Arc::new(MockBackend::with_responses([
        call("call_1", "coder", "Rename old to new and have it reviewed."),
        text("Renamed and reviewed."),
    ]));
    let edit_and_ask = LlmResponse {
        text: EDIT.into(),
        tool_calls: vec![ToolCallRequest {
            id: "call_2".into(),
            name: TOOL.into(),
            arguments:
                json!({"agent": "reviewer", "message": "Review main.rs", "files": ["main.rs"]})
                    .to_string(),
        }],
        ..Default::default()
    };
    let coder_backend = Arc::new(MockBackend::with_responses([
        edit_and_ask,
        text("Done, reviewed."),
    ]));
    let reviewer_backend = Arc::new(MockBackend::with_responses([text("Looks good.")]));
    let mut member = coder(temp.path(), &coder_backend);
    member.add_file("main.rs", false);
    let mut lead = coder(temp.path(), &lead_backend);
    lead.tools.team = Some(Team::assemble(
        "teamlead",
        vec![
            ("coder".into(), "Codes".into(), member),
            (
                "reviewer".into(),
                "Reviews".into(),
                coder(temp.path(), &reviewer_backend),
            ),
        ],
    ));

    assert_eq!(lead.send("rename").await.unwrap(), "Renamed and reviewed.");

    // The reviewer saw the file after the coder's edit.
    let reviewer_requests = reviewer_backend.requests.lock().unwrap();
    assert!(
        reviewer_requests[0]
            .iter()
            .any(|message| message.content.contains("fn new() {}")),
        "{:#?}",
        reviewer_requests[0]
    );
    assert!(
        reviewer_requests[0]
            .iter()
            .all(|message| !message.content.contains("fn old() {}"))
    );
    assert_eq!(
        fs::read_to_string(temp.path().join("main.rs")).unwrap(),
        "fn new() {}\n"
    );
}

#[tokio::test]
async fn subagents_follow_their_profile_and_never_get_more_than_the_chat() {
    use crate::profiles::{Base, Profiles};
    use crate::tools::approvals::Rule;

    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("main.rs"), "fn old() {}\n").unwrap();
    let mut profiles = Profiles::default();
    let own = json!({
        "careful": {"approvals": {"tools": {"fetch_url": "never"}}},
        "coder": {
            "description": "Writes code",
            "prompt": "Write code.",
            "model": "gpt-4o",
            "subagent": true,
            "approvals": {"tools": {"write_file": "always"}},
        },
    });
    profiles.add(&own, true).unwrap();
    profiles
        .add(&json!({"theirs": {"subagent": true}}), false)
        .unwrap();

    let backend = Arc::new(MockBackend::with_responses([
        call("call_1", "coder", "Rename old in main.rs."),
        call("call_2", "theirs", "Look."),
        text("Finished."),
        call("call_3", "coder", "Rename old in main.rs."),
        text("Finished again."),
    ]));
    let coder_backend = Arc::new(MockBackend::with_responses([text(EDIT), text(EDIT)]));
    let mut main = coder(temp.path(), &backend);
    let base = Base {
        model: "sonnet",
        mode: "code",
        rules: &Arc::default(),
    };
    crate::profiles::setup(&mut main, &Arc::new(profiles), &base).unwrap();
    let hooks = Arc::new(crate::tools::hooks::Hooks::default());
    main.tools.hooks = Arc::clone(&hooks);
    let args = Args::try_parse_from(["persuader", "--stream", "false", "--auto-commits", "false"]);
    setup_subagents(
        &mut main,
        &Defaults {
            args: &args.unwrap(),
            llm: &liter_llm::LlmConfig::default(),
            probe_context_window: false,
            backend: &move |name, _| match name {
                "coder" => Box::new(Arc::clone(&coder_backend)),
                _ => Box::new(MockBackend::new(["Nothing."])),
            },
        },
    );
    crate::profiles::choose(&mut main, "careful").unwrap();
    main.model = ModelSettings::from_name("haiku", None);
    let spec = main.tools.team.as_ref().unwrap().spec().unwrap();
    let agents = &spec.parameters["properties"]["agent"]["enum"];
    assert_eq!(*agents, json!(["coder", "theirs"]));
    let main_file = temp.path().join("main.rs");

    // The chat only answers, so the subagent does not edit either.
    main.chat_mode = "ask".to_string();
    main.send("rename").await.unwrap();
    assert_eq!(fs::read_to_string(&main_file).unwrap(), "fn old() {}\n");
    let team = main.tools.team.as_ref().unwrap().team().unwrap();
    {
        let coder = team.members[0].coder.try_lock().unwrap();
        let theirs = team.members[1].coder.try_lock().unwrap();
        let rule = |coder: &Coder, tool: &str| coder.tools.approvals.rule(tool, tool);
        assert_eq!(coder.model.name, "gpt-4o");
        assert_eq!(rule(&coder, "write_file"), Some(Rule::Always));
        assert_eq!(rule(&coder, "fetch_url"), None);
        // That of the project does not get around the profile of the chat.
        assert_eq!(rule(&theirs, "fetch_url"), Some(Rule::Never));
        assert_eq!(theirs.model.name, "anthropic/claude-haiku-4-5");
        assert!(coder.tools.team.is_none());
        assert!(Arc::ptr_eq(&coder.tools.hooks, &hooks), "a guard holds for subagents");
        let system = &coder.format_messages()[0].content;
        assert!(system.contains("You are coder") && system.contains("Write code."));
    }

    main.chat_mode = "code".to_string();
    main.send("rename").await.unwrap();
    assert_eq!(fs::read_to_string(&main_file).unwrap(), "fn new() {}\n");
}
