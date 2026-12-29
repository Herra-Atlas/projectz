import type { ActivityStep } from "../chat/types";
import type { AiEvent, WebSearchOutput } from "../../pages/chat/types";
import { appendReasoning, applyReasoningSegment } from "../chat/reasoningSteps";

/**
 * A sub-agent run while it is still happening.
 *
 * A live run folds into the same shape the stored transcript does -- see
 * `src-tauri/src/ai/subagent/transcript.rs` -- so the panel can draw a run in
 * progress with the same components it draws a finished one with: a task, the
 * activity steps behind the answer, and the answer itself. The difference is
 * where the facts come from. A finished run is read back from a saved row; a
 * live one is built here from the events the backend forwards as the run
 * streams, because there is no row yet.
 */
export type LiveRun = {
  id: string;
  title: string;
  /** The conversation that spawned this run, so the panel can scope the list. */
  parentSessionId: string | null;
  /** The brief the agent was given, shown above its answer. */
  prompt: string;
  modelId: string;
  providerId: string;
  startedAt: string;
  activity: ActivityStep[];
  text: string;
  reasoning: string;
  searching: boolean;
  /**
   * The chat run streaming this agent's follow-up, when the user has sent one.
   *
   * A spawned run is addressed by its agent id; a follow-up is an ordinary chat
   * run with its own id, and the panel matches events on either. Absent while the
   * agent is still working on its original brief.
   */
  runId?: string;
  /** The message the user just sent, drawn above the follow-up's answer. */
  userText?: string;
};

/**
 * A running sub-agent as the backend reports it.
 *
 * The same shape the `ai_running_subagents` command returns and the start event
 * carries, so a run discovered either way becomes the same `LiveRun` through
 * [`createLiveRun`].
 */
export type RunningSubAgent = {
  id: string;
  label: string;
  sessionId: string | null;
  prompt: string;
  model: string;
  provider: string;
  startedAt: string;
};

/**
 * A short title for a run, matching `title_from` in the transcript builder: the
 * label when the model gave one, otherwise the first line of the task. Kept in
 * step with the Rust so a run's name does not change when it moves from memory
 * to storage.
 */
function titleFor(label: string, prompt: string): string {
  if (label.trim()) return label;
  const first = (prompt.split("\n")[0] ?? "").trim().slice(0, 48);
  return first || "Sub-agent";
}

/** A fresh live run from the seed the backend reports at start. */
export function createLiveRun(seed: RunningSubAgent): LiveRun {
  return {
    id: seed.id,
    title: titleFor(seed.label, seed.prompt),
    parentSessionId: seed.sessionId,
    prompt: seed.prompt,
    modelId: seed.model,
    providerId: seed.provider,
    startedAt: seed.startedAt,
    activity: [],
    text: "",
    reasoning: "",
    searching: false,
  };
}

/**
 * The seed carried by a `subagent` start event.
 *
 * `null` when the event names no agent, which a hand-built payload could do; the
 * caller skips it rather than adding a run it cannot identify.
 */
export function runningSubAgentFromEvent(metrics: AiEvent["metrics"]): RunningSubAgent | null {
  const id = metrics?.agent_id;
  if (!id) return null;
  return {
    id,
    label: metrics?.label ?? "",
    sessionId: metrics?.session_id ?? null,
    prompt: metrics?.prompt ?? "",
    model: metrics?.model ?? "",
    provider: metrics?.provider ?? "",
    startedAt: metrics?.started_at ?? new Date().toISOString(),
  };
}

/**
 * Folds one streamed event into a live run, in place.
 *
 * A mirror of the chat page's own listener, for the same reason
 * `transcript.rs` mirrors it: the shapes are shared (`ActivityStep`, the step
 * kinds) and the panel draws them the same way, so the folding has to produce
 * the same thing. The reasoning folds themselves are shared with the chat page
 * (`features/chat/reasoningSteps.ts`) rather than written twice, because a
 * thought drawn twice in one panel and once in the other is exactly what a
 * second copy of that rule produced. The listener is not shared: it is bound to
 * React state, the background-run map and the notification stack, none of which
 * a sub-agent's live view has or wants.
 */
