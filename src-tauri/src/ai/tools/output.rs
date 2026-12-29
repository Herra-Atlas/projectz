//! Caps on what a tool may return to the model.
//!
//! Two separate limits, because they solve different problems:
//!
//! - [`MAX_TOOL_OUTPUT`] bounds any single tool result. `run_terminal` can
//!   legitimately produce megabytes; the model cannot read them, and the
//!   context window cannot hold them.
//! - Truncation keeps the **head and tail**, not just the head. A build error,
//!   a failing test and a compiler diagnostic all appear at the end, so a
//!   head-only cap spends the entire budget on the part that was already fine.

use std::sync::{OnceLock, RwLock};

use serde_json::Value;

/// Largest tool result passed to the model, in characters.
///
/// Roughly 7k tokens. Large enough for a real source file or a useful error
/// dump, small enough that several tools in one round do not crowd out the
/// conversation. This is the default; the live value comes from Settings →
/// Model → Main model → Tool limits.
pub const MAX_TOOL_OUTPUT: usize = 28_000;

/// The caps a tool call is measured against, from the user's settings.
///
/// One record rather than four constants: the limits travel together, and a
/// tool that reads one while a second caller reads another is how the panel and
/// the model would end up disagreeing about what was actually sent.
#[derive(Clone, Copy, Debug)]
pub struct ToolLimits {
    /// Any tool's result when it has no more specific cap.
    pub output: usize,
    /// One `read_file` window.
    pub read_file: usize,
    /// A deliberate `read_file` with `full: true`.
    pub read_file_full: usize,
    /// A terminal command's combined output.
    pub terminal: usize,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            output: MAX_TOOL_OUTPUT,
            read_file: 26_000,
            read_file_full: 300_000,
            terminal: MAX_TOOL_OUTPUT,
        }
    }
}

impl ToolLimits {
    /// Reads the stored `app.preferences` record.
    ///
    /// Missing or malformed values read as the defaults: a record written before
    /// this existed must not lower a limit to zero, which would make every tool
    /// return nothing. Values are clamped to the same bounds the settings page
    /// uses.
    pub fn parse(stored: Option<&Value>) -> Self {
        let default = Self::default();
        let number = |key: &str, fallback: usize| -> usize {
            stored
                .and_then(|value| value.get(key))
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
                .map(|value| value.clamp(1_000.0, 10_000_000.0) as usize)
                .unwrap_or(fallback)
        };
        Self {
            output: number("toolOutputChars", default.output),
            read_file: number("readFileChars", default.read_file),
            read_file_full: number("readFileFullChars", default.read_file_full),
            terminal: number("terminalChars", default.terminal),
        }
    }
}

/// The live limits, set by the runtime at the start of a run.
///
/// A process-wide value rather than a parameter on every tool: the limits are
/// installation-wide settings, every run in this process shares them, and a tool
/// executor is a plain `fn` that already carries a `ToolContext` for the things
/// that differ per call. `RwLock` because a tool reads it on every call and the
/// runtime writes it once per run.
static LIMITS: OnceLock<RwLock<ToolLimits>> = OnceLock::new();

fn limits_store() -> &'static RwLock<ToolLimits> {
    LIMITS.get_or_init(|| RwLock::new(ToolLimits::default()))
}

/// Publishes the settings a run should use. Called once per run.
pub fn set_limits(limits: ToolLimits) {
    if let Ok(mut current) = limits_store().write() {
        *current = limits;
    }
}

/// The limits in force.
pub fn limits() -> ToolLimits {
    limits_store()
        .read()
        .map(|limits| *limits)
        .unwrap_or_default()
}

/// The cap for one tool's result.
pub fn cap_for(tool: &str) -> usize {
    let limits = limits();
    match tool {
        "read_file" => limits.read_file,
        "run_terminal" | "terminal_output" => limits.terminal,
        _ => limits.output,
    }
}

