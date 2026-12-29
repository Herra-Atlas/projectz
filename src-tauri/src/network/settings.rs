//! The stored Tor policy: one switch and one flag per scope.
//!
//! # Why a process-global snapshot
//!
//! The HTTP clients are built from code paths that have no `Database` in scope
//! (the provider client, the search singleton, MCP transport construction).
//! Reading the policy from a `RwLock` snapshot is the same pattern the MCP tool
//! registry uses: one writer at startup and on every save, cheap reads anywhere.

use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::database::Database;

/// The key the policy is stored under in the `settings` table.
const SETTING_KEY: &str = "network.tor";

/// One outbound surface the policy can route through Tor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Web search and page fetch (`search_web`, `web_fetch`).
    Web,
    /// MCP servers: remote HTTP transports and spawned stdio children.
    Mcp,
    /// OpenAI-compatible provider requests made by this app.
    Providers,
}

/// Which scopes use Tor when the master switch is on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TorScopes {
    pub web: bool,
    pub mcp: bool,
    pub providers: bool,
}

impl Default for TorScopes {
    /// Search and MCP are the surfaces a user usually means by "route my
    /// internet requests"; provider calls are left direct because many remote
    /// providers reject Tor exits and the round trip is latency-sensitive.
    fn default() -> Self {
        Self {
            web: true,
            mcp: true,
            providers: false,
        }
    }
}

impl TorScopes {
    pub fn allows(&self, scope: Scope) -> bool {
        match scope {
            Scope::Web => self.web,
            Scope::Mcp => self.mcp,
            Scope::Providers => self.providers,
        }
    }
}

/// The stored policy. Missing fields fall back to the defaults above.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TorSettings {
    pub enabled: bool,
    pub scopes: TorScopes,
}

fn policy_cell() -> &'static RwLock<TorSettings> {
    static CELL: OnceLock<RwLock<TorSettings>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(TorSettings::default()))
}

/// Reads the policy from the database and installs it as the live snapshot.
pub fn load(database: &Database) -> TorSettings {
    let loaded: TorSettings = database.setting(SETTING_KEY).unwrap_or_default();
    store_snapshot(loaded.clone());
    loaded
}

/// Persists the policy and updates the live snapshot in the same step.
pub fn save(database: &Database, next: &TorSettings) -> Result<(), String> {
    database.set_setting(SETTING_KEY, next)?;
    store_snapshot(next.clone());
    Ok(())
}

/// The snapshot every client asks without touching the database.
pub fn current() -> TorSettings {
    policy_cell()
        .read()
        .map(|cell| cell.clone())
        .unwrap_or_default()
}

/// Whether `scope` is routed through Tor right now.
///
/// Only the master switch and the scope flag are considered. Whether the Tor
/// process is ready is deliberately not part of this answer: a request in a
/// Tor-enabled scope must go through the proxy or fail, never fall back direct.
pub fn uses(scope: Scope) -> bool {
    let settings = current();
    settings.enabled && settings.scopes.allows(scope)
}

fn store_snapshot(next: TorSettings) {
    if let Ok(mut cell) = policy_cell().write() {
        *cell = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_default_to_web_and_mcp_only() {
        let scopes = TorScopes::default();
        assert!(scopes.allows(Scope::Web));
        assert!(scopes.allows(Scope::Mcp));
        assert!(!scopes.allows(Scope::Providers));
    }

    #[test]
    fn serde_fills_missing_fields_with_defaults() {
        let settings: TorSettings = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(settings.enabled);
        assert!(settings.scopes.web);
        assert!(!settings.scopes.providers);
    }
}
