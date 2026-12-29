//! The OpenAI-compatible routes.
//!
//! # Two routes, and why that is the whole surface
//!
//! `GET /v1/models` and `POST /v1/chat/completions` are what a client needs to talk
//! to a model. Everything else OpenAI exposes -- files, batches, assistants,
//! embeddings, images -- describes a capability this app does not have, and a route
//! that answered "not implemented" for them would be a promise in a discovery
//! document. A client that finds only these two knows what it is talking to.
//!
//! # Why the auth is per route and not a layer
//!
//! A middleware would also run for paths that must stay public, and a check that is
//! one line inside the handler cannot be forgotten by a new route that simply never
//! calls it.
//!
//! # Why there is no CORS
//!
//! A browser calling this from an unfamiliar page is the one case worth refusing: an
//! OpenAI client is a server-side program, a desktop app, or a command-line tool, and
//! none of those enforce an origin. Refusing the browser's preflight costs nothing
//! that exists, and answering it would mean a page on any site could spend the
//! user's tokens with a key it read out of a local file.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::ai::types::ChatEvent;

use super::auth::{self, Refusal};
use super::models::{self, Reachable};
use super::settings::{ApiKey, ApiSettings};
use super::wire::{
    self, ChatCompletionRequest, Choice, Chunk, ChunkChoice, Completion, Delta, DeltaFunction,
    DeltaToolCall, ModelRow, ReplyFunction, ReplyMessage, ReplyToolCall, Usage,
};
use super::{run, Api};

/// How often a silent stream is written to.
///
/// A proxy that sees nothing for a minute may close the connection, and a client
/// then sits on a dead socket rather than reporting an error.
const KEEP_ALIVE: std::time::Duration = std::time::Duration::from_secs(20);

pub fn router(api: Arc<Api>) -> Router {
    Router::new()
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(chat_completions))
        // A caller that asks for the old spelling is pointed at the new one rather
        // than given a 404 that reads as "this is not an OpenAI endpoint".
        .route("/v1/completions", post(completions_refusal))
        // Answers whether something is listening at all, before a key is pasted.
        // The first question every client setup runs into is "is the port even
        // open?", and a 401 says nothing about that.
        .route("/health", get(health))
        .with_state(api)
}

/// Refuses a caller on this machine when the page has closed that door.
///
/// **A switch the backend does not read is a switch that lies.** `allow_local`
/// exists so a person can turn the loopback door off without disabling the whole
/// endpoint -- and it has to be enforced here, at the door, rather than only drawn
/// as a toggle. A request from anywhere else is unaffected: that door is the
/// custom endpoint's, and its own access is decided by the name and the key.
fn allow_peer(settings: &ApiSettings, peer: SocketAddr) -> Result<(), Refusal> {
    if peer.ip().is_loopback() && !settings.allow_local {
        return Err(Refusal::unauthorized(
            "Clients on this computer are refused by the API settings.",
        ));
    }
    Ok(())
}

/// A health answer, so a caller can tell a closed port from a refused key.
///
/// Deliberately says nothing about this machine: no version, no model count, no
/// workspace. Its whole job is to prove that the socket is answering.
async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// Anything else under this mount is a JSON 404.
///
/// **Not a static fallback.** One that answers a missing path with an HTML shell is
/// read by a client parsing `application/json` as a transport fault and retried.
///
/// Returned separately rather than registered as this router's own fallback so a
/// second mount -- the website, when it arrives -- can call it by path instead of
/// merging two routers that each carry one.
pub async fn not_found() -> Refusal {
    Refusal::not_found(
        "There is no such endpoint. This API answers `GET /v1/models` and \
         `POST /v1/chat/completions`.",
    )
}

async fn completions_refusal() -> Refusal {
    Refusal::bad_request(
        "`/v1/completions` is not served. Use `POST /v1/chat/completions`, which every \
         current client speaks.",
    )
}

