import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, emit } from "@tauri-apps/api/event";
import { Check, Download, LoaderCircle, Settings2, Trash2, Volume2 } from "lucide-react";

import { useBuiltinEngines } from "../../../features/audio/useBuiltinEngines";
import { formatBytes } from "../../../features/downloads/format";
import { cachedTtsVoices, loadTtsVoices, subscribeTtsVoices } from "../../../features/tts/voiceList";
import type { Notify } from "../../../features/notifications/types";
import type { TtsSettings, VoiceEntry } from "../../../features/tts/types";
import { HoldToDelete } from "../../HoldToDelete";
import { ANCHOR_ATTRIBUTE } from "../../SettingsSection";

/**
 * The synthesis half of the Text to speech page, split by engine.
 *
 * Piper and audio.cpp are separate headers, the way the local page draws each of
 * its engines: a voice's download page is per engine, and a list that hides
 * which engine a voice belongs to is what makes "download a voice" mean two
 * different pages. Piper's voices come from the voice repo (`.onnx` plus
 * configs); audio.cpp's come from `models/audio` (gguf packages a download or a
 * copy placed there).
 *
 * Choosing is inline rather than behind a page: the list is the picker, and a
 * picker that has to be opened to pick is one more step for the most common thing
 * done here. The tick says which one is in use without tinting the row -- a
 * filled row reads as selected *and* hovered, and this list has both.
 */
