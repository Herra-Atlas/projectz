/** Shapes returned by the `database_usage_report` Tauri command. */

export type TokenBucket = {
  /** Bucket start as an ISO date, month, or year depending on the timeframe. */
  bucket: string;
  prompt_tokens: number;
  completion_tokens: number;
  /** Calls to a model in this bucket, tool rounds included. */
  requests: number;
};

export type SessionUsage = {
  id: string;
  title: string;
  created_at: string;
  message_count: number;
  prompt_tokens: number;
  completion_tokens: number;
  /** Context position at the latest reply start. */
  context_tokens: number;
};

export type ModelUsage = {
  model_id: string;
  provider_id: string;
  replies: number;
  /** Calls to this model; more than `replies` once tools are used. */
  requests: number;
  prompt_tokens: number;
  completion_tokens: number;
};

/** One model's tokens in one bucket, for the per-model series. */
export type ModelBucket = {
  bucket: string;
  model_id: string;
  provider_id: string;
  requests: number;
  prompt_tokens: number;
  completion_tokens: number;
};

/** One tool, counted from the steps the agent recorded inside its replies. */
export type ToolUsage = {
  tool: string;
  calls: number;
  cached: number;
  failed: number;
};

/**
 * The headline figures for the period before the one on screen.
 *
 * Every field is a total the figure row compares against, in the same shapes as
 * `UsageReport`'s own. All zeroes means there is no comparison to draw, which is
 * what an empty previous window returns rather than a null.
 */
export type PreviousUsage = {
  sessions: number;
  user_messages: number;
  assistant_messages: number;
  searches: number;
  prompt_tokens: number;
  completion_tokens: number;
  total_tokens: number;
  requests: number;
  cached_tokens: number;
  cache_prompt_tokens: number;
  cache_reported_replies: number;
  taste_total_tokens: number;
  models: number;
};

export type UsageReport = {
  range: string;
  since: string;
  sessions: number;
  user_messages: number;
  assistant_messages: number;
  searches: number;
  prompt_tokens: number;
  completion_tokens: number;
  total_tokens: number;
  /** Calls to a model over the period, tool rounds included. */
  requests: number;
  /**
   * Prompt tokens the provider reported as served from its cache.
   *
   * `cache_reported_replies` is what makes these three readable together. Zero
   * replies means the provider reported no cache figure at all, which is an
   * unknown rather than a rate of zero, so the page shows a dash instead of
   * `0%`.
   */
  cached_tokens: number;
  /** Prompt tokens those figures were measured against, from the same replies. */
  cache_prompt_tokens: number;
  cache_reported_replies: number;
  timeline: TokenBucket[];
  session_usage: SessionUsage[];
  models: ModelUsage[];
  model_timeline: ModelBucket[];
  /**
   * What taste spent, in its own figures.
   *
   * A learning run is not a conversation, so it is reported beside the totals
   * rather than folded into them. `taste_runs` counts attempts, including a
   * skipped or failed one that reported no tokens.
   */
  taste_prompt_tokens: number;
  taste_completion_tokens: number;
  taste_total_tokens: number;
  taste_runs: number;
  taste_models: ModelUsage[];
  /** Taste's own per-model series, drawn by the same chart as the other views. */
  taste_timeline: ModelBucket[];
  /**
   * What the OpenAI-compatible endpoint spent, in its own figures.
   *
   * Kept apart from the conversation totals for the same reason taste's are: a
   * request exchanged with a client is not a conversation anyone can open, and
   * `api_requests` counts attempts -- a request that failed after reaching a
   * provider still happened.
   */
  api_prompt_tokens: number;
  api_completion_tokens: number;
  api_total_tokens: number;
  api_requests: number;
  api_models: ModelUsage[];
  /** The API's own per-model series, drawn by the same chart. */
  api_timeline: ModelBucket[];
  /** Tool calls in the period, busiest first. */
  tools: ToolUsage[];
  /** The same headline figures over the period immediately before this one. */
  previous: PreviousUsage;
};

/** One bucket of Tor traffic, read from the control-port sampler's minute rows. */
export type TorBucket = {
  bucket: string;
  /** Bytes downloaded through Tor (`traffic/read`). */
  read_bytes: number;
  /** Bytes uploaded through Tor (`traffic/written`). */
  written_bytes: number;
};

/** Shapes returned by the `tor_usage_report` Tauri command. */
export type TorUsageReport = {
  range: string;
  since: string;
  read_bytes: number;
  written_bytes: number;
  total_bytes: number;
  timeline: TorBucket[];
  /** UTC timestamp of the most recent minute with traffic, or null if never used. */
  last_used: string | null;
  /** Live bytes per second, sampled while Tor runs. */
  live_read_bps: number;
  live_written_bps: number;
  running: boolean;
};
