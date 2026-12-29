//! A stored reply's tool work, replayed as the protocol it was.
//!
//! The transcript keeps one assistant message per reply, with the calls and
//! results behind it in `activity`. The provider is never sent that shape, so a
//! conversation that used tools could otherwise explain what it *said* and not
//! what it *saw*. This turns the steps back into the two turns the model already
//! understands: an assistant turn that requested the calls, and one `tool` turn
//! per result.
//!
//! # Why the shape is deterministic
//!
//! The same stored steps always produce the same bytes: ids come from the step
//! (or its position), arguments from the call as it was made, and the result from
//! the exact text the model read. That is what lets the provider's cached prefix
//! survive between turns. Recomputing a size from the window or the turn count
//! would change older bytes and throw the cache away.
//!
//! # Why nothing is truncated
//!
//! Each result was already bounded once, at the moment the model was given it
//! ([`crate::ai::tools::output`]). Carrying it whole costs exactly what the model
//! already read; clipping it here would make it re-read the file next turn and pay
//! for the same work twice.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::ai::types::ChatMessage;

/// One replayed call: the assistant's request and the tool's answer.
struct Replayed {
    id: String,
    call: Value,
    result: String,
}

/// One assistant tool-call turn and the results that answered it.
///
/// A reply that used tools made several rounds, each a separate assistant call
/// turn followed by its tool results. Rebuilding them all as one merged turn
/// changes the prompt bytes after the first tool call and discards the
/// provider's cached prefix on the next turn, so the rounds are kept apart.
struct ReplayedRound {
    assistant_content: String,
    calls: Vec<Replayed>,
}

/// The stored transcript as the request view.
///
/// Hidden turns are included: they are context the model receives but the user
/// does not draw. Filtering by role is the caller's decision, because a channel
/// and a sub-agent deliberately send different subsets.
pub fn expand(stored: &[Value]) -> Vec<ChatMessage> {
    let mut out = Vec::new();
    for (index, message) in stored.iter().enumerate() {
        expand_message(index, message, &mut out);
    }
    out
}

