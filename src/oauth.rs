//! Twir public native OAuth 2.0 + PKCE (S256) flow with a loopback callback server.
//!
//! Register `http://127.0.0.1/callback` on a **public** OAuth application in Twir
//! (`https://twir.app/dashboard/applications`). Twir's loopback matcher permits any
//! ephemeral port on `127.0.0.1` with the matching `/callback` path.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use rand::RngCore as _;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use url::Url;

use crate::config::StoredTokens;

/// Scopes requested by the desktop companion.
/// `edit` implies `read` on Twir.
pub const DEFAULT_SCOPES: &str = "song_requests:edit overlays:edit dashboard:read";

/// Maximum time to wait for the user to finish browser consent.
const AUTH_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

/// Maximum HTTP request head size accepted by the loopback callback server.
const MAX_CALLBACK_REQUEST_BYTES: usize = 8 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum OAuthError {
    #[error("OAuth client ID is not configured")]
    MissingClientId,
    #[error("invalid Twir origin URL: {0}")]
    InvalidUrl(#[from] url::ParseError),
    #[error("loopback callback server error: {0}")]
    LoopbackIo(#[from] std::io::Error),
    #[error("failed to open system browser: {0}")]
    OpenBrowser(String),
    #[error("authorization timed out waiting for browser callback")]
    Timeout,
    #[error("OAuth authorization failed: {error}{}", description.as_deref().map(|d| format!(" ({d})")).unwrap_or_default())]
    ProviderError {
        error: String,
        description: Option<String>,
    },
    #[error("OAuth callback state mismatch")]
    StateMismatch,
    #[error("OAuth callback did not include an authorization code")]
    MissingCode,
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("token endpoint rejected request ({status}): {body}")]
    TokenRejected { status: u16, body: String },
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
    #[serde(default)]
    scope: String,
}

/// Generates a high-entropy RFC 7636 PKCE verifier (64 base64url chars) and its S256 challenge.
pub fn generate_pkce_pair() -> (String, String) {
    let mut random_bytes = [0u8; 48];
    rand::rng().fill_bytes(&mut random_bytes);
    let verifier = URL_SAFE_NO_PAD.encode(random_bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// Generates an unpredictable CSRF state parameter.
pub fn generate_state() -> String {
    let mut random_bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut random_bytes);
    URL_SAFE_NO_PAD.encode(random_bytes)
}

/// Builds the Twir `/api/oauth/authorize` URL for a public native PKCE client.
pub fn build_authorize_url(
    origin: &str,
    client_id: &str,
    redirect_uri: &str,
    scopes: &str,
    state: &str,
    code_challenge: &str,
) -> Result<String, OAuthError> {
    let origin = origin.trim().trim_end_matches('/');
    let mut url = Url::parse(&format!("{origin}/api/oauth/authorize"))?;
    let resource = format!("{origin}/api");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", scopes)
        .append_pair("resource", &resource)
        .append_pair("state", state)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256");
    Ok(url.into())
}

/// Runs the full interactive browser OAuth flow and exchanges the code for tokens.
pub async fn sign_in_interactive(
    http: &reqwest::Client,
    origin: &str,
    client_id: &str,
) -> Result<StoredTokens, OAuthError> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return Err(OAuthError::MissingClientId);
    }

    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let (verifier, challenge) = generate_pkce_pair();
    let expected_state = generate_state();
    let auth_url = build_authorize_url(
        origin,
        client_id,
        &redirect_uri,
        DEFAULT_SCOPES,
        &expected_state,
        &challenge,
    )?;

    open::that(&auth_url).map_err(|err| OAuthError::OpenBrowser(err.to_string()))?;

    let code = tokio::time::timeout(
        AUTH_CALLBACK_TIMEOUT,
        wait_for_callback(listener, &expected_state),
    )
    .await
    .map_err(|_| OAuthError::Timeout)??;

    exchange_code(http, origin, client_id, &redirect_uri, &code, &verifier).await
}

