//! Browser-based OAuth 2.1 (authorization code + PKCE) login for the
//! Tableau MCP server at <https://mcp.tableau.com>.
//!
//! The flow works like this:
//!
//! 1. Discover the authorization and token endpoints through
//!    `/.well-known/oauth-authorization-server` (or environment overrides).
//! 2. Bind a loopback listener on a random port, register the client if no
//!    client id is configured, and open the system browser at the
//!    authorization endpoint with a PKCE S256 challenge and random `state`.
//! 3. Catch the redirect, verify `state`, and exchange the code for tokens.
//! 4. Cache the tokens on disk and refresh them silently when they expire.
//!
//! The client id can be provided via `TABLEAU_MCP_CLIENT_ID`; when it is not
//! set and the server publishes a registration endpoint, the client is
//! registered dynamically (RFC 7591).

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

pub const TABLEAU_MCP_URL: &str = "https://mcp.tableau.com";

const CALLBACK_PATH: &str = "/callback";
const REDIRECT_HOST: &str = "127.0.0.1";
const DEFAULT_SCOPE: &str = "openid profile email offline_access";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const EXPIRY_MARGIN_SECS: u64 = 30;

/// Unreserved characters allowed in a PKCE `code_verifier` (RFC 7636).
const PKCE_ALPHABET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";

