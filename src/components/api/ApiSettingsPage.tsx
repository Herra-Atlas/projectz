import { useState } from "react";
import { Copy, KeyRound } from "lucide-react";

import { HoldToDelete } from "../HoldToDelete";
import { SettingRow, SettingsPageTitle, SettingsSection, Toggle } from "../SettingsSection";
import { ApiModelPicker } from "./ApiModelPicker";
import type { ApiKeyView, ApiModelSelection, ApiStore } from "../../features/api/useApi";
import type { Notify } from "../../features/notifications/types";

/**
 * The API: an OpenAI-compatible endpoint served by this app.
 *
 * # What this page is
 *
 * Not a provider. The Providers page is *outbound* -- keys this app uses to call
 * someone else's cloud. This is *inbound*: a key a program uses to call **this**
 * app's models. Both answer "where do models come from", so it sits beside
 * Providers rather than under Application, but the record is the opposite direction
 * and the page says so at the top.
 *
 * # Why the address comes from the custom endpoint
 *
 * The name, the certificate and the bind scope belong to the installation, set once
 * under Custom endpoint. This page shows the resulting base URL rather than keeping
 * a copy of the name, because a second copy is what leaves one page advertising a
 * domain while the other advertises nothing.
 *
 * # Why the token is drawn once
 *
 * The record keeps a digest. A page that could show a key again would need the key,
 * and then a copy of the settings file would be a working credential. So the callout
 * below is the only place a token ever appears, and dismissing it is final -- which
 * the page says rather than leaving the user to discover.
 */
