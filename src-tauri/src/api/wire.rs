//! The wire shape: what a client sends, and what it gets back.
//!
//! # Why the translation is hand-written rather than a crate
//!
//! The app already speaks this dialect in one direction -- the request it sends to
//! a provider and the stream parser that reads the answer back. Adding a crate to
//! parse the same JSON a second time would be a second schema to keep in step with
//! the first, and the pieces that are genuinely fiddly (a delta that coalesces, a
//! usage figure that arrives in its own final chunk, a reasoning field named three
//! different ways) are already solved on the reading side.
//!
//! # Why unknown fields are kept
//!
//! A client sends `n`, `stop`, `top_p`, `presence_penalty`, `seed` and a dozen
//! others. This endpoint honours the ones with an obvious meaning and **ignores the
//! rest without failing** -- which is what every provider does, and what a client
//! that hard-codes a full request expects. A strict parser that refused `logprobs`
//! would make the endpoint unusable from the clients it exists for.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::auth::random_bytes;

/// One message in the request.
///
/// `content` is untagged because OpenAI allows two shapes: a plain string, and an
/// array of parts (`{"type":"text","text":...}`). Both are read here and flattened
/// to text, which is what this app's own message type carries -- the app is
/// text-first by design, and an image part is refused by name rather than silently
/// dropped.
#[derive(Debug, Clone, Deserialize)]
pub struct WireMessage {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub content: Option<Value>,
    /// The calls an assistant turn made.
    ///
    /// Forwarded verbatim. A client replaying a tool conversation sends back exactly
    /// the structure it was given, and this surface has no reason to rewrite a shape
    /// it never inspected -- the provider validates it either way.
    #[serde(default)]
    pub tool_calls: Option<Value>,
    /// Which call a `role: "tool"` result answers.
    #[serde(default)]
    pub tool_call_id: Option<String>,
    /// The function name a tool result names, which some providers still require.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatCompletionRequest {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub messages: Vec<WireMessage>,
    #[serde(default)]
    pub stream: bool,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// Newer clients send `max_completion_tokens` and omit `max_tokens`.
    #[serde(default)]
    pub max_completion_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// The tools the client's model may call, passed through unchanged.
    ///
    /// This surface never *runs* a tool: it sends them to the provider on the
    /// caller's behalf and hands the calls back, which is precisely what an OpenAI
    /// client needs from an endpoint.
    #[serde(default)]
    pub tools: Option<Value>,
    /// How the provider may choose a tool. Absent means the provider's default,
    /// except that `auto` is sent whenever tools are offered -- the same rule the
    /// app's own runs use.
    #[serde(default)]
    pub tool_choice: Option<Value>,
    #[serde(default)]
    #[allow(dead_code)]
    pub stream_options: Option<Value>,
}

impl ChatCompletionRequest {
    /// The ceiling the caller named, from either spelling.
    ///
    /// `max_completion_tokens` wins when both are present because it is the newer
    /// field and a client that sends both is migrating -- but a `0` is treated as
    /// absent by both, since a zero-token answer is not a request anyone means.
    pub fn token_limit(&self) -> Option<u32> {
        self.max_completion_tokens
            .filter(|value| *value > 0)
            .or_else(|| self.max_tokens.filter(|value| *value > 0))
    }