#[derive(Debug, Deserialize)]
struct ServerMetadata {
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    registration_endpoint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RegisteredClient {
    #[serde(default)]
    client_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedTokens {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_at: Option<u64>,
    #[serde(default)]
    client_id: Option<String>,
}

impl CachedTokens {
    fn fresh(&self) -> bool {
        self.expires_at
            .map(|expires_at| now_secs() + EXPIRY_MARGIN_SECS < expires_at)
            .unwrap_or(true)
    }
}

/// Returns a valid Tableau access token, signing in through the browser when
/// needed and refreshing silently when the cached token has expired.
pub async fn access_token() -> Result<String> {
    let http = reqwest::Client::new();
    let metadata = discover(&http).await?;

    let cached = load_tokens().unwrap_or(None);
    if let Some(tokens) = &cached {
        if tokens.fresh() {
            return Ok(tokens.access_token.clone());
        }
        if tokens.refresh_token.is_some() {
            match refresh_tokens(&http, &metadata, tokens).await {
                Ok(fresh) => {
                    save_tokens(&fresh)?;
                    return Ok(fresh.access_token);
                }
                Err(error) => eprintln!("Tableau token refresh failed ({error:#}); signing in again."),
            }
        }
    }

    let tokens = browser_login().await?;
    save_tokens(&tokens)?;
    Ok(tokens.access_token)
}

/// Returns an `Authorization` header value ("Bearer <token>") for the Tableau
/// MCP server, running the browser OAuth 2.1 login when needed.
pub async fn authorization_header() -> Result<String> {
    Ok(format!("Bearer {}", access_token().await?))
}

async fn discover(http: &reqwest::Client) -> Result<ServerMetadata> {
    if let (Ok(authorization), Ok(token)) = (
        std::env::var("TABLEAU_MCP_AUTH_ENDPOINT"),
        std::env::var("TABLEAU_MCP_TOKEN_ENDPOINT"),
    ) {
        return Ok(ServerMetadata {
            authorization_endpoint: authorization,
            token_endpoint: token,
            registration_endpoint: std::env::var("TABLEAU_MCP_REGISTRATION_ENDPOINT").ok(),
        });
    }
    let url = format!("{TABLEAU_MCP_URL}/.well-known/oauth-authorization-server");
    let response = http
        .get(&url)
        .send()
        .await
        .with_context(|| format!("could not fetch `{url}`"))?
        .error_for_status()
        .with_context(|| format!("the server did not publish OAuth metadata at `{url}`"))?;
    let bytes = response.bytes().await?;
    serde_json::from_slice(&bytes)
        .with_context(|| format!("the OAuth metadata at `{url}` is not valid"))
}

async fn client_id(
    http: &reqwest::Client,
    metadata: &ServerMetadata,
    redirect_uri: &str,
) -> Result<String> {
    if let Ok(id) = std::env::var("TABLEAU_MCP_CLIENT_ID") {
        if !id.trim().is_empty() {
            return Ok(id);
        }
    }
    let Some(registration) = metadata.registration_endpoint.as_deref() else {
        bail!("no OAuth client id: set TABLEAU_MCP_CLIENT_ID or use a server that supports dynamic client registration");
    };
    let body = serde_json::json!({
        "client_name": "Persuader",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    let response = http
        .post(registration)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await
        .context("dynamic client registration failed")?
        .error_for_status()
        .context("the server rejected the dynamic client registration")?;
    let bytes = response.bytes().await?;
    let registered: RegisteredClient = serde_json::from_slice(&bytes)
        .context("the dynamic client registration response is not valid JSON")?;
    registered
        .client_id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| anyhow!("the dynamic client registration response did not include a client id"))
}

async fn browser_login() -> Result<CachedTokens> {
    let http = reqwest::Client::new();
    let listener = tokio::net::TcpListener::bind((REDIRECT_HOST, 0))
        .await
        .context("could not bind a loopback port for the OAuth callback")?;
    let port = listener
        .local_addr()
        .context("the loopback listener has no address")?
        .port();
    let redirect_uri = format!("http://{REDIRECT_HOST}:{port}{CALLBACK_PATH}");

    let metadata = discover(&http).await?;
    let client_id = client_id(&http, &metadata, &redirect_uri).await?;
    let (verifier, challenge) = pkce_pair();
    let state = random_state();
    let scope = std::env::var("TABLEAU_MCP_SCOPE").unwrap_or_else(|_| DEFAULT_SCOPE.to_string());

    let mut authorization_url = Url::parse(&metadata.authorization_endpoint)
        .context("the authorization endpoint is not a valid URL")?;
    authorization_url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state)
        .append_pair("scope", &scope);

    let link = authorization_url.to_string();
    let manual_link = link.clone();
    eprintln!("Opening a browser to sign in to Tableau ...");
    tokio::task::spawn_blocking(move || open::that(&link))
        .await
        .context("the browser could not be started")?
        .with_context(|| {
            format!("the browser could not be opened; open this URL manually:\n{manual_link}")
        })?;

    let code = await_authorization_code(listener, &state).await?;
    let mut tokens =
        exchange_code(&http, &metadata, &client_id, code, verifier, &redirect_uri).await?;
    tokens.client_id = Some(client_id);
    Ok(tokens)
}

async fn await_authorization_code(
    listener: tokio::net::TcpListener,
    expected_state: &str,
) -> Result<String> {
    let (mut socket, _) = tokio::time::timeout(LOGIN_TIMEOUT, listener.accept())
        .await
        .context("timed out waiting for the browser to complete the Tableau sign-in")?
        .context("could not accept the OAuth callback")?;

    let mut request = Vec::new();
    let mut byte = [0u8; 1];
    while !request.ends_with(b"\r\n\r\n") {
        if socket.read(&mut byte).await? == 0 {
            bail!("the connection closed before the OAuth callback arrived");
        }
        request.push(byte[0]);
        if request.len() > 8192 {
            bail!("the OAuth callback request is too large");
        }
    }
    let head = String::from_utf8_lossy(&request);
    let request_line = head.lines().next().context("empty OAuth callback request")?;
    let target = request_line
        .split_whitespace()
        .nth(1)
        .context("malformed OAuth callback request")?;

    let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
        <html><body><h2>Tableau sign-in complete.</h2>\
        <p>You may close this window and return to the terminal.</p></body></html>";
    let _ = socket.write_all(page.as_bytes()).await;
    let _ = socket.flush().await;

    let callback = Url::parse(&format!("http://{REDIRECT_HOST}{target}"))
        .context("the OAuth callback is not a valid URL")?;
    let mut pairs = callback.query_pairs();
    if let Some((_, error)) = pairs.find(|(key, _)| key == "error") {
        bail!("the browser sign-in failed: {error}");
    }
    let state = pairs.find(|(key, _)| key == "state").map(|(_, value)| value.into_owned());
    if state.as_deref() != Some(expected_state) {
        bail!("the OAuth callback state does not match; the sign-in may have been tampered with");
    }
    pairs
        .find(|(key, _)| key == "code")
        .map(|(_, value)| value.into_owned())
        .ok_or_else(|| anyhow!("the OAuth callback did not include an authorization code"))
}

async fn exchange_code(
    http: &reqwest::Client,
    metadata: &ServerMetadata,
    client_id: &str,
    code: String,
    verifier: String,
    redirect_uri: &str,
) -> Result<CachedTokens> {
    let mut tokens = post_tokens(
        http,
        &metadata.token_endpoint,
        vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code),
            ("redirect_uri", redirect_uri.to_string()),
            ("client_id", client_id.to_string()),
            ("code_verifier", verifier),
        ],
    )
    .await?;
    tokens.client_id = Some(client_id.to_string());
    Ok(tokens)
}

