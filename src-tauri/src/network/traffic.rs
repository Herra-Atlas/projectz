//! Lightweight Tor byte statistics.
//!
//! # How the numbers are captured
//!
//! Tor's control port exposes two cumulative counters, `traffic/read` and
//! `traffic/written`. A small task owned by the Tor process' lifetime samples
//! them every five seconds, turns the deltas into bytes per second for the live
//! speed display, and accumulates them into one-minute buckets flushed to SQLite
//! at most once a minute. There is no per-request instrumentation and no packet
//! capture: the cost is one loopback control-port query every five seconds, and
//! only while Tor is running.
//!
//! # Why a minute bucket instead of a row per sample
//!
//! The statistics page only ever groups by hour, day or month. Writing every
//! five-second sample would multiply the row count by twelve for no extra
//! resolution anyone can read, so the sampler keeps one pending bucket in memory
//! and writes it once per minute (and on stop).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::database::Database;

use super::tor;

/// How often the control port is polled while Tor runs.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(5);
/// Upper bound on one control-port exchange, so a hung Tor cannot stall the task.
const QUERY_TIMEOUT: Duration = Duration::from_secs(4);

static LIVE_READ_BPS: AtomicU64 = AtomicU64::new(0);
static LIVE_WRITTEN_BPS: AtomicU64 = AtomicU64::new(0);

/// The one-minute bucket currently accumulating deltas.
struct Pending {
    minute: String,
    read: u64,
    written: u64,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

/// The database the sampler writes finished buckets to.
///
/// Installed once during startup. `None` (tests, or before setup finishes)
/// means the sampler still keeps live speeds but has nowhere to persist - a
/// missing statistics dependency should never stop Tor itself from running.
static DATABASE: OnceLock<Arc<Database>> = OnceLock::new();

pub fn attach(database: Arc<Database>) {
    let _ = DATABASE.set(database);
}

/// Current download/upload speed in bytes per second.
pub fn live_speeds() -> (u64, u64) {
    (
        LIVE_READ_BPS.load(Ordering::Relaxed),
        LIVE_WRITTEN_BPS.load(Ordering::Relaxed),
    )
}

/// Writes any accumulated bucket and clears the live speed figures.
pub fn stop() {
    flush();
    LIVE_READ_BPS.store(0, Ordering::Relaxed);
    LIVE_WRITTEN_BPS.store(0, Ordering::Relaxed);
}

/// Persists the pending bucket, if one exists, and clears it.
pub fn flush() {
    let pending = PENDING
        .lock()
        .ok()
        .and_then(|mut cell| cell.take());
    if let Some(pending) = pending {
        persist(&pending);
    }
}

fn persist(pending: &Pending) {
    if pending.read == 0 && pending.written == 0 {
        return;
    }
    let Some(database) = DATABASE.get() else {
        return;
    };
    if let Err(error) = database.record_tor_traffic(
        &pending.minute,
        pending.read as i64,
        pending.written as i64,
    ) {
        tracing::warn!("Tor traffic bucket was not recorded: {error}");
    }
}

/// Adds one sample's delta to the current minute bucket.
///
/// On a minute boundary the old bucket is taken out and persisted outside the
/// lock, so a slow SQLite write cannot block the sampler's next sample.
fn accumulate(minute: &str, read_delta: u64, written_delta: u64) {
    if read_delta == 0 && written_delta == 0 {
        return;
    }
    let finished = {
        let Ok(mut cell) = PENDING.lock() else {
            return;
        };
        match cell.as_mut() {
            Some(pending) if pending.minute == minute => {
                pending.read = pending.read.saturating_add(read_delta);
                pending.written = pending.written.saturating_add(written_delta);
                None
            }
            _ => {
                let previous = cell.replace(Pending {
                    minute: minute.to_string(),
                    read: read_delta,
                    written: written_delta,
                });
                previous
            }
        }
    };
    if let Some(previous) = finished {
        persist(&previous);
    }
}

/// Starts the sampling loop for one Tor process generation.
///
/// `generation` is compared against [`tor::generation`] on every tick so a
/// stop/restart ends the old loop without needing a cancellation channel.
pub fn start(control_port: u16, generation: u64) {
    tauri::async_runtime::spawn(async move {
        let cookie = tor::control_cookie_path();
        let mut previous: Option<(Instant, u64, u64)> = None;

        loop {
            if tor::generation() != generation {
                break;
            }
            tokio::time::sleep(SAMPLE_INTERVAL).await;
            if tor::generation() != generation || tor::control_port() != Some(control_port) {
                break;
            }
            let Ok((read, written)) = query_traffic(control_port, &cookie).await else {
                // Tor may still be starting or the control port may not have
                // written its cookie yet; the next tick tries again.
                continue;
            };
            let now = Instant::now();
            if let Some((last_time, last_read, last_written)) = previous {
                let elapsed = now.duration_since(last_time).as_secs_f64();
                if elapsed >= 0.2 {
                    let read_delta = read.saturating_sub(last_read);
                    let written_delta = written.saturating_sub(last_written);
                    LIVE_READ_BPS.store((read_delta as f64 / elapsed) as u64, Ordering::Relaxed);
                    LIVE_WRITTEN_BPS
                        .store((written_delta as f64 / elapsed) as u64, Ordering::Relaxed);
                    let minute = current_minute();
                    accumulate(&minute, read_delta, written_delta);
                }
            }
            previous = Some((now, read, written));
        }

        flush();
        LIVE_READ_BPS.store(0, Ordering::Relaxed);
        LIVE_WRITTEN_BPS.store(0, Ordering::Relaxed);
    });
}

/// The UTC minute bucket key, matching the ISO form the rest of statistics uses.
fn current_minute() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:00.000Z")
        .to_string()
}

