# Building and running ProjectZ on Linux

Handoff notes for agents and maintainers. Everything here was learned by actually building
this repo for Linux from a Windows host using Kiri (a Docker-compatible engine backed by
WSL2). Last verified: 2026-12-30, ProjectZ 0.9.0, Ubuntu 24.04 container.

## What works on Linux

The core workspace is supported on Linux:

- Cloud / OpenAI-compatible API providers, chat, streaming, agent tools (files, edit, write,
  grep, web search, terminal commands, background jobs, sub-agents), skills, MCP, taste,
  model settings pages, inbound API server, files panel and terminal panel, SQLite state,
  and **local llama.cpp engines** (the CPU `ubuntu-x64.tar.gz` release asset; extracted with
  the tar.gz path, including its relative shared-library symlinks).

Optional features are intentionally blocked on Linux and render an "In development for Linux"
placeholder instead of broken controls:

- Strata, Voice (STT / TTS / audio / audio.cpp), Tor installation,
  custom endpoint, downloads, and the right-panel Browser view.
- The chat composer microphone button and the System page microphone picker are hidden.
- Backend stubs return clear "not available on Linux yet" errors for microphone capture, wake
  word, Tor install, and child browser creation.

## Two binaries since 0.9.0

- `projectz-gui` (product name `projectz`) is the Tauri window.
- `projectz` is the console terminal interface (ratatui TUI). On Windows the NSIS installer
  ships both and adds `$INSTDIR` to the user PATH. On Linux a future package/release must
  install the CLI binary separately; `cargo build --release --bin projectz` builds it from
  source. It shares `projectz_lib` and the same crate graph, so the Linux build still needs
  the WebKitGTK/GTK development packages at link time even though the CLI never opens a
  window.

## Native Ubuntu build (the path a regular user takes)

Requirements: Ubuntu 24.04 (or derivative with WebKitGTK 4.1), Node 20+, Rust >= 1.95
(`src-tauri/Cargo.toml` `rust-version`). The packages actually needed for a successful
Ubuntu 24.04 `cargo build` in our container were:

```bash
sudo apt update
sudo apt install --no-install-recommends build-essential pkg-config \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev \
  libdbus-1-dev libxdo-dev ca-certificates curl
```

`curl` is only for installing rustup if Rust is not already present. The README apt line
also lists `wget file`; they were not needed for the container build.

```bash
npm install
npm run tauri dev                      # development
npm run tauri build -- --bundles deb   # release .deb
```

Issues on Linux no longer require system OpenSSL or ALSA headers: `reqwest` uses `rustls-tls`
on non-Windows, and `cpal` / `ort` are Windows-only dependencies in `src-tauri/Cargo.toml`
(the audio capture / wake modules have Linux stubs).

Direct cargo builds (no Node needed if `dist/` already exists):

```bash
npm run build                                   # only if frontend changed; embeds dist/
cd src-tauri
cargo build --release --bin projectz-gui --features tauri/custom-protocol
# output: target/release/projectz-gui (optimized, stripped)
cargo build --bin projectz-gui --features tauri/custom-protocol   # debug ELF (large)
cargo build --release --bin projectz                             # console TUI (no feature needed)
```

**Always pass `--features tauri/custom-protocol` to direct `cargo build` calls.** Without
it, Tauri treats the binary as a dev shell and points WebKit at `http://localhost:1420`
instead of embedding `dist/`: the UI shows "connection refused", `database_initialize`
never runs, and SQLite reports `no such table: settings` / `jobs`. The Tauri CLI
(`npm run tauri build`) enables this feature itself.

## Building from the Windows machine with Kiri

### Kiri layout

- Kiri is installed at `%LOCALAPPDATA%\Kiri`.
- Docker CLI: `%LOCALAPPDATA%\Kiri\bin\docker.exe` (system `docker` may target another
  context). Always pass `--context kiri`.
