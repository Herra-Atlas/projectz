import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { chatRepository } from "../chat/chatRepository";
import type { ChatMessage, ChatSessionHeader } from "../chat/types";
import type { AiEvent } from "../../pages/chat/types";
import { createLiveRun, foldEvent, runningSubAgentFromEvent, type LiveRun, type RunningSubAgent } from "./liveRun";

/**
 * One sub-agent run, as the panel lists it.
 *
 * A session header, not a special shape: a finished run is stored in the same
 * table as a conversation because it *is* one — a transcript the same panel
 * draws. Only `kind` and `parentSessionId` tell them apart.
 */
export type SubAgentRun = ChatSessionHeader;

/**
 * One row of the panel's list.
 *
 * Both a finished run (from storage) and a running one (from memory) become this,
 * so the list has one shape to render. `running` is what decides the row's mark:
 * a spinner while the agent works, the agent icon once it is done -- red when it
 * failed. `startedAt` and `finishedAt` are kept apart because the row names which
 * one it is showing: a live run has only begun, a finished one has both.
 */
export type SubAgentListItem = {
  id: string;
  title: string;
  /** When the run began, in UTC ISO-8601. */
  startedAt: string;
  /** When it ended, absent while it is still working. */
  finishedAt?: string;
  running: boolean;
  failed: boolean;
};

/**
 * The sub-agent runs, and the transcript of whichever is open.
 *
 * **Two sources, one list.** Finished runs come from storage, read per-run like
 * the chat sidebar: the list is headers only, and a run's messages are fetched
 * when it is opened rather than for every run up front. Running runs come from
 * the event stream and the backend's registry, because a run is not written to
 * storage until it finishes -- so a panel that read only the database would be
 * blind to an agent already at work.
 *
 * **Three things make it live.** Opening the panel refreshes the list and seeds
 * the runs already going; a `subagent` event adds a run the moment it starts and
 * drops it when it ends; and every other event on the stream is folded into the
 * matching run while it is running, so its transcript streams.
 */
