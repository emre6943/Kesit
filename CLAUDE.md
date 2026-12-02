# Kesit

Screenshot + annotation tool. Rust (MSRV 1.95, set by egui 0.37), one crate, one binary `kesit`,
macOS 14+ (primary; universal release builds) and Linux. No Windows. Public repo: no personal
names, machine paths, signing identities or team IDs in tracked files.

## Stack

- Daemon: `tao` event loop + `tray-icon` + `global-hotkey`, no GPU context. Single instance via
  `std::fs::File::try_lock` on `<runtime-or-cache dir>/kesit/daemon.lock` (dir 0700, file 0600;
  never `/tmp`).
- Capture + editor + settings: `eframe`/`egui` 0.37 with the `glow` backend, each in a child
  process (`kesit capture`, `kesit edit <png>`, `kesit view <mp4>`, `kesit settings`). Capture
  runs eframe windows in sequence in one process (overlay, then editor; or overlay, recording
  control, viewer) — eframe keeps the winit event loop between `run_native` calls. Each hotkey press spawns a new capture process; `capture` holds
  `overlay.lock` (`src/lock.rs`) only while grabbing + selecting, so editors never block a capture.
- Screen grab `xcap` (macOS: `CGWindowListCreateImage`), export `tiny-skia` + `ab_glyph`
  (Ubuntu-Light from `epaint_default_fonts`, the font egui draws with), clipboard `arboard`,
  folder picker `rfd`, timestamps `jiff`, macOS window tweaks via `objc2-app-kit`. The login item
  (LaunchAgent / XDG autostart) is written by `src/autostart.rs` itself, with escaping.

## Layout

| File | Role |
|---|---|
| `src/main.rs` | Argument dispatch |
| `src/daemon.rs` | Tray, hotkey, child processes, config reload (settings exit + 5 s mtime poll) |
| `src/capture.rs` | Grab of every monitor, one overlay window per monitor, stitching the selection; right-drag → `RecordTarget` |
| `src/editor/` | Annotation editor: `mod.rs` (state, shortcuts, copy/save), `canvas.rs` (painting, pointer, text field), `toolbar.rs`, `video.rs` (video mode = the recording viewer: `Playback` trait, playback bar, export jobs), `tests.rs` (headless egui frames) |
| `src/record/` | Screen recording (macOS): `mod.rs` (`RecordTarget`, `recordings_dir`, `run`), `engine.rs` (ScreenCaptureKit → AVAssetWriter `Recorder`), `control.rs` (control pill + dashed frame windows, placement math) |
| `src/video/` | macOS video: `player.rs` (AVPlayer frames for the viewer), `export.rs` (annotated MP4 export, file clipboard) |
| `src/annotate.rs` | Annotation model, shared geometry, pixelate, text metrics, full-resolution rasteriser |
| `src/shapes.rs` | Hit-testing, handles, move/resize geometry, undo history (pure, tested) |
| `src/icons.rs` | Toolbar icons drawn with the egui painter |
| `src/lock.rs` | Daemon and overlay file locks |
| `src/geometry.rs` | Selection → per-monitor crops (`stitch`), window sizing (pure, tested) |
| `src/platform.rs` | Cursor position, NSWindow level/frame/activation (macOS), X11 pointer (Linux) |
| `src/settings.rs`, `src/config.rs`, `src/hotkey.rs`, `src/autostart.rs`, `src/export.rs` | As named |

