//! OAuth for remote MCP servers, and the connection to the hosted Tableau MCP
//! server at <https://mcp.tableau.com>.
//!
//! Authentication uses rmcp's OAuth support: protected-resource and
//! authorization-server discovery, Client ID Metadata Documents, dynamic
//! client registration, PKCE (S256), RFC 8707 resource binding and automatic
//! token refresh. This crate only adds what rmcp leaves to the application:
//!
//! * a [`FileCredentialStore`] so the sign-in survives restarts,
//! * the interactive part of the browser login: a loopback listener that
//!   receives the redirect and opening the system browser, and
//! * manual endpoints ([`OAuthSettings::authorization_endpoint`]) for plain
//!   OAuth 2.0 servers that publish no discovery metadata.
//!
//! [`authorize`] works for any MCP server; Persuader uses it for `mcp_servers`
//! entries with `oauth`. [`connect_transport`] is the Tableau preset on top of
//! it, configured by environment variables:
//!
//! * `TABLEAU_MCP_URL`: MCP endpoint (default `https://mcp.tableau.com`)
//! * `TABLEAU_MCP_CLIENT_METADATA_URL`: HTTPS URL of the Client ID Metadata
//!   Document (CIMD) that identifies Persuader (default
//!   [`DEFAULT_CLIENT_METADATA_URL`])
//! * `TABLEAU_MCP_CLIENT_ID` / `TABLEAU_MCP_CLIENT_SECRET`: a pre-registered
//!   OAuth client instead of CIMD or dynamic client registration
//! * `TABLEAU_MCP_REDIRECT_PORT`: loopback port of the OAuth redirect
//!   (default 33418, `0` picks a free port)
//! * `TABLEAU_MCP_SCOPE`: space separated scopes (default: chosen by the server)
//! * `PERSUADER_STATE_DIR`: directory of the credential cache (default `~/.persuader`)
//!
//! Tableau Cloud's authorization server (`sso.online.tableau.com`) does not
//! offer dynamic client registration; it identifies clients by a Client ID
//! Metadata Document: a JSON file on an HTTPS URL that is also the client id.
//! `docs/oauth/client-metadata.json` in the repository is that document; it must be
//! published at the URL it names (see the README). The document is not tied to
//! Tableau, so other servers that accept CIMD use it too.

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationManager, AuthorizationMetadata, AuthorizationRequest,
    AuthorizationSession, CredentialStore, OAuthState, StoredCredentials,
};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

/// Endpoint of the hosted Tableau MCP service (all Tableau Cloud pods).
pub const TABLEAU_MCP_URL: &str = "https://mcp.tableau.com";

/// HTTP client that adds (and refreshes) the OAuth bearer token on every
/// request.
pub type OAuthClient = AuthClient<reqwest::Client>;

/// Transport to the Tableau MCP server.
pub type TableauTransport = StreamableHttpClientTransport<OAuthClient>;

const CLIENT_NAME: &str = "Persuader";

/// Where Persuader's Client ID Metadata Document is published.
pub const DEFAULT_CLIENT_METADATA_URL: &str =
    "https://uxmichael.github.io/persuader/oauth/client-metadata.json";
/// Fixed loopback port, so the redirect URI matches the metadata document
/// even for authorization servers that compare the port.
pub const DEFAULT_REDIRECT_PORT: u16 = 33418;
const CALLBACK_PATH: &str = "/callback";
const REDIRECT_HOST: &str = "127.0.0.1";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const CREDENTIALS_FILE: &str = "tableau-oauth.json";
/// Directory (under the state directory) of the caches of `mcp_servers` entries.
const MCP_CREDENTIALS_DIR: &str = "mcp-oauth";

