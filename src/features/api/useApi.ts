import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * The API page's state, and the one place its command is invoked.
 *
 * # Why the token is held here rather than on the page
 *
 * A minted key is shown exactly once, in the reply to the save that created it.
 * The record keeps a digest, so a second read can never produce it again -- the
 * page must therefore hold it for as long as the person is looking at it, and a
 * reload is an honest "you will not see that again". Keeping it in the hook means
 * the page cannot accidentally clear it by re-rendering.
 */

/** What a key can reach: a stored selection, in one of the two app-wide shapes. */
export type ApiModelSelection =
  | { endpointId: string; model: string }
  | { localModelId: string };

export type ApiKeyView = {
  id: string;
  label: string;
  /** The first characters of the token, for recognising it in a config file. */
  prefix: string;
  models: ApiModelSelection[];
  allowLocalStart: boolean;
  createdAt: string;
  /** When this key last authenticated a request, or null if it never has. */
  lastUsedAt: string | null;
};

export type ApiStatus = {
  enabled: boolean;
  exposeModels: boolean;
  /** Whether a client on this computer may reach it over plain HTTP. */
  allowLocal: boolean;
  /** Whether the endpoint is serving right now. */
  running: boolean;
  /** The base URL a client is configured with, when the socket is up. */
  baseUrl: string | null;
  /** The loopback address, which never depends on the custom endpoint. */
  localUrl: string;
  /** The custom endpoint's name, which is where `baseUrl` comes from. */
  customHost: string;
  /** Whether the custom endpoint's socket actually speaks TLS. */
  tlsActive: boolean;
  error: string | null;
  keys: ApiKeyView[];
  /** Present only in the reply to a save that minted a key. */
  createdToken?: string;
};

/** One save, as operations. Mirrors `api::SaveInput` on the Rust side. */
export type ApiSaveInput = {
  enabled?: boolean;
  exposeModels?: boolean;
  allowLocal?: boolean;
  addKey?: { label: string; models: ApiModelSelection[]; allowLocalStart: boolean };
  updateKey?: {
    id: string;
    label?: string;
    models?: ApiModelSelection[];
    allowLocalStart?: boolean;
  };
  removeKey?: string;
};

export type ApiStore = {
  status: ApiStatus | null;
  error: string | null;
  busy: boolean;
  /** The token of a key minted this session, until it is dismissed. */
  minted: { label: string; token: string } | null;
  dismissMinted: () => void;
  save: (input: ApiSaveInput) => Promise<ApiStatus>;
  refresh: () => Promise<void>;
};

export function useApi(enabled: boolean): ApiStore {
  const [status, setStatus] = useState<ApiStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [minted, setMinted] = useState<{ label: string; token: string } | null>(null);

  const refresh = useCallback(async () => {
    try {
      const next = await invoke<ApiStatus>("api_status");
      setStatus(next);
      setError(null);
    } catch (reason) {
      setError(String(reason));
    }
  }, []);

  // Read once when the page opens, not when it mounts in the modal: the page
  // unmounts whenever anything is opened from it, and a model list that had to be
  // re-read on every return would flicker the switch it is drawn beside.
  useEffect(() => {
    if (!enabled) return;
    void refresh();
  }, [enabled, refresh]);

  // A save can move the listener on the backend, and a failed bind is reported
  // afterwards rather than in the reply to the save. Re-reading on the app's own
  // event is what stops the page claiming "running" for a socket that is not.
  //
  // **The endpoint's event matters here too.** The name and the certificate live in
  // that record, so a change made on the custom endpoint page changes the base URL
  // this page advertises -- and a certificate landing minutes later does most.
  useEffect(() => {
    if (!enabled) return;
    const stops = ["api-event", "endpoint-event"].map((event) =>
      listen(event, () => {
        void refresh();
      }),
    );
    return () => {
      for (const stop of stops) void stop.then((off) => off());
    };
  }, [enabled, refresh]);

  const save = useCallback(
    async (input: ApiSaveInput) => {
      setBusy(true);
      // The keys that existed before this save, so the one it minted can be named in
      // the callout: the reply carries the token but not which key it belongs to,
      // and "new key" is a worse thing to paste a secret under than the label the
      // user just typed.
      const known = new Set(status?.keys.map((key) => key.id) ?? []);
      try {
        const next = await invoke<ApiStatus>("api_save", { input });
        setStatus(next);
        setError(null);
        // A minted token exists for exactly this reply. Taking it here is what makes
        // it visible; the next read of the status does not carry it.
        if (next.createdToken) {
          const added = next.keys.find((key) => !known.has(key.id));
          setMinted({
            label: added?.label ?? input.addKey?.label ?? "New key",
            token: next.createdToken,
          });
        }
        return next;
      } catch (reason) {
        setError(String(reason));
        throw reason;
      } finally {
        setBusy(false);
      }
    },
    [status],
  );

  const dismissMinted = useCallback(() => setMinted(null), []);

  return { status, error, busy, minted, dismissMinted, save, refresh };
}
