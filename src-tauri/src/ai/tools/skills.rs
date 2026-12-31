//! Reading, writing and running folder-backed skills.
//!
//! # Why the model can reach these
//!
//! A skill is a folder -- `SKILL.md` plus whatever `scripts/`, `references/` and
//! `assets/` it carries -- and the model sees only an index of names and
//! triggers. [`SKILL_READ`] pulls one body when it decides the task matches;
//! [`SKILL_WRITE`] lets it add a file to a skill it is working on; [`SKILL_RUN`]
//! executes a script the user has trusted. That is progressive disclosure: the
//! index is cheap, the body costs a read, and a script costs a process.
//!
//! # Why running is separate, and why trust is checked here
//!
//! Reading a skill is data. Creating, editing or removing one changes what the
//! app will offer later, so it is `Effect::Write`. Running a script is arbitrary
//! code, so it is also a write -- but the extra gate is not the permission level,
//! it is the per-skill `trusted` flag. A skill the agent just drafted, or one
//! installed from a link, is readable and useful while its scripts stay inert.
//! That is the line that keeps `skill_manage` from being a code-execution
//! primitive.
//!
//! # Where the folders are
//!
//! Outside the workspace, deliberately: the workspace is the user's project, a
//! skill is the app's material, and `read_file` must not be widened to reach it.
//! Every path argument here resolves inside one skill folder using the same
//! containment check the file tools use.

use std::path::Path;

use serde_json::Value;

use super::{ToolContext, ToolSpec};

/// Lists the skills available and returns one's full instructions.
pub const SKILL_READ: ToolSpec = ToolSpec {
    name: "skill_read",
    description: "Read a saved skill's full instructions. Call this when the task matches a skill \
                  listed in your system prompt — writing, editing, reviewing, debugging, testing, \
                  researching or drafting prose — and follow what it returns rather than working \
                  the approach out from scratch. Omit `path` for SKILL.md; pass a path from the \
                  file list it prints to read one reference, script or asset. Returns the text.",
    parameters: r#"{
        "type": "object",
        "properties": {
            "name": {
                "type": "string",
                "description": "The skill's name, as listed. The whole `name [type]` label works too."
            },
            "path": {
                "type": "string",
                "description": "Optional. A supporting file inside that skill, for example `references/REFERENCE.md` or `scripts/run.ps1`. Omit to read the skill's own instructions."
            }
        },
        "required": ["name"],
        "additionalProperties": false
    }"#,
    effect: super::Effect::Read,
    command_argument: None,
    execute: |arguments, _context| Box::pin(std::future::ready(read(arguments))),
};

/// The catalogue of skills, as the model sees it.
///
/// **Names and triggers only, never a body.** This is the whole point of the
/// index: a model can only decide a skill is relevant if it knows the skill
/// exists, and a body per skill would put every stored instruction into the
/// prompt of every run whether or not it applied. The description is the only
/// text it gets, so it is written as a trigger -- "when to read this" -- rather
/// than a summary of what is inside.
///
/// **Constant across a conversation, and cached until the folders move.** Reading
/// a skill is a tool call, which grows the conversation rather than this prefix,
/// so the catalogue does not move when one is applied. Editing or adding a skill
/// does move it -- and the folder's own timestamps are what notice, so the
/// catalogue is rebuilt then and reused byte-for-byte in between. That keeps the
/// provider's prefix cache intact, which a per-request rebuild could not.
///
/// `None` when there are no skills, or when the run has no session to read them
/// for. Returning an empty string instead would put a paragraph about having no
/// skills into every request, which is a claim about the world rather than an
/// instruction.
pub fn index() -> Option<String> {
    // Two stats per skill, and no file contents: enough to know whether the last
    // rendered catalogue still describes this folder. See `INDEX`.
    let stamps = stamps();
    let Ok(mut cache) = INDEX.lock() else {
        return render_index();
    };
    if let Some((known, rendered)) = cache.as_ref() {
        if *known == stamps {
            return rendered.clone();
        }
    }
    let rendered = render_index();
    *cache = Some((stamps, rendered.clone()));
    rendered
}