export function foldEvent(run: LiveRun, event: AiEvent): void {
  const metrics = event.metrics ?? {};
  switch (event.kind) {
    case "status":
      run.searching = event.text === "searching";
      break;
    case "reasoning_delta":
      if (event.text) {
        appendReasoning(run.activity, event.text);
        run.reasoning += event.text;
      }
      break;
    case "reasoning_segment":
      if (event.text) applyReasoningSegment(run.activity, event.text);
      break;
    case "tool_call":
      if (event.metrics) {
        run.activity.push({
          kind: "tool",
          tool: event.text ?? "tool",
          label: metrics.label ?? "Tool call",
          detail: metrics.detail ?? "",
          outcome: "",
          failed: false,
          running: true,
          startedAt: Date.now(),
          ...(metrics.id ? { id: metrics.id } : {}),
          ...(metrics.call_arguments ? { arguments: metrics.call_arguments } : {}),
          ...(typeof metrics.round === "number" ? { round: metrics.round } : {}),
          ...(typeof metrics.assistant_content === "string" ? { assistantContent: metrics.assistant_content } : {}),
        });
      }
      break;
    case "tool_result": {
      const open = [...run.activity]
        .reverse()
        .find((step) => step.kind === "tool" && step.running && step.tool === (event.text ?? "tool"));
      if (open && open.kind === "tool") {
        open.running = false;
        open.seconds = metrics.seconds;
        open.outcome = metrics.outcome ?? "";
        open.failed = metrics.failed === true;
        if (metrics.cached) open.cached = true;
        if (metrics.output) open.output = metrics.output;
        if (metrics.id) open.id = metrics.id;
        if (metrics.call_arguments) open.arguments = metrics.call_arguments;
        if (typeof metrics.round === "number") open.round = metrics.round;
        if (typeof metrics.assistant_content === "string") open.assistantContent = metrics.assistant_content;
        if (metrics.context) open.context = metrics.context;
        if (metrics.diff) open.diff = metrics.diff;
        if (metrics.created) open.created = true;
        if (metrics.agent_id) open.agentId = metrics.agent_id;
        delete open.startedAt;
      } else {
        // A result with no open row is still shown, for the same reason the chat
        // panel shows it: a call the user cannot see is one they cannot account for.
        run.activity.push({
          kind: "tool",
          tool: event.text ?? "tool",
          label: metrics.label ?? "Tool call",
          detail: metrics.detail ?? "",
          outcome: metrics.outcome ?? "",
          failed: metrics.failed === true,
          seconds: metrics.seconds,
          running: false,
          ...(metrics.cached ? { cached: true } : {}),
          ...(metrics.output ? { output: metrics.output } : {}),
          ...(metrics.id ? { id: metrics.id } : {}),
          ...(metrics.call_arguments ? { arguments: metrics.call_arguments } : {}),
          ...(typeof metrics.round === "number" ? { round: metrics.round } : {}),
          ...(typeof metrics.assistant_content === "string" ? { assistantContent: metrics.assistant_content } : {}),
          ...(metrics.context ? { context: metrics.context } : {}),
          ...(metrics.diff ? { diff: metrics.diff } : {}),
          ...(metrics.created ? { created: true } : {}),
          ...(metrics.agent_id ? { agentId: metrics.agent_id } : {}),
        });
      }
      break;
    }
    case "web_search":
      if (event.search) attachSearch(run.activity, event.search);
      break;
    case "web_search_failed":
      attachSearch(run.activity, { query: event.text ?? "", results: [] });
      break;
    case "delta":
      if (event.text) run.text += event.text;
      break;
    default:
      break;
  }
}

/**
 * Records a web search's results on the `search_web` step that asked for them.
 *
 * The step is found rather than created because the call's own row already
 * exists; results arriving with no open search are appended as their own step,
 * because a search that ran and cannot be seen is worse than an extra row. The
 * same rule the chat page uses, so the two panels show the same thing.
 */
function attachSearch(steps: ActivityStep[], search: WebSearchOutput): void {
  const open = [...steps].reverse().find((step) => step.kind === "tool" && step.tool === "search_web");
  if (open && open.kind === "tool") {
    open.search = search.results.length > 0 ? search : { query: search.query, results: [] };
  } else {
    steps.push({
      kind: "tool",
      tool: "search_web",
      label: "Search the web",
      detail: search.query,
      outcome: search.results.length > 0 ? `${search.results.length} results` : "No results found",
      failed: false,
      running: false,
      search,
    });
  }
}
