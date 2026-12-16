//! HTTP client for the ADT REST API (`/sap/bc/adt/...`).
//!
//! Handles what every ADT call needs: basic authentication, `sap-client` and
//! `sap-language` on every request, the session cookies and the CSRF token
//! that SAP demands for modifying requests. The token is fetched with the
//! first request (`x-csrf-token: Fetch`) and fetched again when SAP answers
//! `403` with `x-csrf-token: Required`.
//!
//! Locking and saving source code needs a *stateful* ADT session (the lock
//! lives in the server session); [`Session::Stateful`] requests send
//! `X-sap-adt-sessiontype: stateful` and the cookies keep the session.

use super::SapAdtConfig;
use super::xml;
use anyhow::{Context, Result, anyhow, bail};
use reqwest::{Method, StatusCode, Url};
use std::sync::Mutex;
use std::time::Duration;

const CSRF_HEADER: &str = "x-csrf-token";
const SESSION_HEADER: &str = "X-sap-adt-sessiontype";
/// Small ADT resource used to fetch a CSRF token.
const TOKEN_URLS: [&str; 2] = [
    "/sap/bc/adt/compatibility/graph",
    "/sap/bc/adt/core/discovery",
];

/// Error returned for a failed ADT request; keeps the HTTP status so callers
/// can react to `404` and friends.
#[derive(Debug)]
pub struct AdtError {
    pub status: StatusCode,
    pub message: String,
}

impl std::fmt::Display for AdtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SAP answered {}: {}", self.status, self.message)
    }
}

impl std::error::Error for AdtError {}

/// HTTP status of an [`AdtError`] inside `error`, if there is one.
pub fn status_of(error: &anyhow::Error) -> Option<StatusCode> {
    error.downcast_ref::<AdtError>().map(|error| error.status)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    Stateless,
    Stateful,
}

/// One ADT request; build it with [`Call::get`], [`Call::post`] or [`Call::put`].
pub struct Call<'a> {
    method: Method,
    path: &'a str,
    query: Vec<(&'a str, String)>,
    accept: &'a str,
    content_type: Option<&'a str>,
    body: Option<String>,
    session: Session,
}

impl<'a> Call<'a> {
    fn new(method: Method, path: &'a str) -> Self {
        Self {
            method,
            path,
            query: Vec::new(),
            accept: "*/*",
            content_type: None,
            body: None,
            session: Session::Stateless,
        }
    }

    pub fn get(path: &'a str) -> Self {
        Self::new(Method::GET, path)
    }

    pub fn post(path: &'a str) -> Self {
        Self::new(Method::POST, path)
    }

    pub fn put(path: &'a str) -> Self {
        Self::new(Method::PUT, path)
    }

    pub fn query(mut self, name: &'a str, value: impl Into<String>) -> Self {
        self.query.push((name, value.into()));
        self
    }

    pub fn accept(mut self, accept: &'a str) -> Self {
        self.accept = accept;
        self
    }

    pub fn body(mut self, content_type: &'a str, body: impl Into<String>) -> Self {
        self.content_type = Some(content_type);
        self.body = Some(body.into());
        self
    }

    pub fn session(mut self, session: Session) -> Self {
        self.session = session;
        self
    }
}

pub struct AdtClient {
    http: reqwest::Client,
    base: Url,
    user: String,
    password: String,
    sap_client: Option<String>,
    language: Option<String>,
    csrf: Mutex<Option<String>>,
}

impl AdtClient {
    pub fn new(config: &SapAdtConfig, timeout: Duration) -> Result<Self> {
        let base = Url::parse(&config.url)
            .with_context(|| format!("invalid SAP ADT url `{}`", config.url))?;
        if !matches!(base.scheme(), "http" | "https") || base.host().is_none() {
            bail!(
                "SAP ADT url must be http(s)://host[:port], got `{}`",
                config.url
            );
        }
        let http = reqwest::Client::builder()
            .cookie_store(true)
            .danger_accept_invalid_certs(config.insecure_tls)
            .timeout(timeout)
            .build()
            .context("could not create the HTTP client")?;
        Ok(Self {
            http,
            base,
            user: config.user.clone(),
            password: config.password.clone(),
            sap_client: config.client.clone().filter(|client| !client.is_empty()),
            language: config
                .language
                .clone()
                .filter(|language| !language.is_empty()),
            csrf: Mutex::new(None),
        })
    }

