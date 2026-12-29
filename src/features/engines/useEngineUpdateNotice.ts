import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Notify } from "../notifications/types";

/** One engine the backend says has a newer published build. */
type EngineUpdate = {
  kind: string;
  name: string;
  installed: string;
  latest: string;
  latestId: string;
};

/** How often llama.cpp is announced -- it ships builds faster than one can read. */
const WEEK_MS = 7 * 24 * 60 * 60 * 1000;

/** Where the last llama.cpp notice is remembered between launches. */
const LLAMA_NOTICE_KEY = "projectz:engine-update-notice:llamacpp";

/**
 * Guards against a second run in the same session.
 *
 * Not the throttle's job: the throttle is about days, this is about React
 * development's double-invoked effects (and any remount) asking twice in one
 * launch.
 */
let checked = false;

/**
 * Whether this engine should be announced now, recording the answer for the
 * throttled one.
 *
 * llama.cpp is weekly because a notice on every build would be constant noise.
 * Everything else is announced once per launch: its releases are rare enough
 * that a reminder is worth seeing each time the app opens, and it is only
 * raised when the engine is genuinely behind.
 */
function shouldAnnounce(kind: string, now: number): boolean {
  if (kind !== "llamacpp") return true;
  try {
    const last = Number(localStorage.getItem(LLAMA_NOTICE_KEY) ?? 0);
    if (now - last < WEEK_MS) return false;
    localStorage.setItem(LLAMA_NOTICE_KEY, String(now));
    return true;
  } catch {
    // A storage failure must not hide the notice; showing it is the better error.
    return true;
  }
}

/**
 * Tells the user, once, when an installed engine has a newer release.
 *
 * The backend compares the cached catalogs the engine pages already use, so
 * this adds no request of its own. It is informational only -- the update
 * button lives on each engine's page -- so the row just names the versions and
 * points there. A failed check is silent: no network is not news.
 */
export function useEngineUpdateNotice(notify: Notify) {
  const report = useRef(notify);
  report.current = notify;

  useEffect(() => {
    if (checked) return;
    checked = true;
    void invoke<EngineUpdate[]>("engine_update_check")
      .then((updates) => {
        const now = Date.now();
        for (const update of updates) {
          if (!shouldAnnounce(update.kind, now)) continue;
          report.current(
            "info",
            `${update.name} ${update.latest} is available — you have ${update.installed}. Update it from its settings page.`,
            `engine-update:${update.kind}`,
          );
        }
      })
      .catch(() => {
        // Let the next launch try again rather than staying silent forever.
        checked = false;
      });
  }, []);
}
