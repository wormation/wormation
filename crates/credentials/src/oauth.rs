use chrono::{DateTime, Utc};
use reqwest::{Client, Url, header};
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::{
    Resolved, SecretFields,
    presets::{TOKEN_AUTH_METHOD_FIELD, TokenAuthMethod},
};

pub const CLIENT_CREDENTIALS: &str = "oauth2ClientCredentials";
pub const AUTHORIZATION_CODE: &str = "oauth2AuthorizationCode";

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("the OAuth credential is incomplete")]
    Incomplete,
    #[error("authorize this credential before using it")]
    NotAuthorized,
    #[error("the OAuth provider request failed")]
    Transport(#[source] reqwest::Error),
    #[error("the OAuth token URL is blocked by worker network policy")]
    NetworkPolicy,
    #[error("the OAuth provider rejected the token request ({0})")]
    Rejected(u16),
    #[error(
        "OAuth refresh was rejected ({0}). Check the OAuth app and reconnect the credential before retrying."
    )]
    RefreshRejected(u16),
    /// Token requests below a connection's Service URL (plan 456).
    #[error(
        "the service rejected the sign-in ({0}); check the client ID, the secret and the Service URL in the connection"
    )]
    Client(u16),
    #[error(
        "the service has no OAuth token endpoint below this Service URL ({0}); check the address in the connection"
    )]
    Endpoint(u16),
    #[error("{0}")]
    Blocked(String),
    #[error("the OAuth provider returned an invalid token response")]
    Response,
}

pub enum Grant<'a> {
    ClientCredentials,
    AuthorizationCode {
        code: &'a str,
        verifier: &'a str,
        redirect_uri: &'a str,
    },
    Refresh(&'a str),
}

/// When the provider omits `expires_in`, use the fallback TTL from `exchange`.
pub fn token_is_valid_for(fields: &SecretFields, duration: chrono::Duration) -> bool {
    fields.get("accessToken").is_some()
        && fields
            .get("expiresAt")
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .is_some_and(|expires| expires.to_utc() > Utc::now() + duration)
}

#[derive(Deserialize)]
struct TokenResponse {
    scope: Option<String>,
    access_token: String,
    refresh_token: Option<String>,
    token_type: String,
    expires_in: Option<i64>,
}