- Bridge / tray process: `%LOCALAPPDATA%\Kiri\kiri-win.exe`.
- Kiri's distro is the WSL2 distro `kiri` (minimal Alpine 3.24, root, `/mnt/f` has the F:
  drive). Engine daemon files: `/var/lib/kiri-daemon/.kiri/`, log `/var/log/kiri.log`,
  startup script `/usr/local/bin/kiri-start`, socket
  `/var/lib/kiri-daemon/.kiri/run/docker.sock`.
- Kiri starts stopped in this environment. Window bind-mounts from Windows work directly,
  e.g. `-v "F:\Vscode\projects\apps\projectz-clean:/work"`.
- Kiri lets its VM size be overridden through daemon env vars `KIRI_CPUS` and
  `KIRI_MEMORY_MIB`. For ProjectZ builds use the original values **2 CPUs / 3972 MB**; a
  faster 6 CPU / 8192 MB build is possible but not the requested default. When starting the
  daemon by hand, export them before `nohup /usr/local/bin/kiri daemon` (see
  `kiri-start`). `CARGO_BUILD_JOBS=2` matches the 2-CPU VM.

### Starting Kiri reliably

```powershell
$docker = Join-Path $env:LOCALAPPDATA 'Kiri\bin\docker.exe'
Start-Process (Join-Path $env:LOCALAPPDATA 'Kiri\kiri-win.exe') `
  -ArgumentList '--distro','kiri' -WindowStyle Hidden
# Wake WSL distro + start the engine daemon (waits for the socket).
wsl -d kiri -- sh -c 'rm -f /var/lib/kiri-daemon/.kiri/stopped; /usr/local/bin/kiri-start'
& $docker --context kiri ps -a
```

Gotchas learned the hard way:

- `/var/lib/kiri-daemon/.kiri/stopped` parks the engine: containers fail with
  `Kiri is stopped: press Start in the Kiri window to run containers again`. Remove that
  marker before starting the daemon (as above) to boot the VM.
- Don't run `pkill -f '/usr/local/bin/kiri daemon'` from a `wsl -d kiri -- sh -c ...` whose
  own command line contains that string — it matches and kills the invoking shell. Use a
  script file (see below) or the `[k]iri daemon` pattern.
- PowerShell 5.1 mangles quotes and `$` inside `wsl ... sh -c '...'` and
  `docker exec ... sh -c '...'`. Prefer direct arguments (e.g.
  `docker exec -w /work/src-tauri CONTAINER /root/.cargo/bin/cargo build --bin projectz-gui`)
  or write a script to `%TEMP%` with LF line endings and run it as
  `wsl -d kiri -- sh /mnt/c/Users/<user>/AppData/Local/Temp/script.sh`.
  PowerShell `Set-Content` writes CRLF; BusyBox `sh` treats `\r` as part of paths and breaks.
  Normalize with `.Replace("`r`n", "`n")` if you use here-strings.
- Avoid `2>/dev/null 2>&1` written literally in a PowerShell command string; PowerShell
  parses `2>` itself and errors with "stream already redirected".
- Keep Cargo output out of the Windows side of the repo: run with `CARGO_TARGET_DIR` inside
  the container (e.g. `/build/target`). The project source mount can be read-write; after a
  build check `git status --short` to make sure no generated files changed.

### Cleanup after working

```powershell
Get-Process kiri-win -ErrorAction SilentlyContinue | Stop-Process -Force
wsl --terminate kiri
```

Stopped containers and images persist. Leave the pre-existing user container
`swift_soyinka` (alpine) and the old images alone.

## Existing Kiri images and containers (state on 2026-12-30)

Images:

- `alpine:latest` (3.85 MB) — pre-existing
- `debian:trixie-slim` (29.9 MB) — pre-existing
- `rust:alpine` (354 MB) — pre-existing, Rust 1.100.0 / gcc / musl-dev
- `ubuntu:24.04` (29.8 MB) — pulled for this port

Containers:

- `projectz-ubuntu-build` — **kept, stopped**. Ubuntu 24.04 with the apt build deps above,
  rustup Rust 1.100.0 (minimal) at `/root/.rustup`, cargo cache `/root/.cargo`, build output
  `/build/target` (~3.0 GB), mount `/work` = the project folder. Container env has
  `CARGO_TARGET_DIR=/build/target` and `CARGO_BUILD_JOBS=2`. **Pass
  `-e CARGO_HOME=/root/.cargo -e RUSTUP_HOME=/root/.rustup` on exec**: the container's
  original `CARGO_HOME` env is the unused `/build/cargo-home`.
- `projectz-linux-build` — the temporary `rust:alpine` check container — was removed after
  the Ubuntu build (it was ~7 GB of layers). Recreate only if testing musl again.
- `swift_soyinka` — old user container, leave untouched.

### Rebuild the Ubuntu binary (fast path)

```powershell
$docker = Join-Path $env:LOCALAPPDATA 'Kiri\bin\docker.exe'
& $docker --context kiri start projectz-ubuntu-build
& $docker --context kiri exec -w /work/src-tauri `
  -e CARGO_HOME=/root/.cargo -e RUSTUP_HOME=/root/.rustup `
  -e CARGO_BUILD_JOBS=2 `
  projectz-ubuntu-build /root/.cargo/bin/cargo build --release --bin projectz-gui --features tauri/custom-protocol

$out = 'F:\Vscode\projects\apps\projectz-clean\src-tauri\target\linux-projectz'
New-Item -ItemType Directory -Force $out | Out-Null
& $docker --context kiri cp projectz-ubuntu-build:/build/target/release/projectz-gui "$out\projectz"
```

