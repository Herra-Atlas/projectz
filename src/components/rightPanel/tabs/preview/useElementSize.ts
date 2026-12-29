import { useEffect, useState } from "react";

export type ElementSize = { width: number; height: number };

const EMPTY: ElementSize = { width: 0, height: 0 };

/**
 * A content box's size, kept current as the element is laid out again.
 *
 * A ResizeObserver rather than a window listener because the box that changes
 * here is usually the right panel, not the window: the drag handle moves the
 * panel with a direct style write and no React render, so no `resize` event
 * fires and a window listener never hears the one resize that matters. Observing
 * the element itself catches every cause -- panel drag, the open transition, a
 * window resize and the clamp that follows a narrower screen -- with one hook.
 *
 * The observer's `contentRect` is the padding-free inner box, which is exactly
 * the width a picture is fitted into: a stage with `p-4` does not need to
 * subtract its own padding a second time.
 *
 * The returned callback ref has to be attached to the element rather than
 * reading a RefObject, because the box often mounts after the hook first runs --
 * a PDF stage is only drawn once the document has loaded -- and an effect keyed
 * on a ref object would not see that later node.
 *
 * Updates are coalesced. With `debounceMs` at zero they land once per animation
 * frame, so a sixty-a-second drag does not become sixty React renders; with a
 * delay they land only once the box has been still for that long, which is what
 * a page rasterisation wants rather than redrawing every intermediate width. The
 * very first measurement is applied immediately either way so a preview does not
 * sit blank waiting out a debounce it has never needed.
 */
export function useElementSize<T extends HTMLElement>(debounceMs = 0) {
  const [element, setElement] = useState<T | null>(null);
  const [size, setSize] = useState<ElementSize>(EMPTY);

  useEffect(() => {
    if (!element) return;
    let frame = 0;
    let timer = 0;
    let pending: ElementSize | null = null;
    let first = true;

    const apply = () => {
      const value = pending;
      pending = null;
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
      frame = 0;
      timer = 0;
      if (!value) return;
      setSize((current) =>
        current.width === value.width && current.height === value.height ? current : value,
      );
    };

    const observer = new ResizeObserver((entries) => {
      const entry = entries[entries.length - 1];
      if (!entry) return;
      pending = { width: entry.contentRect.width, height: entry.contentRect.height };
      if (first) {
        first = false;
        apply();
      } else if (debounceMs > 0) {
        window.clearTimeout(timer);
        timer = window.setTimeout(apply, debounceMs);
      } else if (frame === 0) {
        frame = requestAnimationFrame(apply);
      }
    });

    observer.observe(element);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [element, debounceMs]);

  return [setElement, size] as const;
}
