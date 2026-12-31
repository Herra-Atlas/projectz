//! Terminal interface for ProjectZ.
//!
//! `projectz` in a terminal opens a full-screen TUI (ratatui) while the regular
//! installed binary remains `projectz-gui`. Chat and Agent runs go through the
//! existing `ai::remote::client::stream_chat` agent loop, so tools, sub-agents,
//! approvals, context compaction and provider handling are the same code as the
//! desktop app. The CLI only owns presentation and session state.

mod commands;
mod events;
mod input;
mod markdown;
mod provider;
mod render;
mod state;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Sender},
    Arc,
};
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::execute;
use crate::ai::remote::client::stream_chat;
use crate::ai::remote::types::Endpoint;
use crate::ai::runtime::AiRuntime;
use crate::ai::tools::{AccessSet, Approval, ApprovalGate, ToolMode};
use crate::ai::types::{ChatEvent, ChatMessage, ReasoningEffort, RunLimits};
use crate::database::Database;
use crate::websearch::WebSearchOutput;

use events::UiEvent;
use state::{CliState, Modal, Running, Transcript};

/// Runs the terminal interface and returns the process exit code.
pub fn run() -> i32 {
    match run_inner() {
        Ok(()) => 0,
        Err(error) => {
            // The terminal is restored by the guard/ratatui before we get here.
            eprintln!("projectz: {error}");
            1
        }
    }
}

fn run_inner() -> Result<(), String> {
    let data_root = crate::app_paths::data_root();
    std::fs::create_dir_all(&data_root)
        .map_err(|error| format!("Could not create {}: {error}", data_root.display()))?;
    let engine_dir = data_root.join("engines");
    std::fs::create_dir_all(&engine_dir)
        .map_err(|error| format!("Could not create {}: {error}", engine_dir.display()))?;
    let database = Arc::new(
        Database::open(data_root.join("projectz.sqlite3"))
            .map_err(|error| format!("Could not open the ProjectZ database: {error}"))?,
    );
    database
        .initialize()
        .map_err(|error| format!("Could not migrate the ProjectZ database: {error}"))?;
    // Provider traffic consults the process-global network policy; loading it
    // keeps the CLI consistent with the desktop app's Tor routing decision.
    crate::network::settings::load(&database);
    let runtime_ai = AiRuntime::new_with_database(engine_dir, Arc::clone(&database));
    let mut state = CliState::new(database, runtime_ai);
    if crate::network::settings::uses(crate::network::Scope::Providers) {
        state.push_system(
            "Note: provider traffic is set to use Tor in ProjectZ settings, but the CLI does not start Tor. Start ProjectZ's Tor or turn that scope off if requests cannot connect.",
        );
    }

    let async_runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Could not start the async runtime: {error}"))?;

    let (sender, receiver) = mpsc::channel::<UiEvent>();
    let mut terminal = ratatui::init();
    let paste_enabled = execute!(std::io::stdout(), EnableBracketedPaste).is_ok();
    let result = run_loop(&mut terminal, &mut state, &async_runtime, sender, receiver);
    if paste_enabled {
        let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    }
    ratatui::restore();
    result
}

