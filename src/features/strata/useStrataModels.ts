import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

import type { StrataModel } from "./types";

/**
 * The Strata model list, with the two writes the page needs.
 *
 * The backend re-checks every path on read, so `present` is always current and
 * this hook does no file inspection of its own.
 */
export function useStrataModels() {
  const [models, setModels] = useState<StrataModel[]>([]);

  const refresh = useCallback(async () => {
    try {
      setModels(await invoke<StrataModel[]>("strata_models"));
    } catch {
      // An empty list is the honest fallback: the page still renders, and the
      // install/status rows above say why there is nothing to list.
    }
  }, []);

  useEffect(() => {
    // `strata_models` also backfills rows saved before Strata's scan was used,
    // so the first read of the page is enough to make an existing model work.
    void refresh();
  }, [refresh]);

  const add = useCallback(
    async (path: string) => {
      const added = await invoke<StrataModel[]>("strata_model_add", { path });
      await refresh();
      return added;
    },
    [refresh],
  );

  const remove = useCallback(
    async (id: string) => {
      await invoke("strata_model_remove", { id });
      await refresh();
    },
    [refresh],
  );

  const rename = useCallback(
    async (id: string, nickname: string | null) => {
      await invoke<StrataModel>("strata_model_rename", { id, nickname });
      await refresh();
    },
    [refresh],
  );

  return { models, refresh, add, remove, rename };
}
