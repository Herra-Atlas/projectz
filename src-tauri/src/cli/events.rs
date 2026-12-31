//! Reduces backend chat events and the finished run result into transcript state.
//!
//! Only events belonging to the active CLI run are folded into its assistant
//! turn. Sub-agent events arrive under the agent's own run id and are ignored
//! here; their report reaches the parent as a normal `sub_agent` tool result.
//! Permission and question prompts are the exception: they must always reach the
//! user so a delegated agent can finish.

use std::sync::atomic::Ordering;

use serde_json::Value;

use crate::ai::types::ChatEvent;

use super::state::{ActivityRow, CliState, Modal, Transcript};

pub enum UiEvent {
    Chat(ChatEvent),
    Finished(Result<(String, Value), String>),
}

pub fn handle_event(state: &mut CliState, event: ChatEvent) {
    let active_run = state.running.as_ref().map(|run| run.run_id.clone());
    let is_own_run = active_run.as_deref() == Some(event.run_id.as_str());
    if !is_own_run && !matches!(event.kind.as_str(), "tool_approval" | "user_question") {
        return;
    }

    match event.kind.as_str() {
        "delta" => {
            if let Some(text) = event.text {
                if let Some(turn) = state.active_assistant_mut() {
                    turn.content.push_str(&text);
                }
            }
        }
        "status" => {
            if let (Some(run), Some(phase)) = (state.running.as_mut(), event.text) {
                run.phase = phase;
            }
        }
        "usage" => {
            if let Some(tokens) = event
                .metrics
                .as_ref()
                .and_then(|metrics| metrics.get("prompt_tokens"))
                .and_then(Value::as_u64)
            {
                state.last_prompt_tokens = Some(tokens);
            }
        }
        "tool_call" => {
            if let Some(turn) = state.active_assistant_mut() {
                let label = metric_str(&event, "label")
                    .or(event.text.as_deref())
                    .unwrap_or("Tool")
                    .to_string();
                turn.activity.push(ActivityRow {
                    id: metric_str(&event, "id").unwrap_or_default().to_string(),
                    label,
                    detail: metric_str(&event, "detail").unwrap_or_default().to_string(),
                    outcome: String::new(),
                    failed: false,
                    running: true,
                });
            }
        }
        "tool_result" => {
            if let Some(turn) = state.active_assistant_mut() {
                let id = metric_str(&event, "id").unwrap_or_default();
                let target = if !id.is_empty() {
                    turn.activity.iter().rposition(|row| row.id == id)
                } else {
                    None
                }
                .or_else(|| turn.activity.iter().rposition(|row| row.running));
                if let Some(index) = target {
                    let row = &mut turn.activity[index];
                    row.running = false;
                    row.failed = event
                        .metrics
                        .as_ref()
                        .and_then(|metrics| metrics.get("failed"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(label) = metric_str(&event, "label") {
                        row.label = label.to_string();
                    }
                    if let Some(detail) = metric_str(&event, "detail") {
                        row.detail = detail.to_string();
                    }
                    row.outcome = metric_str(&event, "outcome").unwrap_or_default().to_string();
                }
            }
        }
        "tool_approval" => {
            let approval_id = metric_str(&event, "approval_id").unwrap_or_default();
            if approval_id.is_empty() {
                return;
            }
            state.modal = Some(Modal::Approval {
                id: approval_id.to_string(),
                label: metric_str(&event, "label").unwrap_or("Tool call").to_string(),
                detail: metric_str(&event, "detail").unwrap_or_default().to_string(),
                command: metric_str(&event, "command").unwrap_or_default().to_string(),
            });
        }
        "user_question" => {
            let question_id = metric_str(&event, "question_id").unwrap_or_default();
            if question_id.is_empty() {
                return;
            }
            let question = metric_str(&event, "question")
                .map(str::to_string)
                .or_else(|| event.text.clone())
                .unwrap_or_default();
            let options = event
                .metrics
                .as_ref()
                .and_then(|metrics| metrics.get("options"))
                .and_then(Value::as_array)
                .map(|options| {
                    options
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            state.modal = Some(Modal::Question {
                id: question_id.to_string(),
                question,
                options,
                input: Default::default(),
            });
        }
        "compaction" => {
            state.push_system(
                event
                    .text
                    .unwrap_or_else(|| crate::ai::compact::notice().to_string()),
            );
        }
        "retrying" => {
            let reason = event.text.unwrap_or_default();
            let delay = event
                .metrics
                .as_ref()
                .and_then(|metrics| metrics.get("delay_seconds"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            state.push_system(format!("Retrying in {delay}s: {reason}"));
        }
        _ => {}
    }
}

pub fn handle_finished(state: &mut CliState, result: Result<(String, Value), String>) {
    let stopped_by_user = state
        .running
        .as_ref()
        .is_some_and(|run| run.cancel.load(Ordering::Relaxed));
    state.modal = None;

    match result {
        Ok((content, metrics)) if !stopped_by_user => {
            let mut final_content = content;
            if let Some(turn) = state.active_assistant_mut() {
                turn.running = false;
                if turn.content.trim().is_empty() && !final_content.trim().is_empty() {
                    turn.content = final_content.clone();
                } else if !turn.content.is_empty() {
                    final_content = turn.content.clone();
                }
            }
            if !final_content.trim().is_empty() {
                state.messages.push(crate::ai::types::ChatMessage {
                    role: "assistant".into(),
                    content: final_content,
                    ..Default::default()
                });
            }
            if let Some(tokens) = metrics
                .get("prompt_tokens")
                .and_then(Value::as_u64)
            {
                state.last_prompt_tokens = Some(tokens);
            }
        }
        Ok((content, _)) => {
            finish_stopped(state, content);
        }
        Err(error) if error == crate::ai::STOPPED || stopped_by_user => {
            finish_stopped(state, String::new());
        }
        Err(error) => {
            let mut had_content = false;
            if let Some(turn) = state.active_assistant_mut() {
                turn.running = false;
                had_content = !turn.content.trim().is_empty();
            }
            if !had_content {
                remove_empty_assistant(state);
            } else {
                state.push_system("The reply stopped with an error; the partial text above is not included in the next request.");
            }
            state.push_error(format!("Request failed: {error}"));
        }
    }
    state.running = None;
}

fn finish_stopped(state: &mut CliState, content: String) {
    let mut final_content = content;
    if let Some(turn) = state.active_assistant_mut() {
        turn.running = false;
        if final_content.trim().is_empty() {
            final_content = turn.content.clone();
        }
    }
    if !final_content.trim().is_empty() {
        state.messages.push(crate::ai::types::ChatMessage {
            role: "assistant".into(),
            content: final_content,
            ..Default::default()
        });
    }
    state.push_system("Stopped.");
}

fn metric_str<'a>(event: &'a ChatEvent, key: &str) -> Option<&'a str> {
    event
        .metrics
        .as_ref()?
        .get(key)?
        .as_str()
}

/// Removes a placeholder assistant turn that never received any content or
/// activity, so a failed request does not leave an empty bubble behind.
pub fn remove_empty_assistant(state: &mut CliState) {
    if let Some(index) = state.transcript.iter().rposition(|item| {
        matches!(
            item,
            Transcript::Assistant(turn) if turn.content.is_empty() && turn.activity.is_empty()
        )
    }) {
        state.transcript.remove(index);
    }
}