/// The rendered catalogue, built from the folders as they are now.
fn render_index() -> Option<String> {
    let skills = crate::skills::list().ok()?;
    if skills.is_empty() {
        return None;
    }
    let listed = skills
        .iter()
        .map(|skill| {
            let mut line = format!("- {}", skill.name);
            if let Some(description) = labelled(&skill.description) {
                line.push_str(&format!(" — {description}"));
            }
            if skill.file_count > 0 {
                line.push_str(&format!(
                    " ({} file{})",
                    skill.file_count,
                    plural(skill.file_count)
                ));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(format!(
        "You have skills: folders of instructions and supporting files for how this user wants \
particular kinds of work done, listed below one per line as `name — when to use it`. Before you \
start, check this list and call `skill_read` with the exact name of the skill whose name or \
description matches what you are about to do -- writing or editing code, reviewing, debugging, \
testing, researching, drafting prose -- then follow what it returns. The result lists the files in \
the skill; read one with `skill_read` and `path` only if the instructions point at it, and run a \
script with `skill_run` only when the skill says to. Read the closest match: one skill is usually \
the right number, and each further one costs a round trip. If none apply, ignore this list and get \
on with the task.\n\n{listed}"
    ))
}

/// One folder's identity: which folder, and the two timestamps that decide whether
/// its catalogue line can have changed.
#[derive(PartialEq, Eq)]
struct Stamp {
    folder: std::path::PathBuf,
    /// Changes when a file is added to or removed from the folder -- a script, a
    /// reference -- which is what moves the file count.
    directory: Option<std::time::SystemTime>,
    /// Changes when the trigger or the body is edited.
    header: Option<std::time::SystemTime>,
}

/// The catalogue the last request used, and the folder state it described.
///
/// The index is part of the system prefix, so rebuilding it per request meant a
/// `read_dir`, one open plus a 64 KB buffer per `SKILL.md`, and a recursive stat
/// walk per skill -- on every round of every run and every sub-agent, and on the
/// async path. The catalogue is a function of these timestamps and nothing else,
/// so comparing them is the whole invalidation story: no list of call sites to
/// keep in step, and an edit made in Explorer is seen like any other.
static INDEX: std::sync::Mutex<Option<(Vec<Stamp>, Option<String>)>> = std::sync::Mutex::new(None);

fn stamps() -> Vec<Stamp> {
    let root = crate::skills::root();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut stamps = entries
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| {
            let folder = entry.path();
            let directory = entry.metadata().ok().and_then(|meta| meta.modified().ok());
            let header = std::fs::metadata(folder.join(crate::skills::SKILL_FILE))
                .ok()
                .and_then(|meta| meta.modified().ok());
            Stamp {
                folder,
                directory,
                header,
            }
        })
        .collect::<Vec<_>>();
    // Sorted so the comparison is about the folders, not the order the filesystem
    // happened to hand them back.
    stamps.sort_by(|left, right| left.folder.cmp(&right.folder));
    stamps
}

/// A trimmed, non-empty optional field as a slice, or nothing.
///
/// The catalogue skips a blank label rather than printing `[]` or a dangling
/// separator, so an unlabelled or description-less skill still reads as one line.
fn labelled(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

/// Creates, rewrites or corrects a skill's own text.
///
/// Deliberately no delete. Deleting is the one operation with no undo, and a
/// model that can remove a folder the user wrote by hand is a much larger claim
/// than one that can stop it being applied — `enabled: false` already covers the
/// reversible half. The user deletes their own skills in Settings.
///
/// **`edit` exists because `update` costs the whole file.** A skill's body is its
/// instructions, and reproducing them to change a line is the one thing a model
/// is worst at: the body is capped at 20,000 characters, it arrives through a
/// single tool call that a long reply truncates mid-way, and every rewrite is
/// another chance to drop a section nobody asked about. So a correction quotes
/// only the text it changes, through the same matcher `edit_file` uses, and the
/// rest of the file is copied through byte for byte.
pub const SKILL_MANAGE: ToolSpec = ToolSpec {
    name: "skill_manage",
    description: "Save reusable instructions as a skill, or change one that already exists. Use this \
                  when the user tells you how they want something done in a way worth remembering, \
                  and prefer changing an existing skill over creating a near-duplicate. `edit` \
                  changes part of a skill: pass `old_text`/`new_text` or `edits`, exactly as \
                  edit_file does. `update` replaces the whole body and needs `instructions` — use it \
                  only to rewrite a skill, never to correct one line. This writes SKILL.md only; use \
                  `skill_write` for scripts and references.",
    parameters: r#"{
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["create", "update", "edit"],
                "description": "Create a new skill, replace the whole text of an existing one (`update`), or change part of one (`edit`)."
            },
            "name": {
                "type": "string",
                "description": "The skill's name, as shown in the list. Required for create, and for update when renaming."
            },
            "existing_name": {
                "type": "string",
                "description": "The current name of the skill to change. Use this for update and edit, so a rename does not create a second skill."
            },
            "description": {
                "type": "string",
                "description": "One line saying when this skill applies. This is the only text a model sees before deciding to read the skill, so write it as a trigger rather than a summary. Omit to keep the one already stored; an empty string removes it."
            },
            "instructions": {
                "type": "string",
                "description": "The full SKILL.md body, in the second person and specific enough to act on. Markdown. Required for create and update; use `edits` for edit instead."
            },
            "old_text": {
                "type": "string",
                "description": "For edit: the text to replace, including its indentation. Use this for a single change."
            },
            "new_text": {
                "type": "string",
                "description": "For edit: the text to put in its place, for a single change."
            },
            "replace_all": {
                "type": "boolean",
                "description": "For edit: replace every occurrence of `old_text` instead of requiring exactly one."
            },
            "edits": {
                "type": "array",
                "description": "For edit: several changes applied together, all or nothing. Use instead of old_text/new_text.",
                "items": {
                    "type": "object",
                    "properties": {
                        "old_text": { "type": "string", "description": "The text to replace." },
                        "new_text": { "type": "string", "description": "The text to put in its place." },
                        "replace_all": { "type": "boolean", "description": "Replace every occurrence of this piece." }
                    },
                    "required": ["old_text", "new_text"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["action"],
        "additionalProperties": false
    }"#,
    // A write: it changes the folder the user will rely on later.
    effect: super::Effect::Write,
    command_argument: None,
    execute: |arguments, _context| Box::pin(std::future::ready(manage(arguments))),
};

/// Writes a supporting file into a skill, or copies an asset from the workspace.
pub const SKILL_WRITE: ToolSpec = ToolSpec {
    name: "skill_write",
    description: "Add or replace a file inside a skill: a script under `scripts/`, a reference \
                  under `references/`, or a template under `assets/`. Pass `content` for text, or \
                  `from_path` to copy an existing workspace file (an image, a PDF, a template) \
                  byte for byte. SKILL.md itself is edited with `skill_manage`.",
    parameters: r#"{
        "type": "object",
        "properties": {
            "skill": {
                "type": "string",
                "description": "The skill's name or slug, as listed."
            },
            "path": {
                "type": "string",
                "description": "Destination inside the skill, for example `scripts/run.ps1` or `references/CHECKLIST.md`. Must be relative."
            },
            "content": {
                "type": "string",
                "description": "The file's text. Omit when using `from_path`."
            },
            "from_path": {
                "type": "string",
                "description": "A file in the workspace to copy in, relative to the workspace root. Use this for anything binary."
            }
        },
        "required": ["skill", "path"],
        "additionalProperties": false
    }"#,
    // A write: it grows what the skill can do, and invalidates earlier reads.
    effect: super::Effect::Write,
    command_argument: None,
    execute: |arguments, _context| Box::pin(std::future::ready(write(arguments))),
};

/// Runs one script from a skill the user has trusted.
pub const SKILL_RUN: ToolSpec = ToolSpec {
    name: "skill_run",
    description: "Run a script from a skill, with the skill's folder as the working directory. \
                  Use this when the skill's instructions say to run one. The skill must be marked \
                  trusted by the user; if it is not, tell the user to allow scripts on the skill's \
                  page rather than trying again. Returns the exit code and the command's output.",
    parameters: r#"{
        "type": "object",
        "properties": {
            "skill": {
                "type": "string",
                "description": "The skill's name or slug, as listed."
            },
            "script": {
                "type": "string",
                "description": "The script's path inside the skill, for example `scripts/extract.py`."
            },
            "args": {
                "type": "array",
                "description": "Arguments passed to the script, in order.",
                "items": { "type": "string" }
            }
        },
        "required": ["skill", "script"],
        "additionalProperties": false
    }"#,
    // Running a program can change anything, exactly like `run_terminal`.
    effect: super::Effect::Write,
    // Named so the approval prompt shows the script that will run, not just the
    // skill's name.
    command_argument: Some("script"),
    execute: |arguments, context| Box::pin(run(arguments, context)),
};

/// Turns the caller's arguments into the validated draft shape.
///
/// `required` is the create case: only `create` must be told a name, because an
/// update carries the existing one in `existing_name` and a model fixing a
/// skill's wording should not have to restate its title to do so.
fn draft_from(arguments: &Value, required: bool) -> Result<crate::skills::SkillDraft, String> {
    let text = |field: &str| -> Option<String> {
        arguments
            .get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let name = if required {
        text("name").ok_or("skill_manage create requires a `name`")?
    } else {
        text("name").or_else(|| text("existing_name")).ok_or(
            "skill_manage requires a `name`, or the `existing_name` of the skill to update",
        )?
    };
    Ok(crate::skills::SkillDraft {
        name,
        description: text("description"),
        instructions: text("instructions")
            .ok_or("skill_manage requires `instructions` — the text to store")?,
    })
}

/// The names a caller's request may match, most literal first.
///
/// An older index listed a skill as `name [type] — when to use it`, and a
/// transcript from then may still name one that way. The bracketed part is gone
/// from the index now, but absorbing the form costs one string comparison and
/// saves a round trip.
fn names_to_try(requested: &str) -> Vec<&str> {
    let trimmed = requested.trim();
    let mut names = vec![trimmed];
    if let Some(start) = trimmed.find('[') {
        if trimmed.ends_with(']') && start > 0 {
            let bare = trimmed[..start].trim();
            if !bare.is_empty() {
                names.push(bare);
            }
        }
    }
    names
}

fn read(arguments: Value) -> Result<String, String> {
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("skill_read requires the `name` of a skill")?;
    // `names_to_try` is kept as a shaping step rather than folded into resolve:
    // the folder resolver matches a slug or a label, and the bracketed label is
    // the one form only this tool has to absorb.
    let mut last = None;
    let mut skill = None;
    for candidate in names_to_try(name) {
        match crate::skills::resolve(candidate) {
            Ok(found) => {
                skill = Some(found);
                break;
            }
            Err(error) => last = Some(error),
        }
    }
    let skill = skill.ok_or_else(|| last.unwrap_or_else(|| format!("No skill named `{name}`")))?;

    if let Some(path) = arguments
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        let body = crate::skills::read_file(&skill.slug, path)?;
        return Ok(format!("# {}\n\n[{path}]\n\n{body}", skill.name));
    }

    let (skill, instructions, files) = crate::skills::get(&skill.slug)?;
    // The trigger is printed because it is the one field a caller is expected to
    // preserve, and it used to be invisible here: a model could read a skill, send
    // the body back, and silently drop the description it was never shown.
    let mut out = format!("# {}", skill.name);
    if let Some(description) = labelled(&skill.description) {
        out.push_str(&format!("\n\nWhen to use: {description}"));
    }
    out.push_str(&format!("\n\n{}", instructions.trim()));
    if !files.is_empty() {
        out.push_str("\n\nFiles in this skill (read one with `skill_read` and `path`):\n");
        for file in &files {
            out.push_str(&format!(
                "- {} ({} bytes{})\n",
                file.path,
                file.size,
                if file.is_script { ", script" } else { "" }
            ));
        }
    }
    Ok(out)
}

fn manage(arguments: Value) -> Result<String, String> {
    match arguments
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "create" => {
            let draft = draft_from(&arguments, true)?;
            let created = crate::skills::create(&draft)?;
            Ok(format!(
                "Saved the skill `{}` as `{}`. It will be offered to the user from now on.",
                created.name, created.slug
            ))
        }
        "update" => {
            let draft = draft_from(&arguments, false)?;
            let target = arguments
                .get("existing_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(draft.name.as_str());
            let existing = crate::skills::resolve(target)?;
            let updated = crate::skills::update(&existing.slug, &draft)?;
            Ok(format!("Updated the skill `{}`.", updated.name))
        }
        "edit" => edit(&arguments),
        other => Err(format!(
            "`{other}` is not a skill_manage action. Use \"create\", \"update\" or \"edit\"."
        )),
    }
}

/// Changes part of a skill's text, quoting only what moves.
///
/// The `instructions` refusal is deliberate rather than lenient: a call carrying
/// both a full body and a patch is a model that has not decided which operation
/// it meant, and silently preferring one would either discard its patch or
/// discard its rewrite. Naming the two doors is cheaper than guessing.
fn edit(arguments: &Value) -> Result<String, String> {
    let target = ["existing_name", "name"]
        .iter()
        .find_map(|field| {
            arguments
                .get(*field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .ok_or("skill_manage edit requires `existing_name` — the skill to change")?;
    if arguments.get("instructions").is_some() {
        return Err(
            "skill_manage edit changes text through `edits`; `instructions` belongs to \"update\", \
             which replaces the whole body. Drop one of them."
                .to_string(),
        );
    }
    // An empty string is a real argument here -- it removes the trigger -- so this
    // is trimmed but not filtered the way `draft_from`'s fields are.
    let description = arguments
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim);
    let edits = if super::patch::has_changes(arguments) {
        super::patch::changes_of(arguments)?
    } else {
        Vec::new()
    };
    if edits.is_empty() && description.is_none() {
        return Err(
            "skill_manage edit needs `edits` (or `old_text`/`new_text`), or a `description` to \
             change."
                .to_string(),
        );
    }

    let existing = crate::skills::resolve(target)?;
    let patched = crate::skills::patch(&existing.slug, &edits, description)?;
    if !patched.changed {
        return Ok(format!(
            "No change to the skill `{}`; the new text was identical.",
            patched.skill.name
        ));
    }

    let noun = if edits.len() == 1 {
        "change"
    } else {
        "changes"
    };
    let mut out = if edits.is_empty() {
        format!(
            "Updated the description of the skill `{}`.",
            patched.skill.name
        )
    } else {
        format!(
            "Applied {} {noun} to the skill `{}`.",
            edits.len(),
            patched.skill.name
        )
    };
    if description.is_some() && !edits.is_empty() {
        out.push_str(" Its description was updated too.");
    }
    if patched.lenient > 0 {
        // The same reassurance `edit_file` gives: the text was located with
        // whitespace or punctuation folded, and nothing else was touched.
        out.push_str(&format!(
            " {} located after ignoring whitespace or punctuation differences; only the matched \
             text was replaced.",
            patched.lenient
        ));
    }
    Ok(out)
}

fn write(arguments: Value) -> Result<String, String> {
    let skill = arguments
        .get("skill")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("skill_write requires the `skill` name")?;
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("skill_write requires a `path` inside the skill")?;
    let content = arguments.get("content").and_then(Value::as_str);
    let from_path = arguments
        .get("from_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let file = match (content, from_path) {
        (Some(_), Some(_)) => {
            return Err("Pass either `content` or `from_path`, not both".to_string())
        }
        (Some(content), None) => crate::skills::write_file(skill, path, content)?,
        (None, Some(source)) => crate::skills::copy_file(skill, path, source)?,
        (None, None) => {
            return Err(
                "skill_write needs `content`, or `from_path` to copy a workspace file".to_string(),
            )
        }
    };
    Ok(format!(
        "Wrote `{}` ({} bytes) to the skill `{skill}`.",
        file.path, file.size,
    ))
}

async fn run(arguments: Value, context: ToolContext) -> Result<String, String> {
    let name = arguments
        .get("skill")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("skill_run requires the `skill` name")?;
    let script = arguments
        .get("script")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("skill_run requires the `script` path")?;
    let args = arguments
        .get("args")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let (skill, path) = crate::skills::script_path(name, script)?;

    let skill_dir = crate::skills::directory_of(&skill)?;
    execute_script(&path, &skill_dir, &args, &context).await
}

/// Spawns one script with the skill folder as its working directory.
///
/// **The working directory is the skill root, not the script's own folder.** A
/// script that says `assets/input.pdf` means the skill's `assets/`, and a `cwd`
/// of `scripts/` would make every relative path in the instructions wrong. The
/// script is passed by its absolute path so it runs from either place.
///
/// Interpreter by extension rather than sniffing the shebang: a Windows script
/// needs PowerShell or cmd rather than a shebang, and the interpreter name
/// itself differs by platform (`python` vs `python3`, `powershell.exe` vs
/// `pwsh`). `SKILL_DIR` and `PROJECTZ_WORKSPACE` are exported so a script can
/// find its own assets and write results back to the user's project without
/// being told either path in its arguments.
async fn execute_script(
    script: &Path,
    skill_dir: &Path,
    args: &[String],
    context: &ToolContext,
) -> Result<String, String> {
    let extension = script
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    let (mut command, interpreter) = match extension.as_str() {
        "ps1" => {
            let executable = if cfg!(windows) { "powershell.exe" } else { "pwsh" };
            let mut command = tokio::process::Command::new(executable);
            command.args(["-NoLogo", "-NoProfile", "-NonInteractive"]);
            if cfg!(windows) {
                command.args(["-ExecutionPolicy", "Bypass"]);
            }
            command.arg("-File").arg(script);
            (command, executable)
        }
        "py" => {
            let executable = if cfg!(windows) { "python" } else { "python3" };
            let mut command = tokio::process::Command::new(executable);
            command.arg(script);
            (command, executable)
        }
        "js" | "mjs" | "cjs" => {
            let mut command = tokio::process::Command::new("node");
            command.arg(script);
            (command, "node")
        }
        "sh" | "bash" => {
            let mut command = tokio::process::Command::new("bash");
            command.arg(script);
            (command, "bash")
        }
        "cmd" | "bat" => {
            if !cfg!(windows) {
                return Err(
                    "Windows batch scripts (.cmd/.bat) are not available on Linux yet.".into(),
                );
            }
            let mut command = tokio::process::Command::new("cmd");
            command.arg("/c").arg(script);
            (command, "cmd")
        }
        "rb" => {
            let mut command = tokio::process::Command::new("ruby");
            command.arg(script);
            (command, "ruby")
        }
        "pl" => {
            let mut command = tokio::process::Command::new("perl");
            command.arg(script);
            (command, "perl")
        }
        "exe" => {
            if !cfg!(windows) {
                return Err("Windows executables (.exe) cannot be run on Linux.".into());
            }
            (tokio::process::Command::new(script), "the file itself")
        }
        other => {
            return Err(format!(
                "`.{other}` is not a script this app knows how to run. Use .ps1, .py, .js, .sh, \
                 .cmd or .bat."
            ))
        }
    };
    for argument in args {
        command.arg(argument);
    }
    command
        .current_dir(skill_dir)
        .env("SKILL_DIR", skill_dir)
        .env("NO_COLOR", "1");
    if let Some(workspace) = super::workspace::root() {
        command.env("PROJECTZ_WORKSPACE", workspace);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    crate::child::hide_console_async(&mut command);

    let child = command.spawn().map_err(|error| {
        // A missing interpreter is the commonest failure and the least
        // informative as a raw OS error ("program not found"). Name the program
        // the script needed so the fix is obvious.
        if error.kind() == std::io::ErrorKind::NotFound {
            format!(
                "Could not run `{}`: {interpreter} is not installed or not on PATH.",
                script.display()
            )
        } else {
            format!("Could not start `{}`: {error}", script.display())
        }
    })?;
    let wait = child.wait_with_output();
    tokio::pin!(wait);
    let output = tokio::select! {
        finished = &mut wait => finished.map_err(|error| format!("The script failed: {error}"))?,
        _ = super::approval::wait_until_cancelled(&context.cancelled) => {
            return Err("Cancelled before the script finished".into());
        }
        _ = tokio::time::sleep(std::time::Duration::from_secs(super::terminal::MAX_RUNTIME_SECS)) => {
            return Err(format!(
                "The script was stopped after {}s without finishing. Run the long part in the \
                 background with run_terminal if it needs longer.",
                super::terminal::MAX_RUNTIME_SECS
            ));
        }
    };
    Ok(format!(
        "Exit code: {}\n\n{}{}",
        output.status.code().unwrap_or(-1),
        super::terminal::bounded_output(&output.stdout, &output.stderr),
        if output.status.success() {
            ""
        } else {
            "\n[The script reported a failure.]"
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The index prints `name [type]`; a model that copies the whole label must
    /// still find the skill.
    #[test]
    fn a_bracketed_label_is_tried_both_ways() {
        assert_eq!(
            names_to_try("Documentation [writing]"),
            vec!["Documentation [writing]", "Documentation"]
        );
        assert_eq!(names_to_try("Foo [bar]").first(), Some(&"Foo [bar]"));
        assert_eq!(names_to_try("  Email inbox  "), vec!["Email inbox"]);
        assert_eq!(names_to_try("[leading]"), vec!["[leading]"]);
        assert_eq!(names_to_try("unclosed [bracket"), vec!["unclosed [bracket"]);
    }

    /// A call carrying both a whole body and a patch has not decided which
    /// operation it meant; it is refused rather than letting one door win.
    #[test]
    fn an_edit_refuses_to_also_carry_a_whole_body() {
        let error = edit(&json!({
            "action": "edit",
            "existing_name": "anything",
            "instructions": "the whole body",
            "old_text": "a",
            "new_text": "b"
        }))
        .expect_err("refused");
        assert!(error.contains("\"update\""), "{error}");
    }

    /// An edit with nothing to change says what it needs rather than writing
    /// nothing and reporting success.
    #[test]
    fn an_edit_with_no_change_is_refused() {
        let error =
            edit(&json!({ "action": "edit", "existing_name": "anything" })).expect_err("refused");
        assert!(error.contains("needs `edits`"), "{error}");
    }

    /// A model fixing a skill's wording should not have to restate its title.
    #[test]
    fn an_update_can_name_the_skill_it_replaces() {
        let draft = draft_from(
            &json!({ "action": "update", "existing_name": "Rust house style", "instructions": "Be brief." }),
            false,
        )
        .expect("draft");
        assert_eq!(draft.name, "Rust house style");
    }

    #[test]
    fn an_empty_name_or_body_is_refused() {
        assert!(draft_from(&json!({ "name": "x" }), true).is_err());
        assert!(draft_from(&json!({ "instructions": "x" }), true).is_err());
    }

    /// The tools are classified for caching and approval: reads are cached,
    /// writes are not, and running a script carries a command the prompt can show.
    #[test]
    fn the_tools_have_the_effects_the_gate_expects() {
        assert_eq!(SKILL_READ.effect, super::super::Effect::Read);
        assert_eq!(SKILL_MANAGE.effect, super::super::Effect::Write);
        assert_eq!(SKILL_WRITE.effect, super::super::Effect::Write);
        assert_eq!(SKILL_RUN.effect, super::super::Effect::Write);
        assert_eq!(SKILL_RUN.command_argument, Some("script"));
        assert_eq!(SKILL_READ.command_argument, None);
    }
}
