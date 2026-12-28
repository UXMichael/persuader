//! The persuader-servers of the user (`/servers`): signing in, and the extensions they offer. `servers.json` in the
//! state directory is shared with the desktop app, the tokens are in the keychain of the system.

use anyhow::{Context, Result, anyhow, bail};
use persuader_client::{Server, Servers, extensions::Offered, server_url};
use persuader_extensions::{Extensions, server_source};
use std::future::Future;
use std::path::{Path, PathBuf};

use crate::cli::commands::CommandOutput;

pub fn file() -> Result<PathBuf> {
    let state = persuader_config::state_dir().context("could not find the home directory")?;
    Ok(state.join("servers.json"))
}

/// Commands are not async, but run inside of the runtime: the requests get their own thread.
pub fn wait<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| scope.spawn(work).join())
        .map_err(|_| anyhow!("the request has failed"))?
}

pub fn block_on<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(future)
}

pub fn known(url: &str) -> Result<Server> {
    let url = server_url(url)?;
    let servers = Servers::load(&file()?)?;
    let server = servers.find(&url).filter(|server| server.token.is_some());
    server.cloned().with_context(|| format!("you are not signed in to {url}; use /servers login {url} in the terminal or the page \"Server\" of the desktop app"))
}

/// Loads an extension for [`persuader_extensions::Load`].
pub fn load(url: &str, name: &str, folder: &Path) -> Result<()> {
    wait(|| load_from(&known(url)?, name, folder))
}

fn load_from(server: &Server, name: &str, folder: &Path) -> Result<()> {
    block_on(persuader_client::extensions::download(server, name))?.write(folder)
}

/// What the servers offer, for `/extensions offered`.
pub fn show_offered(all: &Extensions, io: &dyn CommandOutput) -> Result<()> {
    let answers = wait(|| {
        let servers = Servers::load(&file()?)?.servers;
        let ask = |server: Server| {
            let offered = match &server.token {
                Some(_) => block_on(persuader_client::extensions::offered(&server)),
                None => Err(anyhow!("you are not signed in")),
            };
            (server.url.to_string(), offered)
        };
        Ok(servers.into_iter().map(ask).collect::<Vec<_>>())
    })?;
    if answers.is_empty() {
        io.tool_output("No persuader-server. /servers login <address> signs in to one.");
    }
    for (url, offered) in answers {
        match offered {
            Ok(offered) if offered.is_empty() => {
                io.tool_output(&format!("{url} offers you no extensions."))
            }
            Ok(offered) => {
                let lines: Vec<String> = offered.iter().map(|it| line(all, &url, it)).collect();
                io.tool_output(&crate::utils::visible(&format!(
                    "{url}\n{}",
                    lines.join("\n")
                )));
            }
            Err(error) => io.tool_warning(&crate::utils::visible(&format!("{url}: {error:#}"))),
        }
    }
    Ok(())
}

