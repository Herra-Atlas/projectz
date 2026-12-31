import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { listen } from "@tauri-apps/api/event";
import { ArrowUp, Check, ChevronLeft, ChevronRight, Clipboard, LoaderCircle, Mic, Paperclip, RotateCcw, SkipForward, Square, X } from "lucide-react";
import ActivityPanel from "./ActivityPanel";
import Welcome from "./Welcome";
import { Markdown } from "./Markdown";
import { PathText } from "./PathText";
import { expandWorkspacePaths, trimWorkspacePaths } from "../../features/workspace/workspacePaths";
import { IS_LINUX } from "../../features/platform/isLinux";
import { isOverOpenDialog, isOverRightPanel } from "../../features/rightPanel/externalDrop";
import { playAlertSound } from "../../features/notifications/sound";
import { cachedNotificationSettings, soundFor, type AlertKind } from "../../features/notifications/settings";
import FileChanges from "./FileChanges";
import DocumentCards from "./DocumentCards";
import MessageAttachments from "./MessageAttachments";
import { markdownComponents, MarkdownActionsProvider } from "./markdownComponents";
import ModelSwitcher from "../../components/ModelSwitcher";
import ModeSelector from "../../components/ModeSelector";
import SelectionActions, { type SelectionAction } from "./SelectionActions";
import { SpeechButton } from "./SpeechButton";
import { useSpeech } from "../../features/tts/useSpeech";
import { useGeneralSettings } from "../../features/settings/useGeneralSettings";
import type { TtsSettings } from "../../features/tts/types";
import ToolApproval, { type PendingApproval } from "./ToolApproval";
import ToolQuestion, { type PendingQuestion } from "./ToolQuestion";
import TodoStrip, { type TodoEntry } from "./TodoStrip";
import { userTextOnly } from "../../features/skills/skillMessage";
import { useSessionTitle } from "../../features/models/useSessionTitle";
import {
  contextLengthFor,
  DEFAULT_CONTEXT_LENGTH,
  EFFORT_PROVIDER_DEFAULT,
  effortValuesFor,
  loadModelCapabilities,
  reasoningSupported,
  toolsSupported,
  type ModelCapabilities,
} from "../../features/models/modelCapabilities";
import type { ModelSelection } from "../../features/models/types";
import { DEFAULT_CONTEXT } from "../../features/models/localRuntimeDefaults";
import {
  DEFAULT_PERMISSION,
  PERMISSION_SETTING_KEY,
  permissionOrDefault,
  type ChatMode,
  type PermissionMode,
  type WorkingMode,
} from "../../features/chat/chatMode";
import { EMPTY_TITLE_MODELS, type AiEvent, type AttachedFile, type BackgroundRun, type LocalModelEvent, type PendingChat, type SelectedText, type WebSearchOutput } from "./types";
import type { ActivityStep, ChatMessage, ChatSession, SessionRunStatus, ToolStepStats } from "../../features/chat/types";

import { closeOpenSteps, closeRunningThought } from "./closeOpenSteps";
import { appendReasoning, applyReasoningSegment } from "../../features/chat/reasoningSteps";
import { useDictation } from "../../features/stt/useDictation";
import { hasPartialReply, partialReplyMessage } from "./partialReply";
import { chatRepository } from "../../features/chat/chatRepository";
import { MARKDOWN_STYLES } from "./markdownStyles";
import { useAttachments } from "./useAttachments";
import { clipboardFiles } from "./clipboardFiles";
import ContextRing from "./composer/ContextRing";
import { contextUsage } from "./composer/contextUsage";
import EffortControl from "./composer/EffortControl";
import SlashMenu from "./composer/SlashMenu";
import type { NotifyAction } from "../../features/notifications/types";
import { exactCommand, matchCommands, slashQuery, type SlashCommand } from "./composer/slashCommands";

/**
 * Records a web search's results on the `search_web` step that asked for them.
 *
 * The step is found rather than created because the `tool_call` event for a
 * search has already opened a row by the time results arrive. Results arriving
 * with no open search are appended as their own step rather than dropped: a
 * search that ran and cannot be seen is the one thing worse than an ugly card.
 *
 * Mutates the step in place, like every other handler on `run.activity`, so the
 * panel re-renders from the same array reference the rest of the listener uses.
 */
