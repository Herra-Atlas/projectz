import type * as THREE from "three";
import { disposeModel, type ModelKit } from "./modelKit";

/** A drawing surface a preview can resize and tear down. */
export type ModelViewer = {
  /** Fits the drawing buffer to a content box, in CSS pixels. */
  resize: (width: number, height: number) => void;
  /** Cancels pending work and frees the GL context and the model's resources. */
  dispose: () => void;
};

/** High-density screens gain little past 2x, and the extra pixels cost fill rate. */
const MAX_PIXEL_RATIO = 2;

/**
 * A WebGL stage for one model: lit, orbitable, and drawn only when it changes.
 *
 * **On demand, not a loop.** The renderer is driven by OrbitControls' `change`
 * event and by resize, coalesced into one animation frame, rather than a free
 * running `requestAnimationFrame` loop. A preview sitting open in the side panel
 * therefore costs no GPU time while the reader is not touching it -- the same
 * reason the panel's PDF is paged instead of continuously rendered.
 *
 * **Framed to its own bounds.** The model is centred on its bounding sphere and
 * the camera distance is solved against the smaller of the vertical and
 * horizontal fields of view, so a tall narrow panel does not crop a wide model
 * the way a fixed camera distance would. Only the aspect is updated on later
 * resizes, so the angle and zoom the reader chose with the mouse survive a panel
 * drag.
 *
 * **Everything is freed on dispose.** Geometries, materials, textures, the
 * controls and finally the WebGL context itself are released. `forceContextLoss`
 * matters here: without it a webview keeps a limited pool of contexts alive, and
 * opening enough models would eventually make WebGL creation fail.
 */
export function createModelViewer(
  kit: ModelKit,
  canvas: HTMLCanvasElement,
  object: THREE.Object3D,
  size: { width: number; height: number },
): ModelViewer {
  const { three, OrbitControls } = kit;

  const renderer = new three.WebGLRenderer({ canvas, antialias: true, alpha: true });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, MAX_PIXEL_RATIO));
  renderer.setClearColor(0x000000, 0);

  const scene = new three.Scene();
  scene.add(object);

  // A hemisphere gives faces turned away from the key light a readable colour,
  // and a cooler, dimmer fill keeps the shaded side from going black.
  scene.add(new three.HemisphereLight(0xffffff, 0x4a4a52, 2));
  const key = new three.DirectionalLight(0xffffff, 2.4);
  key.position.set(3, 5, 4);
  scene.add(key);
  const fill = new three.DirectionalLight(0xffffff, 1.1);
  fill.position.set(-4, -2, -3);
  scene.add(fill);

  const box = new three.Box3().setFromObject(object);
  if (box.isEmpty()) {
    renderer.dispose();
    throw new Error("This file contains no drawable geometry.");
  }
  const sphere = box.getBoundingSphere(new three.Sphere());
  const radius = Math.max(sphere.radius, 1e-4);
  const center = sphere.center;

  const camera = new three.PerspectiveCamera(42, 1, radius / 100, radius * 100);
  const direction = new three.Vector3(1, 0.75, 1.15).normalize();

  // 1.12 leaves a little air around the silhouette instead of touching the edges.
  const frameModel = (width: number, height: number) => {
    const aspect = Math.max(width, 1) / Math.max(height, 1);
    camera.aspect = aspect;
    const vertical = (camera.fov * Math.PI) / 180;
    const horizontal = 2 * Math.atan(Math.tan(vertical / 2) * aspect);
    const distance = (radius * 1.12) / Math.sin(Math.min(vertical, horizontal) / 2);
    camera.position.copy(center).addScaledVector(direction, distance);
    camera.updateProjectionMatrix();
  };

  let pendingFrame = 0;
  const draw = () => {
    pendingFrame = 0;
    renderer.render(scene, camera);
  };
  const requestDraw = () => {
    if (pendingFrame === 0) pendingFrame = requestAnimationFrame(draw);
  };

  frameModel(size.width, size.height);
  renderer.setSize(Math.max(1, Math.floor(size.width)), Math.max(1, Math.floor(size.height)), false);

  const controls = new OrbitControls(camera, canvas);
  controls.target.copy(center);
  controls.minDistance = radius * 0.8;
  controls.maxDistance = radius * 20;
  controls.enableDamping = false;
  controls.addEventListener("change", requestDraw);
  controls.update();

  const resize = (width: number, height: number) => {
    const w = Math.max(1, Math.floor(width));
    const h = Math.max(1, Math.floor(height));
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
    requestDraw();
  };

  requestDraw();

  return {
    resize,
    dispose() {
      if (pendingFrame) cancelAnimationFrame(pendingFrame);
      pendingFrame = 0;
      controls.removeEventListener("change", requestDraw);
      controls.dispose();
      disposeModel(object);
      renderer.dispose();
      renderer.forceContextLoss();
    },
  };
}
