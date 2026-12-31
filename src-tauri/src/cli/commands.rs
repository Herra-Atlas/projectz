//! Slash commands for the terminal interface.
//!
//! Commands are synchronous from the UI loop's point of view. They reuse the
//! same database records, compaction settings, workspace resolver and permission
//! labels as the desktop app; nothing here maintains a second copy of those
//! rules. `/provider add` is the only command that waits on the network (only
//! when no model id is supplied).

use std::path::{Path, PathBuf};

use super::provider;
use super::state::{clean_path, compact_tokens, mode_label, permission_label, CliState};
use crate::ai::tools::{PermissionMode, ToolMode};

pub fn handle_command(
    state: &mut CliState,
    runtime: &tokio::runtime::Runtime,
    input: &str,
) -> bool {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return false;
    }
    let mut parts = trimmed.split_whitespace();
    let command = parts.next().unwrap_or_default().to_ascii_lowercase();
    let args: Vec<&str> = parts.collect();
    match command.as_str() {
        "/help" | "/?" => show_help(state),
        "/status" => show_status(state),
        "/mode" => set_mode(state, &args),
        "/access" => set_access(state, &args),
        "/model" => set_model(state, &args),
        "/effort" => set_effort(state, &args),
        "/context" => show_context(state),
        "/compact" | "/compress" => compact(state),
        "/workspace" | "/cd" => workspace(state, &args),
        "/provider" => provider_command(state, runtime, &args),
        "/new" | "/clear" => {
            state.reset_session();
            state.push_system("New conversation.");
        }
        "/quit" | "/exit" => return true,
        _ => state.push_error(format!("Unknown command {command}. Type /help for the list.")),
    }
    false
}

fn show_help(state: &mut CliState) {
    state.push_system(
        "Commands:\n\
         /help, /status\n\
         /mode chat|agent          (agent needs a workspace)\n\
         /access ask|auto_safe|auto_writes|full\n\
         /model [number|model-id]\n\
         /effort [level|default]\n\
         /context, /compact\n\
         /workspace [<path>|list|clear]   e.g. /workspace F:\\Vscode\\\n\
         /provider [list|add <name> <base_url> <api_key> [model...]|remove <number>]\n\
         /new, /clear, /quit\n\
         Keys: Enter send · PgUp/PgDn scroll · Esc/Ctrl+C cancel or exit · Ctrl+U clear input",
    );
}

fn show_status(state: &mut CliState) {
    let provider = state
        .ready_model()
        .map(|selection| {
            let name = state
                .endpoints
                .iter()
                .find(|endpoint| endpoint.id == selection.endpoint_id)
                .map(|endpoint| endpoint.name.as_str())
                .unwrap_or("provider");
            format!("{name} / {}", selection.model)
        })
        .unwrap_or_else(|| state.provider_summary());
    let effort = if state.effort.trim().is_empty() {
        "default"
    } else {
        state.effort.as_str()
    };
    let workspace = state
        .workspace_display()
        .unwrap_or_else(|| "(none — /workspace <path>)".to_string());
    state.push_system(format!(
        "ProjectZ {}\nProvider/model: {provider}\nMode: {}\nAccess: {}\nEffort: {effort}\nWorkspace: {workspace}\nContext: ~{} / {} tokens ({} messages)",
        env!("CARGO_PKG_VERSION"),
        mode_label(state.mode),
        permission_label(state.permission),
        compact_tokens(state.estimated_context_tokens()),
        compact_tokens(state.display_context_limit()),
        state.messages.len(),
    ));
}

fn set_mode(state: &mut CliState, args: &[&str]) {
    if let Some(arg) = args.first() {
        let next = match arg.to_ascii_lowercase().as_str() {
            "chat" | "c" => ToolMode::Chat,
            "agent" | "a" => ToolMode::Agent,
            _ => {
                state.push_error("Usage: /mode chat|agent");
                return;
            }
        };
        if next == ToolMode::Agent && crate::ai::tools::workspace::root().is_none() {
            state.push_error(
                "Agent mode needs a workspace first. Set one with /workspace <path> (for example /workspace F:\\Vscode\\) or stay in chat mode.",
            );
            return;
        }
        state.mode = next;
        state.push_system(format!("Mode: {}", mode_label(next)));
    } else {
        state.push_system(format!("Mode: {} (use /mode chat|agent)", mode_label(state.mode)));
    }
}

