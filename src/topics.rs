//! Knowledge areas that are connected to a topic of a persuader-server (`/docs topics`, `connect`, `sync`, ...). The
//! sync itself is `persuader_client::sync`, which the desktop app uses, too.
//!
//! Each start loads what is new on the servers. Changes of the user go there only with `/docs upload`: a topic is for
//! others, too, and the model may have written the document. The model has no tool for any of this.

use anyhow::{Context, Result, anyhow, bail};
use persuader_client::knowledge::{self, Topic};
use persuader_client::sync::{Change, Choice, Connection, Connections, Report};
use persuader_client::{Server, Servers};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::cli::commands::CommandOutput;
use crate::context::rag::{RagIndex, Source};
use crate::servers::{block_on, file, known, wait};
use crate::utils::visible;

const USAGE: &str = "Usage: /docs topics
  /docs connect [--global] [--area <name>] <topic> [server]
  /docs disconnect [--global] --area <name>
  /docs sync
  /docs upload [--global] --area <name> <document>|--all
  /docs keep [--global] --area <name> mine|theirs <document>";

pub const ACTIONS: &[&str] = &["topics", "connect", "disconnect", "sync", "upload", "keep"];

/// What `/docs` has read before the rest of the line.
pub struct Options<'a> {
    pub global: bool,
    pub area: Option<&'a str>,
    pub rest: &'a str,
}

/// The documents directories with their connections, project first.
struct Places(Vec<(Source, Connections)>);

impl Places {
    fn new(rag: &RagIndex, state: &Path) -> Self {
        let place = |source| {
            let dir = rag.docs_dir(source)?;
            Some((source, Connections::new(dir, state)))
        };
        let sources = [Source::ProjectDoc, Source::UserDoc].into_iter();
        Self(sources.filter_map(place).collect())
    }

    fn get(&self, source: Source) -> Result<&Connections> {
        let place = self.0.iter().find(|(of, _)| *of == source);
        let (_, connections) =
            place.with_context(|| format!("there is no {} directory", source.name()))?;
        Ok(connections)
    }

    fn list(&self) -> Result<Vec<(Source, Connection)>> {
        let mut all = Vec::new();
        for (source, connections) in &self.0 {
            all.extend(connections.list()?.into_iter().map(|it| (*source, it)));
        }
        Ok(all)
    }
}

fn state_dir() -> Result<PathBuf> {
    persuader_config::state_dir().context("could not find the home directory")
}

/// Loads what is new on the servers while the user already works; the next search finds it. What goes wrong shows
/// `/docs sync`, because a server that cannot be reached must not disturb work without it.
pub fn pull_in_background(rag: &RagIndex) {
    let Ok(state) = state_dir() else { return };
    let places = Places::new(rag, &state);
    // Without a connection not even the keychain is read, which may ask the user.
    if places
        .list()
        .is_ok_and(|connections| connections.is_empty())
    {
        return;
    }
    std::thread::spawn(move || {
        for (source, connection) in places.list().unwrap_or_default() {
            let _ = sync(&places, source, &connection, &HashMap::new(), &known);
        }
    });
}

type Known<'a> = &'a (dyn Fn(&str) -> Result<Server> + Sync);

fn sync(
    places: &Places,
    source: Source,
    connection: &Connection,
    choices: &HashMap<String, Choice>,
    known: Known,
) -> Result<Report> {
    let connections = places.get(source)?;
    let server = known(connection.server.as_str())?;
    block_on(connections.sync(&server, &connection.area, choices))
}

/// `/docs topics` and the other [`ACTIONS`].
pub fn command(
    action: &str,
    options: &Options,
    rag: &RagIndex,
    io: &dyn CommandOutput,
) -> Result<()> {
    let places = Places::new(rag, &state_dir()?);
    if action == "topics" {
        return show_topics(&places, io);
    }
    let servers = || {
        let servers = Servers::load(&file()?)?.servers;
        Ok(servers
            .into_iter()
            .filter(|it| it.token.is_some())
            .collect())
    };
    run(action, options, &places, &servers, &known, io)
}

