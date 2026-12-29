import type { SettingsPage } from "./settingsPages";

/**
 * The views a search result can open.
 *
 * `model` and `skill` are reached from their list pages by choosing the record they are
 * about, so a search result cannot carry them. The provider form is the exception: "Add
 * provider" means *this* form with nothing in it, and a result that opened the list
 * instead made the user press the button the result was supposed to be. It is reachable
 * as a page on its own, which is why that view -- and only that one -- is included.
 */
/**
 * The views that are complete as `{ view }`.
 *
 * `model`, `download`, `ttsVoice`, `sttModel` and `audioModel` need the record
 * they are about, so none can be named by a search result and none is a page the
 * index lists. `form` stays: opening it blank is exactly what "Add provider" means.
 */
export type SettingsView = Exclude<
  SettingsPage["view"],
  "model" | "download" | "ttsVoice" | "sttModel" | "audioModel"
>;

/**
 * One findable row, as search sees it.
 *
 * `anchor` is the value the row carries as `data-settings-anchor` on the page. It is a
 * stable name rather than a label because a label is the thing being searched -- changing
 * the words on a row must not silently break the scroll-to and the highlight.
 *
 * `keywords` is for the words a user would type that are not on screen: "dark mode" for
 * Theme, "temperature" for the local runtime, "proxy" for a provider. Search that only
 * matches what is already written down is search for someone who has already found it.
 */
export type SettingsEntry = {
  /** The page this row lives on. */
  view: SettingsView;
  /** The row's `data-settings-anchor` value. */
  anchor: string;
  /** What the row is called, as drawn. */
  label: string;
  /** The page's own name, so the dropdown can say where the row is. */
  page: string;
  /** Extra words that should find this row. */
  keywords: string[];
};

/**
 * One findable row, before it is given a page.
 *
 * `view` is optional and defaults to the page's own: most rows live on the page they are
 * listed under, and only an action that opens a *different* page -- "Add provider" opens
 * the form rather than the list -- has to say so.
 */
type IndexRow = Omit<SettingsEntry, "view" | "page"> & { view?: SettingsView };

/** A page of the index: its sidebar name and the rows it owns. */
type IndexPage = { view: SettingsView; name: string; entries: IndexRow[] };

/**
 * The index, in sidebar order so a dropdown reads like the window does.
 *
 * Every row here must exist on its page with the matching `data-settings-anchor`, and
 * every findable row should be here: an index that misses a row is worse than no search,
 * because it answers "nothing found" about a setting that is right there. The rows are
 * grouped by page, which is also the only place that grouping is written down.
 */
