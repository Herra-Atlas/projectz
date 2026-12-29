import { Fragment } from "react";

/**
 * One line of server or terminal output, with its links clickable.
 *
 * Server logs are text, so a URL a user needs -- the address Strata is serving
 * on, a release page in an error -- used to be something to copy by hand. The
 * line is split on `http(s)` URLs and only those become anchors; everything
 * else stays literal text. A trailing comma or closing bracket is punctuation
 * around the link, not part of it, so it is put back outside the anchor.
 */
const URL_PATTERN = /(https?:\/\/[^\s<>"']+)/g;
const TRAILING_PUNCTUATION = /[.,;:!?)\]}]+$/;

const LINK_CLASS =
  "rounded-sm text-[var(--accent)] underline decoration-dotted underline-offset-2 hover:decoration-solid focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-[var(--accent)]";

export function TerminalLine({ text, onOpenUrl }: { text: string; onOpenUrl: (url: string) => void }) {
  const parts = text.split(URL_PATTERN);
  return (
    <>
      {parts.map((part, index) => {
        // `split` with one capture group puts the captures at the odd indices.
        if (index % 2 === 0) return <Fragment key={index}>{part}</Fragment>;
        const trailing = part.match(TRAILING_PUNCTUATION)?.[0] ?? "";
        const url = trailing ? part.slice(0, -trailing.length) : part;
        if (!url) return <Fragment key={index}>{part}</Fragment>;
        return (
          <Fragment key={index}>
            <a
              href={url}
              title={url}
              className={LINK_CLASS}
              onClick={(event) => {
                // The webview must not navigate away from the app, and the link
                // belongs in the panel's own browser rather than the system one.
                event.preventDefault();
                onOpenUrl(url);
              }}
            >
              {url}
            </a>
            {trailing}
          </Fragment>
        );
      })}
    </>
  );
}