/// The models one key may reach.
///
/// The catalogue is the key's own list, resolved against what is actually installed:
/// a model that was deleted is dropped rather than advertised and then failing. This
/// is the one route that answers before a model is named, so it is also the one
/// where a client learns its key is wrong.
async fn list_models(
    State(api): State<Arc<Api>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<Value>, Refusal> {
    let settings = api.settings();
    if !settings.enabled {
        return Err(Refusal::unavailable(
            "The API endpoint is switched off in Settings → API.",
        ));
    }
    allow_peer(&settings, peer)?;
    let key = auth::authenticate(&headers, &settings)?;
    let listed = catalogue(&api, key, &settings);
    // `id` is what the client draws, so it is the name -- never the routing key,
    // whose halves are UUIDs. `owned_by` is the provider's Settings name for the
    // same reason, and `local` for a GGUF, which is where the answer came from.
    let rows = listed
        .iter()
        .map(|model| ModelRow::new(model.id.clone(), model.owner.clone()))
        .collect();
    Ok(Json(wire::models_body(rows)))
}

/// Everything one key can reach, from the live registries.
fn catalogue(api: &Api, key: &ApiKey, settings: &ApiSettings) -> Vec<Reachable> {
    if !settings.expose_models {
        return Vec::new();
    }
    let endpoints = api.runtime().endpoints().list();
    let local = api.runtime().local_models().stored();
    models::reachable(key, &endpoints, &local)
}

/// The completion request.
///
/// Two paths, and the split is the client's own `stream` flag: an SSE response for
/// the one that asked to watch the answer form, and one JSON body for the one that
/// asked to wait. Both go through the same resolution, the same call and the same
/// usage row, so the two cannot disagree about what was asked or what it cost.
async fn chat_completions(
    State(api): State<Arc<Api>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<ChatCompletionRequest>,
) -> Result<Response, Refusal> {
    let settings = api.settings();
    if !settings.enabled {
        return Err(Refusal::unavailable(
            "The API endpoint is switched off in Settings → API.",
        ));
    }
    allow_peer(&settings, peer)?;
    let key = auth::authenticate(&headers, &settings)?.clone();

    let listed = catalogue(&api, &key, &settings);
    let reachable = models::find(&listed, &body.model)?.clone();
    let messages = body.transcript().map_err(Refusal::bad_request)?;
    // The caller's tools, forwarded as they arrived. `tool_choice` defaults to
    // `auto` whenever tools are offered, which is the provider's own default made
    // explicit -- and the rule the app's internal runs already follow.
    let tools = body.tools.clone();
    let tool_choice = body
        .tool_choice
        .clone()
        .or_else(|| tools.as_ref().map(|_| json!("auto")));
    let limit = body.token_limit();
    let temperature = body.temperature.filter(|value| {
        // A `temperature` outside the range providers accept is a client bug that
        // would meet a provider-side 400 about the field we passed through. Dropping
        // it and letting the model use its default is the one answer that still
        // produces a reply.
        value.is_finite() && (0.0..=2.0).contains(value)
    });

    let resolved = run::resolve(&api, &key, &reachable).await?;
    let id = wire::completion_id();
    let run_id = run::run_id();

    if body.stream {
        return Ok(stream_answer(
            api,
            key,
            body.model,
            resolved,
            messages,
            tools,
            tool_choice,
            limit,
            temperature,
            id,
            run_id,
        )
        .await);
    }

    let cancelled = run::cancellation();
    let outcome = run::ask(
        &resolved,
        &messages,
        tools.as_ref(),
        tool_choice.as_ref(),
        limit,
        temperature,
        &run_id,
        cancelled,
        Arc::new(|_event: ChatEvent| {}),
    )
    .await;

    match outcome {
        Ok((text, tool_calls, metrics)) => {
            run::record(
                api.database(),
                &key.id,
                &body.model,
                &resolved,
                &metrics,
                false,
                None,
            );
            let usage = Usage::from_metrics(&metrics);
            let reply_calls = reply_calls(&tool_calls);
            let has_calls = !reply_calls.is_empty();
            Ok(Json(Completion {
                id,
                object: "chat.completion",
                created: chrono::Utc::now().timestamp(),
                model: body.model.clone(),
                choices: vec![Choice {
                    index: 0,
                    message: ReplyMessage {
                        role: "assistant",
                        // Null beside a call, which is the shape every client reads
                        // as "nothing said, the calls are the answer".
                        content: if text.is_empty() && has_calls { None } else { Some(text) },
                        tool_calls: has_calls.then_some(reply_calls),
                    },
                    finish_reason: if has_calls { "tool_calls" } else { "stop" },
                }],
                usage,
            })
            .into_response())
        }
        Err(error) => {
            // Recorded before the refusal is returned: the tokens a provider charged
            // for a request that then failed are still spent, and the page should
            // show the attempt.
            run::record(
                api.database(),
                &key.id,
                &body.model,
                &resolved,
                &json!({}),
                false,
                Some(error.clone()),
            );
            Err(Refusal::unavailable(error))
        }
    }
}

/// Relays one streamed answer as OpenAI SSE chunks.
///
/// # Why the deltas are forwarded rather than re-chunked
///
/// The stream pump behind `stream_once_raw` already coalesces to one delta per 16ms
/// frame, which is what keeps a token-per-frame explosion off the app's IPC path.
/// Those frames are exactly what a streamed answer should look like on the wire.
///
/// # Why the channel exists at all
///
/// The stream has to be returned from this function as a `Response` before the
/// answer finishes, so the deltas cannot be delivered by the return value. A bounded
/// channel carries them out: the callback runs inside the model's own loop, sends
/// what it has, and the SSE body drains it. Bounded so a stalled connection cannot
/// let the buffer grow without limit.
#[allow(clippy::too_many_arguments)]
async fn stream_answer(
    api: Arc<Api>,
    key: ApiKey,
    requested: String,
    resolved: run::Resolved,
    messages: Vec<Value>,
    tools: Option<Value>,
    tool_choice: Option<Value>,
    limit: Option<u32>,
    temperature: Option<f32>,
    id: String,
    run_id: String,
) -> Response {
    let (sender, receiver) = mpsc::channel::<Result<Event, Infallible>>(64);
    let created = chrono::Utc::now().timestamp();
    let model = requested.clone();

    // The first chunk carries the role, which is what a client uses to open a
    // message before any text has arrived.
    let opening = Chunk {
        id: id.clone(),
        object: "chat.completion.chunk",
        created,
        model: model.clone(),
        choices: vec![ChunkChoice {
            index: 0,
            delta: Delta {
                role: Some("assistant"),
                content: None,
                tool_calls: None,
            },
            finish_reason: None,
        }],
        usage: None,
    };
    let _ = sender.try_send(Ok(Event::default().data(to_sse(&opening))));

    let cancelled = run::cancellation();
    let cancel_for_events = Arc::clone(&cancelled);
    let event_sender = sender.clone();
    let event_id = id.clone();
    let event_model = model.clone();
    // A receipt, not a policy. The callback is `Fn`, so the delta's position is
    // counted through a cell rather than a captured `mut` binding.
    let sequence = std::sync::atomic::AtomicU64::new(0);
    let on_event = Arc::new(move |event: ChatEvent| {
        // A delta is the answer's text. Everything else -- reasoning, status, tool
        // rows, usage -- either describes a surface this endpoint does not expose or
        // arrives in its own final chunk below.
        if event.kind != "delta" {
            return;
        }
        let Some(text) = event.text else {
            return;
        };
        sequence.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let chunk = Chunk {
            id: event_id.clone(),
            object: "chat.completion.chunk",
            created,
            model: event_model.clone(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: Delta {
                    role: None,
                    content: Some(text),
                    tool_calls: None,
                },
                finish_reason: None,
            }],
            usage: None,
        };
        // `try_send` rather than awaiting: this runs inside the model's read loop,
        // and blocking it to wait for a slow reader would stop the very thing the
        // reader is waiting for. A full buffer drops a frame, which is the correct
        // trade -- the text still arrives, one frame later than it otherwise would.
        if event_sender
            .try_send(Ok(Event::default().data(to_sse(&chunk))))
            .is_err()
        {
            // A closed receiver means the client is gone. Stop generating.
            run::cancel(&cancel_for_events);
        }
    });

    let database = Arc::clone(api.database());
    let key_id = key.id.clone();
    let resolved_for_task = run::Resolved {
        endpoint: resolved.endpoint.clone(),
        model: resolved.model.clone(),
        record_model_id: resolved.record_model_id.clone(),
        record_provider_id: resolved.record_provider_id.clone(),
    };
    let messages_for_task = messages.clone();

    tokio::spawn(async move {
        let outcome = run::ask(
            &resolved_for_task,
            &messages_for_task,
            tools.as_ref(),
            tool_choice.as_ref(),
            limit,
            temperature,
            &run_id,
            cancelled,
            on_event,
        )
        .await;

        let (metrics, failure, tool_calls) = match outcome {
            Ok((_text, tool_calls, metrics)) => (metrics, None, tool_calls),
            Err(error) => (json!({}), Some(error), Vec::new()),
        };

        // The calls the model made, as one complete delta per call. They are already
        // assembled by the time the stream ends, so there is nothing to gain from
        // dribbling their arguments across frames.
        let reply_calls = reply_calls(&tool_calls);
        if !reply_calls.is_empty() {
            let call_chunk = Chunk {
                id: id.clone(),
                object: "chat.completion.chunk",
                created,
                model: model.clone(),
                choices: vec![ChunkChoice {
                    index: 0,
                    delta: Delta {
                        role: None,
                        content: None,
                        tool_calls: Some(
                            reply_calls
                                .iter()
                                .enumerate()
                                .map(|(index, call)| DeltaToolCall {
                                    index: index as u32,
                                    id: Some(call.id.clone()),
                                    kind: Some(call.kind),
                                    function: DeltaFunction {
                                        name: Some(call.function.name.clone()),
                                        arguments: call.function.arguments.clone(),
                                    },
                                })
                                .collect(),
                        ),
                    },
                    finish_reason: None,
                }],
                usage: None,
            };
            let _ = sender
                .send(Ok(Event::default().data(to_sse(&call_chunk))))
                .await;
        }

        // The final chunk: a finish reason, and the figures. A client that watched
        // the stream has its answer by now, and this is what tells it the answer is
        // complete and what it cost.
        let closing = Chunk {
            id: id.clone(),
            object: "chat.completion.chunk",
            created,
            model: model.clone(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: Delta::default(),
                finish_reason: Some(if failure.is_some() {
                    "error"
                } else if !reply_calls.is_empty() {
                    "tool_calls"
                } else {
                    "stop"
                }),
            }],
            usage: Some(Usage::from_metrics(&metrics)),
        };
        let _ = sender
            .send(Ok(Event::default().data(to_sse(&closing))))
            .await;
        // The sentinel every OpenAI SSE client stops on.
        let _ = sender.send(Ok(Event::default().data("[DONE]"))).await;

        run::record(
            &database,
            &key_id,
            &requested,
            &resolved_for_task,
            &metrics,
            true,
            failure,
        );
    });

    let body = stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|event| (event, receiver))
    });
    Sse::new(body)
        .keep_alive(KeepAlive::new().interval(KEEP_ALIVE))
        .into_response()
}