export function useSubAgents(enabled: boolean, parentSessionId: string | null) {
  const [headers, setHeaders] = useState<SubAgentRun[]>([]);
  const [live, setLive] = useState<LiveRun[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [transcript, setTranscript] = useState<ChatMessage[] | null>(null);
  const [error, setError] = useState("");
  const [loaded, setLoaded] = useState(false);

  // The id whose transcript is being shown. Kept in a ref so the event listener,
  // which is subscribed once, reads the current value rather than a stale one.
  const activeIdRef = useRef<string | null>(null);
  activeIdRef.current = activeId;
  // The live runs, for the same reason: the listener folds events into them
  // without re-subscribing on every change.
  const liveRef = useRef<LiveRun[]>([]);
  liveRef.current = live;
  const parentRef = useRef(parentSessionId);
  parentRef.current = parentSessionId;
  // The stored headers, for `send`: the run being continued may be a finished row
  // rather than a live one, and the composer needs its model and parent.
  const headersRef = useRef<SubAgentRun[]>([]);
  headersRef.current = headers;

  const refresh = useCallback(async () => {
    try {
      const list = await invoke<SubAgentRun[]>("database_list_subagents", {
        // Camel-case because that is what Tauri matches the Rust `parent_session_id`
        // argument against on the way in.
        parentSessionId: parentSessionId ?? null,
      });
      setHeaders(list);
      setError("");
      // A run that was open and has since been deleted (or is no longer under the
      // current conversation) is dropped rather than left showing a transcript the
      // list no longer contains. A run still going is kept: it is in the list too.
      setActiveId((current) =>
        current && (list.some((run) => run.id === current) || liveRef.current.some((run) => run.id === current))
          ? current
          : null,
      );
    } catch (reason: unknown) {
      setError(String(reason));
    } finally {
      setLoaded(true);
    }
  }, [parentSessionId]);

  /**
   * Shows the runs already at work when the panel opens.
   *
   * A run is only written to storage when it finishes, so without this a panel
   * opened mid-run would show nothing until the agent was done -- the exact case
   * this panel exists for. Runs already known from events are kept as they are,
   * so a seed that lands after a start event does not reset activity in progress.
   */
  const seed = useCallback(async () => {
    try {
      const running = await invoke<RunningSubAgent[]>("ai_running_subagents");
      const mine = running.filter((run) => parentSessionId === null || run.sessionId === parentSessionId);
      setLive((current) => {
        const known = new Map(current.map((run) => [run.id, run]));
        return mine.map((run) => known.get(run.id) ?? createLiveRun(run));
      });
    } catch {
      // A failed seed costs nothing: events still bring runs in as they start.
    }
  }, [parentSessionId]);

  useEffect(() => {
    if (!enabled) return;
    void refresh();
    void seed();
  }, [enabled, refresh, seed]);

  /**
   * Opens one run.
   *
   * A running run is drawn from memory, so there is nothing to fetch; only a
   * finished run's messages are read. Never throws: a failed read leaves the run
   * open and *not* loaded, so the tab shows a retry rather than an empty
   * transcript that reads as a run that did nothing.
   */
  const select = useCallback(async (id: string) => {
    setActiveId(id);
    setTranscript(null);
    if (liveRef.current.some((run) => run.id === id)) {
      setError("");
      return;
    }
    try {
      setTranscript(await chatRepository.listMessages(id));
      setError("");
    } catch (reason: unknown) {
      setError(String(reason));
    }
  }, []);

  /**
   * Returns to the list, dropping the open run's transcript with it.
   *
   * Both are cleared together: leaving a loaded transcript behind would make the
   * next `select` flash the previous run's messages for a frame.
   */
  const close = useCallback(() => {
    setActiveId(null);
    setTranscript(null);
  }, []);

  /**
   * Sends one message to the run on screen.
   *
   * The run id is minted here, before the backend starts, so the listener can
   * fold the first event into a live entry this call has already added. A failed
   * start removes the entry rather than leaving a permanent "working" row.
   */
  const send = useCallback(async (text: string) => {
    const agentId = activeIdRef.current;
    const message = text.trim();
    if (!agentId || !message) return false;
    const runId = crypto.randomUUID();
    const header = headersRef.current.find((run) => run.id === agentId);
    setLive((current) => [
      ...current.filter((run) => run.id !== agentId),
      {
        id: agentId,
        title: header?.title ?? "Sub-agent",
        parentSessionId: header?.parentSessionId ?? parentRef.current,
        prompt: "",
        modelId: header?.modelId ?? "",
        providerId: header?.providerId ?? "",
        startedAt: new Date().toISOString(),
        activity: [],
        text: "",
        reasoning: "",
        searching: false,
        runId,
        userText: message,
      },
    ]);
    try {
      await invoke("ai_subagent_send", { agentId, text: message, runId });
      setError("");
      return true;
    } catch (reason: unknown) {
      setLive((current) => current.filter((run) => run.id !== agentId));
      setError(String(reason));
      return false;
    }
  }, []);

  /**
   * Stops the run on screen.
   *
   * A spawned agent is stopped by its own id; a follow-up is an ordinary chat run
   * and uses the run id the panel minted. The backend answers both through the
   * same command, because it is the same wish.
   */
  const stop = useCallback(async () => {
    const id = activeIdRef.current;
    if (!id) return;
    const liveRun = liveRef.current.find((run) => run.id === id);
    const target = liveRun?.runId ?? id;
    try {
      await invoke("ai_cancel_chat", { runId: target });
      setError("");
    } catch (reason: unknown) {
      setError(String(reason));
    }
  }, []);

  useEffect(() => {
    if (!enabled) return;
    const pending = listen<AiEvent>("ai-event", (event) => {
      const payload = event.payload;
      if (payload.kind === "subagent") {
        const metrics = payload.metrics;
        const id = metrics?.agent_id;
        if (!id) return;
        const sessionId = metrics?.session_id ?? null;
        // A run delegated from another conversation is not this panel's business.
        if (parentRef.current !== null && sessionId !== parentRef.current) return;
        if (metrics?.state === "running") {
          const seeded = runningSubAgentFromEvent(metrics);
          if (!seeded) return;
          setLive((current) => (current.some((run) => run.id === seeded.id) ? current : [...current, createLiveRun(seeded)]));
        } else {
          // The run is written to storage just before this arrives, so the list is
          // re-read and the run moves from memory to storage. The ref is cleared
          // first so a re-`select` below loads the row rather than skipping it.
          const next = liveRef.current.filter((run) => run.id !== id);
          liveRef.current = next;
          setLive(next);
          void refresh();
          // A run that finished while open has a stored transcript now; re-read it
          // so the open view stops being the in-memory one.
          if (activeIdRef.current === id) void select(id);
        }
        return;
      }
      // Any other event belongs to a run's stream only if we are tracking that
      // run id -- or, for a follow-up, the chat run id this panel minted. The
      // parent run's own events fall through here and are ignored.
      const run = liveRef.current.find(
        (entry) => entry.id === payload.run_id || entry.runId === payload.run_id,
      );
      if (!run) return;
      foldEvent(run, payload);
      // `foldEvent` mutates the activity list in place. Give it a fresh array
      // identity too, or ActivityPanel's memos see the same steps array and keep
      // rendering the rows from before the new tool call, so a live run appears
      // frozen while tools are still being added.
      run.activity = [...run.activity];
      // A fresh array identity, so the panel re-renders from the mutated run.
      setLive((current) => [...current]);
      // A follow-up is an ordinary chat run, so it ends with `completed`,
      // `failed` or `stopped` rather than the `subagent` notice a spawned run
      // sends. Its transcript is written after the stream ends, and the
      // `messaging-event` below is what says the row is saved -- reloading here
      // would read it before the reply had been written.
    });
    // The follow-up's save, after which the stored transcript is the truth. The
    // stream's own last event arrives before the write, so this is the moment to
    // swap the in-memory run for the row it became.
    const saved = listen<{ sessionId?: string; kind?: string }>("messaging-event", (event) => {
      const id = event.payload.sessionId;
      if (!id) return;
      const run = liveRef.current.find((entry) => entry.id === id && entry.runId);
      if (!run) return;
      const next = liveRef.current.filter((entry) => entry.id !== id);
      liveRef.current = next;
      setLive(next);
      void refresh();
      if (activeIdRef.current === id) void select(id);
    });
    return () => {
      pending.then((unlisten) => unlisten());
      saved.then((unlisten) => unlisten());
    };
  }, [enabled, refresh, select]);

  // Running runs first, then finished ones, each group newest first from its own
  // source. A running run carries only its start, which is what the row shows
  // until the stored row replaces it -- and the stored row's `updatedAt` is the
  // moment it finished, so the two states name different moments rather than
  // both showing a bare clock that the reader has to interpret.
  const runs = useMemo<SubAgentListItem[]>(() => {
    const running = live.map((run) => ({
      id: run.id,
      title: run.title,
      startedAt: run.startedAt,
      running: true,
      failed: false,
    }));
    // A follow-up continues a row that is already stored, so the same id would
    // otherwise appear twice: once streaming, once finished.
    const finished = headers
      .filter((run) => !live.some((entry) => entry.id === run.id))
      .map((run) => ({
        id: run.id,
        title: run.title,
        startedAt: run.createdAt,
        finishedAt: run.updatedAt,
        running: false,
        failed: run.failed === true,
      }));
    return [...running, ...finished];
  }, [live, headers]);

  const activeLive = live.find((run) => run.id === activeId) ?? null;

  return { runs, activeLive, activeId, transcript, select, close, send, stop, refresh, error, loaded };
}

/**
 * Everything the Sub agents view needs, owned by whoever keeps it alive.
 *
 * The view is unmounted whenever another tab is shown, and the whole panel is
 * unmounted when it is closed -- so a hook living inside the view lost the open
 * run, its transcript and its activity on every switch. This type names the
 * object the panel holds instead, so the state outlives the thing that draws it.
 */
export type SubAgentsController = ReturnType<typeof useSubAgents>;
