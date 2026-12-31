//! State shared by the terminal UI loop, its event reducer, and slash commands.
//!
//! The CLI keeps its transcript in memory and reuses the existing ProjectZ
//! database for providers, preferences and the workspace selection. It does not
//! write chat sessions to the GUI database yet; `messages` is the conversation
//! sent to the next model turn.

use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use serde_json::Value;

use crate::ai::remote::types::Endpoint;
use crate::ai::runtime::AiRuntime;
use crate::ai::tools::{ApprovalGate, PermissionMode, ToolMode};
use crate::ai::types::ChatMessage;
use crate::database::Database;

use super::input::InputBuffer;

/// Used only for the context meter when neither the model nor the user supplied
/// a window. The runtime still receives `None` so automatic compaction does not
/// guess a limit the provider never stated.
const FALLBACK_CONTEXT_WINDOW: u64 = 200_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub endpoint_id: String,
    pub model: String,
}

#[derive(Clone, Debug)]
pub struct ModelChoice {
    pub endpoint_id: String,
    pub endpoint_name: String,
    pub model: String,
}

#[derive(Clone, Debug, Default)]
pub struct ActivityRow {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub outcome: String,
    pub failed: bool,
    pub running: bool,
}

#[derive(Clone, Debug)]
pub struct AssistantTurn {
    pub content: String,
    pub activity: Vec<ActivityRow>,
    pub running: bool,
}

#[derive(Clone, Debug)]
pub enum Transcript {
    User(String),
    Assistant(AssistantTurn),
    System(String),
    Error(String),
}

#[derive(Clone, Debug)]
pub enum Modal {
    Approval {
        id: String,
        label: String,
        detail: String,
        command: String,
    },
    Question {
        id: String,
        question: String,
        options: Vec<String>,
        input: InputBuffer,
    },
}

#[derive(Clone)]
pub struct Running {
    pub run_id: String,
    pub cancel: Arc<AtomicBool>,
    pub gate: ApprovalGate,
    pub phase: String,
}

pub struct CliState {
    pub database: Arc<Database>,
    pub runtime: AiRuntime,
    pub endpoints: Vec<Endpoint>,
    pub selection: Option<Selection>,
    pub effort: String,
    pub mode: ToolMode,
    pub permission: PermissionMode,
    pub transcript: Vec<Transcript>,
    pub messages: Vec<ChatMessage>,
    pub input: InputBuffer,
    pub modal: Option<Modal>,
    pub running: Option<Running>,
    pub scroll_up: usize,
    pub context_window: Option<u64>,
    pub last_prompt_tokens: Option<u64>,
    pub session_id: String,
    pub tick: usize,
}

impl CliState {
    pub fn new(database: Arc<Database>, runtime: AiRuntime) -> Self {
        let preferences: Value = database
            .setting("app.preferences")
            .unwrap_or(Value::Null);
        let effort = preferences
            .get("mainReasoning")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let permission = database
            .setting::<PermissionMode>("app.agent_permission")
            .unwrap_or_default();
        let mut state = Self {
            endpoints: runtime.endpoints().list(),
            selection: None,
            effort,
            mode: ToolMode::Chat,
            permission,
            transcript: Vec::new(),
            messages: Vec::new(),
            input: InputBuffer::default(),
            modal: None,
            running: None,
            scroll_up: 0,
            context_window: None,
            last_prompt_tokens: None,
            session_id: String::new(),
            tick: 0,
            database,
            runtime,
        };
        state.restore_workspace_root();
        state.refresh_endpoints(true);
        state.welcome();
        state
    }

    fn restore_workspace_root(&self) {
        self.runtime.restore_workspace();
    }

