//! Integrated SAP ADT MCP server.
//!
//! Gives the model access to an SAP ABAP system through the ABAP Development
//! Tools (ADT) REST API: search and read ABAP objects, where-used lists, ABAP
//! SQL queries, syntax checks, ABAP Unit, ATC, transports, version history,
//! runtime errors and (optionally) editing source code.
//!
//! The tools are a Rust port of the ADT-based tools of the VS Code extension
//! "ABAP remote filesystem" (see [`tools`]). Unlike that extension, which runs
//! its MCP server inside VS Code, persuader runs the server in-process: the
//! [`SapAdtServer`] is an rmcp server connected to the [`McpManager`]
//! (crate::mcp::McpManager) over an in-memory pipe. Its tools therefore show
//! up as `sap_adt__<tool>` like the tools of any other MCP server, appear in
//! `/tools`, and every call goes through the normal tool approval: ADT
//! reaches a remote system, so these are not built-in tools.
//!
//! Off by default; enabled with `[sap_adt] enabled = true` (or `--sap-adt
//! true`). The password comes from `PERSUADER_SAP_ADT_PASSWORD` so it does
//! not have to be stored in a config file.

pub mod client;
mod tools;
mod xml;

use crate::cli::args::Args;
use anyhow::{Result, bail};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use std::sync::Arc;

pub use client::AdtClient;

/// Connection settings of the `[sap_adt]` config section.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SapAdtConfig {
    /// `https://host:port` of the SAP system's ICM.
    pub url: String,
    pub user: String,
    pub password: String,
    /// Logon client (`sap-client`), e.g. `100`.
    pub client: Option<String>,
    /// Logon language (`sap-language`), e.g. `EN`.
    pub language: Option<String>,
    /// Accept invalid or self-signed TLS certificates.
    pub insecure_tls: bool,
    /// Offer the source editing tool.
    pub edit: bool,
}

impl SapAdtConfig {
    /// The settings from the command line / config, or `None` when the
    /// integration is disabled. Errors name what is missing.
    pub fn from_args(args: &Args) -> Result<Option<Self>> {
        if !args.sap_adt {
            return Ok(None);
        }
        let value = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let Some(url) = value(&args.sap_adt_url) else {
            bail!("set `url` in the [sap_adt] config section (or --sap-adt-url)");
        };
        let Some(user) = value(&args.sap_adt_user) else {
            bail!("set `user` in the [sap_adt] config section (or --sap-adt-user)");
        };
        let Some(password) = args.sap_adt_password.clone().filter(|p| !p.is_empty()) else {
            bail!("set the SAP password in the PERSUADER_SAP_ADT_PASSWORD environment variable");
        };
        Ok(Some(Self {
            url,
            user,
            password,
            client: value(&args.sap_adt_client),
            language: value(&args.sap_adt_language),
            insecure_tls: args.sap_adt_insecure_tls,
            edit: args.sap_adt_edit,
        }))
    }
}

/// The in-process MCP server offering the ADT tools.
pub struct SapAdtServer {
    adt: Arc<tools::Adt>,
    tools: Vec<Tool>,
}

impl SapAdtServer {
    pub fn new(client: AdtClient, edit: bool) -> Self {
        let tools = tools::definitions(edit)
            .into_iter()
            .map(|(name, description, schema)| {
                let schema = match schema {
                    serde_json::Value::Object(schema) => schema,
                    _ => serde_json::Map::new(),
                };
                Tool::new(name, description, Arc::new(schema))
            })
            .collect();
        Self {
            adt: Arc::new(tools::Adt::new(client, edit)),
            tools,
        }
    }
}

