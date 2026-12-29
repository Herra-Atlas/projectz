//! The models the Strata page knows about, and where they live on disk.
//!
//! Strata owns its own model library. This module stores *pointers* to folders
//! and files the user chose, plus what Strata itself said those files are.
//!
//! **The identification is Strata's, not ours.** Adding a path runs
//! `strata scan <path> --output json`, the same read-only command its own app
//! uses, and stores the `family` and `model` it reports. Launching then passes
//! `--family <family> --model <model> --model-path <path>` -- which is exactly
//! the combination that makes Strata use the files in place instead of
//! downloading a copy. Hardcoding a family list here would go stale the moment
//! Strata supports another model, and it would be a second opinion about what a
//! folder is.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where the list is stored, in the app's key/value settings.
const MODELS_KEY: &str = "strata.models";

/// The model selected for chat, when Strata is the runtime in use.
const SELECTED_KEY: &str = "strata.selected_model";

/// Prefix that marks a model id as Strata's rather than llama.cpp's.
pub const MODEL_PREFIX: &str = "strata:";

/// One folder or file the user added, as Strata identified it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrataModel {
    pub id: String,
    pub name: String,
    /// A nickname the user chose for this row. Shown everywhere the model is
    /// listed; `name` stays what Strata called the build, so a later scan can
    /// refresh that title without losing the chosen name.
    #[serde(default)]
    pub nickname: Option<String>,
    /// A folder of shards, or one `.gguf` / `.strata` file. Stored exactly as
    /// chosen: Strata is told to use it where it is, so nothing is moved.
    pub path: String,
    /// The family Strata reported for these files, e.g. `qwen4-35b-a3b`.
    #[serde(default)]
    pub family: Option<String>,
    /// The build Strata reported, e.g. `UD-IQ4_XS`.
    #[serde(default)]
    pub model: Option<String>,
    /// The title Strata showed for this build, when it gave one.
    #[serde(default)]
    pub title: Option<String>,
    /// `--custom-label`, used by Strata in its own lists and in the model name
    /// it reports. `None` lets Strata name the build itself.
    #[serde(default)]
    pub custom_label: Option<String>,
    /// Whether the path still exists, checked when the list is read.
    #[serde(default = "default_present")]
    pub present: bool,
}

fn default_present() -> bool {
    true
}

impl StrataModel {
    /// The id the rest of the app sees.
    pub fn prefixed_id(&self) -> String {
        format!("{MODEL_PREFIX}{}", self.id)
    }

    /// The label shown in the app: the user's nickname when one is set,
    /// otherwise the name Strata gave the build.
    pub fn display_name(&self) -> String {
        self.nickname
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&self.name)
            .to_string()
    }

    /// Re-checks the path and fills in the friendly name.
    ///
    /// The stored path is reduced from the Windows `\\?\` device form here as
    /// well as on write. Strata's engine joins paths itself, and with the
    /// extended prefix it builds `\\?\F:\models\mtp-rt/dense.txt` -- a forward
    /// slash that an extended-length path rejects, so the draft layer cannot be
    /// opened. A plain path is what its own app passes and what works.
    pub fn inspect(mut self) -> Self {
        self.path = normal_path(&self.path);
        let path = PathBuf::from(&self.path);
        self.present = path.exists();
        self.nickname = self
            .nickname
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if self.name.trim().is_empty() {
            self.name = display_name(&path);
        }
        self
    }
}

/// Reduces a Windows device path to the form a person and Strata both use.
///
/// `\\?\F:\…` becomes `F:\…`; `\\?\UNC\server\share` keeps its network form.
pub fn normal_path(value: &str) -> String {
    crate::ai::local::memory::normalise_windows_path(value)
        .to_string_lossy()
        .into_owned()
}

/// The settings key one model's launch options live under.
pub fn settings_key(model_id: &str) -> String {
    format!("strata.settings.{model_id}")
}

/// Whether an app-wide model id names Strata rather than llama.cpp.
pub fn is_strata_id(id: &str) -> bool {
    id.starts_with(MODEL_PREFIX)
}

/// The bare id behind a prefixed one.
pub fn bare_id(id: &str) -> &str {
    id.strip_prefix(MODEL_PREFIX).unwrap_or(id)
}

