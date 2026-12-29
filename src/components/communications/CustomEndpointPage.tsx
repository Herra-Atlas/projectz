import { useEffect, useRef, useState } from "react";

import { Segmented, SettingRow, SettingsPageTitle, SettingsSection, Toggle } from "../SettingsSection";
import type { EndpointBind, EndpointStore } from "../../features/api/useEndpoint";
import type { Notify } from "../../features/notifications/types";

/**
 * The notification row that reports a certificate order.
 *
 * One key, so the waiting card, the success and the refusal replace each other
 * instead of stacking up. That is the whole mechanism behind a loader that ends
 * rather than lingering.
 */
const TLS_KEY = "endpoint-tls";

/** The three doors, in the order the page presents them. */
const BIND_LABELS = ["This computer", "Local network", "Public network"] as const;
type BindLabel = (typeof BIND_LABELS)[number];
const BIND_VALUES: EndpointBind[] = ["loopback", "lan", "public"];

/**
 * The custom endpoint: the name this installation answers to, and its certificate.
 *
 * # Why this is one page for the whole installation
 *
 * The API and -- later -- the website are two doors into the same socket, so they
 * must agree about the name it is reached by. That name is set once here: the
 * domain, its certificate and the contact address. Neither page keeps a copy, which
 * is what would otherwise leave one advertising a domain while the other
 * advertised nothing.
 *
 * # Why a certificate is not a switch
 *
 * It has a name it is issued for, an order that takes time and can fail in several
 * distinct ways, a log worth reading when it does, and a lifetime that runs out.
 * Drawn as a single toggle it was a spinner and an unexplained wall of failure text
 * -- and the toggle lied whenever an order was refused.
 */
