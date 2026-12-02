//! Screen recording: a right-drag on the capture overlay records the
//! selected region. A small control window (stop, pause/resume, elapsed time)
//! sits outside the region and is excluded from the video; on stop the
//! clip opens in the viewer (`crate::editor` in video mode).
//!
//! macOS only for now: the engine uses ScreenCaptureKit + AVAssetWriter.

#[cfg(target_os = "macos")]
pub mod engine;
mod control;

use std::path::PathBuf;

use anyhow::Result;

use crate::config::Config;
use crate::platform::ScreenRect;

/// What to record: a rectangle on one monitor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecordTarget {
    /// The region in global logical points (the same space as
    /// `capture::MonitorShot::screen`), inside a single monitor.
    pub rect: ScreenRect,
    /// The monitor the region is on, in global logical points.
    pub monitor: ScreenRect,
    /// Physical pixels per logical point on that monitor.
    pub scale: f32,
}

/// Where recordings are written before they are saved: `<cache>/kesit/recordings/`.
pub fn recordings_dir() -> Result<PathBuf> {
    let base = dirs::cache_dir().ok_or_else(|| anyhow::anyhow!("no cache directory"))?;
    let dir = base.join("kesit").join("recordings");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Records `target` until the user stops, then opens the viewer on the clip.
pub fn run(target: RecordTarget, config: Config) -> Result<()> {
    control::run(target, config)
}
