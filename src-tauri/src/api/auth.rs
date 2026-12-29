//! Bearer-key authentication, and the one place a token is generated.
//!
//! # Why this is not a browser's auth
//!
//! A browser carries a cookie, and a server that serves a page can hash it and
//! look it up among paired devices. An OpenAI client sends
//! `Authorization: Bearer sk-...` on every request, holds no cookie, and has no
//! place to keep one -- so the credential is read from the header and hashed per
//! request.
//!
//! # Why a token is shown exactly once
//!
//! The plaintext exists only in the reply that mints it. The record keeps a digest
//! and a short prefix, so a copy of the settings file is not a set of working
//! credentials, and the page can still say which key is which.

use axum::http::{HeaderMap, StatusCode};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};

use super::settings::{ApiKey, ApiSettings};

/// The prefix every token this app mints carries.
///
/// Not decoration: a key that appears in a log or a pasted config is recognisable
/// as this app's, which is what makes it revocable. OpenAI's own `sk-` is
/// deliberately not imitated -- a token that *looked* like OpenAI's would be pasted
/// into a provider field by mistake and would send this installation's traffic to
/// somebody else.
pub const TOKEN_PREFIX: &str = "pzapi_";

/// A freshly minted key: the record to store, and the token to show once.
pub struct Minted {
    pub key: ApiKey,
    pub token: String,
}

/// Random bytes, taken from the OS through `uuid`'s v4 generator.
///
/// `uuid` is already a dependency and its v4 implementation is `getrandom`. Two
/// UUIDs are 32 bytes, which is the size a token wants; the loop exists so a
/// shorter request is not padded with zeroes.
pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(len + 16);
    while bytes.len() < len {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    bytes.truncate(len);
    bytes
}

/// SHA-256 of a token, hex. The one way this app fingerprints a secret.
pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Compares two digests without leaking where they differ.
pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

/// Mints a key with a random secret.
///
/// `models` and `allow_local_start` are taken as given: they are the key's scope,
/// decided by the user when they create it.
pub fn mint(label: &str, models: Vec<serde_json::Value>, allow_local_start: bool) -> Minted {
    // 32 bytes of entropy, url-safe base64. The same amount of randomness a device
    // token gets, so there is one opinion about how strong a credential is.
    let token = format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(random_bytes(32)));
    let prefix = token.chars().take(TOKEN_PREFIX.len() + 6).collect();
    Minted {
        key: ApiKey {
            id: uuid::Uuid::new_v4().to_string(),
            label: label.trim().to_string(),
            prefix,
            hash: hash_token(&token),
            models,
            allow_local_start,
            created_at: crate::database::utc_now(),
        },
        token,
    }
}

/// The refusal a caller can read.
///
/// Carries the OpenAI error shape so a client that already parses provider errors
/// understands this one: `{"error": {"message": ..., "type": ...}}`. A bare 401
/// with an empty body is read by most clients as a transport problem and retried,
/// which is the opposite of what a bad key should cause.
///
/// `Debug` because the tests compare refusals with `expect_err`. It prints the
/// message, never anything secret: a refusal never carries the presented token.
#[derive(Debug)]
pub struct Refusal {
    pub status: StatusCode,
    pub message: String,
    /// OpenAI's vocabulary: `invalid_request_error`, `authentication_error`,
    /// `insufficient_quota`, `server_error`.
    pub kind: &'static str,
}

impl Refusal {
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: message.into(),
            kind: "authentication_error",
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
            kind: "invalid_request_error",
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
            kind: "invalid_request_error",
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: message.into(),
            kind: "server_error",
        }
    }
}

impl axum::response::IntoResponse for Refusal {
    fn into_response(self) -> axum::response::Response {
        let body = serde_json::json!({
            "error": {
                "message": self.message,
                "type": self.kind,
                "code": serde_json::Value::Null,
            }
        });
        (self.status, axum::Json(body)).into_response()
    }
}

/// Reads `Authorization: Bearer <token>` and resolves it to a key.
///
/// **The scheme is checked, not just the token.** A caller that sends
/// `Authorization: Basic ...` gets a message about the scheme rather than a
/// mysterious "invalid key": the token it sent was never read, and saying so is
/// the difference between a config mistake and a revoked credential.
pub fn authenticate<'a>(
    headers: &HeaderMap,
    settings: &'a ApiSettings,
) -> Result<&'a ApiKey, Refusal> {
    let header = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            Refusal::unauthorized(
                "No API key supplied. Send `Authorization: Bearer <key>` with the request.",
            )
        })?;
    let presented = header.strip_prefix("Bearer ").ok_or_else(|| {
        Refusal::unauthorized("This endpoint accepts a bearer key: `Authorization: Bearer <key>`.")
    })?;
    let presented = presented.trim();
    if presented.is_empty() {
        return Err(Refusal::unauthorized(
            "The `Authorization` header carried no key.",
        ));
    }
    let digest = hash_token(presented);
    settings.key_for_hash(&digest).ok_or_else(|| {
        Refusal::unauthorized(
            "That API key is not valid for this endpoint. It may have been revoked.",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn settings_with() -> (ApiSettings, String) {
        let minted = mint("test", Vec::new(), false);
        let key = minted.key.clone();
        let settings = ApiSettings {
            keys: vec![key],
            ..ApiSettings::default()
        };
        (settings, minted.token)
    }

    fn headers_with(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            HeaderValue::from_str(value).unwrap(),
        );
        headers
    }

    /// A minted token authenticates, and the key that comes back is the one that
    /// was minted -- not merely *a* key.
    #[test]
    fn a_minted_token_resolves_to_its_own_key() {
        let (settings, token) = settings_with();
        let found = authenticate(&headers_with(&format!("Bearer {token}")), &settings)
            .expect("a minted token must authenticate");
        assert_eq!(found.id, settings.keys[0].id);
    }

    /// **The stored record cannot be used as a credential.** The digest is in the
    /// file; the token is not. If the digest authenticated, a copy of the settings
    /// would be a working key.
    #[test]
    fn the_stored_digest_is_not_itself_a_working_token() {
        let (settings, _) = settings_with();
        let digest = settings.keys[0].hash.clone();
        assert!(authenticate(&headers_with(&format!("Bearer {digest}")), &settings).is_err());
    }

    /// The wrong scheme is refused by name rather than read as a bad token.
    #[test]
    fn a_non_bearer_scheme_is_refused_by_name() {
        let (settings, token) = settings_with();
        let error = authenticate(&headers_with(&format!("Basic {token}")), &settings)
            .expect_err("only a bearer key is accepted");
        assert!(error.message.contains("bearer"), "{}", error.message);
    }

    /// No header at all says how to send one.
    #[test]
    fn a_missing_header_explains_the_shape() {
        let (settings, _) = settings_with();
        let error = authenticate(&HeaderMap::new(), &settings).expect_err("refused");
        assert!(error.message.contains("Bearer"), "{}", error.message);
    }

    /// A key minted with a label keeps it, and the shown prefix is short enough to
    /// recognise but not to use.
    #[test]
    fn a_minted_key_shows_a_prefix_and_keeps_its_label() {
        let minted = mint("  hermes  ", Vec::new(), true);
        assert_eq!(minted.key.label, "hermes");
        assert!(minted.key.allow_local_start);
        assert!(minted.token.starts_with(TOKEN_PREFIX));
        assert!(minted.key.prefix.len() < minted.token.len());
        assert!(!minted.key.prefix.is_empty());
    }
}