fn set_access(state: &mut CliState, args: &[&str]) {
    let Some(arg) = args.first() else {
        state.push_system(format!(
            "Access: {} (use /access ask|auto_safe|auto_writes|full)",
            permission_label(state.permission)
        ));
        return;
    };
    let next = match arg.to_ascii_lowercase().as_str() {
        "ask" | "1" => PermissionMode::Ask,
        "auto_safe" | "safe" | "reads" | "auto-reads" | "2" => PermissionMode::AutoSafe,
        "auto_writes" | "writes" | "auto-writes" | "3" => PermissionMode::AutoWrites,
        "full" | "4" => PermissionMode::Full,
        _ => {
            state.push_error("Usage: /access ask|auto_safe|auto_writes|full");
            return;
        }
    };
    state.permission = next;
    if let Some(run) = &state.running {
        run.gate.set_mode(next);
    }
    let _ = state
        .database
        .set_setting("app.agent_permission", &state.permission);
    state.push_system(format!("Access: {}", permission_label(next)));
}

fn set_model(state: &mut CliState, args: &[&str]) {
    if state.running.is_some() {
        state.push_error("Stop the running reply before changing the model (Esc).");
        return;
    }
    let choices = state.usable_models();
    let Some(arg) = args.first() else {
        if choices.is_empty() {
            state.push_system("No usable models. Configure a provider in Settings or use /provider add.");
            return;
        }
        let current = state.selection.clone();
        let mut lines = vec!["Models:".to_string()];
        for (index, choice) in choices.iter().enumerate() {
            let marker = if current.as_ref().is_some_and(|selection| {
                selection.endpoint_id == choice.endpoint_id && selection.model == choice.model
            }) {
                "→"
            } else {
                " "
            };
            lines.push(format!(
                "{marker} {}. {} / {}",
                index + 1,
                choice.endpoint_name,
                choice.model
            ));
        }
        state.push_system(lines.join("\n"));
        return;
    };
    let chosen = if let Ok(number) = arg.parse::<usize>() {
        choices.get(number.saturating_sub(1))
    } else {
        choices.iter().find(|choice| {
            choice.model == *arg
                || format!("{}/{}", choice.endpoint_name, choice.model) == *arg
                || format!("{}:{}", choice.endpoint_name, choice.model) == *arg
        })
    };
    let Some(choice) = chosen.cloned() else {
        state.push_error(format!("No enabled model matches {arg}. Run /model to list choices."));
        return;
    };
    state.select_model(&choice);
    state.push_system(format!("Model: {} / {}", choice.endpoint_name, choice.model));
}

fn set_effort(state: &mut CliState, args: &[&str]) {
    let Some(arg) = args.first() else {
        let current = if state.effort.trim().is_empty() {
            "default"
        } else {
            state.effort.as_str()
        };
        state.push_system(format!(
            "Effort: {current}\nUse /effort default | none | low | medium | high | xhigh | ultra (or another level your provider spells)."
        ));
        return;
    };
    if arg.eq_ignore_ascii_case("default") || *arg == "-" {
        state.effort.clear();
        state.push_system("Effort: default (let the provider choose)");
    } else {
        state.effort = arg.to_string();
        state.push_system(format!("Effort: {}", state.effort));
    }
}

fn show_context(state: &mut CliState) {
    let limit_source = if state.context_window.is_some() {
        "configured/reported"
    } else {
        "fallback"
    };
    state.push_system(format!(
        "Context: ~{} / {} tokens ({}%) · {} messages · limit source: {limit_source}",
        compact_tokens(state.estimated_context_tokens()),
        compact_tokens(state.display_context_limit()),
        (state.estimated_context_tokens().saturating_mul(100) / state.display_context_limit().max(1)).min(999),
        state.messages.len(),
    ));
}