/// How to sign in to one MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthSettings {
    /// Name of the service in messages ("Tableau", "MCP server `docs`").
    pub display_name: String,
    /// The MCP endpoint (the protected resource).
    pub url: String,
    /// Where the client id and tokens are cached.
    pub credentials_path: PathBuf,
    /// Client ID Metadata Document, used when the authorization server
    /// supports CIMD and no `client_id` is set.
    pub client_metadata_url: Option<String>,
    /// Pre-registered client; skips CIMD and dynamic client registration.
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    /// Scopes to request; empty lets rmcp choose from the server metadata.
    pub scopes: Vec<String>,
    /// Loopback port of the redirect, `0` picks a free one.
    pub redirect_port: u16,
    /// Endpoints for servers without discovery metadata (plain OAuth 2.0).
    /// Both must be set together; they need a `client_id`.
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    /// Allow discovered OAuth endpoints on private network addresses (an
    /// identity provider in the LAN). Off by default as SSRF protection.
    pub allow_private_addresses: bool,
}

impl OAuthSettings {
    /// Settings with Persuader's defaults: CIMD at
    /// [`DEFAULT_CLIENT_METADATA_URL`], redirect port [`DEFAULT_REDIRECT_PORT`].
    pub fn new(
        display_name: impl Into<String>,
        url: impl Into<String>,
        credentials_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            display_name: display_name.into(),
            url: url.into(),
            credentials_path: credentials_path.into(),
            client_metadata_url: Some(DEFAULT_CLIENT_METADATA_URL.to_string()),
            client_id: None,
            client_secret: None,
            scopes: Vec::new(),
            redirect_port: DEFAULT_REDIRECT_PORT,
            authorization_endpoint: None,
            token_endpoint: None,
            allow_private_addresses: false,
        }
    }

    /// The manual endpoints as rmcp metadata, or `None` for discovery.
    fn manual_metadata(&self) -> Result<Option<AuthorizationMetadata>> {
        match (&self.authorization_endpoint, &self.token_endpoint) {
            (None, None) => Ok(None),
            (Some(authorization), Some(token)) => {
                if self.client_id.is_none() {
                    bail!("OAuth endpoints without discovery need a client_id");
                }
                for endpoint in [authorization, token] {
                    Url::parse(endpoint)
                        .with_context(|| format!("invalid OAuth endpoint `{endpoint}`"))?;
                }
                let mut metadata = AuthorizationMetadata::default();
                metadata.authorization_endpoint = authorization.clone();
                metadata.token_endpoint = token.clone();
                metadata.code_challenge_methods_supported = Some(vec!["S256".into()]);
                Ok(Some(metadata))
            }
            _ => bail!("set both authorization_endpoint and token_endpoint, or neither"),
        }
    }
}

