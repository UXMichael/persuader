use super::*;
use crate::context::memory::MemoryStore;
use crate::context::rag::RagIndex;
use crate::llm::models::ModelSettings;
use crate::llm::{ChatMessage, LlmBackend, LlmResponse, MockBackend, ToolSpec};
use crate::tools::ToolExecutor;
use std::fs;
use std::time::Duration;
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};

const EDIT: &str =
    "### main.rs\n<<<<<<< SEARCH\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE";

/// A tool server whose single tool records its calls.
#[derive(Default)]
struct FakeTools {
    calls: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ToolExecutor for FakeTools {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "fs__read".into(),
            description: Some("Read a file".into()),
            parameters: json!({"type": "object"}),
        }]
    }

    fn display_name(&self, exposed_name: &str) -> Option<String> {
        (exposed_name == "fs__read").then(|| "fs/read".to_string())
    }

    async fn call(&self, _exposed_name: &str, args_json: &str) -> Result<String> {
        self.calls.lock().unwrap().push(args_json.to_string());
        Ok("file content".to_string())
    }

    fn describe(&self) -> String {
        "fs (1 tools)".to_string()
    }
}

/// Never answers, so a prompt turn runs until it is cancelled.
struct HangingBackend;

#[async_trait]
impl LlmBackend for HangingBackend {
    async fn send(
        &self,
        _model: &str,
        _messages: &[ChatMessage],
        _tools: &[ToolSpec],
        _stream: bool,
        _on_chunk: Option<Box<dyn FnMut(String) + Send>>,
    ) -> Result<LlmResponse> {
        std::future::pending().await
    }
}

struct TestSessions {
    backend: Option<Arc<MockBackend>>,
    tool_calls: Option<Arc<Mutex<Vec<String>>>>,
    auto_approve: bool,
    editor_servers: Mutex<Vec<Map<String, Value>>>,
    /// Backend of the team member `coder`; the session runs in team mode.
    team_member: Option<Arc<MockBackend>>,
    /// Model of the lead in team mode, which answers with the backend of the member.
    lead_model: Option<&'static str>,
    /// With memory notes and documents in folders of the project.
    knowledge: bool,
    agent_tools: bool,
    /// Where sessions are stored.
    sessions: Option<PathBuf>,
    /// Where the usage is written down.
    usage: Option<PathBuf>,
    /// State directory with the choices about `.mcp.json`, which is read when set.
    project_choices: Option<PathBuf>,
    profiles: Option<Arc<crate::profiles::Profiles>>,
}

impl TestSessions {
    fn new(backend: Option<Arc<MockBackend>>) -> Self {
        Self {
            profiles: None,
            backend,
            tool_calls: None,
            auto_approve: false,
            editor_servers: Mutex::new(Vec::new()),
            team_member: None,
            lead_model: None,
            knowledge: false,
            agent_tools: false,
            sessions: None,
            usage: None,
            project_choices: None,
        }
    }
}

#[async_trait(?Send)]
impl SessionFactory for TestSessions {
    fn sessions_dir(&self) -> Option<PathBuf> {
        self.sessions.clone()
    }

    fn usage_dir(&self) -> Option<PathBuf> {
        self.usage.clone()
    }

    fn project_mcp(&self, cwd: &Path, editor_mcp_servers: &Map<String, Value>) -> ProjectMcp {
        let Some(state) = &self.project_choices else {
            return ProjectMcp::default();
        };
        ProjectMcp::find(&[cwd.to_path_buf()], editor_mcp_servers, Some(state)).0
    }

    fn extensions(&self, cwd: &Path) -> Extensions {
        let Some(state) = &self.project_choices else {
            return Extensions::default();
        };
        let dir = persuader_extensions::project_dir(cwd);
        Extensions::read(&[(dir, persuader_extensions::Scope::Project)], Some(state))
    }

    async fn create(
        &self,
        cwd: &Path,
        folders: &[PathBuf],
        editor_mcp_servers: Map<String, Value>,
    ) -> Result<Coder> {
        self.editor_servers.lock().unwrap().push(editor_mcp_servers);
        let backend: Box<dyn LlmBackend> = match &self.backend {
            Some(backend) => Box::new(Arc::clone(backend)),
            None => Box::new(HangingBackend),
        };
        let mut coder = Coder::new(
            cwd.to_path_buf(),
            ModelSettings::from_name("sonnet", Some("diff")),
            backend,
            None,
        );
        coder.folders = crate::folders::Folders::open(cwd, folders, true).0;
        coder.auto_commits = false;
        coder.stream = true;
        coder.agent_tools = self.agent_tools;
        if let Some(profiles) = &self.profiles {
            let base = crate::profiles::Base {
                model: "sonnet",
                mode: "code",
                rules: &Arc::default(),
            };
            crate::profiles::setup(&mut coder, profiles, &base)?;
        }
        if self.knowledge {
            let dir = |name: &str| Some(cwd.join(name));
            coder.memory = Some(MemoryStore::new(dir("notes"), dir("user-notes")));
            coder.rag = Some(Arc::new(RagIndex::new(
                cwd.to_path_buf(),
                dir("docs"),
                dir("user-docs"),
                None,
            )));
        }
        if let Some(calls) = &self.tool_calls {
            coder.tools.mcp = Some(Box::new(FakeTools {
                calls: Arc::clone(calls),
            }));
        }
        Ok(coder)
    }

    fn team_names(&self) -> Vec<String> {
        vec!["default".into(), "web".into()]
    }

    fn team(&self, _name: Option<&str>) -> Result<Option<(TeamConfig, bool)>> {
        if self.team_member.is_none() {
            return Ok(None);
        }
        let mut lead = json!({"prompt": "Coordinate."});
        if let Some(model) = self.lead_model {
            lead["model"] = json!(model);
        }
        TeamConfig::parse(&json!({
            "lead": lead,
            "agents": {"coder": {"prompt": "Write code."}, "tester": {"prompt": "Test."}},
        }))
        .map(|team| Some((team, true)))
    }

    async fn finish(&self, coder: &mut Coder) -> Result<()> {
        let (Some(member), Some((config, _))) = (&self.team_member, self.team(None)?) else {
            return Ok(());
        };
        let args = <Args as clap::Parser>::try_parse_from(["persuader"])?;
        let member = Arc::clone(member);
        let backend = move |_: &str, _: persuader_models::config::LlmConfig| -> Box<dyn LlmBackend> {
            Box::new(Arc::clone(&member))
        };
        crate::team::setup(
            coder,
            &config,
            &crate::team::Defaults {
                args: &args,
                llm: &persuader_models::config::LlmConfig::default(),
                probe_context_window: false,
                notify: &|_| {},
                backend: &backend,
            },
        )
        .await;
        Ok(())
    }

    fn auto_approve(&self) -> bool {
        self.auto_approve
    }

    fn api_key_configured(&self) -> bool {
        true
    }
}

/// The editor side of the connection.
struct Client {
    writer: WriteHalf<DuplexStream>,
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
}

/// What the client saw until a response arrived.
#[derive(Default)]
struct Exchange {
    response: Value,
    updates: Vec<Value>,
    permission_requests: Vec<Value>,
}

impl Exchange {
    fn updates_of(&self, kind: &str) -> Vec<&Value> {
        self.updates
            .iter()
            .filter(|update| update["sessionUpdate"] == kind)
            .collect()
    }

    fn message_text(&self) -> String {
        self.updates_of("agent_message_chunk")
            .iter()
            .filter_map(|update| update["content"]["text"].as_str())
            .collect()
    }
}

