import { formatTimestamp } from "../../features/chat/sessionStats";
import { formatBytes, formatSpeed } from "../../features/statistics/bytes";
import type { Timeframe, TimeframeKey } from "../../features/statistics/timeframes";
import { useTorUsageReport } from "../../features/statistics/useTorUsageReport";
import { FigureCard, Panel } from "./FigureCard";
import TorTrafficChart from "./TorTrafficChart";

/**
 * Tor-only statistics: total bytes, when Tor was last used, the live speed and
 * the traffic chart for the selected timeframe.
 *
 * Everything here comes from one small table the sampler writes once a minute,
 * so opening this view adds no capture work to the app.
 */
export default function TorUsageView({
  range,
  timeframe,
  refreshKey,
}: {
  range: TimeframeKey;
  timeframe: Timeframe;
  refreshKey: number;
}) {
  const { report, loading, error } = useTorUsageReport(true, range, refreshKey);

  if (error) {
    return <p role="alert" className="mb-5 text-sm text-[var(--danger)]">{error}</p>;
  }
  if (!report) {
    return <p className="px-4 py-12 text-center text-sm text-[var(--muted)]">Loading…</p>;
  }

  return (
    <>
      <div className="grid grid-cols-2 gap-px overflow-hidden rounded-lg border border-[var(--line)] bg-[var(--line)] lg:grid-cols-4">
        <FigureCard label="Downloaded" value={formatBytes(report.read_bytes)} note="through Tor" />
        <FigureCard label="Uploaded" value={formatBytes(report.written_bytes)} note="through Tor" />
        <FigureCard label="Total traffic" value={formatBytes(report.total_bytes)} note="down + up" />
        <FigureCard
          label="Last used"
          value={report.last_used ? formatTimestamp(report.last_used) : "Never"}
          note={report.last_used ? "" : "no traffic recorded yet"}
        />
      </div>

      <div className="mt-5">
        <Panel
          title="Tor traffic over time"
          action={
            <span className="text-[11px] tabular-nums text-[var(--muted)]">
              {loading
                ? "Loading…"
                : report.running
                  ? `↓ ${formatSpeed(report.live_read_bps)} · ↑ ${formatSpeed(report.live_written_bps)}`
                  : "Tor is not running"}
            </span>
          }
        >
          <TorTrafficChart timeline={report.timeline} timeframe={timeframe} />
          <p className="px-4 pb-3 text-[11px] text-[var(--quiet)]">
            Estimated from Tor's own byte counters, sampled every 5 seconds and stored per minute.
            Includes Tor network overhead.
          </p>
        </Panel>
      </div>
    </>
  );
}