## Commands

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
./scripts/bundle-macos.sh [--universal] [--version X.Y.Z]   # dist/Kesit.app, hardened runtime
./scripts/package-macos.sh X.Y.Z   # dist/Kesit-X.Y.Z-macos-universal.{zip,dmg}
./scripts/install-linux.sh    # Linux only; builds from source, or installs the binary beside it
cargo deny check              # licences, advisories, sources (deny.toml)
shellcheck scripts/*.sh && actionlint
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy `-D warnings` and tests on macOS and Ubuntu, plus
cargo-deny and shellcheck. Actions are pinned to commit SHAs (Dependabot updates them).

## Release

`.github/workflows/release.yml`: a `vX.Y.Z` tag (must equal `Cargo.toml`'s version) builds the
universal app with `bundle-macos.sh --universal`, `package-macos.sh` (zip + dmg) and
`package-linux.sh` (tarball on ubuntu-24.04), writes `SHA256SUMS` and publishes a GitHub Release
with the `CHANGELOG.md` section as notes. `workflow_dispatch` is a dry run that only uploads
artifacts. Signing uses the secrets `MACOS_CERTIFICATE_P12`, `MACOS_CERTIFICATE_PASSWORD`,
`MACOS_SIGN_IDENTITY`; notarization `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`
(`scripts/notarize-macos.sh`). Without them the build is ad-hoc signed, not notarized, with a
warning. After a release, `scripts/update-cask.sh X.Y.Z` fills `packaging/homebrew/Casks/kesit.rb`,
which is copied to the separate `homebrew-tap` repo. `scripts/install.sh` is the curl installer.

Linux can be built and type-checked from a Mac in Docker (`rust:1.95-slim-bookworm` plus the apt packages
in README.md; mount the repo read-only and set `CARGO_TARGET_DIR=/tmp/target`).

## Gotchas

- **Screen Recording permission is tied to the code signature.** The bundle is ad-hoc signed, so
  every rebuild changes the cdhash and macOS may re-prompt or silently capture only the wallpaper
  and menu bar. Remove and re-add Kesit in System Settings → Privacy & Security → Screen & System
  Audio Recording, then restart the daemon. When launched from a terminal, the permission belongs
  to the terminal app, not Kesit.
- **Minimum macOS is 14:** `platform.rs` calls `NSApplication::activate` (macOS 14+, no
  fallback). Keep `LSMinimumSystemVersion`, `MACOSX_DEPLOYMENT_TARGET` (both in
  `bundle-macos.sh`), the cask's `depends_on macos:` and the README in step.
- **Hardened runtime, no entitlements:** screen capture is a TCC permission, GL is a system
  framework, `open`/`xdg-open` are child processes, not Apple Events. Adding JIT, dlopen of
  unsigned libraries or Apple Events would need an entitlements file.
- **`CGWindowListCreateImage` is deprecated** (macOS 14+); xcap 0.9 still uses it. If a future
  macOS drops it, capture needs ScreenCaptureKit.
- **Never initialise egui/GL in the daemon** — it must stay near zero CPU (~12 MB footprint, one
  wakeup per 5 s config poll). All UI lives in child processes.
- **Overlay must cover the menu bar and Dock:** `platform::setup_overlay_window` sets
  `NSScreenSaverWindowLevel` and the screen frame directly; eframe's `AlwaysOnTop` is only
  `NSFloatingWindowLevel`. Focus/activation happens from the second frame, after eframe has shown
  the painted window.
- **One overlay window per monitor:** a window cannot span displays when "Displays have separate
  Spaces" is on. The cursor's monitor is the root viewport (it takes focus); the others are
  immediate viewports, found for the NSWindow tweaks by their title (`Kesit overlay N`). A drag
  stays with the window that got the press, whose positions run past its edges, so selections
  are kept in global logical points. Non-key overlays show the arrow cursor until clicked
  (AppKit cursor rects only apply to the key window).
- **Child windows use the Accessory activation policy** (no Dock icon). They are activated
  explicitly with `NSApplication::activate`; if focus ever fails, Esc will not reach the overlay
  until it is clicked.
- **Clipboard shortcuts are egui's** (`clipboard_shortcuts` stays on): Cmd/Ctrl+C arrives as
  `Event::Copy`, which the editor treats as "copy image" only when no text is being edited;
  Cmd/Ctrl+V reaches the text field as `Event::Paste`.
- **Text field focus is owned by the editor**: `SurrenderFocusOn::Never` plus `request_focus` every
  frame while a draft exists. With egui's default, the click that creates the field is attributed
  to the canvas, so its release "clicks elsewhere", the field loses focus and the empty draft is
  committed (dropped) at once.
- **egui's modifier matching ignores an extra Shift** (`consume_key(NONE, Enter)` also eats
  Shift+Enter); check the Shift variant first or use `editor::consume_exact`.
- **Textures are created from a frame**, not in the app creator: only then does egui know the
  renderer's max texture side (2048 before that, which trips a debug assertion on Retina). The
  pixelated copy is only made once a pixelate annotation exists (~12 ms on a Retina frame).
- **No idle repaints:** the editor and overlay tests assert `repaint_delay == MAX` when idle.
  Viewport commands count as repaint requests, so never send one every frame (see the toolbar's
  `requested_width`).
- **UI checks without stealing focus:** debug builds honour `KESIT_DEBUG_SHOT=<png>` (render,
  write the frame, close; never activates), `KESIT_DEBUG_THEME=light|dark`,
  `KESIT_DEBUG_DEMO=select|text|fill|video`. Do not drive the real mouse/keyboard on a machine in use.
- **Annotations are stored in image pixels**; stroke widths are screen points × capture scale, so
  preview and export share geometry. Keep `editor::canvas::paint` and `annotate::render` in step.
- **Autostart is only written from an `.app` bundle on macOS** (and never from `target/`), so dev
  runs do not point the LaunchAgent at a build directory.
- **Linux clipboard:** the X11/Wayland clipboard dies with its owner, so Copy pipes the raw image
  (stdin, no temp file) to a detached `kesit __clipboard-hold` that serves it until another app
  takes the clipboard.
- **Untrusted input limits:** `kesit edit` decodes by content with 16384 px / 512 MiB limits;
  the config file is read up to 64 KiB and a relative `save_dir` falls back to the default; saves
  use `File::create_new`, so nothing is overwritten or written through a symlink.
- **Recording is macOS-only** (`record::run` and the viewer fail with a clear error elsewhere).
  The recorder excludes every window of its own process, so the control pill and the dashed
  frame (both eframe windows of the `kesit capture` process) never appear in the video; keep any
  new recording UI in that process. Flow: overlay closes and releases `overlay.lock` → `Recorder`
  starts → control window until Stop → `Recorder::stop` → `editor::run_video` (third `run_native`
  in the process). The viewer polls `Player::poll_frame` once per UI frame and only repaints while
  playing, exporting or waiting for a frame. Debug builds: `kesit __control-demo` shows the pill
  with a simulated recorder; `KESIT_DEBUG_DEMO=video` with `kesit edit` shows the viewer.
  Recordings and exports must carry BT.709 colour tags (and the stream captures in sRGB):
  untagged H.264 plays back visibly shifted. `AVPlayer` needs the main thread with its run loop
  running, so `tests/video_player.rs` is a `harness = false` test.
- **Wayland:** no global hotkeys and no global cursor position (the primary monitor is captured);
  bind a desktop shortcut to `kesit capture`.