impl Client {
    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
    }

    async fn request(&mut self, id: u64, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.lines.next_line())
            .await
            .expect("timed out waiting for the agent")
            .unwrap()
            .expect("the agent closed the connection");
        serde_json::from_str(&line).unwrap()
    }

    /// Reads until the response to request `id`, answering permission
    /// requests with `option` (`None` cancels them).
    async fn exchange(&mut self, id: u64, option: Option<&str>) -> Exchange {
        let mut exchange = Exchange::default();
        loop {
            let message = self.next().await;
            match message["method"].as_str() {
                Some("session/update") => {
                    exchange.updates.push(message["params"]["update"].clone())
                }
                Some("session/request_permission") => {
                    let outcome = match option {
                        Some(option) => json!({"outcome": "selected", "optionId": option}),
                        None => json!({"outcome": "cancelled"}),
                    };
                    self.send(json!({"jsonrpc": "2.0", "id": message["id"], "result": {"outcome": outcome}}))
                        .await;
                    exchange.permission_requests.push(message["params"].clone());
                }
                Some(other) => panic!("unexpected request {other}"),
                None if message["id"] == id => {
                    exchange.response = message;
                    return exchange;
                }
                None => panic!("unexpected response {message}"),
            }
        }
    }

    async fn new_session(&mut self, id: u64, cwd: &Path) -> String {
        self.request(id, "session/new", json!({"cwd": cwd, "mcpServers": []}))
            .await;
        let exchange = self.exchange(id, None).await;
        exchange.response["result"]["sessionId"]
            .as_str()
            .expect("session id")
            .to_string()
    }
}

/// Runs the agent with `factory` while `client` drives it.
async fn with_agent<F>(factory: &TestSessions, client: impl FnOnce(Client) -> F)
where
    F: std::future::Future<Output = ()>,
{
    let (client_side, agent_side) = tokio::io::duplex(1 << 20);
    let (agent_reader, agent_writer) = tokio::io::split(agent_side);
    let (client_reader, client_writer) = tokio::io::split(client_side);
    let client = client(Client {
        writer: client_writer,
        lines: BufReader::new(client_reader).lines(),
    });
    let (served, ()) = tokio::join!(serve(agent_reader, agent_writer, factory), client);
    served.unwrap();
}

fn file_uri(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

#[test]
fn file_uris_become_local_paths() {
    assert_eq!(
        file_uri_to_path("file:///home/me/src/main.rs"),
        Some(PathBuf::from("/home/me/src/main.rs"))
    );
    assert_eq!(
        file_uri_to_path("file:///C:/Users/me/My%20Project/lib.rs#L3-L9"),
        Some(PathBuf::from("C:/Users/me/My Project/lib.rs"))
    );
    assert_eq!(file_uri_to_path("https://example.com/a.rs"), None);
    assert_eq!(file_uri_to_path("file://"), None);
}

#[test]
fn editor_mcp_servers_use_the_config_format() {
    let servers = editor_mcp_servers(&json!([
        {"name": "idea", "command": "java", "args": ["-jar", "mcp.jar"], "env": [{"name": "PORT", "value": "64342"}]},
        {"type": "http", "name": "web", "url": "http://127.0.0.1:64522/stream", "headers": [{"name": "Authorization", "value": "Bearer x"}]},
        {"type": "sse", "name": "events", "url": "http://127.0.0.1:64522/sse", "headers": []},
        {"command": "nameless"},
    ]));
    let parsed = crate::mcp::parse_mcp_config(&Value::Object(servers)).unwrap();
    assert_eq!(parsed.len(), 3);
    assert_eq!(
        parsed["idea"],
        crate::mcp::McpServerConfig::Stdio {
            command: "java".into(),
            args: vec!["-jar".into(), "mcp.jar".into()],
            env: [("PORT".to_string(), "64342".to_string())].into(),
            cwd: None,
        }
    );
    assert_eq!(
        parsed["web"],
        crate::mcp::McpServerConfig::Http {
            url: "http://127.0.0.1:64522/stream".into(),
            headers: [("Authorization".to_string(), "Bearer x".to_string())].into(),
            oauth: None,
        }
    );
    assert!(matches!(
        parsed["events"],
        crate::mcp::McpServerConfig::Sse { .. }
    ));
}

#[test]
fn prompt_blocks_become_text_and_chat_files() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("main.rs");
    fs::write(&file, "fn main() {}\n").unwrap();
    let input = prompt_input(&[
        json!({"type": "text", "text": "Explain"}),
        json!({"type": "resource_link", "uri": file_uri(&file), "name": "main.rs"}),
        json!({"type": "resource", "resource": {"uri": "zed:///selection", "text": "let x = 1;"}}),
        json!({"type": "image", "data": "", "mimeType": "image/png"}),
    ]);
    assert_eq!(
        input.files,
        vec![file_uri_to_path(&file_uri(&file)).unwrap()]
    );
    assert_eq!(
        input.text,
        "Explain\n\nzed:///selection\n```\nlet x = 1;\n```"
    );
}

#[tokio::test]
async fn initialize_and_session_modes() {
    let temp = tempfile::tempdir().unwrap();
    let factory = TestSessions::new(Some(Arc::new(MockBackend::new(Vec::<String>::new()))));
    with_agent(&factory, |mut client| async move {
        client
            .request(1, "initialize", json!({"protocolVersion": 1, "clientCapabilities": {}}))
            .await;
        let init = client.exchange(1, None).await.response;
        assert_eq!(init["result"]["protocolVersion"], 1);
        assert_eq!(init["result"]["agentInfo"]["name"], "persuader");
        assert_eq!(init["result"]["authMethods"], json!([]));

        client
            .request(
                2,
                "session/new",
                json!({"cwd": temp.path(), "mcpServers": [{"name": "idea", "command": "idea-mcp", "args": [], "env": []}]}),
            )
            .await;
        let new = client.exchange(2, None).await.response;
        let session = new["result"]["sessionId"].as_str().unwrap().to_string();
        assert_eq!(new["result"]["modes"]["currentModeId"], "code");
        assert_eq!(
            new["result"]["modes"]["availableModes"].as_array().unwrap().len(),
            3
        );

        client
            .request(3, "session/set_mode", json!({"sessionId": session, "modeId": "ask"}))
            .await;
        assert_eq!(client.exchange(3, None).await.response["result"], json!({}));
        client
            .request(4, "session/set_mode", json!({"sessionId": session, "modeId": "yolo"}))
            .await;
        assert_eq!(client.exchange(4, None).await.response["error"]["code"], rpc::INVALID_PARAMS);
        client
            .request(5, "session/prompt", json!({"sessionId": "nope", "prompt": []}))
            .await;
        assert_eq!(client.exchange(5, None).await.response["error"]["code"], rpc::INVALID_PARAMS);
        client.request(6, "session/load", json!({})).await;
        assert_eq!(client.exchange(6, None).await.response["error"]["code"], METHOD_NOT_FOUND);
        client
            .request(7, "session/new", json!({"cwd": temp.path().join("missing"), "mcpServers": []}))
            .await;
        assert_eq!(client.exchange(7, None).await.response["error"]["code"], rpc::INVALID_PARAMS);
    })
    .await;
    let servers = factory.editor_servers.lock().unwrap();
    assert_eq!(servers[0]["idea"]["command"], "idea-mcp");
}

#[tokio::test]
async fn prompt_streams_the_reply_and_reports_edits() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("main.rs");
    fs::write(&file, "fn old() {}\n").unwrap();
    let backend = Arc::new(MockBackend::new([EDIT]));
    let factory = TestSessions::new(Some(Arc::clone(&backend)));
    let uri = file_uri(&file);
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [
                    {"type": "text", "text": "Rename old to new"},
                    {"type": "resource_link", "uri": uri, "name": "main.rs"},
                ]}),
            )
            .await;
        let exchange = client.exchange(2, None).await;
        assert_eq!(exchange.response["result"]["stopReason"], "end_turn");
        assert!(exchange.message_text().contains("fn new() {}"));
        let edits = exchange.updates_of("tool_call");
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0]["kind"], "edit");
        assert_eq!(edits[0]["title"], "Edit main.rs");
        assert_eq!(edits[0]["content"][0]["type"], "diff");
        assert_eq!(edits[0]["content"][0]["oldText"], "fn old() {}\n");
        assert_eq!(edits[0]["content"][0]["newText"], "fn new() {}\n");
        assert_eq!(
            fs::read_to_string(temp.path().join("main.rs")).unwrap(),
            "fn new() {}\n"
        );
    })
    .await;
    // The linked file was added to the chat, so the model saw its content.
    let requests = backend.requests.lock().unwrap();
    assert!(
        requests[0]
            .iter()
            .any(|message| message.content.contains("fn old() {}"))
    );
}

