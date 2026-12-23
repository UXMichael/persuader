//! `fetch_url`: reads a web page, as Markdown when it is HTML.
//!
//! The user approves each request, because an address can carry data out of
//! the project. "Always allow" in an editor covers one server. So a redirect
//! to another server is not followed but reported, and the model has to ask
//! for the new address.

use super::{Approval, BuiltinTool, parse_args, string};
use crate::llm::ToolSpec;
use crate::tools::ToolContext;
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use regex::Regex;
use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION};
use serde_json::Value;
use std::sync::LazyLock;
use std::time::Duration;
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;
/// The converter recurses into nested elements; deeper pages only lose their
/// tags instead of overflowing the stack.
const MAX_NESTING: usize = 1_000;
const CONVERTER_STACK_BYTES: usize = 64 * 1024 * 1024;

pub struct FetchUrl;

fn parse_url(text: &str) -> Result<Url> {
    let url = Url::parse(text.trim()).with_context(|| format!("invalid URL `{text}`"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("only http and https URLs can be fetched");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("URLs with a user name or password are not supported");
    }
    Ok(url)
}

/// `fetch_url` with the server, which is what "Always allow" applies to.
fn label(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("fetch_url {host}:{port}"),
        None => format!("fetch_url {host}"),
    }
}

#[async_trait]
impl BuiltinTool for FetchUrl {
    fn name(&self) -> &'static str {
        "fetch_url"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_string(),
            description: Some(
                "Fetch a web page or text file with a GET request, e.g. documentation. HTML is returned as Markdown. Needs the user's approval."
                    .to_string(),
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "http or https address"}
                },
                "required": ["url"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.agent_tools
    }

    fn title(&self, args: &Value) -> String {
        format!("fetch_url {}", string(args, "url").unwrap_or_default())
    }

    fn approval(&self, _context: &ToolContext<'_>, args: &Value) -> Approval {
        // An invalid address is not fetched.
        match string(args, "url").map(parse_url) {
            Some(Ok(url)) => Approval::Ask(label(&url)),
            _ => Approval::NotNeeded,
        }
    }

    fn unbounded_output(&self) -> bool {
        true
    }

    async fn call(&self, _context: &ToolContext<'_>, args_json: &str) -> String {
        let args = match parse_args(args_json) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let Some(url) = string(&args, "url") else {
            return "Error: missing `url`".to_string();
        };
        match fetch(url).await {
            Ok(text) => text,
            Err(error) => format!("Error: {error:#}"),
        }
    }
}

/// The approval covers this server; an upgrade to https stays on it.
fn same_server(from: &Url, to: &Url) -> bool {
    let upgrade = from.scheme() == "http"
        && to.scheme() == "https"
        && from.port().is_none()
        && to.port().is_none();
    from.host_str() == to.host_str()
        && (upgrade
            || (from.scheme() == to.scheme()
                && from.port_or_known_default() == to.port_or_known_default()))
}

async fn fetch(url: &str) -> Result<String> {
    let url = parse_url(url)?;
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        let known = attempt
            .previous()
            .last()
            .is_some_and(|from| same_server(from, attempt.url()));
        if known && attempt.previous().len() <= MAX_REDIRECTS {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    let client = reqwest::Client::builder()
        .user_agent(concat!("persuader/", env!("CARGO_PKG_VERSION")))
        .timeout(TIMEOUT)
        .redirect(redirects)
        .build()?;
    let mut response = client
        .get(url)
        .header(
            ACCEPT,
            "text/html, text/*;q=0.9, application/json;q=0.9, */*;q=0.5",
        )
        .send()
        .await?;
    let status = response.status();
    let address = response.url().clone();
    if status.is_redirection()
        && let Some(target) = response
            .headers()
            .get(LOCATION)
            .and_then(|location| location.to_str().ok())
            .and_then(|location| address.join(location).ok())
    {
        return Ok(format!(
            "{address} redirects to {target}. Call `fetch_url` with that address to continue."
        ));
    }

    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    if !is_text(mime) {
        bail!("{address} is not text but `{mime}`");
    }
    let mut body = Vec::new();
    let mut cut = false;
    while let Some(chunk) = response.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BODY_BYTES {
            body.truncate(MAX_BODY_BYTES);
            cut = true;
            break;
        }
    }
    let mut text = decode(&body, &content_type);
    if mime.contains("html") || (mime.is_empty() && text.trim_start().starts_with('<')) {
        text = to_markdown(text).await?;
    }
    let note = if cut {
        format!(", only the first {} MB", MAX_BODY_BYTES >> 20)
    } else {
        String::new()
    };
    let header = format!("{address} (HTTP {}{note})", status.as_u16());
    if status.is_client_error() || status.is_server_error() {
        bail!("{header}\n\n{}", text.trim());
    }
    Ok(format!("{header}\n\n{}", text.trim()))
}

fn is_text(mime: &str) -> bool {
    mime.is_empty()
        || mime.starts_with("text/")
        || ["json", "xml", "javascript", "yaml", "toml"]
            .iter()
            .any(|kind| mime.contains(kind))
}

