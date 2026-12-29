use serde::{Deserialize, Serialize};

/// A reasoning level, as the provider itself spells it.
///
/// This is a string rather than an enum because providers genuinely disagree:
/// one expects `none`, another expects `off`, another lists `minimal` and
/// `xhigh`. A fixed set cannot satisfy all of them, and sending a level a
/// provider does not accept fails the whole request with HTTP 400. The value the
/// frontend picked comes from the provider's own capability list and is passed
/// through unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReasoningEffort(pub String);

impl Default for ReasoningEffort {
    fn default() -> Self {
        ReasoningEffort("medium".to_string())
    }
}

impl ReasoningEffort {
    /// The value to send, or `None` when no level should be sent at all.
    ///
    /// A model that reports no reasoning support gets no field rather than a
    /// guessed one, because an unknown field is rejected as firmly as a wrong
    /// value.
    pub fn wire_value(&self) -> Option<&str> {
        let value = self.0.trim();
        if value.is_empty() {
            None
        } else {
            Some(value)
        }
    }
}

/// Where a run came from, when it can be reached again from outside the app.
///
/// A Telegram message is addressed by the channel id, the sender's stable user id
/// and the chat id the transport actually sends to. A job remembers this so its
/// completion reaches the person who asked for it, even after the conversation
/// that created it is closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryTarget {
    pub channel: String,
    pub user_id: String,
    pub chat_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub run_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub endpoint_id: Option<String>,
    #[serde(default)]
    pub local_model: bool,
    pub model: Option<String>,
    #[serde(default)]
    pub attachments: Vec<ChatAttachment>,
    /// Extra prompt text for this door, after the user's general instructions.
    ///
    /// Used by messaging for its plain-text rules, channel instructions and the
    /// sender's profile. Absent for an app conversation and for a job.
    #[serde(default)]
    pub additional_instructions: Option<String>,
    /// Whether the app's general Instructions should be left out of this run.
    ///
    /// A channel with its own Communication instructions replaces them rather
    /// than stacking two sometimes-contradictory sets. Absent is `false`, so the
    /// composer and jobs keep the shared instructions.
    #[serde(default)]
    pub suppress_general_instructions: bool,
    /// The channel and sender this run belongs to, when it came from outside.
    #[serde(default)]
    pub delivery: Option<DeliveryTarget>,
    #[serde(default)]
    pub web_search_enabled: bool,
    /// Whether this run may call tools. `Chat` sends no `tools` array at all.
    ///
    /// Defaults to `Chat` rather than `Agent`: a frontend that has not been
    /// rebuilt keeps today's behaviour, and a run that claims Agent mode without
    /// naming a model still gets no tools from the registry.
    #[serde(default)]
    pub mode: crate::ai::tools::ToolMode,
    /// How much the agent may do without asking, for this run.
    ///
    /// Sent on the request rather than read from `app.agent_permission`, because
    /// the level belongs to the conversation. Reading the global setting meant a
    /// session that showed `Ask` could run under whatever level the last-changed
    /// conversation had stored, so reads ran unprompted despite the UI.
    ///
    /// Defaults to `Ask`, the safe direction, for a frontend that has not been
    /// rebuilt.
    #[serde(default)]
    pub permission: crate::ai::tools::PermissionMode,
    /// Absent from older frontends, which sent a boolean instead. `true` matches
    /// the old enabled state and `false` matches the old disabled one, so a
    /// frontend that has not been rebuilt still runs.
    #[serde(default, deserialize_with = "deserialize_reasoning_effort")]
    pub reasoning: ReasoningEffort,
    /// Which skills to apply to this reply, as slugs.
    ///
    /// The instructions themselves travel in the message list, built by the
    /// frontend and stored in the transcript like any other message -- which is
    /// what keeps them applying to every later turn, and keeps them inside the
    /// cached prefix rather than re-sent after it. Rust keeps the field only so a
    /// frontend that still sends it is not failed on an unknown key; nothing
    /// counts a use any more, because a folder is the whole record of a skill.
    ///
    /// Defaults to empty so an older frontend sends no skills rather than
    /// failing the whole request.
    #[serde(default)]
    pub skill_ids: Vec<String>,
    /// Which capabilities this run may use.
    ///
    /// Absent means everything, so a frontend that never sends it keeps exactly
    /// the behaviour it had. A job sends its own set, and because it rides on the
    /// approval gate the same value is inherited by every sub-agent the run
    /// spawns, which is the requirement: a job's agents may do what the job may.
    #[serde(default)]
    pub access: Option<crate::ai::tools::AccessSet>,
}