fn run_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    state: &mut CliState,
    async_runtime: &tokio::runtime::Runtime,
    sender: Sender<UiEvent>,
    receiver: mpsc::Receiver<UiEvent>,
) -> Result<(), String> {
    let mut exit = false;
    let mut last_tick = Instant::now();
    terminal
        .draw(|frame| render::draw(frame, state))
        .map_err(|error| format!("Could not draw the terminal: {error}"))?;
    while !exit {
        let mut dirty = false;
        while let Ok(event) = receiver.try_recv() {
            match event {
                UiEvent::Chat(event) => events::handle_event(state, event),
                UiEvent::Finished(result) => {
                    events::handle_finished(state, result);
                    events::remove_empty_assistant(state);
                }
            }
            dirty = true;
        }
        if state.running.is_some() && last_tick.elapsed() >= Duration::from_millis(120) {
            state.tick = state.tick.wrapping_add(1);
            last_tick = Instant::now();
            dirty = true;
        }
        if event::poll(Duration::from_millis(40))
            .map_err(|error| format!("Terminal input failed: {error}"))?
        {
            match event::read().map_err(|error| format!("Terminal input failed: {error}"))? {
                Event::Key(key)
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                {
                    if handle_key(state, async_runtime, &sender, &mut exit, key)? {
                        dirty = true;
                    }
                }
                Event::Paste(text) => {
                    if let Some(Modal::Question { input, .. }) = state.modal.as_mut() {
                        input.insert_text(&text);
                    } else {
                        state.input.insert_text(&text);
                    }
                    dirty = true;
                }
                Event::Resize(_, _) => dirty = true,
                _ => {}
            }
        }
        if dirty {
            terminal
                .draw(|frame| render::draw(frame, state))
                .map_err(|error| format!("Could not draw the terminal: {error}"))?;
        }
    }
    if let Some(run) = &state.running {
        run.cancel.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// Applies one key press. Returns whether the screen needs a redraw.
fn handle_key(
    state: &mut CliState,
    async_runtime: &tokio::runtime::Runtime,
    sender: &Sender<UiEvent>,
    exit: &mut bool,
    key: KeyEvent,
) -> Result<bool, String> {
    if state.modal.is_some() {
        return handle_modal_key(state, key);
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('c') | KeyCode::Char('C') if control => {
            if state.running.is_some() {
                if let Some(run) = &state.running {
                    run.cancel.store(true, Ordering::Relaxed);
                }
                state.push_system("Stopping the reply…");
            } else {
                *exit = true;
            }
            Ok(true)
        }
        KeyCode::Esc => {
            if state.running.is_some() {
                if let Some(run) = &state.running {
                    run.cancel.store(true, Ordering::Relaxed);
                }
                state.push_system("Stopping the reply…");
                Ok(true)
            } else {
                *exit = true;
                Ok(false)
            }
        }
        KeyCode::Char('d') | KeyCode::Char('D') if control => {
            if state.running.is_none() {
                *exit = true;
            }
            Ok(false)
        }
        KeyCode::Char('u') | KeyCode::Char('U') if control => {
            state.input.clear();
            Ok(true)
        }
        KeyCode::PageUp => {
            state.scroll_up = state.scroll_up.saturating_add(8);
            Ok(true)
        }
        KeyCode::PageDown => {
            state.scroll_up = state.scroll_up.saturating_sub(8);
            Ok(true)
        }
        KeyCode::Enter => {
            if state.running.is_some() {
                state.push_system("A reply is already running. Press Esc to stop it first.");
                return Ok(true);
            }
            if state.input.is_empty() {
                return Ok(false);
            }
            let text = state.input.text.clone();
            if text.trim_start().starts_with('/') {
                state.input.clear();
                if commands::handle_command(state, async_runtime, &text) {
                    *exit = true;
                }
                return Ok(true);
            }
            match start_chat(state, async_runtime.handle(), sender.clone(), text) {
                Ok(()) => {
                    state.input.clear();
                    Ok(true)
                }
                Err(error) => {
                    state.push_error(error);
                    Ok(true)
                }
            }
        }
        KeyCode::Char(character)
            if !control || key.modifiers.contains(KeyModifiers::ALT) =>
        {
            // AltGr on many layouts arrives as Ctrl+Alt; it is ordinary text,
            // not a control chord (Ctrl+C/U/D were handled above).
            state.input.insert_char(character);
            Ok(true)
        }
        KeyCode::Backspace => {
            state.input.backspace();
            Ok(true)
        }
        KeyCode::Delete => {
            state.input.delete();
            Ok(true)
        }
        KeyCode::Left => {
            state.input.move_left();
            Ok(true)
        }
        KeyCode::Right => {
            state.input.move_right();
            Ok(true)
        }
        KeyCode::Home => {
            state.input.move_home();
            Ok(true)
        }
        KeyCode::End => {
            state.input.move_end();
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn handle_modal_key(state: &mut CliState, key: KeyEvent) -> Result<bool, String> {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
    {
        if let Some(run) = &state.running {
            run.cancel.store(true, Ordering::Relaxed);
        }
        state.modal = None;
        state.push_system("Stopping the reply…");
        return Ok(true);
    }
    match state.modal.clone() {
        Some(Modal::Approval { id, .. }) => {
            let answer = match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => Some(Approval::Allow),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Some(Approval::Deny),
                _ => None,
            };
            if let Some(answer) = answer {
                if let Some(run) = &state.running {
                    run.gate.answer(&id, answer);
                }
                state.modal = None;
                return Ok(true);
            }
            Ok(false)
        }
        Some(Modal::Question { .. }) => {
            let mut close = false;
            let mut reply: Option<(String, String)> = None;
            if let Some(Modal::Question {
                id, input, ..
            }) = state.modal.as_mut()
            {
                match key.code {
                    KeyCode::Char(character)
                        if !key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        input.insert_char(character);
                    }
                    KeyCode::Backspace => input.backspace(),
                    KeyCode::Delete => input.delete(),
                    KeyCode::Left => input.move_left(),
                    KeyCode::Right => input.move_right(),
                    KeyCode::Home => input.move_home(),
                    KeyCode::End => input.move_end(),
                    KeyCode::Enter => {
                        reply = Some((id.clone(), input.take()));
                        close = true;
                    }
                    KeyCode::Esc => {
                        reply = Some((id.clone(), "(No answer from the user)".to_string()));
                        close = true;
                    }
                    _ => {}
                }
            }
            if let Some((id, answer)) = reply {
                if let Some(run) = &state.running {
                    run.gate.answer_question(&id, answer);
                }
            }
            if close {
                state.modal = None;
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn start_chat(
    state: &mut CliState,
    async_runtime: &tokio::runtime::Handle,
    sender: Sender<UiEvent>,
    text: String,
) -> Result<(), String> {
    if state.running.is_some() {
        return Err("A reply is already running. Press Esc to stop it first.".to_string());
    }
    state.refresh_endpoints(false);
    let selection = state
        .ready_model()
        .cloned()
        .ok_or_else(|| provider_block_message(state))?;
    if state.mode == ToolMode::Agent && crate::ai::tools::workspace::root().is_none() {
        return Err(
            "Agent mode needs a workspace. Set one with /workspace <path> (for example /workspace F:\\Vscode\\) or switch with /mode chat."
                .to_string(),
        );
    }
    let endpoint: Endpoint = state
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == selection.endpoint_id && endpoint.enabled)
        .cloned()
        .ok_or_else(|| "The selected provider is no longer available. Use /model to choose another.".to_string())?;

    let host = crate::ai::tools::host::load(&state.database);
    let gate = ApprovalGate::new(state.permission).with_host_access(AccessSet::ALL.within(host), host);
    let cancelled = Arc::new(AtomicBool::new(false));
    let run_id = uuid::Uuid::new_v4().to_string();
    state.transcript.push(Transcript::User(text.clone()));
    state.messages.push(ChatMessage {
        role: "user".into(),
        content: text,
        ..Default::default()
    });
    state.start_new_assistant();
    state.modal = None;
    state.running = Some(Running {
        run_id: run_id.clone(),
        cancel: Arc::clone(&cancelled),
        gate: gate.clone(),
        phase: "thinking".into(),
    });

    let messages = state.messages.clone();
    let database = Arc::clone(&state.database);
    let compression = crate::ai::compact::stored(&database);
    let limits = RunLimits::default();
    let context_window = state.runtime_context_window();
    let previous_context_tokens = state.last_prompt_tokens;
    let reasoning = ReasoningEffort(state.effort.clone());
    let mode = state.mode;
    let model = selection.model.clone();
    let web_search_enabled = mode == ToolMode::Agent;

    let events_sender = sender.clone();
    let on_event: Arc<dyn Fn(ChatEvent) + Send + Sync> = Arc::new(move |event| {
        let _ = events_sender.send(UiEvent::Chat(event));
    });
    let no_search: Arc<dyn Fn(WebSearchOutput) + Send + Sync> = Arc::new(|_| {});

    async_runtime.spawn(async move {
        let result = stream_chat(
            &endpoint,
            &model,
            &messages,
            &[],
            None,
            false,
            None,
            reasoning,
            web_search_enabled,
            mode,
            false,
            &run_id,
            None,
            Some(&database),
            gate,
            cancelled,
            None,
            None,
            compression,
            limits,
            context_window,
            None,
            previous_context_tokens,
            true,
            on_event,
            no_search,
        )
        .await;
        let _ = sender.send(UiEvent::Finished(result));
    });
    Ok(())
}

fn provider_block_message(state: &CliState) -> String {
    if state.endpoints.is_empty() {
        "No provider configured. Add one in the desktop app, or use: /provider add <name> <base_url> <api_key> [model]".to_string()
    } else if state.usable_models().is_empty() {
        "A provider is configured but no models are enabled. Enable models in Settings or add one with /provider.".to_string()
    } else {
        "No model selected. Use /model to choose one.".to_string()
    }
}
