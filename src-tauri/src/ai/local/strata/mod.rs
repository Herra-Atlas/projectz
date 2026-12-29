//! The Strata local runtime: start, stop, status and logs.
//!
//! ## What this is not
//!
//! It is not a second inference implementation. Strata owns the engine, the
//! model files and the preparation they need; this module owns one thing --
//! running `strata launch --no-tui` and turning its output into the same state
//! the llama.cpp manager reports. Everything downstream is the ordinary
//! OpenAI-compatible path, so chat, tools and streaming need no branch.
//!
//! ## The ownership rule
//!
//! **A server ProjectZ did not start is never stopped.** Strata can be serving
//! a model the user started in its own app, and both write to the same state
//! folder. So:
//!
//! - If the port already answers `/v1/models`, this manager **adopts** it:
//!   the model is usable, and `owned` stays `false`.
//! - A launch this app started (`owned`) is stopped properly with `strata
//!   launch --stop`, so the engine and its Python control process end when the
//!   user unloads or closes ProjectZ.
//! - An adopted server is only detached: its row disappears, the process lives.
//! - `--restart` is never passed unless the user ticked it, for the same reason.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::ai::local::LocalModel;

pub mod commands;
pub mod install;
pub mod models;
pub mod progress;
pub mod settings;

pub use settings::StrataLaunchSettings;

/// The port Strata is given: llama.cpp's `43127`, plus ten.
///
/// Ten apart so neither app nor user can mistake one server for the other, and
/// so the two may run beside each other -- Strata explicitly allows a second
/// launch on a different port.
pub const PORT: u16 = 43_137;

/// Synthetic endpoint id, so a request routed to Strata is distinguishable from
/// one routed to the llama.cpp fork.
pub const ENDPOINT_ID: &str = "strata-local";

/// How many lines of server output are kept, matching the llama.cpp manager.
const MAX_LOG_LINES: usize = 2_000;

/// How long a launch may take before the watcher gives up.
///
/// Generous on purpose: a first start can verify and prepare tens of gigabytes.
/// Progress events keep the page informed; this is only the backstop for a
/// process that never answers and never exits.
const START_TIMEOUT: Duration = Duration::from_secs(12 * 60 * 60);

/// How long the port is watched after the launcher exits.
///
/// `--no-tui` returns once the server serves, so an exit before a response means
/// the launch gave up -- but a last-moment start is still possible, hence a
/// grace period rather than failing on the exit itself.
const EXIT_GRACE: Duration = Duration::from_secs(60);

/// Everything the page draws about the runtime.
#[derive(Debug, Clone, Serialize)]
pub struct StrataStatus {
    pub loaded_model_id: Option<String>,
    pub loading_model_id: Option<String>,
    pub selected_model_id: Option<String>,
    pub base_url: String,
    pub started_at: Option<i64>,
    /// Whether ProjectZ started the serving process (false when adopted).
    pub owned: bool,
    pub port: u16,
    pub model_name: Option<String>,
    pub progress: Option<progress::StageUpdate>,
}

#[derive(Default)]
struct ProcessState {
    child: Option<Child>,
    loaded_model_id: Option<String>,
    loading_model_id: Option<String>,
    started_at: Option<i64>,
    /// Unix seconds, cleared with the process.
    logs: VecDeque<String>,
    /// The exact flags the current launch was started with, so a second Load
    /// can tell "nothing changed" from "the settings moved".
    started_args: Vec<String>,
    progress: Option<progress::StageUpdate>,
    /// True when this app spawned the launch. Adopted servers are never ours.
    owned: bool,
    /// The model name Strata reports, used in chat requests.
    model_name: Option<String>,
    port: u16,
}

pub struct StrataManager {
    database: Arc<crate::database::Database>,
    process: Mutex<ProcessState>,
    /// Whether this app ever launched Strata, so exit can run its cleanup
    /// without spawning a Python process for users who never used it.
    ever_started: AtomicBool,
}

impl StrataManager {
    pub fn new(database: Arc<crate::database::Database>) -> Self {
        Self {
            database,
            process: Mutex::new(ProcessState {
                port: PORT,
                ..ProcessState::default()
            }),
            ever_started: AtomicBool::new(false),
        }
    }