impl ServerHandler for SapAdtServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "persuader-sap-adt",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Tools for an SAP ABAP system via ADT. Verify objects and signatures on the \
                 system before writing code that uses them.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = request.arguments.unwrap_or_default();
        let result = match tools::call(&self.adt, &request.name, &arguments).await {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(format!("{error:#}"))]),
        };
        Ok(result.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::McpManager;
    use crate::tools::ToolExecutor;
    use base64::Engine;
    use std::sync::Mutex;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Default)]
    struct FakeState {
        tokens_issued: usize,
        rejected_post: bool,
        requests: Vec<String>,
        source: Option<String>,
        locked: bool,
        password: String,
    }

    /// A password made at run time, so no credential literal is in the code.
    fn test_password() -> String {
        format!("pw-{}", std::process::id())
    }

    fn fake_state() -> Arc<Mutex<FakeState>> {
        Arc::new(Mutex::new(FakeState {
            password: test_password(),
            ..FakeState::default()
        }))
    }

    /// Answers one HTTP request like a small ADT system would.
    fn respond(state: &Mutex<FakeState>, head: &str, body: &str) -> String {
        let mut state = state.lock().unwrap();
        let request_line = head.lines().next().unwrap_or_default().to_string();
        state.requests.push(request_line.clone());
        let header = |name: &str| {
            head.lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.trim()
                        .eq_ignore_ascii_case(name)
                        .then(|| value.trim().to_string())
                })
                .unwrap_or_default()
        };
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("DEV:{}", state.password))
        );
        let reply = |status: &str, headers: &str, body: &str| {
            format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            )
        };
        if header("authorization") != auth {
            return reply("401 Unauthorized", "", "");
        }
        if !request_line.contains("sap-client=100") {
            return reply("400 Bad Request", "", "missing client");
        }
        let path = request_line.split_whitespace().nth(1).unwrap_or_default();
        if path.starts_with("/sap/bc/adt/compatibility/graph") {
            state.tokens_issued += 1;
            let token = format!("x-csrf-token: T{}\r\n", state.tokens_issued);
            return reply("200 OK", &token, "<graph/>");
        }
        if request_line.starts_with("POST") {
            // The first modifying request finds the token expired.
            if !state.rejected_post {
                state.rejected_post = true;
                return reply("403 Forbidden", "x-csrf-token: Required\r\n", "");
            }
            if header("x-csrf-token") != format!("T{}", state.tokens_issued) {
                return reply("403 Forbidden", "x-csrf-token: Required\r\n", "");
            }
        }
        if path.starts_with("/sap/bc/adt/repository/informationsystem/search") {
            return reply(
                "200 OK",
                "",
                r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"><adtcore:objectReference adtcore:uri="/sap/bc/adt/programs/programs/ztest" adtcore:type="PROG/P" adtcore:name="ZTEST" adtcore:packageName="$TMP"/></adtcore:objectReferences>"#,
            );
        }
        let stateful = header("x-sap-adt-sessiontype") == "stateful";
        if path.starts_with("/sap/bc/adt/programs/programs/ztest?_action=LOCK") {
            assert!(stateful);
            state.locked = true;
            return reply(
                "200 OK",
                "",
                "<asx:abap xmlns:asx=\"http://www.sap.com/abapxml\"><asx:values><DATA><LOCK_HANDLE>LH1</LOCK_HANDLE><CORRNR></CORRNR></DATA></asx:values></asx:abap>",
            );
        }
        if path.starts_with("/sap/bc/adt/programs/programs/ztest?_action=UNLOCK") {
            assert!(stateful && path.contains("lockHandle=LH1"));
            state.locked = false;
            return reply("200 OK", "", "");
        }
        if path.starts_with("/sap/bc/adt/programs/programs/ztest/source/main") {
            if request_line.starts_with("PUT") {
                assert!(stateful && state.locked && path.contains("lockHandle=LH1"));
                assert!(!path.contains("corrNr"));
                state.source = Some(body.to_string());
                return reply("200 OK", "", "");
            }
            let source = state
                .source
                .clone()
                .unwrap_or_else(|| "REPORT ztest.\r\nWRITE 'hi'.\r\n".to_string());
            return reply("200 OK", "", &source);
        }
        if path.starts_with("/sap/bc/adt/datapreview/freestyle") {
            assert_eq!(body, "SELECT mandt FROM t000");
            return reply(
                "200 OK",
                "",
                r#"<dataPreview:tableData xmlns:dataPreview="http://www.sap.com/adt/dataPreview"><dataPreview:columns><dataPreview:metadata dataPreview:name="MANDT"/><dataPreview:dataSet><dataPreview:data>100</dataPreview:data></dataPreview:dataSet></dataPreview:columns></dataPreview:tableData>"#,
            );
        }
        reply("404 Not Found", "", "")
    }

    async fn fake_adt_server(state: Arc<Mutex<FakeState>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let mut data = Vec::new();
                    let mut buffer = [0u8; 4096];
                    let (head, body) = loop {
                        let read = socket.read(&mut buffer).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        data.extend_from_slice(&buffer[..read]);
                        let text = String::from_utf8_lossy(&data).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    let (key, value) = line.split_once(':')?;
                                    key.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())?
                                })
                                .unwrap_or(0);
                            if body.len() >= length {
                                break (head.to_string(), body.to_string());
                            }
                        }
                    };
                    let answer = respond(&state, &head, &body);
                    let _ = socket.write_all(answer.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        format!("http://{address}")
    }

    fn config(url: String, password: &str) -> SapAdtConfig {
        SapAdtConfig {
            url,
            user: "DEV".into(),
            password: password.into(),
            client: Some("100".into()),
            language: Some("EN".into()),
            insecure_tls: false,
            edit: false,
        }
    }

    #[tokio::test]
    async fn serves_adt_tools_through_the_mcp_manager() {
        let state = fake_state();
        let url = fake_adt_server(Arc::clone(&state)).await;
        let mut manager = McpManager {
            timeout: Duration::from_secs(10),
            ..Default::default()
        };
        crate::mcp::connect_sap_adt(&mut manager, config(url, &test_password()))
            .await
            .unwrap();
        let names: Vec<String> = manager.tool_specs().into_iter().map(|t| t.name).collect();
        assert!(names.contains(&"sap_adt__get_object_source".to_string()));
        assert!(!names.iter().any(|name| name.contains("replace_string")));
        assert_eq!(
            manager.display_name("sap_adt__run_sql_query").as_deref(),
            Some("sap_adt/run_sql_query")
        );

        let source = manager
            .call("sap_adt__get_object_source", r#"{"objectName": "ztest"}"#)
            .await
            .unwrap();
        assert!(
            source.starts_with("ZTEST (PROG/P) active version, 2 lines"),
            "{source}"
        );
        assert!(source.ends_with("REPORT ztest.\nWRITE 'hi'."), "{source}");

        // The POST is rejected once for a stale token, which is fetched again.
        let rows = manager
            .call(
                "sap_adt__run_sql_query",
                r#"{"sql": "SELECT mandt FROM t000"}"#,
            )
            .await
            .unwrap();
        assert_eq!(rows, "1 rows:\n\n| MANDT |\n|---|\n| 100 |");
        assert_eq!(state.lock().unwrap().tokens_issued, 2);

        let error = manager
            .call("sap_adt__search_objects", r#"{"pattern": "Z*"}"#)
            .await
            .unwrap();
        assert!(
            error.starts_with("Tool error: the pattern `Z*` is too broad"),
            "{error}"
        );
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn edits_source_with_lock_save_and_unlock() {
        let state = fake_state();
        let url = fake_adt_server(Arc::clone(&state)).await;
        let mut manager = McpManager {
            timeout: Duration::from_secs(10),
            ..Default::default()
        };
        let config = SapAdtConfig {
            edit: true,
            ..config(url, &test_password())
        };
        crate::mcp::connect_sap_adt(&mut manager, config)
            .await
            .unwrap();
        let result = manager
            .call(
                "sap_adt__replace_string_in_abap_object",
                r#"{"uri": "/sap/bc/adt/programs/programs/ztest", "oldString": "WRITE 'hi'.", "newString": "WRITE 'hello'."}"#,
            )
            .await
            .unwrap();
        assert!(result.starts_with("Saved ZTEST"), "{result}");
        assert!(!result.contains("Warning"), "{result}");
        let state = state.lock().unwrap();
        assert_eq!(
            state.source.as_deref(),
            Some("REPORT ztest.\r\nWRITE 'hello'.\r\n")
        );
        assert!(!state.locked);
    }

    #[tokio::test]
    async fn reports_failed_logon_at_connect() {
        let state = fake_state();
        let url = fake_adt_server(state).await;
        let mut manager = McpManager {
            timeout: Duration::from_secs(10),
            ..Default::default()
        };
        let error = crate::mcp::connect_sap_adt(
            &mut manager,
            config(url, &format!("{}-wrong", test_password())),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("logon failed for user `DEV`"),
            "{error:#}"
        );
        assert!(manager.is_empty());
    }

    #[test]
    fn config_needs_url_user_and_password() {
        use clap::Parser;
        let parse = |extra: &[&str]| {
            let mut argv = vec!["persuader", "--sap-adt", "true"];
            argv.extend_from_slice(extra);
            Args::try_parse_from(argv).unwrap()
        };
        let disabled = Args::try_parse_from(["persuader"]).unwrap();
        assert_eq!(SapAdtConfig::from_args(&disabled).unwrap(), None);
        let error = SapAdtConfig::from_args(&parse(&[]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("`url`"));
        let error = SapAdtConfig::from_args(&parse(&["--sap-adt-url", "https://sap"]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("`user`"));
        let full = parse(&[
            "--sap-adt-url",
            "https://sap",
            "--sap-adt-user",
            "dev",
            "--sap-adt-password",
            "pw",
            "--sap-adt-client",
            "100",
        ]);
        let config = SapAdtConfig::from_args(&full).unwrap().unwrap();
        assert_eq!(config.client.as_deref(), Some("100"));
        assert_eq!(config.language.as_deref(), Some("EN"));
        assert!(config.edit);
    }
}