fn tool_reply(id: &str) -> LlmResponse {
    LlmResponse {
        tool_calls: vec![ToolCallRequest {
            id: id.into(),
            name: "fs__read".into(),
            arguments: "{\"path\":\"main.rs\"}".into(),
        }],
        ..Default::default()
    }
}

fn text_reply(text: &str) -> LlmResponse {
    LlmResponse {
        text: text.into(),
        ..Default::default()
    }
}

fn call_reply(id: &str, name: &str, arguments: Value) -> LlmResponse {
    LlmResponse {
        tool_calls: vec![ToolCallRequest {
            id: id.into(),
            name: name.into(),
            arguments: arguments.to_string(),
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn commands_ask_every_time_and_reading_does_not() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("main.rs"), "fn main() {}\n").unwrap();
    let command = json!({"command": "echo made > made.txt"});
    let backend = Arc::new(MockBackend::with_responses([
        call_reply("call_1", "read_file", json!({"path": "main.rs"})),
        call_reply("call_2", "run_command", command.clone()),
        call_reply("call_3", "run_command", command),
        text_reply("ok"),
    ]));
    let mut factory = TestSessions::new(Some(Arc::clone(&backend)));
    factory.agent_tools = true;
    // `--yes-always` and `--brave` do not cover commands.
    factory.auto_approve = true;
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "run it"}]}),
            )
            .await;
        let exchange = client.exchange(2, Some("reject_once")).await;
        assert_eq!(exchange.permission_requests.len(), 2);
        let request = &exchange.permission_requests[0];
        assert_eq!(
            request["toolCall"]["title"],
            "Run command: echo made > made.txt"
        );
        // It writes to a file, so no rule can allow it.
        assert!(request["toolCall"]["_meta"].is_null());
        let options = request["options"].as_array().unwrap();
        assert!(options.iter().all(|option| option["kind"] != "allow_always"));
        let calls = exchange.updates_of("tool_call");
        assert_eq!(calls[0]["title"], "read_file main.rs");
        assert_eq!(calls[0]["kind"], "read");
        assert_eq!(calls[1]["kind"], "execute");
        let results = exchange.updates_of("tool_call_update");
        assert_eq!(results[0]["status"], "completed");
        assert_eq!(results[1]["status"], "failed");
        assert!(!temp.path().join("made.txt").exists());
    })
    .await;
    let requests = backend.requests.lock().unwrap();
    assert!(requests[1].last().unwrap().content.ends_with("fn main() {}\n"));
}

#[tokio::test]
async fn edits_by_tools_show_their_diff_in_the_question_and_the_result() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("main.rs"), "fn old() {}\n").unwrap();
    let write = |path: &str| json!({"path": path, "content": "new\n"});
    let backend = Arc::new(MockBackend::with_responses([
        call_reply("call_1", "write_file", write("main.rs")),
        call_reply("call_2", "write_file", write("other.rs")),
        call_reply("call_3", "write_file", write(".env")),
        text_reply("ok"),
    ]));
    let mut factory = TestSessions::new(Some(backend));
    factory.agent_tools = true;
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "write"}]}),
            )
            .await;
        let exchange = client.exchange(2, Some("allow_always")).await;
        // "Allow all edits" covers the second one, but not the private file.
        assert_eq!(exchange.permission_requests.len(), 2);
        let request = &exchange.permission_requests[0];
        let call = &request["toolCall"];
        assert_eq!(call["title"], "Edit main.rs");
        assert_eq!(call["kind"], "edit");
        assert_eq!(call["content"][0]["oldText"], "fn old() {}\n");
        assert_eq!(call["content"][0]["newText"], "new\n");
        assert_eq!(request["options"][1]["name"], "Allow all edits");
        let private = &exchange.permission_requests[1]["options"];
        assert!(private.as_array().unwrap().iter().all(|it| it["kind"] != "allow_always"));
        // One entry per call, not another one for the change.
        assert_eq!(exchange.updates_of("tool_call").len(), 3);
        let result = &exchange.updates_of("tool_call_update")[0];
        assert_eq!(result["status"], "completed");
        assert_eq!(result["content"][0]["type"], "diff");
        assert_eq!(result["content"][1]["content"]["text"], "Changed main.rs.");
    })
    .await;
}

#[tokio::test]
async fn rejected_tool_calls_do_not_run() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1"),
        text_reply("ok"),
    ]));
    let mut factory = TestSessions::new(Some(Arc::clone(&backend)));
    let calls = Arc::new(Mutex::new(Vec::new()));
    factory.tool_calls = Some(Arc::clone(&calls));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "read it"}]}),
            )
            .await;
        let exchange = client.exchange(2, Some("reject_once")).await;
        assert_eq!(exchange.response["result"]["stopReason"], "end_turn");
        assert_eq!(exchange.permission_requests.len(), 1);
        let request = &exchange.permission_requests[0];
        let tool_call = &exchange.updates_of("tool_call")[0];
        assert_eq!(request["toolCall"]["toolCallId"], tool_call["toolCallId"]);
        assert_eq!(tool_call["title"], "fs/read");
        assert_eq!(request["toolCall"]["rawInput"]["path"], "main.rs");
        assert_eq!(
            request["toolCall"]["_meta"]["persuader"]["approvals"],
            json!({"tools": {"fs/read": "always"}})
        );
        let result = &exchange.updates_of("tool_call_update")[0];
        assert_eq!(result["status"], "failed");
    })
    .await;
    assert!(calls.lock().unwrap().is_empty());
    let requests = backend.requests.lock().unwrap();
    assert!(
        requests[1]
            .iter()
            .any(|message| message.content == TOOL_DECLINED)
    );
}

#[tokio::test]
async fn always_allowed_tools_are_not_asked_again() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1"),
        tool_reply("call_2"),
        text_reply("ok"),
    ]));
    let mut factory = TestSessions::new(Some(backend));
    let calls = Arc::new(Mutex::new(Vec::new()));
    factory.tool_calls = Some(Arc::clone(&calls));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "read twice"}]}),
            )
            .await;
        let exchange = client.exchange(2, Some("allow_always")).await;
        assert_eq!(exchange.permission_requests.len(), 1);
        let results = exchange.updates_of("tool_call_update");
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|result| result["status"] == "completed"));
        assert_eq!(results[0]["content"][0]["content"]["text"], "file content");
    })
    .await;
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn auto_approve_skips_the_permission_request() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::with_responses([
        tool_reply("call_1"),
        text_reply("ok"),
    ]));
    let mut factory = TestSessions::new(Some(backend));
    factory.auto_approve = true;
    let calls = Arc::new(Mutex::new(Vec::new()));
    factory.tool_calls = Some(Arc::clone(&calls));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "read"}]}),
            )
            .await;
        let exchange = client.exchange(2, None).await;
        assert!(exchange.permission_requests.is_empty());
    })
    .await;
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn cancel_ends_the_turn_with_cancelled() {
    let temp = tempfile::tempdir().unwrap();
    let factory = TestSessions::new(None);
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(2, "session/prompt", json!({"sessionId": session, "prompt": [{"type": "text", "text": "hang"}]}))
            .await;
        client
            .send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}))
            .await;
        let exchange = client.exchange(2, None).await;
        assert_eq!(exchange.response["result"]["stopReason"], "cancelled");
    })
    .await;
}

#[tokio::test]
async fn a_closed_connection_ends_the_running_turn() {
    let temp = tempfile::tempdir().unwrap();
    let factory = TestSessions::new(None);
    let agent = with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "hang"}]}),
            )
            .await;
        // Dropping the client closes the connection.
    });
    tokio::time::timeout(Duration::from_secs(10), agent)
        .await
        .expect("the agent kept working for a client that is gone");
}