Use `--release` + `--features tauri/custom-protocol` for a deliverable GUI binary. A debug
build (`cargo build --bin projectz-gui --features tauri/custom-protocol`) also needs the
feature, is ~142 MB instead of ~38–40 MB, and has dev-profile speed. The console binary is
`cargo build --release --bin projectz` (it does not need `custom-protocol`).

- Verified output (0.8.0 release binary): optimized ELF64 PIE, ~37.5–39 MB, interpreter
  `/lib64/ld-linux-x86-64.so.2`, dynamically linked to
  `libwebkit2gtk-4.1.so.0`, `libgtk-3.so.0`, `libjavascriptcoregtk-4.1.so.0`, `libc.so.6`;
  `ldd` inside the container reports no missing libraries. `src-tauri/.gitignore` ignores
  `/target/`, so the copied binary is not tracked.
- The binary embeds the frontend from `dist/`, which was built on Windows. If frontend code
  changed, run `npm run build` on Windows first (Node/npm are not installed in the Ubuntu
  container).
- Release build timing with 2 jobs: ~17.5 min (0.8.0), ~6.5 min with 6 jobs (0.8.0 rebuild).
  Expected warnings: about 14–15 dead-code warnings from Linux-disabled voice/audio/wake
  helpers; no errors. Exit code 0. The `cdylib` target-type warning only appears on musl;
  Ubuntu glibc did not emit it.
- Not yet smoke-tested: the container is headless, so actual GUI startup must be tested on
  the real Ubuntu desktop. Copy the file, `chmod +x projectz`, install runtime libs if
  missing (`libwebkit2gtk-4.1-0`, `libgtk-3-0t64`, `libayatana-appindicator3-1`), and run
  `./projectz`. For a production build use `npm run tauri build -- --bundles deb` on Ubuntu.

### Release asset naming (auto-updater contract)

`src-tauri/src/self_update.rs` checks the GitHub releases list for the current platform.
The repository currently has no CI/publish script, so follow these names manually:

- **Linux asset:** raw ELF containing `linux` and `x86_64`/`amd64`, e.g.
  `projectz_<version>_linux_x86_64_beta` (or without `_beta`). The updater skips `.deb`,
  `.rpm`, `.AppImage`, archives, debug binaries and `.sig/.sha256` files.