    /// The SAP user the client logs on with.
    pub fn user(&self) -> &str {
        &self.user
    }

    /// The configured logon client (`sap-client`), if any.
    pub fn sap_client(&self) -> Option<&str> {
        self.sap_client.as_deref()
    }

    /// Sends `call` and returns the response body. Non-2xx answers become an
    /// [`AdtError`] with SAP's message.
    pub async fn send(&self, call: Call<'_>) -> Result<String> {
        let (status, token_required, body) = self.send_once(&call).await?;
        if status == StatusCode::FORBIDDEN && token_required {
            self.set_token(None);
            self.fetch_token().await?;
            let (status, _, body) = self.send_once(&call).await?;
            return finish(status, body, &self.user);
        }
        finish(status, body, &self.user)
    }

    /// Checks that the system is reachable and the logon works.
    pub async fn connect(&self) -> Result<()> {
        self.fetch_token().await
    }

    /// Ends a stateful session (drops the server-side context and its locks).
    pub async fn drop_session(&self) {
        let _ = self.send(Call::get(TOKEN_URLS[0])).await;
    }

    async fn fetch_token(&self) -> Result<()> {
        let mut last_error = None;
        for path in TOKEN_URLS {
            match self.send_once(&Call::get(path)).await {
                Ok((status, _, body)) => {
                    if self.token().is_some() {
                        return Ok(());
                    }
                    if let Err(error) = finish(status, body, &self.user) {
                        if matches!(
                            status_of(&error),
                            Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                        ) {
                            return Err(error);
                        }
                        last_error = Some(error);
                    }
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow!("SAP did not send a CSRF token")))
    }

    async fn send_once(&self, call: &Call<'_>) -> Result<(StatusCode, bool, String)> {
        let url = self.url(call.path, &call.query)?;
        let session = match call.session {
            Session::Stateless => "stateless",
            Session::Stateful => "stateful",
        };
        let token = self.token().unwrap_or_else(|| "Fetch".to_string());
        let mut request = self
            .http
            .request(call.method.clone(), url.clone())
            .basic_auth(&self.user, Some(&self.password))
            .header("Accept", call.accept)
            .header("Cache-Control", "no-cache")
            .header(CSRF_HEADER, token)
            .header(SESSION_HEADER, session);
        if let Some(content_type) = call.content_type {
            request = request.header("Content-Type", content_type);
        }
        if let Some(body) = &call.body {
            request = request.body(body.clone());
        }
        let response = request
            .send()
            .await
            .with_context(|| format!("{} {} failed", call.method, url.path()))?;
        let status = response.status();
        let header = response
            .headers()
            .get(CSRF_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let token_required = header
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case("required"));
        if let Some(token) = header.filter(|_| !token_required && status.is_success()) {
            self.set_token(Some(token));
        }
        let body = response
            .text()
            .await
            .with_context(|| format!("could not read the answer to {}", url.path()))?;
        Ok((status, token_required, body))
    }

    fn token(&self) -> Option<String> {
        self.csrf.lock().ok().and_then(|token| token.clone())
    }

    fn set_token(&self, token: Option<String>) {
        if let Ok(mut current) = self.csrf.lock() {
            *current = token;
        }
    }

    /// Builds the request URL for an ADT path. Only paths below `/sap/` on the
    /// configured host are accepted, so a tool argument can never send the
    /// credentials elsewhere.
    pub fn url(&self, path: &str, query: &[(&str, String)]) -> Result<Url> {
        let path = adt_path(path)?;
        let (path, existing_query) = path.split_once('?').unwrap_or((path, ""));
        let mut url = self.base.clone();
        url.set_path(path);
        url.set_query(None);
        url.set_fragment(None);
        if !existing_query.is_empty() {
            url.set_query(Some(existing_query));
        }
        {
            let mut pairs = url.query_pairs_mut();
            for (name, value) in query {
                pairs.append_pair(name, value);
            }
            if let Some(client) = &self.sap_client {
                pairs.append_pair("sap-client", client);
            }
            if let Some(language) = &self.language {
                pairs.append_pair("sap-language", language);
            }
        }
        if url.query() == Some("") {
            url.set_query(None);
        }
        Ok(url)
    }
}

/// Normalizes an ADT URI as the tools receive it (`/sap/bc/adt/...`,
/// `adt://SYSTEM/sap/bc/adt/...` or a full http(s) URL) to its path and
/// query, without the `#fragment`.
pub fn adt_path(uri: &str) -> Result<&str> {
    let uri = uri.trim();
    let path = if let Some(rest) = uri
        .strip_prefix("adt://")
        .or_else(|| uri.strip_prefix("https://"))
        .or_else(|| uri.strip_prefix("http://"))
    {
        rest.find('/').map(|index| &rest[index..]).unwrap_or("")
    } else {
        uri
    };
    let path = path.split('#').next().unwrap_or_default();
    if !path.starts_with("/sap/") || path.contains("/../") || path.contains("\\") {
        bail!("not an ADT URI: `{uri}` (expected a path starting with /sap/bc/adt/)");
    }
    Ok(path)
}

fn finish(status: StatusCode, body: String, user: &str) -> Result<String> {
    if status.is_success() {
        return Ok(body);
    }
    let message = match status {
        StatusCode::UNAUTHORIZED => format!(
            "logon failed for user `{user}`; check sap_adt.user, the password \
             (PERSUADER_SAP_ADT_PASSWORD) and sap_adt.client"
        ),
        _ => xml::exception_message(&body).unwrap_or_else(|| {
            let text = xml::html_to_text(&body);
            let text: String = text.chars().take(500).collect();
            if text.is_empty() {
                "no details".to_string()
            } else {
                text
            }
        }),
    };
    Err(AdtError { status, message }.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> AdtClient {
        AdtClient::new(
            &SapAdtConfig {
                url: "https://sap.example.com:44300/ignored".into(),
                user: "DEV".into(),
                password: format!("pw-{}", std::process::id()),
                client: Some("100".into()),
                language: Some("EN".into()),
                ..SapAdtConfig::default()
            },
            Duration::from_secs(5),
        )
        .unwrap()
    }

    #[test]
    fn builds_urls_with_client_and_language() {
        let url = client()
            .url(
                "/sap/bc/adt/programs/programs/ztest/source/main?version=active#start=1,0",
                &[("x", "a b".into())],
            )
            .unwrap();
        assert_eq!(
            url.as_str(),
            "https://sap.example.com:44300/sap/bc/adt/programs/programs/ztest/source/main?version=active&x=a+b&sap-client=100&sap-language=EN"
        );
    }

    #[test]
    fn accepts_adt_and_http_uris_but_only_sap_paths() {
        assert_eq!(
            adt_path("adt://DEV100/sap/bc/adt/oo/classes/zcl_x").unwrap(),
            "/sap/bc/adt/oo/classes/zcl_x"
        );
        assert_eq!(
            adt_path("https://other.host/sap/bc/adt/x").unwrap(),
            "/sap/bc/adt/x"
        );
        assert!(adt_path("//evil.example.com/sap/bc/adt").is_err());
        assert!(adt_path("/etc/passwd").is_err());
        assert!(adt_path("/sap/bc/adt/../../x").is_err());
        // The host of a full URL is replaced by the configured one.
        let url = client()
            .url("https://evil.example.com/sap/bc/adt/x", &[])
            .unwrap();
        assert_eq!(url.host_str(), Some("sap.example.com"));
    }

    #[test]
    fn rejects_invalid_base_urls() {
        let config = SapAdtConfig {
            url: "ftp://sap".into(),
            ..SapAdtConfig::default()
        };
        assert!(AdtClient::new(&config, Duration::from_secs(1)).is_err());
    }

    #[test]
    fn reports_sap_errors_with_status() {
        let error = finish(
            StatusCode::NOT_FOUND,
            r#"<exc:exception xmlns:exc="x"><localizedMessage>gone</localizedMessage></exc:exception>"#
                .into(),
            "DEV",
        )
        .unwrap_err();
        assert_eq!(status_of(&error), Some(StatusCode::NOT_FOUND));
        assert!(error.to_string().contains("gone"));
        let error = finish(StatusCode::UNAUTHORIZED, String::new(), "DEV").unwrap_err();
        assert!(error.to_string().contains("`DEV`"));
    }
}
