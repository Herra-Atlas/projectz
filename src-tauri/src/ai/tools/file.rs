//! Reading files from the workspace.
//!
//! Line numbers are included because a model that needs to refer to a specific
//! line has to be able to name it, and "near the top of the file" is not a
//! usable pointer once the next edit shifts everything down by a line. They are
//! what [`super::write::edit_lines`] takes as its arguments, so the format is
//! not decoration -- it is the contract between reading and editing.
//!
//! # Path safety
//!
//! Paths are resolved against the workspace root and a resolved path outside it
//! is refused. This is the only barrier between a model and the whole disk, so
//! it is checked after symlink resolution rather than on the string the caller
//! passed -- a path that looks contained can still resolve out of the tree.
//!
//! Refusal happens here as well as in the permission policy. A gate the tool can
//! forget is not a gate, and the two can disagree about what is safe; the
//! stricter of the two applies.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::{ToolContext, ToolSpec};

/// Workspace-relative paths never resolve above the workspace.
///
/// There is no `-` escape and no absolute-path form: a model that must read
/// something outside the workspace has no way to ask for it here, which is the
/// intended behaviour. Adding one would need a deliberate decision rather than a
/// path parser that happens to accept `..`.
pub const READ_FILE: ToolSpec = ToolSpec {
    name: "read_file",
    description: "Read a text file from the workspace. Returns the content with line numbers, \
                  one line per numbered row. A long file is returned in windows: the result \
                  states the range it covers and the `offset` that reaches the next part, so \
                  use offset and limit to page through a large file rather than asking for all \
                  of it. When a question is about the whole file -- a refactor, a review, a full \
                  audit -- pass `full: true` instead and the file arrives in one result. Reading \
                  is preferred over guessing a file's contents.",
    parameters: r#"{
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to the file, relative to the workspace root. Absolute paths are not accepted."
            },
            "offset": {
                "type": "integer",
                "description": "1-based line number to start from. Omit to start at the first line. Use the offset named at the end of a window to continue where it stopped."
            },
            "limit": {
                "type": "integer",
                "description": "Number of lines to return. Defaults to 2000. A window that would be too large to send stops early and says where to continue, so a big limit is safe to ask for."
            },
            "full": {
                "type": "boolean",
                "description": "Return the whole file instead of a window, for when the question needs all of it. Costs far more context than a window, so use it deliberately. Cannot be combined with offset or limit; a file above the size ceiling is refused rather than cut."
            }
        },
        "required": ["path"],
        "additionalProperties": false
    }"#,
    effect: super::Effect::Read,
    // A file read is not a command line, so the permission policy has nothing to
    // classify here. Its safety comes from the path containment check in `run`,
    // not from inspecting text.
    command_argument: None,
    execute: |arguments, context| {
        // Reading a plain file is synchronous, but a document has to be extracted
        // and an image has to be shown to a vision model, so the executor is async
        // and this future is the one place those three paths meet.
        Box::pin(async move {
            let root = require_workspace()?;
            read(arguments, root, context).await
        })
    },
};

/// Reads whatever kind of file the path names.
///
/// Three kinds: an image goes to a vision model, a document has its text layer
/// pulled out, and anything else is read as text by [`run`]. The order matters --
/// image before document, because an image is never a document, and both before
/// the text path, which would otherwise try to decode a PDF as UTF-8.
async fn read(arguments: Value, root: PathBuf, context: ToolContext) -> Result<String, String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("read_file requires a string `path`")?
        .to_string();
    let resolved = resolve_within(&root, &path)?;

    if let Some(media_type) = crate::documents::image_media_type(&resolved) {
        return describe_image(&resolved, media_type, &context).await;
    }
    if let Some(document) = crate::documents::extract(&resolved) {
        refuse_conflicting_window(&arguments)?;
        let text = document?;
        // The offset and limit apply to the extracted text, so a long document is
        // paged the same way a long source file is -- through the same window
        // function, so both say where to continue in the same words. `full` reads
        // the extracted text whole, so the ceiling is measured against the prose
        // the model receives rather than the bytes the document sits in.
        let rendered = if is_full(&arguments) {
            whole_file(&text, &path)?
        } else {
            let offset = positive_usize(arguments.get("offset"), "offset")?.unwrap_or(1);
            let limit = Some(
                positive_usize(arguments.get("limit"), "limit")?.unwrap_or(DEFAULT_READ_LINES),
            );
            read_slice(&text, offset, limit)
        };
        return Ok(format!("[Text extracted from {path}]\n\n{rendered}"));
    }
    run(arguments, root)
}