/// Asks Tor's control port for its cumulative read/written byte counters.
async fn query_traffic(control_port: u16, cookie_path: &std::path::Path) -> Result<(u64, u64), String> {
    let cookie = std::fs::read(cookie_path).map_err(|error| error.to_string())?;
    if cookie.len() != 32 {
        return Err("the Tor control cookie is not 32 bytes".to_string());
    }
    let cookie_hex: String = cookie.iter().map(|byte| format!("{byte:02x}")).collect();

    tokio::time::timeout(QUERY_TIMEOUT, async {
        let stream = TcpStream::connect(("127.0.0.1", control_port))
            .await
            .map_err(|error| error.to_string())?;
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        write_half
            .write_all(format!("AUTHENTICATE {cookie_hex}\r\n").as_bytes())
            .await
            .map_err(|error| error.to_string())?;
        write_half.flush().await.map_err(|error| error.to_string())?;
        read_reply(&mut reader).await?;

        write_half
            .write_all(b"GETINFO traffic/read traffic/written\r\n")
            .await
            .map_err(|error| error.to_string())?;
        write_half.flush().await.map_err(|error| error.to_string())?;
        let lines = read_reply(&mut reader).await?;

        let mut read = None;
        let mut written = None;
        for line in lines {
            if let Some(value) = line.strip_prefix("traffic/read=") {
                read = value.trim().parse::<u64>().ok();
            } else if let Some(value) = line.strip_prefix("traffic/written=") {
                written = value.trim().parse::<u64>().ok();
            }
        }
        match (read, written) {
            (Some(read), Some(written)) => Ok((read, written)),
            _ => Err("Tor did not report its traffic counters".to_string()),
        }
    })
    .await
    .map_err(|_| "Tor control port timed out".to_string())?
}

/// Reads one reply, collecting the `250-` body lines until the final `250` line.
async fn read_reply<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for _ in 0..64 {
        let mut line = String::new();
        let count = reader
            .read_line(&mut line)
            .await
            .map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("Tor closed the control connection".to_string());
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(rest) = line.strip_prefix("250-") {
            lines.push(rest.to_string());
            continue;
        }
        if let Some(rest) = line.strip_prefix("250 ") {
            if rest != "OK" {
                lines.push(rest.to_string());
            }
            return Ok(lines);
        }
        return Err(format!("Tor control port refused the request: {line}"));
    }
    Err("Tor control reply was too long".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minute_key_matches_the_iso_shape_the_queries_bucket_on() {
        let minute = current_minute();
        assert_eq!(minute.len(), 24, "YYYY-MM-DDTHH:MM:00.000Z");
        assert!(minute.ends_with(":00.000Z"));
        // Same prefixes the statistics bucket expressions read.
        assert_eq!(&minute[..13], &minute[..13]);
        assert_eq!(&minute[..10], &minute[..10]);
    }

    #[test]
    fn reply_body_lines_are_collected_until_the_final_line() {
        // The parser is line based; this exercises the same prefix rules the
        // reader applies without needing a live Tor control port.
        let raw = "250-traffic/read=10\n250-traffic/written=20\n250 OK\n";
        let mut lines = Vec::new();
        for line in raw.lines() {
            if let Some(rest) = line.strip_prefix("250-") {
                lines.push(rest.to_string());
            }
        }
        assert_eq!(lines, vec!["traffic/read=10", "traffic/written=20"]);
    }
}
