//! Which installed engines have a newer release to install.
//!
//! One command answers for both catalog engines -- audio.cpp and llama.cpp --
//! because the startup notice and the two settings pages ask the same question:
//! is the engine on disk older than the newest published build. The catalogs
//! are the already-cached ones the pages use (refreshed when stale), so this
//! adds no request of its own; it only compares what those lists already say.

use serde::Serialize;
use tauri::AppHandle;

/// The catalog source marker a fork carries instead of a release.
const CUSTOM_SOURCE: &str = "custom";

/// One engine that can be updated, as the notice and the pages read it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineUpdate {
    /// `audiocpp` or `llamacpp` -- which page and which install path it means.
    pub kind: String,
    /// What a person calls the engine.
    pub name: String,
    /// The version on disk now.
    pub installed: String,
    /// The newest published version.
    pub latest: String,
    /// The catalog id to install for `latest`.
    pub latest_id: String,
}

#[tauri::command]
pub async fn engine_update_check(app: AppHandle) -> Vec<EngineUpdate> {
    let mut updates = Vec::new();

    // audio.cpp: the newest catalog entry is the first one. Installed is the
    // tag on the engine's directory, so a mismatch is an older build.
    if let Some(installed) = crate::audio::engines::audiocpp::installed_version() {
        if let Ok(entries) = crate::audio::engines::audiocpp::list(false).await {
            if let Some(latest) = entries.first() {
                if latest.version != installed {
                    updates.push(EngineUpdate {
                        kind: "audiocpp".to_string(),
                        name: "audio.cpp".to_string(),
                        installed,
                        latest: latest.version.clone(),
                        latest_id: latest.id.clone(),
                    });
                }
            }
        }
    }

    // llama.cpp: the catalog lists releases newest first, so the first available
    // official entry is the newest and the first installed official entry is the
    // build in use. A fork (`custom`) is neither updated nor counted -- it is
    // whatever a link pointed at, not a llama.cpp release.
    //
    // Only asked when something is actually installed: with no engine on disk
    // there is nothing to be behind, so the launch pays nothing for this.
    let any_installed = crate::ai::local::engines::installed_engine_ids(&app)
        .map(|ids| !ids.is_empty())
        .unwrap_or(false);
    if any_installed {
        if let Ok(engines) = crate::ai::local::engines::list(&app, false).await {
            let latest = engines
                .iter()
                .find(|engine| engine.available && engine.source != CUSTOM_SOURCE);
            let installed = engines
                .iter()
                .find(|engine| engine.installed && engine.source != CUSTOM_SOURCE);
            if let (Some(latest), Some(installed)) = (latest, installed) {
                if latest.id != installed.id {
                    updates.push(EngineUpdate {
                        kind: "llamacpp".to_string(),
                        name: "llama.cpp Vulkan".to_string(),
                        installed: installed.version.clone(),
                        latest: latest.version.clone(),
                        latest_id: latest.id.clone(),
                    });
                }
            }
        }
    }

    updates
}
