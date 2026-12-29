//! One request: resolve the model, ask it, record what it cost.
//!
//! # Why this is short
//!
//! Everything it needs already exists. `resolve_selection` turns a stored selection
//! into a live endpoint; `LocalModelManager::load` starts a GGUF and `status()` says
//! when it is up; `stream_once_raw` sends the messages and returns the text. This
//! module's whole job is to put those three in the right order, with the two rules
//! the endpoint exists for:
//!
//! - **a key reaches only the models it names** -- enforced before anything is
//!   resolved, so an unlisted model is refused rather than looked up;
//! - **a local model is started only when the key allows it** -- and never
//!   otherwise, because loading one evicts whatever the user is chatting with.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::ai::remote::client::stream_once_raw;
use crate::ai::remote::tool_calls::ToolCall;
use crate::ai::remote::types::Endpoint;
use crate::ai::runtime::AiRuntime;
use crate::ai::types::ChatEvent;
use crate::database::api::NewApiUsage;
use crate::database::Database;

use super::auth::Refusal;
use super::models::Reachable;
use super::settings::ApiKey;

/// How long a local model may take to load before the request gives up.
///
/// Longer than a screen's own limit because an API caller is waiting on the answer
/// rather than reading a page that will be filled in later, and a cold 30B model on
/// a spinning disk is not unusual. Past this, the caller is better served by a clear
/// failure it can retry than by a connection that never resolves.
const LOCAL_LOAD_LIMIT: Duration = Duration::from_secs(300);

/// How often the loader's status is checked while waiting.
const LOCAL_LOAD_POLL: Duration = Duration::from_millis(400);

/// A model ready to be asked, and what to record about it.
pub struct Resolved {
    pub endpoint: Endpoint,
    /// The model string the endpoint is asked for. For a local model this is the
    /// server's alias rather than the GGUF's name -- see `loaded_endpoint`.
    pub model: String,
    /// What the usage row says the model was: the GGUF's own id, or the provider's
    /// model name.
    pub record_model_id: String,
    pub record_provider_id: String,
}