#[tokio::test]
async fn team_members_work_as_thoughts_and_ask_the_editor_for_their_tools() {
    let temp = tempfile::tempdir().unwrap();
    let lead = Arc::new(MockBackend::with_responses([
        LlmResponse {
            tool_calls: vec![ToolCallRequest {
                id: "call_1".into(),
                name: crate::team::TOOL.into(),
                arguments: json!({"agent": "coder", "message": "Read main.rs"}).to_string(),
            }],
            ..Default::default()
        },
        text_reply("The coder read it."),
    ]));
    let member = Arc::new(MockBackend::with_responses([
        tool_reply("call_2"),
        text_reply("main.rs holds file content"),
    ]));
    let mut factory = TestSessions::new(Some(Arc::clone(&lead)));
    let calls = Arc::new(Mutex::new(Vec::new()));
    factory.tool_calls = Some(Arc::clone(&calls));
    factory.team_member = Some(Arc::clone(&member));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "read main.rs"}]}),
            )
            .await;
        let exchange = client.exchange(2, Some("allow_once")).await;
        assert_eq!(exchange.response["result"]["stopReason"], "end_turn");
        // The member's tool call asked the editor, under the member's call id.
        assert_eq!(exchange.permission_requests.len(), 1);
        let tool_calls = exchange.updates_of("tool_call");
        assert_eq!(tool_calls.len(), 2);
        assert_eq!(tool_calls[0]["title"], crate::team::TOOL);
        assert_eq!(tool_calls[1]["title"], "fs/read");
        assert_eq!(
            exchange.permission_requests[0]["toolCall"]["toolCallId"],
            tool_calls[1]["toolCallId"]
        );
        // Both calls end: the member's first, then the lead's team_ask.
        let results = exchange.updates_of("tool_call_update");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["toolCallId"], tool_calls[1]["toolCallId"]);
        assert_eq!(results[1]["toolCallId"], tool_calls[0]["toolCallId"]);
        assert!(results.iter().all(|result| result["status"] == "completed"));
        assert_eq!(
            results[1]["content"][0]["content"]["text"],
            "main.rs holds file content"
        );
        let thoughts: String = exchange
            .updates_of("agent_thought_chunk")
            .iter()
            .filter_map(|update| update["content"]["text"].as_str())
            .collect();
        assert!(thoughts.contains("[teamlead → coder]"), "{thoughts}");
        assert!(
            thoughts.contains("main.rs holds file content"),
            "{thoughts}"
        );
        let message = exchange.message_text();
        assert!(message.contains("The coder read it."), "{message}");
        assert!(!message.contains("main.rs holds file content"), "{message}");
    })
    .await;
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn members_that_work_at_the_same_time_keep_their_calls_apart() {
    let temp = tempfile::tempdir().unwrap();
    let ask = |agent: &str| ToolCallRequest {
        id: "call".into(),
        name: crate::team::TOOL.into(),
        arguments: json!({"agent": agent, "message": "Read main.rs"}).to_string(),
    };
    let lead = Arc::new(MockBackend::with_responses([
        LlmResponse {
            tool_calls: vec![ask("coder"), ask("tester")],
            ..Default::default()
        },
        text_reply("Both read it."),
    ]));
    // Both members use the same ids.
    let member = Arc::new(MockBackend::with_responses([
        tool_reply("call"),
        tool_reply("call"),
        text_reply("ok"),
        text_reply("ok"),
    ]));
    let mut factory = TestSessions::new(Some(Arc::clone(&lead)));
    let calls = Arc::new(Mutex::new(Vec::new()));
    factory.tool_calls = Some(Arc::clone(&calls));
    factory.team_member = Some(Arc::clone(&member));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client
            .request(
                2,
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "read"}]}),
            )
            .await;
        let exchange = client.exchange(2, Some("allow_once")).await;
        assert_eq!(exchange.response["result"]["stopReason"], "end_turn");
        let tool_calls = exchange.updates_of("tool_call");
        assert_eq!(tool_calls.len(), 4);
        let results = exchange.updates_of("tool_call_update");
        assert_eq!(results.len(), 4);
        for call in &tool_calls {
            let of_call = results
                .iter()
                .filter(|result| result["toolCallId"] == call["toolCallId"]);
            assert_eq!(of_call.count(), 1, "{call}");
        }
        assert!(tool_calls[0].get("_meta").is_none());
        let agent = |value: &Value| value["_meta"]["persuader"]["agent"].clone();
        let mut asked = Vec::new();
        for request in &exchange.permission_requests {
            let request = &request["toolCall"];
            let call = tool_calls
                .iter()
                .find(|call| call["toolCallId"] == request["toolCallId"])
                .unwrap();
            assert_eq!(agent(call), agent(request));
            asked.push(agent(request).as_str().unwrap().to_string());
        }
        asked.sort();
        assert_eq!(asked, ["coder", "tester"]);
    })
    .await;
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn chat_files_can_be_listed_added_protected_and_dropped() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("src")).unwrap();
    fs::create_dir_all(temp.path().join("node_modules")).unwrap();
    fs::write(temp.path().join("main.rs"), "fn old() {}\n").unwrap();
    fs::write(temp.path().join("src/a b.rs"), "12345678").unwrap();
    fs::write(temp.path().join("image.png"), [0xff, 0xfe, 0x00]).unwrap();
    fs::write(temp.path().join("node_modules/x.js"), "").unwrap();
    let backend = Arc::new(MockBackend::new([EDIT, "ok"]));
    let factory = TestSessions::new(Some(Arc::clone(&backend)));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        let mut id = 1;
        let mut call = async |method: &str, mut params: Value| {
            id += 1;
            params["sessionId"] = json!(session);
            client.request(id, method, params).await;
            client.exchange(id, None).await.response
        };
        let project = call("_persuader/files/project", json!({})).await;
        assert_eq!(
            project["result"]["paths"],
            json!(["image.png", "main.rs", "src/a b.rs"])
        );

        let absolute = temp.path().join("src").join("a b.rs");
        let added = call("_persuader/files/add", json!({"paths": [absolute]})).await;
        let file = json!({"path": "src/a b.rs", "readOnly": false, "tokens": 2});
        assert_eq!(added["result"]["files"], json!([file]));

        // One unusable file: nothing is added.
        for bad in ["image.png", "missing.rs", "src"] {
            let paths = json!({"paths": ["main.rs", bad]});
            let error = call("_persuader/files/add", paths).await;
            assert_eq!(error["error"]["code"], rpc::INVALID_PARAMS, "{error}");
        }
        let listed = call("_persuader/files/list", json!({})).await;
        assert_eq!(listed["result"]["files"], json!([file]));

        // The model cannot edit a read-only file.
        let read_only = json!({"paths": ["main.rs"], "readOnly": true});
        let added = call("_persuader/files/add", read_only).await;
        assert_eq!(added["result"]["files"][1]["readOnly"], true);
        let prompt = json!({"prompt": [{"type": "text", "text": "Rename"}]});
        call("session/prompt", prompt).await;
        let content = fs::read_to_string(temp.path().join("main.rs")).unwrap();
        assert_eq!(content, "fn old() {}\n");

        let both = json!({"paths": ["main.rs", "src/a b.rs"]});
        let dropped = call("_persuader/files/drop", both).await;
        assert_eq!(dropped["result"]["files"], json!([]));

        let unknown = call("_persuader/files/rename", json!({})).await;
        assert_eq!(unknown["error"]["code"], METHOD_NOT_FOUND);
        let invalid = call("_persuader/files/add", json!({"paths": [1]})).await;
        assert_eq!(invalid["error"]["code"], rpc::INVALID_PARAMS);
    })
    .await;
    let requests = backend.requests.lock().unwrap();
    assert!(
        requests[0]
            .iter()
            .any(|message| message.content.contains("main.rs (read-only)"))
    );
}

#[test]
fn project_files_follow_git() {
    let temp = tempfile::tempdir().unwrap();
    let root = std::path::absolute(temp.path()).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    git(&["init", "-q"]);
    fs::create_dir(root.join("sub")).unwrap();
    for file in ["gone.rs", "sub/tracked.rs", "sub/new.rs", "sub/secret.log"] {
        fs::write(root.join(file), "x").unwrap();
    }
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    git(&["add", "gone.rs", "sub/tracked.rs"]);
    fs::remove_file(root.join("gone.rs")).unwrap();
    let repo = GitRepo::discover(&root).unwrap();
    assert_eq!(
        files::project_files(&root, Some(&repo)),
        [".gitignore", "sub/new.rs", "sub/tracked.rs"]
    );
    // A session in a subfolder sees that folder only.
    assert_eq!(
        files::project_files(&root.join("sub"), Some(&repo)),
        ["new.rs", "tracked.rs"]
    );
}

