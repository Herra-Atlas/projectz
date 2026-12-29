import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown } from "lucide-react";

/** The top-level views the statistics page can switch between. */
export type StatisticsView = "default" | "api" | "tor";

const VIEWS: { key: StatisticsView; label: string; hint: string }[] = [
  { key: "default", label: "Default view", hint: "Conversations, models and tools" },
  { key: "api", label: "API", hint: "OpenAI-compatible endpoint only" },
  { key: "tor", label: "Tor", hint: "Traffic routed through Tor" },
];

/**
 * The wider view selector beside the timeframe control.
 *
 * A dropdown rather than another segmented row: the page's header already holds
 * six timeframe buttons, and a second row of three beside them would crowd both.
 * The current view's name stays on the trigger, so the page always says which
 * slice of statistics it is drawing.
 */
export default function ViewSwitcher({
  value,
  onChange,
}: {
  value: StatisticsView;
  onChange: (next: StatisticsView) => void;
}) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: MouseEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onPointer);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onPointer);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const current = VIEWS.find((view) => view.key === value) ?? VIEWS[0];

  return (
    <div ref={rootRef} className="relative shrink-0">
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
        className="inline-flex min-h-8 items-center gap-1.5 rounded-lg border border-[var(--line)] bg-[var(--panel)] px-2.5 text-xs text-[var(--text)] transition-colors hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
      >
        {current.label}
        <ChevronDown
          size={13}
          className={`text-[var(--quiet)] transition-transform ${open ? "rotate-180" : ""}`}
        />
      </button>
      {open ? (
        <div
          role="menu"
          aria-label="Statistics view"
          className="absolute right-0 top-full z-20 mt-1 w-56 rounded-lg border border-[var(--line)] bg-[var(--rail)] p-1 shadow-[0_12px_32px_-16px_rgba(0,0,0,0.65)]"
        >
          {VIEWS.map((view) => {
            const selected = view.key === value;
            return (
              <button
                key={view.key}
                type="button"
                role="menuitemradio"
                aria-checked={selected}
                onClick={() => {
                  onChange(view.key);
                  setOpen(false);
                }}
                className="flex w-full items-start gap-2 rounded-md px-2.5 py-2 text-left transition-colors hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-[var(--accent)]"
              >
                <span className="grid size-4 shrink-0 place-items-center pt-0.5">
                  {selected ? <Check size={13} className="text-[var(--accent)]" /> : null}
                </span>
                <span className="min-w-0">
                  <span className="block text-xs text-[var(--text)]">{view.label}</span>
                  <span className="block text-[11px] leading-4 text-[var(--quiet)]">
                    {view.hint}
                  </span>
                </span>
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}