fn run(
    action: &str,
    options: &Options,
    places: &Places,
    servers: &(dyn Fn() -> Result<Vec<Server>> + Sync),
    known: Known,
    io: &dyn CommandOutput,
) -> Result<()> {
    let source = if options.global {
        Source::UserDoc
    } else {
        Source::ProjectDoc
    };
    let connected = || {
        let area = options.area.context(USAGE)?;
        let find = |it: &Connection| it.area.to_lowercase() == area.to_lowercase();
        let found = places.get(source)?.list()?.into_iter().find(find);
        found.with_context(|| {
            format!(
                "the area `{area}` is connected to no topic in the {}s",
                source.name()
            )
        })
    };
    match (action, options.rest) {
        ("connect", rest) if !rest.is_empty() => {
            let (topic, server) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let area = options.area.unwrap_or(topic);
            let connection = wait(|| {
                let server = server_of(topic, server.trim(), servers, known)?;
                let connections = places.get(source)?;
                let area = block_on(connections.connect(&server, topic, area))?;
                let added = connections.list()?.into_iter().find(|it| it.area == area);
                added.context("the connection is gone")
            })?;
            io.tool_output(&visible(&format!(
                "Connected the area {} of the {}s to the topic {}.",
                connection.area,
                source.name(),
                connection.name
            )));
            sync_and_show(places, source, &connection, &HashMap::new(), known, io);
        }
        ("disconnect", "") => {
            let area = connected()?.area;
            places.get(source)?.disconnect(&area)?;
            io.tool_output(&format!(
                "Disconnected {area}. Its documents are still here."
            ));
        }
        ("sync", "") => {
            let connections = places.list()?;
            if connections.is_empty() {
                io.tool_output("No area is connected. /docs topics shows what there is.");
            }
            for (source, connection) in connections {
                sync_and_show(places, source, &connection, &HashMap::new(), known, io);
            }
        }
        ("upload", "--all") => {
            let connection = connected()?;
            // Only what is a change now; conflicts are for the user to settle one by one.
            let report = wait(|| sync(places, source, &connection, &HashMap::new(), known))?;
            let choices: HashMap<_, _> = report
                .pending
                .into_iter()
                .map(|it| (it.name, Choice::Upload))
                .collect();
            sync_and_show(places, source, &connection, &choices, known, io);
        }
        ("upload", document) if !document.is_empty() => {
            let choices = HashMap::from([(name(document), Choice::Upload)]);
            sync_and_show(places, source, &connected()?, &choices, known, io);
        }
        ("keep", rest) => {
            let (choice, document) = match rest.split_once(char::is_whitespace) {
                Some(("mine", document)) => (Choice::Mine, document),
                Some(("theirs", document)) => (Choice::Theirs, document),
                _ => bail!(USAGE),
            };
            let choices = HashMap::from([(name(document), choice)]);
            sync_and_show(places, source, &connected()?, &choices, known, io);
        }
        _ => bail!(USAGE),
    }
    Ok(())
}

fn name(document: &str) -> String {
    document.trim().trim_matches('"').to_string()
}