    /// The messages as the app's own text-first shape.
    ///
    /// **An image part is refused by name.** Silently dropping it would answer a
    /// question about a picture the model never saw, which is the worst of the three
    /// possible outcomes; forwarding it would mean this surface had a vision path of
    /// its own, and the app's rule is that a picture is described by a vision model
    /// the user configured, not by whatever arrived over HTTP.
    pub fn transcript(&self) -> Result<Vec<Value>, String> {
        if self.messages.is_empty() {
            return Err("`messages` must contain at least one message.".to_string());
        }
        let mut out = Vec::with_capacity(self.messages.len());
        for (index, message) in self.messages.iter().enumerate() {
            let role = message.role.trim();
            if role.is_empty() {
                return Err(format!("Message {index} has no `role`."));
            }
            if !matches!(role, "system" | "user" | "assistant" | "tool") {
                return Err(format!(
                    "Message {index} has role `{role}`, which this endpoint does not accept. \
                     Use `system`, `user`, `assistant` or `tool`."
                ));
            }
            // A tool result answers one call by id. Without the id the provider has
            // no way to attach it, so it is refused here rather than sent on to fail
            // somewhere less legible.
            if role == "tool" {
                let Some(call_id) = message
                    .tool_call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                else {
                    return Err(format!(
                        "Message {index} has role `tool` without a `tool_call_id`."
                    ));
                };
                let text = flatten_content(message.content.as_ref(), index)?;
                let mut value = json!({ "role": "tool", "tool_call_id": call_id, "content": text });
                if let Some(name) = message.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                    value["name"] = json!(name);
                }
                out.push(value);
                continue;
            }
            let text = flatten_content(message.content.as_ref(), index)?;
            let mut value = json!({ "role": role, "content": text });
            if role == "assistant" {
                if let Some(calls) = &message.tool_calls {
                    // Null rather than an empty string beside a call, which is the
                    // shape every provider uses and several insist on.
                    if text.is_empty() {
                        value["content"] = Value::Null;
                    }
                    value["tool_calls"] = calls.clone();
                }
            }
            out.push(value);
        }
        Ok(out)
    }
}

/// Reduces a `content` value to the text it carries.
///
/// A string is itself; an array of parts is its text parts joined, with an image
/// part refused rather than ignored. A null or absent content is an empty string,
/// which is legal for an assistant turn that only called a tool.
fn flatten_content(content: Option<&Value>, index: usize) -> Result<String, String> {
    let Some(content) = content else {
        return Ok(String::new());
    };
    if let Some(text) = content.as_str() {
        return Ok(text.to_string());
    }
    let Some(parts) = content.as_array() else {
        return Err(format!(
            "Message {index} has a `content` that is neither a string nor an array of parts."
        ));
    };
    let mut text = String::new();
    for part in parts {
        match part.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(chunk) = part.get("text").and_then(Value::as_str) {
                    text.push_str(chunk);
                }
            }
            Some("image_url") | Some("input_image") => {
                return Err(format!(
                    "Message {index} carries an image, and this endpoint accepts text only."
                ));
            }
            // A part this surface has no meaning for is skipped rather than refused:
            // clients add audio and file parts speculatively, and one unknown part
            // should not cost the whole request.
            _ => {}
        }
    }
    Ok(text)
}

/// The id a completion is reported under.
///
/// Prefixed so a caller can tell this app's answer from the provider's own, which
/// matters in a log where both appear. Not a UUID: the id is read while watching a
/// stream, and a counter reads better than a hash.
pub fn completion_id() -> String {
    format!(
        "chatcmpl-{}{}",
        chrono::Utc::now().timestamp_millis(),
        fast_suffix()
    )
}

