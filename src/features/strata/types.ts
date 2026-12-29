/**
 * Shapes the Strata commands return.
 *
 * Mirrors `src-tauri/src/ai/local/strata/`. Kept in its own feature folder
 * rather than added to `features/models/types.ts`: the models *are* exposed as
 * ordinary local models, and only the Strata page needs these richer records.
 */

/** One folder or model file the user added to the Strata list. */
export type StrataModel = {
  id: string;
  name: string;
  /** The name the user gave this row; `name` stays Strata's own title. */
  nickname?: string | null;
  path: string;
  /** What Strata's own scan said the files are. */
  family?: string | null;
  model?: string | null;
  title?: string | null;
  custom_label?: string | null;
  /** Whether the path still exists, re-checked by the backend. */
  present: boolean;
};

/** A recognised line of `strata launch` output. */
export type StageUpdate = {
  stage: string;
  percent: number | null;
  detail: string | null;
};

/** What the runtime is doing right now. */
export type StrataStatus = {
  loaded_model_id: string | null;
  loading_model_id: string | null;
  selected_model_id: string | null;
  base_url: string;
  started_at: number | null;
  /** False when ProjectZ adopted a server it did not start. */
  owned: boolean;
  port: number;
  model_name: string | null;
  progress: StageUpdate | null;
};

/** One `strata launch` option set, per model. */
export type StrataLaunchSettings = {
  context: string;
  kv: string;
  vision: string;
  parallel: number | null;
  mtp: boolean | null;
  drafting: string;
  port: number;
  data_dir: string | null;
  tune: string;
  /** Leave RAM free for other programs. Off is Strata's "Full performance". */
  leave_room: boolean;
  /** Stops a serving model before starting. Off unless the user opts in. */
  restart: boolean;
  preset: string | null;
  extra_args: string | null;
};

/** What the install section can say. */
export type StrataInstallStatus = {
  found: boolean;
  version: string | null;
  path: string | null;
  message: string | null;
};

/** One entry in a model folder. */
export type StrataFile = {
  name: string;
  path: string;
  size_bytes: number;
  is_dir: boolean;
};

/** The `strata-progress` event payload. */
export type StrataProgressEvent = {
  modelId: string;
  stage: string;
  percent: number | null;
  detail: string | null;
};

/**
 * Context-size bounds for the slider, in tokens.
 *
 * The fixed list offered six sizes (8k ... 512k); anything between them -- 150k,
 * say -- could not be chosen. The slider now runs on a logarithmic track over
 * this range with a number box beside it, like the llama.cpp model page. 512k is
 * the ceiling the old list ended at; the floor matches llama.cpp's smallest.
 */
export const STRATA_CONTEXT_MIN = 512;
export const STRATA_CONTEXT_MAX = 512 * 1024;

/**
 * Parses `32k`, `131072`, or `150k` into a token count.
 *
 * The same rules as the backend's `parse_context`: a `k` suffix is 1024 tokens
 * and a bare number is already a token count. `null` means the row falls back to
 * the default rather than handing the slider NaN.
 */
export function parseStrataContext(raw: string): number | null {
  const trimmed = raw.trim().toLowerCase();
  if (!trimmed) return null;
  const scale = trimmed.endsWith("k") ? 1024 : 1;
  const digits = scale === 1024 ? trimmed.slice(0, -1).trim() : trimmed;
  if (!/^\d+$/.test(digits)) return null;
  const number = Number(digits);
  if (!Number.isSafeInteger(number) || number <= 0) return null;
  return number * scale;
}

/**
 * Serialises a token count back to the string `--context` accepts.
 *
 * Exact multiples of 1024 keep Strata's compact `150k` spelling, so the default
 * round-trips as `128k` and its flag stays omitted. Every other count is written
 * as a plain token number, which the backend parses identically.
 */
export function formatStrataContext(tokens: number): string {
  if (tokens >= 1024 && tokens % 1024 === 0) return `${tokens / 1024}k`;
  return String(tokens);
}

/** `strata launch --kv` formats. */
export const KV_CHOICES = ["int8", "q4_0", "k8v4", "fp16"] as const;

/** `strata launch --vision` modes. */
export const VISION_CHOICES = ["auto", "on", "off", "gpu", "cpu"] as const;

/** `strata launch --drafting` modes. */
export const DRAFTING_CHOICES = ["auto", "mtp", "dflash2", "off"] as const;

/** `strata launch --tune` modes. */
export const TUNE_CHOICES = ["skip", "quick", "thorough"] as const;

/**
 * The record's defaults, matching `StrataLaunchSettings::default()`.
 *
 * Kept here rather than invented per page so the reset control and the backend
 * cannot disagree about what "default" means.
 */
export const STRATA_DEFAULT_PORT = 43_137;

export const STRATA_DEFAULT_SETTINGS: StrataLaunchSettings = {
  context: "128k",
  kv: "int8",
  vision: "auto",
  parallel: null,
  mtp: null,
  drafting: "auto",
  port: STRATA_DEFAULT_PORT,
  data_dir: null,
  tune: "skip",
  leave_room: false,
  restart: false,
  preset: null,
  extra_args: null,
};