/// The server that the user names, or the only one that has the topic.
fn server_of(
    topic: &str,
    server: &str,
    servers: &(dyn Fn() -> Result<Vec<Server>> + Sync),
    known: Known,
) -> Result<Server> {
    if !server.is_empty() {
        return known(server);
    }
    let mut found = Vec::new();
    let mut silent = Vec::new();
    for server in servers()? {
        match block_on(knowledge::topics(&server)) {
            Ok(topics) if topics.iter().any(|it| it.key == topic) => found.push(server),
            Ok(_) => {}
            Err(error) => silent.push(format!("{error:#}")),
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 if silent.is_empty() => bail!("there is no topic `{topic}` for you; see /docs topics"),
        0 => bail!("no topic `{topic}` found: {}", silent.join("; ")),
        _ => bail!("several servers have a topic `{topic}`; add the address of the server"),
    }
}

fn show_topics(places: &Places, io: &dyn CommandOutput) -> Result<()> {
    let connections = places.list()?;
    let answers = wait(|| {
        let ask = |server: Server| {
            let topics = match &server.token {
                Some(_) => block_on(knowledge::topics(&server)),
                None => Err(anyhow!("you are not signed in")),
            };
            (server.url, topics)
        };
        Ok(Servers::load(&file()?)?
            .servers
            .into_iter()
            .map(ask)
            .collect::<Vec<_>>())
    })?;
    if answers.is_empty() {
        io.tool_output("No persuader-server. /servers login <address> signs in to one.");
    }
    for (url, topics) in answers {
        match topics {
            Ok(topics) if topics.is_empty() => {
                io.tool_output(&format!("{url} has no topics for you."));
            }
            Ok(topics) => {
                let line = |topic: &Topic| {
                    let areas: Vec<String> = connections
                        .iter()
                        .filter(|(_, it)| it.server == url && it.topic == topic.key)
                        .map(|(source, it)| format!("{} ({}s)", it.area, source.name()))
                        .collect();
                    let next = match areas.is_empty() {
                        true => format!("/docs connect {}", topic.key),
                        false => format!("connected to {}", areas.join(", ")),
                    };
                    // The texts come from the server and stay on one line.
                    let text = format!("{}: {}", topic.name, topic.description);
                    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    format!(
                        "  {} ({} documents) {text}\n    {next}",
                        topic.key, topic.documents
                    )
                };
                let lines: Vec<String> = topics.iter().map(line).collect();
                io.tool_output(&visible(&format!("{url}\n{}", lines.join("\n"))));
            }
            Err(error) => io.tool_warning(&visible(&format!("{url}: {error:#}"))),
        }
    }
    Ok(())
}

fn sync_and_show(
    places: &Places,
    source: Source,
    connection: &Connection,
    choices: &HashMap<String, Choice>,
    known: Known,
    io: &dyn CommandOutput,
) {
    let area = &connection.area;
    match wait(|| sync(places, source, connection, choices, known)) {
        Ok(report) => {
            // A name that is no document would otherwise be passed over in silence.
            let missed = choices
                .keys()
                .filter(|_| report.uploaded + report.downloaded + report.removed == 0);
            for name in missed.filter(|name| !report.failed.iter().any(|it| it.name == **name)) {
                io.tool_warning(&visible(&format!("{area}: nothing to do for {name}")));
            }
            io.tool_output(&visible(&describe(area, source, &connection.name, &report)));
        }
        Err(error) => io.tool_warning(&visible(&format!("{area}: {error:#}"))),
    }
}

fn describe(area: &str, source: Source, topic: &str, report: &Report) -> String {
    let mut lines = vec![format!(
        "{area} ({}s, topic {topic}): {} loaded, {} removed, {} uploaded.",
        source.name(),
        report.downloaded,
        report.removed,
        report.uploaded
    )];
    let options = match source {
        Source::UserDoc => format!("--global --area \"{area}\""),
        _ => format!("--area \"{area}\""),
    };
    if !report.pending.is_empty() {
        lines.push("  Only here:".to_string());
        for pending in &report.pending {
            let change = match pending.change {
                Change::Added => "new",
                Change::Changed => "changed",
                Change::Deleted => "deleted",
            };
            lines.push(format!("    {} ({change})", pending.name));
        }
        lines.push(match report.can_edit {
            true => format!("  /docs upload {options} <document>|--all brings them to everybody who reads the topic."),
            false => "  You may only read this topic.".to_string(),
        });
        lines.push(format!(
            "  /docs keep {options} theirs <document> takes the version of the server."
        ));
    }
    if !report.conflicts.is_empty() {
        lines.push("  Changed here and on the server:".to_string());
        for conflict in &report.conflicts {
            let deleted = if conflict.deleted {
                " (deleted on the server)"
            } else {
                ""
            };
            lines.push(format!("    {}{deleted}", conflict.name));
        }
        lines.push(format!(
            "  /docs keep {options} mine|theirs <document> settles it."
        ));
    }
    for failed in &report.failed {
        lines.push(format!("  Not synced: {}: {}", failed.name, failed.message));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use persuader_client::server_url;
    use serde_json::json;
    use std::cell::RefCell;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Lines(RefCell<Vec<String>>);

    impl CommandOutput for Lines {
        fn tool_output(&self, text: &str) {
            self.0.borrow_mut().push(text.to_string());
        }
        fn tool_warning(&self, text: &str) {
            self.tool_output(text);
        }
    }

    /// A server with the topic `tax` and one document in it. Returns the requests that change something, too.
    fn server() -> (Server, Arc<Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = server_url(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&changes);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut part = [0; 4096];
                // The body of an upload may come by itself.
                let complete = |request: &[u8]| match request.starts_with(b"POST") {
                    true => request.ends_with(b"}"),
                    false => request.ends_with(b"\r\n\r\n"),
                };
                while !complete(&request) {
                    let length = stream.read(&mut part).unwrap();
                    request.extend_from_slice(&part[..length]);
                }
                let request = String::from_utf8(request).unwrap();
                let line = request.lines().next().unwrap().replace(" HTTP/1.1", "");
                let topic = json!({ "id": "1", "key": "tax", "name": "Tax", "description": "", "can_edit": true });
                let body = match line.as_str() {
                    "GET /api/v1/knowledge" => json!({ "topics": [topic] }).to_string(),
                    "GET /api/v1/knowledge/topics/tax/documents" => {
                        let mut documents =
                            vec![json!({ "id": "d1", "name": "vat.md", "bytes": 4 })];
                        if !seen.lock().unwrap().is_empty() {
                            documents
                                .push(json!({ "id": "d2", "name": "own file.md", "bytes": 3 }));
                        }
                        json!(documents).to_string()
                    }
                    "GET /api/v1/knowledge/topics/tax/documents/d1" => "19 %".to_string(),
                    _ => {
                        seen.lock().unwrap().push(line);
                        json!({ "id": "d2" }).to_string()
                    }
                };
                let head = format!("Content-Length: {}\r\nConnection: close", body.len());
                let answer = format!("HTTP/1.1 200 OK\r\n{head}\r\n\r\n{body}");
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        (Server::new(url, Some("t".into()), None), changes)
    }

    #[test]
    fn an_area_gets_the_documents_of_a_topic_and_uploads_only_on_command() {
        let temp = tempfile::tempdir().unwrap();
        let docs = temp.path().join("docs");
        let rag = RagIndex::new(temp.path().to_path_buf(), Some(docs.clone()), None, None);
        let places = Places::new(&rag, &temp.path().join("state"));
        let (server, changes) = server();
        let command = |action: &str, area: Option<&str>, rest: &str| {
            let io = Lines::default();
            let options = Options {
                global: false,
                area,
                rest,
            };
            let servers = || Ok(vec![server.clone()]);
            let result = run(
                action,
                &options,
                &places,
                &servers,
                &|_| Ok(server.clone()),
                &io,
            );
            let mut lines = io.0.into_inner();
            lines.extend(result.err().map(|error| format!("{error:#}")));
            lines.join("\n")
        };
        assert!(command("connect", None, "pets").contains("there is no topic `pets`"));
        assert!(command("connect", None, "tax").contains("1 loaded, 0 removed, 0 uploaded"));
        assert_eq!(
            std::fs::read_to_string(docs.join("tax/vat.md")).unwrap(),
            "19 %"
        );

        std::fs::write(docs.join("tax/own file.md"), "own").unwrap();
        let shown = command("sync", None, "");
        assert!(shown.contains("own file.md (new)"), "{shown}");
        assert!(command("upload", Some("tax"), "").starts_with("Usage"));
        assert!(command("upload", Some("tax"), "other.md").contains("nothing to do for other.md"));
        assert!(changes.lock().unwrap().is_empty());
        let shown = command("upload", Some("TAX"), "own file.md");
        assert!(
            shown.contains("1 uploaded") && !shown.contains("Only here"),
            "{shown}"
        );
        assert_eq!(
            *changes.lock().unwrap(),
            ["POST /api/v1/knowledge/topics/tax/documents?replaces=none"]
        );
        assert!(command("sync", None, "").contains("0 loaded, 0 removed, 0 uploaded"));

        assert!(command("disconnect", Some("sap"), "").contains("connected to no topic"));
        assert!(command("disconnect", Some("tax"), "").contains("still here"));
        assert!(docs.join("tax/vat.md").exists());
        assert!(command("sync", None, "").contains("No area is connected"));
    }
}