fn compact(state: &mut CliState) {
    if state.running.is_some() {
        state.push_error("Stop the running reply before compacting (Esc).");
        return;
    }
    let settings = crate::ai::compact::stored(&state.database);
    if !settings.enabled {
        state.push_error(
            "Auto-compression is off. Turn it on in Settings → Model → Context, or set autoCompact.",
        );
        return;
    }
    let protected = settings.protect_recent.max(1);
    let cut = state.messages.len().saturating_sub(protected);
    if cut == 0 {
        state.push_system(format!(
            "Nothing old enough to compact ({} messages, keeping the newest {protected}).",
            state.messages.len()
        ));
        return;
    }
    let before = state.estimated_context_tokens();
    state.messages.drain(..cut);
    state.last_prompt_tokens = None;
    let after = state.estimated_context_tokens();
    state.push_system(format!(
        "Context compacted: removed {cut} older messages, keeping the newest {}. ~{} → ~{} tokens.",
        state.messages.len(),
        compact_tokens(before),
        compact_tokens(after),
    ));
}

fn workspace(state: &mut CliState, args: &[&str]) {
    if state.running.is_some() {
        state.push_error("Stop the running reply before changing the workspace (Esc).");
        return;
    }
    let Some(arg) = args.first() else {
        let current = state
            .workspace_display()
            .unwrap_or_else(|| "(none)".to_string());
        let workspaces = state.runtime.workspaces();
        let mut lines = vec![format!("Current workspace: {current}"), "Saved workspaces:".to_string()];
        if workspaces.paths.is_empty() {
            lines.push("  (none)".to_string());
        } else {
            for (index, path) in workspaces.paths.iter().enumerate() {
                let marker = if workspaces.selected.as_deref() == Some(path.as_str()) {
                    "→"
                } else {
                    " "
                };
                lines.push(format!("{marker} {}. {}", index + 1, clean_path(Path::new(path))));
            }
        }
        lines.push("Use /workspace <path>, /workspace list, or /workspace clear.".to_string());
        state.push_system(lines.join("\n"));
        return;
    };
    if arg.eq_ignore_ascii_case("list") {
        let workspaces = state.runtime.workspaces();
        let mut lines = vec!["Saved workspaces:".to_string()];
        for (index, path) in workspaces.paths.iter().enumerate() {
            lines.push(format!("{}. {}", index + 1, clean_path(Path::new(path))));
        }
        state.push_system(lines.join("\n"));
        return;
    }
    if arg.eq_ignore_ascii_case("clear") {
        let selected = state.runtime.workspaces().selected;
        if let Some(selected) = selected {
            if let Err(error) = state.runtime.close_workspace(&selected) {
                state.push_error(format!("Could not clear the workspace: {error}"));
                return;
            }
        }
        if state.mode != ToolMode::Chat {
            state.mode = ToolMode::Chat;
        }
        state.push_system("Workspace cleared. Switched to chat mode.");
        return;
    }
    let raw = args.join(" ");
    match normalize_workspace(&raw) {
        Ok(path) => {
            let display = clean_path(&path);
            match state.runtime.open_workspace(&display) {
                Ok(_) => state.push_system(format!("Workspace: {display}")),
                Err(error) => state.push_error(format!("Could not set workspace: {error}")),
            }
        }
        Err(error) => state.push_error(error),
    }
}

fn normalize_workspace(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err("Usage: /workspace <path>".to_string());
    }
    let legal = strip_verbatim(trimmed);
    let candidate = PathBuf::from(&legal);
    if !candidate.is_dir() {
        return Err(format!("{legal} is not a folder"));
    }
    let canonical = std::fs::canonicalize(&candidate)
        .map_err(|error| format!("Could not open {legal}: {error}"))?;
    let cleaned = clean_path(&canonical);
    Ok(PathBuf::from(cleaned))
}

