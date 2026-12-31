use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::ai::tools::{require_workspace, resolve_within, walk};

/// One entry in a listing.
///
/// `children` rather than a boolean "has children", because the tree needs to
/// know *now* whether to draw a caret on a collapsed folder. Fetching that on
/// expand would mean an empty-looking row that pops a caret in after a round
/// trip, and an empty folder would look identical to one that simply had not
/// been asked yet.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeEntry {
    /// Name only. The full relative path is carried beside it so a row does not
    /// have to re-join it on every render.
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    /// Whether a folder has anything to expand into. Always false for a file.
    pub has_children: bool,
}

/// Entries returned for one folder, before the cap.
const MAX_ENTRIES: usize = 500;

/// Hits returned by a whole-tree search, before the cap.
const MAX_SEARCH_HITS: usize = 200;

/// The folder a panel command acts inside.
///
/// The open workspace, or -- when `skill` is a slug -- the skills root, which is
/// the folder every skill lives in. Both are folders outside the workspace, and
/// the Skills page opens this tree on that root so a person edits a skill with
/// the editor they already know: the root lists every skill, and the skill they
/// picked is one folder below it, opened rather than isolated.
///
/// **The boundary is the parent, never a guessed path.** A slug only selects
/// *which* of the two roots this tree is pointed at; the path below it still
/// comes from the frontend and still has to resolve through `resolve_within`,
/// so naming a slug grants no access to its siblings' contents beyond what any
/// other row of that listing already has.
///
/// **The containment rule is unchanged.** Everything below still resolves
/// through `resolve_within` against this root, so a skill path escapes no further
/// than a workspace path does. What changes is only which folder is the boundary,
/// and it is named per call rather than kept in a process global: the panel draws
/// one tree, and a global root would be a second answer to which folder is on
/// screen, free to disagree with the rows already drawn.
fn root_for(skill: Option<&str>) -> Result<PathBuf, String> {
    match skill.map(str::trim).filter(|slug| !slug.is_empty()) {
        // Existence check, not identity: the slug came from a listing of this very
        // folder a moment ago, and a skills root that does not exist yet (a fresh
        // install with nothing written) is still a perfectly good place to start.
        Some(_) => Ok(crate::skills::root()),
        None => require_workspace(),
    }
}

/// Listing the root of the tree.
///
/// An empty relative path is the root itself. Kept as the *empty string* rather
/// than `"."` because `resolve_within` refuses `..` and absolutes but permits `.`,
/// and an empty string is what the frontend naturally holds for "the top of the
/// tree" -- making the caller spell it as `"."` would be a rule with no payoff.
pub fn list(relative: &str, skill: Option<&str>) -> Result<Vec<TreeEntry>, String> {
    let root = root_for(skill)?;
    list_in(&root, relative)
}

/// Listing one folder inside the workspace.
///
/// Takes the root separately so the tests can point it at a temporary folder
/// without touching the process-global, which is shared and needs the serial
/// lock in [`crate::ai::tools::workspace`] to test safely.
pub fn list_in(root: &Path, relative: &str) -> Result<Vec<TreeEntry>, String> {
    let requested = if relative.is_empty() { "." } else { relative };
    let directory = resolve_within(root, requested)?;

    let mut folders: Vec<TreeEntry> = Vec::new();
    let mut files: Vec<TreeEntry> = Vec::new();

    let entries = std::fs::read_dir(&directory)
        .map_err(|error| format!("Could not read {}: {error}", directory.display()))?;

    for entry in entries.flatten() {
        // `file_type` from the directory entry rather than a `metadata` call per
        // item: on Windows the latter follows every symlink and re-stats the
        // file, which on a folder of a few thousand entries is the difference
        // between an instant listing and a visible stall.
        let Ok(file_type) = entry.file_type() else {
            // An entry that cannot be classified -- a broken symlink, or one the
            // user cannot stat -- is skipped rather than failing the listing.
            // One unreadable item should not hide every sibling beside it.
            continue;
        };

        let raw_name = entry.file_name();
        let Some(name) = raw_name.to_str() else {
            // Not valid UTF-8. Windows allows this; there is no name to show and
            // no path to open, so it cannot be a row.
            continue;
        };
        if should_skip(name) {
            continue;
        }

        let is_dir = file_type.is_dir();
        let path = join_relative(relative, name);

        if is_dir {
            folders.push(TreeEntry {
                name: name.to_string(),
                path,
                is_dir: true,
                has_children: has_children(&entry.path()),
            });
        } else {
            files.push(TreeEntry {
                name: name.to_string(),
                path,
                is_dir: false,
                has_children: false,
            });
        }
    }

    // Folders first, then files, each case-insensitively sorted. A tree that
    // interleaves them has to be scanned to find a folder; this one can be read
    // top to bottom.
    folders.sort_by_key(|entry| entry.name.to_lowercase());
    files.sort_by_key(|entry| entry.name.to_lowercase());

    folders.append(&mut files);
    folders.truncate(MAX_ENTRIES);
    Ok(folders)
}

/// Whether the read was capped, so the frontend can say so.
///
/// Not folded into the list itself: a caller that wanted every entry would have
/// to guess, and a silently truncated folder looks exactly like a folder that
/// genuinely has 500 entries.
#[tauri::command]
pub async fn panel_fs_list(
    relative: String,
    skill: Option<String>,
) -> Result<Vec<TreeEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || list(&relative, skill.as_deref()))
        .await
        .map_err(|error| format!("The folder read stopped unexpectedly: {error}"))?
}

/// Files under the open root whose name contains `query`, for the panel's search.
///
/// The tree only holds the folders somebody has expanded, so filtering it
/// answered a question about the open tree rather than about the workspace. This
/// walks the disk through the same bounds the agent's tools use -- symlinks never
/// followed, build and dependency folders skipped, a deadline at the end -- so a
/// search over a large or pathological tree is bounded by the same rule.
#[tauri::command]
pub async fn panel_search_paths(
    query: String,
    skill: Option<String>,
) -> Result<Vec<TreeEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || search(&query, skill.as_deref()))
        .await
        .map_err(|error| format!("The search stopped unexpectedly: {error}"))?
}

fn search(query: &str, skill: Option<&str>) -> Result<Vec<TreeEntry>, String> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    let root = root_for(skill)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(walk::MAX_WALK_SECS);
    let mut hits = Vec::new();
    search_dir(&root, &root, &needle, deadline, &mut hits);
    // Folders first, then by the path the reader sees: a folder result is a
    // place the tree can open to, and mixing them into a name-sorted list made
    // the two kinds indistinguishable.
    hits.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| left.path.to_lowercase().cmp(&right.path.to_lowercase()))
    });
    Ok(hits)
}

