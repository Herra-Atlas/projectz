//! The Tauri commands behind Settings → Tor.

use tauri::State;

use crate::ai::runtime::AiRuntime;

use super::settings::{self, TorSettings};
use super::{install, tor};

/// What the Tor page draws.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorStatus {
    pub settings: TorSettings,
    pub installed: bool,
    pub installed_version: Option<String>,
    pub running: bool,
    pub ready: bool,
    pub port: Option<u16>,
    pub installing: bool,
    pub error: Option<String>,
}

async fn snapshot() -> TorStatus {
    tor::reap().await;
    TorStatus {
        settings: settings::current(),
        installed: tor::is_installed(),
        installed_version: tor::installed_version(),
        running: tor::socks_port().is_some(),
        ready: tor::is_ready(),
        port: tor::socks_port(),
        installing: install::is_installing(),
        error: tor::last_error(),
    }
}

#[tauri::command]
pub async fn tor_status() -> TorStatus {
    snapshot().await
}

/// Saves the policy and starts or stops the process to match it.
///
/// Enabling without an installed bundle is refused rather than saved: the
/// switch would otherwise stay on while every Tor-routed request failed.
#[tauri::command]
pub async fn tor_save(
    runtime: State<'_, AiRuntime>,
    input: TorSettings,
) -> Result<TorStatus, String> {
    if input.enabled && !tor::is_installed() {
        return Err("Install Tor first, then turn it on.".to_string());
    }
    let previous = settings::current();
    settings::save(runtime.database().as_ref(), &input)?;

    if input.enabled {
        if let Err(error) = tor::start().await {
            tor::record_error(error);
        }
    } else {
        tor::stop().await;
    }

    // MCP connections and child processes capture their proxy at creation, so a
    // change to the scope (or to the master switch) needs a fresh connection to
    // take effect.
    let mcp_changed = previous.enabled != input.enabled
        || previous.scopes.mcp != input.scopes.mcp;
    if mcp_changed {
        crate::mcp::manager::reset(runtime.database().as_ref()).await;
    }

    Ok(snapshot().await)
}

/// The Tor traffic statistics for one timeframe.
///
/// Same timeframe vocabulary as the main usage report, validated against the
/// one constant so a caller cannot inject SQL through `bucket_sql`.
#[tauri::command]
pub async fn tor_usage_report(
    runtime: State<'_, AiRuntime>,
    range: String,
    since: String,
    bucket_sql: String,
) -> Result<crate::database::tor::TorUsageReport, String> {
    if !crate::commands::TIMEFRAME_BUCKETS.contains(&bucket_sql.as_str()) {
        return Err("Unknown statistics bucket".into());
    }
    let database = runtime.database();
    tauri::async_runtime::spawn_blocking(move || {
        database.tor_usage_report(&range, &since, &bucket_sql)
    })
    .await
    .map_err(|error| format!("The Tor report stopped unexpectedly: {error}"))?
}

/// Downloads the Tor expert bundle (if needed) and starts it when enabled.
#[tauri::command]
pub async fn tor_install() -> Result<TorStatus, String> {
    let version = install::install_latest().await?;
    tracing::info!(%version, "Tor installed");
    if settings::current().enabled {
        if let Err(error) = tor::start().await {
            tor::record_error(error);
        }
    }
    Ok(snapshot().await)
}