/// The MCP endpoint, honouring `TABLEAU_MCP_URL`.
pub fn server_url() -> String {
    std::env::var("TABLEAU_MCP_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| TABLEAU_MCP_URL.to_string())
}

/// The Tableau preset of [`OAuthSettings`], from the `TABLEAU_MCP_*`
/// environment variables.
pub fn tableau_settings() -> Result<OAuthSettings> {
    let mut settings =
        OAuthSettings::new("Tableau", server_url(), state_dir()?.join(CREDENTIALS_FILE));
    if let Some(url) = env_value("TABLEAU_MCP_CLIENT_METADATA_URL") {
        settings.client_metadata_url = Some(url);
    }
    settings.client_id = env_value("TABLEAU_MCP_CLIENT_ID");
    settings.client_secret = env_value("TABLEAU_MCP_CLIENT_SECRET");
    if let Some(port) = env_value("TABLEAU_MCP_REDIRECT_PORT") {
        settings.redirect_port = port
            .trim()
            .parse::<u16>()
            .with_context(|| format!("TABLEAU_MCP_REDIRECT_PORT `{port}` is not a port number"))?;
    }
    if let Some(scope) = env_value("TABLEAU_MCP_SCOPE") {
        settings.scopes = scope.split_whitespace().map(str::to_string).collect();
    }
    Ok(settings)
}

/// Cache file of the `mcp_servers` entry `server`: `mcp-oauth/<server>.json`
/// in the state directory, with characters unsafe in file names replaced.
pub fn mcp_credentials_path(server: &str) -> Result<PathBuf> {
    let file: String = server
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Ok(state_dir()?
        .join(MCP_CREDENTIALS_DIR)
        .join(format!("{file}.json")))
}

/// Returns an authorized transport to the Tableau MCP server.
///
/// Cached credentials are reused (and refreshed by rmcp when they expire).
/// Without usable credentials the system browser is opened for the Tableau
/// Cloud sign-in; `notify` receives the progress messages for the user.
pub async fn connect_transport(notify: &dyn Fn(&str)) -> Result<TableauTransport> {
    let settings = tableau_settings()?;
    let client = authorize(&settings, notify).await?;
    Ok(StreamableHttpClientTransport::with_client(
        client,
        StreamableHttpClientTransportConfig::with_uri(settings.url),
    ))
}

/// Returns an HTTP client that is signed in to the server of `settings`.
///
/// Cached credentials are reused (and refreshed by rmcp when they expire).
/// Without usable credentials the system browser is opened for the sign-in;
/// `notify` receives the progress messages for the user. The wait for the
/// browser is bounded by its own five minute timeout, not by the MCP timeout.
pub async fn authorize(settings: &OAuthSettings, notify: &dyn Fn(&str)) -> Result<OAuthClient> {
    let store = FileCredentialStore::new(settings.credentials_path.clone());
    let manager = match authorize_from_cache(settings, &store).await? {
        Some(manager) => manager,
        None => browser_login(settings, &store, notify).await?,
    };
    Ok(AuthClient::new(reqwest::Client::default(), manager))
}

/// Forgets the cached Tableau sign-in, so the next start signs in again
/// (for example to switch to another Tableau Cloud site).
pub async fn sign_out() -> Result<()> {
    FileCredentialStore::new(state_dir()?.join(CREDENTIALS_FILE))
        .clear()
        .await
        .map_err(|error| anyhow!("{error}"))
}

async fn new_manager(
    settings: &OAuthSettings,
    store: &FileCredentialStore,
) -> Result<AuthorizationManager> {
    let url = settings.url.as_str();
    let mut manager = if settings.allow_private_addresses {
        AuthorizationManager::new_allowing_private_addresses(url).await
    } else {
        AuthorizationManager::new(url).await
    }
    .with_context(|| format!("invalid {} URL `{url}`", settings.display_name))?;
    if let Some(metadata) = settings.manual_metadata()? {
        manager.set_metadata(metadata);
    }
    manager.set_credential_store(store.clone());
    Ok(manager)
}

/// Loads cached credentials and makes sure they still yield an access token,
/// refreshing it if needed. `None` means an interactive sign-in is required.
async fn authorize_from_cache(
    settings: &OAuthSettings,
    store: &FileCredentialStore,
) -> Result<Option<AuthorizationManager>> {
    if store.load().await.ok().flatten().is_none() {
        return Ok(None);
    }
    let name = &settings.display_name;
    let mut manager = new_manager(settings, store).await?;
    match manager.initialize_from_store().await {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(error) => {
            return Err(anyhow!(error))
                .with_context(|| format!("could not load the cached {name} sign-in"));
        }
    }
    match manager.get_access_token().await {
        Ok(_) => Ok(Some(manager)),
        Err(AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_)) => Ok(None),
        Err(error) => Err(anyhow!(error))
            .with_context(|| format!("could not refresh the {name} access token")),
    }
}