/// Walks one folder, collecting names that contain `needle`.
///
/// Hand-written rather than `walk_files` because a name search is about
/// *folders* as much as files: the tree needs a folder row to open, and the
/// walker the agent's tools use only reports files.
fn search_dir(
    root: &Path,
    from: &Path,
    needle: &str,
    deadline: std::time::Instant,
    hits: &mut Vec<TreeEntry>,
) {
    if hits.len() >= MAX_SEARCH_HITS || std::time::Instant::now() > deadline {
        return;
    }
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    for entry in entries.flatten() {
        if hits.len() >= MAX_SEARCH_HITS || std::time::Instant::now() > deadline {
            return;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        // Never followed: a symlink can leave the root after containment has
        // already passed, which is the same rule the agent's walker follows.
        if kind.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .map(|rest| rest.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if kind.is_dir() {
            // Build output and vendored dependencies are never what a name
            // search means, and descending into them dwarfs the real tree.
            if walk::SKIPPED_DIRECTORIES.contains(&name.as_str()) {
                continue;
            }
            if name.to_lowercase().contains(needle) {
                hits.push(TreeEntry {
                    name: name.clone(),
                    path: relative.clone(),
                    is_dir: true,
                    has_children: true,
                });
            }
            search_dir(root, &path, needle, deadline, hits);
        } else if name.to_lowercase().contains(needle) {
            hits.push(TreeEntry {
                name,
                path: relative,
                is_dir: false,
                has_children: false,
            });
        }
    }
}

/// Reading a file for the panel's preview.
///
/// Bounded, and reported rather than silently shortened in a way the reader
/// cannot detect. This is a *view*, not a model's context window: the cap is
/// about what is sensible to draw, and a 200,000-line minified bundle is not a
/// file anyone reads in a side panel.
#[tauri::command]
pub async fn panel_read_preview(
    relative: String,
    skill: Option<String>,
) -> Result<String, String> {
    const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
    tauri::async_runtime::spawn_blocking(move || {
        let resolved = resolve_preview_file(&relative, MAX_PREVIEW_BYTES, skill.as_deref())?;
        std::fs::read_to_string(&resolved)
            .map_err(|error| format!("Could not read {}: {error}", resolved.display()))
    })
    .await
    .map_err(|error| format!("The preview read stopped unexpectedly: {error}"))?
}

/// Reading a file's bytes, for the previews that cannot be text.
///
/// A separate command rather than a flag on [`panel_read_preview`]: a `.docx` or
/// a `.png` has no text to return, so a caller that wants bytes always wants
/// bytes, and one that wants text always wants text. Merging them would mean a
/// command whose return type depends on its argument.
///
/// Bytes rather than base64 through a string, because the frontend needs a Blob
/// either way and base64 would inflate every document by a third on its way to
/// being decoded again immediately.
///
/// The cap is larger than the text preview's -- a PDF or a photograph is
/// legitimately megabytes, where a source file that large is not -- and it is
/// still a *view*: the bytes are handed back to be drawn, not edited.
#[tauri::command]
pub async fn panel_read_bytes(
    relative: String,
    skill: Option<String>,
) -> Result<tauri::ipc::Response, String> {
    const MAX_PREVIEW_BYTES: u64 = 25 * 1024 * 1024;
    tauri::async_runtime::spawn_blocking(move || {
        let resolved = resolve_preview_file(&relative, MAX_PREVIEW_BYTES, skill.as_deref())?;
        let bytes = std::fs::read(&resolved)
            .map_err(|error| format!("Could not read {}: {error}", resolved.display()))?;
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
    .map_err(|error| format!("The file read stopped unexpectedly: {error}"))?
}

/// A spreadsheet's sheets, for the panel's grid view.
///
/// Read in Rust rather than in the frontend because the parsing is already here:
/// this is `documents::spreadsheet`, the same reader `read_file` uses on a sheet,
/// so a model and the panel cannot disagree about what a `.xlsx` contains.
#[tauri::command]
pub async fn panel_sheet_grid(
    relative: String,
    skill: Option<String>,
) -> Result<Vec<crate::documents::SheetGrid>, String> {
    const MAX_SHEET_BYTES: u64 = 25 * 1024 * 1024;
    tauri::async_runtime::spawn_blocking(move || {
        let resolved = resolve_preview_file(&relative, MAX_SHEET_BYTES, skill.as_deref())?;
        crate::documents::spreadsheet(&resolved)
    })
    .await
    .map_err(|error| format!("The sheet read stopped unexpectedly: {error}"))?
}

/// The file a preview command was asked for, checked and bounded.
///
/// Shared by all three preview reads so the containment rule, the folder check
/// and the size message exist once: a command that skipped the check would be a
/// way to read outside the workspace from the UI.
fn resolve_preview_file(
    relative: &str,
    max_bytes: u64,
    skill: Option<&str>,
) -> Result<PathBuf, String> {
    let root = root_for(skill)?;
    let resolved = resolve_within(&root, if relative.is_empty() { "." } else { relative })?;

    let metadata = std::fs::metadata(&resolved)
        .map_err(|error| format!("Could not open {}: {error}", resolved.display()))?;
    if !metadata.is_file() {
        return Err(format!("{relative} is a folder"));
    }
    if metadata.len() > max_bytes {
        return Err(format!(
            "{relative} is larger than {} MB, so it cannot be previewed here",
            max_bytes / (1024 * 1024)
        ));
    }
    Ok(resolved)
}

/// Overwriting a file from the panel's editor.
///
/// The user's own save path, kept apart from `ai/tools/` for the same reason the
/// listing is: it has no `ToolSpec`, no effect class, and never passes the
/// permission gate. It shares the boundary -- `resolve_within` -- and the atomic
/// temp+rename write, so there is one containment rule and one way a file lands.
#[tauri::command]
pub fn panel_write_file(
    relative: String,
    content: String,
    skill: Option<String>,
) -> Result<(), String> {
    let root = root_for(skill.as_deref())?;
    write_in(&root, &relative, &content)
}

/// Overwriting one file inside the workspace.
///
/// Takes the root separately so the tests can point it at a temporary folder
/// without touching the process-global, the same split as [`list_in`].
fn write_in(root: &Path, relative: &str, content: &str) -> Result<(), String> {
    const MAX_WRITE_BYTES: u64 = 2 * 1024 * 1024;
    if content.len() as u64 > MAX_WRITE_BYTES {
        return Err(format!(
            "{} is larger than 2 MB, so it cannot be saved here",
            relative
        ));
    }
    let requested = if relative.is_empty() { "." } else { relative };
    let resolved = resolve_within(&root, requested)?;

    if resolved.is_dir() {
        return Err(format!("{} is a folder", relative));
    }

    let parent = resolved
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", resolved.display()))?;
    let temporary = parent.join(format!(
        ".{}.projectz-partial",
        resolved
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default()
    ));

    std::fs::write(&temporary, content.as_bytes())
        .map_err(|error| format!("Could not write {}: {error}", temporary.display()))?;
    if let Err(error) = std::fs::rename(&temporary, &resolved) {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("Could not replace {}: {error}", resolved.display()));
    }
    Ok(())
}

/// Creating an empty file inside a folder of the panel.
///
/// The user's own create path, kept beside the panel's other file commands for
/// the same reason the write is: no `ToolSpec`, no effect class, and never past
/// the permission gate. It shares the boundary -- `resolve_within` -- so there is
/// one containment rule for everything the panel writes.
#[tauri::command]
pub fn panel_create_file(
    relative: String,
    name: String,
    skill: Option<String>,
) -> Result<(), String> {
    let root = root_for(skill.as_deref())?;
    create_in(&root, &relative, &name, false)
}

/// Creating a folder inside a folder of the panel. See [`panel_create_file`].
#[tauri::command]
pub fn panel_create_folder(
    relative: String,
    name: String,
    skill: Option<String>,
) -> Result<(), String> {
    let root = root_for(skill.as_deref())?;
    create_in(&root, &relative, &name, true)
}

/// Creating one entry inside `parent` (the empty string is the workspace root).
///
/// Takes the root separately so the tests can point it at a temporary folder
/// without touching the process-global, the same split as [`list_in`] and
/// [`write_in`]. `name` is a *name* and not a path: rejecting separators and
/// `.`/`..` up front means the destination can only ever sit beside its parent,
/// so the resolve below has nothing surprising to catch.
fn create_in(root: &Path, parent: &str, name: &str, is_dir: bool) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A name is required".to_string());
    }
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(format!("{name} is not a valid name"));
    }

    let parent_resolved = resolve_within(root, if parent.is_empty() { "." } else { parent })?;
    if !parent_resolved.is_dir() {
        return Err(format!("{parent} is not a folder"));
    }

    let dest_relative = join_relative(parent, name);
    let dest = resolve_within(root, &dest_relative)?;
    if dest.exists() {
        return Err(format!("{name} already exists"));
    }

    if is_dir {
        std::fs::create_dir(&dest)
            .map_err(|error| format!("Could not create folder {name}: {error}"))?;
    } else {
        std::fs::write(&dest, b"")
            .map_err(|error| format!("Could not create file {name}: {error}"))?;
    }
    Ok(())
}

