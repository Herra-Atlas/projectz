//! Finding, installing and updating the `strata` command.
//!
//! ProjectZ does not bundle Strata. This module answers "is it here", "which
//! version", and -- behind one button -- "install it with its own installer".
//! The installer is Strata's, not ours: it downloads the release for this
//! machine, verifies its checksum and signature, and writes the user's PATH.
//!
//! ## Why the lookup is not just `PATH`
//!
//! A process inherits its environment when it starts. The user installs Strata
//! from a terminal, the installer updates the *registry* PATH, and the running
//! app never sees it -- so a Recheck against `env::var("PATH")` kept saying
//! "not installed" until the app was restarted. The lookup therefore reads the
//! user and machine PATH from the registry, and also knows Strata's own install
//! folder, so the first Recheck after installing finds it. That is what makes
//! the one-click button need no restart in the normal case.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// What the settings page can say about this computer's Strata install.
#[derive(Debug, Clone, Serialize)]
pub struct InstallStatus {
    pub found: bool,
    /// The version line, when the command answered.
    pub version: Option<String>,
    /// The resolved executable, for the page to show.
    pub path: Option<String>,
    /// Why it could not be found, in words a person can act on.
    pub message: Option<String>,
}

/// The file names to try beside every folder on `PATH`.
///
/// On Windows the installer puts a `.cmd` shim on the path, so the executable
/// shapes are tried before giving up.
const EXECUTABLE_NAMES: [&str; 4] = ["strata.exe", "strata.cmd", "strata.bat", "strata"];

/// The installer Strata publishes for this platform.
const INSTALL_COMMAND: &str = "irm -TimeoutSec 120 https://github.com/Niko1221/Strata/releases/latest/download/install.ps1 | iex";

/// The resolved `strata` executable, looked up fresh on every call.
pub fn executable() -> Option<PathBuf> {
    if let Some(found) = find_in(&process_directories()) {
        return Some(found);
    }
    #[cfg(windows)]
    if let Some(found) = find_in(&registry_directories()) {
        return Some(found);
    }
    find_in(&known_directories())
}

fn find_in(directories: &[PathBuf]) -> Option<PathBuf> {
    for directory in directories {
        for name in EXECUTABLE_NAMES {
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// The PATH this process inherited.
fn process_directories() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default()
}

/// The user and machine PATH as the registry holds it now.
///
/// `reg query` rather than a Windows API call: it is always present, it needs
/// no crate, and two reads on a page open cost nothing measurable.
#[cfg(windows)]
fn registry_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    for key in [
        r"HKCU\Environment",
        r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    ] {
        if let Some(value) = registry_path(key) {
            let expanded = expand(&value);
            directories.extend(std::env::split_paths(std::ffi::OsStr::new(expanded.as_str())));
        }
    }
    directories
}

#[cfg(windows)]
fn registry_path(key: &str) -> Option<String> {
    let mut command = Command::new("reg");
    command.args(["query", key, "/v", "Path"]);
    crate::child::hide_console(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        // "    Path    REG_EXPAND_SZ    C:\Users\...;C:\..."
        let after = line
            .find("REG_EXPAND_SZ")
            .map(|at| at + "REG_EXPAND_SZ".len())
            .or_else(|| line.find("REG_SZ").map(|at| at + "REG_SZ".len()))?;
        let value = line[after..].trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// Expands `%NAME%` against the current environment.
///
/// The registry stores the user PATH unexpanded, so a folder written as
/// `%USERPROFILE%\...` has to be resolved before it can be searched. An unknown
/// variable is left as written rather than dropped: a path that cannot be
/// completed is better left visible in the message than silently mangled.
#[cfg(windows)]
fn expand(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '%' {
            result.push(character);
            continue;
        }
        let mut name = String::new();
        let mut closed = false;
        for next in characters.by_ref() {
            if next == '%' {
                closed = true;
                break;
            }
            name.push(next);
        }
        if closed {
            match std::env::var(&name) {
                Ok(found) => result.push_str(&found),
                Err(_) => {
                    result.push('%');
                    result.push_str(&name);
                    result.push('%');
                }
            }
        } else {
            result.push('%');
            result.push_str(&name);
        }
    }
    result
}

/// Where Strata puts itself, without consulting PATH at all.
///
/// The Terminal installer writes `%LOCALAPPDATA%\Strata\terminal\<version>\`
/// and a `current` junction beside it. Both are checked, because the junction
/// is exactly what a running app can see before PATH catches up.
fn known_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let terminal = PathBuf::from(local).join("Strata").join("terminal");
        directories.push(terminal.join("current").join("bin"));
        if let Ok(entries) = std::fs::read_dir(&terminal) {
            for entry in entries.flatten() {
                let version = entry.path();
                if version.is_dir() {
                    directories.push(version.join("bin"));
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        directories.push(PathBuf::from(home).join(".local").join("bin"));
    }
    directories
}

/// A `Command` that runs Strata, whichever shape the install took.
///
/// A `.cmd`/`.bat` shim cannot be executed directly on Windows -- it is a script
/// for `cmd.exe`, not a program -- so those are wrapped. Everything else is run
/// as itself.
pub fn command() -> Command {
    match executable() {
        Some(path) => {
            let is_script = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
                });
            if is_script {
                let mut command = Command::new("cmd");
                command.arg("/C").arg(path);
                command
            } else {
                Command::new(path)
            }
        }
        // Not found: the spawn will fail with the operating system's own
        // message, which `status` turns into the sentence the page shows.
        None => Command::new("strata"),
    }
}

/// Runs `strata --version` and reports what it said.
///
/// Read-only and cheap, which is why the page may call it whenever it opens.
pub fn status() -> InstallStatus {
    let path = executable();
    let mut command = command();
    command.arg("--version");
    crate::child::hide_console(&mut command);
    match command.output() {
        Ok(output) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout)
                .lines()
                .chain(String::from_utf8_lossy(&output.stderr).lines())
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_string);
            InstallStatus {
                found: true,
                version,
                path: path.map(|path| path.to_string_lossy().into_owned()),
                message: None,
            }
        }
        Ok(output) => InstallStatus {
            found: path.is_some(),
            version: None,
            path: path.map(|path| path.to_string_lossy().into_owned()),
            message: Some(format!(
                "`strata --version` exited with {}. {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        },
        Err(error) => InstallStatus {
            found: false,
            version: None,
            path: None,
            message: Some(format!(
                "Strata was not found on this computer ({error}). Install it from its GitHub releases, then reopen ProjectZ."
            )),
        },
    }
}

/// Runs a Strata command and returns its output, killing it after `seconds`.
///
/// Used for the short control commands (`launch --stop`, `runtime cleanup`)
/// where the app is closing or freeing memory: a control process that never
/// returns must not hold the window open. The engine itself is a separate
/// process, so killing the control command does not kill the model.
pub fn run_bounded(args: &[&str], seconds: u64) -> Result<String, String> {
    let mut command = command();
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::child::hide_console(&mut command);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not run Strata: {error}"))?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                // The process is gone, so the pipes hold only what it wrote;
                // read both to EOF rather than waiting on the child again.
                let mut text = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_string(&mut text);
                }
                if let Some(mut err) = child.stderr.take() {
                    let _ = err.read_to_string(&mut text);
                }
                return Ok(text.trim().to_string());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "Strata did not answer `{}` within {seconds} seconds",
                        args.join(" ")
                    ));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                return Err(format!("Could not watch the Strata command: {error}"));
            }
        }
    }
}