pub async fn exchange(
    client: &Client,
    credential: &Resolved,
    grant: Grant<'_>,
) -> Result<SecretFields, Error> {
    let public = |key| {
        credential
            .public
            .get(key)
            .map(String::as_str)
            .ok_or(Error::Incomplete)
    };
    let url = Url::parse(public("tokenUrl")?).map_err(|_| Error::Incomplete)?;
    let client_id = public("clientId")?;
    let client_secret = credential
        .secrets
        .get("clientSecret")
        .ok_or(Error::Incomplete)?;
    let auth_method = TokenAuthMethod::parse(
        credential
            .public
            .get(TOKEN_AUTH_METHOD_FIELD)
            .map(String::as_str),
    )
    .map_err(|_| Error::Incomplete)?;
    let mut params = Vec::new();
    if auth_method == TokenAuthMethod::Post {
        params.push(("client_id", client_id));
        params.push(("client_secret", client_secret));
    }
    let saved_refresh = match grant {
        Grant::ClientCredentials => {
            params.push(("grant_type", "client_credentials"));
            if let Some(scope) = credential.public.get("scope").filter(|s| !s.is_empty()) {
                params.push(("scope", scope));
            }
            None
        }
        Grant::AuthorizationCode {
            code,
            verifier,
            redirect_uri,
        } => {
            params.extend([
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", verifier),
                ("redirect_uri", redirect_uri),
            ]);
            None
        }
        Grant::Refresh(refresh) => {
            params.extend([("grant_type", "refresh_token"), ("refresh_token", refresh)]);
            Some(refresh)
        }
    };
    let mut request = client
        .post(url)
        .header(header::ACCEPT, "application/json")
        .timeout(std::time::Duration::from_secs(30))
        .form(&params);
    if auth_method == TokenAuthMethod::Basic {
        request = request.basic_auth(client_id, Some(client_secret));
    }
    let mut response = request.send().await.map_err(Error::Transport)?;
    if !response.status().is_success() {
        if saved_refresh.is_some() && matches!(response.status().as_u16(), 400 | 401) {
            return Err(Error::RefreshRejected(response.status().as_u16()));
        }
        return Err(Error::Rejected(response.status().as_u16()));
    }
    let mut clear = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(Error::Transport)? {
        if clear.len() + chunk.len() > 64 * 1024 {
            return Err(Error::Response);
        }
        clear.extend_from_slice(&chunk);
    }
    let response: TokenResponse = serde_json::from_slice(&clear).map_err(|_| Error::Response)?;
    let token = Zeroizing::new(response.access_token);
    let refresh_token = response.refresh_token.map(Zeroizing::new);
    if token.is_empty() || !response.token_type.eq_ignore_ascii_case("bearer") {
        return Err(Error::Response);
    }
    let seconds = response.expires_in.unwrap_or(300).clamp(1, 31_536_000);
    let expiry = Utc::now() + chrono::Duration::seconds(seconds);
    let mut tokens = SecretFields::default();
    if let Some(required) = credential.public.get("requiredScope") {
        let required = saved_refresh
            .and_then(|_| credential.public.get("refreshScope"))
            .unwrap_or(required);
        let actual = response
            .scope
            .as_deref()
            .or_else(|| saved_refresh.and_then(|_| credential.secrets.get("grantedScope")));
        // Providers may return the two requested scopes in either order.
        // Store the manifest order and reject duplicates, omissions and extras.
        if !actual.is_some_and(|actual| {
            actual == required
                || required
                    .split_once(' ')
                    .is_some_and(|(base, lookup)| actual.split_once(' ') == Some((lookup, base)))
        }) {
            return Err(Error::Response);
        }
        tokens.insert("grantedScope".into(), required);
    }
    tokens.insert("accessToken".into(), &token);
    tokens.insert("expiresAt".into(), &expiry.to_rfc3339());
    if let Some(refresh) = refresh_token
        .as_deref()
        .map(String::as_str)
        .or(saved_refresh)
    {
        tokens.insert("refreshToken".into(), refresh);
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn exchange_sends_json_accept_and_supports_basic_auth() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let raw = String::from_utf8_lossy(&buf[..n]);
            let lower = raw.to_ascii_lowercase();
            assert!(lower.contains("accept: application/json"));
            assert!(raw.contains("Basic Y2lkOnNlY3JldA=="));
            assert!(!raw.contains("client_secret="));
            let body = r#"{"access_token":"tok-basic","token_type":"Bearer","expires_in":3600}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        });
        let cred = Resolved {
            kind: AUTHORIZATION_CODE.into(),
            public: BTreeMap::from([
                ("tokenUrl".into(), format!("http://{addr}/token")),
                ("clientId".into(), "cid".into()),
                (TOKEN_AUTH_METHOD_FIELD.into(), "basic".into()),
            ]),
            secrets: SecretFields::from_strings(BTreeMap::from([(
                "clientSecret".into(),
                "secret".into(),
            )])),
        };
        let tokens = exchange(
            &Client::new(),
            &cred,
            Grant::AuthorizationCode {
                code: "code-1",
                verifier: "ver-1",
                redirect_uri: "http://localhost/oauth/callback",
            },
        )
        .await
        .unwrap();
        assert_eq!(tokens.get("accessToken"), Some("tok-basic"));
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn unusable_token_answers_are_refused_without_their_content() {
        let large = format!(
            r#"{{"access_token":"leaked","token_type":"Bearer","pad":"{}"}}"#,
            "x".repeat(70 * 1024)
        );
        for body in [
            r#"{"access_token":"leaked","token_type":"mac"}"#.to_owned(),
            r#"{"access_token":"","token_type":"Bearer"}"#.to_owned(),
            "<html>leaked</html>".to_owned(),
            large,
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await.unwrap();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                socket.write_all(head.as_bytes()).await.unwrap();
                // The client may stop reading early.
                let _ = socket.write_all(body.as_bytes()).await;
            });
            let credential = Resolved {
                kind: CLIENT_CREDENTIALS.into(),
                public: BTreeMap::from([
                    ("tokenUrl".into(), format!("http://{addr}/oauth/token")),
                    ("clientId".into(), "cid".into()),
                ]),
                secrets: SecretFields::from_strings(BTreeMap::from([(
                    "clientSecret".into(),
                    "secret".into(),
                )])),
            };
            let error = match exchange(&Client::new(), &credential, Grant::ClientCredentials).await
            {
                Ok(_) => panic!("accepted an unusable answer"),
                Err(error) => error,
            };
            assert!(matches!(error, Error::Response));
            assert!(!error.to_string().contains("leaked"));
            handle.await.unwrap();
        }
    }
}
