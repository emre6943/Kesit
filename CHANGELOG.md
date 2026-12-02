# Changelog

All notable changes to this project are documented in this file. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-02

### Added

- Fill tool (`F`): click inside a rectangle, ellipse or pen loop to fill it with the current
  colour; click again with the same colour to remove the fill.
- Screen recording (macOS): right-drag on the capture overlay records that region of one
  monitor (a right click records the whole monitor) to MP4, without audio. A small control shows
  the elapsed time with pause/resume and stop; it and the dashed frame around the region are not
  in the video. Stop opens the viewer: the editor with a playback bar (Space plays and pauses,
  drag to seek), where annotations are drawn over the whole clip and burned into every frame on
  Copy (the file goes on the clipboard) or Save (`Kesit Recording … .mp4`).
- `kesit view <video>` opens the viewer on an existing recording.

### Changed

- A single click in the capture overlay, without dragging, takes the whole monitor it lands on
  (a double-click was needed before).

## [0.2.0] - 2026-11-30

- Capture freezes every monitor, not only the one under the cursor: select on any of them, or
  drag across monitors to get one stitched image (scaled to the sharpest monitor it covers).
  Enter or a double-click takes the whole monitor the pointer is on; the editor opens on the
  monitor where the selection ended.

## [0.1.0] - 2026-11-27

### Added

- First public release for macOS 14 or later (universal: Apple Silicon and Intel) and Linux
  (x86_64).
- Tray daemon with a global hotkey (`Cmd+Shift+S` on macOS, `Ctrl+Shift+S` on Linux).
- Capture of the monitor under the cursor with a frozen-screen selection overlay.
- Editor with arrow, rectangle, ellipse, pen, highlighter, text and pixelate tools; every
  annotation stays editable, with undo and redo.
- Copy to the clipboard or save a timestamped PNG at the full capture resolution.
- `kesit edit <image>` to annotate existing images.
- Settings window: hotkey, save folder, close and reveal behaviour, launch at login.
- Release packages: a signed universal `Kesit.app` (zip and dmg), a Linux tarball, `SHA256SUMS`,
  a Homebrew cask and an install script.

[Unreleased]: https://github.com/emre6943/Kesit/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/emre6943/Kesit/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/emre6943/Kesit/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/emre6943/Kesit/releases/tag/v0.1.0
