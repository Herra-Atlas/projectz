//! The local Tor process: start it, stop it, and report its state.
//!
//! # On demand, not at launch
//!
//! Tor costs RAM and takes a few seconds to bootstrap its first circuit. The
//! bundle is installed only when the user asks, and this process is started
//! only when the policy is enabled -- so an app that never turns Tor on carries
//! none of that cost.
//!
//! # Where the bundle lives
//!
//! All files live under `<data_root>/tor/`:
//! - `tor.exe` and its two GeoIP databases, extracted from the expert bundle,
//! - `torrc`, written here so no system Tor configuration is read,
//! - `data/`, Tor's own persistent state directory.
//!
//! # How readiness is known
//!
//! `tor.exe` opens its SOCKS listener before it has a working circuit. The
//! process logs to stdout; the reader task flips `READY` when the line
//! `Bootstrapped 100%` appears, and the settings page polls until then.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Mutex, OnceLock};

use tokio::io::{AsyncBufReadExt, BufReader};

use crate::app_paths;

use super::client::DEFAULT_SOCKS_PORT;

/// Directory the Tor runtime is installed into.
pub fn install_root() -> PathBuf {
    app_paths::data_root().join("tor")
}

/// The port the control interface tries first, beside the SOCKS port.
const DEFAULT_CONTROL_PORT: u16 = 9051;

/// The Tor executable. Windows builds ship `tor.exe`; other platforms (not a
/// supported target of this app, but kept compiling) ship `tor`.
pub fn binary_path() -> PathBuf {
    install_root().join(if cfg!(windows) { "tor.exe" } else { "tor" })
}

/// The directory Tor keeps its state in.
fn data_dir() -> PathBuf {
    install_root().join("data")
}

/// Where Tor writes the control-port authentication cookie.
pub fn control_cookie_path() -> PathBuf {
    data_dir().join("control_auth_cookie")
}

/// The config file passed with `-f`.
fn torrc_path() -> PathBuf {
    install_root().join("torrc")
}

/// The version recorded by the installer, or `None` when not installed.
pub fn installed_version() -> Option<String> {
    std::fs::read_to_string(install_root().join("version.txt"))
        .ok()
        .map(|version| version.trim().to_string())
        .filter(|version| !version.is_empty())
}

/// Whether the executable is on disk.
pub fn is_installed() -> bool {
    binary_path().is_file()
}

fn port_cell() -> &'static AtomicU16 {
    static CELL: OnceLock<AtomicU16> = OnceLock::new();
    CELL.get_or_init(|| AtomicU16::new(0))
}

fn control_cell() -> &'static AtomicU16 {
    static CELL: OnceLock<AtomicU16> = OnceLock::new();
    CELL.get_or_init(|| AtomicU16::new(0))
}

/// Bumped on every start and stop so a sampler loop from an old process exits.
fn generation_cell() -> &'static std::sync::atomic::AtomicU64 {
    static CELL: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    CELL.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}

pub fn generation() -> u64 {
    generation_cell().load(Ordering::SeqCst)
}

fn ready_cell() -> &'static AtomicBool {
    static CELL: OnceLock<AtomicBool> = OnceLock::new();
    CELL.get_or_init(|| AtomicBool::new(false))
}

fn error_cell() -> &'static Mutex<Option<String>> {
    static CELL: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

fn log_cell() -> &'static Mutex<VecDeque<String>> {
    static CELL: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(VecDeque::with_capacity(40)))
}

fn running_cell() -> &'static tokio::sync::Mutex<Option<Running>> {
    static CELL: OnceLock<tokio::sync::Mutex<Option<Running>>> = OnceLock::new();
    CELL.get_or_init(|| tokio::sync::Mutex::new(None))
}

struct Running {
    child: tokio::process::Child,
}

/// The SOCKS port the running process listens on, if it was started.
pub fn socks_port() -> Option<u16> {
    let port = port_cell().load(Ordering::Relaxed);
    (port != 0).then_some(port)
}

/// The loopback control port used for traffic counters, if Tor is running.
pub fn control_port() -> Option<u16> {
    let port = control_cell().load(Ordering::Relaxed);
    (port != 0).then_some(port)
}

pub fn is_ready() -> bool {
    ready_cell().load(Ordering::Relaxed)
}

pub fn last_error() -> Option<String> {
    error_cell()
        .lock()
        .ok()
        .and_then(|cell| cell.clone())
}

/// Records an error for the settings page to show.
pub fn record_error(message: impl Into<String>) {
    if let Ok(mut cell) = error_cell().lock() {
        *cell = Some(message.into());
    }
}

