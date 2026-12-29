import { createPortal } from "react-dom";
import { AlertTriangle, Check, Cpu, Info, LoaderCircle, X } from "lucide-react";
import { useNotificationHost } from "./notificationHost";
import type { Notification, NotificationTone } from "./types";

type NotificationStackProps = {
  notifications: Notification[];
  /** The row whose text is on the clipboard right now. */
  copiedId: number | null;
  onDismiss: (id: number) => void;
  onCopy: (notification: Notification) => void;
};

/** The icon for a tone, sized for the badge that holds it. */
function ToneIcon({ tone, size }: { tone: NotificationTone; size: number }) {
  if (tone === "loading") return <LoaderCircle size={size} className="animate-spin" />;
  if (tone === "success") return <Check size={size} />;
  if (tone === "error") return <AlertTriangle size={size} />;
  if (tone === "info") return <Info size={size} />;
  return <Cpu size={size} />;
}

/** The badge's paint, which is the only part of a row that carries the tone. */
function badgeClass(tone: NotificationTone): string {
  if (tone === "error") return "bg-[color-mix(in_srgb,var(--danger)_13%,transparent)] text-[var(--danger)]";
  if (tone === "success") return "bg-[color-mix(in_srgb,var(--accent)_13%,transparent)] text-[var(--accent)]";
  if (tone === "info") return "bg-[color-mix(in_srgb,var(--muted)_12%,transparent)] text-[var(--muted)]";
  return "bg-[color-mix(in_srgb,var(--accent)_13%,transparent)] text-[var(--accent)]";
}

/**
 * The notification stack: everything centred at the top of the window.
 *
 * **One column, one place.** Reports used to sit in the top-right corner and
 * questions in the middle; two places meant a glance had to check both, and the
 * corner was exactly where a button often sits. Everything now stacks down from
 * the top centre -- a question first (it blocks something), then the reports
 * beneath it -- so there is one place to look.
 *
 * Presentational on purpose: it holds no state and takes no action, so every
 * view that reports something renders the same rows rather than each inventing
 * its own idea of what an error looks like.
 *
 * **Clicking a report copies its text.** A provider or engine failure arrives as
 * a long sentence, and the first thing anyone does with it is go and read it
 * somewhere else. The icon changes to a check for a moment to confirm.
 */