#[tokio::test]
async fn a_session_works_in_additional_directories() {
    let temp = tempfile::tempdir().unwrap();
    let library = tempfile::tempdir().unwrap();
    let button = library.path().join("button.rs");
    fs::write(&button, "x").unwrap();
    let factory = TestSessions::new(None);
    with_agent(&factory, |mut client| async move {
        client.request(1, "initialize", json!({"protocolVersion": 1})).await;
        let answer = client.exchange(1, None).await.response;
        let session = &answer["result"]["agentCapabilities"]["sessionCapabilities"];
        assert!(session["additionalDirectories"].is_object());
        let mut open = async |id: u64, folders: Value| {
            let params =
                json!({"cwd": temp.path(), "mcpServers": [], "additionalDirectories": folders});
            client.request(id, "session/new", params).await;
            client.exchange(id, None).await.response
        };
        let refused = open(2, json!(["library"])).await;
        assert_eq!(refused["error"]["code"], rpc::INVALID_PARAMS);
        let opened = open(3, json!([library.path()])).await;
        let params = json!({"sessionId": opened["result"]["sessionId"]});
        client.request(4, "_persuader/files/project", params).await;
        let files = client.exchange(4, None).await.response;
        assert_eq!(files["result"]["paths"], json!([model_path(&button)]));
    })
    .await;
}

#[tokio::test]
async fn an_edit_can_be_undone_once() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("main.rs");
    fs::write(&file, "fn old() {}\n").unwrap();
    let factory = TestSessions::new(Some(Arc::new(MockBackend::new([EDIT]))));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        let mut id = 1;
        let mut call = async |method: &str, mut params: Value| {
            id += 1;
            params["sessionId"] = json!(session);
            client.request(id, method, params).await;
            client.exchange(id, None).await.response
        };
        let none = call("_persuader/undo/next", json!({})).await;
        assert_eq!(none["result"], json!({"change": null}));
        let prompt = json!({"prompt": [{"type": "text", "text": "Rename"}]});
        call("session/prompt", prompt).await;
        let next = call("_persuader/undo/next", json!({})).await;
        let change = &next["result"]["change"];
        assert_eq!(change["files"], json!(["main.rs"]));
        assert_eq!(change["commit"], Value::Null);
        let run = json!({"id": change["id"]});
        let undone = call("_persuader/undo/run", run.clone()).await;
        assert_eq!(undone["result"], json!({"undone": change, "change": null}));
        assert_eq!(fs::read_to_string(&file).unwrap(), "fn old() {}\n");
        let again = call("_persuader/undo/run", run).await;
        assert_eq!(again["error"]["code"], rpc::INTERNAL_ERROR);
    })
    .await;
}

#[tokio::test]
async fn slash_commands_are_announced_and_run_without_the_model() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("a_b.rs"), "x").unwrap();
    let backend = Arc::new(MockBackend::new(["answer"]));
    let factory = TestSessions::new(Some(Arc::clone(&backend)));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        let mut id = 1;
        let mut say = async |text: &str| {
            id += 1;
            let prompt = json!([{"type": "text", "text": text}]);
            let params = json!({"sessionId": session, "prompt": prompt});
            client.request(id, "session/prompt", params).await;
            client.exchange(id, None).await
        };
        let first = say("/add a_b.rs").await;
        let announced = first.updates[0]["availableCommands"].as_array().unwrap();
        assert!(
            announced
                .iter()
                .any(|command| command["name"] == "add" && command["input"]["hint"].is_string())
        );
        assert!(!announced.iter().any(|command| command["name"] == "run"));
        assert_eq!(first.message_text(), "Added a\\_b.rs.");
        assert_eq!(say("/ls").await.message_text(), "a\\_b.rs");
        assert!(say("/help").await.message_text().starts_with("```\n/add"));

        let mode = say("/ask").await;
        let update = mode.updates_of("current_mode_update");
        assert_eq!(update[0]["currentModeId"], "ask");

        let run = say("/run echo hi").await;
        assert!(run.message_text().contains("only in the terminal"));
        // A failed command ends neither the turn with an error nor the agent.
        let commit = say("/commit").await;
        assert_eq!(commit.message_text(), "Git is unavailable.");
        assert_eq!(commit.response["result"]["stopReason"], "end_turn");
        // No command, so it goes to the model.
        say("/home/me/x.rs is broken").await;
    })
    .await;
    assert_eq!(backend.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn notes_and_documents_can_be_managed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in ["notes", "import/sub"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    // Made by hand, so its name is no slug.
    fs::write(root.join("notes/My Note.md"), "# By hand\n\nText").unwrap();
    fs::write(
        root.join("import/guide.md"),
        "# Guide\n\nInstall the turbine.",
    )
    .unwrap();
    fs::write(root.join("import/sub/guide.md"), "# Other\n\nNothing here.").unwrap();
    let mut factory = TestSessions::new(None);
    factory.knowledge = true;
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, root).await;
        let mut id = 1;
        let mut call = async |method: &str, mut params: Value| {
            id += 1;
            params["sessionId"] = json!(session);
            client
                .request(id, &format!("_persuader/{method}"), params)
                .await;
            client.exchange(id, None).await.response
        };
        let new = json!({"scope": "user", "description": "Use tabs", "text": "Tabs, always."});
        let written = call("memory/write", new.clone()).await;
        assert_eq!(written["result"]["name"], "use-tabs");
        // A new note never replaces another one, an edit does.
        let again = call("memory/write", new).await;
        assert_eq!(again["error"]["code"], rpc::INVALID_PARAMS);
        let edit = json!({"scope": "user", "name": "use-tabs", "description": "Use spaces", "text": "Spaces."});
        call("memory/write", edit).await;
        let read = call("memory/read", json!({"scope": "user", "name": "use-tabs"})).await;
        assert_eq!(
            read["result"],
            json!({"description": "Use spaces", "text": "Spaces."})
        );
        let found = call("memory/search", json!({"query": "spaces"})).await;
        assert_eq!(found["result"]["notes"][0]["name"], "use-tabs");
        assert_eq!(found["result"]["semantic"], false);
        // Only the scope that was asked for.
        let other = call("memory/delete", json!({"scope": "project", "name": "use-tabs"})).await;
        assert!(other["error"].is_object());
        let by_hand = json!({"scope": "project", "name": "My Note"});
        assert!(call("memory/delete", by_hand).await["result"].is_object());
        let notes = call("memory/list", json!({})).await;
        assert_eq!(notes["result"]["notes"].as_array().unwrap().len(), 1);

        let add = json!({"scope": "project", "paths": ["import"]});
        assert_eq!(call("docs/add", add).await["result"]["added"], 2);
        let bad = json!({"scope": "project", "paths": ["missing.md"]});
        assert!(call("docs/add", bad).await["error"].is_object());
        let found = call("docs/search", json!({"query": "turbine"})).await;
        let text = found["result"]["excerpts"][0]["text"].as_str().unwrap();
        assert!(text.contains("turbine"));
        // Not the file with this name in a subfolder.
        let vague = call("docs/delete", json!({"scope": "project", "name": "guide.md"})).await;
        assert_eq!(vague["error"]["code"], rpc::INVALID_PARAMS);
        let exact = json!({"scope": "project", "name": "import/guide.md"});
        assert!(call("docs/delete", exact).await["result"].is_object());
        let documents = call("docs/list", json!({})).await;
        let documents = documents["result"]["documents"].as_array().unwrap();
        assert_eq!(documents.len(), 1);
        assert_eq!(documents[0]["name"], "import/sub/guide.md");
        assert_eq!(documents[0]["area"], "import");

        let add = json!({"scope": "project", "area": "sap", "paths": ["import/sub"]});
        assert_eq!(call("docs/add", add).await["result"]["added"], 1);
        let listed = call("docs/list", json!({})).await;
        let areas = json!([{"name": "import", "documents": 1}, {"name": "sap", "documents": 1}]);
        assert_eq!(listed["result"]["areas"], areas);
        let found = call("docs/search", json!({"query": "guide", "area": "sap"})).await;
        for excerpt in found["result"]["excerpts"].as_array().unwrap() {
            let location = excerpt["location"].as_str().unwrap();
            assert!(location.contains("docs/sap/"), "{location}");
        }
        let outside = json!({"scope": "project", "area": "..", "paths": ["import/sub"]});
        let refused = call("docs/add", outside).await;
        assert_eq!(refused["error"]["code"], rpc::INVALID_PARAMS);
    })
    .await;
}