/// Accepts a level string, the legacy boolean, or nothing at all, so a frontend
/// that has not been rebuilt still works instead of losing the whole request.
///
/// A boolean has no way to express a level, so `true` becomes the historical
/// default and `false` becomes the historical off value.
fn deserialize_reasoning_effort<'de, D>(deserializer: D) -> Result<ReasoningEffort, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Legacy {
        Effort(String),
        Enabled(bool),
        /// Wrapped so `null` has a variant to land in: an explicit `null` still reaches
        /// the deserializer, because `#[serde(default)]` only covers an absent key.
        Missing(#[allow(unused)] Option<bool>),
    }

    Ok(match Legacy::deserialize(deserializer)? {
        Legacy::Effort(effort) => ReasoningEffort(effort),
        Legacy::Enabled(true) => ReasoningEffort::default(),
        Legacy::Enabled(false) => ReasoningEffort("none".to_string()),
        Legacy::Missing(_) => ReasoningEffort::default(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub name: String,
    pub mime_type: String,
    pub data_base64: String,
}

/// One file attached to a single turn.
///
/// Distinct from [`ChatAttachment`] because a conversation stores the metadata
/// (`id`, `name`, `mime_type`) while the bytes live in `message_attachments`.
/// `data_base64` is optional: present inline on a fresh send, and filled from
/// the store by the runtime when an older turn is replayed, so the bytes never
/// have to be carried through the webview on every turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MessageAttachment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

/// One turn of a request.
///
/// `tool_calls` / `tool_call_id` are what make a stored reply's work replayable
/// as the protocol it actually was: the assistant turn that asked, then the
/// `tool` turn that answered. They are optional because every message a caller
/// builds without tools is still a plain `{role, content}` pair.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Files sent with this turn, replayed on every later request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<MessageAttachment>,
}

/// The run's own ceilings, read once per run from `app.preferences`.
///
/// One struct rather than four request parameters because the four travel
/// together everywhere a run's bounds go -- into the loop's budget notices, into
/// each spawned sub-agent's own loop, and into the spawn gate that counts
/// running agents -- and four extra `stream_chat` arguments would put the same
/// defaults question in four places instead of one.
// `Clone`, deliberately not `Copy`: a run's limits carry a reasoning level,
// which is a `String`.
#[derive(Debug, Clone)]
pub struct RunLimits {
    /// Tool rounds a main reply may spend before the wrap-up-without-tools call.
    pub rounds: usize,
    /// Tool rounds a sub-agent may spend.
    pub subagent_rounds: usize,
    /// Sub-agents allowed running at once. `0` removes the ceiling.
    pub subagent_parallel: usize,
    /// Reasoning effort a sub-agent is sent. `None`: whatever its parent used.
    pub subagent_effort: Option<ReasoningEffort>,
}

impl Default for RunLimits {
    fn default() -> Self {
        // The same numbers the settings' defaults carry (usePreferences.ts).
        // Earlier these lived on a `const` in the loop; making them settings
        // means the constant becomes the fallback, not the rule.
        Self {
            rounds: 150,
            subagent_rounds: 100,
            subagent_parallel: 5,
            subagent_effort: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatResult {
    pub run_id: String,
    pub content: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatEvent {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub sequence: u64,
    pub kind: String,
    pub text: Option<String>,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effort_of(reasoning: serde_json::Value) -> ReasoningEffort {
        serde_json::from_value::<ChatRequest>(serde_json::json!({
            "run_id": "r", "messages": [], "endpoint_id": null, "model": null, "reasoning": reasoning,
        }))
        .unwrap()
        .reasoning
    }

    /// A level arrives exactly as the provider spelled it, whichever dialect that
    /// is, because the app no longer decides the vocabulary for the provider.
    #[test]
    fn a_level_arrives_verbatim_in_any_dialect() {
        for value in [
            "none", "off", "minimal", "low", "medium", "high", "xhigh", "max",
        ] {
            assert_eq!(effort_of(value.into()).0, value);
        }
    }

    /// An older frontend still sends a boolean, and a missing field must not fail the
    /// whole request; both fall back rather than erroring.
    #[test]
    fn accepts_the_legacy_boolean_and_defaults_to_medium() {
        assert_eq!(effort_of(true.into()).0, "medium");
        assert_eq!(effort_of(false.into()).0, "none");
        assert_eq!(effort_of(serde_json::Value::Null).0, "medium");
    }

    /// A missing field must not fail the request either.
    #[test]
    fn a_missing_level_falls_back_to_the_default() {
        let request: ChatRequest = serde_json::from_value(serde_json::json!({
            "run_id": "r", "messages": [], "endpoint_id": null, "model": null,
        }))
        .unwrap();
        assert_eq!(request.reasoning.0, "medium");
    }

    /// Skills arrive as slugs. An older frontend sends no field at all, which has
    /// to mean "no skills" rather than failing the request on an unknown key --
    /// the same reasoning as the level above, applied to the one field that
    /// arrived after it.
    #[test]
    fn skills_default_to_empty_and_round_trip_slugs() {
        let bare: ChatRequest = serde_json::from_value(serde_json::json!({
            "run_id": "r", "messages": [], "endpoint_id": null, "model": null,
        }))
        .unwrap();
        assert!(bare.skill_ids.is_empty());

        let chosen: ChatRequest = serde_json::from_value(serde_json::json!({
            "run_id": "r", "messages": [], "endpoint_id": null, "model": null,
            "skill_ids": ["a", "b"],
        }))
        .unwrap();
        assert_eq!(chosen.skill_ids, vec!["a", "b"]);
    }
}
