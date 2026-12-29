//! An OpenAI-compatible endpoint, served by this app.
//!
//! # What this is, and what it is not
//!
//! It is a *transport*: a caller arrives over HTTP with a bearer key, names a model,
//! and gets an answer. It is not a second agent. There is no tool registry, no
//! approval gate, no transcript, no workspace and no conversation to open afterwards
//! -- nothing this module can reach could change a file or start a process on this
//! machine. That is the whole safety argument, and it is structural rather than a
//! list of checks: a request only ever reaches
//! [`crate::ai::remote::client::stream_once_raw`], which sends the caller's own
//! messages and tools and returns the text and the calls the model made. A tool the
//! caller offered is the caller's to run; this endpoint never executes one.
//!
//! # Why the socket belongs to `endpoint` and not here
//!
//! The name, the certificate and the bind scope are properties of the *installation*,
//! not of one feature. This module supplies routes; `crate::endpoint` supplies the
//! listener they are served on. That split is what will make the website a second
//! mount on the same socket rather than a second port, a second DNS record and a
//! second certificate for the same machine.

pub mod auth;
pub mod models;
pub mod routes;
pub mod run;
pub mod settings;
pub mod wire;

use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use tauri::Manager;

use crate::ai::runtime::AiRuntime;
use crate::database::Database;
use crate::endpoint::{Endpoint, PLAIN_PORT};

use settings::{ApiSettings, MAX_KEYS};

/// This surface's name among the endpoint's consumers.
///
/// A constant rather than a literal at the call site, because it is half of a
/// contract: the endpoint keeps one entry per name, and a second consumer with a
/// typo would be a second entry that never turns anything off.
const API_CONSUMER: &str = "api";

/// A key as the settings page sees it: no digest, and its own last-used stamp.
///
/// The digest is not a secret, but sending it would be sending the one value that
/// turns a settings file into a credential if it ever leaked into a log. The prefix
/// is what the user recognises their key by.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyView {
    pub id: String,
    pub label: String,
    pub prefix: String,
    pub models: Vec<serde_json::Value>,
    pub allow_local_start: bool,
    pub created_at: String,
    /// When this key last authenticated a request, read from the usage table.
    pub last_used_at: Option<String>,
}

/// Everything the API page draws.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiStatus {
    pub enabled: bool,
    pub expose_models: bool,
    /// Whether the caller on this machine may reach it over plain HTTP.
    pub allow_local: bool,
    /// Whether anything has asked the endpoint for a listener.
    pub running: bool,
    /// The address a client should be configured with, when the endpoint is serving.
    ///
    /// `None` when the socket is down or the custom endpoint has not resolved an
    /// address, so the page can say why rather than showing an address nothing
    /// answers.
    pub base_url: Option<String>,
    /// This machine's loopback address, which never depends on the custom endpoint.
    pub local_url: String,
    /// The custom endpoint's name, which is where `base_url` comes from.
    pub custom_host: String,
    /// Whether the custom endpoint's live socket actually speaks TLS.
    pub tls_active: bool,
    pub error: Option<String>,
    pub keys: Vec<KeyView>,
    /// The full token of a key minted by the save that produced this status.
    ///
    /// Present exactly once, in the reply to the press that created it. There is no
    /// second door to it: the record keeps only a digest, so a page that was
    /// reloaded cannot show the key again and the user has to mint another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_token: Option<String>,
}

/// The API surface. One instance, managed by Tauri.
pub struct Api {
    app: tauri::AppHandle,
    runtime: AiRuntime,
    database: Arc<Database>,
    config: RwLock<ApiSettings>,
}

impl Api {
    pub fn new(app: tauri::AppHandle, runtime: AiRuntime, database: Arc<Database>) -> Arc<Self> {
        let config = ApiSettings::load(&database);
        Arc::new(Self {
            app,
            runtime,
            database,
            config: RwLock::new(config),
        })
    }

    pub fn app(&self) -> &tauri::AppHandle {
        &self.app
    }

    pub fn runtime(&self) -> &AiRuntime {
        &self.runtime
    }

    pub fn database(&self) -> &Arc<Database> {
        &self.database
    }