    /// The stored model list, with presence re-checked.
    pub fn models(&self) -> Vec<models::StrataModel> {
        models::list(&self.database)
    }

    /// One stored model, by bare or prefixed id.
    pub fn model(&self, id: &str) -> Option<models::StrataModel> {
        let bare = models::bare_id(id);
        self.models().into_iter().find(|model| model.id == bare)
    }

    pub fn add_model(&self, path: String) -> Result<Vec<models::StrataModel>, String> {
        models::add(&self.database, path)
    }

    /// Backfills the family/build on rows saved before the scan existed.
    pub fn identify_models(&self) -> Result<usize, String> {
        models::identify(&self.database)
    }

    pub fn remove_model(&self, id: &str) -> Result<(), String> {
        // A removed row takes its own launch state with it, but not the files and
        // not a server this app is only observing.
        self.release();
        if let Some(model) = self.model(models::bare_id(id)) {
            let _ = self
                .database
                .remember_model_name(&model.prefixed_id(), &model.display_name());
        }
        models::remove(&self.database, id)
    }

    /// Changes the nickname shown for one model everywhere in the app.
    ///
    /// The statistics history is updated as well, so a reply written before
    /// the rename (or after the model is later removed) reads the same name.
    pub fn rename_model(
        &self,
        id: &str,
        nickname: Option<String>,
    ) -> Result<models::StrataModel, String> {
        let updated = models::rename(&self.database, id, nickname)?;
        let _ = self
            .database
            .remember_model_name(&updated.prefixed_id(), &updated.display_name());
        Ok(updated)
    }

    pub fn select(&self, id: &str) -> Result<(), String> {
        models::select(&self.database, id)
    }

    pub fn selected_id(&self) -> Option<String> {
        models::selected(&self.database)
    }

    pub fn settings(&self, id: &str) -> StrataLaunchSettings {
        let key = models::settings_key(models::bare_id(id));
        self.database
            .setting::<StrataLaunchSettings>(&key)
            .unwrap_or_default()
            .sanitised()
    }

    pub fn save_settings(
        &self,
        id: &str,
        settings: StrataLaunchSettings,
    ) -> Result<StrataLaunchSettings, String> {
        let settings = settings.sanitised();
        settings.check_reserved()?;
        let key = models::settings_key(models::bare_id(id));
        self.database.set_setting(&key, &settings)?;
        Ok(settings)
    }

    /// The context one conversation gets under this model's settings.
    pub fn context_window(&self) -> Option<u64> {
        let id = self.status().loaded_model_id?;
        Some(self.settings(&id).context_tokens())
    }