/// Decodes with the charset of the header; without one, text that is not
/// UTF-8 is read as Windows-1252, the usual encoding of old pages.
fn decode(body: &[u8], content_type: &str) -> String {
    let charset = content_type
        .split(';')
        .filter_map(|part| part.trim().strip_prefix("charset="))
        .next()
        .and_then(|name| encoding_rs::Encoding::for_label(name.trim_matches('"').as_bytes()));
    let encoding = charset.unwrap_or(match std::str::from_utf8(body) {
        // `error_len` is `None` when only the last character is cut off.
        Err(error) if error.error_len().is_some() => encoding_rs::WINDOWS_1252,
        _ => encoding_rs::UTF_8,
    });
    encoding.decode(body).0.into_owned()
}

async fn to_markdown(html: String) -> Result<String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .stack_size(CONVERTER_STACK_BYTES)
        .spawn(move || {
            let _ = sender.send(convert(&html));
        })?;
    receiver
        .await
        .map_err(|_| anyhow!("the page could not be converted to Markdown"))?
}

fn convert(html: &str) -> Result<String> {
    if nesting(html) > MAX_NESTING {
        static TAGS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?is)<script.*?</script>|<style.*?</style>|<[^>]*>")
                .expect("tag regex is valid")
        });
        return Ok(TAGS.replace_all(html, " ").into_owned());
    }
    htmd::HtmlToMarkdown::builder()
        .skip_tags(vec![
            "head", "script", "style", "noscript", "template", "svg", "iframe",
        ])
        .build()
        .convert(html)
        .context("the page could not be converted to Markdown")
}

/// Estimates how deep the elements of a page are nested.
fn nesting(html: &str) -> usize {
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<(/?)([a-zA-Z][a-zA-Z0-9-]*)").expect("tag regex is valid"));
    // These have no end tag or commonly go without one.
    const OPEN: [&str; 24] = [
        "area", "base", "br", "col", "dd", "dt", "embed", "hr", "img", "input", "li", "link",
        "meta", "option", "p", "param", "path", "source", "td", "th", "tr", "track", "use", "wbr",
    ];
    let mut depth = 0usize;
    let mut deepest = 0;
    for tag in TAG.captures_iter(html) {
        if OPEN.contains(&tag[2].to_ascii_lowercase().as_str()) {
            continue;
        }
        if tag[1].is_empty() {
            depth += 1;
            deepest = deepest.max(depth);
        } else {
            depth = depth.saturating_sub(1);
        }
    }
    deepest
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Answers one request per response on a local port.
    fn serve(responses: Vec<Vec<u8>>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0; 4_096];
                let _ = stream.read(&mut buffer);
                stream.write_all(&response).unwrap();
            }
        });
        address
    }

    fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut bytes = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
            body.len()
        )
        .into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    #[tokio::test]
    async fn returns_pages_as_markdown_and_follows_only_the_same_server() {
        let page = b"<html><head><title>x</title><style>p{}</style></head><body><h1>Gr\xfc\xdfe</h1><script>evil()</script><p>See <a href=\"/a\">this</a></p></body></html>";
        let base = serve(vec![
            response("302 Found", "Location: /page\r\n", b""),
            response("200 OK", "Content-Type: text/html\r\n", page),
            response("302 Found", "Location: http://example.com/x\r\n", b""),
            response("404 Not Found", "Content-Type: text/plain\r\n", b"gone"),
            response("200 OK", "Content-Type: image/png\r\n", b"x"),
        ]);
        assert_eq!(
            fetch(&base).await.unwrap(),
            format!("{base}/page (HTTP 200)\n\n# Grüße\n\nSee [this](/a)")
        );
        let other = fetch(&base).await.unwrap();
        assert!(
            other.contains("redirects to http://example.com/x."),
            "{other}"
        );
        let missing = fetch(&base).await.unwrap_err().to_string();
        assert!(missing.ends_with("(HTTP 404)\n\ngone"), "{missing}");
        let image = fetch(&base).await.unwrap_err().to_string();
        assert!(image.contains("not text"), "{image}");
    }

    #[test]
    fn asks_per_server_and_refuses_other_addresses() {
        let url = parse_url("https://docs.rs:8443/a?b=c").unwrap();
        assert_eq!(label(&url), "fetch_url docs.rs:8443");
        for bad in [
            "file:///etc/passwd",
            "ftp://a/b",
            "https://docs.rs@evil.com/",
            "nope",
        ] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn redirects_stay_on_the_approved_server() {
        let same = |from: &str, to: &str| {
            same_server(&Url::parse(from).unwrap(), &Url::parse(to).unwrap())
        };
        assert!(same("http://a.com/x", "https://a.com/x"));
        assert!(!same("https://a.com", "http://a.com"));
        assert!(!same("https://a.com", "https://b.com"));
        assert!(!same("http://a.com", "http://a.com:8080"));
    }

    #[tokio::test]
    async fn deeply_nested_pages_do_not_overflow_the_stack() {
        for depth in [MAX_NESTING - 1, 500_000] {
            let html = format!("{}deep", "<div>".repeat(depth));
            assert_eq!(to_markdown(html).await.unwrap().trim(), "deep");
        }
    }

    #[test]
    fn decodes_the_charset_of_the_header() {
        assert_eq!(decode(b"\xfc", "text/html; charset=iso-8859-1"), "ü");
        assert_eq!(decode("ü".as_bytes(), "text/html"), "ü");
        assert_eq!(decode(b"\xfc!", "text/html"), "ü!");
    }
}