const PAGES: IndexPage[] = [
  {
    view: "general",
    name: "General",
    entries: [
      {
        anchor: "general.you",
        label: "Your name",
        keywords: ["greeting", "welcome screen", "username", "how i am addressed"],
      },
      {
        anchor: "general.instructions",
        label: "Instructions",
        keywords: ["system prompt", "custom instructions", "rules", "personality", "context"],
      },
      {
        anchor: "general.metrics",
        label: "Show token metrics",
        keywords: ["tokens", "usage", "stats", "per reply"],
      },
    ],
  },
  {
    view: "appearance",
    name: "Appearance",
    entries: [
      { anchor: "appearance.theme", label: "Theme", keywords: ["dark", "light", "system", "colours", "colors", "palette"] },
      { anchor: "appearance.accent", label: "Accent colour", keywords: ["color", "highlight", "tint", "brand"] },
    ],
  },
  {
    view: "notifications",
    name: "Notifications",
    entries: [
      {
        anchor: "notifications.enabled",
        label: "Enable notifications",
        keywords: ["notifications", "alerts", "sound", "on", "off", "master", "silence"],
      },
      {
        anchor: "notifications.approval",
        label: "Approval needed",
        keywords: ["approval", "permission", "allow", "deny", "tool call", "agent waiting", "sound"],
      },
      {
        anchor: "notifications.input",
        label: "Input needed",
        keywords: ["question", "ask_user", "answer", "agent waiting", "input", "sound"],
      },
      {
        anchor: "notifications.response",
        label: "Response ready",
        keywords: ["finished", "complete", "done", "response", "reply", "background", "sound", "chime"],
      },
      {
        anchor: "notifications.failed",
        label: "Turn failed",
        keywords: ["failed", "error", "stopped", "turn", "reply", "failure", "sound", "bell"],
      },
    ],
  },
  {
    view: "mainModel",
    name: "Main model",
    entries: [
      { anchor: "mainModel.model", label: "Main model", keywords: ["new chat", "default model", "chat model"] },
      { anchor: "mainModel.reasoning", label: "Reasoning", keywords: ["reasoning effort", "thinking", "effort"] },
      { anchor: "mainModel.context", label: "Context window override", keywords: ["context window", "override", "tokens"] },
      { anchor: "mainModel.messaging", label: "Messaging models", keywords: ["telegram model", "messaging", "chat app", "fallback", "chain"] },
      { anchor: "mainModel.steps", label: "Step limit", keywords: ["turn limit", "tool rounds", "steps", "budget"] },
      {
        anchor: "mainModel.toolLimits",
        label: "Tool limits",
        view: "toolLimits",
        keywords: ["file read", "terminal", "output", "characters", "lines", "truncate", "tool result", "context size"],
      },
    ],
  },
  {
    view: "subagents",
    name: "Subagents",
    entries: [
      { anchor: "subagents.model", label: "Sub-agent model", keywords: ["subagent", "agent model", "delegate"] },
      { anchor: "subagents.steps", label: "Step limit", keywords: ["turn limit", "tool rounds", "steps", "budget"] },
      { anchor: "subagents.parallel", label: "Parallel sub-agents", keywords: ["concurrent", "parallel", "running", "cap"] },
      { anchor: "subagents.reasoning", label: "Reasoning effort", keywords: ["reasoning", "thinking", "effort"] },
    ],
  },
  {
    view: "auxiliary",
    name: "Auxiliary models",
    entries: [
      { anchor: "auxiliary.vision", label: "Vision model", keywords: ["image", "picture", "screenshot", "read image", "multimodal"] },
      { anchor: "auxiliary.title", label: "Title generation", keywords: ["title model", "naming", "rename chat", "fallback"] },
    ],
  },
  {
    view: "context",
    name: "Context",
    entries: [
      { anchor: "context.autoCompact", label: "Auto-compression", keywords: ["compaction", "compress", "trim", "on", "off", "summarise", "elide"] },
      { anchor: "context.compressAt", label: "When to compress", keywords: ["trigger", "percent", "80", "window"] },
      { anchor: "context.target", label: "Compression target", keywords: ["aim", "fraction", "down to", "tokens"] },
      { anchor: "context.reach", label: "Compression reach", keywords: ["threshold", "older", "rewrite", "fraction"] },
      { anchor: "context.protect", label: "Protect recent messages", keywords: ["keep", "verbatim", "recent", "last messages"] },
      { anchor: "context.timeout", label: "Compression model timeout", keywords: ["timeout", "seconds", "summarise", "local"] },
    ],
  },
  {
    view: "taste",
    name: "Taste",
    entries: [
      {
        anchor: "taste.enabled",
        label: "Learn about you",
        keywords: ["taste", "profile", "memory", "on", "off"],
      },
      { anchor: "taste.models", label: "Taste model", keywords: ["taste model", "learning model", "fallback"] },
      { anchor: "taste.interval", label: "Every", keywords: ["interval", "days", "cadence", "schedule", "frequency"] },
      { anchor: "taste.runNow", label: "Next run", keywords: ["run now", "learn now", "schedule", "next"] },
      { anchor: "taste.profile", label: "What ProjectZ knows", keywords: ["facts", "profile", "learned", "memory", "edit"] },
      { anchor: "taste.runs", label: "Runs", keywords: ["history", "reports", "past runs"] },
    ],
  },
  {
    view: "communicationsTelegram",
    name: "Communications · Telegram",
    entries: [
      {
        anchor: "communications.enabled",
        label: "Messaging",
        keywords: ["telegram", "bot", "phone", "remote", "on", "off", "master"],
      },
      {
        anchor: "communications.telegram.enabled",
        label: "Telegram transport",
        keywords: ["telegram", "channel", "connect", "polling", "on", "off"],
      },
      {
        anchor: "communications.telegram.status",
        label: "Bot status",
        keywords: ["connected", "bot", "status", "@projectz_bot"],
      },
      {
        anchor: "communications.telegram.token",
        label: "Bot token",
        keywords: ["botfather", "token", "secret", "telegram", "connect"],
      },
    ],
  },
  {
    view: "communicationsSettings",
    name: "Communications · Settings",
    entries: [
      {
        anchor: "communications.files",
        label: "File exchange",
        keywords: ["attachments", "files", "images", "documents", "upload", "download"],
      },
      {
        anchor: "communications.instructions",
        label: "Communication instructions",
        keywords: ["prompt", "plain text", "markdown", "tone", "style", "personality"],
      },
    ],
  },
  {
    view: "communicationsSecurity",
    name: "Communications · Security",
    entries: [
      {
        anchor: "communications.telegram.allowed",
        label: "Allowed Telegram user ids",
        keywords: ["allowlist", "user id", "permissions", "strangers", "security", "access"],
      },
      {
        anchor: "communications.userAccess",
        label: "Per-person access",
        keywords: [
          "user access",
          "telegram id",
          "agent",
          "chat",
          "terminal",
          "tools",
          "mcp",
          "permission",
          "auto accept",
          "local model",
          "speech to text",
          "voice",
        ],
      },
      {
        anchor: "communications.profiles",
        label: "Per-person profiles",
        keywords: ["profile", "telegram", "style", "per user", "answer"],
      },
      {
        anchor: "communications.hostAccess",
        label: "Host tool access",
        keywords: ["host", "terminal", "disabled", "capabilities", "mcp", "read", "write"],
      },
    ],
  },
  {
    view: "skills",
    name: "Skills",
    entries: [
      {
        anchor: "skills.list",
        label: "Skills",
        keywords: ["skill", "instructions", "bundled", "generated", "managed", "folder", "files"],
      },
      {
        anchor: "skills.install",
        label: "Install a skill",
        keywords: ["install", "import", "download", "github", "zip", "SKILL.md", "agent skills"],
      },
    ],
  },
  {
    view: "mcp",
    name: "MCP",
    entries: [
      { anchor: "mcp.servers", label: "MCP servers", keywords: ["mcp", "model context protocol", "tools", "server"] },
    ],
  },
  {
    view: "providers",
    name: "Providers",
    entries: [
      { anchor: "providers.list", label: "Providers", keywords: ["api", "endpoint", "openai", "key", "model provider"] },
      {
        anchor: "providers.add",
        label: "Add provider",
        // The result opens the *form*, not the list -- see `SettingsView`.
        view: "form",
        keywords: ["new provider", "connect", "api key", "base url", "add endpoint", "register"],
      },
    ],
  },
  {
    view: "api",
    name: "API",
    entries: [
      {
        anchor: "api.url",
        label: "Client base URL",
        keywords: ["api", "openai", "endpoint", "base url", "client", "local", "public"],
      },
      {
        anchor: "api.keys",
        label: "Keys",
        keywords: ["api key", "token", "bearer", "hermes", "scope", "models", "revoke", "create"],
      },
      {
        anchor: "api.local",
        label: "Allow clients on this computer",
        keywords: ["loopback", "local", "127.0.0.1", "same machine"],
      },
      {
        anchor: "api.models",
        label: "Answer GET /v1/models",
        keywords: ["models list", "discovery", "openai compatible"],
      },
    ],
  },
  {
    view: "customEndpoint",
    name: "Custom endpoint",
    entries: [
      {
        anchor: "endpoint.host",
        label: "Custom domain",
        keywords: ["domain", "hostname", "dns", "custom endpoint", "public address", "pixo"],
      },
      {
        anchor: "endpoint.tls",
        label: "Serve over HTTPS",
        keywords: ["https", "tls", "certificate", "ssl", "secure"],
      },
      {
        anchor: "endpoint.request",
        label: "Certificate",
        keywords: ["certificate", "lets encrypt", "acme", "request", "renew", "expired"],
      },
      {
        anchor: "endpoint.email",
        label: "Contact address",
        keywords: ["email", "lets encrypt", "renewal", "contact"],
      },
    ],
  },
  {
    view: "tor",
    name: "Tor",
    entries: [
      {
        anchor: "tor.install",
        label: "Tor runtime",
        keywords: ["tor", "vpn", "install", "download", "expert bundle", "proxy"],
      },
      {
        anchor: "tor.enabled",
        label: "Route through Tor",
        keywords: ["tor", "vpn", "proxy", "privacy", "anonymous", "on", "off", "socks"],
      },
      {
        anchor: "tor.web",
        label: "Web tools",
        keywords: ["tor", "search", "web search", "web fetch", "web_fetch", "page", "browse"],
      },
      {
        anchor: "tor.mcp",
        label: "MCP servers",
        keywords: ["tor", "mcp", "tools", "server", "proxy"],
      },
      {
        anchor: "tor.providers",
        label: "AI providers",
        keywords: ["tor", "provider", "model", "chat", "api", "proxy"],
      },
    ],
  },
  {
    view: "local",
    name: "Local models",
    entries: [
      { anchor: "local.list", label: "Local models", keywords: ["gguf", "llama", "local", "download", "models"] },
      { anchor: "local.add", label: "Add models", keywords: ["add model", "gguf", "browse file"] },
    ],
  },
  {
    view: "engines",
    name: "Engines",
    entries: [
      { anchor: "engines.list", label: "Engines", keywords: ["llama.cpp", "runtime", "engine", "version", "install"] },
      {
        anchor: "engines.strata",
        label: "Strata",
        keywords: ["strata", "engine", "runtime", "install", "update", "version", "local model"],
      },
    ],
  },
  {
    view: "strata",
    name: "Strata",
    entries: [
      {
        anchor: "strata.context",
        label: "Strata context",
        keywords: ["strata", "context", "window", "tokens", "kv", "memory"],
      },
      {
        anchor: "strata.leaveRoom",
        label: "Leave room for other work",
        keywords: ["strata", "performance", "ram", "memory", "full performance", "work"],
      },
      {
        anchor: "strata.port",
        label: "Strata port",
        keywords: ["strata", "port", "43137", "localhost"],
      },
      {
        anchor: "strata.models",
        label: "Strata model folders",
        keywords: ["strata", "models", "folder", "gguf", "library", "add model"],
      },
    ],
  },
  {
    view: "stt",
    name: "Speech to text",
    entries: [
      {
        anchor: "stt.engine",
        label: "Recognition engine",
        keywords: ["whisper", "parakeet", "engine", "vulkan", "install", "speech to text", "dictation", "microphone"],
      },
      { anchor: "stt.models", label: "Recognition models", keywords: ["whisper model", "parakeet model", "transcribe", "language"] },
    ],
  },
  {
    view: "stt",
    name: "Voice recognition",
    entries: [
      {
        anchor: "voiceid.enabled",
        label: "Recognise voices",
        keywords: ["speaker", "who is talking", "voice id", "enroll", "only me", "voiceprint"],
      },
      {
        anchor: "voiceid.threshold",
        label: "How close a match",
        keywords: ["threshold", "sensitivity", "similarity", "score"],
      },
      {
        anchor: "voiceid.create",
        label: "Create a voice",
        keywords: ["add voice", "enroll", "record", "fingerprint", "new speaker"],
      },
    ],
  },
  {
    view: "stt",
    name: "Wake word",
    entries: [
      {
        anchor: "wake.enabled",
        label: "Listen for a wake word",
        keywords: ["wake word", "hotword", "hey", "always listening", "microphone", "on", "off"],
      },
      {
        anchor: "wake.download",
        label: "Download a wake word model",
        keywords: ["wake model", "download", "hotword package", "alexa", "nabu"],
      },
      {
        anchor: "wake.threshold",
        label: "How sure it has to be",
        keywords: ["threshold", "confidence", "sensitivity", "false positives"],
      },
      {
        anchor: "wake.add",
        label: "Add a model",
        keywords: ["gguf", "trained", "custom", "own name", "import", "wake model"],
      },
      {
        anchor: "wake.addHead",
        label: "Add an openWakeWord head",
        keywords: ["onnx", "head", "openwakeword", "custom", "own name", "import"],
      },
    ],
  },
  {
    view: "tts",
    name: "Text to speech",
    entries: [
      {
        anchor: "tts.voices",
        label: "Voices",
        keywords: ["piper", "voice", "speech synthesis", "read aloud", "tts"],
      },
      {
        anchor: "tts.streamSpeech",
        label: "Speak before the whole reply is ready",
        keywords: ["stream", "sentence", "faster", "latency", "read aloud", "text to speech", "buffering"],
      },
      {
        anchor: "tts.smartSpeak",
        label: "Smart speak",
        keywords: ["smart", "cleanup", "tidy", "code", "markdown", "separator", "read aloud", "text to speech"],
      },
      {
        anchor: "tts.skipCode",
        label: "Skip code blocks",
        keywords: ["code", "spoken", "read aloud", "inline code"],
      },
      {
        anchor: "tts.skipMarkdown",
        label: "Skip markdown syntax",
        keywords: ["markdown", "asterisk", "symbols", "hash", "read aloud", "text to speech"],
      },
      {
        anchor: "tts.autoSpeak",
        label: "Auto speak next messages",
        keywords: ["auto speak", "automatic", "read aloud", "read replies", "text to speech"],
      },
      {
        anchor: "tts.autoSpeakOnlyLoaded",
        label: "Auto speak — only if the voice is already ready",
        keywords: ["auto speak", "loaded", "cold start", "warm", "text to speech"],
      },
    ],
  },
  {
    view: "audio",
    name: "Audio engine",
    entries: [
      {
        anchor: "audio.engine",
        label: "Audio engine",
        keywords: ["audio.cpp", "engine", "vulkan", "install", "uninstall", "kokoro", "qwen3", "amd", "whisper", "piper"],
      },
    ],
  },
  {
    view: "audioModels",
    name: "Audio models",
    entries: [
      {
        anchor: "audio.models",
        label: "Audio models",
        keywords: ["audio model", "gguf", "kokoro", "download", "voice", "transcribe", "parakeet", "options"] },
    ],
  },
  {
    view: "keybinds",
    name: "Keybinds",
    entries: [
      {
        anchor: "keybinds.sendWith",
        label: "Send with",
        keywords: ["enter", "ctrl", "keyboard", "shortcut", "newline", "send message"],
      },
      {
        anchor: "keybinds.pushToTalk",
        label: "Push to talk",
        keywords: ["shortcut", "microphone", "dictation", "hotkey", "voice"],
      },
    ],
  },
  {
    view: "system",
    name: "System",
    entries: [
      {
        anchor: "system.microphone",
        label: "Microphone",
        keywords: ["mic", "input", "capture", "device", "audio in", "dictation", "default microphone"],
      },
    ],
  },
];

/**
 * The rows search can find, in sidebar order.
 */
export function buildSettingsIndex(): SettingsEntry[] {
  return PAGES.flatMap((page) =>
    page.entries.map((entry) => ({ ...entry, view: entry.view ?? page.view, page: page.name })),
  );
}