#[tokio::test]
async fn clients_see_the_team_and_manage_the_documents_of_its_agents() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("guide.md"), "# Guide\n\nInstall the turbine.").unwrap();
    let mut factory = TestSessions::new(None);
    factory.knowledge = true;
    factory.team_member = Some(Arc::new(MockBackend::new(Vec::<String>::new())));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, root).await;
        let mut id = 1;
        let mut call = async |method: &str, mut params: Value| {
            id += 1;
            params["sessionId"] = json!(session);
            client
                .request(id, &format!("_persuader/{method}"), params)
                .await;
            client.exchange(id, None).await.response
        };
        let add = json!({"scope": "project", "agent": "coder", "paths": ["guide.md"]});
        assert_eq!(call("docs/add", add).await["result"]["added"], 1);
        // They are not among those that all agents share.
        let shared = call("docs/list", json!({})).await;
        assert_eq!(shared["result"]["documents"], json!([]));
        let own = call("docs/list", json!({"agent": "coder"})).await;
        assert_eq!(own["result"]["documents"][0]["name"], "guide.md");
        // The name is a part of a path.
        let outside = json!({"scope": "project", "agent": "../..", "paths": ["guide.md"]});
        let refused = call("docs/add", outside).await;
        assert_eq!(refused["error"]["code"], rpc::INVALID_PARAMS);

        let shown = call("team/get", json!({})).await;
        assert_eq!(shown["result"]["teams"], json!(["default", "web"]));
        let team = &shown["result"]["team"];
        assert_eq!(team["name"], "default");
        assert_eq!(team["enabled"], true);
        assert_eq!(team["running"], true);
        assert_eq!(team["agents"][0]["lead"], true);
        assert_eq!(team["agents"][1]["name"], "coder");
        assert_eq!(team["agents"][1]["prompt"], "Write code.");
        assert_eq!(team["agents"][1]["documents"][0]["name"], "guide.md");

        let delete = json!({"scope": "project", "agent": "coder", "name": "guide.md"});
        assert!(call("docs/delete", delete).await["result"].is_object());
        let own = call("docs/list", json!({"agent": "coder"})).await;
        assert_eq!(own["result"]["documents"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn sessions_are_listed_continued_and_deleted() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("main.rs"), "fn old() {}\n").unwrap();
    let backend = Arc::new(MockBackend::new([EDIT, "It is done.", "Yes."]));
    let mut factory = TestSessions::new(Some(Arc::clone(&backend)));
    factory.sessions = Some(temp.path().join("sessions"));
    let prompt = |session: &str, text: &str| json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});

    let stored = Mutex::new(String::new());
    with_agent(&factory, |mut client| {
        let (project, stored) = (&project, &stored);
        async move {
            let session = client.new_session(1, project).await;
            // Nothing was said in this one, so it is not stored.
            client.new_session(2, project).await;
            let add = json!({"sessionId": session, "paths": ["main.rs"]});
            client.request(3, "_persuader/files/add", add).await;
            client.exchange(3, None).await;
            for (id, text) in [(4, "Rename old\nplease"), (5, "Done?")] {
                client
                    .request(id, "session/prompt", prompt(&session, text))
                    .await;
                client.exchange(id, None).await;
            }
            let mode = json!({"sessionId": session, "modeId": "ask"});
            client.request(6, "session/set_mode", mode).await;
            client.exchange(6, None).await;
            let model = json!({"sessionId": session, "configId": "model", "value": "work/gpt"});
            client.request(7, "session/set_config_option", model).await;
            client.exchange(7, None).await;
            *stored.lock().unwrap() = session;
        }
    })
    .await;

    // Another process of the agent.
    let session = stored.into_inner().unwrap();
    with_agent(&factory, |mut client| async move {
        let mut id = 0;
        let mut call = async |method: &str, params: Value| {
            id += 1;
            client.request(id, method, params).await;
            client.exchange(id, None).await
        };
        let initialized = call("initialize", json!({})).await.response;
        assert_eq!(
            initialized["result"]["agentCapabilities"]["loadSession"],
            true
        );
        let listed = call("session/list", json!({"cwd": project})).await.response;
        let listed = listed["result"]["sessions"].as_array().unwrap().clone();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["sessionId"], json!(session));
        assert_eq!(listed[0]["title"], "Rename old");
        let other = call("session/list", json!({"cwd": temp.path()})).await;
        assert_eq!(other.response["result"]["sessions"], json!([]));

        let load = json!({"sessionId": session, "cwd": project, "mcpServers": []});
        let loaded = call("session/load", load.clone()).await;
        assert_eq!(loaded.response["result"]["modes"]["currentModeId"], "ask");
        let model = &loaded.response["result"]["configOptions"][1];
        assert_eq!(model["currentValue"], "work/gpt");
        let kinds: Vec<&str> = loaded
            .updates
            .iter()
            .map(|update| update["sessionUpdate"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "user_message_chunk",
                "agent_message_chunk",
                "tool_call",
                "session_info_update",
                "user_message_chunk",
                "agent_message_chunk",
                "session_info_update",
                "usage_update"
            ]
        );
        assert_eq!(loaded.updates[2]["content"][0]["type"], "diff");
        let files = call("_persuader/files/list", json!({"sessionId": session})).await;
        assert_eq!(files.response["result"]["files"][0]["path"], "main.rs");
        let third = call("session/prompt", prompt(&session, "Really?")).await;
        // The session goes on counting, the answer starts again.
        let usage = &third.updates_of("session_info_update")[0]["_meta"]["persuader"]["usage"];
        assert_eq!(usage["answer"]["requests"], 1);
        assert_eq!(usage["session"]["requests"], 3);

        for _ in 0..2 {
            let deleted = call("session/delete", json!({"sessionId": session})).await;
            assert_eq!(deleted.response["result"], json!({}));
        }
        // It is still open, but not stored again.
        call("session/prompt", prompt(&session, "/ls")).await;
        let gone = call("session/load", load).await.response;
        assert_eq!(gone["error"]["code"], rpc::RESOURCE_NOT_FOUND);
        let bad = json!({"sessionId": "../x", "cwd": project});
        assert!(call("session/load", bad).await.response["error"].is_object());
    })
    .await;
    // The model knows what was said before.
    let requests = backend.requests.lock().unwrap();
    let last = requests.last().unwrap();
    assert!(
        last.iter()
            .any(|message| message.content == "Rename old\nplease")
    );
}

#[tokio::test]
async fn the_model_is_changed_for_the_session() {
    let temp = tempfile::tempdir().unwrap();
    let factory = TestSessions::new(Some(Arc::new(MockBackend::new(Vec::<String>::new()))));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        let mut id = 1;
        let mut call = async |method: &str, mut params: Value| {
            id += 1;
            params["sessionId"] = json!(session);
            client.request(id, method, params).await;
            client.exchange(id, None).await
        };
        let method = "session/set_config_option";
        let set = json!({"configId": "model", "value": "work/gpt"});
        let options = call(method, set).await.response["result"]["configOptions"].clone();
        assert_eq!(options[0]["currentValue"], "code");
        assert_eq!(options[1]["currentValue"], "work/gpt");
        // The model of the config can be chosen again.
        assert_eq!(
            options[1]["options"][1]["value"],
            "anthropic/claude-sonnet-4-6"
        );

        let prompt = json!({"prompt": [{"type": "text", "text": "/model openai/gpt-x"}]});
        let changed = call("session/prompt", prompt).await;
        let update = changed.updates_of("config_option_update");
        assert_eq!(
            update[0]["configOptions"][1]["currentValue"],
            "openai/gpt-x"
        );

        for (option, value) in [("model", " "), ("mode", "yolo"), ("speed", "fast")] {
            let set = json!({"configId": option, "value": value});
            let refused = call(method, set).await.response;
            assert_eq!(refused["error"]["code"], rpc::INVALID_PARAMS);
        }
    })
    .await;
}