    fn welcome(&mut self) {
        self.push_system(format!("ProjectZ {} — terminal interface", env!("CARGO_PKG_VERSION")));
        self.push_system("Type a message, or /help for commands. Esc/Ctrl+C cancels a running reply or exits when idle.");
        if self.endpoints.is_empty() {
            self.push_system("No provider is configured. Add one in the desktop app, or use: /provider add <name> <base_url> <api_key> [model]");
        } else if self.usable_models().is_empty() {
            self.push_system("A provider exists but no models are enabled. Enable models in Settings or add one with /provider.");
        }
        if self.workspace_display().is_none() {
            self.push_system("No workspace set. Chat mode works; set one with /workspace <path> before /mode agent.");
        }
    }

    pub fn push_system(&mut self, text: impl Into<String>) {
        self.transcript.push(Transcript::System(text.into()));
        self.scroll_up = 0;
    }

    pub fn push_error(&mut self, text: impl Into<String>) {
        self.transcript.push(Transcript::Error(text.into()));
        self.scroll_up = 0;
    }

    pub fn active_assistant_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.transcript.iter_mut().rev().find_map(|item| match item {
            Transcript::Assistant(turn) if turn.running => Some(turn),
            _ => None,
        })
    }

    pub fn preferences(&self) -> Value {
        self.database
            .setting("app.preferences")
            .unwrap_or(Value::Null)
    }

    pub fn usable_models(&self) -> Vec<ModelChoice> {
        let mut choices = Vec::new();
        for endpoint in &self.endpoints {
            if !endpoint.enabled || endpoint.base_url.trim().is_empty() {
                continue;
            }
            for model in &endpoint.models {
                if model.trim().is_empty() {
                    continue;
                }
                choices.push(ModelChoice {
                    endpoint_id: endpoint.id.clone(),
                    endpoint_name: endpoint.name.clone(),
                    model: model.clone(),
                });
            }
        }
        choices
    }

    /// Re-reads providers and keeps the current selection when it still names an
    /// enabled model. `initial` also picks the stored `mainModel` preference or
    /// the first enabled model and reads the stored reasoning level.
    pub fn refresh_endpoints(&mut self, initial: bool) {
        self.endpoints = self.runtime.endpoints().list();
        let usable = self.usable_models();
        let is_usable = |selection: &Selection| {
            usable.iter().any(|choice| {
                choice.endpoint_id == selection.endpoint_id && choice.model == selection.model
            })
        };
        if let Some(current) = self.selection.clone() {
            if !is_usable(&current) {
                self.selection = None;
            }
        }
        if self.selection.is_none() && initial {
            let preferences = self.preferences();
            if let Some(preferred) = preferences.get("mainModel").and_then(|selection| {
                let endpoint_id = selection.get("endpointId")?.as_str()?;
                let model = selection.get("model")?.as_str()?;
                Some(Selection {
                    endpoint_id: endpoint_id.to_string(),
                    model: model.to_string(),
                })
            }) {
                if is_usable(&preferred) {
                    self.selection = Some(preferred);
                }
            }
            if self.selection.is_none() {
                self.effort = preferences
                    .get("mainReasoning")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
            }
        }
        if self.selection.is_none() {
            self.selection = usable.first().map(|choice| Selection {
                endpoint_id: choice.endpoint_id.clone(),
                model: choice.model.clone(),
            });
        }
        self.context_window = self
            .selection
            .as_ref()
            .and_then(|selection| self.detect_context_window(selection));
    }

    fn detect_context_window(&self, selection: &Selection) -> Option<u64> {
        let preferences = self.preferences();
        if let Some(window) = preferences
            .get("mainContextWindow")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
        {
            return Some(window as u64);
        }
        self.database
            .model_capabilities(&selection.endpoint_id, &selection.model)
            .ok()
            .and_then(|capabilities| capabilities.context_length)
            .and_then(|context| u64::try_from(context).ok())
    }

    pub fn select_model(&mut self, choice: &ModelChoice) {
        self.selection = Some(Selection {
            endpoint_id: choice.endpoint_id.clone(),
            model: choice.model.clone(),
        });
        self.context_window = self.detect_context_window(&self.selection.clone().unwrap());
    }

    /// The provider's own context window (override or reported capability).
    /// `None` means "unknown" and leaves automatic compaction at elision only.
    pub fn runtime_context_window(&self) -> Option<u64> {
        self.context_window
    }

    pub fn display_context_limit(&self) -> u64 {
        self.context_window.unwrap_or(FALLBACK_CONTEXT_WINDOW)
    }

    /// Assistant model name for the status bar when a selection is usable.
    pub fn ready_model(&self) -> Option<&Selection> {
        self.selection.as_ref().filter(|selection| {
            self.endpoints.iter().any(|endpoint| {
                endpoint.enabled
                    && endpoint.id == selection.endpoint_id
                    && endpoint.models.iter().any(|model| model == &selection.model)
            })
        })
    }

    /// Short provider-readiness phrase shown in the status bar.
    pub fn provider_summary(&self) -> String {
        if self.endpoints.is_empty() {
            return "no provider".to_string();
        }
        if self.usable_models().is_empty() {
            return "no models enabled".to_string();
        }
        match self.ready_model() {
            Some(selection) => selection.model.clone(),
            None => "no model".to_string(),
        }
    }

    /// Approximate tokens from content bytes over four, plus the streaming
    /// assistant text. Deliberately matches the crude estimate the compaction
    /// code itself uses; the provider's measured figure is not persisted in this
    /// simple CLI session.
    pub fn estimated_context_tokens(&self) -> u64 {
        let mut bytes: u64 = self
            .messages
            .iter()
            .map(|message| message.content.len() as u64)
            .sum();
        // Only the streaming turn is extra: a completed assistant reply is
        // already in `messages`, so counting its transcript copy too would
        // double-count the latest answer.
        if let Some(turn) = self
            .transcript
            .iter()
            .rev()
            .find_map(|item| match item {
                Transcript::Assistant(turn) if turn.running => Some(turn),
                _ => None,
            })
        {
            bytes = bytes.saturating_add(turn.content.len() as u64);
        }
        bytes.saturating_add(3) / 4
    }

    pub fn context_meter(&self) -> String {
        let used = self.estimated_context_tokens();
        let limit = self.display_context_limit();
        let percent = if limit > 0 { used.saturating_mul(100) / limit } else { 0 };
        format!("~{}/{} {}%", compact_tokens(used), compact_tokens(limit), percent.min(999))
    }

    pub fn workspace_display(&self) -> Option<String> {
        crate::ai::tools::workspace::root().map(|path| clean_path(&path))
    }

    pub fn reset_session(&mut self) {
        self.transcript.clear();
        self.messages.clear();
        self.session_id = String::new();
        self.last_prompt_tokens = None;
        self.scroll_up = 0;
        self.modal = None;
    }

    pub fn start_new_assistant(&mut self) {
        self.transcript.push(Transcript::Assistant(AssistantTurn {
            content: String::new(),
            activity: Vec::new(),
            running: true,
        }));
    }
}

/// Human path without Windows' verbatim prefix (`\\?\F:\...`). The workspace is
/// stored canonicalized internally but should never be shown or copied that way.
pub fn clean_path(path: &Path) -> String {
    let text = path.display().to_string();
    #[cfg(windows)]
    {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        return text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
    }
    #[cfg(not(windows))]
    {
        text
    }
}

pub fn mode_label(mode: ToolMode) -> &'static str {
    match mode {
        ToolMode::Chat => "Chat",
        ToolMode::Agent => "Agent",
    }
}

pub fn permission_label(permission: PermissionMode) -> &'static str {
    match permission {
        PermissionMode::Ask => "Ask",
        PermissionMode::AutoSafe => "Auto reads",
        PermissionMode::AutoWrites => "Auto writes",
        PermissionMode::Full => "Full",
    }
}

pub fn compact_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 1_000_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    }
}
