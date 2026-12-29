/** The statistics page's timeframes.
 *
 * `bucket` is the SQLite expression that groups the token timeline, and must
 * stay identical to one of the entries in `TIMEFRAME_BUCKETS` on the Rust side
 * (`database_usage_report` rejects anything else). Keeping the literal here
 * means the SQL is a fixed constant rather than anything built from input.
 *
 * All stored timestamps are UTC (`new Date().toISOString()`), so buckets are
 * UTC too and the axis says so. Localising would mean shifting every bucket
 * after the fact, which misplaces points near midnight.
 */

export const TIMEFRAMES = [
  { key: "day", label: "Day", days: 1, months: null, bucket: "substr(created_at,1,13)", axis: "hour" },
  { key: "week", label: "Week", days: 7, months: null, bucket: "substr(created_at,1,10)", axis: "day" },
  { key: "month", label: "Month", days: 30, months: null, bucket: "substr(created_at,1,10)", axis: "day" },
  { key: "quarter", label: "3 months", days: 90, months: null, bucket: "substr(created_at,1,7)", axis: "month" },
  // Twelve calendar months rather than one point per year: a year bucket was a
  // single "2026" mark on the axis and said nothing about when the usage ran.
  { key: "year", label: "Year", days: 365, months: 12, bucket: "substr(created_at,1,7)", axis: "month" },
  // Everything ever stored. `days: null` is what makes the lower bound
  // disappear; months keep the chart readable across several years, and there
  // is no previous period to compare against.
  { key: "all", label: "All", days: null, months: null, bucket: "substr(created_at,1,7)", axis: "month" },
] as const;

export type Timeframe = (typeof TIMEFRAMES)[number];
export type TimeframeKey = Timeframe["key"];
export type AxisGranularity = Timeframe["axis"];

export const DEFAULT_TIMEFRAME: TimeframeKey = "month";

export const timeframe = (key: TimeframeKey) =>
  TIMEFRAMES.find((entry) => entry.key === key) ?? TIMEFRAMES[2];

/**
 * The lower bound sent for the "All" range.
 *
 * A very early date rather than an empty string, because every query is one
 * shape with `created_at >= ?1` and a sentinel keeps the SQL identical: no
 * stored timestamp sorts below it, so the condition matches everything. An
 * empty string would need a second query shape in Rust for one button.
 */
export const ALL_TIME_START = "0000-01-01";

/** Inclusive lower bound as `YYYY-MM-DD`, `days` before today; the sentinel for
    a range with no lower bound. Computed in UTC because every stored timestamp
    and bucket is UTC: local-date arithmetic put the bound on yesterday for a
    timezone ahead of UTC, which hid the newest day's usage. */
export const rangeStart = (days: number | null, now = new Date()) => {
  if (days === null) return ALL_TIME_START;
  const today = Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate());
  return new Date(today - (days - 1) * 86_400_000).toISOString().slice(0, 10);
};

/** First day of `months` calendar months ending at the current UTC month. */
export const monthRangeStart = (months: number, shift = 0, now = new Date()) => {
  const start = new Date(
    Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - (months - 1) - shift, 1),
  );
  return start.toISOString().slice(0, 10);
};

/** The current and previous window bounds for a timeframe. */
export const rangeWindow = (entry: Timeframe, now = new Date()) => {
  if (entry.days === null) return { since: ALL_TIME_START, previousSince: "" };
  if (entry.months !== null) {
    return {
      since: monthRangeStart(entry.months, 0, now),
      previousSince: monthRangeStart(entry.months, entry.months, now),
    };
  }
  return {
    since: rangeStart(entry.days, now),
    previousSince: rangeStart(entry.days * 2, now),
  };
};

/** The last `count` calendar month keys (`YYYY-MM`), oldest first, in UTC. */
export const monthKeys = (count: number, now = new Date()) => {
  const keys: string[] = [];
  for (let offset = count - 1; offset >= 0; offset -= 1) {
    keys.push(
      new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - offset, 1))
        .toISOString()
        .slice(0, 7),
    );
  }
  return keys;
};

/**
 * Turns a bucket key into a short axis label.
 *
 * Day buckets read as `1 Oct`; hour buckets drop the date because a single day
 * rarely spans more than a handful of them; month and year buckets keep only the
 * part that changes. Returns the key unchanged if it is not the expected shape,
 * so an unexpected value shows rather than renders as "Invalid Date".
 */
export const formatBucket = (bucket: string, axis: AxisGranularity) => {
  if (axis === "month") {
    const parsed = new Date(`${bucket}-01T00:00:00Z`);
    if (Number.isNaN(parsed.getTime())) return bucket;
    return parsed.toLocaleDateString(undefined, { month: "short", timeZone: "UTC" });
  }
  if (axis === "hour") {
    const parsed = new Date(`${bucket}:00:00Z`);
    if (Number.isNaN(parsed.getTime())) return bucket;
    return parsed.toLocaleTimeString(undefined, { hour: "numeric", timeZone: "UTC" });
  }
  const parsed = new Date(`${bucket}T00:00:00Z`);
  if (Number.isNaN(parsed.getTime())) return bucket;
  return parsed.toLocaleDateString(undefined, { day: "numeric", month: "short", timeZone: "UTC" });
};

/**
 * Fills gaps so a quiet day reads as zero rather than stretching the line
 * across it. The chart plots consecutive points, so a missing bucket would
 * otherwise imply activity that never happened.
 */
type Bucket = { bucket: string; prompt_tokens: number; completion_tokens: number; requests: number };

export const fillTimeline = (
  buckets: Bucket[],
  entry: Timeframe,
  now = new Date(),
) => {
  const { axis, days } = entry;
  const byKey = new Map(buckets.map((item) => [item.bucket, item]));
  // A year is twelve calendar months, including quiet ones, so the chart reads
  // month by month instead of one "2026" point.
  if (axis === "month" && entry.months !== null) {
    return monthKeys(entry.months, now).map((key) => {
      const found = byKey.get(key);
      return {
        bucket: key,
        prompt_tokens: found?.prompt_tokens ?? 0,
        completion_tokens: found?.completion_tokens ?? 0,
        requests: found?.requests ?? 0,
      };
    });
  }
  const step = axis === "hour" ? 3_600_000 : axis === "day" ? 86_400_000 : 0;
  // Anchored to the range, not to the first bucket that happens to have data: a
  // quiet first two days used to drop the series forward and plot the following
  // days under this week's labels.
  const start = new Date(`${rangeStart(days, now)}T00:00:00Z`);

  // A Day is one calendar day, so it has 24 hourly points whatever `days` says;
  // reading `days` there plotted a single point.
  const points = axis === "hour" ? 24 : days ?? 0;

  // Months, years and "All" with no fixed month window have no fixed number of
  // points to lay out, so the buckets that exist are the series.
  if (axis === "month" || days === null || !Number.isFinite(start.getTime())) {
    return [...buckets].sort((a, b) => a.bucket.localeCompare(b.bucket));
  }

  const output: Bucket[] = [];
  for (let index = 0; index < points; index += 1) {
    const at = new Date(start.getTime() + index * step);
    const key = axis === "hour" ? at.toISOString().slice(0, 13) : at.toISOString().slice(0, 10);
    const found = byKey.get(key);
    output.push({
      bucket: key,
      prompt_tokens: found?.prompt_tokens ?? 0,
      completion_tokens: found?.completion_tokens ?? 0,
      requests: found?.requests ?? 0,
    });
  }
  return output;
};