fn strip_verbatim(value: &str) -> String {
    if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    value.strip_prefix(r"\\?\").unwrap_or(value).to_string()
}

fn provider_command(
    state: &mut CliState,
    runtime: &tokio::runtime::Runtime,
    args: &[&str],
) {
    if state.running.is_some() {
        state.push_error("Stop the running reply before changing providers (Esc).");
        return;
    }
    let action = args
        .first()
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_else(|| "list".to_string());
    match action.as_str() {
        "list" => {
            if state.endpoints.is_empty() {
                state.push_system(
                    "No providers configured. Use /provider add <name> <base_url> <api_key> [model...] (use - for an empty key).",
                );
                return;
            }
            let mut lines = vec!["Providers:".to_string()];
            for (index, endpoint) in state.endpoints.iter().enumerate() {
                let enabled = endpoint
                    .models
                    .iter()
                    .take(6)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                let more = endpoint.models.len().saturating_sub(6);
                let model_text = if endpoint.models.is_empty() {
                    "no enabled models".to_string()
                } else if more > 0 {
                    format!("{enabled} (+{more} more)")
                } else {
                    enabled
                };
                lines.push(format!(
                    "{}. {} — {} [{}] {}\n   models: {}",
                    index + 1,
                    endpoint.name,
                    endpoint.base_url,
                    if endpoint.enabled { "enabled" } else { "disabled" },
                    if endpoint.api_key.trim().is_empty() { "keyless" } else { "key set" },
                    model_text,
                ));
            }
            lines.push("API keys are never printed. Use /model to choose an enabled model.".to_string());
            state.push_system(lines.join("\n"));
        }
        "add" => {
            if args.len() < 4 {
                state.push_error(
                    "Usage: /provider add <name> <base_url> <api_key> [model...]  (use - for an empty key)",
                );
                return;
            }
            let name = args[1];
            let base_url = args[2];
            let api_key = if args[3] == "-" { "" } else { args[3] };
            let explicit: Vec<String> = args[4..]
                .iter()
                .flat_map(|value| value.split(','))
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect();
            let (known, enabled) = if explicit.is_empty() {
                match runtime.block_on(provider::fetch_models(base_url, api_key)) {
                    Ok(models) => {
                        let first = models.first().cloned().unwrap_or_default();
                        let mut known = models;
                        if known.len() > 50 {
                            known.truncate(50);
                        }
                        (known, vec![first])
                    }
                    Err(error) => {
                        let key_hint = api_key_or_placeholder(args[3]);
                        state.push_error(format!(
                            "{error}\nRun /provider add {name} {base_url} {key_hint} <model> to skip the lookup."
                        ));
                        return;
                    }
                }
            } else {
                (explicit.clone(), explicit)
            };
            match provider::add_provider(
                &state.database,
                name,
                base_url,
                api_key,
                known,
                &enabled,
            ) {
                Ok(endpoint) => {
                    state.refresh_endpoints(false);
                    let enabled_text = enabled.join(", ");
                    state.push_system(format!(
                        "Added provider {} ({}). Enabled: {}",
                        endpoint.name, endpoint.base_url, enabled_text
                    ));
                }
                Err(error) => state.push_error(format!("Could not add provider: {error}")),
            }
        }
        "remove" | "rm" => {
            let Some(arg) = args.get(1) else {
                state.push_error("Usage: /provider remove <number-from-/provider-list>");
                return;
            };
            let endpoint = if let Ok(number) = arg.parse::<usize>() {
                state.endpoints.get(number.saturating_sub(1)).cloned()
            } else {
                state
                    .endpoints
                    .iter()
                    .find(|endpoint| endpoint.id == *arg || endpoint.name == *arg)
                    .cloned()
            };
            let Some(endpoint) = endpoint else {
                state.push_error("Provider not found. Run /provider list.");
                return;
            };
            match provider::remove_provider(&state.database, &endpoint.id) {
                Ok(()) => {
                    state.refresh_endpoints(false);
                    state.push_system(format!("Removed provider {}", endpoint.name));
                }
                Err(error) => state.push_error(format!("Could not remove provider: {error}")),
            }
        }
        _ => state.push_error("Usage: /provider [list|add ...|remove <number>]"),
    }
}

fn api_key_or_placeholder(value: &str) -> &str {
    if value == "-" {
        "-"
    } else {
        "<api_key>"
    }
}
