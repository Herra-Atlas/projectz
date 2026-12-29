import { useEffect, useState } from "react";
import { SettingRow, Toggle } from "../../SettingsSection";
import Select from "../../Select";
import { SCALE_STEPS, scaleToValue, valueToScale } from "../../../features/models/contextScale";

/**
 * The row controls the model-edit pages share.
 *
 * Extracted from `RuntimeSettingsPage` so the llama.cpp model page and the Strata
 * model page are one visual language rather than two: same slider, same number
 * box, same dropdown, same switch. A second copy here would drift the first time
 * one page's spacing changed.
 */

/** A number field with a slider, for a value a person tunes rather than types. */
export function NumberRow({
  anchor, label, hint, value, min, max, step, logarithmic = false, onChange, onReset, resetDisabled,
}: {
  anchor?: string;
  label: string;
  hint: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  logarithmic?: boolean;
  onChange: (value: number) => void;
  onReset?: () => void;
  resetDisabled?: boolean;
}) {
  // `step` is 1 for a plain number field. The logarithmic track ignores it and
  // rounds to significant digits instead, because a fixed step is incompatible
  // with a log scale -- see `contextScale.ts`.
  const stepSize = step ?? 1;

  // The box keeps its own draft while focused so a half-typed number is not
  // clamped to the floor after its first digit -- typing `150000` starts at
  // `1`, which the old eager clamp turned into the minimum. Values inside the
  // range still commit live; anything else waits for blur, where it is clamped
  // (or restored to the current value if unreadable).
  const [draft, setDraft] = useState(String(value));
  useEffect(() => {
    setDraft(String(value));
  }, [value]);

  const handleDraft = (text: string) => {
    setDraft(text);
    const parsed = Number(text);
    if (text.trim() && Number.isFinite(parsed) && parsed >= min && parsed <= max) {
      onChange(parsed);
    }
  };

  const commitDraft = () => {
    const parsed = Number(draft);
    if (!draft.trim() || !Number.isFinite(parsed)) {
      setDraft(String(value));
      return;
    }
    const clamped = Math.max(min, Math.min(max, parsed));
    setDraft(String(clamped));
    if (clamped !== value) onChange(clamped);
  };

  return (
    <SettingRow
      anchor={anchor}
      label={label}
      description={hint}
      onReset={onReset}
      resetDisabled={resetDisabled}
      control={
        <div className="flex items-center gap-3">
          {logarithmic ? (
            // The range input carries positions, not values, so the `aria`
            // label has to name what the number means rather than the units the
            // underlying element happens to use.
            <input
              type="range"
              min={0}
              max={SCALE_STEPS}
              step={1}
              value={valueToScale(value, min, max)}
              onChange={(event) => onChange(scaleToValue(Number(event.target.value), min, max))}
              aria-label={`${label} slider, ${min.toLocaleString()} to ${max.toLocaleString()}`}
              aria-valuetext={`${value.toLocaleString()}`}
              className="h-1 w-28 cursor-pointer appearance-none rounded-full bg-[var(--line)] accent-[var(--accent)]"
            />
          ) : (
            <input
              type="range"
              min={min}
              max={max}
              step={stepSize}
              value={value}
              onChange={(event) => onChange(Number(event.target.value))}
              aria-label={`${label} slider`}
              className="h-1 w-28 cursor-pointer appearance-none rounded-full bg-[var(--line)] accent-[var(--accent)]"
            />
          )}
          <input
            type="number"
            min={min}
            max={max}
            value={draft}
            onChange={(event) => handleDraft(event.target.value)}
            onBlur={commitDraft}
            onKeyDown={(event) => {
              if (event.key === "Enter") event.currentTarget.blur();
            }}
            aria-label={label}
            className="h-9 w-24 shrink-0 rounded-md border border-[var(--line)] bg-[var(--rail)] px-2 text-right text-sm tabular-nums text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
          />
        </div>
      }
    />
  );
}

/**
 * A slider whose top value is "as many as possible".
 *
 * `auto` is a distinct answer rather than a number, so it is shown as a label
 * rather than stored as 999 -- and it is shown *without* disabling the track.
 */
export function SliderRow({
  anchor, label, hint, value, min, max, onChange, onAuto, autoActive, onReset, resetDisabled,
}: {
  anchor?: string;
  label: string;
  hint: string;
  value: number;
  min: number;
  max: number;
  onChange: (value: number) => void;
  onAuto: () => void;
  autoActive: boolean;
  onReset?: () => void;
  resetDisabled?: boolean;
}) {
  return (
    <SettingRow
      anchor={anchor}
      label={label}
      description={hint}
      onReset={onReset}
      resetDisabled={resetDisabled}
      control={
        <div className="flex items-center gap-3">
          <input
            type="range"
            min={min}
            max={max}
            // Auto parks the thumb at the far right rather than at a magic
            // number off the end of the track, so "as many as fit" reads as the
            // top of the range rather than as an error state. Reaching that end
            // again by hand is the way back to automatic: a track that can leave
            // auto but never re-enter it is a one-way switch.
            value={autoActive ? max : value}
            onChange={(event) => {
              const next = Number(event.target.value);
              if (next >= max) onAuto();
              else onChange(next);
            }}
            aria-label={label}
            aria-valuetext={autoActive ? "Automatic" : `${value} layers`}
            className="h-1 w-28 cursor-pointer appearance-none rounded-full bg-[var(--line)] accent-[var(--accent)]"
          />
          <button
            type="button"
            onClick={onAuto}
            aria-pressed={autoActive}
            title={autoActive ? "Automatic — click to set a number" : "Let the runtime decide"}
            className={`h-9 w-[4.5rem] shrink-0 rounded-md border px-1.5 text-xs tabular-nums transition-colors ${autoActive
              ? "border-[var(--accent)] text-[var(--accent)]"
              : "border-[var(--line)] text-[var(--muted)] hover:bg-[var(--raised)] hover:text-[var(--text)]"}`}
          >
            {autoActive ? "Auto" : value}
          </button>
        </div>
      }
    />
  );
}

/**
 * An on/off switch, on the shared `Toggle` every other settings page uses.
 *
 * `triState` distinguishes "explicitly off" from "not set", because for these
 * settings those are different things and only one of them is a choice the user
 * made.
 */
export function ToggleRow({
  anchor, label, hint, checked, onChange, triState = false, onReset, resetDisabled,
}: {
  anchor?: string;
  label: string;
  hint: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  triState?: boolean;
  onReset?: () => void;
  resetDisabled?: boolean;
}) {
  return (
    <SettingRow
      anchor={anchor}
      label={label}
      description={hint}
      onReset={onReset}
      resetDisabled={resetDisabled}
      control={
        <div className="flex items-center gap-2">
          {triState && <span className="text-xs text-[var(--quiet)]">Default</span>}
          <Toggle checked={checked} onChange={onChange} label={label} />
        </div>
      }
    />
  );
}

/** A labelled dropdown for a setting with several named values. */
export function SelectRow({
  anchor, label, hint, value, options, onChange, onReset, resetDisabled,
}: {
  anchor?: string;
  label: string;
  hint?: string;
  value: string;
  options: { value: string; label: string; hint?: string }[];
  onChange: (value: string) => void;
  onReset?: () => void;
  resetDisabled?: boolean;
}) {
  return (
    <SettingRow
      anchor={anchor}
      label={label}
      description={hint}
      onReset={onReset}
      resetDisabled={resetDisabled}
      control={
        <Select
          value={value}
          options={options}
          onChange={onChange}
          label={label}
          size="sm"
          className="w-32 shrink-0"
        />
      }
    />
  );
}