- **Windows asset:** NSIS installer ending in `-setup.exe` with `x64` in the name, e.g.
  `projectz_<version>_x64-setup.exe` (Tauri's `npm run tauri build` output).
- **Tags:** `v<version>` for stable releases, `v<version>-linux-beta` for prereleases. The
  updater compares the leading `major.minor.patch` of the tag against `CARGO_PKG_VERSION`;
  the asset's version should be bumped in `Cargo.toml` / `package.json` / `tauri.conf.json`
  so the next beta is offered to the previous one. GitHub's `sha256:` asset digest is
  required and verified before applying.
- **Application:** Windows downloads the setup exe and runs it after the app exits
  (`/P /UPDATE /R`); Linux replaces the running ELF atomically next to the executable and
  restarts it after the old process exits. Update downloads live under
  `<app data>/updates/` (`~/.local/share/com.heart.projectz/updates` on Ubuntu).

### Recreate the Ubuntu container from scratch (if deleted)

```powershell
$docker = Join-Path $env:LOCALAPPDATA 'Kiri\bin\docker.exe'
& $docker --context kiri pull ubuntu:24.04
& $docker --context kiri run -d --name projectz-ubuntu-build -w /work `
  -v "F:\Vscode\projects\apps\projectz-clean:/work" `
  -e CARGO_TARGET_DIR=/build/target -e CARGO_BUILD_JOBS=2 ubuntu:24.04 tail -f /dev/null

& $docker --context kiri exec -e DEBIAN_FRONTEND=noninteractive projectz-ubuntu-build sh -c `
  "apt-get update && apt-get install -y --no-install-recommends build-essential pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev libxdo-dev ca-certificates curl"

& $docker --context kiri exec -e CARGO_HOME=/root/.cargo projectz-ubuntu-build sh -c `
  "curl -sSf https://sh.rustup.rs -o /tmp/rustup-init.sh && sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain 1.100.0 --no-modify-path"
```

Then run the rebuild command above with `-e CARGO_HOME=/root/.cargo
-e RUSTUP_HOME=/root/.rustup`. Rust 1.100.0 matches the toolchain used in the successful
builds; any stable >= 1.95 should work if rustup can fetch it.

## Alpine / musl gotcha (don't repeat this detour)

`rust:alpine` has Rust 1.100.0 for the `x86_64-unknown-linux-musl` host and gcc/musl-dev,
but no pkg-config/make/node/git/curl. After `apk add --no-cache pkgconf webkit2gtk-4.1-dev
libayatana-appindicator-dev dbus-dev` (333 install ops, ~1.1 GB installed, 332 new
packages), this work as a compile check:

- `cargo check --all-targets` exits 0 (same dead-code warnings).
- `cargo build --bin projectz-gui` **fails at link** with
  `ld: cannot find -lgobject-2.0 ... have you installed the static version of ...`
  because Rust's musl target defaults to `crt-static`, so the linker wants static `.a`
  versions of GTK/GLib/WebKit libraries Alpine does not ship.
- Compile-only workaround:
  `cargo rustc --bin projectz-gui -- -C target-feature=-crt-static` (or `RUSTFLAGS`) succeeds
  and links a dynamic-musl ELF (`/lib/ld-musl-x86_64.so.1`, libwebkit2gtk-4.1 etc).
  **That binary will NOT run on Ubuntu** — no musl loader and Alpine library paths. Use the
  Ubuntu container for anything runnable; `rust:alpine` is only a quick musl compile check.

## Disk footprint (for cleanup / reporting)

- Ubuntu build additions: apt deps ~1.1 GB in `/usr`; Rust toolchain `/root/.rustup` 600 MB;
  cargo cache `/root/.cargo` 545 MB; `/build/target` 3.0 GB inside container.
- Kiri's WSL VHDX on `C:` grew from 2.46 GB before any build to 13.74 GB after both builds
  (Alpine container later removed; deleting files inside the distro does not shrink the
  Windows VHDX automatically unless compacted/sparse).
- Remove the Ubuntu container if no longer needed:
  `& "$env:LOCALAPPDATA\Kiri\bin\docker.exe" --context kiri rm -f projectz-ubuntu-build`
  (stop it first if running).
- Full Alpine package install log from the removed container was copied to
  `C:\Users\heart\AppData\Local\Temp\projectz-linux-apk-install.log` (Windows temp; may be
  cleaned).

## Port map (what changed for Linux, for future edits)

- `src-tauri/Cargo.toml`: `reqwest` is target-split — Windows keeps `native-tls`; non-Windows
  uses `rustls-tls`; both share `charset,http2,system-proxy,json,stream,multipart,socks`.
  `cpal` and `ort` moved to `[target.'cfg(windows)'.dependencies]`. `Cargo.lock` was updated
  with the Linux feature graph (rustls/webpki-roots/etc) — keep it.
- `src-tauri/src/audio/stt/capture.rs` and `audio/wake/mod.rs`: cpal / listen / onnx paths
  are Windows-only; Linux has `inputs()` empty, `start()` returning a "not available on
  Linux yet" error, wake auto-start in `lib.rs` removed under `cfg(windows)`.
- Core tools: `ai/tools/terminal.rs` description is `cfg!(windows)`-conditional (`sh` on
  Linux); `panel/terminal.rs` sets a unix process group and kills the process tree via
  `ai::tools::process::kill_tree` on 120 s timeout; `ai/tools/skills.rs` uses `python3` /
  `pwsh` on Linux and rejects `.cmd/.bat/.exe`; `ai/tools/background.rs` tests use `sleep`
  on non-Windows; `file.rs`/`grep.rs` hints are platform-neutral; `ai/tools/mod.rs` exposes
  `process` as `pub(crate)`.
- Optional backend on Linux: `ai/local/engines.rs` list returns installed-only (no catalog
  error) when the platform asset is absent and installs return a clear error;
  `network/install.rs` Tor installer returns a "use your package manager" error;
  `panel/browser.rs` child-webview creation is guarded; `lib.rs` tray build failure is
  logged as a warning instead of aborting startup.
- Frontend: `src/features/platform/isLinux.ts` exports `IS_LINUX` (navigator platform/UA).
  `src/components/settings/settingsPages.ts` defines `LINUX_IN_DEVELOPMENT_VIEWS` and
  `isLinuxInDevelopment()`; `SettingsModal` renders `LinuxUnavailablePage` for those,
  `CommandPalette` filters them, and hooks for endpoint/Tor are disabled on Linux.
  `SystemPage` hides the mic section, `ChatPage` hides the composer mic button, `RightPanel`
  shows a browser placeholder and uses neutral terminal titles, `TerminalTab` uses `$` and
  "Enter shell command", `App.tsx` skips the resident-server polling loop.
- User-facing Linux apt/build steps are in `README.md` under "Build from source → Linux".

## Known warnings / rough edges (non-blocking)

- ~15 dead-code warnings on Linux from audio/voice/wake helpers still compiled for command
  registration (`active`, `identify`, `dot`, `threshold_now`, etc.). Harmless.
- Global shortcut registration and tray behavior on GNOME/Wayland were not runtime-tested;
  startup is protected by making tray construction non-fatal.
- GUI/WebKit runtime was verified only by compile + link + `ldd`; not launched in the
  headless container. First real launch test is on the Ubuntu desktop.

## Quick verification checklist

```powershell
git status --short                                  # source edits only; target binary ignored
npm run build                                       # host: tsc + vite
cd src-tauri; cargo check --all-targets             # host Windows
cargo test --lib                                    # 1090 passed, 5 ignored as of 2026-12-30
```

Linux container checks:

```powershell
$docker = Join-Path $env:LOCALAPPDATA 'Kiri\bin\docker.exe'
& $docker --context kiri exec -w /work/src-tauri `
  -e CARGO_HOME=/root/.cargo -e RUSTUP_HOME=/root/.rustup `
  projectz-ubuntu-build /root/.cargo/bin/cargo check --all-targets
& $docker --context kiri exec projectz-ubuntu-build ldd /build/target/debug/projectz
```

The Linux-port changes were still uncommitted in the working tree as of 2026-12-30; commit
and push them when the user asks. Do not commit the copied binary under
`src-tauri/target/linux-projectz/`.