/// Whether this call asked for a result the shared cap must not cut.
///
/// One exception exists, and it is defined in one place because two callers have
/// to agree about it: the registry decides whether to truncate, and the
/// transcript decides what to keep for the next turn. A second copy of this rule
/// is precisely how the model would be handed a whole file while its own record
/// of having read it held only the first window.
///
/// The tool bounds itself (`file::FULL_READ_CHAR_BUDGET`), so lifting the cap here
/// does not lift the bound -- it only stops this layer cutting the middle out of a
/// result that was deliberately asked for whole.
pub fn is_uncapped(tool: &str, arguments: &Value) -> bool {
    tool == super::file::READ_FILE.name && super::file::is_full(arguments)
}

/// Fraction of the budget kept from the end when truncating.
const TAIL_RATIO: f64 = 0.4;

/// Shortens a tool result to [`MAX_TOOL_OUTPUT`], keeping head and tail.
///
/// See [`truncate_within`] for the behaviour; this is the model-facing budget,
/// named separately because the two callers mean different things by their caps.
/// Kept for the tests, which state the behaviour of the shared cap without a
/// tool name. Live calls use [`truncate_for`].
#[allow(dead_code)]
pub fn truncate(text: String) -> String {
    truncate_within(&text, limits().output)
}

/// Shortens one tool's result to its own cap.
///
/// A file read and a terminal command are capped separately because they cost
/// different amounts to redo: re-reading a file is cheap, re-running a build is
/// not, so a user who lowers one should not lower the other.
pub fn truncate_for(tool: &str, text: String) -> String {
    truncate_within(&text, cap_for(tool))
}

/// Shortens text to `limit`, keeping head and tail.
///
/// The elision marker is explicit about what happened rather than silently
/// dropping the middle, so a model that sees the marker knows there is more and
/// can ask for a narrower slice instead of assuming the file ended.
///
/// Takes a slice rather than a `String` because a second caller already has one
/// it is borrowing, and taking ownership would mean cloning the whole result to
/// cap it.
pub fn truncate_within(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }

    let mut all = text.chars();
    let total = text.chars().count();
    let head_budget = (limit as f64 * (1.0 - TAIL_RATIO)) as usize;
    let tail_budget = limit - head_budget;

    let head = all.by_ref().take(head_budget).collect::<String>();
    let tail = all.rev().take(tail_budget).collect::<String>();
    let dropped = total.saturating_sub(head_budget + tail_budget);

    format!(
        "{head}\n\n[... {dropped} characters omitted from the middle. \
         Re-run with a narrower range or a filter to see the rest. ...]\n\n{}",
        tail.chars().rev().collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_result_is_returned_untouched() {
        let text = "hello".to_string();
        assert_eq!(truncate(text.clone()), text);
    }

    #[test]
    fn a_result_at_exactly_the_limit_is_untouched() {
        let text = "a".repeat(MAX_TOOL_OUTPUT);
        assert_eq!(truncate(text.clone()), text);
    }

    #[test]
    fn truncation_keeps_the_tail_where_errors_are() {
        // The whole point: a head-only cap would discard the error entirely.
        let text = format!("{}{}", "h".repeat(MAX_TOOL_OUTPUT), "FATAL: build failed");
        let capped = truncate(text);
        assert!(capped.contains("FATAL: build failed"), "tail was lost");
        assert!(capped.starts_with('h'), "head was lost");
    }

    #[test]
    fn the_marker_says_how_much_was_omitted() {
        let text = "x".repeat(MAX_TOOL_OUTPUT * 2);
        let capped = truncate(text);
        assert!(capped.contains("omitted from the middle"), "{capped}");
    }

    #[test]
    fn truncation_counts_characters_not_bytes() {
        // Byte-based limits split multi-byte characters and would panic on a
        // char boundary; this input is far over the limit in both measures.
        let text = "ä".repeat(MAX_TOOL_OUTPUT);
        let capped = truncate(text);
        assert!(capped.chars().count() <= MAX_TOOL_OUTPUT + 200);
        assert!(capped.contains('ä'));
    }
}
