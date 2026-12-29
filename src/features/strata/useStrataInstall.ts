import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type { StrataInstallStatus } from "./types";

/**
 * Whether Strata is installed, plus the one-click install and its updater.
 *
 * `status` runs `strata --version` and nothing else. The install runs Strata's
 * own published installer and streams its output; the update calls are buttons,
 * not effects, because they reach the network and can change the installation.
 */
export function useStrataInstall() {
  const [install, setInstall] = useState<StrataInstallStatus | null>(null);
  const [checking, setChecking] = useState(false);
  const [updating, setUpdating] = useState(false);
  const [installing, setInstalling] = useState(false);
  /** The last line the installer printed, shown while it runs. */
  const [installLog, setInstallLog] = useState("");

  const refresh = useCallback(async () => {
    try {
      setInstall(await invoke<StrataInstallStatus>("strata_install_status"));
    } catch {
      setInstall({ found: false, version: null, path: null, message: "The install check failed." });
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // The installer is a child process; the handler streams its stdout/stderr so
  // the page can show the download moving rather than an idle spinner.
  useEffect(() => {
    let stop: (() => void) | undefined;
    void listen<{ line?: string }>("strata-install-log", (event) => {
      if (event.payload?.line) setInstallLog(event.payload.line);
    }).then((unlisten) => {
      stop = unlisten;
    });
    return () => stop?.();
  }, []);

  const checkUpdates = useCallback(async () => {
    setChecking(true);
    try {
      return await invoke<string>("strata_update_check");
    } finally {
      setChecking(false);
    }
  }, []);

  const update = useCallback(async () => {
    setUpdating(true);
    try {
      return await invoke<string>("strata_update");
    } finally {
      setUpdating(false);
      await refresh();
    }
  }, [refresh]);

  /**
   * Runs the installer and re-checks immediately.
   *
   * The lookup reads the registry PATH and Strata's own install folder, so the
   * re-check normally finds the new install without restarting the app. The
   * caller gets the fresh status to decide whether a restart really is needed.
   */
  const installStrata = useCallback(async () => {
    setInstalling(true);
    setInstallLog("Starting the Strata installer…");
    try {
      const output = await invoke<string>("strata_install");
      let status: StrataInstallStatus;
      try {
        status = await invoke<StrataInstallStatus>("strata_install_status");
      } catch {
        status = { found: false, version: null, path: null, message: null };
      }
      setInstall(status);
      return { output, status };
    } finally {
      setInstalling(false);
    }
  }, []);

  /** The fallback when an install cannot be seen by this process. */
  const restartApp = useCallback(() => {
    void invoke("strata_restart_app");
  }, []);

  return {
    install,
    refresh,
    checkUpdates,
    update,
    checking,
    updating,
    installing,
    installLog,
    installStrata,
    restartApp,
  };
}
