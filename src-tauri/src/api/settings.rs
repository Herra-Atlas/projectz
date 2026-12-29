//! What the API surface is allowed to be, as one stored record.
//!
//! # Why the keys live here and not in `app.messaging`
//!
//! The shared messaging record is what the *conversational* transports agree on:
//! who may speak, at what level, with which tools. An API key is a different kind
//! of credential for a different kind of caller -- a program, not a person waiting
//! for an answer -- so it lives under its own key, the same rule a channel token
//! follows.
//!
//! # Why a record and not a table
//!
//! A field added tomorrow must not cost a schema version. Everything here is read
//! when the page draws and written whole when the page saves, which is exactly the
//! shape a settings key already has.
//!
//! # Why an empty key list means "nothing", not "everything"
//!
//! The allowlist rule, applied to a credential: a door that opens for nobody by
//! default is a door somebody has to decide to open. An endpoint that answered
//! before a key exists would be a model endpoint on the internet with no
//! credential at all.

use serde::{Deserialize, Serialize};

use crate::database::Database;

/// This surface's own settings key. A secret never enters `app.messaging`.
pub const KEY: &str = "app.api";

/// The most keys one installation may hold. A bound, not a judgement: a list
/// nobody can read is a list nobody revokes from.
pub const MAX_KEYS: usize = 20;

/// The most models one key may name. A key is a scope, not a catalogue.
pub const MAX_MODELS_PER_KEY: usize = 64;

/// One key, as stored.
///
/// **The secret is never stored.** `hash` is what a presented bearer token is
/// compared against, so a copy of the settings is not a set of live credentials.
/// `prefix` is the only part of the token shown back to the user -- enough to
/// recognise which key is in a config file without being enough to use it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApiKey {
    /// Stable id, assigned at generation and never reused.
    pub id: String,
    /// What the user called it: "hermes", "phone", "scripts".
    pub label: String,
    /// The first few characters of the token, for recognition only.
    pub prefix: String,
    /// SHA-256 of the whole token, hex. See [`super::auth`].
    pub hash: String,
    /// The models this key may reach.
    ///
    /// Each entry is one of the two selection shapes the rest of the app already
    /// stores: `{"endpointId": "...", "model": "..."}` for a provider, or
    /// `{"localModelId": "..."}` for a GGUF. An empty list is **no models**, not
    /// every model -- and the reason a leaked key cannot reach a paid provider it
    /// was never given.
    pub models: Vec<serde_json::Value>,
    /// Whether this key may start a local model that is not running.
    ///
    /// Off by default: loading a model replaces whatever is resident, so a remote
    /// caller with this on can evict the model the user is chatting with.
    pub allow_local_start: bool,
    pub created_at: String,
}

impl Default for ApiKey {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            prefix: String::new(),
            hash: String::new(),
            models: Vec::new(),
            allow_local_start: false,
            created_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApiSettings {
    /// The master switch. Off means the endpoint asks for no listener.
    pub enabled: bool,
    pub keys: Vec<ApiKey>,
    /// Whether a caller may ask which models it can reach.
    ///
    /// On by default because every OpenAI client asks `GET /v1/models` before it
    /// sends anything, and a 404 there is read as "this is not an OpenAI endpoint"
    /// rather than "that call is switched off".
    pub expose_models: bool,
    /// Whether a caller on this machine may reach it over plain HTTP.
    ///
    /// On by default, and separate from the custom endpoint's public name: a local
    /// client talks to `127.0.0.1` and needs neither a name nor a certificate.
    pub allow_local: bool,
}

impl Default for ApiSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            keys: Vec::new(),
            expose_models: true,
            allow_local: true,
        }
    }
}

impl ApiSettings {
    pub fn load(database: &Database) -> Self {
        database
            .setting::<Self>(KEY)
            .unwrap_or_default()
            .normalized()
    }

    pub fn save(&self, database: &Database) -> Result<(), String> {
        let value = serde_json::to_value(self)
            .map_err(|error| format!("Could not store the API settings: {error}"))?;
        database.set_setting(KEY, &value)
    }

    /// Clamps and trims what can be clamped and trimmed.
    ///
    /// Called on load as well as on save: a record written by an older build, or
    /// hand-edited, must still let the app start. A key whose hash is empty is
    /// dropped rather than kept as an entry that can never authenticate -- it would
    /// draw a row the user cannot use and cannot explain.
    pub fn normalized(self) -> Self {
        let mut settings = self;
        settings.keys.retain(|key| !key.hash.is_empty());
        for key in &mut settings.keys {
            key.models.truncate(MAX_MODELS_PER_KEY);
        }
        settings.keys.truncate(MAX_KEYS);
        settings
    }

    /// The key whose hash matches, if any.
    ///
    /// Constant-time on the digest, because the comparison happens before the
    /// caller is trusted and a timing difference is a way to learn a hash.
    pub fn key_for_hash(&self, hash: &str) -> Option<&ApiKey> {
        self.keys.iter().find(|key| {
            !key.hash.is_empty() && crate::api::auth::constant_time_eq(&key.hash, hash)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record written before a field existed still loads, and the switch is off
    /// rather than on -- an endpoint nobody enabled must not be listening.
    #[test]
    fn a_partial_record_loads_with_the_switch_off() {
        let settings: ApiSettings =
            serde_json::from_value(serde_json::json!({ "allowLocal": false })).expect("partial");
        let settings = settings.normalized();
        assert!(!settings.enabled);
        assert!(settings.expose_models);
        assert!(!settings.allow_local);
    }

    /// **A key with no digest is not a key.** Keeping it would draw a row that can
    /// never authenticate, which reads as a broken credential rather than as a
    /// record that cannot work.
    #[test]
    fn a_key_without_a_hash_is_dropped() {
        let settings = ApiSettings {
            keys: vec![
                ApiKey {
                    id: "a".into(),
                    hash: "abc".into(),
                    ..ApiKey::default()
                },
                ApiKey {
                    id: "b".into(),
                    ..ApiKey::default()
                },
            ],
            ..ApiSettings::default()
        }
        .normalized();
        assert_eq!(settings.keys.len(), 1);
        assert_eq!(settings.keys[0].id, "a");
    }

    /// The model list is a bound, not an unbounded field.
    #[test]
    fn a_key_cannot_carry_more_models_than_the_cap() {
        let settings = ApiSettings {
            keys: vec![ApiKey {
                hash: "abc".into(),
                models: (0..MAX_MODELS_PER_KEY + 10)
                    .map(|index| serde_json::json!({ "localModelId": format!("m{index}") }))
                    .collect(),
                ..ApiKey::default()
            }],
            ..ApiSettings::default()
        }
        .normalized();
        assert_eq!(settings.keys[0].models.len(), MAX_MODELS_PER_KEY);
    }
}
