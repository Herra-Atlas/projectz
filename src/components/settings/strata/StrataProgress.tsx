import type { StrataStatus } from "../../../features/strata/types";

/**
 * The runtime's own progress, drawn only while it has something to say.
 *
 * A start can verify and prepare tens of gigabytes, so the stage, the percentage
 * and the line Strata printed are the honest picture. When nothing is loading
 * and nothing is serving there is no row at all -- a settings page does not need
 * to announce that a process is not running.
 */
export function StrataProgress({ status }: { status: StrataStatus | null }) {
  const loading = Boolean(status?.loading_model_id);
  const loaded = Boolean(status?.loaded_model_id);
  if (!loading && !loaded) return null;
  const progress = status?.progress;

  return (
    <div className="mb-6 rounded-lg border border-[var(--line)] bg-[var(--rail)] px-4 py-3">
      <p className="flex items-center gap-2 text-[13px] font-medium">
        <span
          className={`size-2 shrink-0 rounded-full ${loading ? "animate-pulse bg-[var(--accent)]" : "bg-emerald-500"}`}
          aria-hidden="true"
        />
        {loading ? progress?.stage || "Starting" : "Serving"}
      </p>
      <p className="mt-1 truncate text-[11px] text-[var(--muted)]">
        {loading
          ? progress?.detail ?? "Waiting for Strata to answer"
          : `${status?.model_name ?? "Strata model"} · ${status?.base_url}`}
      </p>
      {loading && (
        <p className="mt-1 text-[11px] text-[var(--quiet)]">
          A first start can take several minutes: Strata checks the model files and may fetch a missing helper package.
        </p>
      )}
      {loading && typeof progress?.percent === "number" && (
        <div
          className="mt-2.5 h-1.5 overflow-hidden rounded-full bg-[var(--raised)]"
          role="progressbar"
          aria-valuenow={progress.percent}
          aria-valuemin={0}
          aria-valuemax={100}
        >
          <div className="h-full rounded-full bg-[var(--accent)] transition-[width]" style={{ width: `${progress.percent}%` }} />
        </div>
      )}
    </div>
  );
}
