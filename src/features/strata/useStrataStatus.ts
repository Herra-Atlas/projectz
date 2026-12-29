import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type { StrataProgressEvent, StrataStatus } from "./types";

/**
 * The runtime's state, kept live while the page is open.
 *
 * Three sources, one record: a slow poll (the page can be opened long after a
 * start), the shared `local-model-event` stream (loading/loaded/failed, the same
 * events the rest of the app already listens to), and `strata-progress` for the
 * staged figure between those milestones. The poll is what makes the page
 * correct on open; the events are what make it correct while it is watched.
 */
export function useStrataStatus() {
  const [status, setStatus] = useState<StrataStatus | null>(null);

  const refresh = useCallback(() => {
    void invoke<StrataStatus>("strata_status")
      .then(setStatus)
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    refresh();
    // Cheap: two reads, no process, no file I/O deeper than the setting table.
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") refresh();
    }, 2000);

    const unlisteners: Array<() => void> = [];
    void listen<{ kind?: string; backend?: string }>("local-model-event", (event) => {
      if (event.payload?.backend === "strata") refresh();
    }).then((unlisten) => unlisteners.push(unlisten));

    void listen<StrataProgressEvent>("strata-progress", (event) => {
      setStatus((current) =>
        current
          ? {
              ...current,
              progress: {
                stage: event.payload.stage,
                percent: event.payload.percent,
                detail: event.payload.detail,
              },
            }
          : current,
      );
    }).then((unlisten) => unlisteners.push(unlisten));

    return () => {
      window.clearInterval(timer);
      for (const unlisten of unlisteners) unlisten();
    };
  }, [refresh]);

  return { status, refresh };
}