/// Four random characters, so two completions in one millisecond differ.
fn fast_suffix() -> String {
    random_bytes(3)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The non-streaming body.
#[derive(Debug, Serialize)]
pub struct Completion {
    pub id: String,
    pub object: &'static str,
    pub created: i64,
    pub model: String,
    pub choices: Vec<Choice>,
    pub usage: Usage,
}

#[derive(Debug, Serialize)]
pub struct Choice {
    pub index: u32,
    pub message: ReplyMessage,
    pub finish_reason: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ReplyMessage {
    pub role: &'static str,
    /// `None` when the turn is a tool call and nothing was said beside it.
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ReplyToolCall>>,
}

/// One call an assistant turn made, in the shape a client parses.
#[derive(Debug, Clone, Serialize)]
pub struct ReplyToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub function: ReplyFunction,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplyFunction {
    pub name: String,
    /// The provider's own JSON text. Passed through rather than re-encoded, so the
    /// characters the provider chose are the characters the caller sees.
    pub arguments: String,
}

/// OpenAI's usage object.
///
/// `total_tokens` is computed here rather than trusted from a provider that may not
/// have sent it: an absent figure on one side and a present one on the other would
/// make the total disagree with its own parts.
#[derive(Debug, Serialize, Default)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

impl Usage {
    /// Reads the figures the app's own accounting already produced.
    ///
    /// Those are `prompt_tokens`/`completion_tokens` on the stream's metrics, which
    /// is the same shape the provider sent -- the stream pump copies them across
    /// rather than inventing a second vocabulary.
    pub fn from_metrics(metrics: &Value) -> Self {
        let prompt = metrics
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let completion = metrics
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        Self {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
        }
    }
}

/// One SSE chunk.
///
/// `usage` is `Some` only on the final chunk, which is the shape OpenAI uses: a
/// caller that wants the figures watches for the chunk that carries them rather
/// than parsing every delta.
#[derive(Debug, Serialize)]
pub struct Chunk {
    pub id: String,
    pub object: &'static str,
    pub created: i64,
    pub model: String,
    pub choices: Vec<ChunkChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

#[derive(Debug, Serialize)]
pub struct ChunkChoice {
    pub index: u32,
    pub delta: Delta,
    pub finish_reason: Option<&'static str>,
}

#[derive(Debug, Serialize, Default)]
pub struct Delta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<DeltaToolCall>>,
}

/// One tool call in a streamed delta.
///
/// Carries the whole call rather than a fragment: the app collects the pieces while
/// it reads the provider's stream, so what a caller receives is one complete call
/// per index. A client that appends fragments still assembles the same value.
#[derive(Debug, Clone, Serialize)]
pub struct DeltaToolCall {
    pub index: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    pub function: DeltaFunction,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeltaFunction {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub arguments: String,
}

/// The models list, in the shape `/v1/models` answers with.
pub fn models_body(models: Vec<ModelRow>) -> Value {
    json!({ "object": "list", "data": models })
}

#[derive(Debug, Serialize)]
pub struct ModelRow {
    pub id: String,
    pub object: &'static str,
    pub created: i64,
    pub owned_by: String,
}

impl ModelRow {
    pub fn new(id: String, owner: String) -> Self {
        Self {
            id,
            object: "model",
            // A stored model has no creation time, and a made-up date would be read
            // as a fact. Zero is what a provider sends when it does not know either.
            created: 0,
            owned_by: owner,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(body: Value) -> ChatCompletionRequest {
        serde_json::from_value(body).expect("a client's request must parse")
    }

    /// A plain text conversation becomes the app's shape unchanged.
    #[test]
    fn a_plain_conversation_is_translated_verbatim() {
        let body = request(json!({
            "model": "x",
            "messages": [
                { "role": "system", "content": "Be brief." },
                { "role": "user", "content": "Hi" }
            ]
        }));
        let transcript = body.transcript().expect("valid");
        assert_eq!(transcript[0]["role"], "system");
        assert_eq!(transcript[1]["content"], "Hi");
    }

    /// The parts array is flattened, which is how a client sends a mixed turn.
    #[test]
    fn a_parts_array_becomes_its_text() {
        let body = request(json!({
            "messages": [{ "role": "user", "content": [
                { "type": "text", "text": "one " },
                { "type": "text", "text": "two" }
            ] }]
        }));
        assert_eq!(body.transcript().unwrap()[0]["content"], "one two");
    }

    /// **An image is refused, not dropped.** Answering a question about a picture
    /// the model never saw is worse than refusing the question.
    #[test]
    fn an_image_part_is_refused_by_name() {
        let body = request(json!({
            "messages": [{ "role": "user", "content": [
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA" } }
            ] }]
        }));
        let error = body.transcript().expect_err("refused");
        assert!(error.contains("image"), "{error}");
    }

    /// An empty message list is a refusal with a reason, not an empty request sent
    /// to a provider that would reject it less clearly.
    #[test]
    fn an_empty_transcript_is_refused() {
        let body = request(json!({ "model": "x", "messages": [] }));
        assert!(body.transcript().is_err());
    }

    /// An unknown role names itself, so a client knows which message is wrong.
    #[test]
    fn an_unknown_role_names_itself() {
        let body = request(json!({
            "messages": [{ "role": "developer", "content": "x" }]
        }));
        let error = body.transcript().expect_err("refused");
        assert!(error.contains("developer"), "{error}");
    }

    /// A tool result and the assistant call it answers both survive, which is what
    /// makes a client's follow-up a tool conversation rather than a fresh question.
    #[test]
    fn a_tool_conversation_keeps_its_calls_and_their_ids() {
        let body = request(json!({
            "messages": [
                { "role": "user", "content": "What day is it?" },
                { "role": "assistant", "content": null, "tool_calls": [{
                    "id": "call_1", "type": "function",
                    "function": { "name": "run_command", "arguments": "{\"command\":\"date\"}" }
                }]},
                { "role": "tool", "tool_call_id": "call_1", "content": "2099-01-01" }
            ]
        }));
        let transcript = body.transcript().expect("valid");
        assert_eq!(transcript[1]["tool_calls"][0]["id"], "call_1");
        assert!(transcript[1]["content"].is_null(), "content beside a call is null");
        assert_eq!(transcript[2]["role"], "tool");
        assert_eq!(transcript[2]["tool_call_id"], "call_1");
    }

    /// A tool result with no id cannot be attached to anything, so it is refused
    /// here rather than sent to fail somewhere less legible.
    #[test]
    fn a_tool_result_without_an_id_is_refused() {
        let body = request(json!({
            "messages": [{ "role": "tool", "content": "x" }]
        }));
        let error = body.transcript().expect_err("refused");
        assert!(error.contains("tool_call_id"), "{error}");
    }

    /// The tools a client offers are parsed rather than discarded.
    #[test]
    fn a_clients_tools_are_read() {
        let body = request(json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "type": "function", "function": { "name": "run_command" } }],
            "tool_choice": "auto"
        }));
        assert_eq!(body.tools.as_ref().unwrap()[0]["function"]["name"], "run_command");
        assert_eq!(body.tool_choice.as_ref(), Some(&json!("auto")));
    }

    /// A null content is legal for an assistant turn that only called a tool, and
    /// must not fail the request.
    #[test]
    fn an_absent_content_is_an_empty_turn() {
        let body = request(json!({
            "messages": [{ "role": "assistant" }]
        }));
        assert_eq!(body.transcript().unwrap()[0]["content"], "");
    }

    /// The newer ceiling spelling wins, and a zero is treated as absent.
    #[test]
    fn the_token_ceiling_reads_both_spellings() {
        let both = request(json!({ "max_tokens": 10, "max_completion_tokens": 20 }));
        assert_eq!(both.token_limit(), Some(20));
        let zero = request(json!({ "max_tokens": 0 }));
        assert_eq!(zero.token_limit(), None);
    }

    /// The usage total is the sum of its parts, never the provider's figure.
    #[test]
    fn a_usage_total_is_the_sum_of_its_parts() {
        let usage = Usage::from_metrics(&json!({
            "prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 999
        }));
        assert_eq!(usage.total_tokens, 10, "a stale total must not win");
    }

    /// An unreported figure reads as zero rather than failing the answer.
    #[test]
    fn a_missing_usage_figure_is_zero() {
        let usage = Usage::from_metrics(&json!({}));
        assert_eq!(usage.prompt_tokens, 0);
        assert_eq!(usage.total_tokens, 0);
    }
}