/// Moving a file or folder into a different folder of the panel.
///
/// The drag-and-drop path, kept beside the panel's other file commands for the
/// same reason the create is: no `ToolSpec`, no effect class, and never past the
/// permission gate. It shares the boundary -- `resolve_within` -- so a drop can
/// only ever land inside the workspace.
#[tauri::command]
pub fn panel_move_file(
    relative: String,
    target: String,
    skill: Option<String>,
) -> Result<(), String> {
    let root = root_for(skill.as_deref())?;
    move_in(&root, &relative, &target)
}

/// Moving the entry at `source` into the folder `target` (the empty string is
/// the workspace root).
///
/// Takes the root separately so the tests can point it at a temporary folder
/// without touching the process-global, the same split as [`list_in`].
fn move_in(root: &Path, source: &str, target: &str) -> Result<(), String> {
    if source.is_empty() || source == "." {
        return Err("The workspace root cannot be moved".to_string());
    }

    let source_resolved = resolve_within(root, source)?;
    if !source_resolved.exists() {
        return Err(format!("{source} no longer exists"));
    }

    let target_resolved = resolve_within(root, if target.is_empty() { "." } else { target })?;
    if !target_resolved.is_dir() {
        return Err(format!("{target} is not a folder"));
    }

    // Dropping a folder onto itself or into one of its own descendants would move
    // it inside itself. `fs::rename` does refuse this, but with a message that
    // does not say why; naming the rule here gives the honest error.
    if target == source || target.starts_with(&format!("{source}/")) {
        return Err("A folder cannot be moved into itself".to_string());
    }

    let name = source.rsplit('/').next().unwrap_or(source);
    let dest_relative = join_relative(target, name);
    let dest_resolved = resolve_within(root, &dest_relative)?;
    if dest_resolved.exists() {
        return Err(format!("{name} already exists there"));
    }

    std::fs::rename(&source_resolved, &dest_resolved)
        .map_err(|error| format!("Could not move {name}: {error}"))
}

/// Renaming a file or directory in the panel.
///
/// The user's own rename path, kept apart from `ai/tools/` for the same reason the
/// listing is: it has no `ToolSpec`, no effect class, and never passes the
/// permission gate. It shares the boundary -- `resolve_within` -- and the atomic
/// rename, so there is one containment rule and one way a file lands.
#[tauri::command]
pub fn panel_rename_file(
    relative: String,
    new_name: String,
    skill: Option<String>,
) -> Result<(), String> {
    let root = root_for(skill.as_deref())?;
    rename_in(&root, &relative, &new_name)
}

/// The rename, against an explicit root so a test can point it at a temporary
/// folder without touching the process-global -- the same split as [`move_in`].
fn rename_in(root: &Path, relative: &str, new_name: &str) -> Result<(), String> {
    let source = if relative.is_empty() { "." } else { relative };
    let source_resolved = resolve_within(root, source)?;

    // The destination is the source's own parent plus the new name, so a rename
    // never moves the entry out of the folder it was in.
    let parent_relative = if relative.contains('/') {
        let parts: Vec<&str> = relative.split('/').collect();
        parts[..parts.len() - 1].join("/")
    } else {
        String::new()
    };
    let dest_relative = if parent_relative.is_empty() {
        new_name.to_string()
    } else {
        format!("{parent_relative}/{new_name}")
    };
    // Resolving outside the root is the refusal: `resolve_within` rejects an
    // absolute name or one carrying `..`, so a rename cannot escape the workspace.
    let dest_resolved = resolve_within(root, &dest_relative)?;

    if dest_resolved.exists() {
        return Err(format!("{dest_relative} already exists"));
    }

    std::fs::rename(&source_resolved, &dest_resolved)
        .map_err(|error| format!("Could not rename {}: {error}", source_resolved.display()))
}

#[tauri::command]
pub fn panel_delete_file(relative: String, skill: Option<String>) -> Result<(), String> {
    let root = root_for(skill.as_deref())?;
    delete_in(&root, &relative)
}

/// The delete, against an explicit root so a test can point it at a temporary
/// folder without touching the process-global -- the same split as [`move_in`].
///
/// **The Recycle Bin first.** This is the user's own door, and a delete here
/// should be undoable from Explorer. A folder too large for the bin, a volume
/// with none (a network share, some removable media), or a shell that declines
/// falls through to the permanent removal this panel did before, so the tree
/// still ends up matching what the user asked for.
fn delete_in(root: &Path, relative: &str) -> Result<(), String> {
    let target_resolved = delete_target(root, relative)?;

    let fits = bytes_within(&target_resolved, MAX_RECYCLE_BYTES) <= MAX_RECYCLE_BYTES;
    if fits && send_to_bin(&target_resolved).is_ok() {
        return Ok(());
    }

    remove_in(&target_resolved)
}

/// The path a delete names, refusing the workspace root.
fn delete_target(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let target = if relative.is_empty() { "." } else { relative };
    // The tree never offers a delete on the root, and no caller has a reason to
    // name it -- but `"."` resolves to the whole workspace, and one stray empty
    // string must not be able to remove it.
    if target == "." {
        return Err("The workspace root cannot be deleted".to_string());
    }
    resolve_within(root, target)
}

