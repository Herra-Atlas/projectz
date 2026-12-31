use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use tauri::{AppHandle, Emitter};
use tracing::info;

use crate::ai::local::LocalModelManager;
use crate::ai::remote::client::stream_chat;
use crate::ai::remote::registry::EndpointRegistry;
use crate::ai::types::{ChatEvent, ChatRequest, ChatResult};

/// Output cap for a title request.
///
/// A title is a handful of words, so this is deliberately loose: it has to leave
/// a reasoning model room to finish thinking *and* still emit the answer. At 24,
/// and then 48, free reasoning models spent the whole budget before returning any
/// `content` at all, and the title silently stayed as the opening prompt. A title
/// is generated once per conversation, so the ceiling costs nothing measurable
/// while still bounding a model that ignores the task.
const TITLE_MAX_TOKENS: u32 = 256;

/// Tries allowed per title model before moving to the next one. A retry covers
/// a transient error or one unusable answer without giving the model up, while
/// a model that is consistently wrong still fails fast.
const TITLE_ATTEMPTS: u32 = 2;

/// How long to wait before each retry of a failed reply, in seconds.
///
/// The ladder is shared with every other request kind -- see
/// [`crate::ai::RETRY_DELAYS_SECONDS`] for why the numbers are these.
const RETRY_DELAYS_SECONDS: [u64; 4] = crate::ai::RETRY_DELAYS_SECONDS;

/// One sub-agent at work, as the panel needs to know it.
///
/// The same facts the start event carries, held so the panel can list an agent
/// that began before it was opened. Field names are camelCase for the frontend,
/// matching the session headers the panel already reads.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningSubAgent {
    pub id: String,
    pub label: String,
    pub session_id: Option<String>,
    pub prompt: String,
    pub model: String,
    pub provider: String,
    pub started_at: String,
}

#[derive(Clone)]
pub struct AiRuntime {
    endpoints: Arc<EndpointRegistry>,
    local_models: Arc<LocalModelManager>,
    /// The second local runtime. Its manager is separate because its program,
    /// flags and model library are; everything after the HTTP edge is shared.
    strata: Arc<crate::ai::local::strata::StrataManager>,
    database: Arc<crate::database::Database>,
    active_runs: Arc<Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>>,
    local_runs: Arc<Mutex<HashSet<String>>>,
    local_completions: Arc<Mutex<HashMap<String, String>>>,
    /// The sub-agents running right now, keyed by their run id.
    ///
    /// A run is only written to the database when it finishes, so a panel that
    /// read only storage would be blind to an agent already at work. Held in
    /// memory because that is exactly the window storage cannot cover: an entry
    /// is added when a sub-agent starts and removed when it ends, and a process
    /// that dies takes its stale entries with it.
    running_subagents: Arc<Mutex<HashMap<String, RunningSubAgent>>>,
    /// The permission gate for tool calls.
    ///
    /// Owned by the runtime rather than built per run because the answer to a
    /// prompt arrives as a separate command that has no reference to the run
    /// that asked. One gate means one place holds the outstanding prompts.
    approval: crate::ai::tools::ApprovalGate,
    /// The gate each run in flight decides at, keyed by its run id.
    ///
    /// Held so the composer can re-point a run that is already streaming. The
    /// selector is live during a reply, and a level picked there has to reach the
    /// run rather than wait for the next message -- otherwise the screen shows one
    /// level while the run uses another, and a terminal call runs under
    /// `auto_safe`, or a write call prompts under `full`. Removed when the run
    /// ends, so a finished run's id is never re-pointed by a late change.
    live_gates: Arc<Mutex<HashMap<String, crate::ai::tools::ApprovalGate>>>,
}