/// Whether this call asked for the whole file.
///
/// The normal read is bounded twice -- by [`READ_CHAR_BUDGET`] here and by the
/// shared tool-output cap one level up -- so a large file is delivered in
/// windows. That is the right default: it is cheaper, and it always leaves the
/// caller a way to reach the rest. It is not the only request worth answering.
/// "Refactor this module", "review this file" and "what does this file do" are
/// questions about all of it, and paging through four windows to answer one of
/// them spends four calls and a round trip each.
///
/// So `full` is the deliberate opt-in, and both caps are lifted for exactly this
/// call. It is a request rather than a guarantee: [`FULL_READ_CHAR_BUDGET`] still
/// refuses a file no single result can carry, because a result that size that
/// arrives cut in half is worse than a refusal -- the model would be reasoning
/// over a file with a hole it cannot see.
pub fn is_full(arguments: &Value) -> bool {
    arguments
        .get("full")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Refuses `full` beside `offset` or `limit`.
///
/// The two are different requests, and resolving them -- one silently winning --
/// is how a caller ends up holding half a file believing it asked for all of it.
/// `write_document` refuses `content` beside `source` for the same reason.
fn refuse_conflicting_window(arguments: &Value) -> Result<(), String> {
    if !is_full(arguments) {
        return Ok(());
    }
    let named = ["offset", "limit"].into_iter().find(|field| {
        // A `null` is how a model that names every field says "not this one", so
        // it is absent rather than a conflict -- the same reading every other
        // argument here takes.
        arguments.get(*field).is_some_and(|value| !value.is_null())
    });
    match named {
        Some(field) => Err(format!(
            "`full` reads the whole file, so `{field}` cannot be sent with it. Send `full` on its \
             own, or use `offset` and `limit` to page through the file."
        )),
        None => Ok(()),
    }
}

/// The question a read of an image asks the vision model.
///
/// It asks for the text *and* the picture because an image handed to this tool is
/// usually a screenshot, and a description that omits what it says is useless to
/// a model trying to act on it.
const IMAGE_QUESTION: &str = "Describe this image in full for another program that cannot see it. \
Include every piece of text it contains, verbatim, and describe the layout and anything a viewer \
would notice — errors, diagrams, UI state.";

/// Reads an image by showing it to the vision model the user chose.
async fn describe_image(
    resolved: &Path,
    media_type: &str,
    context: &ToolContext,
) -> Result<String, String> {
    // The vision model is resolved by the runtime and carried on the run, because
    // a tool has no model registry. Absent means the user has not chosen one.
    let Some((endpoint, model)) = context
        .run
        .as_ref()
        .and_then(|run| run.vision_model.clone())
    else {
        return Err(
            "This is an image and no vision model is set, so it cannot be read. Ask the user to \
             choose a vision model in Settings, then read it again."
                .to_string(),
        );
    };
    let bytes = std::fs::read(resolved)
        .map_err(|error| format!("Could not read {}: {error}", resolved.display()))?;
    let name = resolved
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| resolved.display().to_string());
    let description =
        super::vision::describe_image(&endpoint, &model, &bytes, media_type, IMAGE_QUESTION)
            .await?;
    Ok(format!("[{name} — seen by {model}]\n\n{description}"))
}

/// The root every relative path is resolved against.
///
/// A thin name over [`super::workspace::root`], kept because every tool calls it
/// and `workspace::root` reads as a verb where a tool wants a noun. The value is
/// the folder the user picked, not the process's launch directory -- see
/// [`super::workspace`] for why that distinction is load-bearing.
pub fn workspace() -> Option<PathBuf> {
    super::workspace::root()
}

/// The root, or the reason there isn't one.
///
/// The shape every tool wants, which is why it exists rather than each tool
/// unwrapping the `Option` itself. Turning "no workspace" into a tool *result*
/// rather than a panic is the point: the loop reports a failing tool's text back
/// to the model as its answer and carries on, so the model is told to ask the
/// user to open a folder instead of the run dying.
pub fn require_workspace() -> Result<PathBuf, String> {
    workspace().ok_or_else(|| NO_WORKSPACE.to_string())
}

/// The message a tool gives when no workspace is open.
///
/// One string for every tool, so the model is told the same thing regardless of
/// which tool it reached for. It names the fix rather than just the refusal: a
/// model told "no workspace" alone may report that to the user as though nothing
/// could be done, whereas one told a folder can be opened will say so usefully.
pub const NO_WORKSPACE: &str =
    "No workspace is open, so there is no folder to read or write in. Ask the user to open a \
     folder first. Do not guess a path and do not suggest one.";

fn run(arguments: Value, root: PathBuf) -> Result<String, String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("read_file requires a string `path`")?;
    refuse_conflicting_window(&arguments)?;
    let full = is_full(&arguments);
    let offset = positive_usize(arguments.get("offset"), "offset")?.unwrap_or(1);
    // A limit the caller did not ask for is not "no limit". Reading a whole
    // 5,000-line file spends the entire context window on material the model
    // then has to skip, and the shared output cap would then cut the *middle*
    // out of it -- so the model would receive the head and the tail with a hole
    // between them and no way to ask for what was missing. A bounded default
    // that reports what it withheld is both cheaper and more honest: the model
    // can page to the region it actually wants. `full` is the one deliberate way
    // to say the whole file is the thing being asked about.
    let limit =
        Some(positive_usize(arguments.get("limit"), "limit")?.unwrap_or(DEFAULT_READ_LINES));

    let resolved = resolve_within(&root, path)?;
    // A ceiling before the read, not after it. A windowed read used to load and
    // index the whole file even when it was going to return ten lines, so a large
    // log cost its own size again in line offsets -- and a non-UTF-8 file was
    // allocated in full before being refused. The refusal names the tools that can
    // reach into a file this size, so it is a redirection rather than a dead end.
    let meta = std::fs::metadata(&resolved)
        .map_err(|error| format!("Could not read {}: {error}", resolved.display()))?;
    if meta.len() > MAX_TEXT_BYTES {
        return Err(format!(
            "{} is {:.1} MB, over the {} MB limit for a text read. Use grep to find the lines you \
             need, or run_terminal with Get-Content -Tail to read the end of it.",
            resolved.display(),
            meta.len() as f64 / (1024.0 * 1024.0),
            MAX_TEXT_BYTES / (1024 * 1024)
        ));
    }
    // A whole read has its own, far tighter ceiling, and it is checked in bytes
    // *before* the file is loaded: the character check below is exact, but it
    // costs a read of whatever it is judging, and a file this far over the budget
    // cannot fit it whatever it contains. Four bytes per character is the widest
    // UTF-8 can be, so passing this gate is necessary rather than sufficient.
    if full && meta.len() > (full_read_budget() as u64) * 4 {
        return Err(format!(
            "{} is {:.1} MB, larger than a single whole read can carry. Read it in windows with \
             `offset` and `limit`, or use grep to find the lines you need.",
            resolved.display(),
            meta.len() as f64 / (1024.0 * 1024.0)
        ));
    }
    let body = std::fs::read_to_string(&resolved).map_err(|error| {
        // Named for what it is, because the raw OS error reads as a bug in the
        // app: a UTF-16 or binary file is not text, and no amount of re-reading
        // it as text will work. The fix is a different tool, not a narrower range.
        if error.kind() == std::io::ErrorKind::InvalidData {
            format!(
                "{} is not UTF-8 text, so it cannot be read as a file. It may be binary, or \
                 text in another encoding (UTF-16 is common on Windows).",
                resolved.display()
            )
        } else {
            format!("Could not read {}: {error}", resolved.display())
        }
    })?;

    if full {
        return whole_file(&body, path);
    }
    Ok(read_slice(&body, offset, limit))
}

