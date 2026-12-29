import { useMemo, useState } from "react";
import { Check, Plus, X } from "lucide-react";

import { useModelRegistry } from "../../features/models/useModelRegistry";
import type { ApiModelSelection } from "../../features/api/useApi";

/**
 * Choosing which models a key can reach.
 *
 * # Why this is a list of ticks, not a dropdown with checkmarks
 *
 * A key's scope is the whole point of the feature: "hermes reaches these two local
 * models and that provider". A picker that closed after one choice would make the
 * user open it again per model, and the currently chosen set would have to be
 * re-read from a button's label. A list that stays open is that set, drawn.
 *
 * # Why a local model is offered even when it is not loaded
 *
 * Because the grant is the thing being decided, not the current state. The switch
 * beside the list says whether this key may start one; a list that only offered the
 * ones already resident would make that switch look like it applied to nothing.
 */

/** One selectable model, in the app's two selection shapes. */
type Choice = {
  /** `endpoint:model` or the local model's id, matching the stored selection. */
  key: string;
  label: string;
  /** The second line: the provider, or "Local". */
  sub: string;
  selection: ApiModelSelection;
};

export function ApiModelPicker({
  value,
  onChange,
  disabled = false,
}: {
  value: ApiModelSelection[];
  onChange: (next: ApiModelSelection[]) => void;
  disabled?: boolean;
}) {
  const { endpoints, localModels } = useModelRegistry(0);
  const [open, setOpen] = useState(false);

  // The same identities the backend stores: a remote model is `endpoint:model`
  // because two providers can serve one name, and a local model is its stored id
  // because two GGUF files can share a name.
  const options = useMemo<Choice[]>(() => {
    const remote = endpoints
      .filter((endpoint) => endpoint.enabled)
      .flatMap((endpoint) =>
        endpoint.models.map((model) => ({
          key: `${endpoint.id}:${model}`,
          label: model,
          sub: endpoint.name,
          selection: { endpointId: endpoint.id, model } as ApiModelSelection,
        })),
      );
    const local = localModels
      .filter((model) => model.present)
      .map((model) => ({
        key: model.id,
        label: model.name,
        sub: "Local",
        selection: { localModelId: model.id } as ApiModelSelection,
      }));
    return [...local, ...remote];
  }, [endpoints, localModels]);

  const chosen = new Set(
    value.map((selection) =>
      "localModelId" in selection
        ? selection.localModelId
        : `${selection.endpointId}:${selection.model}`,
    ),
  );

  const toggle = (choice: Choice) => {
    const next = chosen.has(choice.key)
      ? value.filter((selection) =>
          "localModelId" in selection
            ? selection.localModelId !== choice.key
            : `${selection.endpointId}:${selection.model}` !== choice.key,
        )
      : [...value, choice.selection];
    onChange(next);
  };

  return (
    <div className="w-full">
      <div className="flex flex-wrap items-center gap-1.5">
        {value.length === 0 ? (
          <p className="text-[12px] text-[var(--quiet)]">
            No models yet — this key can reach nothing.
          </p>
        ) : (
          value.map((selection) => {
            const key =
              "localModelId" in selection
                ? selection.localModelId
                : `${selection.endpointId}:${selection.model}`;
            const label =
              options.find((option) => option.key === key)?.label ??
              ("localModelId" in selection ? selection.localModelId : selection.model);
            return (
              <span
                key={key}
                className="inline-flex items-center gap-1 rounded-md bg-[var(--raised)] py-1 pl-2 pr-1 text-[12px] text-[var(--text)]"
              >
                {label}
                <button
                  type="button"
                  aria-label={`Remove ${label}`}
                  disabled={disabled}
                  onClick={() => onChange(value.filter((entry) => entry !== selection))}
                  className="rounded p-0.5 text-[var(--quiet)] transition-colors hover:text-[var(--danger)] focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-[var(--accent)] disabled:opacity-40"
                >
                  <X size={12} aria-hidden="true" />
                </button>
              </span>
            );
          })
        )}
        <button
          type="button"
          onClick={() => setOpen((shown) => !shown)}
          disabled={disabled}
          aria-expanded={open}
          className="inline-flex min-h-7 items-center gap-1 rounded-md border border-[var(--line)] px-2 text-[12px] text-[var(--muted)] transition-colors hover:border-[var(--line-strong)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-[var(--accent)] disabled:opacity-40"
        >
          <Plus size={12} aria-hidden="true" />
          Add model
        </button>
      </div>

      {open ? (
        <div className="mt-2 max-h-64 overflow-y-auto rounded-lg border border-[var(--line)] bg-[var(--panel)]">
          {options.length === 0 ? (
            <p className="px-3 py-4 text-[12px] text-[var(--quiet)]">
              No models are installed or enabled. Add one under Providers or Local models first.
            </p>
          ) : (
            options.map((option) => {
              const ticked = chosen.has(option.key);
              return (
                <button
                  key={option.key}
                  type="button"
                  onClick={() => toggle(option)}
                  className="flex w-full items-center gap-2.5 px-3 py-2 text-left transition-colors hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-[var(--accent)]"
                >
                  <span
                    className={`grid size-4 shrink-0 place-items-center rounded border ${
                      ticked
                        ? "border-[var(--accent)] bg-[var(--accent)] text-[var(--page)]"
                        : "border-[var(--line-strong)]"
                    }`}
                  >
                    {ticked ? <Check size={11} aria-hidden="true" /> : null}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[13px]">{option.label}</span>
                    <span className="block text-[11px] text-[var(--quiet)]">{option.sub}</span>
                  </span>
                </button>
              );
            })
          )}
        </div>
      ) : null}
    </div>
  );
}