/// Turns a reachable model into something callable.
///
/// **A local model that is down is refused unless the key says it may start one.**
/// The grant is per key on purpose: loading a model replaces whatever is resident,
/// so a key held by an automation should not be able to evict the model a person is
/// talking to. The refusal names the grant, because "not running" and "you may not
/// start it" are different problems with different fixes.
pub async fn resolve(
    api: &super::Api,
    key: &ApiKey,
    reachable: &Reachable,
) -> Result<Resolved, Refusal> {
    let runtime = api.runtime();
    if reachable.local {
        let local_id = reachable
            .selection
            .get("localModelId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // **The model the key named, not whichever one happens to be resident.**
        // `loaded_endpoint()` answers with *a* local endpoint whenever anything is
        // loaded, so a request for a 4B model while a 30B one was up would have been
        // answered by the 30B and recorded as the 4B. The id has to match.
        if let Some(ready) = loaded_endpoint(runtime, &local_id) {
            return Ok(local_resolved(ready, local_id));
        }
        if !key.allow_local_start {
            return Err(Refusal::unavailable(format!(
                "The local model `{local_id}` is not running, and this API key may not start one. \
                 Turn on \"Allow to start local models\" for the key, or load the model in Settings."
            )));
        }
        ensure_local_loaded(api, &local_id).await?;
        let ready = loaded_endpoint(runtime, &local_id).ok_or_else(|| {
            Refusal::unavailable(format!(
                "The local model `{local_id}` finished loading but the server is not answering. \
                 Check the model in Settings → Local."
            ))
        })?;
        return Ok(local_resolved(ready, local_id));
    }

    let (endpoint, model) = runtime
        .resolve_selection(&reachable.selection)
        .map_err(|error| {
            // A provider that disappeared between the catalogue read and this call is
            // a factual refusal, not a server fault.
            Refusal::unavailable(format!("The model could not be resolved: {error}"))
        })?;
    let endpoint_id = endpoint.id.clone();
    Ok(Resolved {
        endpoint,
        record_model_id: model.clone(),
        record_provider_id: endpoint_id,
        model,
    })
}

/// The local endpoint, when *this* model is the one loaded.
///
/// The id is checked against the runtime's own `loaded_model_id` rather than
/// trusting `loaded_endpoint` alone: that helper answers with an endpoint whenever
/// any model is resident, so without this a request for one model could be answered
/// by another and recorded under the name it asked for.
fn loaded_endpoint(runtime: &AiRuntime, local_id: &str) -> Option<(Endpoint, String)> {
    let manager = runtime.local_models();
    if manager.status().loaded_model_id.as_deref() != Some(local_id) {
        return None;
    }
    manager.loaded_endpoint()
}

fn local_resolved((endpoint, model): (Endpoint, String), local_id: String) -> Resolved {
    Resolved {
        endpoint,
        model,
        record_model_id: local_id,
        // Empty, which is what a local reply already stores on `messages` --
        // the statistics page reads an empty provider as "this was local".
        record_provider_id: String::new(),
    }
}

/// Loads a local model and waits for it to answer.
///
/// `load` returns as soon as the process is spawned, so the only way to know it
/// worked is to watch `status()` until the id is loaded or the loader reports that
/// it stopped trying.
async fn ensure_local_loaded(api: &super::Api, id: &str) -> Result<(), Refusal> {
    let manager = api.runtime().local_models();
    manager
        .load(api.app().clone(), id.to_string())
        .map_err(|error| {
            Refusal::unavailable(format!("The local model `{id}` could not be started: {error}"))
        })?;

    let deadline = tokio::time::Instant::now() + LOCAL_LOAD_LIMIT;
    loop {
        let status = api.runtime().local_models().status();
        if status.loaded_model_id.as_deref() == Some(id) {
            return Ok(());
        }
        if status.loading_model_id.is_none() && status.loaded_model_id.is_none() {
            return Err(Refusal::unavailable(format!(
                "The local model `{id}` stopped loading. Check it in Settings → Local."
            )));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(Refusal::unavailable(format!(
                "The local model `{id}` did not finish loading within {} seconds.",
                LOCAL_LOAD_LIMIT.as_secs()
            )));
        }
        tokio::time::sleep(LOCAL_LOAD_POLL).await;
    }
}

/// Sends one request and returns the text, the calls the model made, and the
/// provider's figures.
///
/// The tools travel with the request because the caller offered them; the calls come
/// back to the caller, which is the only party that can run them.
pub async fn ask(
    resolved: &Resolved,
    messages: &[Value],
    tools: Option<&Value>,
    tool_choice: Option<&Value>,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    run_id: &str,
    cancelled: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(ChatEvent) + Send + Sync>,
) -> Result<(String, Vec<ToolCall>, Value), String> {
    stream_once_raw(
        &resolved.endpoint,
        &resolved.model,
        messages,
        tools,
        tool_choice,
        max_tokens,
        temperature,
        run_id,
        cancelled,
        on_event,
    )
    .await
}

/// Writes the row the statistics page reads.
///
/// Best-effort: the answer has already been produced, and a statistics write that
/// failed must not turn it into an error the caller sees. The failure is logged
/// instead, because a silent gap in the numbers is worse than a line in the log.
pub fn record(
    database: &Database,
    key_id: &str,
    requested: &str,
    resolved: &Resolved,
    metrics: &Value,
    streamed: bool,
    error: Option<String>,
) {
    let usage = NewApiUsage {
        key_id: key_id.to_string(),
        requested_model: requested.to_string(),
        model_id: resolved.record_model_id.clone(),
        provider_id: resolved.record_provider_id.clone(),
        prompt_tokens: metrics
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as i64,
        completion_tokens: metrics
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as i64,
        cached_tokens: metrics
            .get("cached_tokens")
            .and_then(Value::as_u64)
            .map(|value| value as i64),
        streamed,
        error,
    };
    if let Err(failure) = database.record_api_usage(&usage) {
        tracing::warn!(%failure, "an API request could not be recorded");
    }
}

/// A run id for a request, so the stream's events are attributable.
///
/// The events are only relayed as SSE, but `stream_once_raw` stamps every event with
/// an id, and a shared empty string would make two concurrent requests
/// indistinguishable in a log.
pub fn run_id() -> String {
    format!("api-{}", uuid::Uuid::new_v4())
}

/// Whether the caller has gone away.
///
/// The route holds this and flips it when the client disconnects, so a model
/// generating tokens for a closed connection stops instead of filling the GPU for
/// nobody.
pub fn cancellation() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// Stops a run.
pub fn cancel(flag: &Arc<AtomicBool>) {
    flag.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;

    fn resolved() -> Resolved {
        Resolved {
            endpoint: Endpoint {
                id: "openai".into(),
                name: "OpenAI".into(),
                base_url: "https://example.test/v1".into(),
                api_key: String::new(),
                models: vec!["gpt-5".into()],
                disabled_models: Vec::new(),
                enabled: true,
            },
            model: "gpt-5".into(),
            record_model_id: "gpt-5".into(),
            record_provider_id: "openai".into(),
        }
    }

    /// A recorded request stamps its key, which is the one fact this module's
    /// `record` is responsible for beyond the figures themselves.
    #[test]
    fn a_recorded_request_stamps_its_key() {
        let database = Database::open_in_memory();
        assert_eq!(database.api_key_last_used("k1").unwrap(), None);
        record(
            &database,
            "k1",
            "short-name",
            &resolved(),
            &serde_json::json!({ "prompt_tokens": 12, "completion_tokens": 8 }),
            false,
            None,
        );
        assert!(database.api_key_last_used("k1").unwrap().is_some());
    }

    /// A failed request is still recorded, because it still happened -- and a run of
    /// failures is exactly what a user wants to see on the page.
    #[test]
    fn a_failed_request_is_still_recorded() {
        let database = Database::open_in_memory();
        record(
            &database,
            "k1",
            "gpt-5",
            &resolved(),
            &serde_json::json!({}),
            true,
            Some("provider refused".into()),
        );
        assert!(database.api_key_last_used("k1").unwrap().is_some());
    }

    /// A cancellation is what the stream watches, so flipping it is the stop.
    #[test]
    fn a_cancellation_flag_is_flipped_by_cancel() {
        let flag = cancellation();
        assert!(!flag.load(Ordering::Relaxed));
        cancel(&flag);
        assert!(flag.load(Ordering::Relaxed));
    }
}