export function ApiSettingsPage({ notify, store }: { notify: Notify; store: ApiStore }) {
  const status = store.status;
  const [copied, setCopied] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [draftLabel, setDraftLabel] = useState("");
  const [draftModels, setDraftModels] = useState<ApiModelSelection[]>([]);
  const [draftAllowStart, setDraftAllowStart] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);

  const copy = async (text: string, which: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(which);
      window.setTimeout(() => setCopied(null), 1500);
    } catch {
      // A clipboard the engine refuses is not worth an error: the text is drawn.
    }
  };

  const apply = async (input: Parameters<ApiStore["save"]>[0], message: string) => {
    try {
      await store.save(input);
      if (message) notify("success", message);
    } catch (reason) {
      notify("error", String(reason));
    }
  };

  if (!status) {
    return (
      <>
        <SettingsPageTitle>
          <div className="min-w-0">
            <h2 className="text-[17px] font-semibold tracking-tight">API</h2>
            <p className="mt-0.5 text-[12px] text-[var(--quiet)]">
              {store.error ? store.error : "Reading the endpoint's state…"}
            </p>
          </div>
        </SettingsPageTitle>
        {store.error ? (
          <p role="alert" className="px-4 text-sm text-[var(--danger)]">
            {store.error}
          </p>
        ) : null}
      </>
    );
  }

  return (
    <>
      <SettingsPageTitle>
        <div className="min-w-0">
          <h2 className="text-[17px] font-semibold tracking-tight">API</h2>
          <p className="mt-0.5 max-w-xl text-[12px] leading-5 text-[var(--quiet)]">
            An OpenAI-compatible endpoint for this app's models, for programs and clients rather
            than a person in a browser. It answers with models only — no tools, no files, no
            terminal.
          </p>
        </div>
        <Toggle
          label="Serve the OpenAI-compatible API"
          checked={status.enabled}
          onChange={(next) =>
            void apply(
              { enabled: next },
              next ? "The API is listening." : "The API has stopped.",
            )
          }
        />
      </SettingsPageTitle>

      {status.error ? (
        <p role="alert" className="px-4 text-xs leading-5 text-[var(--danger)]">
          {status.error}
        </p>
      ) : null}

      <SettingsSection title="Base URL">
        <SettingRow
          anchor="api.url"
          label="Client base URL"
          description={
            !status.enabled
              ? "The API is switched off. Turn it on at the top of this page; this address starts answering once it is on."
              : !status.running
                ? "The endpoint's listener is not running. Check the custom endpoint below."
                : status.baseUrl
                  ? status.tlsActive
                    ? "Programs anywhere use this. It is the custom endpoint over HTTPS, and it serves while that address does."
                    : "Programs anywhere use this. It is the custom endpoint over plain HTTP — request a certificate under Custom endpoint to serve it over HTTPS."
                  : "No address is configured yet. Set a custom domain under Custom endpoint, or use the loopback address for a program on this machine."
          }
          hint="Any OpenAI client takes this as its base URL. Append /chat/completions for the completion route."
          control={
            status.baseUrl ? (
              <button
                type="button"
                onClick={() => void copy(status.baseUrl!, "base")}
                title="Click to copy this base URL"
                aria-label="Copy the base URL"
                className="inline-flex max-w-[min(46vw,340px)] items-center gap-1.5 rounded-md border border-[var(--line)] bg-[var(--panel)] px-2.5 py-1.5 font-mono text-[12px] text-[var(--muted)] transition-colors hover:border-[var(--line-strong)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                <span className="truncate">{copied === "base" ? "Copied" : status.baseUrl}</span>
                <Copy size={12} aria-hidden="true" className="shrink-0" />
              </button>
            ) : (
              <span className="text-[12px] text-[var(--quiet)]">Not reachable yet</span>
            )
          }
        />

        {/* The loopback door is the one address that never depends on a name or a
            certificate, which is why it is always drawn -- a program on this machine
            is the normal case, and it must not need the custom endpoint to work. */}
        <SettingRow
          anchor="api.local"
          label="On this computer"
          description="Use this from a program running here. It is fixed, and HTTPS and the custom domain do not affect it."
          control={
            <button
              type="button"
              onClick={() => void copy(status.localUrl, "local")}
              title="Click to copy this address"
              aria-label="Copy the loopback address"
              className="inline-flex max-w-[min(46vw,340px)] items-center gap-1.5 rounded-md border border-[var(--line)] bg-[var(--panel)] px-2.5 py-1.5 font-mono text-[12px] text-[var(--muted)] transition-colors hover:border-[var(--line-strong)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
            >
              <span className="truncate">{copied === "local" ? "Copied" : status.localUrl}</span>
              <Copy size={12} aria-hidden="true" className="shrink-0" />
            </button>
          }
        />

        <SettingRow
          anchor="api.custom"
          label="Custom endpoint"
          description={
            status.customHost
              ? `The name this installation answers to: ${status.customHost}. Set it once under Custom endpoint, where its certificate is too.`
              : "No custom domain is set. Programs on other machines need one — set it under Custom endpoint."
          }
        />
      </SettingsSection>

      <SettingsSection title="Keys">
        {/* **A token is shown once.** The record keeps a digest, so a page that could
            draw the key again would mean the key was stored. This callout is the only
            place it ever appears. */}
        {store.minted ? (
          <div className="mx-4 my-3 rounded-lg border border-[var(--accent)] bg-[var(--raised)] p-3">
            <p className="text-[13px] font-medium">
              <KeyRound size={13} aria-hidden="true" className="mr-1.5 inline align-[-2px]" />
              {store.minted.label}
            </p>
            <p className="mt-1 text-[12px] leading-5 text-[var(--muted)]">
              Copy this now. It is not stored — only a digest is — so this is the last time it
              can be shown.
            </p>
            <div className="mt-2 flex items-center gap-2">
              <code className="min-w-0 flex-1 truncate rounded bg-[var(--page)] px-2 py-1.5 font-mono text-[12px]">
                {store.minted.token}
              </code>
              <button
                type="button"
                onClick={() => void copy(store.minted!.token, "token")}
                className="inline-flex min-h-8 items-center gap-1 rounded-md border border-[var(--line)] px-2.5 text-[12px] text-[var(--text)] transition-colors hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                <Copy size={12} aria-hidden="true" />
                {copied === "token" ? "Copied" : "Copy"}
              </button>
              <button
                type="button"
                onClick={store.dismissMinted}
                className="min-h-8 rounded-md px-2 text-[12px] text-[var(--muted)] transition-colors hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                Done
              </button>
            </div>
          </div>
        ) : null}

        {status.keys.length === 0 && !adding ? (
          <SettingRow
            label="No keys"
            anchor="api.keys"
            description="A key is what a client authenticates with, and it decides which models that client can reach. Nobody can call the API until one exists."
            control={
              <button
                type="button"
                onClick={() => setAdding(true)}
                className="min-h-9 rounded-lg border border-[var(--line)] bg-[var(--panel)] px-3 text-[13px] font-medium transition-colors hover:border-[var(--line-strong)] hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                Create a key
              </button>
            }
          />
        ) : null}

        {status.keys.map((key) => (
          <KeyRow
            key={key.id}
            entry={key}
            editing={editing === key.id}
            onEdit={() => setEditing(editing === key.id ? null : key.id)}
            onSave={(models, allowLocalStart) =>
              void apply(
                { updateKey: { id: key.id, models, allowLocalStart } },
                `${key.label} updated.`,
              )
            }
            onRemove={() => void apply({ removeKey: key.id }, `${key.label} revoked.`)}
            disabled={store.busy}
          />
        ))}

        {adding ? (
          <div className="px-4 py-3.5">
            <p className="text-[13px] font-medium">New key</p>
            <div className="mt-2 flex items-center gap-2">
              <input
                value={draftLabel}
                onChange={(event) => setDraftLabel(event.target.value)}
                placeholder="A name, for example hermes"
                aria-label="Key name"
                className="min-h-9 w-64 rounded-lg border border-[var(--line)] bg-[var(--panel)] px-2.5 text-[13px] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              />
            </div>
            <div className="mt-3">
              <p className="text-[12px] text-[var(--muted)]">Models this key can reach</p>
              <div className="mt-1.5">
                <ApiModelPicker value={draftModels} onChange={setDraftModels} disabled={store.busy} />
              </div>
            </div>
            <div className="mt-3 flex items-center justify-between gap-6">
              <div>
                <p className="text-[13px]">Allow to start local models</p>
                <p className="mt-0.5 max-w-md text-[12px] leading-5 text-[var(--muted)]">
                  Off by default. Starting one replaces whatever model is loaded, so a key held by
                  an automation could evict the model you are chatting with.
                </p>
              </div>
              <Toggle
                label="Allow this key to start local models"
                checked={draftAllowStart}
                onChange={setDraftAllowStart}
              />
            </div>
            <div className="mt-4 flex items-center gap-2">
              <button
                type="button"
                disabled={store.busy || draftLabel.trim().length === 0}
                onClick={() => {
                  void apply(
                    {
                      addKey: {
                        label: draftLabel.trim(),
                        models: draftModels,
                        allowLocalStart: draftAllowStart,
                      },
                    },
                    "",
                  ).then(() => {
                    setAdding(false);
                    setDraftLabel("");
                    setDraftModels([]);
                    setDraftAllowStart(false);
                  });
                }}
                className="min-h-9 rounded-lg bg-[var(--accent)] px-3 text-[13px] font-medium text-[var(--page)] transition-opacity disabled:opacity-40 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                Create key
              </button>
              <button
                type="button"
                onClick={() => setAdding(false)}
                className="min-h-9 rounded-lg px-3 text-[13px] text-[var(--muted)] transition-colors hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                Cancel
              </button>
            </div>
          </div>
        ) : status.keys.length > 0 ? (
          <SettingRow
            label="Add another key"
            description="A key per client, so one can be revoked without breaking the others."
            control={
              <button
                type="button"
                onClick={() => setAdding(true)}
                className="min-h-9 rounded-lg border border-[var(--line)] bg-[var(--panel)] px-3 text-[13px] font-medium transition-colors hover:border-[var(--line-strong)] hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
              >
                Create a key
              </button>
            }
          />
        ) : null}
      </SettingsSection>

      <SettingsSection title="Behaviour">
        <SettingRow
          label="Answer GET /v1/models"
          anchor="api.models"
          description="Every OpenAI client asks which models exist before it sends anything, and a 404 there is read as “this is not an OpenAI endpoint” rather than as a switched-off route."
          control={
            <Toggle
              label="Answer the models list"
              checked={status.exposeModels}
              onChange={(next) => void apply({ exposeModels: next }, "")}
            />
          }
        />
        <SettingRow
          label="Allow clients on this computer"
          anchor="api.localOnly"
          description="The loopback address. On by default, because a program on the same machine is the common case and it never needs a name or a certificate."
          control={
            <Toggle
              label="Allow clients on this computer"
              checked={status.allowLocal}
              onChange={(next) => void apply({ allowLocal: next }, "")}
            />
          }
        />
      </SettingsSection>
    </>
  );
}