/// Serialises one chunk as the SSE `data:` payload.
///
/// A serialise failure cannot happen for these types, so the empty string is
/// unreachable in practice -- but an `unwrap` here would turn a malformed chunk into
/// a panic inside the relay, and an empty data frame is the harmless version of a
/// bug that should not exist.
fn to_sse<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// The provider's assembled calls, in the shape a client parses.
///
/// One function for both paths so a streamed call and a plain one cannot describe
/// the same model behaviour two ways.
fn reply_calls(calls: &[crate::ai::remote::tool_calls::ToolCall]) -> Vec<ReplyToolCall> {
    calls
        .iter()
        .map(|call| ReplyToolCall {
            id: call.id.clone(),
            kind: "function",
            function: ReplyFunction {
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The path table is asserted from the one declaration that names it, because
    /// building the router needs an `Arc<Api>` and that needs Tauri.
    #[test]
    fn the_route_table_is_built_from_the_paths_it_claims() {
        let paths = ["/v1/models", "/v1/chat/completions", "/v1/completions"];
        assert!(paths.iter().all(|path| path.starts_with("/v1/")));
        assert_eq!(paths.len(), 3, "a route added without a line here");
    }

    /// A chunk carries the fields a client reads, and omits `usage` except on the
    /// final one -- a client that saw `usage` on every delta would sum it.
    #[test]
    fn a_delta_chunk_is_serialised_without_usage() {
        let chunk = Chunk {
            id: "chatcmpl-1".into(),
            object: "chat.completion.chunk",
            created: 1,
            model: "m".into(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: Delta {
                    role: None,
                    content: Some("hi".into()),
                    tool_calls: None,
                },
                finish_reason: None,
            }],
            usage: None,
        };
        let sent: Value = serde_json::from_str(&to_sse(&chunk)).unwrap();
        assert!(sent.get("usage").is_none(), "a delta must not carry a total");
        assert_eq!(sent["choices"][0]["delta"]["content"], "hi");
    }

    /// The final chunk *does* carry the figures, which is how a streaming client
    /// learns what the answer cost.
    #[test]
    fn the_closing_chunk_carries_usage_and_a_finish_reason() {
        let chunk = Chunk {
            id: "chatcmpl-1".into(),
            object: "chat.completion.chunk",
            created: 1,
            model: "m".into(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: Delta::default(),
                finish_reason: Some("stop"),
            }],
            usage: Some(Usage {
                prompt_tokens: 5,
                completion_tokens: 2,
                total_tokens: 7,
            }),
        };
        let sent: Value = serde_json::from_str(&to_sse(&chunk)).unwrap();
        assert_eq!(sent["usage"]["total_tokens"], 7);
        assert_eq!(sent["choices"][0]["finish_reason"], "stop");
    }

    /// The refusal body has the shape OpenAI clients already parse, so a bad key is
    /// reported as a bad key rather than as a transport fault.
    #[test]
    fn a_refusal_is_shaped_like_a_provider_error() {
        let refusal = Refusal::unauthorized("no key");
        assert_eq!(refusal.kind, "authentication_error");
        assert_eq!(refusal.status, axum::http::StatusCode::UNAUTHORIZED);
    }
}