export default function NotificationStack({ notifications, copiedId, onDismiss, onCopy }: NotificationStackProps) {
  const host = useNotificationHost();

  if (notifications.length === 0) return null;

  const questions = notifications.filter((notification) => notification.anchor === "top");
  const reports = notifications.filter((notification) => notification.anchor !== "top");

  const close = (notification: Notification) => {
    // The caller raised the question, so it is the caller that knows what to put
    // back or cancel. The stack only removes the row.
    notification.onDismiss?.();
    onDismiss(notification.id);
  };

  // Portalled into the open dialog when there is one, because that is the only
  // place this can be drawn above a `showModal()` top layer. Into the body
  // otherwise, which is where it lived before the settings modal could raise one.
  const stack = (
    <div className="pointer-events-none fixed inset-x-0 top-3 z-[130] flex flex-col items-center gap-2 px-3">
      {questions.length > 0 && (
        <div aria-live="assertive" className="flex w-full max-w-[460px] flex-col gap-2">
          {questions.map((notification) => (
            <section
              key={notification.id}
              role={notification.tone === "confirm" ? "alertdialog" : "status"}
              aria-label={notification.title ?? "Question"}
              className="pz-question-in pointer-events-auto flex w-full items-center gap-3 rounded-xl border border-[var(--line)] bg-[color-mix(in_srgb,var(--panel)_97%,transparent)] px-3 py-2 shadow-[0_16px_44px_-24px_rgba(0,0,0,0.6)] backdrop-blur-md"
            >
              <span className={`grid size-8 shrink-0 place-items-center rounded-lg ${badgeClass(notification.tone)}`}>
                <ToneIcon tone={notification.tone} size={15} />
              </span>
              <div className="min-w-0 flex-1">
                {notification.title && <p className="text-[12.5px] font-semibold leading-4 text-[var(--text)]">{notification.title}</p>}
                {/* A question is read before it is answered, so its wording is
                    never clamped: a two-line cut-off on a confirm is a prompt the
                    user has to guess at. Reports keep their own layout. */}
                <p className="whitespace-pre-line break-words text-[12px] leading-5 text-[var(--muted)]">{notification.message}</p>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                {notification.actions?.map((action) => (
                  <button
                    key={action.label}
                    type="button"
                    onClick={action.onSelect}
                    className={`min-h-7 rounded-md px-2.5 text-[12px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-[var(--accent)] ${
                      action.primary
                        ? "bg-[var(--accent)] text-[var(--accent-ink)] hover:opacity-90"
                        : "text-[var(--muted)] hover:bg-[var(--raised)] hover:text-[var(--text)]"
                    }`}
                  >
                    {action.label}
                  </button>
                ))}
                <button
                  type="button"
                  onClick={() => close(notification)}
                  className="grid size-7 place-items-center rounded-md text-[var(--quiet)] transition-colors hover:bg-[var(--raised)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-[var(--accent)]"
                  aria-label="Close notification"
                >
                  <X size={14} />
                </button>
              </div>
            </section>
          ))}
        </div>
      )}

      {reports.length > 0 && (
        <div aria-live="polite" className="flex w-full max-w-[420px] flex-col gap-2">
          {reports.map((notification) => {
            const copied = copiedId === notification.id;
            return (
              <div
                key={notification.id}
                className={`pz-toast-in pointer-events-auto relative flex w-full items-start gap-3 overflow-hidden rounded-xl border bg-[color-mix(in_srgb,var(--panel)_96%,transparent)] px-3 py-2.5 shadow-[0_12px_32px_-18px_rgba(0,0,0,0.55)] backdrop-blur-md ${
                  notification.tone === "error"
                    ? "border-[color-mix(in_srgb,var(--danger)_30%,var(--line))]"
                    : "border-[var(--line)]"
                }`}
              >
                <span className={`mt-0.5 grid size-8 shrink-0 place-items-center rounded-lg ${badgeClass(notification.tone)}`}>
                  {copied ? <Check size={15} /> : <ToneIcon tone={notification.tone} size={15} />}
                </span>
                <button
                  type="button"
                  onClick={() => onCopy(notification)}
                  className="min-w-0 flex-1 self-center text-left text-[12.5px] leading-5 text-[var(--text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)]"
                  title="Click to copy notification"
                >
                  {notification.title && <span className="block text-[12.5px] font-semibold">{notification.title}</span>}
                  <span className="block break-words text-[var(--muted)]">{copied ? "Copied to clipboard" : notification.message}</span>
                </button>
                <button
                  type="button"
                  onClick={() => close(notification)}
                  className="grid size-7 shrink-0 place-items-center rounded-md text-[var(--quiet)] transition-colors hover:bg-[var(--raised)] hover:text-[var(--text)] focus-visible:outline-2 focus-visible:outline-[var(--accent)]"
                  aria-label="Close notification"
                >
                  <X size={14} />
                </button>
                {/* A row that reports a stretch of work carries its own progress,
                    so a long import says it is moving instead of looking stalled.
                    Drawn along the bottom edge and clipped by the row's radius,
                    the same bar the downloads page uses for a transfer. */}
                {typeof notification.progress === "number" && (
                  <div aria-hidden="true" className="absolute inset-x-0 bottom-0 h-0.5 bg-[var(--line)]">
                    <div
                      className="h-full bg-[var(--accent)] transition-[width] duration-200"
                      style={{ width: `${Math.max(0, Math.min(100, notification.progress))}%` }}
                    />
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );

  // `host` is always mounted -- it is the dialog, which exists whether or not it
  // is open -- so the null check is only about whether it is the right target.
  return createPortal(stack, host ?? document.body);
}