/// Lines returned by a read that named no `limit`.
///
/// Roughly the same shape as the largest window a model will usefully read in
/// one call -- a long file's worth of context, rather than the whole file. Not
/// a hard limit: an explicit `limit` above this is honoured, because a caller
/// that asked for 4,000 lines meant it and the answer should be a window, not a
/// refusal.
const DEFAULT_READ_LINES: usize = 2_000;

/// Largest text file a read will load.
///
/// The same order as the document reader's ceiling, and far above any source file
/// a person reads. Above it the whole-file index is the problem rather than the
/// window: refusing names the two tools that can work inside it instead.
const MAX_TEXT_BYTES: u64 = 32 * 1024 * 1024;

/// Largest whole-file result a `full` read will return, in characters.
///
/// Roughly 75k tokens of numbered text. The window is the normal answer to a
/// large file, so this exists for the case where the whole of it is the question
/// -- and it has to be several times the window to be worth having. It is still
/// a ceiling rather than an absence of one: a result larger than this that
/// arrived cut would leave the model reading a file with a hole it cannot page
/// out of, so a file over the line is refused by name with its size and the way
/// to reach the rest.
///
/// Measured on what is *sent* -- the content plus its line numbering -- because
/// the numbering is part of the request. A 165k-character file fits with room to
/// spare, which is the size the feature exists for; a pathological file of
/// twenty thousand one-character lines does not, and is refused rather than
/// expanded to a size nobody asked for.
const FULL_READ_CHAR_BUDGET: usize = 300_000;

/// The same ceiling in bytes, for the check that runs before the file is loaded.
///
/// Four bytes is the widest one UTF-8 character can be, so a file over this many
/// bytes is over the character budget whatever it contains -- which makes the
/// refusal cheap, and leaves the exact count to the check after the read.
#[allow(dead_code)]
const FULL_READ_BYTE_CEILING: u64 = (FULL_READ_CHAR_BUDGET as u64) * 4;

/// Renders the whole file, or refuses it by name.
///
/// The last thing between a `full` request and the request body: numbered, with
/// no window trailer, because there is nothing withheld to point at. The size
/// includes the line numbering, because the numbering is part of what is sent --
/// a file of exactly the budget would otherwise arrive just over it.
fn whole_file(body: &str, label: &str) -> Result<String, String> {
    let budget = full_read_budget();
    let lines = body.lines().count();
    let size = body.chars().count();
    if size + lines * LINE_OVERHEAD > budget {
        return Err(format!(
            "{label} is {size} characters over {lines} lines, past the {budget} \
             character ceiling for a single whole read. Read it in windows with `offset` and \
             `limit` instead: the first window names the offset that continues it."
        ));
    }
    Ok(numbered_slice(body, 1, None))
}

/// The live window budget, from Settings.
///
/// A function rather than the constant so a change applies to the next call
/// without restarting the app.
fn read_budget() -> usize {
    super::output::limits().read_file.max(1)
}

/// The live whole-read budget, from Settings.
fn full_read_budget() -> usize {
    super::output::limits().read_file_full.max(1)
}

/// List a directory's entries.
pub const LIST_DIR: ToolSpec = ToolSpec {
    name: "list_dir",
    description:
        "List the files and folders in a workspace directory. Use this to find out what is \
                  there before reading a specific file, or to see the shape of a project.",
    parameters: r#"{
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Directory to list, relative to the workspace root. Defaults to the workspace root."
            }
        },
        "required": [],
        "additionalProperties": false
    }"#,
    effect: super::Effect::Read,
    command_argument: None,
    execute: |arguments, context| {
        let _ = &context;
        super::blocking(move || require_workspace().and_then(|root| list_dir(arguments, root)))
    },
};

/// Largest number of entries one listing returns.
///
/// 100 rather than 500. Past a hundred entries a listing stops answering "what
/// is this folder for" and starts costing a turn per screenful, so the entries
/// the model actually wanted are the ones it has to go back and narrow for.
/// The cap is reported in the output ("N of M entries") and points at
/// `grep`, so hitting it reads as a direction rather than as a wall.
const MAX_ENTRIES: usize = 100;