export function SpeechSynthesisList({
  onDownload,
  onVoiceSettings,
  onOpenEngines,
  notify,
}: {
  /** The download page each engine installs from. */
  onDownload: (engine: "tts" | "audio") => void;
  /** One voice's settings, named by its model path and the engine that runs it. */
  onVoiceSettings: (voice: string, engine: string) => void;
  /** The Audio engine page, for an engine whose install is not one pinned build. */
  onOpenEngines: () => void;
  notify: Notify;
}) {
  // `null` until the shared list has been read once: a page opened after that
  // draws its rows on the first frame rather than flashing "No voices yet".
  const [voices, setVoices] = useState<VoiceEntry[] | null>(cachedTtsVoices);
  const [settings, setSettings] = useState<TtsSettings | null>(null);
  // A voice cannot speak before its engine exists, so the header's action is
  // chosen by the folder probe rather than always being "Download voice". That
  // button used to be unconditional, which offered a Piper voice to a machine
  // with no `piper.exe` and no way to notice.
  const engines = useBuiltinEngines((message) => notify("error", message));

  useEffect(() => subscribeTtsVoices(setVoices), []);

  const refresh = useCallback(async (force = false) => {
    try {
      // The list may come from the cache; `force` is for a delete or a load that
      // changed it. `tts_settings` is a database read, so it is always asked.
      const [, stored] = await Promise.all([
        loadTtsVoices(force),
        invoke<TtsSettings>("tts_settings"),
      ]);
      setSettings(stored);
    } catch (reason) {
      setVoices((current) => current ?? []);
      notify("error", `Could not read the voices: ${String(reason)}`);
    }
  }, [notify]);

  // Re-read on mount: this component is replaced while another page is open, so
  // coming back from a download is a fresh mount rather than a stale list. The
  // cached rows are already on screen, so this is a correction, not a wait --
  // and it is forced because a voice's `loaded` flag moves when a speech model
  // starts, which a page opened afterwards has to see.
  useEffect(() => {
    void refresh(true);
  }, [refresh]);

  // A speech model becomes the voice the moment it loads, which happens on the
  // chat page or from the microphone. Without this the page would keep saying the
  // previous voice is chosen until it was closed and reopened.
  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    void listen("tts-voice-changed", () => {
      if (live) void refresh(true);
    }).then((unlisten) => {
      if (live) stop = unlisten;
      else unlisten();
    });
    return () => {
      live = false;
      stop?.();
    };
  }, [refresh]);

  const choose = async (voice: VoiceEntry) => {
    // A voice whose family the engine does not know would only fail at speak
    // time; the row is disabled, and this is the guard behind that.
    if (!voice.usable) return;
    if (settings === null) return;
    if (settings.voice === voice.id) return;
    const previous = settings;
    // Painted first, then stored: the tick should follow the press, and a failed
    // save is reported rather than silently undoing it.
    setSettings({ ...settings, voice: voice.id });
    try {
      await invoke("tts_select_voice", { voice: voice.id });
      // The chat page is a sibling and stays mounted, so its Read button has to
      // be told the voice it was waiting for now exists. Not awaited: a failed
      // broadcast must not undo a selection that was already stored.
      void emit("tts-voice-changed").catch(() => undefined);
    } catch (reason) {
      setSettings(previous);
      notify("error", `The voice could not be saved: ${String(reason)}`);
    }
  };

  const removeVoice = async (voice: VoiceEntry) => {
    try {
      // The folder a voice sits under decides the cleanup command, the same way
      // the backend resolves it: a Piper voice carries a config beside the
      // model, an audio.cpp voice does not.
      await invoke(
        voice.engine === "audiocpp" ? "tts_remove_audio_voice" : "tts_remove_voice",
        { voice: voice.id },
      );
      // Re-read both: deleting the selected voice moves the selection back to the
      // built-in one, and the tick has to show where it actually went.
      await refresh(true);
      void emit("tts-voice-changed").catch(() => undefined);
      notify("success", `${voice.name} deleted`);
    } catch (reason) {
      notify("error", `The voice could not be deleted: ${String(reason)}`);
    }
  };

  const selected = settings?.voice ?? null;
  const known = voices ?? [];
  const piper = known.filter((voice) => voice.engine === "piper");
  const audiocpp = known.filter((voice) => voice.engine === "audiocpp");
  const speech = known.filter((voice) => voice.engine === "llamacpp");
  const enginesKnown = engines.engines !== null;
  const piperInstalled = engines.installed("piper");
  const audiocppInstalled = engines.installed("audiocpp");
  /** "Install engine", or the fraction while that install runs. */
  const installLabel = (id: string) =>
    engines.installing === id
      ? engines.progress === null
        ? "Starting"
        : `${Math.round(engines.progress * 100)}%`
      : "Install engine";

  return (
    <article>
      <EngineHeader
        title="Piper"
        subtitle={
          !enginesKnown || voices === null ? (
            <span className="inline-block h-3 w-32 animate-pulse rounded bg-[var(--raised)]" />
          ) : !piperInstalled ? (
            // A voice is a file `piper.exe` reads; offering one before the
            // engine exists is an install that cannot speak.
            "Engine not installed"
          ) : `${piper.length === 0 ? "No voices" : piper.length === 1 ? "1 voice" : `${piper.length} voices`}`
        }
        download={
          !enginesKnown ? null : piperInstalled ? (
            <HeaderAction
              onClick={() => onDownload("tts")}
              icon={<Download size={13} />}
              label="Download voice"
            />
          ) : (
            <HeaderAction
              onClick={() => engines.install("piper")}
              icon={
                engines.installing === "piper" ? (
                  <LoaderCircle size={13} className="animate-spin" />
                ) : (
                  <Download size={13} />
                )
              }
              label={installLabel("piper")}
              disabled={engines.installing !== null}
            />
          )
        }
      />
      <VoiceList
        voices={piper}
        selected={selected}
        onChoose={choose}
        onRemove={removeVoice}
        onSettings={(voice) => onVoiceSettings(voice, "piper")}
        anchor="tts.voices"
        empty={
          voices === null
            ? null
            : "No Piper voices yet. Download one, or add an .onnx voice you already have."
        }
      />

      {/* audio.cpp's voices, which arrive through the same registry once the
          engine ships its own page's models. */}
      <EngineHeader
        title="audio.cpp"
        subtitle={
          !enginesKnown || voices === null ? (
            <span className="inline-block h-3 w-32 animate-pulse rounded bg-[var(--raised)]" />
          ) : !audiocppInstalled ? (
            "Engine not installed"
          ) : `${audiocpp.length === 0 ? "No voices" : audiocpp.length === 1 ? "1 voice" : `${audiocpp.length} voices`}`
        }
        download={
          !enginesKnown ? null : audiocppInstalled ? (
            <HeaderAction
              onClick={() => onDownload("audio")}
              icon={<Download size={13} />}
              label="Download voice"
            />
          ) : (
            // audio.cpp installs from a live release catalog rather than one
            // pinned build, so its own page owns the choice of release.
            <HeaderAction onClick={onOpenEngines} icon={<Settings2 size={13} />} label="Install engine" />
          )
        }
      />
      <VoiceList
        voices={audiocpp}
        selected={selected}
        onChoose={choose}
        onRemove={removeVoice}
        onSettings={(voice) => onVoiceSettings(voice, "audiocpp")}
        anchor="tts.voicesAudiocpp"
        empty={
          voices === null
            ? null
            : "No audio.cpp voices yet. Download one from the audio.cpp models page."
        }
      />

      {/* A speech model is one GGUF that speaks in every language it knows, so
          its row is the model rather than a voice file. It is drawn only while
          the model is loaded: a speech model is a voice when it is ready, and a
          row that started a 2 GB process on a click would be a trap. It carries
          no delete here -- the file belongs to the model library. */}
      {speech.some((voice) => voice.loaded) && (
        <>
          <EngineHeader
            title="llama.cpp"
            subtitle={`${speech.length === 1 ? "1 model" : `${speech.length} models`} · loaded`}
            download={
              <HeaderAction
                onClick={onOpenEngines}
                icon={<Settings2 size={13} />}
                label="Model library"
              />
            }
          />
          <VoiceList
            voices={speech}
            selected={selected}
            onChoose={choose}
            onSettings={(voice) => onVoiceSettings(voice, "llamacpp")}
            anchor="tts.voicesLlama"
            empty={null}
          />
        </>
      )}
    </article>
  );
}