async fn browser_login(
    settings: &OAuthSettings,
    store: &FileCredentialStore,
    notify: &dyn Fn(&str),
) -> Result<AuthorizationManager> {
    let name = settings.display_name.as_str();
    let wanted_port = settings.redirect_port;
    let listener = TcpListener::bind((REDIRECT_HOST, wanted_port))
        .await
        .with_context(|| {
            format!("could not listen on {REDIRECT_HOST}:{wanted_port} for the OAuth callback (configure another redirect port)")
        })?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://{REDIRECT_HOST}:{port}{CALLBACK_PATH}");

    let mut request = AuthorizationRequest::new(&redirect_uri).with_client_name(CLIENT_NAME);
    if let Some(metadata_url) = &settings.client_metadata_url {
        request = request.with_client_metadata_url(metadata_url);
    }
    if let Some(client_id) = &settings.client_id {
        request = request.with_preregistered_client(client_id);
        if let Some(secret) = &settings.client_secret {
            request = request.with_client_secret(secret);
        }
    }
    if !settings.scopes.is_empty() {
        request = request.with_scopes(settings.scopes.iter().cloned());
    }

    let manager = new_manager(settings, store).await?;
    let session = if settings.authorization_endpoint.is_some() {
        // Without discovery, `OAuthState::start_authorization` would probe
        // the server and replace the manual endpoints.
        AuthorizationSession::new(manager, request)
            .await
            .map_err(|(_, error)| start_error(settings, &error))?
    } else {
        let mut state = OAuthState::Unauthorized(manager);
        if let Err(error) = state.start_authorization(request).await {
            return Err(start_error(settings, &error));
        }
        match state {
            OAuthState::Session(session) => session,
            _ => bail!("the {name} sign-in did not start"),
        }
    };
    let authorization_url = session.auth_url.clone();

    notify(&format!("Opening the browser to sign in to {name} ..."));
    let link = authorization_url.clone();
    let opened = tokio::task::spawn_blocking(move || open::that(link))
        .await
        .map(|result| result.is_ok())
        .unwrap_or(false);
    if !opened {
        notify(&format!(
            "Could not open a browser. Open this URL to sign in to {name}:\n{authorization_url}"
        ));
    }

    let callback = tokio::time::timeout(LOGIN_TIMEOUT, await_callback(&listener, name))
        .await
        .map_err(|_| {
            anyhow!(
                "timed out after {}s waiting for the {name} sign-in in the browser",
                LOGIN_TIMEOUT.as_secs()
            )
        })??;
    session
        .handle_callback_url(callback.as_str())
        .await
        .map_err(|error| anyhow!(error))
        .with_context(|| format!("the {name} sign-in could not be completed"))?;
    Ok(session.auth_manager)
}

/// Turns a failed start of the sign-in into a helpful error.
fn start_error(settings: &OAuthSettings, error: &AuthError) -> anyhow::Error {
    let hint = match (error, &settings.client_metadata_url) {
        (AuthError::RegistrationFailed(_), Some(metadata_url)) if settings.client_id.is_none() => {
            format!(
                " (the server neither accepts the Client ID Metadata Document {metadata_url} \
                 nor offers dynamic client registration; check that the document is reachable, \
                 or configure a pre-registered client_id)"
            )
        }
        _ => String::new(),
    };
    // rmcp's `Display` omits the underlying cause (DNS, TLS, proxy, ...),
    // which is the only useful part when discovery fails, so add it.
    anyhow!("{}{hint}", error_chain(error)).context(format!(
        "could not start the {} OAuth sign-in",
        settings.display_name
    ))
}

/// Accepts connections on the loopback listener until the OAuth redirect
/// arrives and returns its full URL. Other requests (e.g. `/favicon.ico`)
/// get a 404 and are ignored.
async fn await_callback(listener: &TcpListener, service: &str) -> Result<Url> {
    loop {
        let (mut socket, _) = listener
            .accept()
            .await
            .context("could not accept the OAuth callback")?;
        let Some(target) = read_request_target(&mut socket).await? else {
            continue;
        };
        let callback = Url::parse(&format!("http://{REDIRECT_HOST}{target}"))
            .context("the OAuth callback is not a valid URL")?;
        if callback.path() != CALLBACK_PATH {
            let _ = socket
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            continue;
        }
        let error = callback
            .query_pairs()
            .find(|(key, _)| key == "error")
            .map(|(_, value)| value.into_owned());
        let (title, text) = match &error {
            None => (
                format!("{} sign-in complete.", html_escape(service)),
                "You can close this window and return to Persuader.",
            ),
            Some(_) => (
                format!("{} sign-in failed.", html_escape(service)),
                "Return to Persuader for details.",
            ),
        };
        let page = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
             <html><body><h2>{title}</h2><p>{text}</p></body></html>"
        );
        let _ = socket.write_all(page.as_bytes()).await;
        let _ = socket.flush().await;
        if let Some(error) = error {
            let description = callback
                .query_pairs()
                .find(|(key, _)| key == "error_description")
                .map(|(_, value)| format!(": {value}"))
                .unwrap_or_default();
            bail!("the {service} sign-in was refused ({error}{description})");
        }
        return Ok(callback);
    }
}