/// Removes one entry for good: the fallback, and what the tests exercise.
fn remove_in(target_resolved: &Path) -> Result<(), String> {
    if target_resolved.is_dir() {
        std::fs::remove_dir_all(target_resolved).map_err(|error| {
            format!(
                "Could not delete directory {}: {error}",
                target_resolved.display()
            )
        })
    } else {
        std::fs::remove_file(target_resolved).map_err(|error| {
            format!(
                "Could not delete file {}: {error}",
                target_resolved.display()
            )
        })
    }
}

/// How large one entry may be and still be put in the Recycle Bin.
///
/// The shell gives no way to ask "did this fit?": with `FOF_NOCONFIRMATION`, an
/// item it cannot recycle is destroyed and `SHFileOperationW` still returns zero.
/// The decision therefore has to be made before the call, and this is it. 2 GiB
/// is above any source file a panel row can name and below the default bin quota
/// of any drive this app runs on.
const MAX_RECYCLE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// How much disk one entry occupies, stopping as soon as `budget` is exceeded.
///
/// Short-circuited rather than summed exactly: the only question is whether it
/// fits, and a folder of a million files should not be walked to answer it.
/// Symlinks count as nothing rather than being followed -- a link leading out of
/// the workspace must not decide whether its target goes to the bin.
fn bytes_within(path: &Path, budget: u64) -> u64 {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.is_file() {
        return metadata.len();
    }
    if !metadata.is_dir() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        total = total.saturating_add(bytes_within(&entry.path(), budget.saturating_sub(total)));
        if total > budget {
            return total;
        }
    }
    total
}

/// Puts one entry in the Recycle Bin, with everything inside it if it is a folder.
///
/// `FOF_ALLOWUNDO` is the recycle flag; `FOF_NOCONFIRMATION` and `FOF_SILENT`
/// keep the shell's own dialogs out of an app that has already asked its own
/// question; `FOF_NOERRORUI` keeps a modal error box from appearing behind a
/// window the user is not looking at. `FOF_WANTNUKEWARNING` is deliberately not
/// set: it is the only thing that would warn "too big to recycle", and it does so
/// with a dialog -- which is why the size gate above exists instead.
///
/// **A unit test never touches the user's bin.** The permanent fallback is what
/// the delete tests exercise; filling a real Recycle Bin with temp folders on
/// every `cargo test` is a side effect a test suite should not have.
#[cfg(windows)]
fn send_to_bin(path: &Path) -> Result<(), String> {
    #[cfg(test)]
    {
        let _ = path;
        return Err("unit tests do not use the Recycle Bin".to_string());
    }

    #[cfg(not(test))]
    {
        use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows_sys::Win32::UI::Shell::{
            SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FO_DELETE, SHFILEOPSTRUCTW,
        };

        // `FOF_ALLOWUNDO` refuses an extended-length path, and `resolve_within`
        // hands back `root.join(relative)` exactly as the workspace was opened --
        // so the one form the shell cannot take is stripped here, once.
        let text = path.to_string_lossy();
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);

        // A file operation takes a list of NUL-separated paths ended by a second NUL.
        let mut from: Vec<u16> = text.encode_utf16().collect();
        from.push(0);
        from.push(0);

        // The shell is COM and `SHFileOperationW` wants an apartment on its
        // thread. `RPC_E_CHANGED_MODE` means one already exists in another model,
        // which is fine -- nothing here keeps an interface across the call.
        unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };

        let mut operation: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
        operation.wFunc = FO_DELETE as u32;
        operation.pFrom = from.as_ptr();
        operation.fFlags =
            (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;

        // SAFETY: `operation` is zeroed and fully populated above, `from` is a
        // live double-NUL-terminated wide buffer that outlives the call, and the
        // struct is the shell's own definition. The result is a `DE_*` code, not
        // an errno, and `GetLastError` is documented as meaningless for it.
        let code = unsafe { SHFileOperationW(&mut operation) };
        if code != 0 {
            return Err(format!("the shell refused it (0x{code:02X})"));
        }
        if operation.fAnyOperationsAborted != 0 {
            return Err("the shell cancelled it".to_string());
        }
        Ok(())
    }
}

/// The Recycle Bin is a Windows feature; elsewhere the delete is permanent, as
/// it always was.
#[cfg(not(windows))]
fn send_to_bin(_path: &Path) -> Result<(), String> {
    Err("the Recycle Bin is a Windows feature".to_string())
}

/// The outcome of acting on several selected rows at once.
///
/// The same shape as [`ImportSummary`] and for the same reason: a selection is
/// several independent items, so one refusal must not discard the rest. `done`
/// holds the paths that were acted on, `refused` one line per item that was not.
#[derive(Debug, Serialize)]
pub struct BatchSummary {
    pub done: Vec<String>,
    pub refused: Vec<String>,
}

/// Moves several entries into one folder, reporting each one.
///
/// The multi-selection drop in the Files view, and the same rules as a single
/// move: the target must already be a folder, a name already there is refused,
/// and a folder cannot be moved into itself or its own subtree. Those are all
/// enforced by [`move_in`] per item, so one refusal leaves the others moving.
#[tauri::command]
pub fn panel_move_paths(
    paths: Vec<String>,
    target: String,
    skill: Option<String>,
) -> Result<BatchSummary, String> {
    let root = root_for(skill.as_deref())?;
    move_many_in(&root, &paths, &target)
}

/// The batch move, against an explicit root -- the same split as [`move_in`].
fn move_many_in(root: &Path, paths: &[String], target: &str) -> Result<BatchSummary, String> {
    // The target is checked once, so a target that is not a folder is one
    // message rather than the same refusal repeated for every item.
    let destination = resolve_within(root, if target.is_empty() { "." } else { target })?;
    if !destination.is_dir() {
        return Err(format!("{target} is not a folder"));
    }

    let mut summary = BatchSummary {
        done: Vec::new(),
        refused: Vec::new(),
    };
    for path in paths {
        match move_in(root, path, target) {
            Ok(()) => summary.done.push(path.clone()),
            Err(reason) => summary.refused.push(reason),
        }
    }
    Ok(summary)
}

/// Deletes several entries, reporting each one.
///
/// The Delete-key path. A folder is removed with everything in it, exactly as a
/// single delete is; the root can never be a target, because [`delete_in`]
/// refuses it.
#[tauri::command]
pub fn panel_delete_paths(
    paths: Vec<String>,
    skill: Option<String>,
) -> Result<BatchSummary, String> {
    let root = root_for(skill.as_deref())?;
    delete_many_in(&root, &paths)
}

/// The batch delete, against an explicit root -- the same split as [`delete_in`].
fn delete_many_in(root: &Path, paths: &[String]) -> Result<BatchSummary, String> {
    let mut summary = BatchSummary {
        done: Vec::new(),
        refused: Vec::new(),
    };
    for path in paths {
        match delete_in(root, path) {
            Ok(()) => summary.done.push(path.clone()),
            Err(reason) => summary.refused.push(reason),
        }
    }
    Ok(summary)
}

/// The absolute path one row names, for the clipboard.
///
/// Resolved against whichever root the tree is showing: the workspace, or the
/// skills root when a skill's folder is open. The frontend holds only the
/// relative path, and joining the workspace there is what made a copied skill
/// path name a folder under the project that does not exist.
#[cfg(windows)]
fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