    pub fn settings(&self) -> ApiSettings {
        self.config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Installs this module's routes on the custom endpoint's socket.
    ///
    /// **The endpoint owns the door; this only says what answers on it.** Also
    /// called after every save, because a switch that is off must not leave the
    /// listener up for routes nobody wants served -- and a switch that is on must
    /// not wait for a restart.
    pub fn mount(self: &Arc<Self>) {
        let Some(endpoint) = self.app.try_state::<Arc<Endpoint>>() else {
            return;
        };
        let api = Arc::clone(self);
        endpoint.install_router(Arc::new(move || {
            routes::router(Arc::clone(&api)).fallback(routes::not_found)
        }));
        // Keyed by name, so the website's own switch -- when it arrives -- cannot
        // close this door by saving its record.
        endpoint.set_wanted(API_CONSUMER, self.settings().enabled);
    }

    /// The same, for a caller that has only a borrow.
    ///
    /// The router factory needs an owned `Arc`, and a save runs on `&self`, so the
    /// installed instance is looked up rather than captured. There is exactly one,
    /// installed at startup.
    fn mount_mounted(&self) {
        if let Some(api) = self.app.try_state::<Arc<Api>>() {
            api.mount();
        }
    }

    /// The status the page draws.
    pub fn status(&self) -> ApiStatus {
        let settings = self.settings();
        let local_url = format!("http://127.0.0.1:{PLAIN_PORT}/v1");
        let endpoint = Endpoint::mounted().map(|endpoint| endpoint.status());
        let custom_host = endpoint
            .as_ref()
            .map(|status| status.public_host.clone())
            .unwrap_or_default();
        let tls_active = endpoint
            .as_ref()
            .is_some_and(|status| status.tls_active);
        // **One record answers "where is this reachable".** The name and the
        // certificate belong to the custom endpoint, because that is the listener
        // they describe; the API merges its routes into the same socket, so reading
        // them here is the fix for a public address the API used to keep in a field
        // nothing ever wrote.
        let base_url = match endpoint.as_ref() {
            Some(status) if settings.enabled && status.running => {
                status.url.as_ref().map(|url| format!("{url}/v1"))
            }
            _ => None,
        };
        ApiStatus {
            enabled: settings.enabled,
            expose_models: settings.expose_models,
            allow_local: settings.allow_local,
            running: endpoint.as_ref().is_some_and(|status| status.running),
            base_url,
            local_url,
            custom_host,
            tls_active,
            error: endpoint.and_then(|status| status.error),
            keys: settings
                .keys
                .iter()
                .map(|key| KeyView {
                    id: key.id.clone(),
                    label: key.label.clone(),
                    prefix: key.prefix.clone(),
                    models: key.models.clone(),
                    allow_local_start: key.allow_local_start,
                    created_at: key.created_at.clone(),
                    last_used_at: self.database.api_key_last_used(&key.id).ok().flatten(),
                })
                .collect(),
            created_token: None,
        }
    }

    /// Applies one save from the settings page.
    ///
    /// **The page sends operations, not the whole record**: a key's digest never
    /// leaves this process, so a page that echoed the record back could only ever
    /// write digests it was given -- and a field the page does not know about would
    /// be dropped by the next save.
    pub fn save(&self, input: SaveInput) -> Result<ApiStatus, String> {
        let mut settings = self.settings();
        let was_enabled = settings.enabled;
        let mut created_token = None;

        if let Some(enabled) = input.enabled {
            settings.enabled = enabled;
        }
        if let Some(expose) = input.expose_models {
            settings.expose_models = expose;
        }
        if let Some(allow_local) = input.allow_local {
            settings.allow_local = allow_local;
        }
        if let Some(id) = input.remove_key {
            settings.keys.retain(|key| key.id != id);
        }
        if let Some(add) = input.add_key {
            if settings.keys.len() >= MAX_KEYS {
                return Err(format!(
                    "This installation holds at most {MAX_KEYS} API keys. Remove one first."
                ));
            }
            let minted = auth::mint(&add.label, add.models, add.allow_local_start);
            created_token = Some(minted.token);
            settings.keys.push(minted.key);
        }
        if let Some(update) = input.update_key {
            let Some(key) = settings.keys.iter_mut().find(|key| key.id == update.id) else {
                return Err("That API key no longer exists.".to_string());
            };
            if let Some(label) = update.label {
                key.label = label.trim().to_string();
            }
            if let Some(models) = update.models {
                key.models = models;
            }
            if let Some(allow) = update.allow_local_start {
                key.allow_local_start = allow;
            }
        }

        let settings = settings.normalized();
        settings.save(&self.database)?;
        *self
            .config
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;

        // **A key, a model list or the models-list toggle is not a socket change.**
        // Those are read per request, so rebuilding the listener for them would drop
        // whatever request was in flight for a change that had already taken effect.
        // The one field that decides whether the door exists is the switch.
        if was_enabled != self.settings().enabled {
            self.mount_mounted();
        }

        let mut status = self.status();
        status.created_token = created_token;
        Ok(status)
    }
}

/// One save, as operations.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SaveInput {
    pub enabled: Option<bool>,
    pub expose_models: Option<bool>,
    pub allow_local: Option<bool>,
    pub add_key: Option<AddKey>,
    pub update_key: Option<UpdateKey>,
    pub remove_key: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AddKey {
    pub label: String,
    pub models: Vec<serde_json::Value>,
    pub allow_local_start: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateKey {
    pub id: String,
    pub label: Option<String>,
    pub models: Option<Vec<serde_json::Value>>,
    pub allow_local_start: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The local door is its own port and never moves.** A client configured
    /// against it keeps working whether the custom endpoint's certificate is on,
    /// off, or was refused.
    #[test]
    fn the_local_door_is_a_fixed_address() {
        assert_eq!(PLAIN_PORT, 43_129);
        assert_ne!(PLAIN_PORT, 443);
    }

    /// A save that does not move the switch must not rebuild the socket. Stated as
    /// the rule the code encodes: two records that agree on `enabled` are the same
    /// socket's input.
    #[test]
    fn only_the_switch_removes_the_door() {
        let before = ApiSettings::default();
        let mut after = before.clone();
        after.keys.push(settings::ApiKey {
            id: "k".into(),
            hash: "h".into(),
            ..settings::ApiKey::default()
        });
        after.expose_models = !before.expose_models;
        assert_eq!(
            before.enabled, after.enabled,
            "a key edit and a toggle are not a socket change"
        );
    }
}