impl AiRuntime {
    pub fn new_with_database(
        engine_dir: PathBuf,
        database: Arc<crate::database::Database>,
    ) -> Self {
        Self {
            endpoints: Arc::new(EndpointRegistry::new(Arc::clone(&database))),
            local_models: Arc::new(
                LocalModelManager::new(Arc::clone(&database)).with_engine_dir(engine_dir),
            ),
            strata: Arc::new(crate::ai::local::strata::StrataManager::new(Arc::clone(
                &database,
            ))),
            database,
            active_runs: Arc::new(Mutex::new(HashMap::new())),
            local_runs: Arc::new(Mutex::new(HashSet::new())),
            local_completions: Arc::new(Mutex::new(HashMap::new())),
            running_subagents: Arc::new(Mutex::new(HashMap::new())),
            // Ask-first, and the setting is read per run so a user who switches
            // to Full does not have to restart the app.
            approval: crate::ai::tools::ApprovalGate::new(crate::ai::tools::PermissionMode::Ask),
            live_gates: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn database(&self) -> Arc<crate::database::Database> {
        Arc::clone(&self.database)
    }

    /// The gate for the current permission mode.
    ///
    /// Returns the runtime's own gate rather than a fresh one, re-pointed at the
    /// stored mode. The gate holds the map of outstanding prompts, so a second
    /// instance would have an empty map while the user's answer went to the first
    /// one: the run would park forever on a prompt nobody could reach, and the
    /// only way out would be cancelling the reply.
    fn approval_gate(
        &self,
        mode: crate::ai::tools::PermissionMode,
        access: crate::ai::tools::AccessSet,
        host_access: crate::ai::tools::AccessSet,
    ) -> crate::ai::tools::ApprovalGate {
        self.approval
            .with_mode(mode)
            .with_host_access(access, host_access)
    }

    /// Re-points the level a reply in flight decides at.
    ///
    /// Returns whether a run with that id was going. `false` is an ordinary
    /// outcome and not an error: the reply may have finished in the moment between
    /// the selector moving and this arriving, and the next send carries the level
    /// anyway. Only the gate for *this* run is touched, so another conversation's
    /// run is never affected -- see `ApprovalGate::set_mode`.
    pub fn set_run_permission(&self, run_id: &str, mode: crate::ai::tools::PermissionMode) -> bool {
        let gates = self.live_gates.lock().unwrap();
        match gates.get(run_id) {
            Some(gate) => {
                gate.set_mode(mode);
                true
            }
            None => false,
        }
    }

    /// Records the user's answer to a pending tool prompt.
    pub fn answer_approval(&self, approval_id: &str, allow: bool) -> bool {
        self.approval.answer(
            approval_id,
            if allow {
                crate::ai::tools::Approval::Allow
            } else {
                crate::ai::tools::Approval::Deny
            },
        )
    }

    /// Records the user's answer to a pending `ask_user` question.
    ///
    /// The reply is free text rather than a decision, which is why it goes to the
    /// gate's question map and not its approval one.
    pub fn answer_question(&self, question_id: &str, answer: String) -> bool {
        self.approval.answer_question(question_id, answer)
    }

    /// The sub-agents currently at work, for a panel that has just opened.
    ///
    /// Read from memory rather than storage because a run is not saved until it
    /// ends; this is the only place that knows about one still going.
    pub fn running_subagents(&self) -> Vec<RunningSubAgent> {
        self.running_subagents
            .lock()
            .map(|running| running.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Tracks sub-agent lifecycle from the event stream the runtime already emits.
    ///
    /// The start and finish of a run are learned from the same `subagent` events
    /// the panel listens for, rather than from a callback threaded through the
    /// tool: every event passes through this one place, so watching here keeps the
    /// registry and the UI reading the same facts instead of two accounts of them.
    fn observe_event(&self, event: &ChatEvent) {
        if event.kind != "subagent" {
            return;
        }
        let Some(metrics) = event.metrics.as_ref() else {
            return;
        };
        let Some(agent_id) = metrics.get("agent_id").and_then(serde_json::Value::as_str) else {
            return;
        };
        let text = |field: &str| {
            metrics
                .get(field)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let Ok(mut running) = self.running_subagents.lock() else {
            return;
        };
        if metrics.get("state").and_then(serde_json::Value::as_str) == Some("running") {
            running.insert(
                agent_id.to_string(),
                RunningSubAgent {
                    id: agent_id.to_string(),
                    label: text("label"),
                    session_id: metrics
                        .get("session_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    prompt: text("prompt"),
                    model: text("model"),
                    provider: text("provider"),
                    started_at: text("started_at"),
                },
            );
        } else {
            // An absent state counts as done, matching the done event's own shape,
            // so an entry can never linger for want of an explicit "done".
            running.remove(agent_id);
        }
    }

    /// Stops a run by setting its cancel flag.
    ///
    /// **A local run's server is left up on purpose.** Stopping a reply and
    /// unloading the model are two different wishes, and killing `llama-server`
    /// to halt one generation made "stop" mean "unload": the user lost a model
    /// they had waited to load and had to pay for it again on the next message.
    /// The loop notices the flag between reads and returns, which drops the
    /// response stream -- the closed stream is what ends the generation.
    pub fn cancel_chat(&self, run_id: &str) {
        // A sub-agent is not in this map: it is started from a tool call after the
        // parent's run was registered, and it has its own flag so stopping one
        // agent does not end its parent or its siblings. Its registry is asked
        // first, because an agent id can never collide with a run id.
        if crate::ai::subagent::cancel(run_id) {
            return;
        }
        if let Some(cancelled) = self.active_runs.lock().unwrap().get(run_id) {
            cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.local_completions.lock().unwrap().remove(run_id);
        self.local_runs.lock().unwrap().remove(run_id);
    }

    fn set_local_completion_id(&self, run_id: &str, completion_id: String) {
        if self.local_runs.lock().unwrap().contains(run_id) {
            self.local_completions
                .lock()
                .unwrap()
                .insert(run_id.to_string(), completion_id);
        }
    }

    pub async fn skip_local_reasoning(&self, run_id: &str) -> Result<(), String> {
        let completion_id = self
            .local_completions
            .lock()
            .unwrap()
            .get(run_id)
            .cloned()
            .ok_or_else(|| {
                "The local model has not started a controllable completion yet".to_string()
            })?;
        self.local_models.end_reasoning(&completion_id).await
    }

    pub fn endpoints(&self) -> &EndpointRegistry {
        &self.endpoints
    }

    /// Ask the configured title models to name a conversation, in order.
    ///
    /// `selections` is the persisted `app.preferences.sessionTitleModels` array:
    /// an ordered list where each entry is a remote `{endpointId, model}` pair
    /// or a `{localModelId}`. `prompt` is the user's opening message only, so
    /// this can run at send time without waiting for the assistant's reply. The
    /// first model that can answer wins, so a local model whose engine is not
    /// running falls through to the next entry instead of failing the request.
    /// If every entry fails, the last error is returned so the reason is still
    /// visible.
    ///
    /// Each model gets up to [`TITLE_ATTEMPTS`] tries. A model that errors, or
    /// answers with something unusable, is retried once before the next entry is
    /// tried; a transient failure or a bad sample should not cost the whole
    /// chain. The cap keeps a systematically unsuitable model from being retried
    /// forever.
    pub async fn generate_title(
        &self,
        selections: &[serde_json::Value],
        prompt: &str,
    ) -> Result<String, String> {
        if selections.is_empty() {
            return Err("No title model selected".to_string());
        }
        let mut last_error = "No title model selected".to_string();
        for selection in selections {
            let (endpoint, model) = match self.resolve_selection(selection) {
                Ok(resolved) => resolved,
                Err(error) => {
                    info!(?selection, %error, "title model unavailable, trying next");
                    last_error = error;
                    continue;
                }
            };
            let messages = [
                serde_json::json!({
                    "role": "system",
                    "content": crate::ai::prompts::title::system_prompt()
                }),
                serde_json::json!({
                    "role": "user",
                    "content": crate::ai::prompts::title::user_prompt(prompt)
                }),
            ];
            for attempt in 1..=TITLE_ATTEMPTS {
                // Let a reasoning model think on the first attempt; turn thinking
                // off for the retry. The usual failure here is a model that spent
                // the whole token budget deliberating and never emitted a title,
                // and asking the identical question again would fail identically.
                let thinking = if attempt == 1 {
                    crate::ai::remote::client::Thinking::Allow
                } else {
                    crate::ai::remote::client::Thinking::Suppress
                };
                match crate::ai::remote::client::complete_once_raw(
                    &endpoint,
                    &model,
                    &messages,
                    Some(TITLE_MAX_TOKENS),
                    thinking,
                )
                .await
                {
                    Ok((raw, usage, payload)) => {
                        match crate::ai::prompts::title::sanitize_title(&raw) {
                            Some(title) => return Ok(title),
                            None => {
                                // The model answered, but with nothing usable — an
                                // apology, a refusal, or a paragraph. One more try
                                // before giving up on this model.
                                last_error = "The model did not return a usable title".to_string();
                                // The answer itself, in the log: "unusable" alone
                                // cannot tell an empty completion from a one-word
                                // label from a paragraph, and each needs a different
                                // fix. `words` is the count the check rejected.
                                // `finish` and `body` are the second half of that
                                // question: `length` with an empty body means the
                                // budget was spent before any answer was returned,
                                // while a body naming a field we did not read is a
                                // parser gap -- and the two need opposite fixes.
                                info!(
                                    ?selection,
                                    attempt,
                                    words = raw.split_whitespace().count(),
                                    raw = %crate::ai::prompts::title::preview(&raw),
                                    finish = payload
                                        .pointer("/choices/0/finish_reason")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or("unknown"),
                                    completion_tokens = usage.completion_tokens.unwrap_or(0),
                                    body = %crate::ai::prompts::title::preview(&payload.to_string()),
                                    "unusable title output, retrying"
                                );
                            }
                        }
                    }
                    Err(error) => {
                        info!(?selection, attempt, %error, "title request failed");
                        last_error = error;
                    }
                }
            }
            info!(
                ?selection,
                "title model exhausted its attempts, trying next"
            );
        }
        Err(last_error)
    }

    /// The model a sub-agent should default to, from Settings.
    ///
    /// Read per run and resolved here rather than in the tool, because turning a
    /// stored selection into a live endpoint needs the model registry -- which the
    /// runtime has and a tool does not.
    ///
    /// A selection that no longer resolves is dropped rather than failing the run.
    /// A stale preference -- a provider deleted, an engine not running -- must not
    /// stop the agent doing everything else; the sub-agent simply falls back to
    /// its parent's model.
    fn subagent_default(&self) -> Option<(crate::ai::remote::types::Endpoint, String)> {
        let preferences: serde_json::Value = self.database.setting("app.preferences")?;
        let selection = preferences.get("subagentModel")?;
        if selection.is_null() {
            return None;
        }
        self.resolve_selection(selection).ok()
    }

    /// The model `read_file` shows an image to, from Settings.
    ///
    /// The same shape as [`Self::subagent_default`], for the same reason: the tool
    /// gets a live endpoint rather than a stored selection. `None` when the user
    /// has chosen no vision model, or when the one they chose no longer resolves.
    fn vision_default(&self) -> Option<(crate::ai::remote::types::Endpoint, String)> {
        let preferences: serde_json::Value = self.database.setting("app.preferences")?;
        let selection = preferences.get("visionModel")?;
        if selection.is_null() {
            return None;
        }
        self.resolve_selection(selection).ok()
    }

    /// How aggressively to compress old context, from Settings.
    ///
    /// A plain preference read rather than a resolved model, so it needs none of
    /// the registry work the two above do. `Compression::parse` carries its own
    /// defaults, and an unset record parses to them.
    fn compression(&self) -> crate::ai::compact::Compression {
        let stored: Option<serde_json::Value> = self.database.setting("app.preferences");
        stored
            .as_ref()
            .map_or_else(crate::ai::compact::Compression::default, |value| {
                crate::ai::compact::Compression::parse(Some(value))
            })
    }

    /// The run's ceilings, from the same record.
    ///
    /// Kept beside `compression` on the `app.preferences` read because the two
    /// travel together and a second `database.setting` call would double the
    /// reads every run pays for the same purpose. The bounds are the ones the
    /// frontend clamps against; these least-of checks are the backstop for a
    /// hand-edited record.
    fn limits(&self) -> crate::ai::types::RunLimits {
        let stored: Option<serde_json::Value> = self.database.setting("app.preferences");
        let stored = stored.as_ref();
        // Unknown or absent Main field values read as the defaults; a value that
        // is not a positive number does not lower the ceiling.
        let positive = |key: &str, fallback: usize| -> usize {
            stored
                .and_then(|value| value.get(key))
                .and_then(serde_json::Value::as_f64)
                .filter(|value| value.is_finite() && *value >= 1.0)
                .map_or(fallback, |value| value as usize)
        };
        // The parallel cap may genuinely be 0 -- that is "no ceiling" -- so a
        // missing value falls to the default and a stored 0 means uncapped.
        let non_negative = |fallback: usize| -> usize {
            stored
                .and_then(|value| value.get("subagentParallel"))
                .and_then(serde_json::Value::as_f64)
                .filter(|value| value.is_finite() && *value >= 0.0)
                .map_or(fallback, |value| value as usize)
        };
        let effort_from = |key: &str| -> Option<crate::ai::types::ReasoningEffort> {
            // "" reads as None, keeping whatever the model decides by default.
            stored
                .and_then(|value| value.get(key))
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(|value| crate::ai::types::ReasoningEffort(value.trim().to_string()))
        };
        crate::ai::types::RunLimits {
            rounds: positive("mainSteps", crate::ai::types::RunLimits::default().rounds),
            subagent_rounds: positive(
                "subagentSteps",
                crate::ai::types::RunLimits::default().subagent_rounds,
            ),
            subagent_parallel: non_negative(
                crate::ai::types::RunLimits::default().subagent_parallel,
            ),
            subagent_effort: effort_from("subagentReasoning"),
        }
    }

    /// The main model's context window override, if one is stored.
    ///
    /// `0` -- the default -- leaves every detected window alone: a provider
    /// figure the model itself reported is better information than a number in
    /// a setting. An override exists for the cases that number is wrong: a
    /// model the provider has capped, a GGUF whose header under-reports, a
    /// natively-run server whose context was sized differently.
    fn context_override(&self) -> Option<u64> {
        let stored: Option<serde_json::Value> = self.database.setting("app.preferences");
        stored
            .as_ref()
            .and_then(|value| value.get("mainContextWindow"))
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| value as u64)
    }

    /// Turn one persisted selection into a requestable endpoint and model.
    /// A local selection fails unless its engine is actually running.
    ///
    /// Shared by the features that store a model choice the same way -- the title
    /// chain, the sub-agent default, the vision model and the taste learner -- so
    /// a local selection is turned into a live endpoint in exactly one place. Two
    /// copies would be two answers to "which engine is this model on", which is
    /// the kind of second opinion that ends up disagreeing with the loader.
    ///
    /// **A caller that must not disturb a running model has to be stricter than
    /// this.** Resolving a local selection *loads* it, which evicts whatever model
    /// is up; taste refuses to do that and asks [`LocalModelManager`] directly.
    pub fn resolve_selection(
        &self,
        selection: &serde_json::Value,
    ) -> Result<(crate::ai::remote::types::Endpoint, String), String> {
        let local_model_id = selection
            .get("localModelId")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.trim().is_empty());
        if let Some(local_id) = local_model_id {
            // Two local runtimes share this selection shape, so the id prefix --
            // not a second preference field -- says which one a stored selection
            // means. That keeps the title chain, sub-agent default, vision model
            // and taste learner working without being told about Strata.
            if crate::ai::local::strata::models::is_strata_id(local_id) {
                if !self
                    .strata
                    .models()
                    .iter()
                    .any(|model| model.prefixed_id() == local_id)
                {
                    return Err("Strata model not found".to_string());
                }
                let loaded = self
                    .strata
                    .status()
                    .loaded_model_id
                    .as_deref()
                    .map(str::to_string);
                if loaded.as_deref() != Some(local_id) {
                    return Err("Strata model is not running".to_string());
                }
                return self
                    .strata
                    .loaded_endpoint()
                    .ok_or("Strata model is not running".to_string());
            }
            if !self
                .local_models
                .list()
                .iter()
                .any(|model| model.id == local_id)
            {
                return Err("Local model not found".to_string());
            }
            return self
                .local_models
                .loaded_endpoint()
                .ok_or("Local model is not running".to_string());
        }
        let endpoint_id = selection
            .get("endpointId")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .ok_or("No model selected")?;
        let endpoint = self
            .endpoints
            .get(endpoint_id)
            .ok_or("The selected provider no longer exists")?;
        let model = selection
            .get("model")
            .and_then(serde_json::Value::as_str)
            .filter(|model| !model.trim().is_empty())
            .map(str::to_string)
            .or_else(|| endpoint.models.first().cloned())
            .ok_or("The selected provider has no models")?;
        Ok((endpoint.clone(), model))
    }

    pub fn local_models(&self) -> Arc<LocalModelManager> {
        Arc::clone(&self.local_models)
    }

    /// The Strata runtime.
    ///
    /// Exposed beside `local_models` rather than behind a trait: the two
    /// managers have genuinely different CLIs and model libraries, and the one
    /// thing they share -- an OpenAI-compatible loopback endpoint -- is the
    /// `Endpoint` they both produce.
    pub fn strata(&self) -> Arc<crate::ai::local::strata::StrataManager> {
        Arc::clone(&self.strata)
    }

    /// The saved workspaces and the current selection.
    ///
    /// Read fresh each time rather than cached in the runtime, so a value written
    /// by the settings modal is visible to the header without the two having to
    /// agree on when to refresh.
    pub fn workspaces(&self) -> crate::database::workspaces::Workspaces {
        self.database
            .setting(crate::database::workspaces::WORKSPACES_KEY)
            .unwrap_or_default()
    }

    /// Points every tool at the workspace the user picked.
    ///
    /// **The setting and the process-global are written together here and
    /// nowhere else.** The tools read their root from a global, because a tool
    /// executor is a bare function pointer and cannot capture one, while the list
    /// of open workspaces is durable state. If the two were written separately
    /// they could disagree, and the failure would be silent: the picker showing
    /// one folder while every path resolved against another.
    ///
    /// A selection that cannot be applied -- a folder that has since been
    /// deleted, or one outside the root it was checked against -- leaves the
    /// current root in place and reports why, rather than silently widening what
    /// the tools may read.
    pub fn select_workspace(
        &self,
        path: &str,
    ) -> Result<crate::database::workspaces::Workspaces, String> {
        let mut workspaces = self.workspaces();
        workspaces.select(path)?;
        // Applied before the setting is written, so a rejected folder leaves no
        // trace of having been chosen.
        crate::ai::tools::workspace::set_root(std::path::Path::new(path))?;
        self.database
            .set_setting(crate::database::workspaces::WORKSPACES_KEY, &workspaces)?;
        Ok(workspaces)
    }

    /// Adds a folder to the top of the list and makes it the current root.
    pub fn open_workspace(
        &self,
        path: &str,
    ) -> Result<crate::database::workspaces::Workspaces, String> {
        let mut workspaces = self.workspaces();
        workspaces.add(path);
        crate::ai::tools::workspace::set_root(std::path::Path::new(path))?;
        self.database
            .set_setting(crate::database::workspaces::WORKSPACES_KEY, &workspaces)?;
        Ok(workspaces)
    }

    /// Drops a folder, moving the root if it was the chosen one.
    pub fn close_workspace(
        &self,
        path: &str,
    ) -> Result<crate::database::workspaces::Workspaces, String> {
        let mut workspaces = self.workspaces();
        let was_selected = workspaces.selected.as_deref() == Some(path);
        workspaces.remove(path);
        // Re-applied only when the root actually moves. Canonicalizing an
        // unchanged root would fail outright if that folder had since been
        // deleted, turning the removal of some *other* workspace into an error.
        if was_selected {
            match workspaces.selected.clone() {
                Some(selected) => {
                    crate::ai::tools::workspace::set_root(std::path::Path::new(&selected))?;
                }
                // The last folder was closed, so the tools have nowhere left to
                // work. Cleared rather than left pointing at a folder the user
                // just removed, and rather than defaulted to somewhere else.
                None => crate::ai::tools::workspace::clear_root(),
            }
        }
        self.database
            .set_setting(crate::database::workspaces::WORKSPACES_KEY, &workspaces)?;
        Ok(workspaces)
    }

    /// Restores the stored root at startup.
    ///
    /// Called once from `setup`. A stored selection that no longer resolves --
    /// an external drive that is not mounted, a folder the user deleted -- is
    /// logged and skipped rather than treated as a startup failure, because an
    /// unusable workspace should leave a working app with the tools refusing
    /// rather than no app at all.
    pub fn restore_workspace(&self) {
        let workspaces = self.workspaces();
        let Some(selected) = workspaces.selected.as_deref() else {
            // Nothing chosen, and nothing is assumed. The tools refuse until the
            // user opens a folder, which is the honest outcome.
            return;
        };
        if let Err(error) = crate::ai::tools::workspace::set_root(std::path::Path::new(selected)) {
            info!(%error, %selected, "stored workspace is unusable; no workspace will be active");
        }
    }

    pub async fn run_chat(&self, app: &AppHandle, request: ChatRequest) -> ChatResult {
        // The tool caps, published for this run from the same preference record
        // the settings page writes. Installation-wide, so every run in the
        // process agrees; a sub-agent inherits it because it shares the process.
        let stored = self.database.setting("app.preferences");
        crate::ai::tools::set_limits(crate::ai::tools::ToolLimits::parse(stored.as_ref()));
        let run_id = request.run_id.clone();
        let session_id = request.session_id.clone();
        let mut seq = 0u64;
        let mut emit = |kind: &str, text: Option<String>| {
            seq += 1;
            // A failure carries its reason in both fields: the chat transcript
            // reads `text`, while event consumers that key on `error` get the
            // same real reason instead of an empty failure.
            let error = if kind == "failed" { text.clone() } else { None };
            let ev = ChatEvent {
                run_id: run_id.clone(),
                session_id: session_id.clone(),
                sequence: seq,
                kind: kind.to_string(),
                text,
                error,
                metrics: None,
            };
            let _ = app.emit("ai-event", &ev);
        };

        let is_local = request.local_model;
        // Strata first: if it is serving, that is the local model the user chose.
        // The load commands keep only one local runtime loaded, so this cannot be
        // ambiguous in practice, and a request carries no runtime field.
        let strata_loaded = if is_local {
            self.strata.loaded_endpoint()
        } else {
            None
        };
        let is_strata = strata_loaded.is_some();
        let endpoint = if is_local {
            let err = "Load a local model before starting a chat".to_string();
            match strata_loaded.or_else(|| self.local_models.loaded_endpoint()) {
                Some((endpoint, _)) => endpoint,
                None => {
                    emit("failed", Some(err.clone()));
                    return ChatResult {
                        run_id,
                        content: String::new(),
                        error: Some(err),
                    };
                }
            }
        } else {
            match &request.endpoint_id {
                Some(id) => match self.endpoints.get(id) {
                    Some(ep) => ep,
                    None => {
                        let err = format!("Endpoint '{}' not found", id);
                        emit("failed", Some(err.clone()));
                        return ChatResult {
                            run_id,
                            content: String::new(),
                            error: Some(err),
                        };
                    }
                },
                None => {
                    let err = "No endpoint selected".to_string();
                    emit("failed", Some(err.clone()));
                    return ChatResult {
                        run_id,
                        content: String::new(),
                        error: Some(err),
                    };
                }
            }
        };

        let model = if is_strata {
            // Strata names the model it serves; the composer sends the llama.cpp
            // alias ("projectz-local") for every local model, and that alias is
            // not a name this server knows.
            endpoint
                .models
                .first()
                .cloned()
                .or_else(|| request.model.clone())
                .unwrap_or_default()
        } else {
            request
                .model
                .clone()
                .unwrap_or_else(|| endpoint.models.first().cloned().unwrap_or_default())
        };

        if model.is_empty() {
            emit("failed", Some("No model selected".to_string()));
            return ChatResult {
                run_id,
                content: String::new(),
                error: Some("No model selected".to_string()),
            };
        }

        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled_state = Arc::clone(&cancelled);
        self.active_runs
            .lock()
            .unwrap()
            .insert(run_id.clone(), Arc::clone(&cancelled));
        // The gate this run decides at, built here rather than at the call so it can
        // be held for the run's life: a level chosen in the composer while the reply
        // streams is re-pointed onto this gate (`ai_set_run_permission`), so the
        // level on screen is the level the run is using.
        // The host's switches are the outer ceiling for every run, whether it came
        // from the composer, a job or a phone. Intersected here rather than inside
        // each caller, so a new door cannot forget it.
        let host_access = crate::ai::tools::host::load(self.database.as_ref());
        let gate = self.approval_gate(
            request.permission,
            request.access.unwrap_or_default().within(host_access),
            host_access,
        );
        self.live_gates
            .lock()
            .unwrap()
            .insert(run_id.clone(), gate.clone());
        if is_local && !is_strata {
            self.local_runs.lock().unwrap().insert(run_id.clone());
        }
        emit("status", Some("thinking".to_string()));

        let run_id_clone = run_id.clone();
        let session_id_clone = session_id.clone();
        // Resolved once here rather than inside a tool, because turning the stored
        // selection into a live endpoint needs the model registry, which the tool
        // does not have.
        let subagent_default = self.subagent_default();
        // Resolved here too, for the same reason: the vision choice becomes a live
        // endpoint before it reaches the tool that reads an image.
        let vision_default = self.vision_default();
        // The stored knob pack and ceilings, read from the one record the run
        // amends nothing of.
        let compression = self.compression();
        let limits = self.limits();
        let local_context_window = if is_strata {
            self.strata.context_window()
        } else {
            self.local_models.context_window()
        };
        let detected_window = if is_local {
            local_context_window
        } else {
            self.database
                .model_capabilities(&endpoint.id, &model)
                .ok()
                .and_then(|capabilities| capabilities.context_length)
                .and_then(|context| u64::try_from(context).ok())
        };
        // The override wins when it is set: "does not care about the detected
        // value" is the whole reason the field exists, including the case where
        // nothing was detected at all.
        let context_window = match self.context_override() {
            Some(override_window) => Some(override_window),
            None => detected_window,
        };
        // The context the last reply *started* from, not the one it finished on:
        // its own tool rounds sent results that are never stored, so the final
        // round is a larger request than this turn will make. Compacting on that
        // figure trimmed a conversation that had not grown -- and every trim is a
        // prompt-cache miss for every token after the first rewritten byte.
        let previous_context_tokens = session_id
            .as_deref()
            .and_then(|id| {
                self.database
                    .last_context_tokens(id, &endpoint.id, &model)
                    .ok()
            })
            .flatten();
        // Shareable rather than `FnMut` so several sub-agents launched from this
        // run can each report through the one event path the frontend listens on.
        let emitter = self.clone();
        let app_handle = app.clone();
        let event_run_id = run_id_clone.clone();
        let event_session_id = session_id_clone.clone();
        // What this attempt produced, so a failed one can be retried only when it
        // changed nothing. Reset before each attempt.
        let produced = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tool_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let produced_counter = Arc::clone(&produced);
        let tool_counter = Arc::clone(&tool_calls);
        let on_event: Arc<dyn Fn(ChatEvent) + Send + Sync> = Arc::new(move |ev| {
            match ev.kind.as_str() {
                "delta" => {
                    produced_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                "tool_call" => {
                    tool_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                _ => {}
            }
            if is_local && !is_strata && ev.kind == "completion_id" {
                if let Some(completion_id) = ev.text.clone() {
                    emitter.set_local_completion_id(&event_run_id, completion_id);
                }
            }
            // Tracked before the event is handed out, so the registry and the
            // panel see the same start and the same finish.
            emitter.observe_event(&ev);
            let event = ChatEvent {
                session_id: event_session_id.clone(),
                ..ev
            };
            let _ = app_handle.emit("ai-event", &event);
        });
        let search_app = app.clone();
        let search_run_id = run_id_clone.clone();
        let search_session_id = session_id_clone.clone();
        let on_search: Arc<dyn Fn(crate::websearch::WebSearchOutput) + Send + Sync> = Arc::new(
            move |search| {
                let _ = search_app.emit("ai-event", serde_json::json!({ "run_id": search_run_id, "session_id": search_session_id, "kind": "web_search", "search": search }));
            },
        );
        // The ladder in `RETRY_DELAYS_SECONDS`, applied here rather than in each
        // caller: one implementation covers a reply, a job, a message from a phone
        // and a taste pass, and the same event drives the composer's countdown and
        // the "Worked for" row everywhere.
        let mut retries = 0usize;
        let result = loop {
            produced.store(0, std::sync::atomic::Ordering::Relaxed);
            tool_calls.store(0, std::sync::atomic::Ordering::Relaxed);
            let attempt = stream_chat(
                &endpoint,
                &model,
                &request.messages,
                &request.attachments,
                request.additional_instructions.as_deref(),
                request.suppress_general_instructions,
                request.delivery.clone(),
                request.reasoning.clone(),
                request.web_search_enabled,
                request.mode,
                // The llama.cpp fork's reasoning-control extension. False for
                // Strata: it has no `/control` route, and the `stop` token that
                // rides on the same switch is the fork's voice marker.
                is_local && !is_strata,
                &run_id_clone,
                session_id.as_deref(),
                Some(&self.database),
                gate.clone(),
                Arc::clone(&cancelled),
                subagent_default.clone(),
                vision_default.clone(),
                compression,
                limits.clone(),
                context_window,
                local_context_window,
                previous_context_tokens,
                // The top-level run may delegate; a sub-agent's own run passes false.
                true,
                Arc::clone(&on_event),
                Arc::clone(&on_search),
            )
            .await;
            match attempt {
                Err(reason) => {
                    let Some((next, delay)) = retry_step(
                        &reason,
                        retries,
                        produced.load(std::sync::atomic::Ordering::Relaxed),
                        tool_calls.load(std::sync::atomic::Ordering::Relaxed),
                    ) else {
                        break Err(reason);
                    };
                    retries = next;
                    tracing::info!(run_id = %run_id, attempt = retries, delay, %reason, "retrying a reply that changed nothing");
                    on_event(ChatEvent {
                        run_id: run_id_clone.clone(),
                        session_id: None,
                        sequence: 0,
                        kind: "retrying".to_string(),
                        text: Some(reason.clone()),
                        error: None,
                        metrics: Some(serde_json::json!({
                            "attempt": retries,
                            "attempts": RETRY_DELAYS_SECONDS.len(),
                            "delay_seconds": delay,
                            "error": reason,
                        })),
                    });
                    if wait_before_retry(delay, &cancelled).await {
                        break Err(crate::ai::STOPPED.to_string());
                    }
                }
                other => break other,
            }
        };
        self.active_runs.lock().unwrap().remove(&run_id);
        // Dropped with the run, so a late level change finds nothing to re-point
        // rather than reaching a gate no run is using any more.
        self.live_gates.lock().unwrap().remove(&run_id);
        self.local_runs.lock().unwrap().remove(&run_id);
        let result = if cancelled_state.load(std::sync::atomic::Ordering::Relaxed) {
            Err(crate::ai::STOPPED.to_string())
        } else {
            result
        };

        match result {
            Ok((content, metrics)) => {
                let event = ChatEvent {
                    run_id: run_id.clone(),
                    session_id: session_id.clone(),
                    sequence: 0,
                    kind: "completed".to_string(),
                    text: Some(content.clone()),
                    error: None,
                    metrics: Some(metrics),
                };
                let _ = app.emit("ai-event", &event);
                info!(run_id, len = content.len(), "chat completed");
                ChatResult {
                    run_id,
                    content,
                    error: None,
                }
            }
            Err(err) => {
                // A stop is the user ending the reply, not a failure. Reported as
                // `completed` with no content so the frontend clears its running
                // state without showing "Request failed: Stopped", and without
                // appending an empty assistant message to the transcript.
                if err == crate::ai::STOPPED {
                    let _ = app.emit(
                        "ai-event",
                        ChatEvent {
                            run_id: run_id.clone(),
                            session_id: session_id.clone(),
                            sequence: 0,
                            kind: "stopped".to_string(),
                            text: Some(String::new()),
                            error: None,
                            metrics: None,
                        },
                    );
                    info!(run_id, "chat stopped");
                    return ChatResult {
                        run_id,
                        content: String::new(),
                        error: None,
                    };
                }
                // The frontend's own error bubble covers the conversation on
                // screen; a background failure reaches the user through the
                // chat view's failure sound, which is the only alert this app
                // raises now.
                emit("failed", Some(err.clone()));
                ChatResult {
                    run_id,
                    content: String::new(),
                    error: Some(err),
                }
            }
        }
    }
}

/// Whether a failed attempt may be retried, and after how long.
///
/// `None` means the failure is final. The rule is the one in
/// [`crate::ai::RETRY_DELAYS_SECONDS`]: only work that changed nothing may be
/// re-sent, because a reply that streamed a token or ran a tool has already made
/// a change a replay would duplicate. A stop is never a failure to retry.
///
/// Shared with a sub-agent's own run, which calls `stream_chat` directly and so
/// gets no ladder unless it applies this itself. One decision means the two can
/// never drift about what "changed nothing" means.
pub(crate) fn retry_step(
    reason: &str,
    retries: usize,
    produced: usize,
    tool_calls: usize,
) -> Option<(usize, u64)> {
    let delays = crate::ai::RETRY_DELAYS_SECONDS;
    // Provider rejections already went through their own retry ladder (and a
    // 4xx is permanent). Replaying a context-size overflow three more times only
    // delays the real error the user needs to see.
    let provider_rejection =
        reason.starts_with("HTTP ") || reason.starts_with("Provider error: ");
    (reason != crate::ai::STOPPED
        && !provider_rejection
        && retries < delays.len()
        && produced == 0
        && tool_calls == 0)
        .then(|| (retries + 1, delays[retries]))
}

/// Waits before a retry, waking early if the run was stopped.
///
/// Polled in short slices rather than one long sleep, so pressing Stop during a
/// seven-second wait ends the reply at once instead of parking it first.
///
/// `pub(crate)` because a sub-agent applies the same ladder to its own run; the
/// wait and its stop check are one behaviour, and a second implementation would
/// be a second place for it to drift.
pub(crate) async fn wait_before_retry(
    seconds: u64,
    cancelled: &Arc<std::sync::atomic::AtomicBool>,
) -> bool {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(seconds);
    loop {
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            return true;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return false;
        }
        tokio::time::sleep((deadline - now).min(std::time::Duration::from_millis(200))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ladder's decision, on its own. Only an attempt that changed nothing is
    /// offered another try: a streamed token or a tool call is work a replay would
    /// duplicate, and a stop is the user ending the run rather than a failure.
    #[test]
    fn a_retry_is_offered_only_after_an_attempt_that_changed_nothing() {
        assert_eq!(
            retry_step("boom", 0, 0, 0),
            Some((1, RETRY_DELAYS_SECONDS[0]))
        );
        assert_eq!(
            retry_step("boom", 1, 0, 0),
            Some((2, RETRY_DELAYS_SECONDS[1]))
        );
        assert_eq!(retry_step("boom", 0, 1, 0), None, "the answer had begun");
        assert_eq!(retry_step("boom", 0, 0, 1), None, "a tool had run");
        assert_eq!(retry_step(crate::ai::STOPPED, 0, 0, 0), None);
        // A provider rejection is final here; it was already retried (or is
        // permanent, like a context overflow).
        assert_eq!(retry_step("HTTP 400 Bad Request: context overflow", 0, 0, 0), None);
        assert_eq!(retry_step("Provider error: context overflow", 0, 0, 0), None);
        // The ladder ends after its last delay rather than spinning.
        assert_eq!(retry_step("boom", RETRY_DELAYS_SECONDS.len(), 0, 0), None);
    }

    /// Runtime backed by a throwaway database, with no local model loaded.
    /// `label` keeps each test on its own file so they can run in parallel.
    fn runtime_without_local_engine(label: &str) -> AiRuntime {
        let database = std::sync::Arc::new(
            crate::database::Database::open(std::env::temp_dir().join(format!(
                "projectz-title-test-{}-{label}.sqlite3",
                std::process::id()
            )))
            .expect("test database"),
        );
        database.initialize().expect("migrate test database");
        AiRuntime::new_with_database(std::env::temp_dir(), database)
    }

    /// A model that cannot be resolved is skipped without consuming an attempt,
    /// so an offline local engine does not cost the chain a retry budget.
    #[tokio::test]
    async fn an_unresolvable_model_does_not_consume_a_retry() {
        let runtime = runtime_without_local_engine("unresolvable");
        let selections = vec![serde_json::json!({"localModelId": "missing-local"})];
        let error = runtime
            .generate_title(&selections, "How do I center a div?")
            .await
            .expect_err("no model is available");
        // The reported reason is the resolution failure, not an exhausted
        // request, which is what a spent attempt would have produced.
        assert_eq!(error, "Local model not found");
    }

    /// Every model failing surfaces the last real error rather than a generic
    /// message, so a provider rejection stays visible in the notification.
    #[tokio::test]
    async fn all_failures_report_the_reason_they_failed() {
        let runtime = runtime_without_local_engine("all-fail");
        let selections = vec![serde_json::json!({"endpointId": "nope", "model": "x"})];
        let error = runtime
            .generate_title(&selections, "How do I center a div?")
            .await
            .expect_err("provider is unknown");
        assert!(!error.is_empty());
    }

    #[tokio::test]
    async fn rejects_an_empty_model_list() {
        let runtime = runtime_without_local_engine("empty");
        let error = runtime
            .generate_title(&[], "How do I center a div?")
            .await
            .expect_err("empty list should fail");
        assert_eq!(error, "No title model selected");
    }

    #[tokio::test]
    async fn skips_an_offline_local_model_and_reports_the_real_reason() {
        let runtime = runtime_without_local_engine("offline-local");
        // No local engine is running, so the first choice cannot be resolved and
        // the failure surfaces instead of silently titling with another model.
        let selections = vec![
            serde_json::json!({"localModelId": "missing-local"}),
            serde_json::json!({"endpointId": "missing-provider", "model": "gpt-4o-mini"}),
        ];
        let error = runtime
            .generate_title(&selections, "How do I center a div?")
            .await
            .expect_err("all choices unavailable");
        assert_eq!(error, "The selected provider no longer exists");
    }

    #[tokio::test]
    async fn skips_blank_entries_in_the_chain() {
        let runtime = runtime_without_local_engine("blank-entries");
        let selections = vec![
            serde_json::json!({}),
            serde_json::json!({"localModelId": ""}),
            serde_json::json!({"endpointId": "nope"}),
        ];
        let error = runtime
            .generate_title(&selections, "How do I center a div?")
            .await
            .expect_err("all choices unavailable");
        assert_eq!(error, "The selected provider no longer exists");
    }

    /// The running registry follows a sub-agent from start to finish, which is
    /// what lets a panel opened mid-run list an agent already at work.
    #[test]
    fn the_running_registry_follows_a_sub_agent_from_start_to_finish() {
        let runtime = runtime_without_local_engine("running-subagents");
        let lifecycle = |state: &str| crate::ai::types::ChatEvent {
            run_id: "agent-1".into(),
            session_id: None,
            sequence: 0,
            kind: "subagent".into(),
            text: Some("car research".into()),
            error: None,
            metrics: Some(serde_json::json!({
                "agent_id": "agent-1",
                "label": "car research",
                "session_id": "chat-1",
                "state": state,
                "prompt": "Find every car",
                "model": "gpt",
                "provider": "provider-1",
                "started_at": "2026-01-01T00:00:00Z",
            })),
        };

        runtime.observe_event(&lifecycle("running"));
        let running = runtime.running_subagents();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].id, "agent-1");
        assert_eq!(running[0].label, "car research");
        assert_eq!(running[0].session_id.as_deref(), Some("chat-1"));
        assert_eq!(running[0].prompt, "Find every car");

        // Any other event on the wire is ignored rather than misread as a
        // lifecycle one the registry should act on.
        runtime.observe_event(&crate::ai::types::ChatEvent {
            run_id: "agent-1".into(),
            session_id: None,
            sequence: 1,
            kind: "delta".into(),
            text: Some("hello".into()),
            error: None,
            metrics: None,
        });
        assert_eq!(runtime.running_subagents().len(), 1);

        runtime.observe_event(&lifecycle("done"));
        assert!(runtime.running_subagents().is_empty());
    }
}
