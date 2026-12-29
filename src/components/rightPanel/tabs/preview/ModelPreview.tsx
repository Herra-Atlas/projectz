import { useEffect, useRef, useState } from "react";
import { LoaderCircle } from "lucide-react";
import type * as THREE from "three";
import PreviewNote from "./PreviewNote";
import { useFileBytes, type PreviewProps } from "./useFileBytes";
import { useElementSize } from "./useElementSize";
import { disposeModel, loadModelKit, parseModel, type ModelExtension } from "./modelKit";
import { createModelViewer, type ModelViewer } from "./modelViewer";

/** Used only if the accent token cannot be read from the document. */
const FALLBACK_COLOR = "#8a8f98";

/**
 * The theme's accent colour, for an STL model's material.
 *
 * Read from the same computed token every other component styles itself with,
 * including the live `[data-theme]` override, so a model matches the window it
 * sits in. A theme switch while a model is open is not chased live -- the next
 * model opened picks the new colour.
 */
function accentColor(): string {
  const value = getComputedStyle(document.documentElement).getPropertyValue("--accent").trim();
  return value || FALLBACK_COLOR;
}

/**
 * A 3D model -- STL or GLB -- drawn in the panel.
 *
 * The bytes come through the same `panel_read_bytes` path as an image or a
 * PDF, so there is no Rust change and no temp file: the loader parses straight
 * from the `ArrayBuffer`. The library is imported only when such a file is
 * opened (see [`loadModelKit`]), and the WebGL stage itself is created in a
 * separate, disposable module ([`createModelViewer`]) so this component only
 * owns the React lifecycle: read, parse, mount, resize, dispose.
 */
export default function ModelPreview({ path, skill = null }: PreviewProps) {
  const { data, error } = useFileBytes(path, skill);
  const [stage, size] = useElementSize<HTMLDivElement>();
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const viewerRef = useRef<ModelViewer | null>(null);
  const sizeRef = useRef(size);
  sizeRef.current = size;
  const [object, setObject] = useState<THREE.Object3D | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  // Parse once per file load. A parse that finishes after this effect was
  // cleaned up is thrown away rather than drawn for a file no longer on screen.
  useEffect(() => {
    if (!data) {
      // The path changed and the new read is in flight: let go of the previous
      // model now so its WebGL stage and resources are freed immediately.
      setObject(null);
      setFailure(null);
      return;
    }
    let active = true;
    setObject(null);
    setFailure(null);
    const extension: ModelExtension = path.toLowerCase().endsWith(".stl") ? "stl" : "glb";

    void (async () => {
      try {
        const kit = await loadModelKit();
        if (!active) return;
        const parsed = await parseModel(kit, extension, data.bytes, accentColor());
        if (active) setObject(parsed);
        else disposeModel(parsed);
      } catch (reason) {
        if (active) setFailure(reason instanceof Error ? reason.message : String(reason));
      }
    })();

    return () => {
      active = false;
    };
  }, [data, path]);

  // The WebGL stage follows the parsed object, not the size: resizing the panel
  // must move the same camera and lights, not rebuild another context per frame.
  // A measured zero -- the stage has not been laid out yet -- resolves through
  // the resize effect below, which also catches a size that changed while the
  // library was still loading.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!object || !canvas) return;
    let active = true;
    let viewer: ModelViewer | null = null;

    void (async () => {
      try {
        const kit = await loadModelKit();
        if (!active) return;
        // Read the size after the await, so a panel drag that happened while
        // the library loaded is already accounted for in the first frame.
        viewer = createModelViewer(kit, canvas, object, sizeRef.current);
        viewerRef.current = viewer;
      } catch (reason) {
        if (active) setFailure(reason instanceof Error ? reason.message : String(reason));
      }
    })();

    return () => {
      active = false;
      if (viewer) viewer.dispose();
      else disposeModel(object);
      viewerRef.current = null;
    };
  }, [object]);

  useEffect(() => {
    viewerRef.current?.resize(size.width, size.height);
  }, [size.width, size.height]);

  if (error) return <PreviewNote tone="error">{error}</PreviewNote>;
  if (failure) return <PreviewNote tone="error">Could not open this model: {failure}</PreviewNote>;
  if (!data) return <PreviewNote>Reading…</PreviewNote>;

  return (
    <div ref={stage} className="relative min-h-0 flex-1 overflow-hidden bg-[var(--rail)]">
      <canvas ref={canvasRef} className="block h-full w-full" aria-label={`3D preview of ${path}`} />
      {!object && (
        <div className="pointer-events-none absolute inset-0 flex items-start gap-2 p-4 text-xs">
          <LoaderCircle size={13} className="mt-0.5 shrink-0 animate-spin text-[var(--quiet)]" />
          <p className="text-[var(--quiet)]">Drawing…</p>
        </div>
      )}
    </div>
  );
}
