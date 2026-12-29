//! Tauri commands for the Strata page.
//!
//! Every command here is explicit: nothing runs at startup, and nothing is
//! started until the user asks for it. The two commands that talk to Strata's
//! own updater are the only ones that can change the installation, and both are
//! behind a button.

use tauri::{AppHandle, Emitter, State};

use crate::ai::runtime::AiRuntime;

use super::models::StrataModel;
use super::settings::StrataLaunchSettings;
use super::{install, ModelFile, StrataStatus};

#[tauri::command]
pub fn strata_status(runtime: State<'_, AiRuntime>) -> StrataStatus {
    runtime.strata().status()
}

#[tauri::command]
pub async fn strata_models(
    runtime: State<'_, AiRuntime>,
) -> Result<Vec<StrataModel>, String> {
    // Older rows stored only a path; identifying them runs Strata's scan, so it
    // is off the main thread. A scan that finds nothing leaves the row alone.
    let manager = runtime.strata();
    tauri::async_runtime::spawn_blocking(move || manager.identify_models())
        .await
        .map_err(|error| format!("The scan stopped unexpectedly: {error}"))??;
    Ok(runtime.strata().models())
}

#[tauri::command]
pub async fn strata_model_add(
    runtime: State<'_, AiRuntime>,
    path: String,
) -> Result<Vec<StrataModel>, String> {
    // Adding runs `strata scan`, which reads the files' sizes -- off the main
    // thread, so a folder the size of a model library does not freeze the app.
    let manager = runtime.strata();
    tauri::async_runtime::spawn_blocking(move || manager.add_model(path))
        .await
        .map_err(|error| format!("The scan stopped unexpectedly: {error}"))?
}

#[tauri::command]
pub fn strata_model_remove(runtime: State<'_, AiRuntime>, id: String) -> Result<(), String> {
    runtime.strata().remove_model(&id)
}

#[tauri::command]
pub fn strata_model_select(runtime: State<'_, AiRuntime>, id: String) -> Result<(), String> {
    runtime.strata().select(&id)
}

/// Sets or clears the nickname shown for one Strata model.
#[tauri::command]
pub fn strata_model_rename(
    runtime: State<'_, AiRuntime>,
    id: String,
    nickname: Option<String>,
) -> Result<StrataModel, String> {
    runtime.strata().rename_model(&id, nickname)
}

#[tauri::command]
pub fn strata_settings(
    runtime: State<'_, AiRuntime>,
    model_id: String,
) -> StrataLaunchSettings {
    runtime.strata().settings(&model_id)
}

/// Saves one model's launch options.
///
/// The context ring reads its window from this record, so the event below is
/// what makes a changed context visible without a restart -- the same contract
/// the llama.cpp settings page keeps.
#[tauri::command]
pub fn strata_settings_save(
    app: AppHandle,
    runtime: State<'_, AiRuntime>,
    model_id: String,
    settings: StrataLaunchSettings,
) -> Result<StrataLaunchSettings, String> {
    let saved = runtime.strata().save_settings(&model_id, settings)?;
    let _ = app.emit(
        "local-model-event",
        serde_json::json!({"kind": "settings", "modelId": format!("strata:{model_id}"), "backend": "strata"}),
    );
    Ok(saved)
}

/// Starts a Strata model.
///
/// One local chat model at a time, so the llama.cpp server is unloaded first --
/// it is this app's own process, which is why this is safe to do. A Strata
/// server started elsewhere is never touched; `StrataManager::load` adopts it
/// instead.
#[tauri::command]
pub async fn strata_launch(
    app: AppHandle,
    runtime: State<'_, AiRuntime>,
    model_id: String,
) -> Result<(), String> {
    runtime.local_models().unload();
    runtime.strata().load(app, &model_id).await
}

/// Stops what this app started. A server it adopted is left serving.
#[tauri::command]
pub async fn strata_stop(app: AppHandle, runtime: State<'_, AiRuntime>) -> Result<(), String> {
    let manager = runtime.strata();
    // `--stop` can take a few seconds to drain the engine; keep it off the
    // command thread so the window stays responsive.
    let _ = tauri::async_runtime::spawn_blocking(move || manager.stop(&app)).await;
    Ok(())
}

#[tauri::command]
pub fn strata_logs(runtime: State<'_, AiRuntime>) -> Vec<String> {
    runtime.strata().logs()
}

#[tauri::command]
pub async fn strata_install_status() -> install::InstallStatus {
    tauri::async_runtime::spawn_blocking(install::status)
        .await
        .unwrap_or(install::InstallStatus {
            found: false,
            version: None,
            path: None,
            message: Some("The install check stopped unexpectedly.".to_string()),
        })
}

/// Installs Strata with its own installer and streams the output.
///
/// One button, no terminal: the installer is Strata's published one, run for
/// the current user. It writes the registry PATH, which `install::executable`
/// reads fresh -- so the next status check finds it without a restart.
#[tauri::command]
pub async fn strata_install(app: AppHandle) -> Result<String, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || install::install(&handle))
        .await
        .map_err(|error| format!("The Strata installer stopped unexpectedly: {error}"))?
}

/// Restarts ProjectZ.
///
/// Only used as the fallback after an install whose result the running process
/// cannot see; the fresh registry lookup normally makes it unnecessary.
#[tauri::command]
pub fn strata_restart_app(app: AppHandle) {
    app.restart();
}

#[tauri::command]
pub async fn strata_update_check() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(install::update_check)
        .await
        .map_err(|error| format!("The update check stopped unexpectedly: {error}"))?
}

/// Runs Strata's updater.
///
/// No stop/start switches: the updater leaves a serving model alone by default,
/// which is the behaviour a button on a settings page should have.
#[tauri::command]
pub async fn strata_update() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(install::update)
        .await
        .map_err(|error| format!("The update stopped unexpectedly: {error}"))?
}

#[tauri::command]
pub fn strata_model_files(runtime: State<'_, AiRuntime>, model_id: String) -> Vec<ModelFile> {
    match runtime.strata().model(&model_id) {
        Some(model) => super::model_files(&model),
        None => Vec::new(),
    }
}