/// Reads an HTTP request head and returns its request target, or `None`
/// for a connection that closed or sent garbage.
async fn read_request_target(socket: &mut tokio::net::TcpStream) -> Result<Option<String>> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = socket.read(&mut buffer).await?;
        if read == 0 {
            return Ok(None);
        }
        head.extend_from_slice(&buffer[..read]);
        if head.len() > 16 * 1024 {
            return Ok(None);
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut parts = head.lines().next().unwrap_or_default().split_whitespace();
    Ok(match (parts.next(), parts.next()) {
        (Some("GET"), Some(target)) if target.starts_with('/') => Some(target.to_string()),
        _ => None,
    })
}

/// Formats `error` with all of its sources, separated by `: `.
fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        // Some errors already include their source in their own message.
        if !text.ends_with(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Persuader's state directory: `PERSUADER_STATE_DIR` or `~/.persuader`.
fn state_dir() -> Result<PathBuf> {
    if let Some(dir) = env_value("PERSUADER_STATE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let home = env_value("HOME")
        .or_else(|| env_value("USERPROFILE"))
        .context("cannot determine the home directory for the OAuth credential cache")?;
    Ok(PathBuf::from(home).join(".persuader"))
}

/// Escapes text for the callback page (server names come from the config).
fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Persists rmcp's OAuth credentials (client id and tokens) as JSON.
#[derive(Debug, Clone)]
pub struct FileCredentialStore {
    path: PathBuf,
}

impl FileCredentialStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn store_error(context: &str, path: &Path, error: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(format!("{context} `{}`: {error}", path.display()))
}

#[async_trait]
impl CredentialStore for FileCredentialStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let text = match tokio::fs::read_to_string(&self.path).await {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(store_error("could not read", &self.path, error)),
        };
        // A corrupt or outdated cache only means signing in again.
        Ok(serde_json::from_str(&text).ok())
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        if let Some(parent) = self.path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| store_error("could not create", parent, error))?;
        }
        let body = serde_json::to_vec_pretty(&credentials)
            .map_err(|error| store_error("could not serialize", &self.path, error))?;
        tokio::fs::write(&self.path, body)
            .await
            .map_err(|error| store_error("could not write", &self.path, error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    async fn clear(&self) -> Result<(), AuthError> {
        match tokio::fs::remove_file(&self.path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(store_error("could not delete", &self.path, error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_chain_includes_the_sources() {
        let io = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "connection refused");
        let error = AuthError::DiscoveryRequestFailed {
            url: Url::parse("https://mcp.tableau.com").unwrap(),
            source: Box::new(io),
        };
        assert_eq!(
            error_chain(&error),
            "OAuth metadata discovery failed for https://mcp.tableau.com/: connection refused"
        );
    }

    #[test]
    fn client_metadata_document_matches_the_defaults() {
        let document: serde_json::Value =
            serde_json::from_str(include_str!("../../../../docs/oauth/client-metadata.json"))
                .unwrap();
        assert_eq!(document["client_id"], DEFAULT_CLIENT_METADATA_URL);
        let redirect = format!("http://{REDIRECT_HOST}:{DEFAULT_REDIRECT_PORT}{CALLBACK_PATH}");
        assert!(
            document["redirect_uris"]
                .as_array()
                .unwrap()
                .iter()
                .any(|uri| uri == &redirect)
        );
        assert_eq!(document["token_endpoint_auth_method"], "none");
    }

    #[tokio::test]
    async fn file_store_round_trips_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileCredentialStore::new(dir.path().join("nested").join(CREDENTIALS_FILE));
        assert!(store.load().await.unwrap().is_none());

        let credentials =
            StoredCredentials::new("client-1".into(), None, vec!["read".into()], Some(42))
                .with_issuer(Some("https://issuer".into()));
        store.save(credentials).await.unwrap();
        let loaded = store.load().await.unwrap().unwrap();
        assert_eq!(loaded.client_id, "client-1");
        assert_eq!(loaded.granted_scopes, vec!["read".to_string()]);
        assert_eq!(loaded.token_received_at, Some(42));
        assert_eq!(loaded.issuer.as_deref(), Some("https://issuer"));

        store.clear().await.unwrap();
        assert!(store.load().await.unwrap().is_none());
        store.clear().await.unwrap();
    }

    #[tokio::test]
    async fn corrupt_cache_counts_as_signed_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CREDENTIALS_FILE);
        std::fs::write(&path, "{not json").unwrap();
        assert!(
            FileCredentialStore::new(path)
                .load()
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn callback_listener_skips_other_paths_and_returns_the_redirect() {
        let listener = TcpListener::bind((REDIRECT_HOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let browser = tokio::spawn(async move {
            for target in ["/favicon.ico", "/callback?code=abc&state=xyz"] {
                let mut socket = tokio::net::TcpStream::connect((REDIRECT_HOST, port))
                    .await
                    .unwrap();
                socket
                    .write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
                let mut response = String::new();
                socket.read_to_string(&mut response).await.unwrap();
                assert!(response.starts_with("HTTP/1.1"));
            }
        });
        let callback = await_callback(&listener, "Test").await.unwrap();
        browser.await.unwrap();
        assert_eq!(callback.path(), CALLBACK_PATH);
        let pairs: Vec<_> = callback.query_pairs().into_owned().collect();
        assert!(pairs.contains(&("code".into(), "abc".into())));
        assert!(pairs.contains(&("state".into(), "xyz".into())));
    }

    #[tokio::test]
    async fn callback_listener_reports_a_refused_sign_in() {
        let listener = TcpListener::bind((REDIRECT_HOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut socket = tokio::net::TcpStream::connect((REDIRECT_HOST, port))
                .await
                .unwrap();
            socket
                .write_all(
                    b"GET /callback?error=access_denied&error_description=nope HTTP/1.1\r\n\r\n",
                )
                .await
                .unwrap();
            let mut response = Vec::new();
            let _ = socket.read_to_end(&mut response).await;
        });
        let error = await_callback(&listener, "Test")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("access_denied"), "{error}");
        assert!(error.contains("nope"), "{error}");
    }

    #[test]
    fn manual_endpoints_become_metadata() {
        let mut settings = OAuthSettings::new("Test", "https://mcp.example.com", "/tmp/x.json");
        assert!(settings.manual_metadata().unwrap().is_none());

        settings.authorization_endpoint = Some("https://idp.example.com/authorize".into());
        let error = settings.manual_metadata().unwrap_err().to_string();
        assert!(error.contains("both"), "{error}");

        settings.token_endpoint = Some("https://idp.example.com/token".into());
        let error = settings.manual_metadata().unwrap_err().to_string();
        assert!(error.contains("client_id"), "{error}");

        settings.client_id = Some("persuader".into());
        let metadata = settings.manual_metadata().unwrap().unwrap();
        assert_eq!(
            metadata.authorization_endpoint,
            "https://idp.example.com/authorize"
        );
        assert_eq!(metadata.token_endpoint, "https://idp.example.com/token");

        settings.token_endpoint = Some("not a url".into());
        assert!(settings.manual_metadata().is_err());
    }

    #[test]
    fn mcp_credentials_paths_are_safe_file_names() {
        let path = mcp_credentials_path("my server/../x").unwrap();
        assert_eq!(path.file_name().unwrap(), "my_server____x.json");
        assert_eq!(
            path.parent().unwrap().file_name().unwrap(),
            MCP_CREDENTIALS_DIR
        );
    }

    #[test]
    fn callback_page_escapes_the_service_name() {
        assert_eq!(html_escape("<a&b>"), "&lt;a&amp;b&gt;");
    }
}