async fn refresh_tokens(
    http: &reqwest::Client,
    metadata: &ServerMetadata,
    tokens: &CachedTokens,
) -> Result<CachedTokens> {
    let mut refreshed = post_tokens(
        http,
        &metadata.token_endpoint,
        vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", tokens.refresh_token.clone().unwrap_or_default()),
            ("client_id", tokens.client_id.clone().unwrap_or_default()),
        ],
    )
    .await?;
    refreshed.client_id = tokens.client_id.clone();
    Ok(refreshed)
}

async fn post_tokens(
    http: &reqwest::Client,
    endpoint: &str,
    form: Vec<(&str, String)>,
) -> Result<CachedTokens> {
    let response = http
        .post(endpoint)
        .form(&form)
        .send()
        .await
        .context("the token endpoint could not be reached")?
        .error_for_status()
        .context("the token endpoint rejected the request")?;
    let bytes = response.bytes().await?;
    let parsed: TokenResponse = serde_json::from_slice(&bytes)
        .context("the token response is not valid JSON")?;
    Ok(CachedTokens {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token,
        expires_at: parsed.expires_in.map(|secs| now_secs() + secs),
        client_id: None,
    })
}

fn pkce_pair() -> (String, String) {
    let mut bytes = [0u8; 64];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let verifier: String = bytes
        .iter()
        .map(|byte| {
            let index = usize::from(*byte) % PKCE_ALPHABET.len();
            PKCE_ALPHABET[index] as char
        })
        .collect();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

fn random_state() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn token_cache_path() -> Result<PathBuf> {
    if let Ok(dir) = std::env::var("PERSUADER_STATE_DIR") {
        return Ok(PathBuf::from(dir).join("tableau-token.json"));
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .context("cannot determine the home directory for the token cache")?;
    Ok(PathBuf::from(home).join(".persuader").join("tableau-token.json"))
}

fn load_tokens() -> Result<Option<CachedTokens>> {
    let path = token_cache_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("the cached Tableau tokens in `{}` could not be read", path.display()))?;
    Ok(Some(serde_json::from_str(&text).with_context(|| {
        format!("the cached Tableau tokens in `{}` are corrupt; signing in again", path.display())
    })?))
}

fn save_tokens(tokens: &CachedTokens) -> Result<()> {
    let path = token_cache_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create `{}`", parent.display()))?;
    }
    let body = serde_json::to_vec_pretty(tokens)
        .context("the cached Tableau tokens could not be serialized")?;
    std::fs::write(&path, body)
        .with_context(|| format!("the token cache `{}` could not be written", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_pair_is_valid() {
        let (verifier, challenge) = pkce_pair();
        assert!((43..=128).contains(&verifier.len()));
        assert!(verifier
            .chars()
            .all(|c| PKCE_ALPHABET.contains(&(c as u8))));
        // base64url of a SHA-256 digest is 43 characters without padding.
        assert_eq!(challenge.len(), 43);
        assert!(!challenge.contains('='));
    }

    #[test]
    fn state_is_random_hex() {
        let first = random_state();
        let second = random_state();
        assert_ne!(first, second);
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
    }
}