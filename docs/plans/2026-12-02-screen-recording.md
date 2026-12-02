---
title: Screen recording with an annotation viewer
date: 2026-12-02
status: in-progress
---

# Screen recording with an annotation viewer

## Problem frame
Kesit only takes stills. A right-drag on the capture overlay should record the selected region
instead, with a minimal stop / pause-resume control, then open the clip in a viewer where the
editor's drawing tools add a static layer burned into every frame of the exported video.

## Scope
- In: right-drag (right-click without drag = whole monitor) starts recording; control window with
  stop, pause/resume, elapsed time, excluded from the video; dashed click-through frame around the
  region; viewer with play/pause and a scrub bar; annotations shown on every frame; Copy (file
  URL on the clipboard) and Save (MP4 into the save folder).
- Out: trimming/cutting, timed annotations, audio, webcam, GIF, Linux recording (clear error).

## Key decisions
- macOS-native stack through objc2 bindings: ScreenCaptureKit `SCStream` → `AVAssetWriter`
  (H.264, MP4). Own process excluded via `SCContentFilter` excluding our `SCRunningApplication`.
  Pause drops frames and shifts later timestamps so the file has no gap.
- One region on one monitor; a drag across monitors is clamped to the monitor where it started.
- Export re-encodes: `AVAssetReader` (BGRA) → `annotate::render` per frame (same rasteriser as PNG
  export, so pixelate works per frame) → `AVAssetWriter`. No annotations → plain file copy.
- Viewer = the editor in video mode: the canvas texture is replaced by the current player frame;
  `AVPlayer` + `AVPlayerItemVideoOutput` deliver frames.
- Recording flow runs in the `kesit capture` process after the overlay closes (overlay lock
  released first), like overlay → editor today.

## Units
- U1 Engine (`src/record/engine.rs`): `Recorder::{start, pause, resume, is_paused, elapsed, stop}`.
- U2 Video (`src/video/`): `Player`, `export_annotated`, `copy_file_to_clipboard`.
- U3 UI: overlay right-drag (`src/capture.rs`), control + frame windows (`src/record/control.rs`),
  editor video mode (`src/editor/`), docs.

## Verification
- Unit tests for pure parts (timestamp shifting, region clamping, control placement, overlay
  right-drag → record target, editor video-mode state).
- Manual on macOS: record 10 s with a pause, the control is absent from the clip, annotate,
  Save and Copy produce a playable MP4 with the drawing on every frame.