#[tokio::test]
async fn a_profile_is_chosen_for_the_session_and_stored_with_it() {
    let temp = tempfile::tempdir().unwrap();
    let backend = MockBackend::with_responses([
        tool_reply("call_1"),
        text_reply("Done."),
        tool_reply("call_2"),
        text_reply("Done."),
    ]);
    let mut factory = TestSessions::new(Some(Arc::new(backend)));
    factory.sessions = Some(temp.path().join("sessions"));
    factory.tool_calls = Some(Arc::default());
    let mut profiles = crate::profiles::Profiles::default();
    let section = json!({
        "careful": {"approvals": {"deny_commands": ["git push *"]}},
        "reviewer": {"prompt": "Review.", "model": "opus", "mode": "ask"},
    });
    profiles.add(&section, true).unwrap();
    factory.profiles = Some(Arc::new(profiles));
    let method = "session/set_config_option";
    let stored = Mutex::new(String::new());
    with_agent(&factory, |mut client| {
        let (root, stored) = (temp.path(), &stored);
        async move {
            let session = client.new_session(1, root).await;
            *stored.lock().unwrap() = session.clone();
            let mut id = 1;
            let mut call = async |method: &str, mut params: Value| {
                id += 1;
                params["sessionId"] = json!(session);
                client.request(id, method, params).await;
                client.exchange(id, Some("allow_always")).await
            };
            let say = |text: &str| json!({"prompt": [{"type": "text", "text": text}]});
            let asked = call("session/prompt", say("Go")).await;
            assert_eq!(asked.permission_requests.len(), 1);
            // What was allowed before ends with the change of the profile.
            call(method, json!({"configId": "profile", "value": "careful"})).await;
            let asked = call("session/prompt", say("Go")).await;
            assert_eq!(asked.permission_requests.len(), 1);

            let chosen = call(method, json!({"configId": "profile", "value": "reviewer"})).await;
            let modes = chosen.updates_of("current_mode_update");
            assert_eq!(modes[0]["currentModeId"], "ask");
            let options = &chosen.response["result"]["configOptions"];
            assert_eq!(options[0]["currentValue"], "ask");
            assert_eq!(options[1]["currentValue"], "anthropic/claude-opus-4-7");
            assert_eq!(options[2]["currentValue"], "reviewer");
            assert_eq!(options[2]["options"][0]["value"], "none");
            assert_eq!(options[2]["options"][2]["description"], "Review.");

            let changed = call("session/prompt", say("/profile none")).await;
            let update = changed.updates_of("config_option_update")[0];
            assert_eq!(update["configOptions"][0]["currentValue"], "code");
            assert_eq!(update["configOptions"][2]["currentValue"], "none");
            let refused = call(method, json!({"configId": "profile", "value": "x"})).await;
            assert_eq!(refused.response["error"]["code"], rpc::INVALID_PARAMS);
            call(method, json!({"configId": "profile", "value": "reviewer"})).await;
        }
    })
    .await;

    let session = stored.into_inner().unwrap();
    with_agent(&factory, |mut client| {
        let root = temp.path();
        async move {
            let load = json!({"sessionId": session, "cwd": root, "mcpServers": []});
            client.request(1, "session/load", load).await;
            let loaded = client.exchange(1, None).await.response;
            let options = &loaded["result"]["configOptions"];
            assert_eq!(options[0]["currentValue"], "ask");
            assert_eq!(options[1]["currentValue"], "anthropic/claude-opus-4-7");
            assert_eq!(options[2]["currentValue"], "reviewer");
        }
    })
    .await;
}

#[tokio::test]
async fn project_mcp_servers_are_asked_for_once_with_the_first_prompt() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join(FILE),
        r#"{"mcpServers": {"demo": {"command": "persuader-test-missing-program"}}}"#,
    )
    .unwrap();
    let backend = Arc::new(MockBackend::new(["Hi", "Hi again", "New session"]));
    let mut factory = TestSessions::new(Some(backend));
    // Approved tool calls do not approve a server, and the team gets its tools.
    factory.auto_approve = true;
    factory.team_member = Some(Arc::new(MockBackend::new(Vec::<String>::new())));
    factory.project_choices = Some(temp.path().join("state"));
    let prompt = |session: &str| json!({"sessionId": session, "prompt": [{"type": "text", "text": "Hello"}]});
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client.request(2, "session/prompt", prompt(&session)).await;
        let first = client.exchange(2, Some("reject_once")).await;
        assert_eq!(first.permission_requests.len(), 1);
        let call = &first.permission_requests[0]["toolCall"];
        assert_eq!(
            call["rawInput"]["command"],
            "persuader-test-missing-program"
        );
        assert_eq!(first.message_text(), "Hi");
        client.request(3, "session/prompt", prompt(&session)).await;
        let second = client.exchange(3, None).await;
        assert!(second.permission_requests.is_empty());

        // Allowed in a new session: it is started, which fails here.
        let session = client.new_session(4, temp.path()).await;
        client.request(5, "session/prompt", prompt(&session)).await;
        let third = client.exchange(5, Some("allow_always")).await;
        assert_eq!(third.permission_requests.len(), 1);
        let text = third.message_text();
        assert!(text.contains("MCP server `demo` unavailable"), "{text}");

        // The lasting choice is not asked for again.
        let session = client.new_session(6, temp.path()).await;
        client.request(7, "session/prompt", prompt(&session)).await;
        let fourth = client.exchange(7, None).await;
        assert!(fourth.permission_requests.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_extension_is_used_after_the_user_has_allowed_it() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join(".persuader/extensions/kit");
    fs::create_dir_all(dir.join("commands")).unwrap();
    fs::write(
        dir.join("extension.json"),
        r#"{"name": "kit", "profiles": {"dba": {"prompt": "SQL."}},
            "mcp_servers": {"db": {"command": "persuader-test-missing-program"}}}"#,
    )
    .unwrap();
    fs::write(dir.join("commands/go.md"), "Go to $ARGUMENTS.").unwrap();
    let backend = Arc::new(MockBackend::new(["Hi", "Gone", "1", "2", "3", "4"]));
    let mut factory = TestSessions::new(Some(Arc::clone(&backend)));
    factory.auto_approve = true;
    factory.project_choices = Some(temp.path().join("state"));
    let prompt = |session: &str, text: &str| json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
    let commands = |exchange: &Exchange| {
        let updates = exchange.updates_of("available_commands_update");
        updates.last().unwrap()["availableCommands"].to_string()
    };
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        client.request(2, "session/prompt", prompt(&session, "Hello")).await;
        let first = client.exchange(2, Some("reject_once")).await;
        assert_eq!(first.permission_requests.len(), 1);
        let call = &first.permission_requests[0]["toolCall"];
        let title = call["title"].as_str().unwrap();
        assert!(title.contains("persuader-test-missing-program"), "{title}");
        assert!(!commands(&first).contains("\"go\""));
        assert!(!first.message_text().contains("unavailable"));

        let session = client.new_session(3, temp.path()).await;
        client.request(4, "session/prompt", prompt(&session, "/go home")).await;
        let second = client.exchange(4, Some("allow_always")).await;
        assert_eq!(second.permission_requests.len(), 1);
        assert!(commands(&second).contains("\"go\""));
        let text = second.message_text();
        assert!(text.contains("MCP server `kit-db` unavailable"), "{text}");
        let options = second.updates_of("config_option_update");
        assert!(options.last().unwrap().to_string().contains("dba"));

        // The same session asks again when the files change, and only then.
        client
            .request(5, "session/prompt", prompt(&session, "Hello"))
            .await;
        assert!(
            client
                .exchange(5, None)
                .await
                .permission_requests
                .is_empty()
        );
        fs::write(dir.join("commands/stay.md"), "Stay.").unwrap();
        client
            .request(6, "session/prompt", prompt(&session, "Hello"))
            .await;
        let changed = client.exchange(6, Some("allow_once")).await;
        assert_eq!(changed.permission_requests.len(), 1);
        assert!(commands(&changed).contains("\"stay\""));
        client
            .request(7, "session/prompt", prompt(&session, "Hello"))
            .await;
        assert!(
            client
                .exchange(7, None)
                .await
                .permission_requests
                .is_empty()
        );

        // Removed elsewhere, for example in the app.
        fs::remove_dir_all(&dir).unwrap();
        client
            .request(8, "session/prompt", prompt(&session, "Hello"))
            .await;
        assert!(!commands(&client.exchange(8, None).await).contains("\"go\""));
    })
    .await;
    let requests = backend.requests.lock().unwrap();
    assert!(requests[1].last().unwrap().content.contains("Go to home."));
}

