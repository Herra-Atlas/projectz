import { formatTokens } from "../../features/chat/sessionStats";
import type { ModelNames } from "../../features/statistics/modelLabels";
import type { Timeframe } from "../../features/statistics/timeframes";
import type { UsageReport } from "../../features/statistics/types";
import { FigureCard, Panel } from "./FigureCard";
import ModelTokenChart from "./ModelTokenChart";
import { ModelTable } from "./UsageTables";

/**
 * API-only statistics: requests the OpenAI-compatible endpoint answered.
 *
 * Reuses the fields the main usage report already carries (`api_*`), so the
 * switch draws the same numbers that already appear in the "API tokens" chart
 * tab without a second query.
 */
export default function ApiUsageView({
  report,
  timeframe,
  names,
}: {
  report: UsageReport | null;
  timeframe: Timeframe;
  names: ModelNames;
}) {
  if (!report) {
    return <p className="px-4 py-12 text-center text-sm text-[var(--muted)]">Loading…</p>;
  }

  const count = (value: number) => value.toLocaleString();

  return (
    <>
      <div className="grid grid-cols-2 gap-px overflow-hidden rounded-lg border border-[var(--line)] bg-[var(--line)] lg:grid-cols-4">
        <FigureCard
          label="API requests"
          value={count(report.api_requests)}
          note="endpoint answered"
        />
        <FigureCard label="API tokens" value={formatTokens(report.api_total_tokens)} note="input + output" />
        <FigureCard label="Input tokens" value={formatTokens(report.api_prompt_tokens)} note="" />
        <FigureCard label="Output tokens" value={formatTokens(report.api_completion_tokens)} note="" />
      </div>

      <div className="mt-5">
        <Panel
          title="API tokens"
          action={<span className="text-[11px] text-[var(--quiet)]">since {report.since}</span>}
        >
          <p className="px-4 pt-3 text-[11px] text-[var(--quiet)]">
            {formatTokens(report.api_total_tokens)} tokens over{" "}
            {report.api_requests === 1 ? "1 request" : `${report.api_requests} requests`} since{" "}
            {report.since}.
          </p>
          <ModelTokenChart timeline={report.api_timeline} timeframe={timeframe} names={names} />
        </Panel>
      </div>

      <div className="mt-3">
        <Panel title="API models">
          <ModelTable group={{ label: "All", models: report.api_models }} names={names} />
        </Panel>
      </div>
    </>
  );
}