/// Installs Strata with its own installer, streaming its output live.
///
/// The output is emitted as `strata-install-log` lines so the page can show the
/// download moving rather than a spinner that looks stuck. The command that
/// calls this runs on a blocking task, so the app stays responsive.
pub fn install(app: &AppHandle) -> Result<String, String> {
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("powershell");
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            INSTALL_COMMAND,
        ]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "curl -fsSL --connect-timeout 15 --max-time 120 https://github.com/Niko1221/Strata/releases/latest/download/install.sh | sh",
        ]);
        command
    };

    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::child::hide_console(&mut command);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start the Strata installer: {error}"))?;
    let collected = Arc::new(Mutex::new(String::new()));
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(spawn_install_reader(app.clone(), Arc::clone(&collected), stdout));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(spawn_install_reader(app.clone(), Arc::clone(&collected), stderr));
    }
    let status = child
        .wait()
        .map_err(|error| format!("The Strata installer stopped unexpectedly: {error}"))?;
    for reader in readers {
        let _ = reader.join();
    }
    let output = collected
        .lock()
        .map(|text| text.clone())
        .unwrap_or_default();
    if status.success() {
        Ok(output)
    } else {
        Err(format!(
            "The Strata installer failed (exit {}).\n{}",
            status.code().unwrap_or(-1),
            output.trim()
        ))
    }
}

fn spawn_install_reader<R>(
    app: AppHandle,
    collected: Arc<Mutex<String>>,
    reader: R,
) -> thread::JoinHandle<()>
where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let mut reader = std::io::BufReader::new(reader);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            let read = std::io::BufRead::read_until(&mut reader, b'\n', &mut buffer).unwrap_or(0);
            if read == 0 {
                break;
            }
            let line = String::from_utf8_lossy(&buffer).trim_end().to_string();
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(mut text) = collected.lock() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&line);
            }
            let _ = app.emit("strata-install-log", serde_json::json!({ "line": line }));
        }
    })
}

/// Asks Strata's own updater what would change. Read-only.
pub fn update_check() -> Result<String, String> {
    run(&["update", "--check"])
}

/// Runs Strata's updater.
///
/// Deliberately no stop/start switches: the updater never stops a serving model
/// on its own, and a button on a settings page should not have a second path
/// that ends the user's session. If an update needs the model stopped, Strata
/// says so in its output.
pub fn update() -> Result<String, String> {
    run(&["update", "--yes"])
}

/// Runs a Strata command and returns its combined output.
///
/// A non-zero exit is reported with its output rather than as an `Err`: the
/// updater uses exit codes as answers ("nothing changed", "did not start
/// again"), and those are things the user needs to read, not a failure of the
/// button.
fn run(args: &[&str]) -> Result<String, String> {
    let mut command = command();
    command.args(args);
    crate::child::hide_console(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("Could not run Strata: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let mut text = if stdout.is_empty() { stderr } else { stdout };
    if !output.status.success() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!("(exit {})", output.status.code().unwrap_or(-1)));
    }
    Ok(text)
}