fn list_dir(arguments: Value, root: PathBuf) -> Result<String, String> {
    // An absent path means the workspace root, which is the common case and the
    // one a model exploring a project wants first.
    let requested = arguments
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .unwrap_or(".");
    let resolved = resolve_within(&root, requested)?;

    let mut entries = std::fs::read_dir(&resolved)
        .map_err(|error| format!("Could not list {}: {error}", resolved.display()))?
        .map(|entry| {
            entry.map(|entry| {
                // A directory's size is meaningless and its link count varies, so
                // only files report one. `file_type` falls back to a read rather
                // than assuming, because guessing wrong would mark a file as a
                // folder in the one place a model is reading the shape.
                let is_dir = entry
                    .file_type()
                    .map(|kind| kind.is_dir())
                    .unwrap_or_else(|_| resolved.join(entry.file_name()).is_dir());
                let name = entry.file_name().to_string_lossy().into_owned();
                let size = (!is_dir)
                    .then(|| entry.metadata().ok().map(|meta| meta.len()))
                    .flatten();
                (name, is_dir, size)
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Could not list {}: {error}", resolved.display()))?;

    // Folders first, then alphabetical. A model reading this is looking for a
    // shape, and an order that shuffles between calls costs it a turn.
    entries.sort_by(|left, right| {
        right
            .1
            .cmp(&left.1)
            .then_with(|| left.0.to_lowercase().cmp(&right.0.to_lowercase()))
    });

    let total = entries.len();
    let shown = total.min(MAX_ENTRIES);
    let mut out = String::new();
    if shown == 0 {
        out.push_str("The directory is empty.");
        return Ok(out);
    }
    for (name, is_dir, size) in &entries[..shown] {
        match (is_dir, size) {
            (true, _) => out.push_str(&format!("{name}/\n")),
            (false, Some(bytes)) => out.push_str(&format!("{name}  ({bytes} bytes)\n")),
            (false, None) => out.push_str(&format!("{name}\n")),
        }
    }
    out.push_str(&format!("\n{shown} of {total} entries"));
    if total > shown {
        out.push_str(". Narrow with grep or glob rather than listing a larger directory.");
    }
    Ok(out)
}

/// Reads a positive `usize` from an optional argument.
///
/// Zero and negative values are rejected rather than clamped. A `limit` of zero
/// means "return nothing", which is never what a model asking for a slice meant,
/// and silently returning the whole file instead would be worse than an error.
fn positive_usize(value: Option<&Value>, field: &str) -> Result<Option<usize>, String> {
    match value {
        // An explicit `null` is how a model that names every field says "not this
        // one", and the rest of the app already reads it that way -- the tool
        // cache keys it as an absent argument. Refusing it only here made the same
        // written call a cache hit when repeated and an error when first made.
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => {
            let parsed = number
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| format!("`{field}` must be a positive whole number"))?;
            if parsed == 0 {
                return Err(format!("`{field}` must be at least 1"));
            }
            Ok(Some(parsed))
        }
        Some(_) => Err(format!("`{field}` must be a number")),
    }
}

/// Resolves a workspace-relative path, refusing anything that escapes.
///
/// Checks the path component-by-component *and* re-checks after symlink
/// resolution: a `link` inside the workspace pointing at `/etc` passes the first
/// test and fails the second.
pub(crate) fn resolve_within(root: &Path, requested: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(requested);
    if candidate.is_absolute() || candidate.has_root() {
        return Err(format!(
            "{requested} must be relative to the workspace root, not an absolute path"
        ));
    }
    if candidate
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!(
            "{requested} points outside the workspace. Paths may not contain `..`"
        ));
    }

    let joined = root.join(candidate);
    // `canonicalize` fails when the file does not exist yet. Resolving the
    // deepest existing ancestor and re-appending the rest still catches a
    // symlinked parent directory, which is the case that matters.
    let existing = deepest_existing_ancestor(&joined);
    let canonical_root = root
        .canonicalize()
        .map_err(|error| format!("Workspace root is unreadable: {error}"))?;
    let canonical_existing = existing
        .canonicalize()
        .map_err(|error| format!("Could not resolve {}: {error}", existing.display()))?;

    if !canonical_existing.starts_with(&canonical_root) {
        return Err(format!(
            "{requested} resolves outside the workspace and was refused"
        ));
    }
    Ok(joined)
}

/// The longest prefix of `path` that exists on disk, plus the missing remainder.
fn deepest_existing_ancestor(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    // Bounded by the path's own components, so this terminates even on a path
    // that does not exist at all.
    while !existing.exists() {
        let Some(name) = existing.file_name().map(std::ffi::OsString::from) else {
            return path.to_path_buf();
        };
        tail.push(name);
        if !existing.pop() {
            return path.to_path_buf();
        }
    }
    existing
}

/// Largest a read's window may be, in characters.
///
/// Deliberately below [`super::output::MAX_TOOL_OUTPUT`], so a window this tool
/// produced always survives the shared cap -- trailer included. That is the whole
/// point of bounding it here: the shared cap keeps the head *and the tail* and
/// drops what is between them, which for a read means the model is handed the top
/// of a file, the bottom of a file, and no way to ask about the middle. A window
/// that stops on a line boundary and names the `offset` that continues it can
/// always be finished off in one more call.
// The default window, kept for tests and for the documentation above. The live
// value is `super::output::limits().read_file`.
#[allow(dead_code)]
const READ_CHAR_BUDGET: usize = 26_000;

/// Room for the line number, the tab and the newline of one row.
///
/// The budget is about characters of *content*; this keeps a row's own numbering
/// from counting against it, so the arithmetic stays about the file. Eight digits
/// of line number plus a tab and a newline, rounded up.
const LINE_OVERHEAD: usize = 12;

/// Renders a line-numbered window of a file that fits [`READ_CHAR_BUDGET`].
///
/// The bounded counterpart to [`numbered_slice`], and the one the read path uses.
/// Two differences, and both matter to a caller that has to page:
///
/// - It stops early on **characters**, not only lines, because a line count is not
///   a size: 2,000 lines of prose and 2,000 lines of minified JavaScript are two
///   very different requests, and only the second reaches the shared cap.
/// - The trailer names the **next offset**, so continuing is one call rather than
///   an inference from the range already shown.
///
/// A single line longer than the whole budget is cut inside itself and says so.
/// That is the one case paging cannot reach -- `offset` and `limit` address whole
/// lines -- so it is stated rather than left as a silent gap.
fn read_slice(body: &str, offset: usize, limit: Option<usize>) -> String {
    let budget = read_budget();
    let lines: Vec<&str> = body.lines().collect();
    let total = lines.len();
    let start = offset.saturating_sub(1).min(total);
    // An explicit limit is a wish, not a contract: a caller that asks for 4,000
    // lines gets as many as fit and is told where to continue, rather than a
    // refusal or a file with its middle missing.
    let wanted = limit.unwrap_or(total);

    let mut out = String::new();
    // Tracked as it goes rather than measured from `out` each round, so a long
    // window costs one pass over the file instead of one per line.
    let mut used = 0usize;
    let mut end = start;
    while end < total && end - start < wanted {
        let line = lines[end];
        let cost = line.chars().count() + LINE_OVERHEAD;
        if cost > budget {
            if end == start {
                // The first line alone is over budget, so there is no window to
                // give: show what fits and name the tool that can find a point
                // inside it, because no offset can.
                let taken = budget.saturating_sub(LINE_OVERHEAD);
                let head: String = line.chars().take(taken).collect();
                out.push_str(&format!("{}\t{head}\n", end + 1));
                out.push_str(&format!(
                    "\n[line {} is {} characters, longer than one read can carry; showing its \
                     first {taken}. Use grep to find what you need inside it.]\n",
                    end + 1,
                    line.chars().count()
                ));
                return out;
            }
            break;
        }
        if used + cost > budget && end > start {
            break;
        }
        out.push_str(&(end + 1).to_string());
        out.push('\t');
        out.push_str(line);
        out.push('\n');
        used += cost;
        end += 1;
    }

    if out.is_empty() {
        return if body.is_empty() {
            "The file is empty.".to_string()
        } else {
            format!("The file has {total} lines, none at or after {offset}.")
        };
    }
    if end < total {
        out.push_str(&format!(
            "\n[showing lines {}-{} of {total}. Read more with offset={}.]\n",
            start + 1,
            end,
            end + 1
        ));
    }
    out
}

/// Renders a line-numbered slice of a file.
///
/// Public because [`super::write::EDIT_LINES`] reports a refused edit's current
/// lines in exactly this format: the model has to be able to read the corrected
/// numbers straight back out of the error, and a second rendering would drift
/// from the one its successful reads used.
///
/// The format is the one Codex and Claude Code use: the number, a tab, then the
/// line. Two reasons, and the second is the one that matters.
///
/// First, the number is on the **left**, where a model's own training put it.
/// The earlier rendering right-aligned the number *within its column*, which read
/// as numbers sitting on the right of the content, and every harness convention
/// contradicts it.
///
/// Second -- and this is the actual argument -- a tab-separated number is a
/// clean re-parse. Given the rows back, the exact source line is the text after
/// the first tab, with no separator character to strip out of the content. With
/// a ` | ` separator the model has to know which character is the delimiter
/// before it can trust a line it read, and a source file that legitimately
/// contains ` | ` in a table makes that guess wrong. One tab, always ours,
/// never the file's.
///
/// Left-aligned rather than padded, and deliberately: padding exists so columns
/// line up visually, but a padded number is no longer the number, and the whole
/// value of printing it is that `edit_lines` can read it straight back. The
/// transcript renders these in a monospace face, where alignment is free.
///
/// A trailing newline is dropped so the last line is not reported as an extra
/// blank one.
pub fn numbered_slice(body: &str, offset: usize, limit: Option<usize>) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let start = offset.saturating_sub(1).min(lines.len());
    let end = limit
        .map(|limit| (start + limit).min(lines.len()))
        .unwrap_or(lines.len());

    let mut out = String::new();
    for (index, line) in lines[start..end].iter().enumerate() {
        out.push_str(&(start + index + 1).to_string());
        out.push('\t');
        out.push_str(line);
        out.push('\n');
    }
    if out.is_empty() {
        return if body.is_empty() {
            "The file is empty.".to_string()
        } else {
            format!(
                "The file has {len} lines, none at or after {offset}.",
                len = lines.len()
            )
        };
    }

    // Say what was withheld, because a truncated read that looks complete is
    // worse than one that admits it stopped.
    if end < lines.len() {
        out.push_str(&format!(
            "\n[showing lines {start}-{end} of {}]\n",
            lines.len(),
            start = start + 1
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A unique temporary directory for one test.
    ///
    /// The counter is what makes this safe: `cargo test` runs these in parallel
    /// threads inside one process, so a directory named only after the process
    /// id was shared by every test and each one deleted the others' files
    /// mid-run.
    fn temp_root() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("projectz-read-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    /// The number is the text before the first tab, and the line is everything
    /// after it.
    ///
    /// Pinned as a round-trip because it is the contract with `edit_lines`: a
    /// model that read line 43 is expected to be able to hand "line 43" straight
    /// back as an argument, and this is the half that makes that work.
    #[test]
    fn a_numbered_line_is_the_number_then_a_tab_then_the_source() {
        let rendered = numbered_slice("fn main() {}", 1, None);
        assert_eq!(rendered, "1\tfn main() {}\n");
    }

    /// The separator is a tab and only a tab.
    ///
    /// The pipe form is what this replaced, and it cost a real failure: content
    /// that legitimately contains the separator makes the split ambiguous, so
    /// the model cannot trust a line it just read. A tab cannot appear at the
    /// start of a source line in any file this app would open.
    #[test]
    fn the_separator_is_a_tab_so_the_content_is_unambiguous() {
        let rendered = numbered_slice("a | b", 1, None);
        assert_eq!(rendered, "1\ta | b\n", "the pipe came back");
        assert!(!rendered.contains('|') || rendered.contains("a | b"));
    }

    /// The number is left-aligned, not padded.
    ///
    /// Padding is there so a column of numbers lines up visually, but a padded
    /// number is no longer the number, and the entire point of printing it is
    /// that `edit_lines` reads it back. It must parse as the integer on its own.
    #[test]
    fn the_number_is_not_padded_so_it_parses_back_as_an_integer() {
        let rendered = numbered_slice("one\ntwo\nthree", 1, None);
        for line in rendered.lines() {
            let (number, _) = line.split_once('\t').expect("a tab on every row");
            number
                .parse::<usize>()
                .unwrap_or_else(|_| panic!("{number:?} is not a bare integer"));
        }
        assert!(rendered.starts_with("1\tone"), "{rendered}");
        assert!(rendered.contains("\n3\tthree"), "{rendered}");
    }

    /// The number is the real line number, not a counter restarted at the slice.
    ///
    /// A read starting at offset 50 still has to name line 50, because that is
    /// the number the model will hand back to `edit_lines`. Renumbering from 1
    /// would make every edit after a paged read target the wrong place.
    #[test]
    fn a_sliced_read_still_names_the_real_line_numbers() {
        let body = (1..=100)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let out = numbered_slice(&body, 50, Some(2));
        assert!(out.starts_with("50\tline50"), "{out}");
        assert!(out.contains("51\tline51"), "{out}");
    }

    /// A read that withheld lines says so, naming the real range -- and the
    /// range it names is the one the numbers above it actually carry.
    #[test]
    fn the_withheld_range_matches_the_numbers_printed() {
        let body = (1..=40)
            .map(|n| format!("l{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let out = numbered_slice(&body, 5, Some(2));
        assert!(out.starts_with("5\tl5"), "{out}");
        assert!(out.contains("6\tl6"), "{out}");
        assert!(out.contains("showing lines 5-6 of 40"), "{out}");
    }

    #[test]
    fn an_unbounded_read_is_bounded_rather_than_returning_the_whole_file() {
        // The failure this prevents: an unbounded read of a large file gets cut
        // by the shared output cap, which keeps the head and the tail and drops
        // the middle. The model then has a hole in the file it cannot ask about.
        let root = temp_root();
        let body = (1..=DEFAULT_READ_LINES + 500)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(root.join("big.txt"), &body).expect("write");

        let out = run(json!({ "path": "big.txt" }), root.clone()).expect("read");
        assert!(out.contains("1\tline1"), "{out}");
        // It stopped early, said which range it covered, and named the offset that
        // reaches the rest. That is what makes the bound a window rather than a
        // hole: the model can always finish the file off in one more call.
        assert!(out.contains("showing lines 1-"), "{out}");
        assert!(
            out.contains(&format!("of {}", DEFAULT_READ_LINES + 500)),
            "{out}"
        );
        assert!(out.contains("Read more with offset="), "{out}");
        assert!(
            !out.contains("omitted from the middle"),
            "the shared cap cut the middle out: {out}"
        );
        // And the whole thing fits what the shared cap will pass through.
        assert!(
            out.chars().count() < super::super::output::MAX_TOOL_OUTPUT,
            "a read window must survive the shared cap: {}",
            out.chars().count()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The offset a window names is one the next read can actually use.
    ///
    /// The trailer is only worth printing if following it works, so the two are
    /// asserted together rather than separately.
    #[test]
    fn the_named_offset_reaches_the_lines_the_window_withheld() {
        let root = temp_root();
        let body = (1..=6_000)
            .map(|n| format!("line{n} padding padding padding padding"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(root.join("big.txt"), &body).expect("write");

        let first = run(json!({ "path": "big.txt" }), root.clone()).expect("read");
        let next = first
            .split("Read more with offset=")
            .nth(1)
            .and_then(|tail| tail.split('.').next())
            .expect("the window should name an offset")
            .parse::<usize>()
            .expect("the named offset should be a number");

        let second = run(json!({ "path": "big.txt", "offset": next }), root.clone()).expect("read");
        // The continued read starts exactly where the first stopped, with no line
        // lost between them.
        assert!(
            first.contains(&format!("{}\tline{}", next - 1, next - 1)),
            "{first}"
        );
        assert!(
            second.starts_with(&format!("{next}\tline{next}")),
            "{second}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_explicit_limit_is_honoured_when_it_fits() {
        // The bound is a default, not a refusal: a caller that asked for 100 lines
        // of a 100-line file gets all of them.
        let root = temp_root();
        let body = (1..=100)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(root.join("a.txt"), &body).expect("write");

        let out = run(json!({ "path": "a.txt", "limit": 100 }), root.clone()).expect("read");
        assert!(out.contains("100\tline100"), "{out}");
        assert!(!out.contains("showing lines"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A limit larger than one read can carry pages instead of failing.
    ///
    /// Asking for the whole of a large file is a reasonable thing for a model to
    /// do, and the answer is the first window plus where to continue -- not a
    /// refusal, and not a file with its middle missing.
    #[test]
    fn a_limit_too_large_for_one_read_pages_instead_of_holing() {
        let root = temp_root();
        let total = 9_000;
        let body = (1..=total)
            .map(|n| format!("line{n} some real content on the line"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(root.join("big.txt"), &body).expect("write");

        let out = run(json!({ "path": "big.txt", "limit": total }), root.clone()).expect("read");
        assert!(out.starts_with("1\t"), "{out}");
        assert!(out.contains("Read more with offset="), "{out}");
        assert!(
            !out.contains("omitted from the middle"),
            "the shared cap cut the middle out: {out}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `full` returns the file the window would have withheld.
    ///
    /// The window exists for a reason, and this is the deliberate way past it:
    /// a question about the whole file gets the whole file in one result, with no
    /// trailer pointing at a part that is not there. The size is chosen well over
    /// the shared cap so the assertion proves the result is too large to have
    /// arrived through the ordinary path at all.
    #[test]
    fn full_returns_the_whole_file_past_the_read_budget() {
        let root = temp_root();
        let total = 2_000;
        let body = (1..=total)
            .map(|n| format!("line{n} padding padding padding padding padding"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(root.join("big.txt"), &body).expect("write");

        let out = run(json!({ "path": "big.txt", "full": true }), root.clone()).expect("read");
        assert!(out.starts_with("1\tline1 "), "{out}");
        assert!(out.contains(&format!("{total}\tline{total} ")), "{out}");
        assert!(
            !out.contains("showing lines"),
            "a whole read must not present itself as a window: {out}"
        );
        assert!(!out.contains("Read more with offset="), "{out}");
        assert!(
            out.chars().count() > super::super::output::MAX_TOOL_OUTPUT,
            "the fixture must be larger than the shared cap for this test to mean anything"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The size this feature exists for comes back whole.
    ///
    /// The ceiling is measured on the numbered result, so a file with many lines
    /// pays for its numbering too. This pins that a 165k-character file -- the
    /// case `full` was added for -- is comfortably inside it, rather than refused
    /// by an overhead rule nobody asked for.
    #[test]
    fn a_file_of_the_size_the_feature_exists_for_comes_back_whole() {
        let root = temp_root();
        let line = "the quick brown fox jumps over the lazy dog, twice over.";
        let lines = 165_000 / (line.len() + 1);
        let body = vec![line; lines].join("\n");
        std::fs::write(root.join("big.txt"), &body).expect("write");

        let out = run(json!({ "path": "big.txt", "full": true }), root.clone()).expect("read");
        assert!(
            out.contains(&format!("{lines}\t{line}")),
            "the last line should be present"
        );
        assert!(!out.contains("Read more with offset="), "not a window");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `full` is a whole-file request, so a window argument is refused rather
    /// than silently overridden.
    ///
    /// Resolving one in favour of the other is how a caller ends up holding half a
    /// file believing it asked for all of it -- the same rule `write_document`
    /// applies to `content` beside `source`.
    #[test]
    fn full_cannot_be_combined_with_offset_or_limit() {
        let root = temp_root();
        std::fs::write(root.join("a.txt"), "1\n2\n3\n").expect("write");

        for window in [json!({ "offset": 2 }), json!({ "limit": 1 })] {
            let mut arguments = window;
            arguments["path"] = json!("a.txt");
            arguments["full"] = json!(true);
            let error = run(arguments, root.clone()).expect_err("a conflict should be refused");
            assert!(error.contains("`full`"), "{error}");
            assert!(error.contains("cannot be sent with it"), "{error}");
        }
        // A null is how a model that names every field says "not this one", so it
        // is not a conflict.
        let out = run(
            json!({ "path": "a.txt", "full": true, "limit": Value::Null }),
            root.clone(),
        )
        .expect("a null limit is absent, not a conflict");
        assert!(out.contains("3\t3"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file larger than one result can carry is refused by name, not cut.
    ///
    /// The alternative -- return as much as fits -- is the hole this whole module
    /// exists to avoid: the model would read a file that appears complete and is
    /// not. The refusal states the size and the door that still works.
    #[test]
    fn full_refuses_a_file_past_its_ceiling_instead_of_cutting_it() {
        let root = temp_root();
        let body = "x".repeat(FULL_READ_CHAR_BUDGET + 100);
        std::fs::write(root.join("huge.txt"), &body).expect("write");

        let error = run(json!({ "path": "huge.txt", "full": true }), root.clone())
            .expect_err("a file past the ceiling cannot be returned whole");
        assert!(error.contains("ceiling"), "{error}");
        assert!(error.contains("offset"), "{error}");
        assert!(error.contains("limit"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// One line longer than a whole read is cut inside itself, and says so.
    ///
    /// This is the single case paging cannot reach -- offset and limit address
    /// whole lines -- so it is the one place a read has to withhold part of a
    /// line. Stating it is what keeps it from reading as the end of the line.
    #[test]
    fn a_single_line_too_long_for_one_read_is_cut_and_admits_it() {
        let root = temp_root();
        let huge = "x".repeat(80_000);
        std::fs::write(root.join("min.js"), format!("{huge}\n")).expect("write");

        let out = run(json!({ "path": "min.js" }), root.clone()).expect("read");
        assert!(out.starts_with("1\t"), "{out}");
        assert!(out.contains("longer than one read can carry"), "{out}");
        assert!(out.contains("Use grep"), "{out}");
        assert!(
            out.chars().count() < super::super::output::MAX_TOOL_OUTPUT,
            "the window must survive the shared cap: {}",
            out.chars().count()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reading_past_the_default_window_works() {
        // 2,000 is the *default* when no limit is given, not a ceiling. An agent
        // that wants lines 2000-2020 asks for them by offset and gets them --
        // otherwise the bound would refuse the exact region the model had just
        // been told about.
        let root = temp_root();
        let total = DEFAULT_READ_LINES + 100;
        let body = (1..=total)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(root.join("big.txt"), &body).expect("write");

        let out = run(
            json!({ "path": "big.txt", "offset": 2000, "limit": 21 }),
            root.clone(),
        )
        .expect("read");
        assert!(out.starts_with("2000\tline2000"), "{out}");
        assert!(out.contains("2020\tline2020"), "{out}");
        assert!(!out.contains("line1999"), "the window slipped backwards");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_a_file_with_line_numbers() {
        let root = temp_root();
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree").expect("write");
        let out = run(json!({ "path": "a.txt" }), root.clone()).expect("read");
        assert!(out.contains("1\tone"), "{out}");
        assert!(out.contains("3\tthree"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_offset_and_limit_return_just_that_window() {
        let root = temp_root();
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree\nfour\nfive").expect("write");
        let out = run(
            json!({ "path": "a.txt", "offset": 2, "limit": 2 }),
            root.clone(),
        )
        .expect("read");
        assert!(out.contains("2\ttwo"), "{out}");
        assert!(out.contains("3\tthree"), "{out}");
        assert!(!out.contains("one"), "{out}");
        assert!(out.contains("showing lines 2-3 of 5"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_file_says_so_rather_than_returning_nothing() {
        let root = temp_root();
        std::fs::write(root.join("empty.txt"), "").expect("write");
        let out = run(json!({ "path": "empty.txt" }), root).expect("read");
        assert!(out.contains("empty"), "{out}");
    }

    #[test]
    fn a_path_escaping_the_workspace_is_refused() {
        let root = temp_root();
        let error =
            run(json!({ "path": "../../etc/passwd" }), root.clone()).expect_err("must be refused");
        assert!(error.contains("outside"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_absolute_path_is_refused() {
        let root = temp_root();
        let error = run(json!({ "path": "/etc/passwd" }), root.clone()).expect_err("refused");
        assert!(error.contains("absolute"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_pointing_out_of_the_workspace_is_refused() {
        // The string-path check alone would pass this; only resolving first
        // catches it, which is why the check runs twice.
        let root = temp_root();
        let outside = temp_root().join("elsewhere");
        std::fs::create_dir_all(&outside).expect("dir");
        std::fs::write(outside.join("secret"), "sensitive").expect("write");
        std::os::unix::fs::symlink(&outside, root.join("link")).expect("symlink");

        let error =
            run(json!({ "path": "link/secret" }), root.clone()).expect_err("must be refused");
        assert!(error.contains("outside"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_file_is_reported_without_panicking() {
        let root = temp_root();
        let error = run(json!({ "path": "nope.txt" }), root.clone()).expect_err("missing");
        assert!(error.contains("nope.txt"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_path_argument_is_reported() {
        let root = temp_root();
        let error = run(json!({}), root.clone()).expect_err("no path");
        assert!(error.contains("path"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_zero_limit_is_rejected_rather_than_returning_nothing() {
        let root = temp_root();
        std::fs::write(root.join("a.txt"), "one").expect("write");
        let error =
            run(json!({ "path": "a.txt", "limit": 0 }), root.clone()).expect_err("zero limit");
        assert!(error.contains("at least 1"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_negative_offset_is_rejected() {
        let root = temp_root();
        std::fs::write(root.join("a.txt"), "one").expect("write");
        assert!(run(json!({ "path": "a.txt", "offset": -1 }), root.clone()).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_offset_past_the_end_says_so_instead_of_looking_empty() {
        let root = temp_root();
        std::fs::write(root.join("a.txt"), "one\ntwo").expect("write");
        let out = run(json!({ "path": "a.txt", "offset": 99 }), root.clone()).expect("read");
        assert!(out.contains("none at or after 99"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_limit_past_the_end_returns_what_exists() {
        let root = temp_root();
        std::fs::write(root.join("a.txt"), "one\ntwo").expect("write");
        let out = run(json!({ "path": "a.txt", "limit": 500 }), root.clone()).expect("read");
        assert!(out.contains("2\ttwo"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_listing_shows_folders_first_with_sizes_for_files() {
        let root = temp_root();
        std::fs::write(root.join("b.txt"), "hello").expect("write");
        std::fs::create_dir(root.join("a-dir")).expect("dir");
        std::fs::write(root.join("a-dir/inner.txt"), "x").expect("write");

        let out = list_dir(json!({}), root.clone()).expect("list");
        // The folder must come first, and its trailing slash is what tells a
        // model it is not a file.
        assert!(out.contains("a-dir/\n"), "{out}");
        assert!(out.contains("b.txt  (5 bytes)"), "{out}");
        let folder_at = out.find("a-dir/").expect("folder listed");
        let file_at = out.find("b.txt").expect("file listed");
        assert!(folder_at < file_at, "folders should sort first: {out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn listing_the_root_works_with_no_path_at_all() {
        let root = temp_root();
        std::fs::write(root.join("a.txt"), "x").expect("write");
        let out = list_dir(json!({}), root.clone()).expect("list root");
        assert!(out.contains("a.txt"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_directory_says_so_instead_of_returning_nothing() {
        let root = temp_root();
        let out = list_dir(json!({}), root.clone()).expect("list");
        assert!(out.contains("empty"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn listing_a_path_outside_the_workspace_is_refused() {
        let root = temp_root();
        let error = list_dir(json!({ "path": "../.." }), root.clone()).expect_err("refused");
        assert!(error.contains("outside"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn listing_a_missing_directory_is_reported_rather_than_panicking() {
        let root = temp_root();
        let error = list_dir(json!({ "path": "nope" }), root.clone()).expect_err("missing");
        assert!(error.contains("nope"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
