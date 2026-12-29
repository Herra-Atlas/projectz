import { Area, CartesianGrid, ComposedChart, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { formatBytes } from "../../features/statistics/bytes";
import { formatBucket, type Timeframe } from "../../features/statistics/timeframes";
import type { TorBucket } from "../../features/statistics/types";

const DOWNLOAD_COLOR = "var(--accent)";
const UPLOAD_COLOR = "var(--series-2)";

/**
 * Tor download and upload bytes over time.
 *
 * The two series are stacked areas measured in bytes; the Y axis and tooltip
 * both go through `formatBytes`, so a point's height and its label always agree.
 * Animation stays off for the same reason as `TokenChart`: a resize must not
 * replay the entrance of a finished series.
 */
export default function TorTrafficChart({
  timeline,
  timeframe,
}: {
  timeline: TorBucket[];
  timeframe: Timeframe;
}) {
  const data = timeline.map((bucket) => ({
    bucket: bucket.bucket,
    label: formatBucket(bucket.bucket, timeframe.axis),
    download: bucket.read_bytes,
    upload: bucket.written_bytes,
  }));
  const total = data.reduce((sum, point) => sum + point.download + point.upload, 0);
  if (total === 0) {
    return (
      <p className="px-4 py-12 text-center text-sm text-[var(--muted)]">
        No Tor traffic recorded in this period.
      </p>
    );
  }

  return (
    <div className="h-[260px] w-full px-1 py-3">
      <ResponsiveContainer width="100%" height="100%">
        <ComposedChart data={data} margin={{ top: 4, right: 12, bottom: 0, left: 0 }}>
          <defs>
            <linearGradient id="pz-tor-download-fill" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor={DOWNLOAD_COLOR} stopOpacity={0.28} />
              <stop offset="100%" stopColor={DOWNLOAD_COLOR} stopOpacity={0.02} />
            </linearGradient>
            <linearGradient id="pz-tor-upload-fill" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor={UPLOAD_COLOR} stopOpacity={0.24} />
              <stop offset="100%" stopColor={UPLOAD_COLOR} stopOpacity={0.02} />
            </linearGradient>
          </defs>
          <CartesianGrid stroke="var(--line)" strokeDasharray="2 4" vertical={false} />
          <XAxis
            dataKey="label"
            stroke="var(--quiet)"
            tick={{ fontSize: 11 }}
            tickLine={false}
            axisLine={{ stroke: "var(--line)" }}
            interval="preserveStartEnd"
            minTickGap={16}
          />
          <YAxis
            stroke="var(--quiet)"
            tick={{ fontSize: 11 }}
            tickLine={false}
            axisLine={false}
            width={56}
            tickFormatter={(value: number) => formatBytes(value)}
          />
          <Tooltip
            cursor={{ stroke: "var(--line)" }}
            isAnimationActive={false}
            contentStyle={{
              background: "var(--rail)",
              border: "1px solid var(--line)",
              borderRadius: 8,
              fontSize: 12,
            }}
            labelStyle={{ color: "var(--muted)" }}
            formatter={(value, name) => [
              formatBytes(Number(value)),
              name === "download" ? "Download" : "Upload",
            ]}
          />
          <Area
            type="monotone"
            dataKey="download"
            name="download"
            stackId="traffic"
            stroke={DOWNLOAD_COLOR}
            strokeWidth={2}
            fill="url(#pz-tor-download-fill)"
            dot={false}
            activeDot={{ r: 3 }}
            isAnimationActive={false}
          />
          <Area
            type="monotone"
            dataKey="upload"
            name="upload"
            stackId="traffic"
            stroke={UPLOAD_COLOR}
            strokeWidth={2}
            fill="url(#pz-tor-upload-fill)"
            dot={false}
            activeDot={{ r: 3 }}
            isAnimationActive={false}
          />
        </ComposedChart>
      </ResponsiveContainer>
    </div>
  );
}
