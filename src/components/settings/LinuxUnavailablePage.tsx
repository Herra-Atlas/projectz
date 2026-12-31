import { SettingsPageTitle } from "../SettingsSection";

/**
 * The settings-page placeholder for features that are in development on Linux.
 *
 * The core workspace — cloud providers, chat, agent tools, files, terminal —
 * works on Linux; pages whose backend is still Windows-only land here instead
 * of showing a screen whose controls would fail.
 */
export function LinuxUnavailablePage({ title }: { title: string }) {
  return (
    <>
      <SettingsPageTitle>
        <h2 className="text-[17px] font-semibold tracking-tight">{title}</h2>
      </SettingsPageTitle>
      <div className="mb-6 px-1 py-2">
        <p className="text-sm text-[var(--muted)]">In development for Linux.</p>
        <p className="mt-1 text-xs leading-5 text-[var(--quiet)]">
          This feature is not available on Linux yet. Chat and agent tools with API providers
          work as normal.
        </p>
      </div>
    </>
  );
}
