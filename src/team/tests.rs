use super::*;
use crate::llm::{LlmResponse, MockBackend, ToolCallRequest};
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
        (
            json!({"lead": {"prompt": "x"}, "agents": {"a": {"prompt": "x", "mcp_servers": {"db": {}}}}}),
            "invalid `team.agents.a.mcp_servers`: mcp server `db` needs",
        ),
        (
            json!({"lead": {"prompt": "x"}, "agents": {"a": {"prompt": "x", "shared_docs": "no"}}}),
            "`team.agents.a.shared_docs` must be true or false",
        ),
        (
            json!({
                "lead": {"prompt": "x", "mcp_servers": {"db": {"command": "db", "args": ["test"]}}},
                "agents": {"a": {"prompt": "x", "mcp_servers": {"db": {"command": "db", "args": ["live"]}}}},
            }),
            "the MCP server `db` of the agent `a` is defined differently",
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
        DEFAULT_TEAM,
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
        DEFAULT_TEAM,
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
        DEFAULT_TEAM,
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
        let caller = caller();
        let (_, result) = link.ask(vec![args.into()], &caller, 4).next().await.unwrap();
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
    let llm = persuader_models::config::LlmConfig::default();

    setup(
        &mut lead,
        &config,
        &Defaults {
            args: &args,
            llm: &llm,
            probe_context_window: false,
            notify: &|_| {},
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
    let llm = persuader_models::config::LlmConfig::default();
    setup(
        &mut lead,
        &config,
        &Defaults {
            args: &args,
            llm: &llm,
            probe_context_window: false,
            notify: &|_| {},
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
        DEFAULT_TEAM,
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
            llm: &persuader_models::config::LlmConfig::default(),
            probe_context_window: false,
            notify: &|_| {},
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

/// Every agent sees its own servers and documents, and the shared ones unless its
/// config says otherwise.
#[cfg(unix)]
#[tokio::test]
async fn agents_have_servers_and_documents_of_their_own() {
    use crate::context::OffloadStore;
    use crate::context::rag::Filter;
    use crate::tools::ToolContext;

    let temp = tempfile::tempdir().unwrap();
    let server = temp.path().join("server.sh");
    crate::mcp::testing::write_server(&server);
    let server = json!({"command": server});
    let write = |path: &str, text: &str| {
        let path = temp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(".persuader/docs/shared.md", "Invoice rules for everyone.");
    write(".persuader/docs/ops/run.md", "Invoice service.");
    write(".persuader/team/dba/docs/tables.md", "Invoice tables.");
    write("user/team/writer/docs/style.md", "Invoice wording.");

    let backend = Arc::new(MockBackend::new(["unused"]));
    let mut lead = coder(temp.path(), &backend);
    lead.rag = Some(Arc::new(RagIndex::new(
        temp.path().to_path_buf(),
        Some(temp.path().join(".persuader/docs")),
        Some(temp.path().join("user/docs")),
        None,
    )));
    let shared = mcp::parse_mcp_config(&json!({"wiki": server})).unwrap();
    let timeout = std::time::Duration::from_secs(20);
    let failed = mcp::connect_more(&mut lead.tools, shared, timeout, &|_| {}).await;
    assert!(failed.is_empty(), "{failed:?}");

    let config = TeamConfig::parse(&json!({
        "lead": {"prompt": "Lead."},
        "agents": {
            "dba": {
                "prompt": "Databases.",
                "mcp_servers": {
                    "db": server,
                    "wiki": {"command": "other"},
                    "gone": {"command": "/does/not/exist"},
                },
                "shared_mcp_servers": false,
                "shared_docs": false,
            },
            "ops": {"prompt": "Operations.", "mcp_servers": {"db": server}, "knowledge": ["ops", "x"]},
            "writer": {"prompt": "Texts."},
        },
    }))
    .unwrap();
    // Before the team is set up, the config tells what will be there.
    let planned = overview(&config, &lead);
    assert_eq!(planned["running"], false);
    let names = |agent: &Value| -> Vec<(String, bool, bool)> {
        let servers = agent["mcpServers"].as_array().unwrap().iter();
        servers
            .map(|server| {
                let name = server["name"].as_str().unwrap().to_string();
                (name, server["own"] == true, server["connected"] == true)
            })
            .collect()
    };
    let entry = |name: &str, own, connected| (name.to_string(), own, connected);
    assert_eq!(
        names(&planned["agents"][2]),
        [entry("db", true, false), entry("wiki", false, true)]
    );

    let args = Args::try_parse_from(["persuader"]).unwrap();
    setup(
        &mut lead,
        &config,
        &Defaults {
            args: &args,
            llm: &persuader_models::config::LlmConfig::default(),
            probe_context_window: false,
            notify: &|_| {},
            backend: &|_, _| Box::new(MockBackend::new(["unused"])),
        },
    )
    .await;

    let notices = lead.take_notices().join("\n");
    assert!(notices.contains("`wiki` of a team agent was not started"), "{notices}");
    assert!(notices.contains("MCP server `gone` unavailable"), "{notices}");
    assert!(notices.contains("`x` of the agent `ops` has no documents"), "{notices}");
    assert!(lead.team_prompt.contains("- dba: Databases. (has the tools of db)"));

    let team = lead.tools.team.as_ref().unwrap().team().unwrap();
    let member = |index: usize| team.members[index].coder.try_lock().unwrap();
    let tools = |coder: &Coder| -> Vec<String> {
        let specs = coder.tools.mcp.as_ref().unwrap().tool_specs();
        specs.into_iter().map(|spec| spec.name).collect()
    };
    assert_eq!(tools(&lead), ["wiki__hello"]);
    assert_eq!(tools(&member(0)), ["db__hello"]);
    assert_eq!(tools(&member(1)), ["wiki__hello", "db__hello"]);
    assert_eq!(tools(&member(2)), ["wiki__hello"]);
    assert_eq!(lead.tools.mcp.as_ref().unwrap().describe(), "wiki (1 tools)\n  hello");

    // What an agent does not see it cannot call either.
    let offload = OffloadStore::default();
    let context = ToolContext {
        offload: &offload,
        lsp: None,
        root: temp.path(),
        folders: &[],
        memory: None,
        rag: None,
        agent_tools: false,
        can_edit: false,
        skills: None,
        todos: None,
        board: None,
    };
    let hidden = ToolCallRequest {
        id: "call_1".into(),
        name: "db__hello".into(),
        arguments: "{}".into(),
    };
    let result = lead.tools.call(&context, &hidden).await;
    assert_eq!(result, "Error: unknown tool `db__hello`");
    assert!(lead.tools.mcp.as_ref().unwrap().call("db__hello", "{}").await.is_err());

    let found = |coder: &Coder| -> Vec<String> {
        let hits = coder.rag.as_ref().unwrap().search("invoice", Filter::Docs, 9).hits;
        let mut paths: Vec<String> = hits.into_iter().map(|hit| hit.chunk.path).collect();
        paths.sort();
        paths
    };
    let run = ".persuader/docs/ops/run.md";
    assert_eq!(found(&lead), [run, ".persuader/docs/shared.md"]);
    assert_eq!(found(&member(1)), [run]);
    assert_eq!(found(&member(0)), [".persuader/team/dba/docs/tables.md"]);
    assert_eq!(
        found(&member(2)),
        [
            run,
            ".persuader/docs/shared.md",
            "team/writer/docs/style.md"
        ]
    );

    let shown = overview(&config, &lead);
    assert_eq!(shown["running"], true);
    assert_eq!(shown["sharedDocuments"], 2);
    assert_eq!(shown["areas"], json!([{"name": "ops", "documents": 1}]));
    let agents = shown["agents"].as_array().unwrap();
    assert_eq!(agents[0]["name"], DEFAULT_LEAD_NAME);
    assert_eq!(agents[0]["lead"], true);
    assert_eq!(agents[0]["prompt"], "Lead.");
    assert_eq!(agents[0]["knowledge"], Value::Null);
    assert_eq!(agents[2]["knowledge"], json!(["ops", "x"]));
    assert_eq!(names(&agents[0]), [entry("wiki", false, true)]);
    // The own `wiki` was not started, the shared one is off.
    assert_eq!(
        names(&agents[1]),
        [entry("gone", true, false), entry("wiki", true, false), entry("db", true, true)]
    );
    assert_eq!(agents[1]["mcpServers"][2]["tools"][0]["name"], "hello");
    assert_eq!(agents[1]["documents"][0]["name"], "tables.md");
    assert_eq!(agents[1]["sharedDocs"], false);
    assert_eq!(agents[3]["documents"][0]["scope"], "user");
    drop(team);
    lead.tools.shutdown().await;
}

fn args_with(team: Value, teams: Value) -> Args {
    let mut args = Args::parse_from(["persuader"]);
    args.team_config = team;
    args.teams = teams;
    args
}

#[test]
fn a_config_can_have_several_teams() {
    let named = json!({
        "lead": {"prompt": "Lead."},
        "agents": {"coder": {"prompt": "Write Rust."}},
    });
    let broken = json!({"lead": {"prompt": "Lead."}});
    let teams = json!({"backend": named, "broken": broken, "../x": named});
    let args = args_with(team_config(), teams.clone());
    assert_eq!(
        TeamConfig::names(&args),
        ["default", "backend", "broken", "../x"]
    );
    let default = TeamConfig::find(&args, DEFAULT_TEAM).unwrap();
    assert_eq!(default.agent_id("coder"), "coder");
    let backend = TeamConfig::find(&args, "backend").unwrap();
    assert_eq!(backend.agents[0].1.prompt, "Write Rust.");
    // Another agent than the coder of the team in `team`, with other documents.
    assert_eq!(backend.agent_id("coder"), "backend.coder");
    check_agent_id("backend.coder", "agent").unwrap();
    for (name, reason) in [
        ("broken", "`teams.broken.agents`"),
        ("../x", "`teams.../x`"),
        ("missing", "no team `missing`"),
    ] {
        let error = TeamConfig::find(&args, name).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
    assert_eq!(
        TeamConfig::names(&args_with(Value::Null, Value::Null)),
        [""; 0]
    );
    for id in ["../x", "a.b.c", "a/b.c", ".", "a."] {
        assert!(check_agent_id(id, "agent").is_err(), "{id}");
    }
}

fn caller() -> Caller {
    Caller {
        model: ModelSettings::from_name("sonnet", Some("diff")),
        rules: Arc::default(),
        can_edit: true,
        observed: false,
    }
}

/// One answer with a `team_ask` call for each `(agent, message)`. All have the same id,
/// as from some servers.
fn calls(requests: &[(&str, &str)]) -> LlmResponse {
    let calls = requests
        .iter()
        .flat_map(|(agent, message)| call("call", agent, message).tool_calls);
    LlmResponse {
        tool_calls: calls.collect(),
        ..Default::default()
    }
}

fn tool(name: &str, arguments: Value) -> LlmResponse {
    LlmResponse {
        tool_calls: vec![ToolCallRequest {
            id: "call".into(),
            name: name.into(),
            arguments: arguments.to_string(),
        }],
        ..Default::default()
    }
}

/// Answers its first request only when all others with the same barrier have one, too.
struct Together {
    barrier: Arc<tokio::sync::Barrier>,
    first: std::sync::atomic::AtomicBool,
    replies: Arc<MockBackend>,
}

impl Together {
    fn backend(barrier: &Arc<tokio::sync::Barrier>, replies: Vec<LlmResponse>) -> Box<Self> {
        Box::new(Self {
            barrier: Arc::clone(barrier),
            first: true.into(),
            replies: Arc::new(MockBackend::with_responses(replies)),
        })
    }
}

#[async_trait]
impl LlmBackend for Together {
    async fn send(
        &self,
        model: &str,
        messages: &[crate::llm::ChatMessage],
        tools: &[ToolSpec],
        stream: bool,
        on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        if self.first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.barrier.wait().await;
        }
        let reply = self.replies.send(model, messages, tools, stream, on_chunk);
        reply.await
    }
}

/// A lead with members that begin at the same time.
fn team_at_once(
    root: &Path,
    lead: &Arc<MockBackend>,
    members: Vec<(&str, Vec<LlmResponse>)>,
) -> Coder {
    let barrier = Arc::new(tokio::sync::Barrier::new(members.len()));
    let mut lead = coder(root, lead);
    let members = members.into_iter().map(|(name, replies)| {
        let mut member = coder(root, &Arc::new(MockBackend::new(["unused"])));
        member.backend = Together::backend(&barrier, replies);
        member.claims = Claims::new(Arc::clone(&lead.claims.workspace));
        member.undo_log = lead.undo_log.clone();
        member.agent_tools = true;
        member.tools.approvals = Arc::clone(&lead.tools.approvals);
        (name.to_string(), String::new(), member)
    });
    lead.tools.team = Some(Team::assemble(DEFAULT_TEAM, "teamlead", members.collect()));
    lead
}

async fn soon<T>(work: impl Future<Output = T>) -> T {
    let limit = std::time::Duration::from_secs(20);
    tokio::time::timeout(limit, work)
        .await
        .expect("the agents wait for each other")
}

/// The results of the calls in the last answer.
fn replies(backend: &MockBackend) -> Vec<String> {
    let requests = backend.requests.lock().unwrap();
    let last = requests.last().unwrap().iter();
    last.filter(|message| message.role == "tool")
        .map(|message| message.content.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn members_asked_in_one_answer_work_at_the_same_time() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        calls(&[("a", "1"), ("b", "2"), ("nobody", "3"), ("a", "4")]),
        text("Done."),
    ]));
    let members = vec![
        ("a", vec![text("one"), text("four")]),
        ("b", vec![text("two")]),
    ];
    let mut lead = team_at_once(temp.path(), &backend, members);
    assert_eq!(soon(lead.send("go")).await.unwrap(), "Done.");
    let replies = replies(&backend);
    assert_eq!((replies[0].as_str(), replies[1].as_str()), ("one", "two"));
    assert!(replies[2].contains("unknown team member"));
    assert_eq!(replies[3], "four");
    // The server can tell the calls apart again.
    let requests = backend.requests.lock().unwrap();
    let ids: HashSet<_> = requests[1]
        .iter()
        .flat_map(|message| &message.tool_calls)
        .map(|call| call.id.clone())
        .collect();
    assert_eq!(ids.len(), 4);
}

#[tokio::test]
async fn with_a_limit_of_one_the_requests_run_in_their_order() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        calls(&[("a", "1"), ("b", "2"), ("a", "3")]),
        text("Done."),
    ]));
    let mut lead = coder(temp.path(), &backend);
    lead.parallel_agents = 1;
    let working = Arc::new(Mutex::new(Vec::new()));
    struct Slow(Arc<Mutex<Vec<String>>>);
    #[async_trait]
    impl LlmBackend for Slow {
        async fn send(
            &self,
            _: &str,
            messages: &[crate::llm::ChatMessage],
            _: &[ToolSpec],
            _: bool,
            _: Option<Box<dyn FnMut(String) + Send>>,
        ) -> Result<LlmResponse> {
            let request = messages.last().unwrap().content.clone();
            let number = request.trim_end().chars().last().unwrap();
            self.0.lock().unwrap().push(format!("{number} begins"));
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            self.0.lock().unwrap().push(format!("{number} ends"));
            Ok(text("ok"))
        }
    }
    let member = |name: &str| {
        let mut member = coder(temp.path(), &backend);
        member.model.reminder = "sys".into();
        member.backend = Box::new(Slow(Arc::clone(&working)));
        (name.to_string(), String::new(), member)
    };
    let members = vec![member("a"), member("b")];
    lead.tools.team = Some(Team::assemble(DEFAULT_TEAM, "teamlead", members));
    lead.send("go").await.unwrap();
    assert_eq!(
        *working.lock().unwrap(),
        [
            "1 begins", "1 ends", "2 begins", "2 ends", "3 begins", "3 ends"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_of_the_same_file_are_all_kept_in_commits_of_their_own() {
    let temp = tempfile::tempdir().unwrap();
    gix::init(temp.path()).unwrap();
    let file = temp.path().join("list.txt");
    let lines = |marks: [&str; 3]| -> String {
        let numbered = marks.iter().enumerate();
        numbered
            .map(|(number, mark)| format!("line {number}{mark}\n"))
            .collect()
    };
    fs::write(&file, lines(["", "", ""])).unwrap();
    let repo = crate::repo::GitRepo::discover(temp.path()).unwrap();
    repo.commit(std::slice::from_ref(&file), "initial").unwrap();

    let edit = |number: usize| {
        let args = json!({"path": "list.txt", "old_text": format!("line {number}\n"),
            "new_text": format!("line {number}!\n")});
        tool("edit_file", args)
    };
    let block = text("### list.txt\n<<<<<<< SEARCH\nline 2\n=======\nline 2!\n>>>>>>> REPLACE");
    let backend = Arc::new(MockBackend::with_responses([
        calls(&[("a", "x"), ("b", "x"), ("c", "x")]),
        text("Done."),
    ]));
    let mut rules = Approvals::default();
    rules
        .add(&json!({"tools": {"edit_file": "always"}}), true)
        .unwrap();
    // Each writes something else first, and commits with a message of the model.
    let other = |name: &str| tool("write_file", json!({"path": name, "content": "x\n"}));
    let with_tools = |name: &str, number| {
        vec![
            other(name),
            edit(number),
            text("message"),
            text("edited"),
            text("message"),
        ]
    };
    rules
        .add(&json!({"tools": {"write_file": "always"}}), true)
        .unwrap();
    let members = vec![
        ("a", with_tools("a.txt", 0)),
        ("b", with_tools("b.txt", 1)),
        ("c", vec![block, text("message")]),
    ];
    let mut lead = team_at_once(temp.path(), &backend, members);
    lead.tools.approvals = Arc::new(rules);
    lead.repo = Some(repo.clone());
    lead.auto_commits = true;
    for member in &lead.tools.team.as_ref().unwrap().team().unwrap().members {
        let mut member = member.coder.lock().await;
        member.repo = Some(repo.clone());
        member.auto_commits = true;
    }
    assert_eq!(soon(lead.send("go")).await.unwrap(), "Done.");

    assert_eq!(fs::read_to_string(&file).unwrap(), lines(["!", "!", "!"]));
    assert!(repo.dirty_files().unwrap().is_empty());
    // The steps are in the order of the commits, so all of them can be taken back.
    let mut left = 3;
    while let Some(change) = lead.last_change() {
        assert!(!change.commits.is_empty(), "{change:?}");
        lead.undo(Some(change.id)).unwrap();
        assert!(repo.dirty_files().unwrap().is_empty());
        if change.files.iter().any(|file| file == "list.txt") {
            left -= 1;
            let text = fs::read_to_string(&file).unwrap();
            assert_eq!(text.matches('!').count(), left);
        }
    }
    assert_eq!(left, 0);
    assert!(!temp.path().join("a.txt").exists() && !temp.path().join("b.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn members_that_ask_each_other_at_the_same_time_do_not_wait_forever() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        calls(&[("a", "x"), ("b", "x")]),
        text("Done."),
    ]));
    let asks = |other: &str| vec![call("1", other, "?"), text("mine"), text("yours")];
    let mut lead = team_at_once(
        temp.path(),
        &backend,
        vec![("a", asks("b")), ("b", asks("a"))],
    );
    assert_eq!(soon(lead.send("go")).await.unwrap(), "Done.");
    let team = lead.tools.team.as_ref().unwrap().team().unwrap();
    assert!(team.waiting.pairs().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_cancelled_turn_the_members_can_be_asked_again() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        calls(&[("a", "x"), ("b", "x")]),
        calls(&[("a", "x"), ("b", "x")]),
        text("Done."),
    ]));
    let replies = || vec![text("ok")];
    let members = vec![("a", replies()), ("b", replies()), ("never asked", vec![])];
    let mut lead = team_at_once(temp.path(), &backend, members);
    let team = lead.tools.team.as_ref().unwrap().team().unwrap();
    // Both wait for the third one.
    let send = lead.send("go");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), send)
            .await
            .is_err()
    );
    lead.messages.clear();
    assert_eq!(soon(lead.send("go")).await.unwrap(), "Done.");
    assert_eq!(self::replies(&backend), ["ok", "ok"]);
    assert!(team.waiting.pairs().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_that_panics_does_not_take_the_others_with_it() {
    struct Panics;
    #[async_trait]
    impl LlmBackend for Panics {
        async fn send(
            &self,
            _: &str,
            _: &[crate::llm::ChatMessage],
            _: &[ToolSpec],
            _: bool,
            _: Option<Box<dyn FnMut(String) + Send>>,
        ) -> Result<LlmResponse> {
            panic!("a mistake in a member")
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        calls(&[("a", "x"), ("b", "x")]),
        text("Done."),
    ]));
    let mut lead = coder(temp.path(), &backend);
    let mut a = coder(temp.path(), &backend);
    a.backend = Box::new(Panics);
    let b = coder(temp.path(), &Arc::new(MockBackend::new(["fine"])));
    let members = vec![
        ("a".into(), String::new(), a),
        ("b".into(), String::new(), b),
    ];
    lead.tools.team = Some(Team::assemble(DEFAULT_TEAM, "teamlead", members));
    assert_eq!(soon(lead.send("go")).await.unwrap(), "Done.");
    let replies = replies(&backend);
    assert!(replies[0].contains("internal error"), "{replies:?}");
    assert_eq!(replies[1], "fine");
}