/// Every stored model, with its presence re-checked.
pub fn list(database: &crate::database::Database) -> Vec<StrataModel> {
    database
        .setting::<Vec<StrataModel>>(MODELS_KEY)
        .unwrap_or_default()
        .into_iter()
        .map(StrataModel::inspect)
        .collect()
}

/// Adds a folder or model file, one row per build Strata finds inside.
///
/// A folder can hold several builds; each becomes its own row, because that is
/// the choice the user actually makes in Strata's app. A path Strata cannot
/// identify is still added as a plain row, so a working folder is never refused
/// because the scan command changed.
pub fn add(
    database: &crate::database::Database,
    path: String,
) -> Result<Vec<StrataModel>, String> {
    let file_path = PathBuf::from(path.trim());
    if path.trim().is_empty() {
        return Err("Choose a model folder or file".to_string());
    }
    let metadata = std::fs::metadata(&file_path)
        .map_err(|error| format!("Cannot read that path: {error}"))?;
    if !metadata.is_dir() && !metadata.is_file() {
        return Err("That path is neither a folder nor a model file".to_string());
    }
    let canonical = std::fs::canonicalize(&file_path).unwrap_or(file_path);
    // **Plain, not `\\?\`.** Strata writes what it is given into its shared run
    // config, which its own app then reads. The device form breaks the MTP
    // sidecar path and persists the breakage outside this app.
    let stored = normal_path(&canonical.to_string_lossy());

    let builds = scan(&stored);
    let candidates = if builds.is_empty() {
        // Nothing recognised: keep the path, and leave the identification to
        // Strata at launch. Its own error names what it could not tell apart.
        vec![StrataModel {
            id: uuid::Uuid::new_v4().to_string(),
            name: display_name(&canonical),
            nickname: None,
            path: stored.clone(),
            family: None,
            model: None,
            title: None,
            custom_label: None,
            present: true,
        }]
    } else {
        builds
            .into_iter()
            .filter_map(|build| {
                let family = build.family?;
                let model = build.model?;
                let name = build
                    .title
                    .clone()
                    .unwrap_or_else(|| format!("{family} {model}"));
                Some(StrataModel {
                    id: uuid::Uuid::new_v4().to_string(),
                    name,
                    nickname: None,
                    path: stored.clone(),
                    family: Some(family),
                    model: Some(model),
                    title: build.title,
                    custom_label: None,
                    present: true,
                })
            })
            .collect()
    };

    let mut models = database
        .setting::<Vec<StrataModel>>(MODELS_KEY)
        .unwrap_or_default();
    let mut added = Vec::new();
    for candidate in candidates {
        let duplicate = models.iter().any(|model| {
            model.path == candidate.path
                && model.family == candidate.family
                && model.model == candidate.model
        });
        if duplicate {
            continue;
        }
        models.push(candidate.clone());
        added.push(candidate);
    }
    if added.is_empty() {
        return Err("That model is already in your Strata list".to_string());
    }
    database.set_setting(MODELS_KEY, &models)?;
    Ok(added)
}

/// What Strata's scan said about one build in the path.
#[derive(Default)]
struct ScannedBuild {
    family: Option<String>,
    model: Option<String>,
    title: Option<String>,
}

/// Asks Strata what the files are.
///
/// `--output json` is its documented machine-readable form, so this parses the
/// same answer its app draws instead of guessing from file names. A failed scan
/// is an empty list, never an error: the add still works, just without the
/// identification.
fn scan(path: &str) -> Vec<ScannedBuild> {
    let mut command = super::install::command();
    command
        .arg("scan")
        .arg(path)
        .arg("--output")
        .arg("json");
    crate::child::hide_console(&mut command);
    let Ok(output) = command.output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return Vec::new();
    };
    let Some(builds) = value.get("builds").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    builds
        .iter()
        .map(|build| ScannedBuild {
            family: build
                .get("family")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            model: build
                .get("model")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            title: build
                .get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
        })
        .collect()
}