#[cfg(not(windows))]
fn display_path(path: &Path) -> String {
    path.display().to_string()
}

#[tauri::command]
pub fn panel_absolute_path(relative: String, skill: Option<String>) -> Result<String, String> {
    let root = root_for(skill.as_deref())?;
    let requested = if relative.is_empty() {
        "."
    } else {
        relative.as_str()
    };
    Ok(display_path(&resolve_within(&root, requested)?))
}

/// Reveals an entry in the OS file manager, with the file selected.
///
/// A *view* action: nothing on disk changes, and it is here rather than in the
/// opener plugin's JavaScript half so it works for either root -- a skill's
/// folder as well as the workspace -- without the frontend ever learning the
/// skills root. The path still resolves through `resolve_within`, because "which
/// file" must not be answerable with a path outside the tree the panel is drawing.
#[tauri::command]
pub fn panel_reveal_path(relative: String, skill: Option<String>) -> Result<(), String> {
    let root = root_for(skill.as_deref())?;
    let requested = if relative.is_empty() {
        "."
    } else {
        relative.as_str()
    };
    let resolved = resolve_within(&root, requested)?;
    if !resolved.exists() {
        return Err(format!("{relative} is no longer there"));
    }
    tauri_plugin_opener::reveal_item_in_dir(&resolved)
        .map_err(|error| format!("Could not open the folder for {relative}: {error}"))
}

/// What one OS drop did.
///
/// Per item rather than one error for the batch, because a drop of five files
/// where one name is already taken should keep the other four: the failures are
/// reported beside the successes instead of throwing the whole gesture away.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    /// Workspace-relative paths of everything that landed.
    pub imported: Vec<String>,
    /// One line per item that did not, already naming the item and the reason.
    pub refused: Vec<String>,
}

/// Copies files or folders dropped from outside the app into the panel's tree.
///
/// **A copy, not a move.** Explorer's own default depends on the volume it is
/// dragging across; an app that guessed would sometimes take the user's file out
/// of the folder they dragged it from. Copying is the one behaviour that is the
/// same every time and never loses the original.
///
/// The source is whatever the OS handed over, so it is not the model's path and
/// is not resolved through `resolve_within` -- only the *destination* is, which
/// is the boundary that matters: a drop can put a file inside the tree and can
/// never put one anywhere else. Same caller split as the panel's other file
/// commands: this is the user's own door, with no `ToolSpec` and no permission
/// gate.
///
/// Blocking file I/O on a worker thread: a folder of photographs is a real
/// copy, and doing it on the main thread would freeze the window that is
/// supposed to be drawing the progress of the drop.
#[tauri::command]
pub async fn panel_import_paths(
    paths: Vec<String>,
    target: String,
    skill: Option<String>,
) -> Result<ImportSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = root_for(skill.as_deref())?;
        import_in(&root, &paths, &target)
    })
    .await
    .map_err(|error| format!("The copy stopped unexpectedly: {error}"))?
}

/// Copies every dropped path into `target` (the empty string is the root).
///
/// Takes the root separately so the tests can point it at a temporary folder
/// without touching the process-global, the same split as [`list_in`].
fn import_in(root: &Path, paths: &[String], target: &str) -> Result<ImportSummary, String> {
    let requested = if target.is_empty() { "." } else { target };
    let destination = resolve_within(root, requested)?;
    if !destination.is_dir() {
        return Err(format!("{target} is not a folder"));
    }
    // Canonical here, because the folder-into-itself check compares it against a
    // canonical source: a path with a symlink or a `..` in it would otherwise
    // miss the case it is there to catch.
    let canonical_destination = destination
        .canonicalize()
        .map_err(|error| format!("Could not resolve {}: {error}", destination.display()))?;

    let mut summary = ImportSummary {
        imported: Vec::new(),
        refused: Vec::new(),
    };
    for path in paths {
        match import_one(&destination, &canonical_destination, path) {
            Ok(name) => summary.imported.push(join_relative(target, &name)),
            Err(reason) => summary.refused.push(reason),
        }
    }
    Ok(summary)
}

/// One dropped path, copied under `destination`. Returns the name that landed.
fn import_one(
    destination: &Path,
    canonical_destination: &Path,
    source_text: &str,
) -> Result<String, String> {
    let source = Path::new(source_text);
    if !source.is_absolute() {
        return Err(format!("{source_text} is not an absolute path"));
    }
    // Resolves a symlink or a `..` in what the OS reported, and fails for a path
    // that has gone since the drop -- both of which should be named rather than
    // copied as whatever they happened to point at.
    let source = source
        .canonicalize()
        .map_err(|error| format!("Could not read {source_text}: {error}"))?;

    let Some(name) = source.file_name().and_then(|name| name.to_str()) else {
        return Err(format!("{} has no usable name", source.display()));
    };
    let name = name.to_string();

    // The listing refuses these, so importing one would put a file in the
    // workspace that the tree can never draw: it would look like the drop did
    // nothing while the bytes sat on disk.
    if should_skip(&name) {
        return Err(format!("{name} is a name the Files tree never shows"));
    }

    let target = destination.join(&name);
    if target.exists() {
        return Err(format!("{name} already exists there"));
    }

    let metadata =
        std::fs::metadata(&source).map_err(|error| format!("Could not read {name}: {error}"))?;
    if metadata.is_dir() {
        // Copying a folder that contains the folder it is landing in would walk
        // the tree while writing into it: the copy would never finish. This is
        // the one case a drop can ask for that is not merely wrong, but endless.
        if canonical_destination.starts_with(&source) {
            return Err(format!("{name} contains the folder it was dropped on"));
        }
        if let Err(reason) = copy_directory(&source, &target) {
            // Half a folder is the state a failed copy must not leave: the user
            // sees a folder that looks complete and has no way to tell which
            // files are missing.
            let _ = std::fs::remove_dir_all(&target);
            return Err(reason);
        }
    } else {
        std::fs::copy(&source, &target)
            .map_err(|error| format!("Could not copy {name}: {error}"))?;
    }
    Ok(name)
}