export function CustomEndpointPage({
  notify,
  onNotifyAction,
  onClearNotification,
  store,
}: {
  notify: Notify;
  /** The same centred loader card a local model start uses. */
  onNotifyAction: (notification: {
    key?: string;
    tone?: "confirm" | "loading";
    title?: string;
    message: string;
    actions?: { label: string; onSelect: () => void }[];
    onDismiss?: () => void;
  }) => void;
  /** Removes the loader card once the order has settled either way. */
  onClearNotification: (key: string) => void;
  store: EndpointStore;
}) {
  const status = store.status;

  const [host, setHost] = useState("");
  const [email, setEmail] = useState("");
  /**
   * Whether an order was started and has not settled yet.
   *
   * A ref rather than state because it only answers "should this transition raise a
   * toast", which is read inside an effect and never drawn.
   */
  const waiting = useRef(false);

  useEffect(() => {
    setHost(status?.publicHost ?? "");
  }, [status?.publicHost]);

  useEffect(() => {
    setEmail(status?.autoTlsEmail ?? "");
  }, [status?.autoTlsEmail]);

  /**
   * Ends the loader when the order stops being a wait.
   *
   * **The outcome arrives on the store, not from the click.** An order runs in the
   * backend and finishes minutes later, so the press that started it cannot resolve
   * it: the only thing that knows a certificate appeared, or was refused, is the
   * status. Watching it here is what makes the card a real loader rather than a
   * spinner that needs the page reopened to disappear.
   */
  useEffect(() => {
    if (!status) return;
    if (status.certificateIssued) {
      if (waiting.current) notify("success", "HTTPS is on.");
      waiting.current = false;
      onClearNotification(TLS_KEY);
      return;
    }
    if (status.certificateError) {
      // Only a wait that was actually running gets a toast. A refusal stays on the
      // record for the length of the cooldown, so toasting whenever it is present
      // would repeat the same error every time this page is opened.
      if (waiting.current) {
        notify("error", status.certificateError);
        waiting.current = false;
      }
      onClearNotification(TLS_KEY);
      return;
    }
    // Still waiting: keep the card on screen, so a page that was closed and reopened
    // mid-order shows the wait again rather than nothing.
    if (status.autoTls) {
      waiting.current = true;
      onNotifyAction({
        key: TLS_KEY,
        tone: "loading",
        title: "Requesting a certificate",
        message: status.publicHost
          ? `Asking Let's Encrypt for ${status.publicHost}.`
          : "Asking Let's Encrypt for a certificate.",
      });
    }
    // The callbacks are rebuilt by the modal on every render, so this must fire on a
    // state change rather than on each paint.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [status?.certificateIssued, status?.certificateError, status?.autoTls]);

  if (!status) {
    return (
      <>
        <SettingsPageTitle>
          <h2 className="text-[17px] font-semibold tracking-tight">Custom endpoint</h2>
        </SettingsPageTitle>
        <p className="px-4 text-sm text-[var(--muted)]">
          {store.error ? store.error : "Reading the endpoint's state…"}
        </p>
      </>
    );
  }

  const apply = async (patch: Parameters<EndpointStore["save"]>[0], message: string) => {
    try {
      await store.save(patch);
      if (message) notify("success", message);
    } catch (reason) {
      notify("error", String(reason));
    }
  };

  /** Ends the loader without asking for anything. */
  const stopWaiting = () => {
    waiting.current = false;
    onClearNotification(TLS_KEY);
  };

  /** Turns HTTPS off, which is also how a stuck order is abandoned. */
  const turnOff = async () => {
    stopWaiting();
    await apply({ autoTls: false }, "HTTPS is off.");
  };

  const requestCertificate = async () => {
    if (!status.publicHost) {
      notify("error", "Type the domain this certificate is for, then save it.");
      return;
    }
    waiting.current = true;
    onNotifyAction({
      key: TLS_KEY,
      tone: "loading",
      title: "Requesting a certificate",
      message: `Asking Let's Encrypt for ${status.publicHost}. This usually takes a few seconds.`,
      actions: [{ label: "Stop", onSelect: () => void turnOff() }],
      onDismiss: () => void turnOff(),
    });
    // The bind moves in the same save -- the backend treats "serve this name over
    // HTTPS" as a request for a door the internet can reach -- so the name answers
    // as soon as the certificate lands rather than after a second trip to this page.
    await apply({ autoTls: true }, "");
  };

  const renew = async () => {
    waiting.current = true;
    onNotifyAction({
      key: TLS_KEY,
      tone: "loading",
      title: "Renewing the certificate",
      message: "The old one is being replaced. HTTPS keeps working until the new one is ready.",
      actions: [{ label: "Stop", onSelect: stopWaiting }],
      onDismiss: stopWaiting,
    });
    await apply({ renewTls: true }, "");
  };

  return (
    <>
      <SettingsPageTitle>
        <div className="min-w-0">
          <h2 className="text-[17px] font-semibold tracking-tight">Custom endpoint</h2>
          <p className="mt-0.5 max-w-xl text-[12px] leading-5 text-[var(--quiet)]">
            The name this installation answers to, and its certificate. The API is reached by it
            today; the website will be.
          </p>
        </div>
      </SettingsPageTitle>

      {/* **The name the whole installation answers to.** Both the API and, later,
          the website read it from this one record; a second field anywhere else is
          what makes one page show a domain while the other advertises nothing. */}
      <SettingsSection title="Address">
        <SettingRow
          anchor="endpoint.host"
          label="Custom domain"
          description="The name the API and the website answer to. It must resolve to this machine's public address; the certificate below is issued for it."
          hint="A bare hostname, such as pixo.example.org. The scheme and any path are stripped, so pasting a full URL is fine. Your router must also forward port 443 here — the certificate is validated on 443 itself, so a forward to any other port fails with a timeout."
          stacked
          control={
            <div className="flex items-center gap-2">
              <input
                value={host}
                onChange={(event) => setHost(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    void apply({ publicHost: host }, "Saved.");
                  }
                }}
                autoComplete="off"
                spellCheck={false}
                aria-label="Custom domain"
                placeholder="pixo.example.org"
                className="min-h-9 min-w-0 flex-1 rounded-lg border border-[var(--line)] bg-[var(--panel)] px-2.5 text-[13px] text-[var(--text)] outline-none transition-colors focus:border-[var(--accent)]"
              />
              <button
                type="button"
                onClick={() => void apply({ publicHost: host }, "Saved.")}
                disabled={store.busy || host === status.publicHost}
                className="inline-flex min-h-9 items-center rounded-lg border border-[var(--line)] bg-[var(--panel)] px-3 text-[13px] font-medium text-[var(--text)] transition-colors hover:border-[var(--line-strong)] hover:bg-[var(--raised)] disabled:opacity-40"
              >
                Save
              </button>
            </div>
          }
        />

        {/* **A name is only useful on a door that is open.** The certificate is issued
            for this name, and the listener binds the interface named here -- so a
            loopback socket under a public name would obtain a certificate for an
            address that still refuses every outside connection. Requesting one moves
            this to Public, which is why the two cannot quietly disagree. */}
        <SettingRow
          anchor="endpoint.reach"
          label="Reachable from"
          description={
            status.bind === "public"
              ? "Public network. The name is answered on port 443, with the certificate below."
              : status.bind === "lan"
                ? "Private network. This name will not answer from the internet."
                : "Only this computer. The name will not answer from another machine."
          }
          hint="Requesting a certificate sets Public network for you, because a certificate is for a door the internet can reach."
          control={
            <Segmented
              label="Reachable from"
              value={BIND_LABELS[BIND_VALUES.indexOf(status.bind)] ?? "This computer"}
              options={BIND_LABELS}
              onChange={(label) => {
                const bind = BIND_VALUES[BIND_LABELS.indexOf(label as BindLabel)] ?? "loopback";
                void apply({ bind }, "");
              }}
            />
          }
        />
      </SettingsSection>

      <SettingsSection title="Certificate">
        {/* **One switch, one button, and the two are not the same thing.** The switch
            is "serve over HTTPS"; the button is "obtain one". A certificate that
            exists makes the switch instant and free — turning it off and on again
            reads the file and never contacts the authority. */}
        <SettingRow
          anchor="endpoint.tls"
          label="Serve over HTTPS"
          description={
            status.certificate && !status.certificate.expired
              ? "This address is answered over HTTPS. Turning it off keeps the certificate on disk, so turning it back on is instant and asks Let's Encrypt for nothing."
              : "Answer this address over HTTPS. There is no certificate yet, so this waits for one to be requested below."
          }
          control={
            <Toggle
              checked={status.autoTls}
              disabled={store.busy || (!status.certificateIssued && !status.autoTls && !status.publicHost)}
              onChange={(next) =>
                void apply({ autoTls: next }, next ? "HTTPS is on." : "HTTPS is off.")
              }
              label="Serve over HTTPS"
            />
          }
        />

        {!status.certificateIssued && !status.autoTls ? (
          <SettingRow
            anchor="endpoint.request"
            label="Certificate"
            description="No certificate has been issued for this domain yet."
            control={
              <button
                type="button"
                disabled={store.busy || !status.publicHost}
                onClick={() => void requestCertificate()}
                className="inline-flex min-h-9 items-center rounded-lg bg-[var(--accent)] px-3.5 text-[13px] font-semibold text-[var(--accent-ink)] transition-opacity hover:opacity-90 disabled:opacity-40"
              >
                Request certificate
              </button>
            }
          />
        ) : null}

        {status.certificateError ? (
          <SettingRow
            anchor="endpoint.error"
            label="Last attempt was refused"
            description={status.certificateError}
            hint="The log below is the authority's own account of where it stopped."
          />
        ) : null}

        {status.autoTls && !status.certificateIssued && !status.certificateError ? (
          <SettingRow
            anchor="endpoint.pending"
            label="Waiting for the certificate"
            description="The order is running in the background. Progress appears in the log below."
            hint="Three things stop an order, in order of likelihood: the domain does not resolve to this machine's public address; port 443 is not forwarded here; or the authority is rate-limiting this domain."
          />
        ) : null}

        <SettingRow
          anchor="endpoint.email"
          label="Contact address"
          description="Where Let's Encrypt warns you if this certificate cannot be renewed. Never shown to visitors."
          stacked
          control={
            <div className="flex items-center gap-2">
              <input
                value={email}
                onChange={(event) => setEmail(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    void apply({ autoTlsEmail: email }, "Saved.");
                  }
                }}
                autoComplete="email"
                spellCheck={false}
                aria-label="Certificate contact address"
                placeholder="you@example.com"
                className="min-h-9 min-w-0 flex-1 rounded-lg border border-[var(--line)] bg-[var(--panel)] px-2.5 text-[13px] text-[var(--text)] outline-none transition-colors focus:border-[var(--accent)]"
              />
              <button
                type="button"
                onClick={() => void apply({ autoTlsEmail: email }, "Saved.")}
                disabled={store.busy || email === status.autoTlsEmail}
                className="inline-flex min-h-9 items-center rounded-lg border border-[var(--line)] bg-[var(--panel)] px-3 text-[13px] font-medium text-[var(--text)] transition-colors hover:border-[var(--line-strong)] hover:bg-[var(--raised)] disabled:opacity-40"
              >
                Save
              </button>
            </div>
          }
        />
      </SettingsSection>

      {/* What is actually on disk. Read from the certificate rather than tracked, so
          a renewal shows immediately and there is one answer to "when does this run
          out". */}
      {status.certificate ? (
        <SettingsSection title="Issued certificate">
          <SettingRow
            anchor="endpoint.certificate"
            label={status.certificate.host}
            description={
              status.certificate.expired
                ? "This certificate has expired. Renew it below."
                : status.certificate.renewalDue
                  ? `Renews in about ${status.certificate.daysRemaining} days. It also renews itself automatically.`
                  : `Valid for another ${status.certificate.daysRemaining} days, and renews itself automatically about a month before it expires.`
            }
            hint={`Issued by ${status.certificate.issuer} · ${status.certificate.validFrom} to ${status.certificate.validTo}`}
            control={
              <button
                type="button"
                disabled={store.busy}
                onClick={() => void renew()}
                className="inline-flex min-h-9 items-center rounded-lg border border-[var(--line)] bg-[var(--panel)] px-3 text-[13px] font-medium text-[var(--text)] transition-colors hover:border-[var(--line-strong)] hover:bg-[var(--raised)] disabled:opacity-40"
              >
                Renew now
              </button>
            }
          />
          {status.certificate.renewalDue && !status.certificate.expired ? (
            <p className="px-4 py-3 text-[12px] leading-5 text-[var(--muted)]">
              Renewal is handled automatically. Use{" "}
              <span className="text-[var(--text)]">Renew now</span> only if something has gone
              wrong — it spends an issuance, and Let's Encrypt limits how many a domain may have in
              a week.
            </p>
          ) : null}
        </SettingsSection>
      ) : null}

      {/* The order's own account, newest last. Only drawn when there is something to
          read, so a working certificate does not carry an empty box. */}
      {status.tlsLog.length > 0 ? (
        <SettingsSection title="Order log">
          <div className="px-4 py-3">
            <ol className="max-h-64 space-y-1 overflow-y-auto font-mono text-[11px] leading-5 text-[var(--muted)]">
              {status.tlsLog.map((line, index) => (
                <li key={`${index}-${line}`} className="whitespace-pre-wrap break-words">
                  {line}
                </li>
              ))}
            </ol>
            <p className="mt-2 text-[11px] text-[var(--quiet)]">
              The last {status.tlsLog.length} lines from the certificate authority's client.
            </p>
          </div>
        </SettingsSection>
      ) : null}
    </>
  );
}
