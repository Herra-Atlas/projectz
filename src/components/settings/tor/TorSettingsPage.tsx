import { FlashHighlight, SettingRow, SettingsPageTitle, SettingsSection, Toggle, ANCHOR_ATTRIBUTE } from "../../SettingsSection";
import type { Notify } from "../../../features/notifications/types";
import type { TorScopes, TorSettings, TorStore } from "../../../features/network/useTor";

const primaryButton =
  "inline-flex min-h-8 items-center rounded-lg bg-[var(--accent)] px-3 text-xs font-semibold text-[var(--accent-ink)] transition-opacity hover:opacity-90 disabled:opacity-40";

/**
 * Settings → Tor: install the local runtime and choose what uses it.
 *
 * The master switch (or the install button when the runtime is absent) lives in
 * the title band's right corner, matching the other settings pages; the body
 * only lists the per-scope routing choices.
 */
export function TorSettingsPage({ notify, store }: { notify: Notify; store: TorStore }) {
  const status = store.status;

  if (!status) {
    return (
      <>
        <SettingsPageTitle>
          <h2 className="text-[17px] font-semibold tracking-tight">Tor</h2>
        </SettingsPageTitle>
        <p className="px-4 text-sm text-[var(--muted)]">
          {store.error ? store.error : "Reading Tor's state…"}
        </p>
      </>
    );
  }

  const { settings } = status;
  const installing = store.installing || status.installing;
  const busy = store.busy || installing;

  const apply = async (next: TorSettings, message: string) => {
    try {
      await store.save(next);
      if (message) notify("success", message);
    } catch (reason) {
      notify("error", String(reason));
    }
  };

  const install = async () => {
    try {
      await store.install();
      notify("success", "Tor installed.");
    } catch (reason) {
      notify("error", String(reason));
    }
  };

  const setScope = (scope: keyof TorScopes, value: boolean) => {
    void apply({ ...settings, scopes: { ...settings.scopes, [scope]: value } }, "");
  };

  return (
    <>
      <SettingsPageTitle>
        <div className="min-w-0">
          <h2 className="text-[17px] font-semibold tracking-tight">Tor</h2>
          <p className="mt-0.5 max-w-xl text-[12px] leading-5 text-[var(--quiet)]">
            {status.installed
              ? `Version ${status.installedVersion ?? "unknown"} installed. Selected internet traffic goes through the local Tor process.`
              : "Install the official Tor expert bundle to route selected internet traffic through a local Tor process."}
          </p>
        </div>
        {status.installed ? (
          <span {...{ [ANCHOR_ATTRIBUTE]: "tor.enabled" }} className="inline-flex items-center">
            <FlashHighlight anchor="tor.enabled" />
            <Toggle
              label="Route through Tor"
              checked={settings.enabled}
              disabled={busy}
              onChange={(enabled) =>
                void apply(
                  { ...settings, enabled },
                  enabled ? "Tor is on." : "Tor is off.",
                )
              }
            />
          </span>
        ) : (
          <span {...{ [ANCHOR_ATTRIBUTE]: "tor.install" }} className="inline-flex items-center">
            <FlashHighlight anchor="tor.install" />
            <button
              type="button"
              disabled={busy}
              onClick={() => void install()}
              className={primaryButton}
            >
              {installing ? "Installing…" : "Install Tor"}
            </button>
          </span>
        )}
      </SettingsPageTitle>

      {status.error ? (
        <SettingsSection title="Status">
          <SettingRow label="Last error" description={status.error} />
        </SettingsSection>
      ) : null}

      <SettingsSection title="Use Tor for">
        <SettingRow
          anchor="tor.web"
          label="Web tools"
          description="Web search and page fetches made by the agent."
          hint="Search engines and some sites may block Tor exits; expect slower responses and occasional failures."
          control={
            <Toggle
              label="Web tools"
              checked={settings.scopes.web}
              disabled={busy || !settings.enabled}
              onChange={(value) => setScope("web", value)}
            />
          }
        />
        <SettingRow
          anchor="tor.mcp"
          label="MCP servers"
          description="Remote HTTP MCP connections and spawned stdio servers."
          hint="Stdio servers receive standard proxy environment variables (plus NODE_USE_ENV_PROXY for Node). A server whose HTTP client ignores those variables will still connect directly. Existing connections are recreated when this changes."
          control={
            <Toggle
              label="MCP servers"
              checked={settings.scopes.mcp}
              disabled={busy || !settings.enabled}
              onChange={(value) => setScope("mcp", value)}
            />
          }
        />
        <SettingRow
          anchor="tor.providers"
          label="AI providers"
          description="Chat, titles and other model requests sent to your configured providers."
          hint="Many providers reject Tor exit addresses and every request pays the circuit latency. Local models are not affected. The built-in browser panel is a WebView and is not routed through Tor."
          control={
            <Toggle
              label="AI providers"
              checked={settings.scopes.providers}
              disabled={busy || !settings.enabled}
              onChange={(value) => setScope("providers", value)}
            />
          }
        />
      </SettingsSection>
    </>
  );
}
