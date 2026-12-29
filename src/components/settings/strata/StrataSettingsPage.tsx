import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { FilePlus2, FolderPlus, Play, Square } from "lucide-react";

import type { Notify } from "../../../features/notifications/types";
import type { StrataLaunchSettings } from "../../../features/strata/types";
import {
  DRAFTING_CHOICES,
  formatStrataContext,
  KV_CHOICES,
  parseStrataContext,
  STRATA_CONTEXT_MAX,
  STRATA_CONTEXT_MIN,
  STRATA_DEFAULT_SETTINGS,
  TUNE_CHOICES,
  VISION_CHOICES,
} from "../../../features/strata/types";
import { useStrataInstall } from "../../../features/strata/useStrataInstall";
import { useStrataModels } from "../../../features/strata/useStrataModels";
import { useStrataStatus } from "../../../features/strata/useStrataStatus";
import { FlashHighlight, SettingRow, SettingsPageTitle, SettingsSection } from "../../SettingsSection";
import { NumberInput } from "../model/shared";
import { NumberRow, SelectRow, SliderRow, ToggleRow } from "../model/ModelControls";
import { StrataModelFolders } from "./StrataModelFolders";
import { StrataProgress } from "./StrataProgress";

/** How long after the last change a setting is written. */
const SAVE_DELAY_MS = 600;

/**
 * Strata: the second local runtime.
 *
 * Models are added by pointing at a folder or file; Strata's own `scan` says
 * what they are, so the family and build are never hardcoded here. Starting
 * passes that identification back with `--model-path`, which is what makes
 * Strata use the files in place. Settings save themselves.
 */
