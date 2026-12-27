//! What each agent of the team works with, for clients that show it
//! (`_persuader/team/get`, see [`crate::acp`]).
//!
//! Without team mode, or before the team is set up, it shows what the config says: the
//! agents' own servers are not connected then.

use serde_json::{Value, json};

use super::{Resources, Team, TeamConfig, description};
use crate::coders::Coder;
use crate::context::areas::{self, Areas};
use crate::context::rag::{Document, RagIndex, Source};
use crate::tools::ToolServer;
use crate::utils::model_path;
use std::sync::Arc;

/// The agents of `config`, the lead first, each with its [`TeamConfig::agent_id`]. `lead` is the coder of the chat.
pub fn overview(config: &TeamConfig, lead: &Coder) -> Value {
    let team = lead.tools.team.as_ref().and_then(|link| link.team());
    let running = team.filter(|team| team.name == config.name);
    let mut agents = vec![agent(
        (&config.lead_name, &config.agent_id(&config.lead_name)),
        lead,
        running.as_ref().map(|_| lead),
        &config.lead.resources,
        json!({
            "lead": true,
            "description": null,
            "prompt": config.lead.prompt.trim(),
            "model": config.lead.model,
            "mode": lead.chat_mode,
        }),
    )];
    for (name, member) in &config.agents {
        let running = running.as_deref().and_then(|team| coder_of(team, name));
        agents.push(agent(
            (name, &config.agent_id(name)),
            lead,
            running.as_deref(),
            &member.resources,
            json!({
                "lead": false,
                "description": description(member),
                "prompt": member.prompt.trim(),
                "model": member.model,
                "mode": member.mode.as_deref().unwrap_or("code"),
            }),
        ));
    }
    let shared = lead
        .rag
        .as_ref()
        .map(|rag| rag.shared_index().documents().len());
    json!({
        "name": config.name,
        "running": running.is_some(),
        "sharedDocuments": shared,
        "areas": lead.rag.as_ref().map(areas),
        "agents": agents,
    })
}

fn coder_of<'a>(team: &'a Team, name: &str) -> Option<tokio::sync::MutexGuard<'a, Coder>> {
    let member = team.members.iter().find(|member| member.name == name)?;
    // Taken only while it works, and then no client is asking.
    member.coder.try_lock().ok()
}

/// Completes `about` with what the agent has. `running` is its coder in team mode;
/// otherwise `lead` tells what is shared.
fn agent(
    (name, id): (&str, &str),
    lead: &Coder,
    running: Option<&Coder>,
    resources: &Resources,
    mut about: Value,
) -> Value {
    let coder = running.unwrap_or(lead);
    let connected = coder.tools.mcp.as_ref().map(|tools| tools.servers());
    let connected: Vec<ToolServer> = connected.unwrap_or_default();
    let is_own = |server: &str| resources.mcp_servers.contains_key(server);
    // A server that could not be started has no tools, but the user should see it.
    let missing = resources
        .mcp_servers
        .keys()
        .filter(|name| running.is_none() || !connected.iter().any(|server| server.name == **name))
        .map(|name| json!({"name": name, "own": true, "connected": false, "tools": []}));
    let present = connected
        .iter()
        .filter(|server| match running {
            Some(_) => true,
            None => resources.shared_mcp_servers && !is_own(&server.name),
        })
        .map(|server| {
            let tools: Vec<Value> = server
                .tools
                .iter()
                .map(|tool| json!({"name": tool.name, "description": tool.description}))
                .collect();
            json!({
                "name": server.name,
                "own": is_own(&server.name),
                "connected": true,
                "tools": tools,
            })
        });
    let mut servers: Vec<Value> = missing.chain(present).collect();
    servers.sort_by_key(|server| server["own"] != true);
    about["name"] = json!(name);
    about["id"] = json!(id);
    about["model"] = match (running, about["model"].take()) {
        (None, Value::String(model)) => json!(model),
        _ => json!(coder.model.name),
    };
    about["mcpServers"] = json!(servers);
    about["sharedMcpServers"] = json!(resources.shared_mcp_servers);
    about["sharedDocs"] = json!(resources.shared_docs);
    // `null` for all areas.
    about["knowledge"] = json!(resources.knowledge.names());
    about["documents"] = json!(lead.rag.as_ref().map(|rag| documents(rag, id)));
    about
}

fn documents(rag: &Arc<RagIndex>, id: &str) -> Vec<Value> {
    rag.for_agent(id, Areas::none())
        .documents()
        .iter()
        .map(document)
        .collect()
}

/// The knowledge areas of the shared documents as clients get them.
pub fn areas(rag: &Arc<RagIndex>) -> Vec<Value> {
    let areas = rag.areas().into_iter();
    areas
        .map(|(name, count)| json!({"name": name, "documents": count}))
        .collect()
}

/// A document as clients get it.
pub fn document(document: &Document) -> Value {
    let scope = match document.source {
        Source::UserDoc => "user",
        _ => "project",
    };
    json!({
        "scope": scope,
        "name": document.name,
        "area": areas::area_of(&document.name),
        "path": model_path(&document.path),
        "bytes": document.bytes,
    })
}
