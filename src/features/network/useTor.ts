import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

/**
 * The Tor settings page's state, and the one place its commands are invoked.
 *
 * The Rust side owns the policy snapshot and the Tor process; this hook mirrors
 * what `tor_status` reports and re-reads it while Tor is starting so the page
 * flips to "Connected" without the user reopening it.
 */

export type TorScopes = {
  web: boolean;
  mcp: boolean;
  providers: boolean;
};

export type TorSettings = {
  enabled: boolean;
  scopes: TorScopes;
};

export type TorStatus = {
  settings: TorSettings;
  installed: boolean;
  installedVersion: string | null;
  running: boolean;
  ready: boolean;
  port: number | null;
  installing: boolean;
  error: string | null;
};

export type TorStore = {
  status: TorStatus | null;
  error: string | null;
  busy: boolean;
  installing: boolean;
  refresh: () => Promise<void>;
  save: (next: TorSettings) => Promise<TorStatus>;
  install: () => Promise<TorStatus>;
};

export function useTor(enabled: boolean): TorStore {
  const [status, setStatus] = useState<TorStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [installing, setInstalling] = useState(false);

  const refresh = useCallback(async () => {
    try {
      const next = await invoke<TorStatus>("tor_status");
      setStatus(next);
      setError(null);
    } catch (reason) {
      setError(String(reason));
    }
  }, []);

  useEffect(() => {
    if (!enabled) return;
    void refresh();
  }, [enabled, refresh]);

  // Tor opens its SOCKS port before it has a circuit. Polling only during that
  // window keeps idle cost at zero once connected.
  const waiting = status?.running === true && !status.ready;
  useEffect(() => {
    if (!enabled || !waiting) return;
    const timer = window.setInterval(() => {
      void refresh();
    }, 750);
    return () => window.clearInterval(timer);
  }, [enabled, waiting, refresh]);

  const save = useCallback(async (next: TorSettings) => {
    setBusy(true);
    try {
      const updated = await invoke<TorStatus>("tor_save", { input: next });
      setStatus(updated);
      setError(null);
      return updated;
    } catch (reason) {
      setError(String(reason));
      throw reason;
    } finally {
      setBusy(false);
    }
  }, []);

  const install = useCallback(async () => {
    setInstalling(true);
    setBusy(true);
    try {
      const updated = await invoke<TorStatus>("tor_install");
      setStatus(updated);
      setError(null);
      return updated;
    } catch (reason) {
      setError(String(reason));
      throw reason;
    } finally {
      setInstalling(false);
      setBusy(false);
    }
  }, []);

  return { status, error, busy, installing, refresh, save, install };
}
