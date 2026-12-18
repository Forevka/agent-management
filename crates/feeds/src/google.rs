//! The owner's Google sign-in, shared by everything that calls a Google API as them: the Chat
//! feed, the calendar and the Integrations page's Test.
//!
//! The owner provides an "authorized user" OAuth credential (client id and secret, and a refresh
//! token). [`GoogleAuth`] trades the refresh token for short-lived access tokens, keeps the
//! current one, and renews it a minute before it lapses; concurrent callers share one refresh.
//! Neither the credential nor a token ever appears in `Debug` output or in an error.

use std::fmt;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::header::RETRY_AFTER;
use serde::Deserialize;
use serde_json::Value;

use crate::FeedError;

/// Google's token endpoint.
pub const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
/// A token is renewed this long before it expires, so a request never goes out with one that
/// lapses on the way.
const TOKEN_MARGIN: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// When Google rate limits without saying for how long.
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(30);
/// Token-endpoint errors that no retry fixes: the owner has to authorise again.
pub const FATAL_AUTH: &[&str] = &["invalid_grant", "invalid_client", "unauthorized_client"];

/// The owner's "authorized user" OAuth credential.
#[derive(Clone, Deserialize)]
pub struct GoogleCredentials {
    pub client_id: String,
    pub client_secret: String,
    pub refresh_token: String,
    #[serde(default = "default_token_uri")]
    pub token_uri: String,
}

fn default_token_uri() -> String {
    DEFAULT_TOKEN_URI.to_owned()
}

impl GoogleCredentials {
    /// A credential for Google's standard token endpoint.
    pub fn new(
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
        refresh_token: impl Into<String>,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            refresh_token: refresh_token.into(),
            token_uri: default_token_uri(),
        }
    }

    /// Reads the JSON Google's tools write for an authorized user (`"type": "authorized_user"`,
    /// `client_id`, `client_secret`, `refresh_token`, optionally `token_uri`).
    pub fn from_json(json: &str) -> Result<Self, FeedError> {
        serde_json::from_str(json)
            .map_err(|e| FeedError::Decode(format!("google credentials: {e}")))
    }

    /// The same credential against another token endpoint (a mock server in tests).
    pub fn with_token_uri(mut self, uri: impl Into<String>) -> Self {
        self.token_uri = uri.into();
        self
    }
}

impl fmt::Debug for GoogleCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleCredentials")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("token_uri", &self.token_uri)
            .finish()
    }
}

/// An access token. Its `Debug` is redacted; [`AccessToken::secret`] is for the
/// `Authorization` header and nothing else.
#[derive(Clone)]
pub struct AccessToken(String);

impl AccessToken {
    pub fn secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessToken(<redacted>)")
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: Option<u64>,
}

/// Access tokens for one credential.
#[derive(Debug)]
pub struct GoogleAuth {
    http: Result<reqwest::Client, String>,
    creds: GoogleCredentials,
    /// The current access token and when it expires. A tokio mutex, held across the refresh,
    /// so concurrent callers share one refresh.
    token: tokio::sync::Mutex<Option<(AccessToken, Instant)>>,
}

impl GoogleAuth {
    pub fn new(creds: GoogleCredentials) -> Self {
        Self {
            http: http_client(),
            creds,
            token: tokio::sync::Mutex::new(None),
        }
    }

    pub fn credentials(&self) -> &GoogleCredentials {
        &self.creds
    }

    fn http(&self) -> Result<&reqwest::Client, FeedError> {
        self.http.as_ref().map_err(|e| FeedError::Http(e.clone()))
    }

    /// A valid access token, refreshed when it is missing or about to expire. A refused
    /// credential is `FeedError::Api` with OAuth's code (`invalid_grant`, ...), which
    /// [`is_fatal`] tells apart from a passing failure.
    pub async fn access_token(&self) -> Result<AccessToken, FeedError> {
        let mut slot = self.token.lock().await;
        if let Some((t, expires)) = &*slot
            && *expires > Instant::now() + TOKEN_MARGIN
        {
            return Ok(t.clone());
        }
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", self.creds.client_id.as_str()),
            ("client_secret", self.creds.client_secret.as_str()),
            ("refresh_token", self.creds.refresh_token.as_str()),
        ];
        let resp = self
            .http()?
            .post(&self.creds.token_uri)
            .form(&form)
            .send()
            .await
            .map_err(|e| FeedError::Http(e.without_url().to_string()))?;
        let status = resp.status();
        let retry = retry_after(resp.headers());
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(FeedError::RateLimited(retry));
        }
        if !status.is_success() {
            // OAuth errors are `{"error": "invalid_grant", "error_description": …}`.
            return Err(match body.get("error").and_then(Value::as_str) {
                Some(code) if status.is_client_error() => FeedError::Api(code.to_owned()),
                _ => FeedError::Http(format!("token refresh: HTTP {status}")),
            });
        }
        let token: TokenResponse = serde_json::from_value(body)
            .map_err(|e| FeedError::Decode(format!("token refresh: {e}")))?;
        let lifetime = Duration::from_secs(token.expires_in.unwrap_or(3600));
        let secret = AccessToken(token.access_token);
        *slot = Some((secret.clone(), Instant::now() + lifetime));
        Ok(secret)
    }

    /// Drops the current token, so the next call refreshes it (after a 401).
    pub async fn forget(&self) {
        *self.token.lock().await = None;
    }
}

/// Whether an error from [`GoogleAuth::access_token`] means the owner must authorise again.
pub fn is_fatal(err: &FeedError) -> bool {
    matches!(err, FeedError::Api(code) if FATAL_AUTH.contains(&code.as_str()))
}

/// The HTTP client every Google call uses. reqwest is built without a bundled crypto provider;
/// ring is the one the rest of the process uses, and installing fails harmlessly if a provider
/// is already set.
pub(crate) fn http_client() -> Result<reqwest::Client, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| format!("cannot build http client: {e}"))
}

/// How long Google asked us to wait, or a default when it did not say.
pub fn retry_after(headers: &reqwest::header::HeaderMap) -> Duration {
    headers
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_RETRY_AFTER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_read_and_redact() {
        let c = GoogleCredentials::from_json(
            r#"{"type":"authorized_user","client_id":"id","client_secret":"s3cret","refresh_token":"r3fresh"}"#,
        )
        .unwrap();
        assert_eq!(c.token_uri, DEFAULT_TOKEN_URI);
        let shown = format!("{c:?}");
        assert!(
            !shown.contains("s3cret") && !shown.contains("r3fresh"),
            "{shown}"
        );
        assert_eq!(
            format!("{:?}", AccessToken("ya29.x".into())),
            "AccessToken(<redacted>)"
        );
    }

    #[test]
    fn only_a_refused_credential_is_fatal() {
        assert!(is_fatal(&FeedError::Api("invalid_grant".into())));
        assert!(!is_fatal(&FeedError::Api("PERMISSION_DENIED".into())));
        assert!(!is_fatal(&FeedError::Http("timeout".into())));
    }
}