async fn wait_for_callback(
    listener: TcpListener,
    expected_state: &str,
) -> Result<String, OAuthError> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut buf = vec![0u8; MAX_CALLBACK_REQUEST_BYTES];
        let read = stream.read(&mut buf).await?;
        if read == 0 {
            continue;
        }
        let req = String::from_utf8_lossy(&buf[..read]);
        let Some(first_line) = req.lines().next() else {
            continue;
        };
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let target = parts.next().unwrap_or_default();
        if method != "GET" || !target.starts_with("/callback") {
            let _ = write_http_response(
                &mut stream,
                "404 Not Found",
                "Not found. Return to Twir Desktop.",
            )
            .await;
            continue;
        }

        let parsed = Url::parse(&format!("http://127.0.0.1{target}"))?;
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();

        if let Some(err) = params.get("error") {
            let description = params.get("error_description").cloned();
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "Authorization was cancelled or denied. You can close this tab and return to Twir Desktop.",
            )
            .await;
            return Err(OAuthError::ProviderError {
                error: err.clone(),
                description,
            });
        }

        if params.get("state").map(String::as_str) != Some(expected_state) {
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "Invalid OAuth state. Please retry sign-in from Twir Desktop.",
            )
            .await;
            return Err(OAuthError::StateMismatch);
        }

        let Some(code) = params.get("code").filter(|c| !c.is_empty()).cloned() else {
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "Missing authorization code. Please retry sign-in from Twir Desktop.",
            )
            .await;
            return Err(OAuthError::MissingCode);
        };

        let _ = write_http_response(
            &mut stream,
            "200 OK",
            "Signed in to Twir Desktop! You can safely close this browser tab.",
        )
        .await;
        return Ok(code);
    }
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    message: &str,
) -> std::io::Result<()> {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Twir Desktop</title>\
         <style>body{{font-family:system-ui,-apple-system,sans-serif;background:#0e0e11;color:#f4f4f6;\
         display:flex;align-items:center;justify-content:center;height:100vh;margin:0;}}\
         .card{{background:#18181f;border:1px solid #2b2b36;border-radius:12px;padding:24px 28px;max-width:420px;text-align:center;}}</style>\
         </head><body><div class=\"card\"><h2>Twir Desktop</h2><p>{message}</p></div></body></html>"
    );
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.shutdown().await
}

/// Exchanges an authorization code for a fresh token pair.
pub async fn exchange_code(
    http: &reqwest::Client,
    origin: &str,
    client_id: &str,
    redirect_uri: &str,
    code: &str,
    code_verifier: &str,
) -> Result<StoredTokens, OAuthError> {
    let origin = origin.trim().trim_end_matches('/');
    let token_url = format!("{origin}/api/oauth/token");
    let resource = format!("{origin}/api");

    let response = http
        .post(&token_url)
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", code_verifier),
            ("resource", resource.as_str()),
        ])
        .send()
        .await?;

    parse_token_response(response).await
}

/// Exchanges a refresh token for a rotated access + refresh token pair.
pub async fn refresh_tokens(
    http: &reqwest::Client,
    origin: &str,
    client_id: &str,
    refresh_token: &str,
) -> Result<StoredTokens, OAuthError> {
    let origin = origin.trim().trim_end_matches('/');
    let token_url = format!("{origin}/api/oauth/token");

    let response = http
        .post(&token_url)
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
        ])
        .send()
        .await?;

    parse_token_response(response).await
}

/// Best-effort revocation of an access or refresh token on sign-out.
pub async fn revoke_token(
    http: &reqwest::Client,
    origin: &str,
    client_id: &str,
    token: &str,
) -> Result<(), OAuthError> {
    let origin = origin.trim().trim_end_matches('/');
    let revoke_url = format!("{origin}/api/oauth/revoke");
    let _ = http
        .post(&revoke_url)
        .form(&[("client_id", client_id), ("token", token)])
        .send()
        .await?;
    Ok(())
}

async fn parse_token_response(response: reqwest::Response) -> Result<StoredTokens, OAuthError> {
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(OAuthError::TokenRejected {
            status: status.as_u16(),
            body,
        });
    }
    let parsed: TokenEndpointResponse = response.json().await?;
    let ttl = parsed.expires_in.max(60);
    Ok(StoredTokens {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token,
        scope: parsed.scope,
        expires_at: Utc::now() + chrono::Duration::seconds(ttl),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_and_authorize_url_are_well_formed() -> Result<(), OAuthError> {
        let (verifier, challenge) = generate_pkce_pair();
        assert!(verifier.len() >= 43);
        assert_eq!(challenge.len(), 43);

        let url = build_authorize_url(
            "https://twir.app/",
            "cli_test",
            "http://127.0.0.1:45678/callback",
            DEFAULT_SCOPES,
            "state_xyz",
            &challenge,
        )?;
        let parsed = Url::parse(&url)?;
        assert_eq!(parsed.path(), "/api/oauth/authorize");
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(
            params.get("response_type").map(String::as_str),
            Some("code")
        );
        assert_eq!(
            params.get("client_id").map(String::as_str),
            Some("cli_test")
        );
        assert_eq!(
            params.get("resource").map(String::as_str),
            Some("https://twir.app/api")
        );
        assert_eq!(
            params.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        Ok(())
    }
}