function attachSearch(run: BackgroundRun, search: WebSearchOutput) {
  const steps = run.activity;
  const open = [...steps]
    .reverse()
    .find((step) => step.kind === "tool" && step.tool === "search_web");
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

/**
 * The notification that asks to start a local model.
 *
 * One key for the whole exchange: the ask, the loading row with its Stop, and the
 * row that clears. Replacing by key is what makes it one card rather than a pile
 * of stale questions.
 */
const MODEL_START_KEY = "local-model-start";

/**
 * Local model names, read once each.
 *
 * The prompt has to name the model it is about to load -- "the selected local
 * model" asks a question the user cannot answer without going to look. The list
 * is read on demand and kept for the life of the window; it is the same list the
 * picker draws, not a second source of truth.
 */
const localModelNames = new Map<string, string>();

export async function localModelName(id: string): Promise<string> {
  const known = localModelNames.get(id);
  if (known) return known;
  try {
    const models = await invoke<{ id: string; name: string }[]>("local_models_list");
    for (const model of models) localModelNames.set(model.id, model.name);
  } catch {
    // A name is a courtesy here; the prompt still works without it.
  }
  return localModelNames.get(id) ?? "The selected local model";
}

/**
 * The wire figures a finished sub-agent reports, as its row stores them.
 *
 * Field names are translated in one place rather than at every read of the row,
 * and a run that reported no usage keeps `tokens` absent instead of zero -- an
 * unknown cost must not read as a free run.
 */
function subagentStats(metrics: AiEvent["metrics"]): ToolStepStats | undefined {
  const stats = metrics?.stats;
  if (!stats) return undefined;
  return {
    ...(stats.used_tokens !== undefined ? { tokens: stats.used_tokens } : {}),
    toolUses: stats.tool_uses ?? 0,
    turns: stats.turns ?? 0,
    seconds: stats.seconds ?? 0,
  };
}

/**
 * The empty step list, shared by every row that has none.
 *
 * `message.activity ?? []` allocated a fresh array per row per render, which made
 * the step-drawing components' own memos miss on every frame of a streaming
 * reply even though nothing about those messages had changed.
 */
const NO_STEPS: ActivityStep[] = [];

/**
 * The composer as last left, per conversation, for the life of the window.
 *
 * The database holds the durable copy, but leaving the chat view for another
 * page (Statistics, Database, Jobs) unmounts this page and coming back mounts a
 * fresh one. Keeping this beside the component lets the restored field paint on
 * the very first frame, without waiting on a database read or risking the
 * write still in flight from the unmount being read back as the old value.
 *
 * Bounded by the number of conversations already in memory as headers.
 */
const composerCache = new Map<string, { text: string; effort: string }>();

/**
 * Tools allowed for one conversation, so the same prompt does not return on
 * every call. Keyed by session id: a grant is about the conversation it was
 * given in, and another chat starts with nothing.
 */
const APPROVAL_GRANTS_KEY = "projectz.approvals.v1";
type ApprovalGrants = Record<string, string[]>;

function loadApprovalGrants(): ApprovalGrants {
  try {
    const stored = localStorage.getItem(APPROVAL_GRANTS_KEY);
    if (!stored) return {};
    const parsed: unknown = JSON.parse(stored);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    return parsed as ApprovalGrants;
  } catch {
    return {};
  }
}

function saveApprovalGrants(grants: ApprovalGrants) {
  try {
    localStorage.setItem(APPROVAL_GRANTS_KEY, JSON.stringify(grants));
  } catch {
    // A full or unavailable store is not a reason to refuse the call the user
    // just allowed; the grant only fails to survive the next launch.
  }
}

/**
 * The run a report notice is about, for the notice to be a door into it.
 *
 * The notice itself carries only prose -- the label and the report the model was
 * handed -- because that is all a hidden turn is. The id lives on the `sub_agent`
 * row that spawned the run, so it is found by matching the report the notice
 * quotes against the row's output. The report is exact where the label is not:
 * two agents in one reply can share a label, and identical answers are not
 * something two runs produce.
 *
 * `null` is the honest answer for a transcript stored before rows carried an id;
 * the notice then stays the plain marker it was.
 */
function noticeAgentId(messages: ChatMessage[], noticeIndex: number): string | null {
  const notice = messages[noticeIndex];
  if (!notice?.hidden) return null;
  const firstBreak = notice.content.indexOf("\n\n");
  if (firstBreak < 0) return null;
  const report = notice.content.slice(firstBreak + 2);
  for (let index = noticeIndex - 1; index >= 0; index--) {
    for (const step of messages[index].activity ?? []) {
      if (step.kind !== "tool" || step.tool !== "sub_agent" || !step.agentId) continue;
      if (step.output === report) return step.agentId;
    }
  }
  return null;
}

/**
 * Puts one run's report on the `sub_agent` row that started it.
 *
 * Matched by the id the call carried, not by "the last agent row with no
 * output": several agents can be in flight and their reports arrive in whatever
 * order they finish, so a positional match put one run's report -- and its
 * figures -- on another run's row. The positional scan stays as a fallback for a
 * transcript written before the id was carried.
 *
 * Shared by the live path (a step list in memory) and the stored path (a
 * transcript read back from the database), because a run that reports after its
 * reply ended lands in the second and one that reports mid-reply in the first.
 */
function fillSubagentReport(
  steps: ActivityStep[],
  agentId: string,
  report: string,
  failed: boolean,
  stats?: ToolStepStats,
): boolean {
  const byId = steps.find(
    (step): step is Extract<ActivityStep, { kind: "tool" }> =>
      step.kind === "tool" && step.tool === "sub_agent" && step.agentId === agentId,
  );
  const step =
    byId ??
    [...steps]
      .reverse()
      .find(
        (entry): entry is Extract<ActivityStep, { kind: "tool" }> =>
          entry.kind === "tool" && entry.tool === "sub_agent" && entry.output === undefined,
      );
  if (!step) return false;
  // A report is delivered once. Re-applying it is harmless, which is why this is
  // assignment rather than a guard on `output`.
  step.output = report;
  step.outcome = failed ? "failed" : "finished";
  // The delegated run's own figures, drawn under the report so the run is judged
  // from the row rather than by opening the Sub agents panel.
  if (stats) step.stats = stats;
  // The delegated work failed, so the row reads as a failed step rather than a
  // successful call that happens to carry a sad paragraph.
  step.failed = failed;
  return true;
}

/**
 * The same fill, over a whole transcript. Rewrites the one message that owns the
 * row, in place, and answers whether anything changed.
 */
function patchSubagentReport(
  messages: ChatMessage[],
  agentId: string,
  report: string,
  failed: boolean,
  stats?: ToolStepStats,
): boolean {
  for (let index = messages.length - 1; index >= 0; index--) {
    const message = messages[index];
    if (message.role !== "assistant" || !message.activity) continue;
    const activity = message.activity.map((step) => ({ ...step }));
    if (!fillSubagentReport(activity, agentId, report, failed, stats)) continue;
    messages[index] = { ...message, activity };
    return true;
  }
  return false;
}

type ChatPageProps = {
  endpointId: string;
  model: string;
  localModelId: string;
  session: ChatSession | null;
  /**
   * Whether the open conversation's transcript has arrived.
   *
   * Needed because `session` being null means two different things: nothing is
   * open, or something is open and its messages are still being fetched. Only
   * the first may be composed into. Sending into the second would post a request
   * built from an empty history -- the model would answer as though the
   * conversation had never happened, and the transcript it is based on would
   * never be sent, which is also the one thing that silently destroys the
   * prompt cache for that conversation.
   */
  sessionLoading?: boolean;
  /**
   * Which conversation is open, known even while its transcript is loading.
   *
   * Passed separately from `session` because `session` is null during the load:
   * it is the header joined to the messages, and the messages are exactly what
   * is being fetched. Without this the page would conclude it has no open
   * conversation, drop the id, and tell the backend nothing is on screen -- so a
   * background reply would notify about a conversation the user is watching.
   */
  activeId?: string | null;
  /**
   * Returns the conversation to send into, creating it when nothing is open.
   *
   * Carries the mode and access level the send is happening in. The mode selector
   * works before a conversation exists, and a conversation created without the
   * level it was created in reads as Chat -- so an Agent first send would land in
   * a plain chat and the mode would appear to have flipped itself.
   */
  onEnsureSession: (messages: ChatMessage[], workingMode: WorkingMode) => string;
  onFirstSend: () => void;
  onModelSelect: (endpointId: string, model: string) => void;
  onLocalModelSelect: (modelId: string) => void;
  modelRefreshKey: number;
  onMessagesChange: (sessionId: string, messages: ChatMessage[]) => void;
  /**
   * Records the conversation's working mode and access level.
   *
   * A header write, so it touches no messages. Kept as a separate callback from
   * `onMessagesChange` because that one carries the transcript, and passing an
   * empty array here would look to the backend like a request to empty the
   * conversation -- which it refuses, correctly.
   */
  onWorkingModeChange: (sessionId: string, workingMode: WorkingMode) => void;
  onActivity: (sessionId: string, status: SessionRunStatus | null) => void;
  onNotify: (tone: "success" | "error", message: string) => void;
  /**
   * Raises the centred question, or replaces the one already there.
   *
   * A separate callback from `onNotify` because this one asks rather than
   * reports: it carries actions, stays until answered, and is where a send is
   * parked rather than lost.
   */
  onNotifyAction: NotifyAction;
  /** Removes a notification by key, for a question whose work has ended. */
  onClearNotification: (key: string) => void;
  onOpenUrl: (url: string) => void;
  /**
   * Opens a workspace-relative file in the right panel.
   *
   * A single callback rather than the panel's own state, so the transcript never
   * holds a reference to the panel and the panel never has to know a transcript
   * exists. The paths come from the tools, which refuse absolute paths, so they
   * are already in the form the panel's read command takes.
   */
  onOpenFile?: (path: string) => void;
  /**
   * Opens one sub-agent run in the right panel.
   *
   * Wired to the centred "finished" notice in the transcript, so the line that
   * announces a report is also the way to read the run it came from. The id is
   * resolved from the `sub_agent` row that spawned it -- see [`noticeAgentId`].
   */
  onOpenSubAgent?: (agentId: string) => void;
  /** Models that name new conversations, in order; empty disables the feature. */
  titleModels?: ModelSelection[];
  onAutoTitle: (sessionId: string, title: string) => void;
  /**
   * The reasoning effort the Model section sets as the default for a *new*
   * conversation. Empty means "let the provider choose" -- the field skips.
   *
   * A default, not a lock: it is applied only while the composer still holds
   * the provider default, and only when the value is one this model actually
   * accepts (a level one provider listed can be missing on the next one).
   */
  defaultEffort?: string;
  /**
   * The open workspace root, or `null` when no folder is open.
   *
   * Used to shorten a pasted path and to draw a stored one short in the
   * transcript. Passed in rather than read here so the composer and the header
   * cannot disagree about which folder is current.
   */
  workspaceRoot?: string | null;
  /**
   * Opens the folder a conversation was last working in.
   *
   * Called on a switch, through the same single writer the header picker uses.
   * The workspace is a per-conversation property: reopening a conversation puts
   * back the folder it was written against, rather than inheriting whichever
   * folder was picked in some other conversation.
   */
  onWorkspaceSelect?: (path: string) => void;
};

/**
 * The alert sound for one event, when the user is not looking at this window.
 *
 * An alert is a tone the app plays itself -- there is no system notification --
 * so "not looking" is the whole condition: a sound for a reply being read would
 * just talk over the user. A background run counts as out of sight whatever the
 * window is doing; a prompt only matters when the window is hidden or unfocused.
 * Which sound, and whether there is one at all, comes from the record primed at
 * startup, so this costs no IPC on the completion path.
 */
function playAlertIfUnseen(kind: AlertKind, isActive = true) {
  if (isActive && !document.hidden && document.hasFocus()) return;
  const settings = cachedNotificationSettings();
  if (!settings) return;
  const sound = soundFor(settings, kind);
  if (sound) playAlertSound(sound);
}

export default function ChatPage({ endpointId, model, localModelId, session, sessionLoading = false, activeId = null, onEnsureSession, onFirstSend, onActivity, onModelSelect, onLocalModelSelect, modelRefreshKey, onMessagesChange, onWorkingModeChange, onNotify, onNotifyAction, onClearNotification, onOpenUrl, onOpenFile, onOpenSubAgent, titleModels, onAutoTitle, workspaceRoot, onWorkspaceSelect, defaultEffort }: ChatPageProps) {
  const [messages, setMessages] = useState<ChatMessage[]>(session?.messages ?? []);
  // Derived once per transcript change instead of once per hidden notice per
  // render: the lookup walks every earlier message and string-compares each
  // sub-agent report, and a streaming reply re-renders the list every frame.
  const noticeAgentIds = useMemo(
    () => messages.map((message, index) => (message.hidden ? noticeAgentId(messages, index) : null)),
    [messages],
  );
  // The latest transcript, for the run listener (a mount-time effect) to build on
  // when something arrives outside the current render -- a background sub-agent's
  // report is dispatched from there.
  const messagesRef = useRef<ChatMessage[]>(messages);
  messagesRef.current = messages;
  /**
   * The replies retries replaced, by message index, so they can be paged back to.
   *
   * Scoped to the conversation that produced them: an index means a turn only
   * inside one transcript, so the set is dropped when another conversation opens.
   * Deliberately not persisted -- the transcript keeps one reply per turn, and
   * only that one is ever sent to the model. The alternatives are pages the
   * reader can flip through while this conversation is open.
   */
  const [variantSets, setVariantSets] = useState<
    Record<number, { items: ChatMessage[]; active: number }>
  >({});
  /** The conversation `variantSets` belongs to, so a switch can drop it. */
  const variantSessionRef = useRef<string | null>(null);
  /**
   * The slots a retry is waiting to fill.
   *
   * Only a retry may add a page. A transcript replaced by a load, a session
   * switch or a channel's saved turn is the same reply read again, not another
   * answer -- and treating those as pages is what made every conversation that
   * landed a reply at the same index count towards one "5/5" nobody retried.
   */
  const retryingSlotsRef = useRef<Set<number>>(new Set());
  const [input, setInput] = useState("");
  const [draggingFiles, setDraggingFiles] = useState(false);
  const [running, setRunning] = useState(false);
  // A retry's fresh reply arrives as an ordinary assistant message. Adopting it
  // as the newest page is what makes "2/2" appear without the retry path having
  // to know when a reply finished. Skipped while a run is going, because a
  // streaming message is replaced object by object and each replacement would
  // become a page of its own. Only a slot a retry asked for is considered.
  useEffect(() => {
    if (running || retryingSlotsRef.current.size === 0) return;
    const adopted = new Map<number, ChatMessage>();
    for (const index of retryingSlotsRef.current) {
      const set = variantSets[index];
      const current = messagesRef.current[index];
      if (!set || !current || current.role !== "assistant" || set.items.includes(current)) continue;
      adopted.set(index, current);
    }
    if (adopted.size === 0) return;
    for (const index of adopted.keys()) retryingSlotsRef.current.delete(index);
    setVariantSets((previous) => {
      const next = { ...previous };
      for (const [index, current] of adopted) {
        const set = previous[index];
        if (!set || set.items.includes(current)) continue;
        next[index] = { items: [...set.items, current], active: set.items.length };
      }
      return next;
    });
  }, [messages, running, variantSets]);
  const [streamText, setStreamText] = useState("");
  const [streamReasoning, setStreamReasoning] = useState("");
  // The steps behind the reply now streaming, in the order they happened. Held
  // apart from `streamReasoning` because a stretch of thinking and a tool call
  // are different things in the panel: one is a block of text with a duration,
  // the other a row that can be running, cached or failed.
  const [streamActivity, setStreamActivity] = useState<ActivityStep[]>([]);
  const [searching, setSearching] = useState(false);
  // The level the selected model is asked for. The empty value is the provider's
  // own default -- the field is simply not sent -- and it is the starting point as
  // well as an option, because a level chosen for one model is a level the next
  // one may never have heard of.
  const [effort, setEffort] = useState(EFFORT_PROVIDER_DEFAULT);
  /**
   * The context size the provider reported for the round in flight.
   *
   * Set from the run's `usage` events, cleared when a run ends. It is what lets the
   * composer's ring show a real figure while the agent works: the stored replies
   * carry the size of requests that are already over, and the answer's own figure
   * does not exist until the reply has finished.
   */
  const [livePromptTokens, setLivePromptTokens] = useState<number | null>(null);
  // Agent mode and its permission level, both belonging to the open conversation.
//
// Stored on the session rather than held only in state, so switching away and
// back -- or moving to another page and returning -- restores the mode the
// conversation was actually being worked in. It was per page before, so every
// switch reset it to Chat and Agent had to be picked again for each conversation.
//
// The app-wide default is still read once: a conversation that has never chosen
// a level uses it, so the setting is a floor rather than something each
// conversation has to opt into.
const [mode, setMode] = useState<ChatMode>(session?.mode ?? "chat");
  const [permission, setPermission] = useState<PermissionMode>(session?.permission ?? DEFAULT_PERMISSION);
  /**
   * The tool calls the agent is blocked on, oldest first.
   *
   * A queue rather than a single slot, because more than one can be waiting at
   * once: an agent that spawns several sub-agents in a turn gives each of them its
   * own tools, and in `Ask` mode two of them can be sitting on a prompt at the
   * same moment. A single slot would show the second and silently strand the
   * first, which the run cannot recover from — it is parked until answered or
   * cancelled. The oldest is shown; the rest follow as they are answered.
   */
  const [pendingApprovals, setPendingApprovals] = useState<PendingApproval[]>([]);
  // Read once per mount; the map is mutated and written back when a grant is
  // given. A lazy ref rather than `useState`, because granting one must not
  // re-render the transcript.
  const approvalGrantsRef = useRef<ApprovalGrants | null>(null);
  if (approvalGrantsRef.current === null) approvalGrantsRef.current = loadApprovalGrants();
  /**
   * Questions the agent is waiting on, queued for the same reason approvals are:
   * concurrent runs can each be parked on one at the same moment.
   */
  const [pendingQuestions, setPendingQuestions] = useState<PendingQuestion[]>([]);
  /**
   * The prompts that belong to the conversation on screen.
   *
   * A run keeps waiting wherever it was started. A prompt raised by another
   * conversation -- one still working in the background, or a message from
   * Telegram -- stayed queued rather than being drawn here, so the screen never
   * asks about work it cannot show. Switching to that conversation draws it,
   * which is why the prompts are filtered rather than dropped on arrival.
   *
   * A prompt with no session (an older event, or a hand-built one) is shown
   * wherever it lands: there is nothing to scope it by.
   */
  const activeSessionId = session?.id ?? null;
  const visibleApprovals = pendingApprovals.filter(
    (entry) => entry.sessionId === null || entry.sessionId === activeSessionId,
  );
  const visibleQuestions = pendingQuestions.filter(
    (entry) => entry.sessionId === null || entry.sessionId === activeSessionId,
  );
  /**
   * The agent's checklist, tagged with the session it belongs to so switching
   * conversations does not carry one session's plan onto another's screen.
   */
  const [todoList, setTodoList] = useState<{ sessionId: string | null; items: TodoEntry[] } | null>(null);
  /**
   * Drops one step from the agent's checklist.
   *
   * Two places have to agree: the strip's state, and `session.<id>.todo`, which
   * is the list `todo` reads back on its next call. The completed step in the
   * transcript is a record of what the agent did and is deliberately left alone
   * -- this is the plan as it stands now, not a rewrite of history.
   */
  const removeTodoItem = (index: number) => {
    if (!todoList) return;
    const items = todoList.items.filter((_, position) => position !== index);
    setTodoList(items.length > 0 ? { ...todoList, items } : null);
    if (!todoList.sessionId) return;
    void invoke("database_set_setting", { key: `session.${todoList.sessionId}.todo`, value: items })
      .catch(() => onNotify("error", "Could not save the checklist."));
  };
  const [contextLimit, setContextLimit] = useState<number | null>(null);
  // What the selected model's provider says it supports. Null until it has been
  // read, and every field inside it may still be unknown.
  const [capabilities, setCapabilities] = useState<ModelCapabilities | null>(null);
  const {
    attachments,
    add: addAttachments,
    addPaths,
    addBrowserFiles,
    chooseFiles,
    remove: removeAttachment,
    removeSent: removeSentAttachments,
    restore: restoreAttachments,
  } = useAttachments({
    // Passed as a value rather than read from a ref: what a file may be depends
    // on the model in hand, so a new model's capabilities have to reach the hook
    // on the same render that changes the picker.
    capabilities,
    onNotify,
  });
  const [copiedIndex, setCopiedIndex] = useState<number | null>(null);
  // Which row of the slash menu is highlighted. Clamped against the matches at
  // the point of use, so a shrinking list can never point past its end.
  const [slashIndex, setSlashIndex] = useState(0);
  // What a paste shortened, keyed by the short form it left in the draft. Held
  // until the send, which is the only place the full path is wanted.
  const trimmedPathsRef = useRef<Map<string, string>>(new Map());
  // Messages typed while a reply was already running, sent the moment it ends.
  // Held in a ref because the run listener (a mount-time effect) drains it, and
  // mirrored in a count so the composer can show how many are waiting.
  const queuedMessagesRef = useRef<
    { sessionId: string; text: string; attachments: AttachedFile[]; hidden?: boolean }[]
  >([]);
  const [queuedMessages, setQueuedMessages] = useState<{ sessionId: string; text: string }[]>([]);
  // The ref stays authoritative because the mount-time listener drains it; this
  // mirror is what lets the composer draw a row per waiting message instead of a
  // number. A mirror bug can show a stale row, never lose or double-send one.
  const syncQueued = useCallback(() => {
    setQueuedMessages(queuedMessagesRef.current.map((item) => ({ sessionId: item.sessionId, text: item.text })));
  }, []);
  /** A retry the backend is waiting out: the composer counts it down. */
  const [retryWait, setRetryWait] = useState<{ seconds: number; attempt: number; total: number } | null>(null);
  // One tick a second, and no interval left running when there is nothing to count.
  useEffect(() => {
    if (!retryWait || retryWait.seconds <= 0) return;
    const timer = window.setTimeout(() => {
      setRetryWait((current) => current ? { ...current, seconds: Math.max(0, current.seconds - 1) } : current);
    }, 1000);
    return () => window.clearTimeout(timer);
  }, [retryWait]);
  // `dispatch` is rebuilt every render; the run listener holds this ref so it
  // calls the latest one rather than a stale closure from mount.
  const dispatchRef = useRef<
    (
      messageText: string,
      attachments: AttachedFile[],
      baseMessages: ChatMessage[],
      sessionId: string | null,
      clearDraft?: boolean,
      hidden?: boolean,
    ) => Promise<void>
  >(async () => {});

  /**
   * Sends the next message queued for a conversation, on top of `base`.
   *
   * Pulled out of the run listener so the stop handler can reach it too. A message
   * typed while a reply ran belongs to the conversation, not to the event that ends
   * the reply -- and a stopped run never raises the event this used to hang off,
   * because `stop` removes the run before the backend's `stopped` event arrives,
   * so the listener's run lookup discards it. Without this the message sat in the
   * queue until some later reply happened to end.
   *
   * One message per call, always the oldest for the session, so a queue drains in
   * the order it was written and a message for another conversation is left alone.
   */
  const drainQueued = useCallback((sessionId: string, base: ChatMessage[]) => {
    const index = queuedMessagesRef.current.findIndex((item) => item.sessionId === sessionId);
    if (index === -1) return;
    const [item] = queuedMessagesRef.current.splice(index, 1);
    syncQueued();
    void dispatchRef.current(item.text, item.attachments, base, sessionId, false, item.hidden ?? false);
  }, [syncQueued]);
  /** Drops one waiting message, by its index in the ref. */
  const cancelQueued = useCallback((index: number) => {
    if (index < 0 || index >= queuedMessagesRef.current.length) return;
    queuedMessagesRef.current.splice(index, 1);
    syncQueued();
  }, [syncQueued]);
  const [startingModel, setStartingModel] = useState(false);
  const pendingChatRef = useRef<PendingChat | null>(null);
  /**
   * The kind of the open conversation, readable from the mount-time event
   * listener. A run from another door is only adopted when it belongs to the
   * transcript on screen, and a channel run is the kind this page mirrors.
   */
  const sessionKindRef = useRef(session?.kind);
  sessionKindRef.current = session?.kind;
  /**
   * Mode and access level per conversation, as last chosen in this window.
   *
   * Ahead of the stored values because a switch can be made before the next save
   * lands, and because the transcript being loaded leaves `session` null for a
   * moment. Bounded by conversation count, which is already in memory as headers.
   */
  const workingModesRef = useRef<Map<string, { mode: ChatMode; permission: PermissionMode }>>(new Map());
  /**
   * The composer, per conversation: the draft and the effort it was written at.
   *
   * These used to be window state, so a message typed in one conversation
   * appeared in every other one, and an effort picked here quietly followed the
   * user into a conversation that had never asked for it. The map covers the
   * window between choosing a conversation and its saved composer arriving; the
   * settings key is what survives a restart.
   */
  const composerSessionRef = useRef<string | null>(null);
  /**
   * The conversation whose composer has actually been restored into the field.
   *
   * Guards every save, especially the unmount flush: React's StrictMode runs an
   * effect's cleanup once right after mounting, before a database read has
   * answered, and writing there would put the empty provider default over the
   * conversation's stored draft and effort.
   */
  const composerRestoredRef = useRef<string | null>(null);
  /** The draft as it stands right now, for the save-on-switch above. */
  const draftRef = useRef("");
  draftRef.current = input;
  const effortRef = useRef(EFFORT_PROVIDER_DEFAULT);
  effortRef.current = effort;
  const workspaceRootRef = useRef<string | null>(null);
  workspaceRootRef.current = workspaceRoot ?? null;
  const defaultEffortRef = useRef(defaultEffort);
  defaultEffortRef.current = defaultEffort;

  /**
   * Writes the open conversation's composer out: memory for this window, the
   * database for the next launch.
   *
   * A no-op until that conversation's composer has been restored, so neither the
   * StrictMode remount nor a switch that raced its read can overwrite the saved
   * value with the placeholder defaults.
   */
  const persistComposer = useCallback(() => {
    const id = composerSessionRef.current;
    if (!id || composerRestoredRef.current !== id) return;
    const record = { text: draftRef.current, effort: effortRef.current };
    composerCache.set(id, record);
    void invoke("database_set_setting", {
      key: `session.${id}.composer`,
      value: record,
    }).catch(() => undefined);
  }, []);
  /**
   * Conversations whose model has already been restored.
   *
   * The model lives in the app shell, so it is only touched once when a
   * conversation opens -- a transcript arriving later must not reach over and
   * change the picker the user is using.
   */
  const modelRestoredRef = useRef<Set<string>>(new Set());
  const threadRef = useRef<HTMLDivElement>(null);
  const autoFollowRef = useRef(true);
  // The conversation the thread is currently showing. Only a change of this is a
  // reason to start following the bottom again -- a stored transcript replacing
  // the same conversation is not, and treating it as one is what used to drag a
  // reader who had scrolled up back down the moment the answer landed.
  const followSessionRef = useRef<string | null>(null);
  const runIdRef = useRef("");
  const requestStartedAtRef = useRef(0);
  const generationStartedAtRef = useRef(0);
  // When the run on screen began, for the activity panel's live clock. Separate
  // from `requestStartedAtRef` because that one is a `performance.now()` figure
  // used for metrics, while every step stamp and the panel's tick are `Date.now()`.
  const liveStartedAtRef = useRef(0);
  const sessionIdRef = useRef<string | null>(session?.id ?? null);
  const [selection, setSelection] = useState<SelectedText | null>(null);
  // The shared record Settings writes. Startup primes it, so the greeting draws
  // the stored name on its first frame instead of a fallback that was already on
  // screen when the page opened. A save in Settings arrives through the store,
  // so nothing here re-reads the database.
  const { userName, showMetrics, sendWith: sendKey } = useGeneralSettings();
  // Auto-speak is served by the same read-aloud path a press uses; the finished
  // reply hands the event listener a ref because the listener registers once.
  const autoSpeakReplyRef = useRef<(text: string, key: string) => Promise<void> | null>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const backgroundRunsRef = useRef<Map<string, BackgroundRun>>(new Map());
  const sessionRunIdsRef = useRef<Map<string, string>>(new Map());
  const streamTextRef = useRef("");
  const streamReasoningRef = useRef("");
  const streamActivityRef = useRef<ActivityStep[]>([]);
  // One paint per frame. Streamed tokens arrive faster than the display
  // refreshes, and drawing each one re-rendered the whole chat -- which is what
  // made the text arrive in stutters and starved the "Worked for" clock beside
  // it. The newest values are kept in the refs above and painted together on the
  // next animation frame, so a burst of tokens becomes a single update.
  const streamFrameRef = useRef<number | null>(null);
  const scheduleStreamFlush = useCallback(() => {
    if (streamFrameRef.current !== null) return;
    streamFrameRef.current = window.requestAnimationFrame(() => {
      streamFrameRef.current = null;
      setStreamText(streamTextRef.current);
      setStreamReasoning(streamReasoningRef.current);
      setStreamActivity(streamActivityRef.current);
    });
  }, []);
  // Clears the queued frame's activity alongside the state, so a run that has
  // just finished or been stopped cannot be redrawn by a frame scheduled before
  // it ended. The text refs are cleared first at every call site, so a frame that
  // still fires paints empty values rather than the reply it was holding.
  const resetStreamActivity = useCallback(() => {
    streamActivityRef.current = [];
    setStreamActivity([]);
  }, []);

  /**
   * Puts the live bubble away without writing anything.
   *
   * Used by a run this window did not start: its transcript is saved by the
   * backend, so all this page has to do when the run ends is stop drawing.
   */
  const clearLiveRunState = useCallback(() => {
    streamTextRef.current = "";
    streamReasoningRef.current = "";
    setStreamText("");
    setStreamReasoning("");
    resetStreamActivity();
    setSearching(false);
    setRunning(false);
    // A run that ended while it was waiting out an attempt has nothing left to
    // count down. The listener's clear cannot be relied on here: a run this page
    // adopted may already be gone from its map.
    setRetryWait(null);
  }, [resetStreamActivity]);
  const listenerReadyRef = useRef<Promise<void>>(Promise.resolve());
  const onActivityRef = useRef(onActivity);
  onActivityRef.current = onActivity;
  const onMessagesChangeRef = useRef(onMessagesChange);
  onMessagesChangeRef.current = onMessagesChange;
  const onWorkingModeChangeRef = useRef(onWorkingModeChange);
  onWorkingModeChangeRef.current = onWorkingModeChange;
  // Read inside `send`, which is re-created on every render but must not be
  // rebuilt around the value: a ref keeps the guard reading the current state
  // without making the handler a dependency of the key handler.
  const sessionLoadingRef = useRef(sessionLoading);
  sessionLoadingRef.current = sessionLoading;
  // Names the conversation once, after the first assistant reply. Held in a ref
  // because the event listener is registered once and would otherwise capture a
  // stale selection when the user changes the title models in Settings.
  const titleSession = useSessionTitle({
    selections: titleModels ?? EMPTY_TITLE_MODELS,
    onTitle: onAutoTitle,
    // Naming a conversation is a background nicety, but a feature that never
    // works and never says why reads as broken. The hook asks once per
    // conversation, so one row says what happened and which setting to look at.
    onError: (message) => {
      console.warn("Title generation failed:", message);
      onNotify("error", `Conversation could not be named: ${message}`);
    },
  });
  const titleSessionRef = useRef(titleSession);
  titleSessionRef.current = titleSession;

  // One markdown configuration for the answer, a thought and a selection draft,
  // so a thought renders with the same fences and lists the answer does. A model
  // writes its thinking the way it writes an answer, and formatting one and not
  // the other makes the thought look like something the app did to it.
  //
  // The overrides themselves are a module constant (see `markdownComponents`) and
  // the callbacks reach them through the provider here, rather than being closed
  // over by the override -- a fresh arrow per render is a *new component type* to
  // React, and remounting a code block resets its scroll position.
  const renderMarkdown = useCallback(
    (text: string) => (
      <MarkdownActionsProvider openUrl={onOpenUrl} notify={onNotify}>
        <Markdown text={text} components={markdownComponents} />
      </MarkdownActionsProvider>
    ),
    [onOpenUrl, onNotify],
  );

  useEffect(() => {
    // `activeId` rather than `session?.id`: the two disagree exactly while a
    // transcript is loading, and that is the window in which dropping the id
    // would misreport the on-screen conversation to the backend.
    const nextId = activeId ?? session?.id ?? null;
    sessionIdRef.current = nextId;
    /*
     * The composer belongs to the conversation.
     *
     * Everything typed here, and the effort it was being written at, is saved as
     * the conversation is left and restored as the next one is opened -- one
     * write per switch rather than one per keystroke, plus the unmount flush
     * below for leaving the chat view without changing conversation. Before
     * this, the draft and the effort were window state: text written in one
     * conversation appeared in every other one, and an effort chosen here
     * followed the user into a conversation that had never asked for it.
     */
    const composerFrom = composerSessionRef.current;
    if (composerFrom !== nextId) {
      if (composerFrom) {
        persistComposer();
        // The folder follows the conversation too. Saved through the same writer
        // the header uses, so the tools and the composer cannot disagree.
        void invoke("database_set_setting", {
          key: `session.${composerFrom}.workspace`,
          value: workspaceRootRef.current ?? "",
        }).catch(() => undefined);
      }
      composerSessionRef.current = nextId;
      composerRestoredRef.current = null;
      // Abbreviations were resolved against the folder that was open when the
      // draft was typed, so they belong to that conversation's composer.
      trimmedPathsRef.current.clear();
      // A file chosen for one message in one conversation is not that file in
      // another. Attachments stay where they were written.
      restoreAttachments([]);

      const cached = nextId ? composerCache.get(nextId) : undefined;
      if (cached) {
        setInput(cached.text);
        setEffort(cached.effort || EFFORT_PROVIDER_DEFAULT);
        composerRestoredRef.current = nextId;
      } else if (nextId) {
        void invoke<{ text?: string; effort?: string } | null>("database_get_setting", {
          key: `session.${nextId}.composer`,
        })
          .then((record) => {
            // A second switch before the read lands must not write this
            // conversation's draft over the one now on screen.
            if (sessionIdRef.current !== nextId) return;
            const text = record?.text ?? "";
            const effort = record?.effort ?? "";
            setInput(text);
            setEffort(effort || defaultEffortRef.current || EFFORT_PROVIDER_DEFAULT);
            // Kept for the window so returning from another page restores the
            // field synchronously rather than waiting on this read again.
            composerCache.set(nextId, { text, effort });
            composerRestoredRef.current = nextId;
          })
          .catch(() => undefined);
      } else {
        setInput("");
        setEffort(EFFORT_PROVIDER_DEFAULT);
      }

      if (nextId) {
        void invoke<string | null>("database_get_setting", {
          key: `session.${nextId}.workspace`,
        })
          .then((saved) => {
            if (sessionIdRef.current !== nextId) return;
            if (typeof saved === "string" && saved.trim()) onWorkspaceSelect?.(saved);
          })
          .catch(() => undefined);
      }
    }
    /*
     * The model a conversation was used with is restored once, when the
     * conversation opens. It lives in the app shell, so this reaches for the
     * existing picker path rather than keeping a second copy here -- and the
     * "once" matters: a transcript arriving later re-runs this effect, and a
     * restore there would undo a model the user had just chosen.
     */
    if (nextId && session && !modelRestoredRef.current.has(nextId)) {
      modelRestoredRef.current.add(nextId);
      const provider = session.providerId ?? "";
      const chosen = session.modelId ?? "";
      if (
        provider &&
        chosen &&
        !localModelId &&
        (provider !== endpointId || chosen !== model)
      ) {
        onModelSelect(provider, chosen);
      }
    }
    // An index is a turn only inside one transcript. Reply pages and a retry
    // countdown both belong to the conversation that produced them, so a switch
    // drops them here rather than carrying "3/3" and a stalled banner into the
    // next chat. Keyed on the id, not on `session.messages`, because a saved
    // transcript replacing the same conversation is not a switch.
    if (variantSessionRef.current !== nextId) {
      variantSessionRef.current = nextId;
      retryingSlotsRef.current.clear();
      setVariantSets({});
      setRetryWait(null);
    }
    // Cleared only when a conversation is genuinely open or genuinely closed.
    // During the fetch `session` is null while `nextId` is set, and clearing here
    // would empty the transcript for as long as the load takes -- showing the
    // user a conversation that has lost its history and then repopulating it.
    if (session || !sessionLoading) setMessages(session?.messages ?? []);
    // Re-arm only when the conversation really changed. This effect also runs
    // when the current conversation's transcript is rewritten -- a reply
    // finishing, a background agent reporting -- and re-arming there overrode the
    // reader's position and yanked them back to the bottom mid-read.
    if (followSessionRef.current !== nextId) {
      followSessionRef.current = nextId;
      autoFollowRef.current = true;
    }
    // Each conversation carries the mode and access level it was last worked in,
    // so switching restores them rather than falling back to Chat.
    //
    // Read from the remembered pair when there is one, and from the session
    // itself otherwise. The remembered pair is what covers the window where a
    // conversation is selected but its transcript has not arrived: `session` is
    // null then, and resetting to Chat for the length of a load would show the
    // wrong mode on the way back in. With nothing open, the defaults return --
    // a new conversation starts in Chat.
    if (nextId) {
      const remembered = workingModesRef.current.get(nextId);
      if (remembered) {
        setMode(remembered.mode);
        setPermission(remembered.permission);
      } else {
        setMode(session?.mode ?? "chat");
        // The app-wide default, not a hardcoded `ask`. A conversation with no
        // level stored is one that has never chosen one, so it inherits the level
        // the user last worked at -- which is what the setting is for. Falling
        // back to `ask` here silently dropped a user working at `full` back to
        // being prompted for every call, with nothing on screen to explain it.
        setPermission(session?.permission ?? defaultPermissionRef.current);
      }
    } else {
      setMode("chat");
      // A new, unsaved conversation starts at the app-wide level too, so an Agent
      // send in a conversation that does not exist yet is not quietly asked to
      // approve every call after the user has set a level that says otherwise.
      setPermission(defaultPermissionRef.current);
    }
    const runId = (nextId && sessionRunIdsRef.current.get(nextId)) || "";
    runIdRef.current = runId;
    const run = (runId && backgroundRunsRef.current.get(runId)) || null;
    streamTextRef.current = run?.text ?? "";
    streamReasoningRef.current = run?.reasoning ?? "";
    setStreamText(run?.text ?? "");
    setStreamReasoning(run?.reasoning ?? "");
    // Restored from the run rather than kept in state alone: a reply that kept
    // going while the user read another session has to come back with the steps
    // it took, or switching away would silently drop the record of them.
    streamActivityRef.current = run?.activity ?? [];
    setStreamActivity(run?.activity ?? []);
    setSearching(run?.searching === true);
    // The context figure this run has already reported, so switching away and back
    // mid-reply does not drop the ring to the previous reply's size.
    setLivePromptTokens(run?.promptTokens ?? null);
    // The live panel's clock resumes where the run started, not where the reader
    // came back to it.
    liveStartedAtRef.current = run?.startedAt ?? 0;
    setRunning(Boolean(run));
  }, [activeId, session?.id, session?.messages, sessionLoading]);

  /*
   * Leaving the chat view -- Statistics, Database, Jobs -- unmounts this page
   * without changing the conversation, so the switch above never runs.
   *
   * Flush the composer here (and on pagehide, for a reload or quit), or the
   * effort and draft picked in the conversation were gone the moment the view
   * returned and the fresh page fell back to the default. `persistComposer`
   * itself refuses to write before the conversation's composer has been
   * restored, which is what makes the StrictMode remount safe.
   */
  useEffect(() => {
    const flush = () => persistComposer();
    window.addEventListener("pagehide", flush);
    return () => {
      window.removeEventListener("pagehide", flush);
      flush();
    };
  }, [persistComposer]);

  /**
   * The local model's context size, read from its runtime settings.
   *
   * The ring's denominator for a local model comes from here and nowhere else,
   * so it has to follow the setting rather than being read once when the model
   * was chosen. Callers are the model changing, a load finishing, and the save
   * itself (which now says so through `local-model-event`).
   */
  const localModelIdRef = useRef(localModelId);
  localModelIdRef.current = localModelId;
  const readContextLimit = useCallback((id: string) => {
    invoke<{ context: number }>("local_runtime_settings", { modelId: id }).then((settings) => {
      // The model can be switched while the read is in flight; a figure for the
      // previous one would be a limit the next request does not run at.
      if (localModelIdRef.current === id) setContextLimit(settings.context);
    }).catch(() => {
      // The composer ring needs a figure to draw against even when the settings
      // read failed. The same default the backend would have used, so the ring
      // does not briefly claim a different limit from the one the model is
      // actually about to run at.
      if (localModelIdRef.current === id) setContextLimit(DEFAULT_CONTEXT);
    });
  }, []);

  useEffect(() => {
    if (!localModelId) {
      setContextLimit(null);
      return;
    }
    readContextLimit(localModelId);
  }, [localModelId, modelRefreshKey, readContextLimit]);

  // Learn what the selected remote model supports. A local model keeps its own
  // context setting above and has no capabilities to read.
  useEffect(() => {
    if (!endpointId || !model || localModelId) {
      setCapabilities(null);
      return;
    }
    let active = true;
    void loadModelCapabilities(endpointId, model).then((result) => {
      if (active) setCapabilities(result);
    });
    return () => { active = false; };
  }, [endpointId, model, localModelId, modelRefreshKey]);

  // How full the next request will be. The arithmetic lives in `contextUsage`, fed
  // with the provider's own count for the round in flight when there is one -- which
  // is what makes the figure move while the agent works rather than sitting on the
  // previous reply's size until the answer lands.
  const { tokens: contextTokens, estimated: contextIsEstimated } = contextUsage({
    messages,
    livePromptTokens,
    activity: streamActivity,
    streamText,
    streamReasoning,
  });
  // A local model keeps the context size set in its runtime settings; a remote
  // one uses whatever its provider reported, falling back to a conservative
  // default rather than the generous guess this used to assume.
  const remoteContext = contextLengthFor(capabilities);
  const displayedContextLimit = contextLimit ?? remoteContext ?? DEFAULT_CONTEXT_LENGTH;
  // The effort levels are whatever this model accepts, in its own provider's
  // vocabulary, with "let the provider choose" in front of them. The current
  // choice is kept only if the new model still offers it: a level one provider
  // listed is a level the next one rejects with HTTP 400.
  const effortValues = effortValuesFor(capabilities);
  useEffect(() => {
    setEffort((current) => (effortValues.includes(current) ? current : EFFORT_PROVIDER_DEFAULT));
  }, [effortValues.join(",")]);
  // The Model section's default effort, seeded the way the clamp above works:
  // only while the composer still holds "let the provider choose", and only
  // when the stored level is one this model actually offers. A conversation
  // already on its own level is left alone.
  useEffect(() => {
    if (!defaultEffort) return;
    setEffort((current) =>
      current === EFFORT_PROVIDER_DEFAULT && effortValues.includes(defaultEffort) ? defaultEffort : current,
    );
  }, [defaultEffort, activeId, effortValues.join(",")]);
  const canSetEffort = reasoningSupported(capabilities);
  const canUseTools = toolsSupported(capabilities);
  // The level a conversation with no level of its own falls back to: the app-wide
  // setting, read once at mount. Held in a ref as well as state because the session
  // effect needs it synchronously, and a conversation opened before the setting has
  // been read must not be recorded as `ask` behind the user's back.
  const defaultPermissionRef = useRef<PermissionMode>(DEFAULT_PERMISSION);
  // The stored level is a default for conversations that have never chosen one,
  // not an override. It is read once and applied only where the open conversation
  // has no level of its own, so switching to a conversation that chose one does
  // not replace it -- which is the same failure the per-conversation mode had.
  useEffect(() => {
    void (async () => {
      try {
        const stored = await invoke<string | null>("database_get_setting", { key: PERMISSION_SETTING_KEY });
        const fallback = permissionOrDefault(stored);
        defaultPermissionRef.current = fallback;
        setPermission((current) => (current === DEFAULT_PERMISSION ? fallback : current));
      } catch {
        // No stored value, or a database that predates the setting. The default
        // is already the safe one, so nothing to do.
      }
    })();
  }, []);

  /**
   * Records the mode and access level against the open conversation.
   *
   * Both are remembered in the window immediately and written to the session
   * alongside it. The write is a header write, so it carries no messages and
   * cannot truncate a transcript -- changing the mode mid-conversation must not
   * be able to cost the conversation its history.
   *
   * The level also travels on every request, which is the one that decides: the
   * backend reads it from the run rather than from a setting, so the level a
   * conversation shows is the level it is run at. The settings write below is what
   * a *new* conversation starts from.
   */
  const rememberWorkingMode = useCallback((nextMode: ChatMode, nextPermission: PermissionMode) => {
    const id = sessionIdRef.current;
    if (!id) return;
    workingModesRef.current.set(id, { mode: nextMode, permission: nextPermission });
    onWorkingModeChangeRef.current(id, { mode: nextMode, permission: nextPermission });
  }, []);

  const changeMode = (next: ChatMode) => {
    setMode(next);
    rememberWorkingMode(next, permission);
  };

  const changePermission = (next: PermissionMode) => {
    setPermission(next);
    rememberWorkingMode(mode, next);
    // A reply already streaming keeps the level it *started* with unless it is
    // told, because the level is captured on the request. Without this the
    // composer would show the new level while the run in flight still used the
    // old one -- which is what a level that "did not work" looks like: a command
    // running under `auto_safe`, or a browser prompt under `full`. Re-point the
    // run on screen; if none is going the next send carries the level anyway.
    const activeSession = sessionIdRef.current;
    const activeRunId = activeSession ? sessionRunIdsRef.current.get(activeSession) : undefined;
    if (activeRunId) {
      void invoke("ai_set_run_permission", { runId: activeRunId, permission: next }).catch(() => {
        // A run that ended between the click and this call is a no-op, and the
        // next send carries the level regardless, so there is nothing to report.
      });
    }
    void invoke("database_set_setting", { key: PERMISSION_SETTING_KEY, value: next }).catch(() => {
      // A failed write is not worth interrupting the user for. The level still
      // applies to the next reply -- it is sent on the request -- and only the
      // default a *later* conversation starts from is lost.
    });
  };
  const persistMessages = (sessionId: string | null, next: ChatMessage[]) => {
    if (sessionId) onMessagesChange(sessionId, next);
  };

  /**
   * Removes one answered prompt, leaving any others a concurrent agent raised.
   *
   * By id rather than by clearing the list, so answering one of two stacked
   * prompts does not dismiss the other before the user has seen it.
   */
  const dismissApproval = (approvalId: string) => {
    setPendingApprovals((current) => current.filter((approval) => approval.approvalId !== approvalId));
  };

  /**
   * Answers one approval, and optionally records the tool for this conversation.
   *
   * `remember` comes from the card's third button. The grant is written only
   * after the user pressed it, never inferred from a plain Accept, so the usual
   * answer stays a one-off.
   */
  const answerApproval = (approvalId: string, allow: boolean, remember = false) => {
    if (remember && allow) {
      const request = pendingApprovals.find((entry) => entry.approvalId === approvalId);
      if (request?.sessionId) {
        const grants = approvalGrantsRef.current ?? (approvalGrantsRef.current = {});
        const tools = new Set(grants[request.sessionId] ?? []);
        tools.add(request.tool);
        grants[request.sessionId] = Array.from(tools);
        saveApprovalGrants(grants);
      }
    }
    void invoke("ai_answer_approval", { approvalId, allow }).catch(() => {
      // The run was already stopped, so there was nothing to answer. Closing
      // the prompt is the right outcome either way.
    });
    dismissApproval(approvalId);
  };

  useEffect(() => {
    const unlistenPromise = getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "leave") {
        setDraggingFiles(false);
        return;
      }
      // The position is in physical pixels, and it is the only thing that says
      // *where* the drop was aimed -- the listener is on the whole window.
      const scale = window.devicePixelRatio || 1;
      const x = payload.position.x / scale;
      const y = payload.position.y / scale;
      // Anything dropped on another owner's surface is theirs: the Files tree
      // copies it into the folder under the pointer, and an open Settings dialog
      // registers a model. Both have their own listeners, and this one is
      // window-wide, so acting here as well would answer one gesture twice --
      // which is where "This file type is not supported yet" came from when a
      // GGUF was dropped on Settings → Local.
      const claimed = isOverRightPanel(x, y) || isOverOpenDialog(x, y);
      if (payload.type === "drop") {
        setDraggingFiles(false);
        if (!claimed) void addPaths(payload.paths);
        return;
      }
      // No "drop files to attach" overlay while the pointer is over a surface
      // that is not going to attach anything.
      if (payload.type === "enter" || payload.type === "over") setDraggingFiles(!claimed);
    });
    return () => { unlistenPromise.then((unlisten) => unlisten()); };
  }, []);

  // A conversation written by a channel is saved with no window watching. When it
  // is the one on screen, re-read it rather than waiting for a restart -- and
  // deliberately without writing it back, since the backend already did.
  useEffect(() => {
    const unlisten = listen<{ sessionId?: string; kind?: string }>("messaging-event", async (event) => {
      const id = event.payload?.sessionId;
      if (!id || id !== sessionIdRef.current) return;
      try {
        const stored = await invoke<ChatMessage[]>("database_list_session_messages", { sessionId: id });
        if (sessionIdRef.current !== id) return;
        messagesRef.current = stored;
        setMessages(stored);
      } catch {
        // The transcript is still in the database; the next open will read it.
      }
    });
    return () => { void unlisten.then((off) => off()); };
  }, []);

  useEffect(() => {
    const unlistenPromise = listen<AiEvent>("ai-event", (event) => {
      const payload = event.payload;
      // Puts a finished sub-agent's report on the `sub_agent` row that started it,
      // so it reads as the tool's own output inside "Worked for ...". The row lives
      // in the live run's activity while the reply is still going and in a stored
      // assistant message once it has ended, so both are patched -- and the live one
      // matters because its activity is what gets persisted when the reply ends.
      const attachSubagentReport = (sessionId: string, agentId: string, report: string, failed: boolean, stats?: ToolStepStats) => {
        // The reply that spawned the run may still be streaming: its activity is
        // the copy that will be written when it ends, so it is patched first.
        const runId = sessionRunIdsRef.current.get(sessionId);
        const live = runId ? backgroundRunsRef.current.get(runId) : undefined;
        if (live && fillSubagentReport(live.activity, agentId, report, failed, stats)) {
          streamActivityRef.current = [...live.activity];
          scheduleStreamFlush();
        }

        const next = [...messagesRef.current];
        if (!patchSubagentReport(next, agentId, report, failed, stats)) return;
        messagesRef.current = next;
        setMessages(next);
        onMessagesChangeRef.current(sessionId, next);
      };

      /** The same patch for a conversation that is not the one on screen. */
      const patchOffscreenReport = async (sessionId: string, agentId: string, report: string, failed: boolean, stats?: ToolStepStats) => {
        try {
          const stored = await chatRepository.listMessages(sessionId);
          if (!patchSubagentReport(stored, agentId, report, failed, stats)) return;
          onMessagesChangeRef.current(sessionId, stored);
        } catch {
          // The report still reached the model; only the row's copy is missing,
          // and the next open reads whatever the database holds.
        }
      };
      // A background sub-agent's report. It arrives under the agent's own run id,
      // which is not a chat run, so it is handled before the run lookup below.
      // The report becomes a user turn so the model picks it up and can act.
      if (payload.kind === "subagent_result") {
        const reportSession = payload.metrics?.session_id;
        const report = payload.text;
        if (!reportSession || !report) return;
        const label = payload.metrics?.label ?? "agent";
        const failed = payload.metrics?.failed === true;
        // Only the conversation on screen can take the hidden turn and patch the
        // live row. A report for any other conversation still has to reach someone,
        // so a failure goes to the stack rather than being dropped silently.
        if (reportSession !== sessionIdRef.current) {
          if (failed) onNotify("error", `Sub-agent "${label}" failed.`);
          // The row still has to say what came back, even though the user is
          // reading another conversation -- that is the case a silent drop left
          // permanently empty. A running reply in that conversation is skipped:
          // its own completion write would land on top with a copy taken before
          // this patch. Its live activity was not reachable from here anyway.
          if (!sessionRunIdsRef.current.has(reportSession)) {
            void patchOffscreenReport(reportSession, payload.metrics?.agent_id ?? "", report, failed, subagentStats(payload.metrics));
          }
          return;
        }
        // The report goes on the `sub_agent` row inside "Worked for ...", not into
        // the transcript as the user's own message; the model still receives it, as
        // a hidden turn (below).
        attachSubagentReport(reportSession, payload.metrics?.agent_id ?? "", report, failed, subagentStats(payload.metrics));
        if (failed) onNotify("error", `Sub-agent "${label}" failed.`);
        // A `subagent_wait` that was parked when the run ended has already handed
        // this report back as that call's result, so the model has read it. Sending
        // it again would cost the conversation a whole second reply to say what it
        // has just been told -- the row above is all this turn still owes.
        if (payload.metrics?.delivered === false) return;
        const content = failed
          ? `Sub-agent \`${label}\` failed and did not finish. Its report:\n\n${report}`
          : `Sub-agent \`${label}\` finished and reported:\n\n${report}`;
        if (sessionRunIdsRef.current.has(reportSession)) {
          // Still answering: deliver it the moment this reply ends.
          queuedMessagesRef.current.push({ sessionId: reportSession, text: content, attachments: [], hidden: true });
          syncQueued();
        } else {
          // The turn is over, so the report starts its own. `clearDraft` is false
          // because this is not the user's message -- it must not wipe a draft.
          void dispatchRef.current(content, [], messagesRef.current, reportSession, false, true);
        }
        return;
      }
      // An approval a background sub-agent raised. Handled before the run lookup
      // because the run that owns the screen may already have ended -- the prompt
      // still has to reach the user, or the agent could never get a call approved.
      if (payload.kind === "tool_approval" && payload.metrics?.approval_id) {
        const approval: PendingApproval = {
          runId: payload.run_id,
          // The run's own conversation, stamped by the backend on every event.
          // It is what keeps a prompt asked from Telegram -- or from a chat in
          // the background -- off a conversation that did not ask for it.
          sessionId: payload.session_id ?? null,
          approvalId: payload.metrics.approval_id,
          tool: payload.metrics.tool ?? "tool",
          // The same wording the row uses, and what the call will touch. Both
          // are absent from a prompt emitted before they existed, which the
          // component handles by falling back to the tool name.
          label: payload.metrics.label ?? "",
          detail: payload.metrics.detail ?? "",
          command: payload.metrics.command ?? "",
          arguments: payload.metrics.arguments ?? {},
        };
        // Guarded against a repeat of the same id, which a re-emitted event would
        // otherwise queue twice and then answer with one click.
        // A tool already allowed for this conversation is answered without a
        // card. The backend still asked, which is the point: the gate is what
        // says the call needs permission, and this is the standing answer the
        // user gave to exactly that question.
        const granted = approval.sessionId !== null
          && (approvalGrantsRef.current?.[approval.sessionId] ?? []).includes(approval.tool);
        if (granted) {
          void invoke("ai_answer_approval", { approvalId: approval.approvalId, allow: true }).catch(() => undefined);
          return;
        }
        setPendingApprovals((current) => current.some((entry) => entry.approvalId === approval.approvalId) ? current : [...current, approval]);
        playAlertIfUnseen("approval");
        return;
      }
      // A question the agent asked with `ask_user`, handled here for the same
      // reason as an approval: the run it belongs to may already be over.
      if (payload.kind === "user_question" && payload.metrics?.question_id) {
        const question: PendingQuestion = {
          runId: payload.run_id,
          sessionId: payload.session_id ?? null,
          questionId: payload.metrics.question_id,
          question: payload.metrics.question ?? "The agent has a question.",
          options: Array.isArray(payload.metrics.options) ? payload.metrics.options : [],
        };
        setPendingQuestions((current) => current.some((entry) => entry.questionId === question.questionId) ? current : [...current, question]);
        playAlertIfUnseen("input");
        return;
      }
      // The agent updated its checklist, so the strip above the composer reflects
      // it. Tagged with the session so a notice from a background run does not
      // draw on the conversation that is on screen.
      if (payload.kind === "todo" && Array.isArray(payload.metrics?.items)) {
        setTodoList({
          sessionId: payload.session_id ?? null,
          items: payload.metrics.items.map((item) => ({ text: item.text, status: item.status as TodoEntry["status"] })),
        });
        return;
      }
      /**
       * Takes over a run this window did not start.
       *
       * A message from a phone is answered by the same backend loop, and its
       * events carry the conversation it belongs to. When that conversation is
       * the one on screen, the run is drawn live here rather than waiting for the
       * transcript to be written at the end -- which is the difference between
       * watching the agent work and refreshing to find out what happened.
       *
       * Only a channel conversation is adopted: a scheduled job's transcript is
       * opened after the fact, and its events already reach the sidebar's dot.
       */
      const adoptExternalRun = (event: AiEvent): BackgroundRun | undefined => {
        const sessionId = event.session_id;
        if (!sessionId || sessionId !== sessionIdRef.current) return undefined;
        if (sessionKindRef.current !== "telegram") return undefined;
        const claimed = sessionRunIdsRef.current.get(sessionId);
        if (claimed) return backgroundRunsRef.current.get(claimed);
        const external: BackgroundRun = {
          sessionId,
          // Seeded from the transcript on screen only to give the run a base to
          // draw over. Nothing is written back from here -- the backend owns the
          // save -- so this array is never persisted.
          baseMessages: messagesRef.current,
          text: "",
          reasoning: "",
          activity: [],
          searching: false,
          modelLabel: event.metrics?.model ?? "",
          providerLabel: event.metrics?.provider,
          requestStartedAt: 0,
          generationStartedAt: 0,
          startedAt: Date.now(),
          localModel: false,
          isReasoning: false,
          external: true,
        };
        backgroundRunsRef.current.set(event.run_id, external);
        sessionRunIdsRef.current.set(sessionId, event.run_id);
        runIdRef.current = event.run_id;
        streamTextRef.current = "";
        streamReasoningRef.current = "";
        setStreamText("");
        setStreamReasoning("");
        resetStreamActivity();
        setSearching(false);
        setRunning(true);
        setLivePromptTokens(null);
        // The live panel's clock starts here, as a `Date.now()` reading -- the
        // step stamps are `Date.now()` too, while `requestStartedAt` is
        // `performance.now()`. Mixing the two would make the header count from a
        // number decades away.
        liveStartedAtRef.current = Date.now();
        onActivityRef.current(sessionId, "streaming");
        return external;
      };

      const run = backgroundRunsRef.current.get(payload.run_id) ?? adoptExternalRun(payload);
      if (!run) return;
      const isActive = run.sessionId === sessionIdRef.current;
      const finishRun = () => {
        run.activity = closeOpenSteps(run.activity);
        backgroundRunsRef.current.delete(payload.run_id);
        if (sessionRunIdsRef.current.get(run.sessionId) === payload.run_id) {
          sessionRunIdsRef.current.delete(run.sessionId);
        }
      };
      // The backend is waiting out a failed attempt before trying again. The wait is
      // shown twice on purpose: a row inside "Worked for ..." like a tool call, and a
      // countdown above the composer, which is where the eye already is when a reply
      // seems to have stalled.
      if (payload.kind === "retrying") {
        const attempt = Number(payload.metrics?.attempt ?? 1);
        const total = Number(payload.metrics?.attempts ?? 4);
        const delay = Number(payload.metrics?.delay_seconds ?? 0);
        run.activity.push({
          kind: "tool",
          tool: "retrying",
          label: "Retrying",
          detail: `attempt ${attempt} of ${total} · retrying in ${delay}s`,
          outcome: payload.text ?? "",
          failed: false,
          running: false,
          // Drawn in the panel, but not a call: the header must not count it.
          synthetic: true,
        });
        if (isActive) {
          setRetryWait({ seconds: delay, attempt, total });
          streamActivityRef.current = [...run.activity];
          scheduleStreamFlush();
        }
        return;
      }
      // Any real progress means the wait is over.
      if (["delta", "tool_call", "completed", "failed", "stopped"].includes(payload.kind)) {
        setRetryWait(null);
      }
      // The backend compacted the request before this reply's first call. The
      // notice belongs in the transcript, marked hidden: it is drawn as a centred
      // line, and adding it to the run's own base means every terminating path --
      // completed, failed, stopped, unmount -- writes it without a second rule.
      if (payload.kind === "compaction") {
        // A hidden `user` turn rather than an assistant one: the model should not
        // be shown a message it did not write, and two assistant turns in a row
        // are a shape some providers reject.
        const notice: ChatMessage = {
          role: "user",
          content: payload.text || "Context was compacted to keep this reply within the model's window.",
          hidden: true,
        };
        // Everything older than the protected tail is kept for the reader and
        // dropped from later requests. Marked here rather than on the backend
        // because this is the copy the next send is built from.
        const keep = Number(payload.metrics?.keep_recent ?? 0);
        const forgetOlder = (list: ChatMessage[]) => {
          if (keep <= 0) return list;
          const cut = Math.max(0, list.length - keep);
          return list.map((message, index) =>
            index < cut && !message.hidden && !message.forgotten
              ? { ...message, forgotten: true }
              : message,
          );
        };
        run.baseMessages = [...forgetOlder(run.baseMessages), notice];
        if (isActive) {
          const next = [...forgetOlder(messagesRef.current), notice];
          messagesRef.current = next;
          setMessages(next);
          autoFollowRef.current = true;
        }
        return;
      }
      // A message typed while this conversation was answering is sent now that the
      // reply has ended -- through the shared `drainQueued`, which the stop handler
      // also uses. Matched by session, so a message queued for one conversation is
      // not sent into another.
      if (payload.kind === "completion_id" && payload.text) {
        run.completionId = payload.text;
      } else if (payload.kind === "reasoning_phase") {
        run.isReasoning = payload.text === "reasoning";
        if (!run.isReasoning) {
          // The answer has begun, so whatever the model was thinking is over.
          // Closed here rather than at the end of the run, because a thought left
          // open keeps counting while the answer streams -- which reads as a model
          // still thinking long after it started writing.
          closeRunningThought(run.activity);
          if (isActive) {
            streamActivityRef.current = [...run.activity];
            scheduleStreamFlush();
          }
        }
      } else if (payload.kind === "usage" && payload.metrics?.prompt_tokens !== undefined) {
        // The provider's own count for the round in flight. This is the only live
        // measurement of context there is, and the reason the ring moves while the
        // agent works rather than waiting for the reply to end and reporting a
        // figure that is already out of date.
        run.promptTokens = payload.metrics.prompt_tokens;
        // Kept whole, because a failed run has no `completed` event to carry the
        // spend it already incurred: this is what the failed reply stores.
        run.usage = { ...(run.usage ?? {}), ...payload.metrics };
        if (isActive) setLivePromptTokens(payload.metrics.prompt_tokens);
      } else if (payload.kind === "status") {
        // Set once, on the first `thinking` of a run. Every later round emits the
        // same status, and overwriting on each one restarted the clock the
        // activity panel measures against -- so "Worked for" reported the last
        // round rather than the whole run, and a reply that spent thirty seconds
        // across four tool calls said five.
        //
        // No clearing needed: `finishRun` deletes the run from the map, so the
        // next run is a fresh object starting at zero.
        if (payload.text === "thinking" && !run.requestStartedAt) {
          run.requestStartedAt = performance.now();
        }
        run.searching = payload.text === "searching";
        if (isActive) {
          requestStartedAtRef.current = run.requestStartedAt;
          setSearching(run.searching);
        }
        onActivityRef.current(run.sessionId, run.searching ? "searching" : "streaming");
      } else if (payload.kind === "web_search" && payload.search) {
        // Attached to the `search_web` step rather than stored as its own message.
        // As a message it rendered as a card floating above the reply it belongs
        // to, outside the panel that holds every other tool; as step data it opens
        // in place, behind a disclosure, alongside the call that produced it.
        attachSearch(run, payload.search);
      } else if (payload.kind === "web_search_failed") {
        attachSearch(run, { query: payload.text ?? "", results: [] });
      } else if (payload.kind === "reasoning_delta" && payload.text) {
        // Appended to the last thought rather than kept as one growing string,
        // so a thought that started before a tool call stays its own step
        // instead of merging with the thinking that came after it. Shared with
        // the sub-agent panel so both draw one thought the same way.
        const steps = run.activity;
        appendReasoning(steps, payload.text);
        run.reasoning += payload.text;
        if (isActive) {
          streamReasoningRef.current = run.reasoning;
          streamActivityRef.current = [...steps];
          scheduleStreamFlush();
        }
      } else if (payload.kind === "reasoning_segment" && payload.text) {
        // The backend closed a stretch of thinking, which is the only moment its
        // duration is knowable. The text arrives whole rather than as deltas,
        // so it replaces whatever streamed in place of it -- including a row the
        // answer's beginning already closed a moment ago.
        const steps = run.activity;
        applyReasoningSegment(steps, payload.text);
        if (isActive) {
          streamActivityRef.current = [...steps];
          scheduleStreamFlush();
        }
      } else if (payload.kind === "tool_call" && payload.metrics) {
        // A call the model has asked for but not yet run. The row appears now so
        // a slow tool is visibly in flight rather than absent until it returns.
        const steps = run.activity;
        // The reply is still working, so anything it has written so far is
        // narration rather than an answer -- "I have the full picture, here is the
        // plan before I build". Moved into the panel, where the rest of the run is
        // recorded, for two reasons: the answer's bubble is left holding the answer,
        // and the paragraph survives. Left where it was, it was painted as the
        // answer and then disappeared when the reply ended, because the stored
        // message keeps the final round only.
        if (run.text.trim().length > 0) {
          steps.push({ kind: "note", text: run.text.trim(), running: false });
          run.text = "";
          if (isActive) {
            streamTextRef.current = "";
            setStreamText("");
          }
        }
        // Whatever the model was thinking before it reached for this tool is over,
        // whether or not the backend managed to report it as a finished segment.
        closeRunningThought(steps);
        steps.push({
          kind: "tool",
          tool: payload.text ?? "tool",
          label: payload.metrics.label ?? "Tool call",
          detail: payload.metrics.detail ?? "",
          outcome: "",
          failed: false,
          running: true,
          startedAt: Date.now(),
          ...(payload.metrics.id ? { id: payload.metrics.id } : {}),
          ...(payload.metrics.call_arguments ? { arguments: payload.metrics.call_arguments } : {}),
          ...(typeof payload.metrics.round === "number" ? { round: payload.metrics.round } : {}),
          ...(typeof payload.metrics.assistant_content === "string" ? { assistantContent: payload.metrics.assistant_content } : {}),
        });
        if (isActive) {
          streamActivityRef.current = [...steps];
          scheduleStreamFlush();
        }
      } else if (payload.kind === "tool_result" && payload.metrics) {
        // Closes the row the matching `tool_call` opened. Matched on the tool
        // name rather than the index: indices restart every round, and two
        // rounds can both contain one `read_file`, so an index alone would let a
        // result land on a row from a round that had already closed.
        const steps = run.activity;
        const metrics = payload.metrics;
        const open = [...steps].reverse().find((step) => step.kind === "tool" && step.running && step.tool === (payload.text ?? "tool"));
        if (open && open.kind === "tool") {
          open.running = false;
          open.seconds = metrics.seconds;
          open.outcome = metrics.outcome ?? "";
          open.failed = metrics.failed === true;
          if (metrics.cached) open.cached = true;
          // What the model was handed, so opening the row shows the real result
          // rather than the one-line summary beside it.
          if (metrics.output) open.output = metrics.output;
          if (metrics.id) open.id = metrics.id;
          if (metrics.call_arguments) open.arguments = metrics.call_arguments;
          if (typeof metrics.round === "number") open.round = metrics.round;
          if (typeof metrics.assistant_content === "string") open.assistantContent = metrics.assistant_content;
          // The model's own copy of the result, kept for the next turn's record.
          // Separate from `output`: the panel shows a short reading of it, while
          // the next request needs everything the model actually saw.
          if (metrics.context) open.context = metrics.context;
          // A write's diff, which the panel draws in place of the raw text.
          if (metrics.diff) open.diff = metrics.diff;
          // Carried onto the row so a created file is distinguishable from a
          // rewritten one. Both look the same in the diff — every line added,
          // none removed — so this is the only thing that tells them apart.
          if (metrics.created) open.created = true;
          // The run this call started, so the report that arrives later lands on
          // this row rather than on whichever agent row is still open.
          if (metrics.agent_id) open.agentId = metrics.agent_id;
          // `startedAt` is dropped once the call is done: the row is reporting
          // the backend's measured figure now, and leaving a local timestamp on
          // it would let a later tick add to a call that has already finished.
          delete open.startedAt;
        } else {
          // A result with no open row. Reported rather than dropped, because a
          // call the user cannot see is one they cannot account for.
          steps.push({
            kind: "tool",
            tool: payload.text ?? "tool",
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
        if (isActive) {
          streamActivityRef.current = [...steps];
          scheduleStreamFlush();
        }
      } else if (payload.kind === "delta" && payload.text) {
        if (!run.generationStartedAt) run.generationStartedAt = performance.now();
        run.text += payload.text;
        if (isActive) {
          generationStartedAtRef.current = run.generationStartedAt;
          streamTextRef.current = run.text;
          scheduleStreamFlush();
        }
      } else if (payload.kind === "completed") {
        const completedAt = performance.now();
        // Falls back to now only if no `thinking` status ever arrived, which
        // would mean the backend failed before it began. Any real round sets it,
        // and it is set once -- see the note on `requestStartedAt`.
        const startedAt = run.requestStartedAt || completedAt;
        const promptSeconds = Math.max(0, (run.generationStartedAt || completedAt) - startedAt) / 1000;
        const generationSeconds = Math.max(0.001, (run.generationStartedAt ? completedAt - run.generationStartedAt : completedAt - startedAt) / 1000);
        // The whole reply, which is neither figure above: `promptSeconds` stops
        // at the first generated token and `generationSeconds` starts there, so
        // between them they cover the run but neither is the answer to "how long
        // did I wait". The panel needs the total, and this is the only place that
        // knows both ends of it.
        const elapsedSeconds = Math.max(0, completedAt - startedAt) / 1000;
        const response = payload.text || run.text;
        const estimatedTokens = Math.max(1, Math.round(response.length / 4));
        const completionTokens = payload.metrics?.completion_tokens ?? estimatedTokens;
        const generationTokensPerSecond = payload.metrics?.generation_tokens_per_second ?? completionTokens / generationSeconds;
        const promptTokens = payload.metrics?.prompt_tokens;
        const promptEvalTokensPerSecond = payload.metrics?.prompt_eval_tokens_per_second;
        // The conversation this reply started from, and what the provider read
        // from its prompt cache: both are carried onto the saved message so the
        // charts and the cache figure are right before a reload, not after one.
        const contextTokens = payload.metrics?.context_tokens;
        const cachedTokens = payload.metrics?.cached_tokens;
        // The cache figure for the same first request `context_tokens` measures,
        // which is the only pair the context chart may plot together.
        const contextCachedTokens = payload.metrics?.context_cached_tokens;
        // The reply's spend across every round it made, larger than `promptTokens`
        // whenever a tool ran. Absent from a provider that reports no usage, and
        // then the stored message keeps only the last round's figure.
        const usedPromptTokens = payload.metrics?.used_prompt_tokens;
        const usedCompletionTokens = payload.metrics?.used_completion_tokens;
        // How many calls the reply made, tool rounds included. The loop counts
        // them; it has to be carried onto the stored message or statistics can
        // only ever see replies.
        const requests = payload.metrics?.requests;
        // Closed **before** the message is built. A step still open when the run
        // ended would otherwise be stored as running forever -- and the stored
        // activity is what the next request's tool recap is derived from, so the
        // model would read a call that never finished.
        finishRun();
        // A channel run's transcript is written by the backend a moment from now,
        // and the `messaging-event` that follows re-reads it. Storing a copy built
        // here would race that write with a base array this page may have loaded
        // before the user's message was saved.
        if (run.external) {
          onActivityRef.current(run.sessionId, isActive ? null : "done");
          if (isActive) {
            clearLiveRunState();
            setLivePromptTokens(null);
          }
          return;
        }
        // A reply that landed where the user was not looking gets the sound; one
        // on screen has said everything a chime could.
        playAlertIfUnseen("response", isActive);
        const next = [...run.baseMessages, { role: "assistant" as const, content: response, reasoning: run.reasoning || undefined, ...(run.activity.length > 0 ? { activity: run.activity } : {}), modelId: run.modelLabel, providerId: run.providerLabel, metrics: { prompt_seconds: promptSeconds, generation_seconds: generationSeconds, elapsed_seconds: elapsedSeconds, tokens_per_second: generationTokensPerSecond, generation_rate_estimated: payload.metrics?.generation_tokens_per_second == null, completion_tokens: completionTokens, ...(promptTokens !== undefined ? { prompt_tokens: promptTokens } : {}), ...(contextTokens !== undefined ? { context_tokens: contextTokens } : {}), ...(cachedTokens !== undefined ? { cached_tokens: cachedTokens } : {}), ...(contextCachedTokens !== undefined ? { context_cached_tokens: contextCachedTokens } : {}), ...(usedPromptTokens !== undefined ? { used_prompt_tokens: usedPromptTokens } : {}), ...(usedCompletionTokens !== undefined ? { used_completion_tokens: usedCompletionTokens } : {}), ...(requests !== undefined ? { requests } : {}), ...(promptEvalTokensPerSecond !== undefined ? { prompt_eval_tokens_per_second: promptEvalTokensPerSecond } : {}) } }];
        onActivityRef.current(run.sessionId, isActive ? null : "done");
        onMessagesChangeRef.current(run.sessionId, next);
        if (isActive) {
          streamTextRef.current = "";
          streamReasoningRef.current = "";
          setStreamText("");
          setStreamReasoning("");
          resetStreamActivity();
          setSearching(false);
          setRunning(false);
          setMessages(next);
          // The reply's own figure is now on the stored message, which is the base
          // the ring reads from here on. Keeping the live one would leave the two
          // disagreeing for a frame.
          setLivePromptTokens(null);
          // Auto-speak reads only what landed here: a background run's reply
          // belongs to another conversation, and a voice speaking it would be
          // narrating a page the reader is not looking at.
          //
          // The real message key, not a private one: the reply's own Read button
          // has to become Stop while it plays, or an automatic read has no
          // control that can end it.
          void autoSpeakReplyRef.current?.(response, `assistant-${next.length - 1}`)?.catch(() => undefined);
        }
        drainQueued(run.sessionId, next);
      } else if (payload.kind === "stopped") {
        // `finishRun` runs here as it does on every other terminating event, even
        // though `stop()` has usually already removed the run and this listener
        // therefore sees nothing. That is the point: `stop()` covers the stop the
        // user pressed, and this covers a stop the backend raised on its own —
        // a cancellation from elsewhere, a timeout, a second window. Without it
        // that run stayed in both maps forever and the send guards refused every
        // further reply in that conversation.
        //
        // `run` is a local reference, so it is still readable after `finishRun`
        // has taken the run out of the maps — and reading it afterwards is what
        // gets the closed steps, since `finishRun` is what closes them.
        finishRun();
        onActivityRef.current(run.sessionId, null);
        // A stopped channel run is finished by the backend's own save: there is
        // nothing this page may write, and its base array is not the record.
        if (run.external) {
          if (isActive) {
            clearLiveRunState();
            setLivePromptTokens(null);
          }
          return;
        }
        let base: ChatMessage[] = run.baseMessages;
        // Text **or** steps. A reply stopped while it was still working has no text
        // yet -- the answer is the last thing it writes -- so gating on text alone
        // threw away everything it had done: no assistant message was written, and
        // the live panel was cleared, so the work vanished from the screen the
        // moment the user cancelled it.
        if (hasPartialReply(run)) {
          base = [...run.baseMessages, partialReplyMessage(run)];
          onMessagesChangeRef.current(run.sessionId, base);
          if (isActive) setMessages(base);
        }
        if (isActive) {
          setPendingApprovals([]);
          setPendingQuestions([]);
          setSearching(false);
          setRunning(false);
          streamTextRef.current = "";
          streamReasoningRef.current = "";
          setStreamText("");
          setStreamReasoning("");
          resetStreamActivity();
          setLivePromptTokens(null);
        }
        drainQueued(run.sessionId, base);
      } else if (payload.kind === "failed") {
        const message = payload.error || payload.text || "The provider could not complete this response.";
        if (isActive) onNotify("error", message);
        // The error bubble above is for the conversation on screen; the tone is
        // for the one the user is not reading.
        playAlertIfUnseen("failed", isActive);
        run.text = run.text ? `${run.text}\n\nRequest failed: ${message}` : `Request failed: ${message}`;
        // Same rule as a completed reply: close the steps before storing them, so
        // the work that did happen is recorded as finished rather than as a row
        // still counting. This is what the next request's recap is built from,
        // which is how the model knows an action it already took must not repeat.
        finishRun();
        if (run.external) {
          onActivityRef.current(run.sessionId, isActive ? null : "error");
          if (isActive) {
            clearLiveRunState();
            setLivePromptTokens(null);
          }
          return;
        }
        // A failed reply is not a free one. The `completed` event is what normally
        // carries the figures, and a run that dies never sends it -- so the spend
        // already reported by its `usage` events is stored here. Without this a
        // reply that took twenty-two steps was saved with metrics `null` and the
        // statistics counted its tokens as zero.
        const failedAt = performance.now();
        const startedAt = run.requestStartedAt || failedAt;
        const promptSeconds = Math.max(0, (run.generationStartedAt || failedAt) - startedAt) / 1000;
        const generationSeconds = Math.max(0.001, (run.generationStartedAt ? failedAt - run.generationStartedAt : failedAt - startedAt) / 1000);
        const elapsedSeconds = Math.max(0, failedAt - startedAt) / 1000;
        const usage = run.usage;
        const metrics = usage && {
          prompt_seconds: promptSeconds,
          generation_seconds: generationSeconds,
          elapsed_seconds: elapsedSeconds,
          // No rate: the reply never produced an answer, so a tokens-per-second
          // figure would describe a completion that does not exist. Marked
          // estimated so the session's measured average leaves it out.
          tokens_per_second: 0,
          generation_rate_estimated: true,
          ...(usage.completion_tokens !== undefined ? { completion_tokens: usage.completion_tokens } : {}),
          ...(usage.prompt_tokens !== undefined ? { prompt_tokens: usage.prompt_tokens } : {}),
          ...(usage.context_tokens !== undefined ? { context_tokens: usage.context_tokens } : {}),
          ...(usage.cached_tokens !== undefined ? { cached_tokens: usage.cached_tokens } : {}),
          ...(usage.context_cached_tokens !== undefined ? { context_cached_tokens: usage.context_cached_tokens } : {}),
          ...(usage.used_prompt_tokens !== undefined ? { used_prompt_tokens: usage.used_prompt_tokens } : {}),
          ...(usage.used_completion_tokens !== undefined ? { used_completion_tokens: usage.used_completion_tokens } : {}),
          ...(usage.requests !== undefined ? { requests: usage.requests } : {}),
        };
        const next = [...run.baseMessages, { role: "assistant" as const, content: run.text, reasoning: run.reasoning || undefined, ...(run.activity.length > 0 ? { activity: run.activity } : {}), modelId: run.modelLabel, providerId: run.providerLabel, ...(metrics ? { metrics } : {}) }];
        onActivityRef.current(run.sessionId, isActive ? null : "error");
        onMessagesChangeRef.current(run.sessionId, next);
        if (isActive) {
          streamTextRef.current = "";
          streamReasoningRef.current = "";
          setStreamText("");
          setStreamReasoning("");
          resetStreamActivity();
          setSearching(false);
          setRunning(false);
          setMessages(next);
          setLivePromptTokens(null);
        }
        drainQueued(run.sessionId, next);
      }
    });
    listenerReadyRef.current = unlistenPromise.then(() => undefined);
    return () => {
      // Every run still in flight is written out before the listener goes away.
      //
      // Unlistening is what loses a reply: the backend emits `completed` for a
      // run this listener is no longer receiving, so the assistant message is
      // never built and the partial answer is never stored. `ChatPage` unmounts
      // whenever the user opens Statistics or Database — the header keeps the
      // frame and only the page leaves — so this is a routine click, not a
      // shutdown path.
      //
      // The run is not cancelled. A background reply keeps streaming and will
      // notify when it lands, exactly as one started in another conversation
      // does; only the record of it is written here. Cancelling would throw away
      // work the user paid for and never asked to stop.
      for (const [runId, run] of backgroundRunsRef.current) {
        backgroundRunsRef.current.delete(runId);
        // A channel run's transcript is the backend's to write. Unmounting this
        // page must not push this window's copy over it.
        if (run.external) continue;
        // The same test as the stop path: a run that got as far as calling a tool
        // did something worth keeping, whether or not it had started writing.
        if (hasPartialReply(run)) {
          onMessagesChangeRef.current(run.sessionId, [
            ...run.baseMessages,
            partialReplyMessage({ ...run, activity: closeOpenSteps(run.activity) }),
          ]);
        }
        onActivityRef.current(run.sessionId, null);
      }
      sessionRunIdsRef.current.clear();
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, [onNotify, drainQueued, clearLiveRunState]);

  /**
   * Writes out an in-flight reply when the window is going away.
   *
   * A reload or a quit tears the webview down, and everything about a running
   * reply lives in refs -- so without this the reply vanishes from the transcript
   * and takes its "Worked for" with it, which is exactly what a user sees after a
   * restart. React's unmount cleanup is not guaranteed to run on that path, so the
   * work done so far is flushed here instead. Nothing is cancelled: this only
   * records what the reply had reached.
   */
  useEffect(() => {
    const persistLiveRuns = () => {
      for (const run of backgroundRunsRef.current.values()) {
        if (run.external || !hasPartialReply(run)) continue;
        onMessagesChangeRef.current(run.sessionId, [
          ...run.baseMessages,
          partialReplyMessage({ ...run, activity: closeOpenSteps(run.activity) }),
        ]);
      }
    };
    window.addEventListener("pagehide", persistLiveRuns);
    return () => window.removeEventListener("pagehide", persistLiveRuns);
  }, []);


  /*
   * Follow the newest content, but only while the reader is already at the bottom.
   *
   * Layout effect rather than an ordinary one so the jump lands in the same paint
   * as the row that caused it, and `streamActivity` is a dependency because a
   * tool call grows the thread without touching the text or the reasoning: before
   * this, only a thinking segment pulled the view along, so a run that called
   * tools sat one row behind the newest step while the user was at the bottom.
   */
  useLayoutEffect(() => {
    const thread = threadRef.current;
    if (!thread) return;
    if (autoFollowRef.current) thread.scrollTop = thread.scrollHeight;
  }, [messages, streamText, streamReasoning, streamActivity, running]);

  const handleThreadScroll = () => {
    const thread = threadRef.current;
    if (!thread) return;
    autoFollowRef.current = thread.scrollHeight - thread.scrollTop - thread.clientHeight < 48;
  };

  const sendMessages = async (requestMessages: ChatMessage[], sessionId: string, requestAttachments: AttachedFile[], skillIds: string[], clearDraft = true) => {
    if (sessionRunIdsRef.current.has(sessionId) || (!endpointId && !localModelId)) return false;
    sessionIdRef.current = sessionId;
    autoFollowRef.current = true;
    const runId = crypto.randomUUID();
    const modelLabel = localModelId || model;
    const providerLabel = endpointId || undefined;
    const sessionTitle = session?.id === sessionId ? session?.title ?? "" : "";
    const startedAt = Date.now();
    backgroundRunsRef.current.set(runId, {
      sessionId,
      baseMessages: requestMessages,
      text: "",
      reasoning: "",
      activity: [],
      searching: false,
      modelLabel,
      providerLabel,
      requestStartedAt: 0,
      generationStartedAt: 0,
      startedAt,
      localModel: Boolean(localModelId),
      isReasoning: false,
    });
    sessionRunIdsRef.current.set(sessionId, runId);
    onActivityRef.current(sessionId, sessionId === sessionIdRef.current ? null : "streaming");
    // Cleared, not seeded. The run stamps this itself on the first `thinking`
    // status, which is the moment the backend actually began; seeding it here
    // would either be overwritten anyway or start the clock before the request
    // was made.
    requestStartedAtRef.current = 0;
    generationStartedAtRef.current = 0;
    // The panel's live clock starts when the send does, not at the first token:
    // the wait for the provider is time the user spends waiting too, and it is
    // what "Working for" is claiming to measure.
    liveStartedAtRef.current = startedAt;
    streamTextRef.current = "";
    streamReasoningRef.current = "";
    setStreamText("");
    setStreamReasoning("");
    resetStreamActivity();
    setSearching(false);
    setRunning(true);
    // Cleared rather than carried over: the figure belonged to the previous run's
    // request, and the ring should fall back to the last stored reply until this
    // run's first round reports its own.
    setLivePromptTokens(null);
    // A queued message is sent from a draft the user already cleared, so the field
    // is left alone -- clearing it again would wipe whatever they have typed since.
    if (clearDraft) {
      setInput("");
      removeSentAttachments(requestAttachments);
    }
    runIdRef.current = runId;
    setMessages(requestMessages);
    onMessagesChange(sessionId, requestMessages);

    await listenerReadyRef.current;
    // Each earlier reply's tools replayed as the real call and result turns they
    // were, so the model remembers what it saw without a written summary it might
    // imitate. Derived from the stored steps, so the bytes are identical every
    // turn -- and the same Rust expander serves a job and a phone message.
    const wireMessages = await invoke<ChatMessage[]>("ai_tool_history_messages", { messages: requestMessages });
    try {
      await invoke("ai_chat", {
        request: { run_id: runId, session_id: sessionId, session_title: sessionTitle || undefined, messages: wireMessages, endpoint_id: endpointId || null, local_model: Boolean(localModelId), model: localModelId ? "projectz-local" : model || null, // Sent verbatim when there is a level to send: the value came from the
        // provider's own list of accepted levels, so translating or guessing it
        // here is what causes HTTP 400. An empty value is the provider's own default
        // and sends **no field at all**, which is what lets the provider choose --
        // rather than the app choosing for it from a vocabulary it never offered.
        reasoning: canSetEffort && effort ? effort : undefined, web_search_enabled: mode === "agent", mode, permission,
        // Files travel on their own user turn now; the top-level list is the
        // legacy channel shape and would duplicate the same bytes here.
        attachments: [], skill_ids: skillIds },
      });
      return true;
    } catch (reason: unknown) {
      const message = String(reason);
      backgroundRunsRef.current.delete(runId);
      if (sessionRunIdsRef.current.get(sessionId) === runId) sessionRunIdsRef.current.delete(sessionId);
      onActivityRef.current(sessionId, sessionId === sessionIdRef.current ? null : "error");
      onNotify("error", message);
      const next = [...requestMessages, { role: "assistant" as const, content: `Request failed: ${message}` }];
      persistMessages(sessionId, next);
      if (sessionId === sessionIdRef.current) {
        setMessages(next);
        setStreamText("");
        setStreamReasoning("");
        streamReasoningRef.current = "";
        streamTextRef.current = "";
        setSearching(false);
        setRunning(false);
      }
      if (clearDraft) restoreAttachments(requestAttachments);
      return false;
    }
  };

  /**
   * The latest `sendMessages`, for the local-model listener to call.
   *
   * `sendMessages` closes over the mode and the access level of the render that
   * built it. That listener is registered once, so calling it directly from there
   * sent the parked reply at the level captured at mount: start a local model,
   * switch to Full while the engine loads, and the reply went out as `ask` and
   * prompted for every call, with the composer still reading "Full". The queued
   * messages path already solved this with a ref; this is the same fix for the
   * other door.
   */
  const sendMessagesRef = useRef(sendMessages);
  sendMessagesRef.current = sendMessages;

  /** Puts a parked send back in the composer, exactly as it was typed. */
  const restorePendingChat = () => {
    const pending = pendingChatRef.current;
    pendingChatRef.current = null;
    if (!pending) return;
    const lastUserMessage = [...pending.messages].reverse().find((message) => message.role === "user");
    if (lastUserMessage) setInput(lastUserMessage.content);
    addAttachments(pending.attachments);
  };

  /**
   * Sends the message that was waiting for the engine.
   *
   * Through the ref, so the reply goes out at the mode and access level in force
   * now rather than the ones the listener captured at mount.
   */
  const resumePendingChat = () => {
    const pending = pendingChatRef.current;
    pendingChatRef.current = null;
    setStartingModel(false);
    onClearNotification(MODEL_START_KEY);
    if (!pending) return;
    setInput("");
    void sendMessagesRef.current(pending.messages, pending.sessionId, pending.attachments, pending.skillIds);
  };

  const startOrQueueChat = async (requestMessages: ChatMessage[], sessionId: string, requestAttachments: AttachedFile[], skillIds: string[], clearDraft = true) => {
    if (!localModelId) return sendMessages(requestMessages, sessionId, requestAttachments, skillIds, clearDraft);
    try {
      const status = await invoke<{ loaded_model_id: string | null; loading_model_id: string | null }>("local_model_status");
      if (status.loaded_model_id === localModelId) return sendMessages(requestMessages, sessionId, requestAttachments, skillIds, clearDraft);
      // Carried through the model-start pause rather than read at send time. The
      // skill was chosen for this message, and it is still that message when the
      // engine finally comes up -- reading a later state here would drop it.
      pendingChatRef.current = { messages: requestMessages, sessionId, attachments: requestAttachments, skillIds };
      setInput("");
      const name = await localModelName(localModelId);
      // A load already in flight is not asked about again: the answer would be
      // the same one the user already gave, and the card is already showing it.
      if (status.loading_model_id === localModelId) {
        showStartingModel(name);
        return true;
      }
      setStartingModel(false);
      onNotifyAction({
        key: MODEL_START_KEY,
        title: "Start local model?",
        message: `${name} is not loaded. Loading it stops any other local model the app is using.`,
        actions: [
          { label: "Not now", onSelect: cancelStartModel },
          { label: "Start model", primary: true, onSelect: () => void confirmStartModel() },
        ],
        onDismiss: cancelStartModel,
      });
      return true;
    } catch (reason) {
      onNotify("error", `Could not check local model status: ${String(reason)}`);
      return false;
    }
  };

  /** The centred row for a load that is underway, with a way out of it. */
  const showStartingModel = (name: string) => {
    setStartingModel(true);
    onNotifyAction({
      key: MODEL_START_KEY,
      tone: "loading",
      title: `Starting ${name}`,
      message: "This can take a minute. Your message will be sent as soon as it answers.",
      actions: [{ label: "Stop loading", onSelect: stopModelStart }],
      onDismiss: stopModelStart,
    });
  };

  const confirmStartModel = async () => {
    if (!localModelId || startingModel || !pendingChatRef.current) return;
    const name = await localModelName(localModelId);
    showStartingModel(name);
    try {
      await invoke("local_model_load", { id: localModelId });
    } catch (reason) {
      // The synchronous failures -- a missing engine, a port already taken, a
      // file that has moved -- are reported by the call itself, so the question
      // is taken down and the draft put back here. An engine that dies later is
      // the `failed` event below, which goes through the same reset.
      setStartingModel(false);
      onClearNotification(MODEL_START_KEY);
      restorePendingChat();
      onNotify("error", String(reason));
    }
  };

  const cancelStartModel = () => {
    setStartingModel(false);
    onClearNotification(MODEL_START_KEY);
    restorePendingChat();
  };

  /** Stops a load the user no longer wants to wait for. */
  const stopModelStart = () => {
    setStartingModel(false);
    onClearNotification(MODEL_START_KEY);
    restorePendingChat();
    // Stopping a load is the same reach as starting one: it frees the process
    // this card began.
    void invoke("local_model_unload").catch(() => undefined);
  };

  // A finished load, or a failed one, must end the question. Both are handled by
  // model id rather than by whether a send is parked, because a load raised in
  // Settings still has to clear this page's card -- and a failure must never
  // leave the card reading "Starting…" with no way out, which is what a stuck
  // `starting` flag used to do.
  useEffect(() => {
    const unlistenPromise = listen<LocalModelEvent>("local-model-event", (event) => {
      const payload = event.payload;
      if (payload.modelId && payload.modelId !== localModelId) return;
      if (payload.kind === "loaded") {
        resumePendingChat();
        // The server that just came up may be running a different context size
        // than the one the ring was told about -- a reload is exactly how a
        // changed setting takes effect, so the figure is read again here.
        if (localModelId) readContextLimit(localModelId);
        return;
      }
      if (payload.kind === "settings") {
        if (localModelId) readContextLimit(localModelId);
        return;
      }
      if (payload.kind === "failed") {
        setStartingModel(false);
        onClearNotification(MODEL_START_KEY);
        if (pendingChatRef.current) {
          restorePendingChat();
          // The corner error is raised by the app shell's own listener; this page
          // only puts the message back where the user left it.
        }
      }
    });
    return () => { unlistenPromise.then((unlisten) => unlisten()); };
  }, [localModelId, readContextLimit, onClearNotification, onMessagesChange]);

  // A status check while a load is in flight, as a backstop for an event that
  // never arrives (a process killed from outside, a webview that missed the
  // emit). It only acts on a settled answer: loaded resumes the send, and
  // neither figure set means the engine is gone -- the exact state that used to
  // leave the prompt spinning forever.
  useEffect(() => {
    if (!startingModel || !localModelId) return;
    let cancelled = false;
    const check = async () => {
      try {
        const status = await invoke<{ loaded_model_id: string | null; loading_model_id: string | null }>("local_model_status");
        if (cancelled) return;
        if (status.loaded_model_id === localModelId) {
          resumePendingChat();
          return;
        }
        if (!status.loading_model_id) {
          setStartingModel(false);
          onClearNotification(MODEL_START_KEY);
          if (pendingChatRef.current) {
            restorePendingChat();
            onNotify("error", "The local model stopped before it finished loading.");
          }
        }
      } catch {
        // A status read that fails is not evidence the load failed; the next
        // tick asks again.
      }
    };
    const timer = window.setInterval(() => { void check(); }, 3000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [startingModel, localModelId, onClearNotification, onNotify]);

  // Names the model before the prompt needs it, so the card does not appear with
  // a generic label while a list is read.
  useEffect(() => {
    if (localModelId) void localModelName(localModelId);
  }, [localModelId]);

  /**
   * Starts a reply for `messageText` on top of `baseMessages`.
   *
   * Split out of `send` so a queued message can be dispatched from the run
   * listener, which holds the conversation it just finished rather than the
   * current component state. `targetSessionId` is the conversation to send to, or
   * `null` to create one -- the listener passes the finished run's session, which
   * may no longer be the one on screen.
   */
  const dispatch = async (
    messageText: string,
    requestAttachments: AttachedFile[],
    baseMessages: ChatMessage[],
    targetSessionId: string | null,
    clearDraft = true,
    hidden = false,
  ) => {
    const nextMessages = [...baseMessages];
    // Files sent with this turn stay on the turn: the transcript draws them,
    // the store writes the payload under each id, and every later request
    // replays them so the model still has the document.
    const messageAttachments = requestAttachments.map((file) => ({
      id: crypto.randomUUID(),
      name: file.name,
      mime_type: file.mime_type,
      data_base64: file.data_base64,
    }));
    nextMessages.push({
      role: "user" as const,
      content: messageText,
      ...(messageAttachments.length > 0 ? { attachments: messageAttachments } : {}),
      // A hidden turn is input the model needs but the user must not read as their
      // own words -- a finished sub-agent's report, whose result is shown on its
      // tool row instead.
      ...(hidden ? { hidden: true } : {}),
    });
    // The mode and access level travel with the creation, so a conversation is
    // never born in Chat and then corrected. With a conversation already open this
    // is a no-op -- `ensureSession` returns the existing id -- and the choice has
    // already been recorded against it by `changeMode`.
    const existing = targetSessionId;
    const sessionId = existing ?? onEnsureSession(nextMessages, { mode, permission });
    sessionIdRef.current = sessionId;
    // A conversation this send created is new to the remembered map, so the pair it
    // was created with is recorded against it here. Without this the restore effect
    // would find nothing for it and fall back to the stored header instead.
    if (!existing) {
      rememberWorkingMode(mode, permission);
      // The composer had no conversation id until this send created one. Hand it
      // over now, already marked restored, so the switch effect that runs when the
      // new id lands does not read "nothing saved for this conversation" and reset
      // the effort to the app-wide default the moment the message was sent.
      const record = { text: clearDraft ? "" : draftRef.current, effort: effortRef.current };
      composerSessionRef.current = sessionId;
      composerRestoredRef.current = sessionId;
      composerCache.set(sessionId, record);
      void invoke("database_set_setting", {
        key: `session.${sessionId}.composer`,
        value: record,
      }).catch(() => undefined);
    }
    onFirstSend();
    // Names the chat from the opening message, in parallel with the reply
    // rather than after it, so the sidebar updates sooner.
    titleSessionRef.current(sessionId, messageText);
    await startOrQueueChat(nextMessages, sessionId, requestAttachments, [], clearDraft);
  };
  dispatchRef.current = dispatch;

  const send = async (override?: string) => {
    // Expanded first, so everything downstream -- the request, the stored message
    // and the title -- carries the path the user pasted rather than the shorthand
    // the field was showing.
    //
    // `override` is for a transcript that is being sent without passing through
    // the field: the draft state has not been updated yet at that moment, so
    // reading it here would send the previous message again.
    const text = expandWorkspacePaths((override ?? input).trim(), trimmedPathsRef.current);
    // Refused while the open conversation's transcript is still loading. Every
    // other check here is about *when* a reply may run; this one is about whether
    // the history is even known yet. Sending from an empty transcript would look
    // like a first message in a long conversation, and nothing on screen would
    // show that it was not.
    if (sessionLoadingRef.current) {
      onNotify("error", "Still loading this conversation. Try again in a moment.");
      return;
    }
    if ((!text && attachments.length === 0) || (!endpointId && !localModelId)) return;
    const requestAttachments = attachments;
    const messageText = text || `Please review the attached ${requestAttachments.length === 1 ? "file" : "files"}.`;
    const activeSession = sessionIdRef.current;
    // A reply is already running in this conversation. The message is queued
    // rather than refused, and `drainQueued` sends it the moment that reply ends
    // -- so a user can keep typing without waiting for the model to stop.
    if (activeSession && sessionRunIdsRef.current.has(activeSession)) {
      queuedMessagesRef.current.push({ sessionId: activeSession, text: messageText, attachments: requestAttachments });
      syncQueued();
      setInput("");
      removeSentAttachments(requestAttachments);
      return;
    }
    await dispatch(messageText, requestAttachments, messages, activeSession);
  };

  const skipReasoning = async () => {
    const sessionId = sessionIdRef.current;
    const runId = (sessionId && sessionRunIdsRef.current.get(sessionId)) || runIdRef.current;
    const run = backgroundRunsRef.current.get(runId);
    if (!run?.localModel || !run.isReasoning || !run.completionId) return;
    run.isReasoning = false;
    try {
      await invoke("ai_skip_local_reasoning", { runId });
    } catch (reason) {
      onNotify("error", String(reason));
    }
  };

  const stop = () => {
    const sessionId = sessionIdRef.current;
    const runId = (sessionId && sessionRunIdsRef.current.get(sessionId)) || runIdRef.current;
    if (!runId) return;
    const run = backgroundRunsRef.current.get(runId);
    backgroundRunsRef.current.delete(runId);
    // Closed here rather than waiting for the `stopped` event, because this
    // handler removes the run immediately and that event is then discarded by
    // the lookup at the top of the listener -- so nothing else would close it.
    // A step left running would keep counting from a timestamp nothing advances.
    if (run) run.activity = closeOpenSteps(run.activity);
    if (sessionId && sessionRunIdsRef.current.get(sessionId) === runId) sessionRunIdsRef.current.delete(sessionId);
    // The run's own conversation, not the one on screen. A reply started in
    // another conversation keeps running while the user reads this one, and
    // clearing the current session's mark left that other row spinning in the
    // sidebar after Cancel.
    if (run) onActivityRef.current(run.sessionId, null);
    else if (sessionId) onActivityRef.current(sessionId, null);
    setPendingApprovals([]);
    setPendingQuestions([]);
    // The stop is the end of the reply, including a wait between attempts. The
    // backend's `stopped` event cannot clear this for a user-pressed stop: this
    // handler has already removed the run, so the listener drops the event at
    // its lookup and the composer would keep counting a retry that is over.
    setRetryWait(null);
    if (sessionId === sessionIdRef.current) {
      runIdRef.current = "";
      setRunning(false);
    }
    // The transcript this stop leaves behind -- and the base any queued message is
    // sent on top of. Text and steps alike: a stopped reply keeps whatever it
    // managed, because the transcript is the record and a cancelled reply that
    // dropped its work misreports what happened, including one stopped while it was
    // still reading files, where the steps *are* everything it did.
    // A channel run owns its transcript on the backend; stopping it only stops
    // drawing here, and the saved stopped turn arrives through `messaging-event`.
    const external = run?.external === true;
    let base: ChatMessage[] = run?.baseMessages ?? messagesRef.current;
    if (run && !external && hasPartialReply(run)) {
      base = [...run.baseMessages, partialReplyMessage(run)];
      persistMessages(run.sessionId, base);
    }
    if (run && run.sessionId === sessionIdRef.current) {
      if (external) {
        clearLiveRunState();
      } else {
        setMessages(base);
        streamTextRef.current = "";
        streamReasoningRef.current = "";
        setStreamText("");
        setStreamReasoning("");
        resetStreamActivity();
        setSearching(false);
      }
      setLivePromptTokens(null);
    }
    // A message queued while this reply ran is sent now, not left waiting for the
    // `stopped` event: this handler removes the run before that event arrives, so
    // the listener's run lookup discards it and the queue would otherwise sit until
    // some later reply happened to end. A channel run's queue is left alone --
    // the next turn from the app is a message, not a continuation of that run.
    if (run && !external) drainQueued(run.sessionId, base);
    void invoke("ai_cancel_chat", { runId });
  };

  const retry = (assistantIndex: number) => {
    const sessionId = sessionIdRef.current;
    if (!sessionId || sessionRunIdsRef.current.has(sessionId)) return;
    const conversation = messages.slice(0, assistantIndex);
    if (!conversation.some((message) => message.role === "user")) return;
    // The reply about to be replaced becomes a page of its own. Without this a
    // retry was a deletion: the answer was gone the moment the new one started,
    // and there was no way back to compare the two.
    const replaced = messages[assistantIndex];
    if (replaced) {
      // The only place a page is ever created, and the only place a slot is
      // marked for adoption: the fresh reply this retry produces becomes the
      // newest page when it lands.
      retryingSlotsRef.current.add(assistantIndex);
      setVariantSets((previous) => {
        const set = previous[assistantIndex];
        if (set?.items.includes(replaced)) return previous;
        const items = set ? [...set.items, replaced] : [replaced];
        return { ...previous, [assistantIndex]: { items, active: items.length - 1 } };
      });
    }
    // Whatever the previous attempt counted down belongs to the reply being
    // replaced, not to this one.
    setRetryWait(null);
    sessionIdRef.current = sessionId;
    onFirstSend();
    void startOrQueueChat(conversation, sessionId, [], []);
  };

  /** Shows one of a retried turn's replies, leaving the run itself alone. */
  const chooseVariant = (index: number, slot: number) => {
    const set = variantSets[index];
    if (!set || slot < 0 || slot >= set.items.length || slot === set.active) return;
    setVariantSets((previous) => ({ ...previous, [index]: { ...previous[index], active: slot } }));
    setMessages((previous) => {
      const next = [...previous];
      next[index] = set.items[slot];
      return next;
    });
  };

  const copyMessage = async (content: string, index: number) => {
    try {
      await navigator.clipboard.writeText(content);
      setCopiedIndex(index);
      window.setTimeout(() => setCopiedIndex((current) => current === index ? null : current), 1600);
    } catch {
      onNotify("error", "Could not copy this response.");
    }
  };

  // Read-aloud. The voice is asked for once, when the page mounts; a missing one
  // disables the button instead of failing on the press. A failure here is the
  // synthesis, not the player -- the reason piper gave is what is worth showing.
  const speech = useSpeech((message) => onNotify("error", message));

  /**
   * Reads a reply that just finished, when auto-speak asks for it.
   *
   * The settings are read per reply rather than held: the toggle lives behind
   * Settings, and a record read over one finished reply is exact in a way a
   * mount-time copy never is. `only_loaded` is the cold-start rule: a voice
   * whose engine is down waits, rather than spinning weights up in the reader's
   * back -- unless the switch says it may.
   */
  const autoSpeakReply = async (text: string, key: string) => {
    if (!text.trim()) return;
    const tts = await invoke<TtsSettings>("tts_settings").catch(() => null);
    if (!tts?.autoSpeak) return;
    if (tts.autoSpeakOnlyLoaded) {
      const warm = await invoke<boolean>("tts_voice_warm").catch(() => false);
      if (!warm) return;
    }
    speech.toggle(key, text);
  };
  autoSpeakReplyRef.current = autoSpeakReply;

  /**
   * Esc ends the voice, wherever the reader is.
   *
   * A long reply scrolls its own Read/Stop button out of view, and the automatic
   * read has no button of its own at all -- this is the one way to silence it
   * from anywhere in the conversation.
   */
  const stopSpeech = speech.stop;
  useEffect(() => {
    if (!speech.speaking) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") stopSpeech();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [speech.speaking, stopSpeech]);

  // Dictation appends rather than replaces: a dictated sentence is usually the
  // start of a message the user was already typing.
  const dictation = useDictation(
    (text) => setInput((current) => (current.trim() ? `${current.trim()} ${text}` : text)),
    (message) => onNotify("error", message),
    // Send-on-transcribe: the words go straight out as the message, and the
    // draft is cleared because it was never filled with them.
    (text) => {
      setInput("");
      void send(text);
    },
  );

  // A wake word presses the microphone, because that is what saying it meant:
  // "listen to the next thing I say". The whole conversation is subscribed once
  // -- the ref is how a listener that outlives many renders sees the current
  // state -- and a detection while a recording is already running is ignored,
  // so the phrase can never stop a sentence the user is in the middle of.
  const startDictation = dictation.start;
  const startDictationRef = useRef(startDictation);
  startDictationRef.current = startDictation;

  // Push to talk: the same press as the microphone button, but from anywhere --
  // the OS owns the key, so this works with the window behind another program.
  // A toggle rather than a start, because the shortcut has to end a recording it
  // began; the button already works that way and the two must agree.
  const toggleDictation = dictation.toggle;
  const toggleDictationRef = useRef(toggleDictation);
  toggleDictationRef.current = toggleDictation;
  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    void listen("keybind-push-to-talk", () => {
      if (!live) return;
      toggleDictationRef.current();
    }).then((unlisten) => {
      if (live) stop = unlisten;
      else unlisten();
    });
    return () => {
      live = false;
      stop?.();
    };
  }, []);
  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    void listen("wake-detected", () => {
      if (!live) return;
      startDictationRef.current();
      inputRef.current?.focus();
    }).then((unlisten) => {
      if (live) stop = unlisten;
      else unlisten();
    });
    return () => {
      live = false;
      stop?.();
    };
  }, []);

  // Selection inside a reply: only show the bar when the highlight is real,
  // and ignore selections the user made in the composer or their own message.
  const handleThreadSelection = (event: React.MouseEvent) => {
    const active = document.activeElement;
    if (active === inputRef.current || (active instanceof HTMLElement && active.closest("form"))) return;
    const node = event.target as HTMLElement;
    if (!node.closest(".markdown-content")) return;
    const picked = window.getSelection();
    const text = picked?.toString().trim() ?? "";
    if (!picked || picked.rangeCount === 0 || text.length === 0) {
      setSelection(null);
      return;
    }
    const rect = picked.getRangeAt(0).getBoundingClientRect();
    // A collapsed or offscreen rect means the highlight is stale.
    if (rect.width === 0 && rect.height === 0) {
      setSelection(null);
      return;
    }
    setSelection({ text, top: rect.top, left: rect.left + rect.width / 2 });
  };

  const clearSelection = () => {
    setSelection(null);
    window.getSelection()?.removeAllRanges();
  };

  // The bar follows a highlight, so it has to disappear when the highlight does --
  // which includes a plain click anywhere else on screen. A click outside the
  // reply does not run `handleThreadSelection` at all, so without this the only
  // way to dismiss it was clicking back inside the text, which is not what
  // dismissing a floating bar means to anyone.
  useEffect(() => {
    if (!selection) return;
    const dismiss = (event: MouseEvent) => {
      // The bar itself counts as inside, or pressing its own buttons would
      // dismiss it before the click landed on them.
      const target = event.target as Node;
      if (target instanceof Element && target.closest("[data-selection-bar]")) return;
      clearSelection();
    };
    // `pointerdown` rather than `click`: it fires before the browser collapses
    // the selection, so the bar is gone by the time the mouse is up. Waiting for
    // `click` left it visible for the gap between the two.
    document.addEventListener("pointerdown", dismiss);
    // Scrolling detaches the bar from the text it was anchored to, because its
    // position is a viewport coordinate captured at selection time. Leaving it
    // floating over unrelated text reads as a bug, so it goes with the scroll.
    threadRef.current?.addEventListener("scroll", clearSelection);
    return () => {
      document.removeEventListener("pointerdown", dismiss);
      threadRef.current?.removeEventListener("scroll", clearSelection);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selection]);

  // Builds a draft around the highlight and drops it in the composer for review.
  // Nothing is sent automatically, so the user can edit, send, or clear it.
  const draftFromSelection = (action: SelectionAction) => {
    if (!selection) return;
    const quoted = selection.text.length > 1200 ? `${selection.text.slice(0, 1200)}…` : selection.text;
    const lead = action === "explain" ? "Explain this in detail:" : "Summarize this in a few sentences:";
    setInput(`${lead}\n\n> ${quoted.replace(/\n/g, "\n> ")}\n\n`);
    setSelection(null);
    inputRef.current?.focus();
    // Put the caret after the draft rather than at the start.
    requestAnimationFrame(() => {
      const field = inputRef.current;
      if (!field) return;
      field.setSelectionRange(field.value.length, field.value.length);
    });
  };

  // The slash menu's state, derived from the draft so there is no second source
  // of truth: a bare `/word` that names no command yet opens the menu, and a
  // draft that *is* a command closes it and is drawn as a link instead.
  const slashTyped = slashQuery(input);
  // A draft that *is* a finished command keeps the menu open while the field still has
  // focus: `/compact` is a valid name the moment it is typed, and closing the list there
  // left the user pressing Enter on a suggestion they could no longer see. The link styling
  // still says it is a command rather than prose, and Enter picks the highlighted row --
  // which, for an exact draft, is the only row it can be.
  const slashExact = exactCommand(input);
  const slashMatches = slashTyped !== null ? matchCommands(slashTyped) : [];
  const slashActive = slashMatches.length > 0 ? Math.min(slashIndex, slashMatches.length - 1) : 0;

  /**
   * Compacts the conversation on screen, on the user's word.
   *
   * The backend writes the trimmed transcript and hands back the rows to draw, which is why
   * this is not a UI-only action: what the user is looking at and what the model will be
   * sent are the same rows afterwards. An empty array is "nothing to elide", which is a
   * success -- the conversation was already compact -- rather than a failure to report.
   */
  const compactSession = async () => {
    const sessionId = sessionIdRef.current;
    if (!sessionId) {
      onNotify("error", "Open a conversation before compacting it.");
      return;
    }
    if (sessionLoadingRef.current) {
      onNotify("error", "Still loading this conversation. Try again in a moment.");
      return;
    }
    try {
      const next = await invoke<ChatMessage[]>("ai_compact_session", { sessionId });
      if (next.length > 0) {
        // The ref is what the next send reads, so it is replaced with the same rows the
        // transcript now shows -- a queued message must not carry the pre-compaction
        // transcript back to the provider.
        messagesRef.current = next;
        setMessages(next);
        persistMessages(sessionId, next);
        autoFollowRef.current = true;
        onNotify("success", "Conversation compacted");
      } else {
        onNotify("success", "Nothing to compact in this conversation");
      }
    } catch (reason) {
      onNotify("error", `Could not compact: ${String(reason)}`);
    }
  };

  /** Runs a command and clears the draft, because a command is not a message. */
  const runSlashCommand = (command: SlashCommand) => {
    if (command.disabled) return;
    setInput("");
    setSlashIndex(0);
    inputRef.current?.focus();
    // Keyed by name rather than by a callback on the command: the registry stays pure data,
    // and the one component that owns the state a command touches switches on it.
    if (command.name === "compact") void compactSession();
  };

  const handleSubmit = (event: React.FormEvent) => {
    event.preventDefault();
    // A draft that is exactly a command runs it rather than sending the text.
    if (slashExact) {
      runSlashCommand(slashExact);
      return;
    }
    void send();
  };

  // Grows the composer to fit the draft, capped by the field's max-height, and
  // collapses back to one row when it empties.
  const resizeComposer = () => {
    const field = inputRef.current;
    if (!field) return;
    field.style.height = "auto";
    field.style.height = `${field.scrollHeight}px`;
  };

  // Covers drafts that do not come from typing, such as one built from a
  // highlighted passage, and resets the height after a send clears the field.
  useEffect(resizeComposer, [input]);

  // A pasted path is shown short so it does not take over the field, but the
  // message must still carry the full one. The mapping lives only as long as the
  // draft that produced it: an empty field forgets it, so a token typed later by
  // hand is never quietly expanded into a path nobody pasted.
  useEffect(() => {
    if (input.length === 0) trimmedPathsRef.current.clear();
  }, [input]);

  /**
   * Shortens every workspace path in a paste, in place.
   *
   * Handled on paste rather than on change because a path is long, arrives whole,
   * and rewriting the field while someone types into it would move their caret
   * for reasons they cannot see.
   */
  const handlePaste = (event: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const pasted = event.clipboardData.getData("text");
    if (!workspaceRoot || pasted.length === 0) return;
    const shortened = trimWorkspacePaths(pasted, workspaceRoot);
    if (shortened.text === pasted) return;

    event.preventDefault();
    for (const [relative, absolute] of shortened.trimmed) {
      trimmedPathsRef.current.set(relative, absolute);
    }

    const field = inputRef.current;
    const start = field?.selectionStart ?? input.length;
    const end = field?.selectionEnd ?? input.length;
    setInput(input.slice(0, start) + shortened.text + input.slice(end));
    // React has not painted the new value yet, so the caret is placed on the next
    // frame -- after the field holds the text it is being positioned in.
    requestAnimationFrame(() => {
      const caret = start + shortened.text.length;
      field?.setSelectionRange(caret, caret);
    });
  };

  /**
   * Attaches files pasted onto the page.
   *
   * A pasted screenshot or a file copied in Explorer carries no text, so the
   * composer's own paste handler (which shortens workspace paths) has nothing to
   * do with it. Handled on the page rather than the field because a screenshot is
   * often pasted while the transcript, not the composer, has focus -- and the
   * event bubbles here from the field as well, so there is one door either way.
   */
  const handleFilePaste = (event: React.ClipboardEvent<HTMLElement>) => {
    const files = clipboardFiles(event.clipboardData);
    if (files.length === 0) return;
    event.preventDefault();
    void addBrowserFiles(files);
  };

  return (
    <main
      className="relative flex min-h-0 flex-1 flex-col"
      onPaste={handleFilePaste}
      onDragEnter={(event) => { if (event.dataTransfer.types.includes("Files")) { event.preventDefault(); setDraggingFiles(true); } }}
      onDragOver={(event) => { if (event.dataTransfer.types.includes("Files")) { event.preventDefault(); event.dataTransfer.dropEffect = "copy"; setDraggingFiles(true); } }}
      onDragLeave={(event) => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDraggingFiles(false); }}
      onDrop={(event) => {
        if (event.dataTransfer.types.includes("Files")) {
          event.preventDefault();
          void addBrowserFiles(Array.from(event.dataTransfer.files));
          setDraggingFiles(false);
        }
      }}
    >
      {draggingFiles && <div aria-hidden="true" className="pointer-events-none absolute inset-3 z-30 grid place-items-center rounded-xl border-2 border-dashed border-[var(--accent)] bg-[color-mix(in_srgb,var(--accent)_8%,var(--page))] text-sm font-medium text-[var(--text)]">Drop files to attach</div>}
      {/* `data-find-scope` is what makes this transcript searchable by the app's
          own find bar (`features/find/`). The scope is chosen rather than the whole
          page on purpose: a search that also matched the sidebar and the composer
          would dim the chrome the reader navigates by. */}
      <div
        ref={threadRef}
        onScroll={handleThreadScroll}
        onMouseUp={handleThreadSelection}
        data-find-scope=""
        data-find-label="conversation"
        className="flex min-h-0 flex-1 flex-col overflow-y-auto overscroll-contain px-5 py-8 sm:px-8"
      >
        {messages.length === 0 && !streamText ? (
          <Welcome hasModel={Boolean(endpointId || localModelId)} mode={mode} userName={userName} />
        ) : (
          <div className="mx-auto flex w-full max-w-3xl flex-col gap-7 py-3">
            {/* User and assistant only. A web search used to be stored as its own `tool`
                      message, which drew a card floating above the reply and
                      outside the activity panel that holds every other tool;
                      searches are now step data inside that panel. A conversation
                      saved before that change still holds one, and it is filtered
                      out rather than drawn — an old card in a new layout is worse
                      than no card, and the search is still recorded in the reply's
                      own activity steps. */}
            {messages.map((message, index) => {
              if (message.role !== "user" && message.role !== "assistant") return null;
              // The transcript's own index, not the position in a filtered list:
              // a retry pages by slot, and an old `tool` row must not shift what
              // "the reply at this turn" means. The message key is the reply's
              // Read control, so an index that disagreed with the stored one
              // also lost Stop on a reply that was being read.
              return message.hidden ? (
                // A background sub-agent's report. Drawn as a centred notice, not a
                // message from either side: the report itself lives on the `sub_agent`
                // tool row inside the reply that spawned it, and this only marks that
                // the run has reported back and the model has been told.
                //
                // The notice is a door when the run can be named: clicking it opens
                // that agent in the Sub agents panel. It stays a plain marker for a
                // transcript whose row predates the id being carried.
                (() => {
                  const agentId = onOpenSubAgent ? noticeAgentIds[index] : null;
                  const body = (
                    <>
                      <span className="h-px flex-1 bg-[var(--line)]" />
                      <span className="shrink-0">{message.content.split("\n")[0]}</span>
                      <span className="h-px flex-1 bg-[var(--line)]" />
                    </>
                  );
                  return agentId ? (
                    <button
                      key={`${index}-notice`}
                      type="button"
                      onClick={() => onOpenSubAgent?.(agentId)}
                      title="Open this sub agent"
                      className="my-2 flex w-full items-center gap-3 rounded px-1 text-[11px] text-[var(--quiet)] transition-colors hover:text-[var(--accent)] focus-visible:outline-2 focus-visible:outline-[var(--accent)]"
                    >
                      {body}
                    </button>
                  ) : (
                    <div key={`${index}-notice`} className="my-2 flex items-center gap-3 px-1 text-[11px] text-[var(--quiet)]">
                      {body}
                    </div>
                  );
                })()
              ) : (
              <article
                key={`${index}-${message.role}`}
                title={message.forgotten ? "Forgotten from context: kept in the transcript, no longer sent to the model." : undefined}
                className={`flex ${message.role === "user" ? "justify-end" : "justify-start"} ${message.forgotten ? "opacity-40" : ""}`}
              >
                <div className={`group min-w-0 max-w-[85%] break-words text-[14px] leading-7 sm:max-w-[78%] ${message.role === "user" ? "whitespace-pre-wrap rounded-2xl rounded-br-md bg-[var(--raised)] px-4 py-3 text-[var(--text)]" : "py-1 text-[var(--text)]"}`}>
                  {message.role === "assistant" ? <>
                    {/* The panel supersedes the old inline reasoning block. A thought
                        that ran before a tool call and one that ran after it are
                        separate steps, which a single pre-rendered `reasoning`
                        string cannot express — it has no way to say where the
                        thinking was interrupted. */}
                    <ActivityPanel steps={message.activity ?? NO_STEPS} live={false} renderMarkdown={renderMarkdown} totalSeconds={message.metrics?.elapsed_seconds} onOpenSubAgent={onOpenSubAgent} />
                    <div className="markdown-content">{renderMarkdown(message.content)}</div>
                    {/* After the text, not above it and not inside the panel. The
                        panel is what the agent did, in order; this is what it added
                        up to, which is a fact about the reply rather than a step
                        in it. Above the answer it competed with the answer, and
                        inside the panel you had to open it to learn anything was
                        written at all. */}
                    <FileChanges steps={message.activity ?? NO_STEPS} live={false} onOpenFile={onOpenFile} />
                    {/* A document the reply produced gets its own card, because a
                        `.docx`/`.xlsx`/`.pdf` has no line diff for the row above
                        to report. Each card opens the file in the panel. */}
                    <DocumentCards steps={message.activity ?? NO_STEPS} onOpenFile={onOpenFile} />
                    {/* Metadata and actions stay hidden until the message is hovered. `group-focus-within` keeps
                        them reachable for keyboard users, and the `min-h-8` row reserves the space up front so
                        revealing the bar never reflows the message text. */}
                    <div className={`mt-2 flex min-h-8 flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-[var(--quiet)] transition-opacity ${speech.speaking === `assistant-${index}` ? "opacity-100" : "opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"}`}>
                      {showMetrics && message.metrics && (() => {
                        // "Context" is the conversation when this reply *started*
                        // -- the same figure the Context chart plots, so the two
                        // read alike. The spend (every tool round re-sends the
                        // whole conversation) is a different number and is shown
                        // beside it, labelled, instead of being passed off as the
                        // prompt: otherwise a tool-heavy reply reports more than
                        // the window and the next reply appears to shrink.
                        const context = message.metrics.context_tokens ?? message.metrics.prompt_tokens;
                        const completion = message.metrics.completion_tokens;
                        const spent = message.metrics.used_prompt_tokens;
                        const requests = message.metrics.requests;
                        const spend = spent != null && spent !== context
                          ? ` · ${spent.toLocaleString()} used${requests && requests > 1 ? ` over ${requests} requests` : ""}`
                          : "";
                        return <span title={message.metrics.generation_rate_estimated ? "Generation rate estimated from response length" : "Generation rate reported by the local model server"}>{context != null ? `${context.toLocaleString()} context · ` : ""}{completion != null ? `${completion.toLocaleString()} completion · ` : ""}Prompt {message.metrics.prompt_seconds.toFixed(1)}s · Generation {message.metrics.generation_seconds.toFixed(1)}s · {message.metrics.generation_rate_estimated ? "~" : ""}{message.metrics.tokens_per_second.toFixed(1)} tok/s{message.metrics.prompt_eval_tokens_per_second != null ? ` · PP ${message.metrics.prompt_eval_tokens_per_second.toFixed(1)} tok/s` : ""}{spend}</span>;
                      })()}
                      <div className="flex items-center gap-1">
                        <button type="button" onClick={() => void copyMessage(message.content, index)} className="inline-flex min-h-8 items-center gap-1 rounded px-1.5 hover:bg-[var(--raised)] hover:text-[var(--text)]" aria-label={copiedIndex === index ? "Copied response" : "Copy response"} title={copiedIndex === index ? "Copied" : "Copy response"}>{copiedIndex === index ? <Check size={13} /> : <Clipboard size={13} />}<span>{copiedIndex === index ? "Copied" : "Copy"}</span></button>
                        {/* Beside Copy because it acts on the same thing: the text of
                            this reply. Disabled while there is no voice rather than
                            hidden, so the row does not change width once it is found. */}
                        <SpeechButton
                          active={speech.speaking === `assistant-${index}`}
                          phase={speech.speaking === `assistant-${index}` ? speech.phase : null}
                          disabled={!speech.voice?.available || !message.content.trim()}
                          disabledReason={speech.voice?.reason}
                          onPress={() => speech.toggle(`assistant-${index}`, message.content)}
                        />
                        {variantSets[index] && variantSets[index].items.length > 1 && (
                          // Pages, so the reply a retry replaced is still an answer
                          // the reader can compare against rather than a loss.
                          <div className="flex items-center gap-0.5 tabular-nums">
                            <button
                              type="button"
                              onClick={() => chooseVariant(index, variantSets[index].active - 1)}
                              disabled={variantSets[index].active === 0}
                              aria-label="Previous reply"
                              title="Previous reply"
                              className="inline-flex min-h-8 items-center rounded px-1 hover:bg-[var(--raised)] hover:text-[var(--text)] disabled:opacity-40"
                            >
                              <ChevronLeft size={13} />
                            </button>
                            <span>
                              {variantSets[index].active + 1}/{variantSets[index].items.length}
                            </span>
                            <button
                              type="button"
                              onClick={() => chooseVariant(index, variantSets[index].active + 1)}
                              disabled={variantSets[index].active === variantSets[index].items.length - 1}
                              aria-label="Next reply"
                              title="Next reply"
                              className="inline-flex min-h-8 items-center rounded px-1 hover:bg-[var(--raised)] hover:text-[var(--text)] disabled:opacity-40"
                            >
                              <ChevronRight size={13} />
                            </button>
                          </div>
                        )}
                        <button type="button" onClick={() => retry(index)} disabled={running} className="inline-flex min-h-8 items-center gap-1 rounded px-1.5 hover:bg-[var(--raised)] hover:text-[var(--text)] disabled:opacity-40" aria-label="Retry response" title="Retry response"><RotateCcw size={13} /><span>Retry</span></button>
                      </div>
                    </div>
                  {/* One branch of one chain, so a user message cannot be drawn
                      twice: an earlier version rendered `UserText` here *and*
                      fell through to this branch, which repeated the question.
                      The user's own text goes through `userTextOnly` because a
                      stored message carries the skills applied to it, which the
                      model needs and the reader does not. */}
                  </> : (
                    <div className="flex flex-col gap-2">
                      {message.attachments && message.attachments.length > 0 && (
                        <MessageAttachments attachments={message.attachments} />
                      )}
                      {userTextOnly(message.content) && (
                        <PathText text={userTextOnly(message.content)} root={workspaceRoot} />
                      )}
                    </div>
                  )}
                </div>
              </article>
              );
            })}
            {(streamText || streamActivity.length > 0) && <article className="flex justify-start"><div className="min-w-0 max-w-[78%] break-words py-1 text-[14px] leading-7">
              <ActivityPanel steps={streamActivity} live={running} renderMarkdown={renderMarkdown} startedAt={liveStartedAtRef.current} onOpenSubAgent={onOpenSubAgent} />
              {streamText && <div className="markdown-content">{renderMarkdown(streamText)}</div>}
              {/* Live as well as stored: the files a run has already written are
                  the interesting part of a run in progress, and waiting for it to
                  finish to find out means scrolling back up the transcript. The
                  counts move as more writes land. */}
              <FileChanges steps={streamActivity} live={running} onOpenFile={onOpenFile} />
            </div></article>}
            {running && !streamText && streamActivity.length === 0 && <div role="status" className="flex items-center gap-3 text-sm text-[var(--muted)]"><LoaderCircle size={16} className="animate-spin text-[var(--accent)]" />{searching ? "Searching the web" : "Thinking"}</div>}
          </div>
        )}
      </div>

      {selection && <SelectionActions
        text={selection.text}
        top={selection.top}
        left={selection.left}
        onCopy={() => { void navigator.clipboard.writeText(selection.text).then(clearSelection, () => onNotify("error", "Could not copy the selection.")); }}
        onAction={draftFromSelection}
        // Opens the highlighted address in the panel browser -- the same path a
        // link in an answer takes -- then drops the bar and the highlight, as
        // Copy does once its selection has been dealt with.
        onOpenUrl={(url) => { onOpenUrl(url); clearSelection(); }}
        onDismiss={clearSelection}
      />}

      <div className="px-5 pb-2 sm:px-8 sm:pb-2">
        <style>{MARKDOWN_STYLES}</style>
        <form onSubmit={handleSubmit} className="mx-auto w-full max-w-3xl">
          {/* The prompt sits above the composer rather than inside it. Inside, it
              read as another attachment on a draft the user is still editing; above,
              it is plainly a question about the run, and the composer stays
              exactly as it was. The gap is one `mb` because it belongs to the
              transcript above, not to the control below. */}
          {todoList
            && todoList.sessionId === (session?.id ?? null)
            && todoList.items.length > 0
            // A finished checklist has nothing left to say. It is hidden rather
            // than cleared: the list is still the agent's record for this turn,
            // and a later `todo` call that adds a step brings the strip back.
            && todoList.items.some((item) => item.status !== "completed") && (
            <TodoStrip items={todoList.items} onDelete={removeTodoItem} />
          )}
          {visibleApprovals.length > 0 && (
            <div className="mb-2">
              <ToolApproval
                request={visibleApprovals[0]}
                onAnswer={(approvalId, allow, remember) => answerApproval(approvalId, allow, remember)}
                onCancel={() => dismissApproval(visibleApprovals[0].approvalId)}
              />
            </div>
          )}
          {/* A question the agent is waiting on, in the same place as an approval
              for the same reason: the run is parked until it is answered. */}
          {visibleQuestions.length > 0 && (
            <div className="mb-2">
              <ToolQuestion
                request={visibleQuestions[0]}
                onAnswer={(questionId, answer) => {
                  void invoke("ai_answer_question", { questionId, answer }).catch(() => {
                    // The run was already stopped, so there was nothing to answer.
                  });
                  setPendingQuestions((current) => current.filter((entry) => entry.questionId !== questionId));
                }}
              />
            </div>
          )}
          {/* The voice is not tied to the message it came from: an automatic
              read starts with no press, and a stopped read must be stoppable
              without finding the reply it belongs to. This is the one control
              that is always in reach, and Esc does the same thing. */}
          {speech.speaking && (
            <div className="mb-2 flex justify-center">
              <button
                type="button"
                onClick={speech.stop}
                aria-label="Stop reading aloud"
                title="Stop reading aloud (Esc)"
                className="inline-flex min-h-8 items-center gap-2 rounded-full border border-[var(--line)] bg-[var(--panel)] px-3 text-[11px] text-[var(--muted)] transition-colors hover:border-[var(--line-strong)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                {speech.phase === "playing" ? (
                  <span className="pz-eq inline-flex h-3 items-end gap-[2px]" aria-hidden="true">
                    <span className="h-1.5 w-[2px] rounded-sm bg-current" />
                    <span className="h-3 w-[2px] rounded-sm bg-current" />
                    <span className="h-2 w-[2px] rounded-sm bg-current" />
                  </span>
                ) : (
                  <LoaderCircle size={12} className="animate-spin" />
                )}
                {speech.phase === "playing" ? "Reading aloud" : "Preparing voice"} · Stop
              </button>
            </div>
          )}
          {/* The composer is a two-row card: the draft on top, controls on the
              bottom line. Radius is deliberately tighter than the message bubbles
              so the input reads as a control surface rather than a chat bubble. */}
          <div className="relative rounded-lg border border-[var(--line)] bg-[var(--panel)] px-2 py-1.5 shadow-[0_8px_24px_-14px_rgba(0,0,0,0.5)] transition-colors focus-within:border-[color-mix(in_srgb,var(--accent)_30%,var(--line))]">
            {slashMatches.length > 0 && (
              <SlashMenu commands={slashMatches} activeIndex={slashActive} onChoose={runSlashCommand} />
            )}
            {retryWait && (
              <div role="status" className="px-2.5 pt-2 text-[11px] text-[var(--muted)]">
                Retrying{retryWait.seconds > 0 ? ` in ${retryWait.seconds}s` : "…"} (attempt {retryWait.attempt} of {retryWait.total})
              </div>
            )}
            {queuedMessages.some((item) => item.sessionId === activeSessionId) && (
              <div className="space-y-1 px-2 pt-2">
                {queuedMessages.map((item, index) => item.sessionId === activeSessionId && (
                  <div key={index} className="flex items-center gap-2 rounded-md border border-[var(--line)] bg-[var(--rail)] px-2 py-1 text-[11px] text-[var(--quiet)]">
                    <span className="shrink-0 uppercase tracking-wide">Queued</span>
                    <span className="min-w-0 flex-1 truncate" title={item.text}>{item.text || "Attachment"}</span>
                    <button type="button" onClick={() => cancelQueued(index)} aria-label="Cancel queued message" className="grid size-5 shrink-0 place-items-center rounded text-[var(--quiet)] hover:bg-[var(--raised)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-[var(--accent)]"><X size={12} /></button>
                  </div>
                ))}
              </div>
            )}
            {attachments.length > 0 && <div className="flex flex-wrap gap-2 px-2 pt-2">
              {attachments.map((file) => <span key={file.path} title={file.path} className="inline-flex max-w-56 items-center gap-1.5 rounded-md border border-[var(--line)] bg-[var(--rail)] py-1 pl-2 pr-1.5 text-xs text-[var(--muted)]"><Paperclip size={12} className="shrink-0" /><span className="truncate">{file.name}</span><button type="button" onClick={() => removeAttachment(file.path)} aria-label={`Remove ${file.name}`} className="grid size-6 shrink-0 place-items-center rounded text-[var(--quiet)] hover:bg-[var(--raised)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-[var(--accent)]"><X size={13} /></button></span>)}
            </div>}
            <div className="flex items-start gap-1">
            {/* Attachments are the only composer control now: the `+` menu and its
                skills / web-search rows are gone, so this opens the file dialog
                directly. Web search is the Agent run's own, not a switch here. */}
            <button type="button" onClick={() => void chooseFiles()} aria-label="Attach files" title="Attach files" className="mt-1.5 grid size-8 shrink-0 place-items-center rounded-md text-[var(--muted)] transition-colors hover:bg-[var(--raised)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"><Paperclip size={18} /></button>
            <textarea
              ref={inputRef}
              aria-label="Message"
              rows={1}
              value={input}
              onChange={(event) => setInput(event.target.value)}
              onPaste={handlePaste}
              onInput={resizeComposer}
              onKeyDown={(event) => {
                // While the menu is open it owns Enter and the arrow keys; a
                // finished command owns Enter too, running instead of sending.
                if (slashMatches.length > 0) {
                  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                    event.preventDefault();
                    const step = event.key === "ArrowDown" ? 1 : -1;
                    setSlashIndex((current) => {
                      const next = current + step;
                      if (next < 0) return slashMatches.length - 1;
                      if (next >= slashMatches.length) return 0;
                      return next;
                    });
                    return;
                  }
                  if (event.key === "Escape") {
                    event.preventDefault();
                    setInput("");
                    return;
                  }
                  if (event.key === "Enter" && !event.shiftKey) {
                    event.preventDefault();
                    runSlashCommand(slashMatches[slashActive]);
                    return;
                  }
                }
                if (event.key !== "Enter") return;
                if (slashExact) {
                  event.preventDefault();
                  runSlashCommand(slashExact);
                  return;
                }
                // Whichever key is not bound to sending keeps its normal meaning, so
                // Ctrl + Enter still inserts a newline when plain Enter sends.
                const sends = sendKey === "Enter" ? !event.shiftKey : event.ctrlKey || event.metaKey;
                if (!sends) return;
                event.preventDefault();
                void send();
              }}
              placeholder={sessionLoading ? "Loading conversation…" : endpointId || localModelId ? "Write a message…" : "Choose a model to begin"}
              disabled={sessionLoading || (!endpointId && !localModelId)}
              // Grows with the draft up to five rows, then scrolls. A draft that
              // is exactly a command is drawn as a link -- the accent and the
              // underline are what say "this is a control, not a message".
              className={`max-h-[9.5rem] min-h-11 min-w-0 flex-1 resize-none overflow-y-auto bg-transparent px-1.5 py-2.5 text-[15px] leading-6 outline-none placeholder:text-[var(--quiet)] disabled:cursor-not-allowed ${
                slashExact ? "text-[var(--accent)] underline underline-offset-4" : "text-[var(--text)]"
              }`}
            />
            {running && localModelId && !localModelId.startsWith("strata:") && backgroundRunsRef.current.get(runIdRef.current)?.isReasoning && <button type="button" onClick={() => void skipReasoning()} className="mt-0.5 inline-flex h-9 shrink-0 items-center gap-1.5 rounded-full bg-[var(--raised)] px-3 text-xs text-[var(--text)] transition-colors hover:bg-[color-mix(in_srgb,var(--accent)_20%,var(--raised))] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]" aria-label="Skip reasoning" title="End reasoning and continue the answer"><SkipForward size={14} />Skip reasoning</button>}
            {running && <button type="button" onClick={stop} className="mt-0.5 grid size-9 shrink-0 place-items-center rounded-full bg-[var(--raised)] text-[var(--text)] transition-colors hover:bg-[color-mix(in_srgb,var(--accent)_20%,var(--raised))] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]" aria-label="Stop generating" title="Stop generating"><Square size={14} fill="currentColor" /></button>}
            {/* Push to talk. The device is open only between the two presses, so the
                button's state is the whole truth about whether anything records.
                Dictation is in development on Linux, so the control is not offered. */}
            {!slashExact && !IS_LINUX && (
              <button
                type="button"
                onClick={dictation.toggle}
                disabled={sessionLoading}
                aria-label={dictation.state === "recording" ? "Stop dictating" : "Dictate a message"}
                aria-pressed={dictation.state === "recording"}
                title={
                  dictation.state === "recording"
                    ? "Stop and transcribe"
                    : dictation.state === "transcribing"
                      ? "Transcribing…"
                      : "Dictate a message"
                }
                className={`mt-0.5 grid size-9 shrink-0 place-items-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)] disabled:opacity-35 ${
                  dictation.state === "recording"
                    ? "bg-[var(--accent)] text-[var(--accent-ink)]"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                {dictation.state === "transcribing" ? (
                  <LoaderCircle size={15} className="animate-spin" />
                ) : dictation.state === "recording" ? (
                  <Square size={12} fill="currentColor" />
                ) : (
                  <Mic size={15} />
                )}
              </button>
            )}
            {/* While a reply runs the send button queues rather than disappearing, so
                a message typed mid-reply is neither lost nor blocked on the model
                stopping. A plain click or Enter adds it to the queue. */}
            {!slashExact && (running ? input.trim().length > 0 : input.trim().length > 0 || attachments.length > 0) && <button type="submit" disabled={sessionLoading || (!endpointId && !localModelId)} className="mt-0.5 grid size-9 shrink-0 place-items-center rounded-full bg-[var(--text)] text-[var(--page)] transition-colors hover:bg-[var(--accent)] hover:text-[var(--accent-ink)] disabled:cursor-not-allowed disabled:opacity-35 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]" aria-label={running ? "Queue message" : "Send message"} title={running ? "Queue message" : "Send message"}><ArrowUp size={18} strokeWidth={2.5} /></button>}
            </div>
          </div>
          <div className="flex min-h-8 items-center justify-between gap-2 px-1">
            <ModeSelector
              mode={mode}
              permission={permission}
              canUseTools={canUseTools}
              onModeChange={changeMode}
              onPermissionChange={changePermission}
            />
            <div className="flex min-h-8 items-center gap-2">
            <ModelSwitcher selectedEndpoint={endpointId} selectedModel={model} localModelId={localModelId} refreshKey={modelRefreshKey} onSelect={onModelSelect} onSelectLocal={(selected) => { onModelSelect("", ""); onLocalModelSelect(selected.id); }} />
            {canSetEffort && <EffortControl values={effortValues} value={effort} onChange={setEffort} />}
            <ContextRing tokens={contextTokens} limit={displayedContextLimit} estimated={contextIsEstimated} isLocal={Boolean(localModelId)} mode={mode} />
            </div>
          </div>
        </form>
      </div>
    </main>
  );
}
