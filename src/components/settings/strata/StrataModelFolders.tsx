import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, HardDrive, Pencil, Trash2 } from "lucide-react";

import type { StrataModel } from "../../../features/strata/types";
import { HoldToDelete } from "../../HoldToDelete";
import { StrataModelTree } from "./StrataModelTree";

/**
 * The model folders and files Strata is allowed to use.
 *
 * One row per model, in the same disclosure shape the llama.cpp page uses for
 * its engines: press the row to open the files Strata will read. A row is a
 * *pointer*, not a copy, so the remove control forgets the path and leaves the
 * files where they are.
 *
 * The title is the model's nickname. Pressing it turns it into an input so
 * two builds with the same Strata title (a default and a custom copy, say) can
 * be told apart; the path stays the second line, since that is what actually
 * differs between them.
 */
export function StrataModelFolders({
  models,
  selectedId,
  onSelect,
  onRemove,
  onRename,
}: {
  models: StrataModel[];
  selectedId: string;
  onSelect: (id: string) => void;
  onRemove: (id: string) => void;
  onRename: (id: string, nickname: string | null) => void;
}) {
  const [openId, setOpenId] = useState("");

  const toggle = (id: string) => {
    // Pressing a row also makes it the model the Start button acts on, so the
    // thing being inspected is the thing that will be launched.
    onSelect(id);
    setOpenId((current) => (current === id ? "" : id));
  };

  return (
    <div>
      {models.length === 0 ? (
        <div className="px-4 pb-5 pt-1">
          <p className="text-sm text-[var(--muted)]">No Strata models added.</p>
          <p className="mt-1 text-xs text-[var(--quiet)]">
            Add the folder Strata downloads into, or one model file. ProjectZ reads it where it is and never copies it.
          </p>
        </div>
      ) : (
        <div className="divide-y divide-[var(--line)]">
          {models.map((model) => (
            <StrataModelRow
              key={model.id}
              model={model}
              open={openId === model.id}
              selected={model.id === selectedId}
              onToggle={() => toggle(model.id)}
              onSelect={() => onSelect(model.id)}
              onRemove={() => onRemove(model.id)}
              onRename={(nickname) => onRename(model.id, nickname)}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function StrataModelRow({
  model,
  open,
  selected,
  onToggle,
  onSelect,
  onRemove,
  onRename,
}: {
  model: StrataModel;
  open: boolean;
  selected: boolean;
  onToggle: () => void;
  onSelect: () => void;
  onRemove: () => void;
  onRename: (nickname: string | null) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const editingRef = useRef(false);
  const inputRef = useRef<HTMLInputElement>(null);

  const label = model.nickname?.trim() || model.name;

  useEffect(() => {
    if (!editing) return;
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [editing]);

  const startEditing = () => {
    onSelect();
    setDraft(model.nickname ?? "");
    editingRef.current = true;
    setEditing(true);
  };

  /** Commits on Enter/blur; Escape closes without writing. Empty clears the
   * nickname and falls back to Strata's own title. */
  const finish = (save: boolean) => {
    if (!editingRef.current) return;
    editingRef.current = false;
    setEditing(false);
    if (!save) return;
    const next = draft.trim();
    const current = (model.nickname ?? "").trim();
    if (next !== current) onRename(next || null);
  };

  return (
    <article>
      {/* The same header shape as an engine group on the llama.cpp page: a
          plain 36px icon, the name and one muted line, then the controls. The
          row toggles the files underneath. A chosen model is marked by the
          left rule, not a filled row: the list is a list of files, not a stack
          of cards. */}
      <div className={`group/row flex min-h-[68px] items-center gap-2 border-l-2 px-4 py-3 ${selected ? "border-[var(--accent)]" : "border-transparent"}`}>
        <button
          type="button"
          onClick={onToggle}
          aria-expanded={open}
          aria-label={`${open ? "Collapse" : "Expand"} ${label}`}
          title={model.path}
          className="grid size-9 shrink-0 place-items-center rounded-md text-[var(--muted)] transition-colors group-hover/row:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
        >
          <HardDrive size={16} />
        </button>
        <div className="min-w-0 flex-1">
          {editing ? (
            <input
              ref={inputRef}
              type="text"
              aria-label={`Nickname for ${model.name}`}
              value={draft}
              maxLength={80}
              placeholder={model.name}
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  finish(true);
                } else if (event.key === "Escape") {
                  event.preventDefault();
                  finish(false);
                }
              }}
              onBlur={() => finish(true)}
              className="h-7 w-full rounded-md border border-[var(--accent)] bg-[var(--rail)] px-2 text-sm font-medium text-[var(--text)] shadow-[0_0_0_3px_color-mix(in_srgb,var(--accent)_16%,transparent)] outline-none placeholder:text-[var(--quiet)]"
            />
          ) : (
            <button
              type="button"
              onClick={startEditing}
              title={model.nickname ? `${model.name} — click to rename` : "Click to rename"}
              className="group/name -mx-1 flex max-w-full items-center gap-1 rounded-md px-1 text-left text-sm font-medium text-[var(--text)] transition-colors hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
            >
              <span className="truncate">{label}</span>
              <Pencil size={11} className="shrink-0 text-[var(--quiet)] opacity-0 transition-opacity group-hover/name:opacity-100 group-focus-visible/name:opacity-100" aria-hidden="true" />
            </button>
          )}
          <button
            type="button"
            onClick={onToggle}
            title={model.path}
            className="mt-0.5 block w-full truncate text-left text-xs text-[var(--quiet)] transition-colors hover:text-[var(--muted)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
          >
            {model.path}
          </button>
        </div>
        <button
          type="button"
          onClick={onToggle}
          aria-expanded={open}
          aria-label={`${open ? "Collapse" : "Expand"} ${label}`}
          className="grid size-9 shrink-0 place-items-center rounded-md text-[var(--quiet)] transition-colors hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
        >
          {open ? <ChevronDown size={16} /> : <ChevronRight size={16} />}
        </button>
        {!model.present && <span className="shrink-0 text-[11px] text-[var(--danger)]">Missing</span>}
        <HoldToDelete
          onConfirm={onRemove}
          label={`Remove ${label} from the list`}
          title="Remove from list (files stay on disk)"
          className="grid size-8 shrink-0 place-items-center rounded-md text-[var(--quiet)] hover:bg-[var(--raised)] hover:text-[var(--danger)]"
        >
          <Trash2 size={16} />
        </HoldToDelete>
      </div>
      {open && (
        <div className="mb-3 ml-[2.75rem] border-l border-[var(--line)] py-1 pl-3">
          <StrataModelTree modelId={model.id} />
        </div>
      )}
    </article>
  );
}
