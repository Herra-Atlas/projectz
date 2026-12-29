//! Tor byte statistics: minute buckets written by the control-port sampler.
//!
//! The table is its own, like `api_usage`, because Tor traffic is not part of a
//! conversation or a model's token spend. Each row is one UTC minute with the
//! bytes Tor reported through its control counters in that minute; the sampler
//! in `network::traffic` writes at most one row per minute (upserting into the
//! current minute when a bucket is flushed), so the table stays tiny and the
//! report queries are plain indexed sums.

use rusqlite::{params, Connection};
use serde::Serialize;

use super::Database;

/// One time bucket's read/written bytes.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct TorBucket {
    pub bucket: String,
    pub read_bytes: i64,
    pub written_bytes: i64,
}

/// Everything the Tor statistics view renders.
#[derive(Serialize, Clone, Debug)]
pub struct TorUsageReport {
    pub range: String,
    pub since: String,
    /// Bytes downloaded through Tor (Tor's `traffic/read` counter).
    pub read_bytes: i64,
    /// Bytes uploaded through Tor (Tor's `traffic/written` counter).
    pub written_bytes: i64,
    pub total_bytes: i64,
    /// Per-bucket bytes, oldest first.
    pub timeline: Vec<TorBucket>,
    /// The most recent minute with any recorded traffic, or `None` if never used.
    pub last_used: Option<String>,
    /// Live speed in bytes per second, sampled while Tor is running.
    pub live_read_bps: u64,
    pub live_written_bps: u64,
    /// Whether the local Tor process is currently running.
    pub running: bool,
}

/// Builds the report for activity on or after `since`.
///
/// `bucket_sql` is the same validated expression the main usage report uses, and
/// names `created_at` like every other statistics table.
pub fn build_tor_report(
    connection: &Connection,
    since: &str,
    range: &str,
    bucket_sql: &str,
) -> Result<TorUsageReport, String> {
    let (read_bytes, written_bytes) = connection
        .query_row(
            "SELECT COALESCE(SUM(read_bytes), 0), COALESCE(SUM(written_bytes), 0)
             FROM tor_traffic WHERE created_at >= ?1",
            params![since],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| error.to_string())?;

    let mut statement = connection
        .prepare(&format!(
            "SELECT {bucket_sql} AS bucket,
                    COALESCE(SUM(read_bytes), 0),
                    COALESCE(SUM(written_bytes), 0)
             FROM tor_traffic
             WHERE created_at >= ?1
             GROUP BY bucket
             ORDER BY bucket ASC"
        ))
        .map_err(|error| error.to_string())?;
    let timeline = statement
        .query_map(params![since], |row| {
            Ok(TorBucket {
                bucket: row.get(0)?,
                read_bytes: row.get(1)?,
                written_bytes: row.get(2)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    let last_used: Option<String> = connection
        .query_row(
            "SELECT MAX(created_at) FROM tor_traffic
             WHERE read_bytes > 0 OR written_bytes > 0",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;

    Ok(TorUsageReport {
        range: range.to_string(),
        since: since.to_string(),
        read_bytes,
        written_bytes,
        total_bytes: read_bytes + written_bytes,
        timeline,
        last_used,
        live_read_bps: 0,
        live_written_bps: 0,
        running: false,
    })
}

impl Database {
    /// Adds one minute's traffic, merging into an existing minute row.
    ///
    /// Best-effort by design: statistics must never be the reason Tor fails to
    /// run, so the sampler logs a failure and carries on.
    pub fn record_tor_traffic(
        &self,
        minute: &str,
        read_bytes: i64,
        written_bytes: i64,
    ) -> Result<(), String> {
        if read_bytes <= 0 && written_bytes <= 0 {
            return Ok(());
        }
        let connection = self.connection.lock().map_err(|error| error.to_string())?;
        connection
            .execute(
                "INSERT INTO tor_traffic (created_at, read_bytes, written_bytes)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(created_at) DO UPDATE SET
                     read_bytes = read_bytes + excluded.read_bytes,
                     written_bytes = written_bytes + excluded.written_bytes",
                params![minute, read_bytes, written_bytes],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// The Tor statistics report for one timeframe, with live speed attached.
    pub fn tor_usage_report(
        &self,
        range: &str,
        since: &str,
        bucket_sql: &str,
    ) -> Result<TorUsageReport, String> {
        let mut report = {
            let connection = self.connection.lock().map_err(|error| error.to_string())?;
            build_tor_report(&connection, since, range, bucket_sql)?
        };
        let (live_read_bps, live_written_bps) = crate::network::traffic::live_speeds();
        report.live_read_bps = live_read_bps;
        report.live_written_bps = live_written_bps;
        report.running = crate::network::tor::socks_port().is_some();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE tor_traffic (
                     created_at TEXT PRIMARY KEY,
                     read_bytes INTEGER NOT NULL DEFAULT 0,
                     written_bytes INTEGER NOT NULL DEFAULT 0
                 );",
            )
            .unwrap();
        connection
    }

    #[test]
    fn totals_timeline_and_last_used_are_reported_per_period() {
        let connection = fixture();
        for (minute, read, written) in [
            ("2026-09-01T10:00:00.000Z", 100, 20),
            ("2026-10-01T09:15:00.000Z", 300, 40),
            ("2026-10-01T09:16:00.000Z", 200, 60),
            ("2026-10-02T12:00:00.000Z", 50, 10),
        ] {
            connection
                .execute(
                    "INSERT INTO tor_traffic (created_at, read_bytes, written_bytes) VALUES (?1,?2,?3)",
                    params![minute, read, written],
                )
                .unwrap();
        }

        let report =
            build_tor_report(&connection, "2026-10-01", "7d", "substr(created_at,1,10)").unwrap();
        assert_eq!(report.read_bytes, 550);
        assert_eq!(report.written_bytes, 110);
        assert_eq!(report.total_bytes, 660);
        assert_eq!(report.timeline.len(), 2);
        assert_eq!(report.timeline[0].bucket, "2026-10-01");
        assert_eq!(report.timeline[0].read_bytes, 500);
        assert_eq!(report.timeline[1].read_bytes, 50);
        assert_eq!(
            report.last_used.as_deref(),
            Some("2026-10-02T12:00:00.000Z"),
            "last used is read over the whole table so an old period can still say when"
        );
    }

    #[test]
    fn a_quiet_period_reports_zero_with_an_empty_timeline() {
        let connection = fixture();
        let report =
            build_tor_report(&connection, "2026-10-01", "month", "substr(created_at,1,10)").unwrap();
        assert_eq!(report.total_bytes, 0);
        assert!(report.timeline.is_empty());
        assert_eq!(report.last_used, None);
    }
}
