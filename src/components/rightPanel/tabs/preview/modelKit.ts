import type * as THREE from "three";

/**
 * The 3D library, its two loaders and its orbit controls, imported on first use.
 *
 * One module-level promise for the same reason the PDF library has one: three.js
 * plus its loaders is a few hundred kilobytes, and importing it per model would
 * make the second file as slow to open as the first. Because this load is
 * deferred until a `.stl` or `.glb` is actually opened, someone reading source
 * code never downloads it at all -- the same trade `pdfjs-dist` and `mammoth`
 * already make in this folder.
 *
 * `Promise.all` over the four imports resolves in one bundle request rather than
 * a waterfall, and a failed import is forgotten rather than cached so a later
 * attempt -- after a transient read error -- can try again.
 */
export type ModelKit = {
  three: typeof import("three");
  STLLoader: typeof import("three/examples/jsm/loaders/STLLoader.js")["STLLoader"];
  GLTFLoader: typeof import("three/examples/jsm/loaders/GLTFLoader.js")["GLTFLoader"];
  OrbitControls: typeof import("three/examples/jsm/controls/OrbitControls.js")["OrbitControls"];
};

let kit: Promise<ModelKit> | null = null;

export function loadModelKit(): Promise<ModelKit> {
  kit ??= Promise.all([
    import("three"),
    import("three/examples/jsm/loaders/STLLoader.js"),
    import("three/examples/jsm/loaders/GLTFLoader.js"),
    import("three/examples/jsm/controls/OrbitControls.js"),
  ])
    .then(([three, stl, gltf, controls]) => ({
      three,
      STLLoader: stl.STLLoader,
      GLTFLoader: gltf.GLTFLoader,
      OrbitControls: controls.OrbitControls,
    }))
    .catch((reason: unknown) => {
      kit = null;
      throw reason;
    });
  return kit;
}

/** Formats the model preview parses: STL geometry and the self-contained GLB. */
export type ModelExtension = "stl" | "glb";

/** The fallback STL colour if the theme's accent token cannot be read. */
const DEFAULT_STL_COLOR = "#8a8f98";

/**
 * Turns a file's bytes into a scene object.
 *
 * **STL is geometry only**, so it is dressed here: a neutral standard material
 * tinted with the theme's accent, which the caller reads from the design tokens
 * so a model belongs to the window like every other surface. **GLB carries its
 * own materials**, node hierarchy and textures, so the loader's scene is handed
 * back untouched -- it is parsed from memory rather than a URL, which is why the
 * panel's bytes path can feed it directly.
 *
 * `.gltf` (JSON referencing external `.bin` and texture files) is deliberately
 * not routed here: the preview only ever receives one file's bytes, and a model
 * whose buffers live in sibling files cannot be assembled from that.
 */
export async function parseModel(
  kit: ModelKit,
  extension: ModelExtension,
  bytes: ArrayBuffer,
  stlColor: string = DEFAULT_STL_COLOR,
): Promise<THREE.Object3D> {
  if (extension === "stl") {
    const loader = new kit.STLLoader();
    const geometry = loader.parse(bytes);
    if (!geometry.getAttribute("normal")) geometry.computeVertexNormals();
    const material = new kit.three.MeshStandardMaterial({
      color: stlColor,
      metalness: 0.08,
      roughness: 0.72,
    });
    return new kit.three.Mesh(geometry, material);
  }

  const loader = new kit.GLTFLoader();
  return new Promise<THREE.Object3D>((resolve, reject) => {
    loader.parse(
      bytes,
      "",
      (gltf) => resolve(gltf.scene),
      (error: unknown) => reject(error instanceof Error ? error : new Error(String(error))),
    );
  });
}

/**
 * Releases the GPU resources an object owns.
 *
 * Geometries, materials and every texture hanging off a material have to be
 * disposed by hand -- WebGL does not free them with the JavaScript object -- and
 * a model left behind after its preview closed would hold video memory for the
 * rest of the session. Materials are traversed by their own properties rather
 * than by a list of known slots, so a texture in any map (`map`, `normalMap`,
 * `emissiveMap`, ...) is found without this module knowing every PBR field.
 */
export function disposeModel(object: THREE.Object3D): void {
  object.traverse((node) => {
    const mesh = node as THREE.Mesh;
    mesh.geometry?.dispose();
    const materials = Array.isArray(mesh.material)
      ? mesh.material
      : mesh.material
        ? [mesh.material]
        : [];
    for (const material of materials) {
      for (const value of Object.values(material)) {
        if (value && typeof value === "object" && (value as { isTexture?: boolean }).isTexture) {
          (value as THREE.Texture).dispose();
        }
      }
      material.dispose();
    }
  });
}
