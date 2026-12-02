//! Screen recording: a right-drag on the capture overlay records the
//! selected region. A small control window (stop, pause/resume, elapsed time)
//! sits outside the region and is excluded from the video; on stop the
//! clip opens in the viewer (`crate::editor` in video mode).
//!
//! macOS only for now: the engine uses ScreenCaptureKit + AVAssetWriter.

mod control;
#[cfg(target_os = "macos")]
pub mod engine;

pub(crate) use control::format_elapsed;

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

/// `Kesit Recording YYYY-MM-DD at HH.MM.SS.mp4`, the name of a recording
/// and of a saved video.
pub fn file_name(time: jiff::civil::DateTime) -> String {
    time.strftime("Kesit Recording %Y-%m-%d at %H.%M.%S.mp4")
        .to_string()
}

/// Records `target` until the user stops, then opens the viewer on the clip.
/// Fails with a readable message on platforms without a recorder.
pub fn run(target: RecordTarget, config: Config) -> Result<()> {
    control::run(target, config)
}

/// Debug builds only: shows the recording control around a region of the
/// primary monitor with a simulated recorder, so the control can be
/// inspected (`KESIT_DEBUG_SHOT`) without recording.
#[cfg(debug_assertions)]
pub fn demo_control() -> Result<()> {
    control::demo()
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_name_is_readable_and_sortable() {
        let t = jiff::civil::date(2026, 12, 2).at(9, 5, 7, 0);
        assert_eq!(
            super::file_name(t),
            "Kesit Recording 2026-12-02 at 09.05.07.mp4"
        );
    }
}
