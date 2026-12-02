//! Annotated export (AVAssetReader → `annotate::render` per frame →
//! AVAssetWriter) and file clipboard. OWNER: video agent.

use std::path::Path;
use std::sync::atomic::AtomicU32;

use anyhow::Result;

use crate::annotate::Annotation;

/// Writes `src` to `dst` (MP4, H.264) with `annotations` drawn on every
/// frame, in the video's pixel coordinates. With no annotations it copies
/// the file. `progress` is updated with per-mille done (0..=1000). Blocks;
/// call it from a worker thread.
pub fn export_annotated(
    src: &Path,
    dst: &Path,
    annotations: &[Annotation],
    progress: &AtomicU32,
) -> Result<()> {
    let _ = (src, dst, annotations, progress);
    anyhow::bail!("video export is not implemented yet")
}

/// Puts the file itself on the clipboard (as a file URL), so it pastes
/// into Finder, Slack, Mail and the like.
pub fn copy_file_to_clipboard(path: &Path) -> Result<()> {
    let _ = path;
    anyhow::bail!("copying a file is not implemented yet")
}
