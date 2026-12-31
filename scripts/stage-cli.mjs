// Builds the console binary and stages it where Tauri's `externalBin` expects
// the target-triple suffixed sidecar. Invoked from package.json before Tauri
// dev/build; uses TAURI_ENV_TARGET_TRIPLE when Tauri provides it and otherwise
// asks rustc for the host triple.
import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(new URL("..", import.meta.url)));
const debug = process.argv.includes("--debug");
let triple = process.env.TAURI_ENV_TARGET_TRIPLE;
if (!triple) {
  const version = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  triple = /^host:\s*(.+)$/m.exec(version)?.[1];
}
if (!triple) {
  throw new Error("Could not determine the Rust target triple for the CLI sidecar.");
}
const manifest = join(root, "src-tauri", "Cargo.toml");
const extension = process.platform === "win32" ? ".exe" : "";
const profile = debug ? "debug" : "release";
// Tauri's build script validates that every `externalBin` path exists before
// cargo compiles anything. The CLI we are about to build *is* that path, so put
// a placeholder there first; the real binary replaces it right after the build.
const directory = join(root, "src-tauri", "binaries");
mkdirSync(directory, { recursive: true });
const staged = join(directory, `projectz-cli-${triple}${extension}`);
if (!existsSync(staged)) writeFileSync(staged, "");
const args = ["build", "--manifest-path", manifest, "--bin", "projectz"];
if (!debug) args.push("--release");
console.log(`[stage-cli] cargo ${args.join(" ")}`);
execFileSync("cargo", args, { cwd: root, stdio: "inherit" });
const built = join(root, "src-tauri", "target", profile, `projectz${extension}`);
if (!existsSync(built)) throw new Error(`CLI binary missing at ${built}`);
copyFileSync(built, staged);
console.log(`[stage-cli] staged ${staged}`);