/// Identifies rows saved before the scan existed.
///
/// An older build stored only the path, so launching passed `--model-path`
/// alone and Strata read the folder as raw files. This re-scans those rows once
/// and stores what Strata says, so an existing model needs no remove-and-add.
/// Rows that are already identified are left untouched, and a scan that finds
/// nothing keeps the row as it was.
pub fn identify(database: &crate::database::Database) -> Result<usize, String> {
    let rows = database
        .setting::<Vec<StrataModel>>(MODELS_KEY)
        .unwrap_or_default();
    let mut identified = Vec::new();
    let mut changed = 0usize;
    let mut path_changed = false;
    for mut row in rows {
        let normalised = normal_path(&row.path);
        if normalised != row.path {
            row.path = normalised;
            path_changed = true;
        }
        if row.family.is_some() && row.model.is_some() {
            identified.push(row);
            continue;
        }
        let builds = scan(&row.path);
        if builds.is_empty() {
            identified.push(row);
            continue;
        }
        let mut first = true;
        let mut replaced = false;
        for ScannedBuild {
            family,
            model,
            title,
        } in builds
        {
            let (Some(family), Some(model)) = (family, model) else {
                continue;
            };
            let name = title
                .clone()
                .unwrap_or_else(|| format!("{family} {model}"));
            let candidate = StrataModel {
                // The first build keeps the row's id, so its launch settings
                // survive; the rest are new rows and get their own defaults.
                id: if first {
                    row.id.clone()
                } else {
                    uuid::Uuid::new_v4().to_string()
                },
                name,
                nickname: if first { row.nickname.clone() } else { None },
                path: row.path.clone(),
                family: Some(family),
                model: Some(model),
                title,
                custom_label: row.custom_label.clone(),
                present: true,
            };
            first = false;
            replaced = true;
            let duplicate = identified.iter().any(|existing: &StrataModel| {
                existing.path == candidate.path
                    && existing.family == candidate.family
                    && existing.model == candidate.model
            });
            if !duplicate {
                identified.push(candidate);
                changed += 1;
            }
        }
        if !replaced {
            identified.push(row);
        }
    }
    if changed > 0 || path_changed {
        database.set_setting(MODELS_KEY, &identified)?;
    }
    Ok(changed)
}

/// Sets or clears one row's nickname. An empty value goes back to the name
/// Strata gave the build. The files on disk are never touched.
pub fn rename(
    database: &crate::database::Database,
    id: &str,
    nickname: Option<String>,
) -> Result<StrataModel, String> {
    let bare = bare_id(id);
    let mut models = database
        .setting::<Vec<StrataModel>>(MODELS_KEY)
        .unwrap_or_default();
    let cleaned = nickname
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(value) = cleaned.as_deref() {
        if value.chars().count() > 80 {
            return Err("Keep the nickname to 80 characters or fewer".to_string());
        }
    }
    let model = models
        .iter_mut()
        .find(|model| model.id == bare)
        .ok_or_else(|| "That Strata model is not in the list".to_string())?;
    model.nickname = cleaned;
    let updated = model.clone();
    database.set_setting(MODELS_KEY, &models)?;
    Ok(updated.inspect())
}

/// Removes a row. The files on disk are never touched.
pub fn remove(database: &crate::database::Database, id: &str) -> Result<(), String> {
    let bare = bare_id(id);
    let mut models = database
        .setting::<Vec<StrataModel>>(MODELS_KEY)
        .unwrap_or_default();
    let before = models.len();
    models.retain(|model| model.id != bare);
    if models.len() == before {
        return Err("That Strata model is not in the list".to_string());
    }
    database.set_setting(MODELS_KEY, &models)?;
    // The launch settings are keyed by model id and would otherwise outlive the
    // row, leaving a saved configuration for a model nobody can select.
    database.set_setting::<Option<serde_json::Value>>(&settings_key(bare), &None)?;
    if selected(database).as_deref() == Some(bare) {
        database.set_setting::<Option<String>>(SELECTED_KEY, &None)?;
    }
    Ok(())
}

/// The selected Strata model, bare id.
pub fn selected(database: &crate::database::Database) -> Option<String> {
    database
        .setting::<Option<String>>(SELECTED_KEY)
        .flatten()
        .filter(|id| !id.trim().is_empty())
}

/// Selects a model for chat.
pub fn select(database: &crate::database::Database, id: &str) -> Result<(), String> {
    let bare = bare_id(id);
    if !list(database).iter().any(|model| model.id == bare) {
        return Err("That Strata model is not in the list".to_string());
    }
    database.set_setting(SELECTED_KEY, &bare.to_string())
}

/// A label for a path, without touching the file.
fn display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Strata model")
        .trim_end_matches(".gguf")
        .trim_end_matches(".strata")
        .to_string()
}