/// One stored message, appended as the turn (or turns) it stands for.
fn expand_message(index: usize, message: &Value, out: &mut Vec<ChatMessage>) {
    // Compaction kept this turn for the reader and took it out of the request.
    if message.get("forgotten").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let Some(role) = message.get("role").and_then(Value::as_str) else {
        return;
    };
    let content = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default();

    // Already native: a caller-built request, or a transcript written after this
    // shape existed. Passing it through unchanged keeps `expand` idempotent.
    if let Some(calls) = message.get("tool_calls").filter(|value| !value.is_null()) {
        out.push(ChatMessage {
            role: role.to_string(),
            content: content.to_string(),
            tool_calls: Some(calls.clone()),
            tool_call_id: message
                .get("tool_call_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            attachments: stored_attachments(message),
        });
        return;
    }

    if role == "assistant" {
        if let Some(activity) = message.get("activity").and_then(Value::as_array) {
            let rounds = replay(index, activity);
            if !rounds.is_empty() {
                for round in rounds {
                    out.push(ChatMessage {
                        role: "assistant".into(),
                        content: round.assistant_content,
                        tool_calls: Some(Value::Array(
                            round.calls.iter().map(|call| call.call.clone()).collect(),
                        )),
                        tool_call_id: None,
                        attachments: Vec::new(),
                    });
                    for call in round.calls {
                        out.push(ChatMessage {
                            role: "tool".into(),
                            content: call.result,
                            tool_calls: None,
                            tool_call_id: Some(call.id),
                            attachments: Vec::new(),
                        });
                    }
                }
                // The answer was written after the last result, so it is its own
                // turn. Putting it beside `tool_calls` would place prose before
                // the results it was based on.
                out.push(ChatMessage {
                    role: "assistant".into(),
                    content: content.to_string(),
                    tool_calls: None,
                    tool_call_id: None,
                    attachments: stored_attachments(message),
                });
                return;
            }
        }
    }

    out.push(ChatMessage {
        role: role.to_string(),
        content: content.to_string(),
        tool_calls: None,
        tool_call_id: message
            .get("tool_call_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        attachments: stored_attachments(message),
    });
}

/// The files a stored message was sent with.
///
/// Kept as metadata plus whatever inline bytes a fresh send carried; the
/// payload of an older turn is fetched from the store by the runtime.
fn stored_attachments(message: &Value) -> Vec<crate::ai::types::MessageAttachment> {
    message
        .get("attachments")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?;
                    if name.is_empty() {
                        return None;
                    }
                    Some(crate::ai::types::MessageAttachment {
                        id: item
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .map(str::to_string),
                        name: name.to_string(),
                        mime_type: item
                            .get("mime_type")
                            .and_then(Value::as_str)
                            .unwrap_or("application/octet-stream")
                            .to_string(),
                        data_base64: item
                            .get("data_base64")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every tool round in one reply, in the order it happened.
///
/// Thoughts and notes are deliberately absent: they are the model's own prose,
/// and a protocol exists for calls and results. A synthetic row (the retry wait)
/// is not a call and has no result to answer.
///
/// Steps written before rounds were recorded have no `round` and land in one
/// group, preserving the old single-turn replay for old transcripts.
fn replay(message_index: usize, activity: &[Value]) -> Vec<ReplayedRound> {
    let mut groups: BTreeMap<usize, ReplayedRound> = BTreeMap::new();
    for (step_index, step) in activity.iter().enumerate() {
        if step.get("kind").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        if step.get("synthetic").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(name) = step.get("tool").and_then(Value::as_str) else {
            continue;
        };
        let id = step
            .get("id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("call_{message_index}_{step_index}"));
        let arguments = step
            .get("arguments")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| derived_arguments(step));
        let round = step
            .get("round")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(0);
        let entry = groups.entry(round).or_insert_with(|| ReplayedRound {
            assistant_content: String::new(),
            calls: Vec::new(),
        });
        if entry.assistant_content.is_empty() {
            if let Some(text) = step.get("assistantContent").and_then(Value::as_str) {
                entry.assistant_content = text.to_string();
            }
        }
        entry.calls.push(Replayed {
            id: id.clone(),
            call: json!({
                "id": id,
                "type": "function",
                "function": { "name": name, "arguments": arguments }
            }),
            result: result_body(step),
        });
    }
    groups.into_values().collect()
}

/// What the model was handed, in the model's own copy of it.
///
/// `context` is the whole text for the cases the panel shortens; `output` is the
/// panel's copy when that is already everything; `outcome` is the last resort for
/// a result whose body was never worth showing a reader.
fn result_body(step: &Value) -> String {
    ["context", "output", "outcome"]
        .iter()
        .find_map(|key| {
            step.get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("(no output)")
        .to_string()
}

/// Arguments for a step stored before the raw call was kept.
///
/// The detail is the part a reader is shown -- a path, a command, a query -- and
/// is the only argument-like text such a step has. A step written from now on
/// carries the call's own arguments and never reaches this.
fn derived_arguments(step: &Value) -> String {
    let detail = step
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    serde_json::to_string(&json!({ "detail": detail })).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply() -> Value {
        json!({
            "role": "assistant",
            "content": "It works.",
            "activity": [
                { "kind": "thought", "text": "thinking", "running": false },
                { "kind": "tool", "tool": "read_file", "label": "Read file",
                  "detail": "src/App.tsx", "outcome": "12 lines", "failed": false,
                  "id": "call_1", "arguments": "{\"path\":\"src/App.tsx\"}",
                  "context": "the whole file" },
                { "kind": "tool", "tool": "run_terminal", "label": "Run terminal",
                  "detail": "cargo test", "outcome": "ok", "failed": false,
                  "id": "call_2", "arguments": "{\"command\":\"cargo test\"}" }
            ]
        })
    }

    #[test]
    fn a_reply_becomes_a_call_turn_its_results_and_an_answer() {
        let turns = expand(&[reply()]);
        assert_eq!(turns.len(), 4);
        assert_eq!(turns[0].role, "assistant");
        assert!(turns[0].content.is_empty());
        let calls = turns[0].tool_calls.as_ref().expect("calls");
        assert_eq!(calls[0]["id"], "call_1");
        assert_eq!(calls[0]["function"]["name"], "read_file");
        assert_eq!(turns[1].role, "tool");
        assert_eq!(turns[1].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(turns[1].content, "the whole file");
        assert_eq!(turns[2].tool_call_id.as_deref(), Some("call_2"));
        assert_eq!(turns[2].content, "ok");
        assert_eq!(turns[3].role, "assistant");
        assert_eq!(turns[3].content, "It works.");
    }

    #[test]
    fn the_model_copy_of_a_result_wins_over_the_panel_copy() {
        let steps = json!([
            { "kind": "tool", "tool": "read_file", "detail": "big.rs", "output": "short",
              "context": "whole", "failed": false }
        ]);
        let turns = expand(&[json!({ "role": "assistant", "content": "x", "activity": steps })]);
        assert_eq!(turns[1].content, "whole");
    }

    #[test]
    fn a_failure_keeps_the_reason_the_model_read() {
        let steps = json!([
            { "kind": "tool", "tool": "read_file", "detail": "gone.rs", "outcome": "no such file",
              "context": "no such file or directory", "failed": true }
        ]);
        let turns = expand(&[json!({ "role": "assistant", "content": "x", "activity": steps })]);
        assert_eq!(turns[1].content, "no such file or directory");
    }

    #[test]
    fn a_synthetic_row_is_not_replayed_as_a_call() {
        let steps = json!([
            { "kind": "tool", "tool": "retrying", "detail": "attempt 1", "synthetic": true }
        ]);
        let turns = expand(&[json!({ "role": "assistant", "content": "x", "activity": steps })]);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, "x");
    }

    #[test]
    fn a_reply_with_no_tools_is_one_turn() {
        let turns = expand(&[json!({ "role": "assistant", "content": "plain" })]);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, "plain");
        assert!(turns[0].tool_calls.is_none());
    }

    #[test]
    fn expanding_twice_produces_the_same_bytes() {
        let once = expand(&[reply()]);
        let native: Vec<Value> = once
            .iter()
            .map(|turn| {
                json!({
                    "role": turn.role,
                    "content": turn.content,
                    "tool_calls": turn.tool_calls,
                    "tool_call_id": turn.tool_call_id,
                })
            })
            .collect();
        let twice = expand(&native);
        assert_eq!(
            serde_json::to_string(&twice).unwrap(),
            serde_json::to_string(&once).unwrap()
        );
    }

    #[test]
    fn the_arguments_are_the_call_as_it_was_made() {
        let turns = expand(&[reply()]);
        assert_eq!(
            turns[0].tool_calls.as_ref().unwrap()[0]["function"]["arguments"],
            "{\"path\":\"src/App.tsx\"}"
        );
    }

    #[test]
    fn a_step_without_stored_arguments_still_names_what_it_touched() {
        let steps = json!([
            { "kind": "tool", "tool": "read_file", "detail": "src/App.tsx", "outcome": "12 lines" }
        ]);
        let turns = expand(&[json!({ "role": "assistant", "content": "", "activity": steps })]);
        let arguments = turns[0].tool_calls.as_ref().unwrap()[0]["function"]["arguments"]
            .as_str()
            .expect("arguments");
        assert!(arguments.contains("src/App.tsx"), "{arguments}");
        assert_eq!(turns[0].tool_calls.as_ref().unwrap()[0]["id"], "call_0_0");
    }

    #[test]
    fn a_forgotten_turn_is_not_sent() {
        let turns = expand(&[
            json!({ "role": "user", "content": "old question", "forgotten": true }),
            json!({ "role": "user", "content": "new question" }),
        ]);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, "new question");
    }

    #[test]
    fn recorded_rounds_replay_as_alternating_call_and_result_turns() {
        let message = json!({
            "role": "assistant",
            "content": "Done.",
            "activity": [
                { "kind": "tool", "tool": "read_file", "label": "Read", "detail": "a",
                  "outcome": "ok", "failed": false, "id": "c1", "round": 0,
                  "arguments": "{\"path\":\"a\"}", "context": "A" },
                { "kind": "tool", "tool": "write_file", "label": "Write", "detail": "b",
                  "outcome": "ok", "failed": false, "id": "c2", "round": 1,
                  "assistantContent": "I will write it.",
                  "arguments": "{\"path\":\"b\"}", "context": "B" },
                { "kind": "tool", "tool": "read_file", "label": "Read", "detail": "c",
                  "outcome": "ok", "failed": false, "id": "c3", "round": 1,
                  "arguments": "{\"path\":\"c\"}", "context": "C" }
            ]
        });
        let turns = expand(&[message]);
        assert_eq!(turns.len(), 6);
        assert_eq!(turns[0].role, "assistant");
        assert_eq!(turns[0].tool_calls.as_ref().unwrap().as_array().unwrap().len(), 1);
        assert_eq!(turns[1].role, "tool");
        assert_eq!(turns[1].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(turns[2].role, "assistant");
        assert_eq!(turns[2].content, "I will write it.");
        assert_eq!(turns[2].tool_calls.as_ref().unwrap().as_array().unwrap().len(), 2);
        assert_eq!(turns[3].tool_call_id.as_deref(), Some("c2"));
        assert_eq!(turns[4].tool_call_id.as_deref(), Some("c3"));
        assert_eq!(turns[5].role, "assistant");
        assert_eq!(turns[5].content, "Done.");
    }
}