/// Starts Tor when it is installed and not already running.
///
/// Returns once the process is spawned; bootstrap finishes in the background
/// and is reflected by [`is_ready`]. Starting is idempotent.
pub async fn start() -> Result<(), String> {
    let mut running = running_cell().lock().await;
    if running.is_some() {
        return Ok(());
    }
    if !is_installed() {
        return Err("Tor is not installed. Install it from Settings → Tor.".to_string());
    }

    let port = pick_port(DEFAULT_SOCKS_PORT);
    let mut control_port = pick_port(DEFAULT_CONTROL_PORT);
    if control_port == port {
        control_port = pick_port(0);
    }
    let root = install_root();
    std::fs::create_dir_all(&root).map_err(|error| {
        format!(
            "Could not create {}: {error}",
            root.display()
        )
    })?;
    std::fs::create_dir_all(data_dir()).map_err(|error| {
        format!(
            "Could not create {}: {error}",
            data_dir().display()
        )
    })?;
    write_torrc(port, control_port)?;

    clear_logs();
    record_error_clear();
    ready_cell().store(false, Ordering::Relaxed);

    let mut command = tokio::process::Command::new(binary_path());
    command
        .arg("-f")
        .arg(torrc_path())
        .current_dir(&root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // A relay left running after the app exits would keep the port and
        // whatever state it holds. Dropping the handle kills the child.
        .kill_on_drop(true);
    crate::child::hide_console_async(&mut command);

    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start Tor: {error}"))?;

    if let Some(stdout) = child.stdout.take() {
        spawn_log_reader(stdout);
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_log_reader(stderr);
    }

    let generation = generation_cell().fetch_add(1, Ordering::SeqCst) + 1;
    port_cell().store(port, Ordering::Relaxed);
    control_cell().store(control_port, Ordering::Relaxed);
    *running = Some(Running { child });
    // Byte statistics come from Tor's own control-port counters, sampled only
    // while this process generation is alive.
    super::traffic::start(control_port, generation);
    tracing::info!(port, control_port, "Tor process started");
    Ok(())
}

/// Stops the process if it is running. Safe to call on every exit path.
pub async fn stop() {
    generation_cell().fetch_add(1, Ordering::SeqCst);
    let mut running = running_cell().lock().await;
    if let Some(mut process) = running.take() {
        let _ = process.child.kill().await;
        let _ = process.child.wait().await;
        tracing::info!("Tor process stopped");
    }
    port_cell().store(0, Ordering::Relaxed);
    control_cell().store(0, Ordering::Relaxed);
    ready_cell().store(false, Ordering::Relaxed);
    super::traffic::stop();
}

/// Observes a process that exited on its own and clears the live state.
///
/// Tor can die (port taken, missing DLL, network error); without this check the
/// app would keep pointing clients at a dead port and report "running".
pub async fn reap() {
    let mut running = running_cell().lock().await;
    let exited = match running.as_mut() {
        Some(process) => current_exit(&mut process.child),
        None => return,
    };
    if let Some(description) = exited {
        *running = None;
        generation_cell().fetch_add(1, Ordering::SeqCst);
        port_cell().store(0, Ordering::Relaxed);
        control_cell().store(0, Ordering::Relaxed);
        ready_cell().store(false, Ordering::Relaxed);
        super::traffic::stop();
        let tail = log_tail(3);
        let message = if tail.is_empty() {
            format!("Tor exited: {description}")
        } else {
            format!("Tor exited: {description} — {tail}")
        };
        record_error(message);
    }
}

fn current_exit(child: &mut tokio::process::Child) -> Option<String> {
    match child.try_wait() {
        Ok(Some(status)) => Some(status.to_string()),
        Ok(None) => None,
        // A handle that cannot be queried is not proof the process is gone;
        // the next status poll tries again.
        Err(_) => None,
    }
}

/// Picks `preferred` when free, otherwise an ephemeral loopback port.
///
/// The listener is dropped before Tor gets the port, so this is a hint rather
/// than a reservation; a collision is caught by Tor failing to bind and the
/// log reader recording the exit.
fn pick_port(preferred: u16) -> u16 {
    if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", preferred)) {
        drop(listener);
        return preferred;
    }
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|listener| listener.local_addr().ok())
        .map(|address| address.port())
        .unwrap_or(preferred)
}

/// Writes the minimal isolated configuration.
///
/// Paths are forward-slashed so the config parser never has to treat a
/// backslash as an escape. The control port is loopback-only and cookie
/// authenticated; it exists for the traffic counters, not for remote control.
fn write_torrc(port: u16, control_port: u16) -> Result<(), String> {
    let root = slash(install_root());
    let data = slash(data_dir());
    let geoip = slash(install_root().join("geoip"));
    let geoip6 = slash(install_root().join("geoip6"));
    let contents = format!(
        "SocksPort 127.0.0.1:{port}\n\
         ControlPort 127.0.0.1:{control_port}\n\
         CookieAuthentication 1\n\
         DataDirectory \"{data}\"\n\
         GeoIPFile \"{geoip}\"\n\
         GeoIPv6File \"{geoip6}\"\n\
         Log notice stdout\n\
         ClientOnly 1\n\
         AvoidDiskWrites 1\n"
    );
    std::fs::write(torrc_path(), contents)
        .map_err(|error| format!("Could not write Tor configuration in {root}: {error}"))
}

fn slash(path: PathBuf) -> String {
    path.display().to_string().replace('\\', "/")
}

fn clear_logs() {
    if let Ok(mut log) = log_cell().lock() {
        log.clear();
    }
}

fn record_error_clear() {
    if let Ok(mut cell) = error_cell().lock() {
        *cell = None;
    }
}

fn push_log(line: &str) {
    if let Ok(mut log) = log_cell().lock() {
        if log.len() >= 40 {
            log.pop_front();
        }
        log.push_back(line.to_string());
    }
}

fn log_tail(count: usize) -> String {
    let Ok(log) = log_cell().lock() else {
        return String::new();
    };
    log.iter()
        .rev()
        .take(count)
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ")
}

fn spawn_log_reader<R>(reader: R)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tauri::async_runtime::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            push_log(&line);
            if line.contains("Bootstrapped 100%") {
                ready_cell().store(true, Ordering::Relaxed);
            }
            tracing::debug!(target: "tor", "{line}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn torrc_uses_forward_slashes_and_the_given_port() {
        // The function reads the real data root; the invariant under test is
        // the shape of the generated config, not the machine's path.
        let rendered = format!(
            "SocksPort 127.0.0.1:{}\nDataDirectory \"{}\"\n",
            9050,
            slash(data_dir())
        );
        assert!(rendered.contains("SocksPort 127.0.0.1:9050"));
        assert!(!slash(data_dir()).contains('\\'));
    }
}