    pub fn logs(&self) -> Vec<String> {
        self.process
            .lock()
            .map(|process| process.logs.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn status(&self) -> StrataStatus {
        let process = self.process.lock().unwrap();
        StrataStatus {
            loaded_model_id: process.loaded_model_id.as_ref().map(|id| format!("strata:{id}")),
            loading_model_id: process.loading_model_id.as_ref().map(|id| format!("strata:{id}")),
            selected_model_id: self.selected_id().map(|id| format!("strata:{id}")),
            base_url: format!("http://127.0.0.1:{}/v1", process.port),
            started_at: process.started_at,
            owned: process.owned,
            port: process.port,
            model_name: process.model_name.clone(),
            progress: process.progress.clone(),
        }
    }

    /// Whether a model is loaded or loading.
    pub fn active(&self) -> bool {
        let process = self.process.lock().unwrap();
        process.loaded_model_id.is_some() || process.loading_model_id.is_some()
    }

    /// The serving server as an OpenAI-compatible endpoint.
    pub fn loaded_endpoint(&self) -> Option<(crate::ai::remote::types::Endpoint, String)> {
        let process = self.process.lock().unwrap();
        let model_id = process.loaded_model_id.as_ref()?;
        let model = process
            .model_name
            .clone()
            .or_else(|| {
                self.database
                    .setting::<Vec<models::StrataModel>>("strata.models")
                    .unwrap_or_default()
                    .into_iter()
                    .find(|row| &row.id == model_id)
                    .map(|row| row.display_name())
            })
            .unwrap_or_else(|| "strata".to_string());
        Some((
            crate::ai::remote::types::Endpoint {
                id: ENDPOINT_ID.to_string(),
                name: "Strata".to_string(),
                base_url: format!("http://127.0.0.1:{}/v1", process.port),
                api_key: String::new(),
                models: vec![model.clone()],
                disabled_models: vec![],
                enabled: true,
            },
            model,
        ))
    }

    /// The model rows as the app's ordinary local-model list.
    ///
    /// This is what lets the existing picker, launch-on-send and terminal work
    /// unchanged: Strata models are rows with a `strata:` id and a `runtime`
    /// label, not a parallel selection mechanism.
    pub fn local_rows(&self) -> Vec<LocalModel> {
        self.models()
            .into_iter()
            .map(|model| {
                let context = self.settings(&model.id).context_tokens();
                LocalModel {
                    id: model.prefixed_id(),
                    name: model.display_name(),
                    path: model.path.clone(),
                    // A folder's size is not a cheap fact, and Strata's own fit
                    // check is the honest number; zero means "not measured here".
                    size_bytes: 0,
                    present: model.present,
                    quantization: None,
                    context_length: Some(context),
                    engine_id: Some("strata".to_string()),
                    sees_images: None,
                    hears_audio: None,
                    speaks: None,
                    runtime: "strata".to_string(),
                }
            })
            .collect()
    }

    /// Starts a model unless it is already serving with the same flags.
    ///
    /// Returns as soon as the process is spawned; readiness arrives through
    /// `local-model-event` exactly like the llama.cpp manager's.
    pub async fn load(self: &Arc<Self>, app: AppHandle, id: &str) -> Result<(), String> {
        let bare = models::bare_id(id).to_string();
        let model = self
            .model(&bare)
            .ok_or_else(|| "That Strata model is not in the list".to_string())?;
        if !Path::new(&model.path).exists() {
            return Err("The Strata model folder or file is no longer available".to_string());
        }
        let settings = self.settings(&bare);
        settings.check_reserved()?;
        // Strata's server obeys its stored "Read pictures" switch and strips
        // `--vision` while it is off, whatever the launcher's flags say. Mirror
        // the page's choice into that switch before every launch so the two
        // cannot disagree.
        sync_vision_setting(&model, &settings);
        let args = settings.effective_args();
        let prefixed = format!("strata:{bare}");

        {
            let process = self.process.lock().unwrap();
            if process.loaded_model_id.as_deref() == Some(&bare)
                && process.started_args == args
            {
                return Ok(());
            }
            // A second click while the same launch is still starting is the same
            // request, not a new one: spawning again would put two launchers on
            // one port.
            if process.loading_model_id.as_deref() == Some(&bare)
                && process.started_args == args
            {
                return Ok(());
            }
        }

        // An answering port is adopted rather than restarted. This is the case
        // that matters most: a model the user started in Strata's own app is
        // already serving, and the right response is to use it, not to take it
        // over.
        if !crate::ai::local::process::port_is_available(settings.port) {
            if let Some(models) = probe_models(settings.port).await {
                self.adopt(&bare, settings.port, &args, models.first().cloned(), &app);
                return Ok(());
            }
            return Err(format!(
                "Port {} is already in use by something that is not a Strata server. Pick another port for this model.",
                settings.port
            ));
        }

        {
            let mut process = self.process.lock().unwrap();
            process.loading_model_id = Some(bare.clone());
            process.loaded_model_id = None;
            process.started_at = Some(now_unix_seconds());
            process.started_args = args.clone();
            process.progress = Some(progress::StageUpdate {
                stage: "Starting".to_string(),
                percent: None,
                detail: Some("Launching Strata".to_string()),
            });
            process.model_name = None;
            process.port = settings.port;
            process.logs.clear();
        }
        let _ = app.emit(
            "local-model-event",
            serde_json::json!({"kind": "loading", "modelId": prefixed.clone(), "backend": "strata"}),
        );
        let starting = self.process.lock().unwrap().progress.clone();
        emit_progress(&app, &prefixed, &starting);

        let mut command = install::command();
        command
            .arg("launch")
            .arg("--yes")
            .arg("--no-tui")
            .arg("--model-path")
            .arg(&model.path);
        // The identification Strata gave this folder when it was added. All
        // three together are what make it use the files in place: the family
        // and size say *which* build they are, and `--model-path` says where.
        // Without the pair, the same folder is read as raw files and Strata
        // rightly refuses a folder that holds more than one model.
        if let (Some(family), Some(size)) = (model.family.as_deref(), model.model.as_deref()) {
            command.arg("--family").arg(family).arg("--model").arg(size);
        }
        command
            .arg("--port")
            .arg(settings.port.to_string())
            // Loopback only. The page does not offer LAN, a tunnel or an API key
            // requirement: this is another local server, not a public endpoint.
            .arg("--access")
            .arg("local");
        if let Some(label) = model.custom_label.as_deref().filter(|label| !label.trim().is_empty()) {
            command.arg("--custom-label").arg(label.trim());
        }
        if settings.restart {
            // Only ever set by the user: this can end a model Strata is serving.
            command.arg("--restart");
        }
        command
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::child::hide_console(&mut command);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.clear_loading();
                let message = format!("Could not start Strata: {error}");
                let _ = app.emit(
                    "local-model-event",
                    serde_json::json!({"kind": "failed", "modelId": prefixed, "message": message, "backend": "strata"}),
                );
                return Err(message);
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let child_id = child.id();
        self.ever_started.store(true, Ordering::SeqCst);
        {
            let mut process = self.process.lock().unwrap();
            process.child = Some(child);
            process.owned = true;
        }

        let manager = Arc::clone(self);
        if let Some(stdout) = stdout {
            spawn_log_reader(app.clone(), Arc::clone(&manager), prefixed.clone(), "stdout", stdout);
        }
        if let Some(stderr) = stderr {
            spawn_log_reader(app.clone(), Arc::clone(&manager), prefixed.clone(), "stderr", stderr);
        }

        let watcher = Arc::clone(self);
        let watch_app = app.clone();
        let watch_id = bare.clone();
        thread::spawn(move || {
            tauri::async_runtime::block_on(wait_until_serving(
                settings.port,
                watch_id,
                child_id,
                watcher,
                watch_app,
            ));
        });
        Ok(())
    }

    /// Uses a server that is already answering on the port.
    fn adopt(
        &self,
        model_id: &str,
        port: u16,
        args: &[String],
        model_name: Option<String>,
        app: &AppHandle,
    ) {
        {
            let mut process = self.process.lock().unwrap();
            process.loaded_model_id = Some(model_id.to_string());
            process.loading_model_id = None;
            process.started_at = Some(now_unix_seconds());
            process.started_args = args.to_vec();
            process.progress = None;
            process.owned = false;
            process.model_name = model_name;
            process.port = port;
        }
        let _ = app.emit(
            "local-model-event",
            serde_json::json!({"kind": "loaded", "modelId": format!("strata:{model_id}"), "backend": "strata"}),
        );
    }

    /// Stops the launch this app started, and never one it did not.
    ///
    /// `owned` is the whole rule. A ProjectZ launch is ours to end, and ending it
    /// properly takes `strata launch --stop`: the launcher process has already
    /// exited by the time the model serves, so killing a child cannot reach the
    /// engine or the Python control process behind it. An adopted server -- one
    /// the user started in Strata's own app -- is only detached.
    pub fn stop(&self, app: &AppHandle) {
        let model_id = self.shutdown();
        let _ = app.emit(
            "local-model-event",
            serde_json::json!({"kind": "unloaded", "modelId": model_id.map(|id| format!("strata:{id}")), "backend": "strata"}),
        );
    }

    /// Stops what this app started when the window closes.
    ///
    /// The same ownership rule as `stop`, plus Strata's own `runtime cleanup`:
    /// it ends servers and engines whose owning process is gone -- exactly the
    /// state a closed launcher leaves behind -- and its PID, start-time and
    /// command-line checks never touch a live instance such as the desktop
    /// app's.
    pub fn quit(&self) {
        let touched = self.ever_started.swap(false, Ordering::SeqCst);
        self.shutdown();
        if touched {
            let _ = install::run_bounded(&["runtime", "cleanup"], 15);
        }
    }

    /// Forgets the runtime without reporting an unload.
    ///
    /// Used when another local runtime takes over the selection: the visible
    /// event is the other backend's `loading`, and a second "unloaded" would
    /// clear that state in the window.
    pub fn release(&self) {
        self.shutdown();
    }

    /// Stops an owned launch, then clears the state. Returns the bare model id
    /// that was being served, for the caller's event.
    fn shutdown(&self) -> Option<String> {
        let (model_id, stop_owned) = {
            let process = self.process.lock().unwrap();
            let active = process.loaded_model_id.is_some() || process.loading_model_id.is_some();
            (
                process
                    .loaded_model_id
                    .clone()
                    .or_else(|| process.loading_model_id.clone()),
                process.owned && active,
            )
        };
        if stop_owned {
            // Drain the launch before clearing the record. Without this the
            // engine keeps serving after the row disappears, which is the
            // "unload does nothing" the page used to have.
            let _ = install::run_bounded(&["launch", "--stop"], 20);
        }
        {
            let mut process = self.process.lock().unwrap();
            if process.owned {
                if let Some(mut child) = process.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            process.loaded_model_id = None;
            process.loading_model_id = None;
            process.started_at = None;
            process.started_args.clear();
            process.progress = None;
            process.model_name = None;
            process.owned = false;
        }
        model_id
    }

    fn clear_loading(&self) {
        let mut process = self.process.lock().unwrap();
        process.loading_model_id = None;
        process.started_at = None;
        process.started_args.clear();
        process.progress = None;
    }

    fn confirm_loaded(&self, model_id: &str, model_name: Option<String>) {
        let mut process = self.process.lock().unwrap();
        if process.loading_model_id.as_deref() != Some(model_id) {
            // A stop, or a later load, replaced this attempt. Only its owner may
            // report on it.
            return;
        }
        process.loaded_model_id = Some(model_id.to_string());
        process.loading_model_id = None;
        process.progress = None;
        if model_name.is_some() {
            process.model_name = model_name;
        }
    }

    fn confirm_failed(&self, model_id: &str) {
        let mut process = self.process.lock().unwrap();
        if process.loading_model_id.as_deref() != Some(model_id) {
            return;
        }
        if process.owned {
            if let Some(mut child) = process.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        process.loading_model_id = None;
        process.started_at = None;
        process.progress = None;
        process.owned = false;
    }
}

impl Drop for StrataManager {
    fn drop(&mut self) {
        // Same ownership rule as `stop`: only a child this app spawned.
        if let Ok(process) = self.process.get_mut() {
            if process.owned {
                if let Some(mut child) = process.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

/// Mirrors the page's "Read pictures" choice into Strata's own saved run config.
///
/// Strata's server treats the stored `ui_vision_enabled` flag as the person's
/// word: while it is false, `vision_policy()` strips `--vision` and the picture
/// reader section from every start, even when the launcher was given `--vision
/// on|cpu|gpu`. ProjectZ passes that flag but never wrote the stored switch, so
/// a model whose box had once been off stayed text-only. Writing it here keeps
/// both views of the choice in step and survives Strata setup reruns, because
/// each launch refreshes it.
///
/// `auto` leaves Strata's own setting alone. A config without a picture reader
/// (no `mmproj`) is skipped for `on`: creating the section without the file
/// would just make Strata report it missing.
fn sync_vision_setting(model: &models::StrataModel, settings: &StrataLaunchSettings) {
    let desired = match settings.vision.as_str() {
        "on" | "gpu" | "cpu" => true,
        "off" => false,
        _ => return,
    };
    let Some(install) = strata_install_dir() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&install) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("strata-") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut config) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if !config_matches_model(&config, &model.path) {
            continue;
        }
        let reader = config
            .get("vision")
            .and_then(|vision| vision.get("mmproj"))
            .and_then(|mmproj| mmproj.as_str())
            .is_some();
        if desired && !reader {
            continue;
        }
        if config.get("ui_vision_enabled").and_then(|flag| flag.as_bool()) == Some(desired)
            && config.get("ui_vision_chosen").and_then(|flag| flag.as_bool()) == Some(true)
        {
            continue;
        }
        let Some(object) = config.as_object_mut() else {
            continue;
        };
        object.insert(
            "ui_vision_enabled".to_string(),
            serde_json::Value::Bool(desired),
        );
        object.insert("ui_vision_chosen".to_string(), serde_json::Value::Bool(true));
        if let Ok(written) = serde_json::to_string_pretty(&config) {
            let _ = std::fs::write(&path, written + "\n");
        }
    }
}

/// The folder where Strata keeps its installed run configs.
fn strata_install_dir() -> Option<PathBuf> {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let directory = PathBuf::from(local).join("Strata").join("install");
        if directory.is_dir() {
            return Some(directory);
        }
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    for relative in [
        ".local/share/strata/install",
        ".local/share/Strata/install",
        "AppData/Local/Strata/install",
    ] {
        let directory = PathBuf::from(&home).join(relative);
        if directory.is_dir() {
            return Some(directory);
        }
    }
    None
}

/// Whether one of Strata's run configs describes this ProjectZ model row.
///
/// Strata keys its configs by the tag it derives from the build, which ProjectZ
/// does not compute (and would drift if Strata changed it). The model files'
/// own folder is the stable link: `own_gguf_dir`, or the paths in `args`.
fn config_matches_model(config: &serde_json::Value, model_path: &str) -> bool {
    let wanted = normalize_path(model_path);
    if let Some(own) = config.get("own_gguf_dir").and_then(|value| value.as_str()) {
        if normalize_path(own) == wanted {
            return true;
        }
    }
    config
        .get("args")
        .and_then(|args| args.as_array())
        .is_some_and(|items| {
            items.iter().filter_map(|item| item.as_str()).any(|item| {
                let item = normalize_path(item);
                item == wanted || item.starts_with(&format!("{wanted}/"))
            })
        })
}

/// A path in one spelling for comparison: slash separators, no trailing slash,
/// lower-case (Windows paths are case-insensitive; on Unix this only ever
/// makes a match slightly more willing, never wrong for the same row).
fn normalize_path(value: &str) -> String {
    value
        .trim()
        .trim_end_matches(['\\', '/'])
        .replace('\\', "/")
        .to_ascii_lowercase()
}

/// Reads one stream of launch output into the log ring and the progress row.
fn spawn_log_reader<R>(
    app: AppHandle,
    manager: Arc<StrataManager>,
    model_id: String,
    stream: &'static str,
    reader: R,
) where
    R: std::io::Read + Send + 'static,
{
    thread::spawn(move || {
        crate::ai::local::process::read_lines(reader, |line| match line {
            Ok(text) => {
                let entry = format!("[{stream}] {text}");
                if let Ok(mut process) = manager.process.lock() {
                    process.logs.push_back(entry.clone());
                    while process.logs.len() > MAX_LOG_LINES {
                        process.logs.pop_front();
                    }
                }
                let _ = app.emit(
                    "local-model-log",
                    serde_json::json!({"modelId": model_id, "line": entry, "backend": "strata"}),
                );
                if let Some(update) = progress::parse(&text) {
                    if let Ok(mut process) = manager.process.lock() {
                        process.progress = Some(update.clone());
                    }
                    emit_progress(&app, &model_id, &Some(update));
                }
            }
            Err(error) => {
                let _ = app.emit(
                    "local-model-log",
                    serde_json::json!({"modelId": model_id, "line": format!("[{stream}] Log read failed: {error}"), "backend": "strata"}),
                );
            }
        });
    });
}

fn emit_progress(app: &AppHandle, model_id: &str, update: &Option<progress::StageUpdate>) {
    if let Some(update) = update {
        let _ = app.emit(
            "strata-progress",
            serde_json::json!({
                "modelId": model_id,
                "stage": update.stage,
                "percent": update.percent,
                "detail": update.detail,
            }),
        );
    }
}

/// Waits until the port answers with an OpenAI model list.
async fn wait_until_serving(
    port: u16,
    model_id: String,
    child_id: u32,
    manager: Arc<StrataManager>,
    app: AppHandle,
) {
    let started = Instant::now();
    let mut exited_at: Option<Instant> = None;
    loop {
        if started.elapsed() > START_TIMEOUT {
            manager.confirm_failed(&model_id);
            let _ = app.emit(
                "local-model-event",
                serde_json::json!({"kind": "failed", "modelId": format!("strata:{model_id}"), "message": "Strata did not start serving in time. Check its log for the last step it reported.", "backend": "strata"}),
            );
            return;
        }
        let (still_loading, child_alive) = {
            let mut process = manager.process.lock().unwrap();
            let still_loading = process.loading_model_id.as_deref() == Some(model_id.as_str());
            let child_alive = process.child.as_mut().is_some_and(|child| {
                child.id() == child_id && child.try_wait().ok().flatten().is_none()
            });
            (still_loading, child_alive)
        };
        if !still_loading {
            // Cancelled, stopped, or replaced by a newer attempt.
            return;
        }
        if let Some(models) = probe_models(port).await {
            manager.confirm_loaded(&model_id, models.first().cloned());
            let _ = app.emit(
                "local-model-event",
                serde_json::json!({"kind": "loaded", "modelId": format!("strata:{model_id}"), "modelName": models.first(), "backend": "strata"}),
            );
            return;
        }
        if !child_alive {
            // `--no-tui` returns after the server serves, so an early exit is a
            // launch that gave up. Wait out the grace period anyway: a start that
            // finished in the last moment still counts.
            let exited = *exited_at.get_or_insert_with(Instant::now);
            if exited.elapsed() > EXIT_GRACE {
                manager.confirm_failed(&model_id);
                let _ = app.emit(
                    "local-model-event",
                    serde_json::json!({"kind": "failed", "modelId": format!("strata:{model_id}"), "message": "Strata exited without serving. Its log above says why.", "backend": "strata"}),
                );
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The model names a server on this port reports, or `None` if it is not one.
async fn probe_models(port: u16) -> Option<Vec<String>> {
    let client = probe_client();
    let response = client
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let value: serde_json::Value = response.json().await.ok()?;
    let models = value
        .get("data")?
        .as_array()?
        .iter()
        .filter_map(|entry| entry.get("id")?.as_str().map(str::to_string))
        .collect::<Vec<_>>();
    Some(models)
}

/// The client the readiness poll uses, built once.
///
/// A fresh client per poll would rebuild a connection pool and its TLS state
/// twice a second for the whole of a start. The short timeout is what keeps a
/// port that is listening but not serving from stalling the watcher.
fn probe_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_millis(900))
            .build()
            .unwrap_or_default()
    })
}

fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// One file inside a model folder, for the read-only tree.
#[derive(Debug, Clone, Serialize)]
pub struct ModelFile {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub is_dir: bool,
}

/// The files behind one model, one level deep.
///
/// One level is deliberate: Strata's shards sit in the model folder, and a
/// recursive walk of a 90 GB library to draw a tree would cost more than the
/// tree is worth. The cap keeps a folder with thousands of files from becoming
/// an IPC payload of its own.
pub fn model_files(model: &models::StrataModel) -> Vec<ModelFile> {
    const MAX_ENTRIES: usize = 200;
    let mut entries = Vec::new();
    let root = PathBuf::from(&model.path);
    if root.is_file() {
        entries.push(ModelFile {
            name: root
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("model")
                .to_string(),
            path: root.to_string_lossy().into_owned(),
            size_bytes: std::fs::metadata(&root).map(|meta| meta.len()).unwrap_or(0),
            is_dir: false,
        });
        return entries;
    }
    let Ok(read) = std::fs::read_dir(&root) else {
        return entries;
    };
    for entry in read.flatten().take(MAX_ENTRIES) {
        let path = entry.path();
        let metadata = entry.metadata().ok();
        let is_dir = metadata.as_ref().is_some_and(|meta| meta.is_dir());
        entries.push(ModelFile {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: path.to_string_lossy().into_owned(),
            size_bytes: if is_dir {
                0
            } else {
                metadata.as_ref().map(|meta| meta.len()).unwrap_or(0)
            },
            is_dir,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    entries
}