#[tokio::test]
async fn a_chosen_model_survives_the_late_team_setup() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join(FILE),
        r#"{"mcpServers": {"demo": {"command": "persuader-test-missing-program"}}}"#,
    )
    .unwrap();
    let mut factory = TestSessions::new(None);
    factory.team_member = Some(Arc::new(MockBackend::new(["Hi", "Hi again"])));
    factory.lead_model = Some("openai/lead");
    factory.project_choices = Some(temp.path().join("state"));
    with_agent(&factory, |mut client| async move {
        for (start, chosen) in [(1, None), (10, Some("work/gpt"))] {
            let session = client.new_session(start, temp.path()).await;
            if let Some(model) = chosen {
                let set = json!({"sessionId": session, "configId": "model", "value": model});
                client
                    .request(start + 1, "session/set_config_option", set)
                    .await;
                client.exchange(start + 1, None).await;
            }
            let prompt =
                json!({"sessionId": session, "prompt": [{"type": "text", "text": "Hello"}]});
            client.request(start + 2, "session/prompt", prompt).await;
            let answer = client.exchange(start + 2, Some("reject_once")).await;
            let update = answer.updates_of("config_option_update");
            let model = &update[0]["configOptions"][1];
            assert_eq!(model["currentValue"], chosen.unwrap_or("openai/lead"));
            // The configured model, now that of the lead, can be chosen again.
            let offered = model["options"].as_array().unwrap();
            assert!(
                offered
                    .iter()
                    .any(|option| option["value"] == "openai/lead")
            );
        }
    })
    .await;
}

#[tokio::test]
async fn usage_of_answers_session_and_context_is_reported() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("main.rs"), "x".repeat(4000)).unwrap();
    let info = json!({"m": {"input_cost_per_token": 1e-6, "output_cost_per_token": 1e-5}});
    let info = persuader_models::info::ModelInfo::from_value(info).unwrap();
    let used = |mut reply: LlmResponse, input, output| {
        reply.tokens.input = input;
        reply.tokens.output = output;
        reply.price = Library::default().price(&info, "m", None);
        reply
    };
    let backend = Arc::new(MockBackend::with_responses([
        used(tool_reply("call_1"), 5000, 100),
        used(text_reply("Done."), 6000, 200),
    ]));
    let mut factory = TestSessions::new(Some(backend));
    factory.tool_calls = Some(Arc::default());
    factory.auto_approve = true;
    factory.usage = Some(temp.path().join("usage"));
    let id = with_session(&factory, temp.path()).await;

    let files: Vec<_> = fs::read_dir(temp.path().join("usage")).unwrap().collect();
    let log = fs::read_to_string(files[0].as_ref().unwrap().path()).unwrap();
    assert_eq!(log.lines().count(), 2);
    assert!(log.contains(&id));
}

/// Asks once and adds a file; checks what is reported.
async fn with_session(factory: &TestSessions, root: &Path) -> String {
    let session = Mutex::new(String::new());
    with_agent(factory, |mut client| {
        let session = &session;
        async move {
            let id = client.new_session(1, root).await;
            let ask = |text: &str| json!({"sessionId": id, "prompt": [{"type": "text", "text": text}]});
            let add = json!({"sessionId": id, "paths": ["main.rs"]});
            client.request(2, "_persuader/files/add", add.clone()).await;
            // Nothing is known before the first answer.
            assert!(client.exchange(2, None).await.updates_of("usage_update").is_empty());

            client.request(3, "session/prompt", ask("Read it")).await;
            let turn = client.exchange(3, None).await;
            let context = turn.updates_of("usage_update");
            assert_eq!(context.len(), 3);
            assert_eq!((&context[0]["used"], &context[1]["used"]), (&json!(5100), &json!(6200)));
            assert!(context[0]["size"].as_u64().unwrap() > 100_000);
            assert_eq!(context[1]["cost"]["currency"], "USD");
            assert_eq!(context[0]["_meta"]["persuader"]["usedEstimated"], false);
            let usage = &turn.updates_of("session_info_update").last().unwrap()["_meta"]["persuader"]["usage"];
            assert_eq!(usage["answer"]["promptTokens"], 11_000);
            assert_eq!(usage["answer"]["completionTokens"], 300);
            assert!((usage["session"]["cost"].as_f64().unwrap() - 0.014).abs() < 1e-9);

            // A command uses no model, but it can empty the context.
            client.request(4, "session/prompt", ask("/clear")).await;
            let cleared = client.exchange(4, None).await;
            assert!(cleared.updates_of("session_info_update").iter().all(|update| update["_meta"].is_null()));
            let before = cleared.updates_of("usage_update")[0]["used"].as_u64().unwrap();
            let drop = json!({"sessionId": id, "paths": ["main.rs"]});
            client.request(5, "_persuader/files/drop", drop).await;
            let dropped = client.exchange(5, None).await;
            assert!(dropped.updates_of("usage_update")[0]["used"].as_u64().unwrap() < before);
            *session.lock().unwrap() = id;
        }
    })
    .await;
    session.into_inner().unwrap()
}

#[tokio::test]
async fn the_steps_of_a_task_are_shown_as_a_plan_and_stored() {
    let temp = tempfile::tempdir().unwrap();
    let steps = |first: &str| {
        json!({"todos": [{"text": "Read", "status": first}, {"text": "Fix", "status": "pending"}]})
    };
    let backend = Arc::new(MockBackend::with_responses([
        call_reply("call_1", "update_todos", steps("in_progress")),
        call_reply("call_2", "update_todos", steps("completed")),
        text_reply("Half done. Shall I fix it, too?"),
        text_reply("Go on."),
    ]));
    let mut factory = TestSessions::new(Some(Arc::clone(&backend)));
    factory.agent_tools = true;
    factory.sessions = Some(temp.path().join("sessions"));
    with_agent(&factory, |mut client| async move {
        let session = client.new_session(1, temp.path()).await;
        let ask = |text: &str| json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
        client.request(2, "session/prompt", ask("Do it")).await;
        let turn = client.exchange(2, None).await;
        let plans = turn.updates_of("plan");
        assert_eq!(plans.len(), 2);
        assert_eq!(
            plans[1]["entries"][0],
            json!({"content": "Read", "priority": "medium", "status": "completed"})
        );
        // The list says it all.
        assert!(turn.updates_of("tool_call").is_empty());
        assert!(turn.permission_requests.is_empty());

        let load = json!({"sessionId": session, "cwd": temp.path(), "mcpServers": []});
        client.request(3, "session/load", load).await;
        let loaded = client.exchange(3, None).await;
        assert_eq!(loaded.updates_of("plan"), plans[1..]);
        client.request(4, "session/prompt", ask("And now?")).await;
        client.exchange(4, None).await;
        client.request(5, "session/prompt", ask("/clear")).await;
        let cleared = client.exchange(5, None).await;
        assert_eq!(cleared.updates_of("plan")[0]["entries"], json!([]));
    })
    .await;
    // Calls of earlier turns are not in the history, the open steps are.
    let requests = backend.requests.lock().unwrap();
    let system = &requests.last().unwrap()[0].content;
    assert!(system.contains("[x] Read\n[ ] Fix"), "{system}");
}