/// An extension with what the user can do. The text comes from the server and stays on one line.
fn line(all: &Extensions, url: &str, offered: &Offered) -> String {
    let text = |key: &str| {
        let value = offered.contents[key].as_str().unwrap_or_default();
        value.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let source = server_source(url, &offered.name);
    let next = match all.find(&offered.name) {
        None => format!("/extensions install {source}"),
        Some(it) if it.fingerprint == offered.fingerprint => "installed".to_string(),
        Some(it) if all.source_of(it).as_ref() == Some(&source) => {
            format!(
                "another version is installed: /extensions update {}",
                offered.name
            )
        }
        Some(_) => "one of this name from elsewhere is installed".to_string(),
    };
    format!(
        "  {} {}: {}\n    {next}",
        offered.name,
        text("version"),
        text("description")
    )
}

/// `/servers` in the terminal.
pub fn command(arguments: &str, io: &dyn CommandOutput) -> Result<()> {
    let words: Vec<&str> = arguments.split_whitespace().collect();
    match words[..] {
        [] => {
            let servers = wait(|| Servers::load(&file()?))?.servers;
            if servers.is_empty() {
                io.tool_output("No persuader-server. /servers login <address> signs in to one.");
            }
            for server in servers {
                let state = if server.token.is_some() {
                    "signed in"
                } else {
                    "not signed in"
                };
                io.tool_output(&format!("{} ({state})", server.url));
            }
        }
        ["login", address] => {
            let url = server_url(address)?;
            io.tool_output(&format!(
                "Opening the browser to sign in to {url} ... Ctrl-C ends persuader."
            ));
            let server = wait(|| {
                block_on(persuader_client::login(&url, "persuader", |page| {
                    if open::that_detached(page.as_str()).is_err() {
                        eprintln!(
                            "Could not open a browser. Open this address on this computer:\n{page}"
                        );
                    }
                    Ok(())
                }))
            })?;
            let in_keychain = change(|servers| servers.set(server), &url)?;
            io.tool_output(&format!(
                "Signed in to {url}. /extensions offered shows its extensions."
            ));
            if !in_keychain {
                io.tool_warning("There is no keychain on this computer: the token is in servers.json, which only you can read.");
            }
        }
        ["logout", address] => {
            let url = server_url(address)?;
            if wait(|| Servers::load(&file()?))?.find(&url).is_none() {
                bail!("{url} is no known server");
            }
            change(|servers| servers.remove(&url), &url)?;
            io.tool_output(&format!("Forgot {url} and its token."));
        }
        _ => bail!("Usage: /servers [login <address> | logout <address>]"),
    }
    Ok(())
}

/// Other tools change the file, too, so it is read anew. Returns whether the token of `url` is in the keychain.
fn change(change: impl FnOnce(&mut Servers) + Send, url: &url::Url) -> Result<bool> {
    wait(|| {
        let path = file()?;
        let mut servers = Servers::load(&path)?;
        change(&mut servers);
        servers.save(&path)?;
        Ok(servers.find(url).is_none_or(Server::in_keychain))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use persuader_extensions::Scope;
    use serde_json::json;
    use std::io::{Read, Write};

    /// A server that answers one request with `body`.
    fn server(body: String) -> Server {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = server_url(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let length = stream.read(&mut [0; 4096]).unwrap();
            assert!(length > 0);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close",
                body.len()
            );
            stream
                .write_all(format!("{head}\r\n\r\n{body}").as_bytes())
                .unwrap();
        });
        Server::new(url, Some("t".into()), None)
    }

    #[tokio::test]
    async fn an_extension_is_installed_from_a_server_and_its_new_version_is_noticed() {
        let temp = tempfile::tempdir().unwrap();
        let (target, state) = (temp.path().join("extensions"), temp.path().join("state"));
        let read = || Extensions::read(&[(target.clone(), Scope::User)], Some(&state));
        // {"name":"kit"}
        let files = json!([{ "path": "extension.json", "content": "eyJuYW1lIjoia2l0In0=" }]);
        let server =
            server(json!({ "name": "kit", "fingerprint": "f", "files": files }).to_string());
        let url = server.url.to_string();
        let offer = |fingerprint: &str| Offered {
            name: "kit".into(),
            contents: json!({ "version": "2", "description": "a\nb" }),
            fingerprint: fingerprint.into(),
            bytes: 1,
        };
        let source = server_source(&url, "kit");
        assert_eq!(
            line(&read(), &url, &offer("x")),
            format!("  kit 2: a b\n    /extensions install {source}")
        );

        let load = |_: &str, name: &str, folder: &Path| wait(|| load_from(&server, name, folder));
        let kit = read()
            .install(&source, temp.path(), &target, Scope::User, &load)
            .unwrap();
        assert!(line(&read(), &url, &offer(&kit.fingerprint)).ends_with("    installed"));
        assert!(line(&read(), &url, &offer("x")).ends_with("/extensions update kit"));
        assert!(
            line(&read(), "https://other.example/", &offer("x"))
                .ends_with("from elsewhere is installed")
        );
    }
}