export function StrataSettingsPage({ notify, onChanged }: { notify: Notify; onChanged?: () => void }) {
  const { status, refresh: refreshStatus } = useStrataStatus();
  const { models, add, remove, rename } = useStrataModels();
  const { install } = useStrataInstall();

  const [selectedId, setSelectedId] = useState("");
  const [settings, setSettings] = useState<StrataLaunchSettings | null>(null);
  /** The model the loaded settings belong to, so an autosave cannot land on a new one. */
  const [loadedFor, setLoadedFor] = useState("");
  const savedRef = useRef("");
  const [busy, setBusy] = useState(false);

  // The selection follows the stored one while it exists, then the first row.
  useEffect(() => {
    if (selectedId && models.some((model) => model.id === selectedId)) return;
    const stored = status?.selected_model_id?.replace(/^strata:/, "") ?? "";
    if (stored && models.some((model) => model.id === stored)) {
      setSelectedId(stored);
      return;
    }
    setSelectedId(models[0]?.id ?? "");
  }, [models, status?.selected_model_id, selectedId]);

  useEffect(() => {
    setSettings(null);
    setLoadedFor("");
    if (!selectedId) return;
    let live = true;
    void invoke<StrataLaunchSettings>("strata_settings", { modelId: selectedId })
      .then((value) => {
        if (!live) return;
        setSettings(value);
        savedRef.current = JSON.stringify(value);
        setLoadedFor(selectedId);
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [selectedId]);

  // Autosave: one write per pause, never one per keystroke. The serialised
  // record is compared with the last saved one, so re-renders and the write's
  // own echo cannot start another write.
  useEffect(() => {
    if (!settings || !selectedId || loadedFor !== selectedId) return;
    const serialised = JSON.stringify(settings);
    if (serialised === savedRef.current) return;
    const timer = window.setTimeout(() => {
      void invoke<StrataLaunchSettings>("strata_settings_save", { modelId: selectedId, settings })
        .then((saved) => {
          savedRef.current = JSON.stringify(saved);
          setSettings(saved);
        })
        .catch((reason: unknown) => notify("error", String(reason)));
    }, SAVE_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [settings, selectedId, loadedFor, notify]);

  const patch = useCallback((partial: Partial<StrataLaunchSettings>) => {
    setSettings((current) => (current ? { ...current, ...partial } : current));
  }, []);

  const select = useCallback((id: string) => {
    setSelectedId(id);
    void invoke("strata_model_select", { id: `strata:${id}` }).catch(() => undefined);
  }, []);

  const addPath = useCallback(
    async (path: string | null) => {
      if (!path) return;
      try {
        const added = await add(path);
        notify("success", added.length > 1 ? `Added ${added.length} models` : "Model added");
        onChanged?.();
      } catch (reason) {
        notify("error", String(reason));
      }
    },
    [add, notify, onChanged],
  );

  const addFolder = useCallback(async () => {
    const chosen = await open({ directory: true, multiple: false, title: "Choose a model folder" });
    await addPath(typeof chosen === "string" ? chosen : null);
  }, [addPath]);

  const addFile = useCallback(async () => {
    const chosen = await open({
      multiple: false,
      title: "Choose a model file",
      filters: [{ name: "Model", extensions: ["gguf", "strata"] }],
    });
    await addPath(typeof chosen === "string" ? chosen : null);
  }, [addPath]);

  const removeModel = useCallback(
    async (id: string) => {
      try {
        await remove(id);
        notify("success", "Removed from the list. The files were left where they are.");
        onChanged?.();
      } catch (reason) {
        notify("error", String(reason));
      }
    },
    [notify, onChanged, remove],
  );

  const renameModel = useCallback(
    async (id: string, nickname: string | null) => {
      try {
        await rename(id, nickname);
        // The chat picker, API model list and statistics read the name from the
        // local model registry, so tell the app the list changed.
        onChanged?.();
      } catch (reason) {
        notify("error", String(reason));
      }
    },
    [notify, onChanged, rename],
  );

  const start = useCallback(async () => {
    if (!selectedId) return;
    setBusy(true);
    try {
      void invoke("strata_model_select", { id: `strata:${selectedId}` });
      await invoke("strata_launch", { modelId: `strata:${selectedId}` });
      refreshStatus();
    } catch (reason) {
      notify("error", String(reason));
    } finally {
      setBusy(false);
    }
  }, [notify, refreshStatus, selectedId]);

  const stop = useCallback(async () => {
    try {
      await invoke("strata_stop");
      refreshStatus();
    } catch (reason) {
      notify("error", String(reason));
    }
  }, [notify, refreshStatus]);

  const loading = Boolean(status?.loading_model_id);
  const running = Boolean(status?.loaded_model_id);
  // Only a process this app owns can actually be stopped. An adopted server is
  // detached, so the button offers Start instead of a Stop that would do nothing.
  const stoppable = loading || (running && Boolean(status?.owned));
  const selectedModel = useMemo(() => models.find((model) => model.id === selectedId), [models, selectedId]);
  const contextTokens = parseStrataContext(settings?.context ?? "") ?? parseStrataContext(STRATA_DEFAULT_SETTINGS.context) ?? STRATA_CONTEXT_MAX;

  return (
    <div>
      <SettingsPageTitle>
        <h2 className="text-[17px] font-semibold tracking-tight">Strata</h2>
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => (stoppable ? void stop() : void start())}
            disabled={!selectedId || busy || (!stoppable && !install?.found)}
            title={stoppable ? "Stop the model" : "A first start can take several minutes"}
            className="inline-flex min-h-9 items-center gap-1.5 rounded-md bg-[var(--text)] px-3 text-[12px] font-medium text-[var(--page)] transition-colors hover:bg-[var(--accent)] hover:text-[var(--accent-ink)] disabled:cursor-not-allowed disabled:opacity-40 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
          >
            {stoppable ? <Square size={13} /> : <Play size={13} />}
            {stoppable ? "Stop" : running ? "Restart model" : "Start model"}
          </button>
        </div>
      </SettingsPageTitle>

      {!install?.found && (
        <p className="mb-4 px-1 text-[12px] text-[var(--muted)]">
          Strata is not installed. Install it in Settings → Engines.
        </p>
      )}

      <StrataProgress status={status} />

      <SettingsSection
        title="Models"
        actions={
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => void addFolder()}
              className="inline-flex min-h-8 items-center gap-1.5 rounded-md border border-[var(--line)] px-2.5 text-[12px] text-[var(--text)] transition-colors hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
            >
              <FolderPlus size={13} />
              Folder
            </button>
            <button
              type="button"
              onClick={() => void addFile()}
              className="inline-flex min-h-8 items-center gap-1.5 rounded-md border border-[var(--line)] px-2.5 text-[12px] text-[var(--text)] transition-colors hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
            >
              <FilePlus2 size={13} />
              File
            </button>
          </div>
        }
      >
        <div data-settings-anchor="strata.models">
          <FlashHighlight anchor="strata.models" />
          <StrataModelFolders
            models={models}
            selectedId={selectedId}
            onSelect={select}
            onRemove={(id) => void removeModel(id)}
            onRename={(id, nickname) => void renameModel(id, nickname)}
          />
        </div>
      </SettingsSection>

      {settings && (
        <SettingsSection title="Launch options">
          <NumberRow
            anchor="strata.context"
            label="Context"
            hint={`How much conversation the model keeps in memory · ${contextTokens.toLocaleString()} tokens`}
            value={contextTokens}
            min={STRATA_CONTEXT_MIN}
            max={STRATA_CONTEXT_MAX}
            logarithmic
            onChange={(tokens) => patch({ context: formatStrataContext(tokens) })}
            onReset={() => patch({ context: STRATA_DEFAULT_SETTINGS.context })}
            resetDisabled={settings.context === STRATA_DEFAULT_SETTINGS.context}
          />
          <SelectRow
            anchor="strata.kv"
            label="Conversation memory"
            hint="The KV cache format. Smaller formats use less memory."
            value={settings.kv}
            options={KV_CHOICES.map((value) => ({ value, label: value }))}
            onChange={(kv) => patch({ kv })}
            onReset={() => patch({ kv: STRATA_DEFAULT_SETTINGS.kv })}
            resetDisabled={settings.kv === STRATA_DEFAULT_SETTINGS.kv}
          />
          <SelectRow
            anchor="strata.vision"
            label="Read pictures"
            hint="Whether the model can look at images."
            value={settings.vision}
            options={VISION_CHOICES.map((value) => ({ value, label: value }))}
            onChange={(vision) => patch({ vision })}
            onReset={() => patch({ vision: STRATA_DEFAULT_SETTINGS.vision })}
            resetDisabled={settings.vision === STRATA_DEFAULT_SETTINGS.vision}
          />
          <SliderRow
            anchor="strata.parallel"
            label="Parallel requests"
            hint="How many can run at once. Auto fits them to the card."
            value={settings.parallel ?? 1}
            min={1}
            max={64}
            autoActive={settings.parallel === null}
            onAuto={() => patch({ parallel: null })}
            onChange={(parallel) => patch({ parallel })}
            onReset={() => patch({ parallel: STRATA_DEFAULT_SETTINGS.parallel })}
            resetDisabled={settings.parallel === STRATA_DEFAULT_SETTINGS.parallel}
          />
          <SelectRow
            anchor="strata.mtp"
            label="Draft layer"
            hint="The speculative draft layer Strata may use."
            value={settings.mtp === null ? "auto" : settings.mtp ? "on" : "off"}
            options={[
              { value: "auto", label: "Auto" },
              { value: "on", label: "On" },
              { value: "off", label: "Off" },
            ]}
            onChange={(choice) => patch({ mtp: choice === "auto" ? null : choice === "on" })}
            onReset={() => patch({ mtp: STRATA_DEFAULT_SETTINGS.mtp })}
            resetDisabled={settings.mtp === STRATA_DEFAULT_SETTINGS.mtp}
          />
          <ToggleRow
            anchor="strata.leaveRoom"
            label="Leave room for other work"
            hint="Off uses the full card and RAM, the app's Full performance — it pins the expert arena and makes cold prefill several times faster. On keeps 5–8 GB of RAM free."
            checked={settings.leave_room}
            onChange={(leave_room) => patch({ leave_room })}
            onReset={() => patch({ leave_room: STRATA_DEFAULT_SETTINGS.leave_room })}
            resetDisabled={settings.leave_room === STRATA_DEFAULT_SETTINGS.leave_room}
          />
          <SelectRow
            anchor="strata.drafting"
            label="Drafting"
            hint="How the draft layer is chosen."
            value={settings.drafting}
            options={DRAFTING_CHOICES.map((value) => ({ value, label: value }))}
            onChange={(drafting) => patch({ drafting })}
            onReset={() => patch({ drafting: STRATA_DEFAULT_SETTINGS.drafting })}
            resetDisabled={settings.drafting === STRATA_DEFAULT_SETTINGS.drafting}
          />
          <SelectRow
            anchor="strata.tune"
            label="Tuning"
            hint="How thoroughly Strata tunes the launch for this machine."
            value={settings.tune}
            options={TUNE_CHOICES.map((value) => ({ value, label: value }))}
            onChange={(tune) => patch({ tune })}
            onReset={() => patch({ tune: STRATA_DEFAULT_SETTINGS.tune })}
            resetDisabled={settings.tune === STRATA_DEFAULT_SETTINGS.tune}
          />
          <SettingRow
            anchor="strata.port"
            label="Port"
            onReset={() => patch({ port: STRATA_DEFAULT_SETTINGS.port })}
            resetDisabled={settings.port === STRATA_DEFAULT_SETTINGS.port}
            control={
              <NumberInput
                label="Port"
                value={settings.port}
                min={1024}
                max={65535}
                onChange={(port) => patch({ port })}
              />
            }
          />
          <SettingRow
            anchor="strata.dataDir"
            label="Downloads folder"
            stacked
            onReset={() => patch({ data_dir: STRATA_DEFAULT_SETTINGS.data_dir })}
            resetDisabled={settings.data_dir === STRATA_DEFAULT_SETTINGS.data_dir}
            control={
              <div className="flex items-center gap-2">
                <input
                  type="text"
                  aria-label="Strata data folder"
                  value={settings.data_dir ?? ""}
                  onChange={(event) => patch({ data_dir: event.target.value || null })}
                  placeholder="Strata's own folder"
                  className="h-9 min-w-0 flex-1 rounded-md border border-[var(--line)] bg-[var(--rail)] px-2.5 text-[12px] text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
                />
                <button
                  type="button"
                  onClick={() => {
                    void open({ directory: true, multiple: false, title: "Choose a download folder" }).then((chosen) => {
                      if (typeof chosen === "string") patch({ data_dir: chosen });
                    });
                  }}
                  className="inline-flex min-h-9 shrink-0 items-center rounded-md border border-[var(--line)] px-2.5 text-[12px] text-[var(--text)] hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
                >
                  Browse
                </button>
              </div>
            }
          />
          <ToggleRow
            anchor="strata.restart"
            label="Restart a serving model"
            hint="Off by default. On, starting this model stops whatever Strata is serving with different choices."
            checked={settings.restart}
            onChange={(restart) => patch({ restart })}
            onReset={() => patch({ restart: STRATA_DEFAULT_SETTINGS.restart })}
            resetDisabled={settings.restart === STRATA_DEFAULT_SETTINGS.restart}
          />
          <SettingRow
            anchor="strata.extraArgs"
            label="Extra arguments"
            stacked
            onReset={() => patch({ extra_args: STRATA_DEFAULT_SETTINGS.extra_args })}
            resetDisabled={settings.extra_args === STRATA_DEFAULT_SETTINGS.extra_args}
            control={
              <input
                type="text"
                aria-label="Extra Strata arguments"
                value={settings.extra_args ?? ""}
                onChange={(event) => patch({ extra_args: event.target.value || null })}
                placeholder="--set draft-conf=0.35"
                className="h-9 w-full rounded-md border border-[var(--line)] bg-[var(--rail)] px-2.5 font-mono text-[12px] text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              />
            }
          />
        </SettingsSection>
      )}

      {selectedModel && !selectedModel.present && (
        <p className="px-1 text-[11px] text-[var(--danger)]">The selected model's files are no longer where they were.</p>
      )}
    </div>
  );
}