/** One engine's header: name, count, the download that fills it. */
function EngineHeader({
  title,
  subtitle,
  download,
}: {
  title: string;
  subtitle: React.ReactNode;
  download: React.ReactNode;
}) {
  return (
    <div className="flex min-h-[60px] items-center gap-2 px-4 py-3">
      <span className="grid size-9 shrink-0 place-items-center rounded-md text-[var(--muted)]">
        <Volume2 size={16} />
      </span>
      <div className="min-w-0 flex-1">
        <h3 className="truncate text-sm font-medium">{title}</h3>
        <p className="truncate text-xs text-[var(--quiet)]">{subtitle}</p>
      </div>
      {download}
    </div>
  );
}

/**
 * The one button an engine header offers.
 *
 * A header has a single action, and which one it is depends on the folder: an
 * absent engine needs installing, an installed one needs voices. Sharing the
 * drawing keeps those two states from growing two different pill styles.
 */
function HeaderAction({
  onClick,
  icon,
  label,
  disabled = false,
}: {
  onClick: () => void;
  icon: React.ReactNode;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className="inline-flex min-h-8 shrink-0 items-center gap-1.5 rounded-md border border-[var(--line)] px-2.5 text-[12px] text-[var(--text)] transition-colors hover:border-[var(--line-strong)] hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)] disabled:opacity-50"
    >
      {icon}
      <span>{label}</span>
    </button>
  );
}

/** The voices of one engine, with the gear and the held delete. */
function VoiceList({
  voices,
  selected,
  onChoose,
  onRemove,
  onSettings,
  anchor,
  empty,
}: {
  voices: VoiceEntry[];
  selected: string | null;
  onChoose: (voice: VoiceEntry) => void;
  /** Omitted for a model-library voice, which is deleted on the page that owns it. */
  onRemove?: (voice: VoiceEntry) => void;
  onSettings: (voice: string) => void;
  anchor: string;
  /**
   * What the section says when it has no rows, or `null` to say nothing.
   *
   * `null` is "there is nothing to report yet": while the shared list is still
   * being read, an empty section is not an empty library.
   */
  empty: string | null;
}) {
  return (
    <div className="mb-3 ml-[2.75rem] border-l border-[var(--line)] py-1 pl-3" {...{ [ANCHOR_ATTRIBUTE]: anchor }}>
      {voices.map((voice) => {
        const isChosen = voice.usable && selected === voice.id;
        return (
          <div key={voice.id} className={`flex items-center gap-1 ${voice.usable ? "" : "opacity-60"}`}>
            <button
              type="button"
              onClick={() => void onChoose(voice)}
              disabled={!voice.usable}
              aria-pressed={isChosen}
              title={voice.usable ? voice.id : "This model's family isn't supported by the installed engine yet."}
              className="flex min-h-9 min-w-0 flex-1 items-center gap-3 rounded-md py-1.5 pl-1 pr-2 text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)] disabled:cursor-not-allowed"
            >
              <Volume2
                size={14}
                className={`shrink-0 ${isChosen ? "text-[var(--accent)]" : "text-[var(--quiet)]"}`}
              />
              <div className="min-w-0 flex-1">
                <h4 className="truncate text-xs font-medium text-[var(--muted)]">{voice.name}</h4>
                <p className="truncate text-[11px] text-[var(--quiet)]">
                  {voice.usable ? (
                    <>
                      {/* `0` means the audio.cpp engine has not answered a
                          synthesis for this voice yet; a rate would be a guess. */}
                      {voice.sampleRate > 0 ? `${(voice.sampleRate / 1000).toFixed(1)} kHz · ` : ""}
                      {formatBytes(voice.size)}
                    </>
                  ) : (
                    <>Needs a newer engine · {formatBytes(voice.size)}</>
                  )}
                </p>
              </div>
              {isChosen && <Check size={14} className="shrink-0 text-[var(--accent)]" />}
            </button>
            {/* Beside the row rather than inside it: a press on the row means
                "use this voice", and a press on the gear means "change it".
                Two buttons in one target is how both become unreliable. */}
            <button
              type="button"
              onClick={() => onSettings(voice.id)}
              disabled={!voice.usable}
              aria-label={`${voice.name} settings`}
              title={voice.usable ? `${voice.name} settings` : "No settings until an engine supports this family"}
              className="grid size-8 shrink-0 place-items-center rounded-md text-[var(--quiet)] transition-colors hover:bg-[var(--raised)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)] disabled:cursor-not-allowed disabled:opacity-40"
            >
              <Settings2 size={14} />
            </button>
            {onRemove && (
              <HoldToDelete
                onConfirm={() => void onRemove(voice)}
                label={`Delete ${voice.name}`}
                title="Delete voice"
                className="grid size-8 shrink-0 place-items-center rounded-md text-[var(--quiet)] transition-colors hover:bg-[var(--raised)] hover:text-[var(--danger)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                <Trash2 size={14} />
              </HoldToDelete>
            )}
          </div>
        );
      })}
      {/* Nothing from this engine, while the other may carry some -- so the
          sentence is per section rather than page-wide. */}
      {empty !== null && voices.length === 0 && (
        <p className="py-2 text-xs text-[var(--quiet)]">{empty}</p>
      )}
    </div>
  );
}