/**
 * One key's row: what it can reach, and the two controls that change it.
 *
 * Editing is inline rather than a drill-down page because a key holds one thing
 * worth changing -- its model list -- and a page for that would be a form with a
 * single field and a Back control that only goes one way.
 */
function KeyRow({
  entry,
  editing,
  onEdit,
  onSave,
  onRemove,
  disabled,
}: {
  entry: ApiKeyView;
  editing: boolean;
  onEdit: () => void;
  onSave: (models: ApiModelSelection[], allowLocalStart: boolean) => void;
  onRemove: () => void;
  disabled: boolean;
}) {
  const [models, setModels] = useState<ApiModelSelection[]>(entry.models);
  const [allowStart, setAllowStart] = useState(entry.allowLocalStart);

  return (
    <>
      <SettingRow
        label={entry.label}
        description={
          entry.lastUsedAt
            ? `${entry.models.length === 1 ? "1 model" : `${entry.models.length} models`} · last used ${new Date(entry.lastUsedAt).toLocaleString()}`
            : `${entry.models.length === 1 ? "1 model" : `${entry.models.length} models`} · never used`
        }
        control={
          <div className="flex items-center gap-2">
            <code className="rounded bg-[var(--raised)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--quiet)]">
              {entry.prefix}…
            </code>
            <button
              type="button"
              onClick={onEdit}
              className="min-h-8 rounded-md border border-[var(--line)] px-2.5 text-[12px] transition-colors hover:bg-[var(--raised)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
            >
              {editing ? "Close" : "Edit"}
            </button>
            <HoldToDelete
              label={`Revoke ${entry.label}`}
              title="Press and hold to revoke this key"
              onConfirm={onRemove}
              disabled={disabled}
              className="min-h-8 px-2"
            >
              <span className="text-[12px]">Revoke</span>
            </HoldToDelete>
          </div>
        }
      />
      {editing ? (
        <div className="px-4 pb-4">
          <ApiModelPicker value={models} onChange={setModels} disabled={disabled} />
          <div className="mt-3 flex items-center justify-between gap-6">
            <div>
              <p className="text-[13px]">Allow to start local models</p>
              <p className="mt-0.5 max-w-md text-[12px] leading-5 text-[var(--muted)]">
                Starting a model that is down replaces whatever is loaded.
              </p>
            </div>
            <Toggle
              label={`Allow ${entry.label} to start local models`}
              checked={allowStart}
              onChange={setAllowStart}
            />
          </div>
          <button
            type="button"
            disabled={disabled}
            onClick={() => onSave(models, allowStart)}
            className="mt-3 min-h-9 rounded-lg bg-[var(--accent)] px-3 text-[13px] font-medium text-[var(--page)] disabled:opacity-40 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
          >
            Save
          </button>
        </div>
      ) : null}
    </>
  );
}