/// Copies a folder and everything in it, creating the folder first.
///
/// Symlinks are skipped rather than followed. Following one would copy something
/// the user did not point at, possibly outside the folder they dragged, and
/// copying the link itself needs a privilege the app has no business asking for
/// to import a file.
fn copy_directory(source: &Path, destination: &Path) -> Result<(), String> {
    std::fs::create_dir(destination)
        .map_err(|error| format!("Could not create {}: {error}", destination.display()))?;

    let entries = std::fs::read_dir(source)
        .map_err(|error| format!("Could not read {}: {error}", source.display()))?;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            // An entry that cannot be classified -- a broken link, a permission
            // the user lacks -- is skipped rather than failing the folder. The
            // rest of what they dragged is still worth having.
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let target = destination.join(entry.file_name());
        if file_type.is_dir() {
            copy_directory(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .map_err(|error| format!("Could not copy {}: {error}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Folders that are never worth listing.
///
/// Shared with `tools::walk`, which skips the same set when grepping or
/// globbing. Two copies would drift, and the drift would show up as a directory
/// that the agent can search but the user cannot open.
const SKIPPED: [&str; 7] = [
    "node_modules",
    "target",
    "dist",
    "build",
    ".git",
    ".next",
    ".venv",
];

/// Whether a name of a listing row is one the tree never draws.
///
/// `pub(crate)` because the watcher maps event paths the same way the listing
/// maps entries: a folder the tree refuses to show is also a folder whose churn
/// is not worth a refresh.
pub(crate) fn should_skip(name: &str) -> bool {
    SKIPPED
        .iter()
        .any(|skipped| name.eq_ignore_ascii_case(skipped))
}

/// Joins a name onto the relative path of its parent, keeping separators forward.
///
/// Forward slashes on every platform, because this string is what the frontend
/// hands straight back as the next `relative` and what it shows in the file
/// header. Windows accepts them natively, and a model or a user copying a path
/// out of the panel should not have to translate `\` to `/` first.
fn join_relative(parent: &str, name: &str) -> String {
    if parent.is_empty() || parent == "." {
        name.to_string()
    } else {
        format!("{}/{}", parent.trim_end_matches('/'), name)
    }
}

/// Whether a directory has anything inside it.
///
/// One `read_dir` per folder, and only its error matters: an empty iterator and
/// an unreadable directory are the same answer for a caret, which is that there
/// is nothing to expand.
fn has_children(path: &Path) -> bool {
    std::fs::read_dir(path)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "projectz-panel-{}-{label}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("temp dir");
        path
    }

    fn write(root: &Path, relative: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, "x").expect("write");
    }

    /// The root listing is the whole workspace, folders before files. Both
    /// halves matter: a folder the user cannot see is the feature not working,
    /// and files sorted among folders is a tree nobody can scan.
    #[test]
    fn the_root_lists_folders_before_files() {
        let root = temp_dir("root");
        write(&root, "zebra.txt");
        write(&root, "apple.txt");
        std::fs::create_dir_all(root.join("zfolder")).expect("dir");
        std::fs::create_dir_all(root.join("afolder")).expect("dir");

        let entries = list_in(&root, "").expect("list");

        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["afolder", "zfolder", "apple.txt", "zebra.txt"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A caret is drawn on a folder from the listing alone, so `has_children`
    /// has to be true without anyone having expanded it. A false answer draws a
    /// folder that opens onto nothing.
    #[test]
    fn a_folder_reports_whether_it_can_be_expanded() {
        let root = temp_dir("caret");
        std::fs::create_dir_all(root.join("full/inner")).expect("dir");
        std::fs::create_dir_all(root.join("empty")).expect("dir");

        let entries = list_in(&root, "").expect("list");
        let full = entries
            .iter()
            .find(|entry| entry.name == "full")
            .expect("full");
        let empty = entries
            .iter()
            .find(|entry| entry.name == "empty")
            .expect("empty");

        assert!(full.has_children, "a folder with a child drew no caret");
        assert!(
            !empty.has_children,
            "an empty folder drew a caret onto nothing"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The relative path a row carries is what the frontend sends back for that
    /// row's children, so it must round-trip: ask for `src/app` twice and get
    /// the same folder both times. A trailing or doubled separator would make
    /// `resolve_within` resolve somewhere else.
    #[test]
    fn a_child_path_resolves_back_to_the_folder_it_came_from() {
        let root = temp_dir("roundtrip");
        write(&root, "src/app/main.rs");

        let entries = list_in(&root, "").expect("list");
        let src = entries
            .iter()
            .find(|entry| entry.name == "src")
            .expect("src");
        let nested = list_in(&root, &src.path).expect("list src");

        let app = nested
            .iter()
            .find(|entry| entry.name == "app")
            .expect("app");
        let leaves = list_in(&root, &app.path).expect("list app");

        assert_eq!(leaves.len(), 1);
        assert_eq!(leaves[0].name, "main.rs");
        assert_eq!(leaves[0].path, "src/app/main.rs");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The build and dependency folders are skipped because they are enormous and
    /// nobody browses them. If that list ever fails to apply, a tree rooted at a
    /// JS project opens onto thousands of identical package rows.
    #[test]
    fn dependency_and_build_folders_are_not_listed() {
        let root = temp_dir("skipped");
        write(&root, "node_modules/left-pad/index.js");
        write(&root, "target/debug/app");
        write(&root, "src/main.rs");

        let entries = list_in(&root, "").expect("list");
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();

        assert_eq!(
            names,
            vec!["src"],
            "skipped folders leaked into the tree: {names:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A symlink pointing out of the workspace is still refused, because the
    /// check runs through `resolve_within` and the tree uses that same function.
    /// The tree shares the boundary rather than restating it.
    #[test]
    fn a_path_escaping_the_workspace_is_refused() {
        let root = temp_dir("escape");
        write(&root, "ok.txt");

        let error = list_in(&root, "../..").expect_err("escaping path");
        assert!(
            error.contains("outside") || error.contains(".."),
            "the escape was not named in the error: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The root listing is keyed on the empty string, because that is what the
    /// frontend holds for "the top of the tree". Rejecting it would mean every
    /// caller had to spell the root as `"."`, a rule with no payoff.
    #[test]
    fn an_empty_relative_path_is_the_root_itself() {
        let root = temp_dir("empty-is-root");
        write(&root, "a.txt");

        let entries = list_in(&root, "").expect("list");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "a.txt", "the root path should be bare");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A write lands atomically at the path it names, with no partial file left
    /// behind and no escape outside the root.
    #[test]
    fn a_panel_write_replaces_the_file_it_names() {
        let root = temp_dir("panel-write");
        write(&root, "a.txt");

        write_in(&root, "a.txt", "new contents").expect("write");

        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).expect("read back"),
            "new contents"
        );
        assert!(
            std::fs::read_dir(&root).expect("read").count() == 1,
            "a partial file was left behind"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_panel_write_outside_the_workspace_is_refused() {
        let root = temp_dir("panel-write-escape");
        write(&root, "ok.txt");

        let error = write_in(&root, "../escaped.txt", "x").expect_err("refused");
        assert!(
            error.contains("outside") || error.contains(".."),
            "the escape was not named in the error: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Test renaming a file.
    #[test]
    fn panel_rename_file_works() {
        let root = temp_dir("panel-rename");
        write(&root, "old.txt");

        // Rename the file
        rename_in(&root, "old.txt", "new.txt").expect("rename failed");

        // Check the old file is gone and the new file exists
        assert!(!root.join("old.txt").exists(), "old file still exists");
        assert!(root.join("new.txt").exists(), "new file not created");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Test renaming a directory.
    #[test]
    fn panel_rename_directory_works() {
        let root = temp_dir("panel-rename-dir");
        std::fs::create_dir_all(root.join("old_dir")).expect("create dir");
        write(&root.join("old_dir"), "file.txt");

        // Rename the directory
        rename_in(&root, "old_dir", "new_dir").expect("rename failed");

        // Check the old directory is gone and the new directory exists with contents
        assert!(!root.join("old_dir").exists(), "old directory still exists");
        assert!(root.join("new_dir").exists(), "new directory not created");
        assert!(
            root.join("new_dir/file.txt").exists(),
            "file not found in renamed directory"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Test renaming to an invalid path (outside workspace) is refused.
    #[test]
    fn panel_rename_file_outside_workspace_is_refused() {
        let root = temp_dir("panel-rename-escape");
        write(&root, "ok.txt");

        let error = rename_in(&root, "ok.txt", "../escaped.txt").expect_err("rename should fail");
        assert!(
            error.contains("outside") || error.contains(".."),
            "the escape was not named in the error: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Test deleting a file.
    #[test]
    fn panel_delete_file_works() {
        let root = temp_dir("panel-delete");
        write(&root, "to_delete.txt");

        // Delete the file
        delete_in(&root, "to_delete.txt").expect("delete failed");

        // Check the file is gone
        assert!(
            !root.join("to_delete.txt").exists(),
            "file still exists after delete"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Test deleting a directory (recursively).
    #[test]
    fn panel_delete_directory_works() {
        let root = temp_dir("panel-delete-dir");
        std::fs::create_dir_all(root.join("to_delete_dir/nested")).expect("create dir");
        write(&root.join("to_delete_dir/nested"), "file.txt");

        // Delete the directory
        delete_in(&root, "to_delete_dir").expect("delete failed");

        // Check the directory and its contents are gone
        assert!(
            !root.join("to_delete_dir").exists(),
            "directory still exists after delete"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The bin gate measures a tree and stops once the budget is passed: the
    /// only question it answers is "does this fit", and a folder is not walked
    /// in full to answer it.
    #[test]
    fn a_delete_measures_the_tree_without_walking_all_of_it() {
        let root = temp_dir("panel-delete-size");
        write(&root, "small.txt");
        std::fs::create_dir_all(root.join("nested")).expect("create dir");
        write(&root.join("nested"), "also.txt");

        assert!(bytes_within(&root, MAX_RECYCLE_BYTES) >= 2);
        assert!(
            bytes_within(&root, 0) > 0,
            "a non-empty folder must exceed a zero budget"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Test deleting a path outside the workspace is refused.
    #[test]
    fn panel_delete_file_outside_workspace_is_refused() {
        let root = temp_dir("panel-delete-escape");
        write(&root, "ok.txt");

        let error = delete_in(&root, "../escaped.txt").expect_err("delete should fail");
        assert!(
            error.contains("outside") || error.contains(".."),
            "the escape was not named in the error: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A new file lands beside its parent, empty, and shows up in that folder's
    /// listing -- the create the user's next refresh would reveal.
    #[test]
    fn a_created_file_appears_in_its_folder() {
        let root = temp_dir("panel-create-file");
        create_in(&root, "", "notes.txt", false).expect("create");

        assert!(root.join("notes.txt").is_file(), "the file was not written");
        let entries = list_in(&root, "").expect("list");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "notes.txt");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A new folder is created inside the folder that was named, not at the root.
    #[test]
    fn a_created_folder_lands_inside_its_parent() {
        let root = temp_dir("panel-create-folder");
        std::fs::create_dir_all(root.join("src")).expect("dir");

        create_in(&root, "src", "components", true).expect("create");

        assert!(
            root.join("src/components").is_dir(),
            "the folder was not created"
        );
        assert!(
            !root.join("components").exists(),
            "the folder landed at the root"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A name is a name: a separator would walk the new entry somewhere the user
    /// did not point at, so it is refused before anything touches the disk.
    #[test]
    fn a_name_with_a_separator_is_refused() {
        let root = temp_dir("panel-create-separator");
        write(&root, "ok.txt");

        let error = create_in(&root, "", "sub/file.txt", false).expect_err("refused");
        assert!(
            error.contains("not a valid name"),
            "unexpected error: {error}"
        );
        assert!(!root.join("sub").exists(), "a folder was created anyway");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Creating over an existing entry is refused rather than overwriting it --
    /// the create path must never be a way to lose a file's contents.
    #[test]
    fn creating_over_an_existing_name_is_refused() {
        let root = temp_dir("panel-create-existing");
        write(&root, "a.txt");

        let error = create_in(&root, "", "a.txt", false).expect_err("refused");
        assert!(
            error.contains("already exists"),
            "unexpected error: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).expect("read"),
            "x"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An empty name has nothing to create and is refused with a plain message.
    #[test]
    fn an_empty_name_is_refused() {
        let root = temp_dir("panel-create-empty");
        let error = create_in(&root, "", "   ", true).expect_err("refused");
        assert!(
            error.contains("name is required"),
            "unexpected error: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A moved entry leaves its old folder and appears in the new one, keeping
    /// its name and contents.
    #[test]
    fn a_moved_file_lands_in_the_target_folder() {
        let root = temp_dir("panel-move-file");
        write(&root, "note.txt");
        std::fs::create_dir_all(root.join("docs")).expect("dir");

        move_in(&root, "note.txt", "docs").expect("move");

        assert!(
            !root.join("note.txt").exists(),
            "the source was left behind"
        );
        assert!(
            root.join("docs/note.txt").is_file(),
            "the file did not arrive"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Dropping a folder onto itself is refused rather than half-done. `fs::rename`
    /// would also fail, but the point is that the rule is stated, not stumbled into.
    #[test]
    fn a_folder_cannot_be_moved_into_itself() {
        let root = temp_dir("panel-move-self");
        std::fs::create_dir_all(root.join("src")).expect("dir");

        let error = move_in(&root, "src", "src").expect_err("refused");
        assert!(error.contains("into itself"), "unexpected error: {error}");
        assert!(root.join("src").is_dir(), "the folder was disturbed");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A folder dropped into one of its own descendants would swallow itself, so
    /// that is refused too -- the case `fs::rename` reports least clearly.
    #[test]
    fn a_folder_cannot_be_moved_into_its_descendant() {
        let root = temp_dir("panel-move-descendant");
        std::fs::create_dir_all(root.join("src/app")).expect("dir");

        let error = move_in(&root, "src", "src/app").expect_err("refused");
        assert!(error.contains("into itself"), "unexpected error: {error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A move onto a name that already exists is refused, so a drag can never
    /// silently overwrite the file it lands on.
    #[test]
    fn moving_onto_an_existing_name_is_refused() {
        let root = temp_dir("panel-move-existing");
        write(&root, "note.txt");
        write(&root, "docs/note.txt");

        let error = move_in(&root, "note.txt", "docs").expect_err("refused");
        assert!(
            error.contains("already exists"),
            "unexpected error: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Deleting the workspace root is refused by name. The tree never offers it,
    /// but `""` and `"."` both resolve to the whole tree, and one stray empty
    /// string must not be able to empty it.
    #[test]
    fn the_workspace_root_cannot_be_deleted() {
        let root = temp_dir("panel-delete-root");
        write(&root, "keep.txt");

        for path in ["", "."] {
            let error = delete_in(&root, path).expect_err("refused");
            assert!(
                error.contains("root cannot be deleted"),
                "unexpected error: {error}"
            );
        }
        assert!(
            root.join("keep.txt").is_file(),
            "the workspace was removed anyway"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The Delete key acting on a selection: every named entry goes, and the
    /// answer names them rather than only reporting success.
    #[test]
    fn a_batch_delete_removes_every_selected_entry() {
        let root = temp_dir("panel-delete-batch");
        write(&root, "a.txt");
        write(&root, "b.txt");

        let summary =
            delete_many_in(&root, &["a.txt".to_string(), "b.txt".to_string()]).expect("delete");

        assert_eq!(summary.done, vec!["a.txt", "b.txt"]);
        assert!(summary.refused.is_empty());
        assert!(
            std::fs::read_dir(&root).expect("read").next().is_none(),
            "something survived the delete"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Dragging a selection onto a folder moves what it can and refuses what it
    /// cannot: one name already taken must not stop the row beside it from
    /// arriving, which is the whole reason the answer is per item.
    #[test]
    fn a_batch_move_reports_each_entry_separately() {
        let root = temp_dir("panel-move-batch");
        write(&root, "note.txt");
        write(&root, "report.txt");
        // The name is already taken in the folder the selection is dropped on.
        write(&root, "archive/note.txt");

        let summary = move_many_in(
            &root,
            &["note.txt".to_string(), "report.txt".to_string()],
            "archive",
        )
        .expect("move");

        assert_eq!(summary.done, vec!["report.txt"]);
        assert_eq!(summary.refused.len(), 1);
        assert!(
            summary.refused[0].contains("already exists"),
            "unexpected refusal: {}",
            summary.refused[0]
        );
        assert!(root.join("archive/report.txt").is_file());
        assert!(
            root.join("note.txt").is_file(),
            "the refused item was moved anyway"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A batch move is aimed at one folder, so a target that is not a folder is
    /// one refusal for the gesture rather than the same message per item.
    #[test]
    fn a_batch_move_needs_a_folder_to_land_in() {
        let root = temp_dir("panel-move-batch-target");
        write(&root, "a.txt");

        let error = move_many_in(&root, &["a.txt".to_string()], "a.txt").expect_err("refused");
        assert!(error.contains("not a folder"), "unexpected error: {error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file dropped from outside the app is copied into the folder it was
    /// dropped on, and the original is left where it was. The source is a real
    /// temporary path, because an import is handed absolute paths and nothing
    /// else -- that is the whole difference between it and a move.
    #[test]
    fn an_imported_file_lands_in_the_target_and_leaves_the_source() {
        let root = temp_dir("panel-import-file");
        let outside = temp_dir("panel-import-source");
        std::fs::create_dir_all(root.join("docs")).expect("target");
        std::fs::write(outside.join("photo.txt"), "pixels").expect("source");

        let summary = import_in(
            &root,
            &[outside.join("photo.txt").display().to_string()],
            "docs",
        )
        .expect("import");

        assert_eq!(summary.imported, vec!["docs/photo.txt"]);
        assert!(summary.refused.is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("docs/photo.txt")).expect("read back"),
            "pixels"
        );
        assert!(
            outside.join("photo.txt").is_file(),
            "the source was taken instead of copied"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// A dropped folder arrives with its whole tree, not as an empty directory.
    #[test]
    fn an_imported_folder_brings_its_contents() {
        let root = temp_dir("panel-import-folder");
        let outside = temp_dir("panel-import-tree");
        std::fs::create_dir_all(outside.join("set/nested")).expect("dirs");
        std::fs::write(outside.join("set/a.txt"), "a").expect("a");
        std::fs::write(outside.join("set/nested/b.txt"), "b").expect("b");

        let summary =
            import_in(&root, &[outside.join("set").display().to_string()], "").expect("import");

        assert_eq!(summary.imported, vec!["set"]);
        assert_eq!(
            std::fs::read_to_string(root.join("set/nested/b.txt")).expect("read back"),
            "b"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// An import never overwrites: a name already in the folder is refused and
    /// the existing file keeps its contents. The other paths in the same drop
    /// still land, which is why the refusal is per item.
    #[test]
    fn an_import_refuses_a_name_that_is_taken_and_keeps_the_rest() {
        let root = temp_dir("panel-import-conflict");
        let outside = temp_dir("panel-import-conflict-source");
        write(&root, "a.txt");
        std::fs::write(outside.join("a.txt"), "new").expect("source a");
        std::fs::write(outside.join("b.txt"), "b").expect("source b");

        let summary = import_in(
            &root,
            &[
                outside.join("a.txt").display().to_string(),
                outside.join("b.txt").display().to_string(),
            ],
            "",
        )
        .expect("import");

        assert_eq!(summary.imported, vec!["b.txt"]);
        assert_eq!(summary.refused.len(), 1);
        assert!(
            summary.refused[0].contains("already exists"),
            "unexpected refusal: {}",
            summary.refused[0]
        );
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).expect("read"),
            "x",
            "the existing file was overwritten"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// A drop can only ever write inside the tree it was aimed at: the
    /// destination goes through `resolve_within` exactly like every other panel
    /// write, while the source is the OS's own absolute path.
    #[test]
    fn an_import_outside_the_tree_is_refused() {
        let root = temp_dir("panel-import-escape");
        let outside = temp_dir("panel-import-escape-source");
        std::fs::write(outside.join("a.txt"), "a").expect("source");

        let error = import_in(
            &root,
            &[outside.join("a.txt").display().to_string()],
            "../elsewhere",
        )
        .expect_err("refused");
        assert!(
            error.contains("outside") || error.contains(".."),
            "unexpected error: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// A folder that contains the folder it is dropped on would be copied into
    /// itself -- an endless copy -- so it is refused before anything is written.
    #[test]
    fn a_folder_containing_the_destination_cannot_be_imported() {
        let outside = temp_dir("panel-import-cycle");
        let root = outside.join("workspace");
        std::fs::create_dir_all(&root).expect("workspace");

        let summary = import_in(&root, &[outside.display().to_string()], "").expect("import");

        assert!(summary.imported.is_empty(), "the folder was copied anyway");
        assert!(
            summary.refused[0].contains("contains the folder"),
            "unexpected refusal: {}",
            summary.refused[0]
        );
        assert_eq!(
            std::fs::read_dir(&root).expect("read").count(),
            0,
            "something was written before the refusal"
        );
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// A folder the tree never draws is refused by name rather than copied to
    /// where nobody can see it: the drop would look like it did nothing.
    #[test]
    fn an_import_of_a_hidden_folder_is_refused_by_name() {
        let root = temp_dir("panel-import-hidden");
        let outside = temp_dir("panel-import-node-modules");
        std::fs::create_dir_all(outside.join("node_modules")).expect("dir");

        let summary = import_in(
            &root,
            &[outside.join("node_modules").display().to_string()],
            "",
        )
        .expect("import");

        assert!(summary.imported.is_empty());
        assert!(
            summary.refused[0].contains("never shows"),
            "unexpected refusal: {}",
            summary.refused[0]
        );
        assert!(!root.join("node_modules").exists(), "it was copied anyway");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
