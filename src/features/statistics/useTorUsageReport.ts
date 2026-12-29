import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { rangeWindow, timeframe, type TimeframeKey } from "./timeframes";
import type { TorUsageReport } from "./types";

/**
 * Loads the Tor traffic report for one timeframe.
 *
 * While the Tor process is running the report is re-read every five seconds so
 * the live speeds move; that matches the sampler's own interval, and the polling
 * exists only while the Tor statistics view is open. The query reads a tiny
 * indexed table, so the cost is negligible.
 */
export function useTorUsageReport(enabled: boolean, range: TimeframeKey, refreshKey: number) {
  const [report, setReport] = useState<TorUsageReport | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");

  const load = useCallback(
    async (showLoading: boolean) => {
      const current = timeframe(range);
      const bounds = rangeWindow(current);
      if (showLoading) setLoading(true);
      try {
        const result = await invoke<TorUsageReport>("tor_usage_report", {
          range: current.key,
          since: bounds.since,
          bucketSql: current.bucket,
        });
        setReport(result);
        setError("");
      } catch (reason) {
        setError("Tor statistics could not be read.");
        console.error("Tor usage report failed:", reason);
      } finally {
        if (showLoading) setLoading(false);
      }
    },
    [range],
  );

  useEffect(() => {
    if (!enabled) return;
    void load(true);
  }, [enabled, load, refreshKey]);

  const running = report?.running === true;
  useEffect(() => {
    if (!enabled || !running) return;
    const timer = window.setInterval(() => {
      void load(false);
    }, 5000);
    return () => window.clearInterval(timer);
  }, [enabled, running, load]);

  return { report, loading, error };
}
