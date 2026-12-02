//! ScreenCaptureKit → AVAssetWriter recorder (H.264 MP4, no audio).
//! OWNER: engine agent. Public API below is the contract; keep it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;

use super::RecordTarget;

/// A recording in progress. Dropping it without `stop` discards the file.
pub struct Recorder {
    _private: (),
}

impl Recorder {
    /// Starts recording `target` into the MP4 file `out` (overwritten).
    /// The calling process's own windows are excluded from the video.
    /// Fails with a readable message when Screen Recording permission is
    /// missing.
    pub fn start(target: &RecordTarget, out: &Path) -> Result<Recorder> {
        let _ = (target, out);
        anyhow::bail!("screen recording is not implemented yet")
    }

    /// Stops adding frames; the video has no gap where the pause was.
    pub fn pause(&self) {}

    pub fn resume(&self) {}

    pub fn is_paused(&self) -> bool {
        false
    }

    /// Recorded time so far, without paused spans.
    pub fn elapsed(&self) -> Duration {
        Duration::ZERO
    }

    /// Finishes the file and returns its path. Blocks until it is written.
    pub fn stop(self) -> Result<PathBuf> {
        anyhow::bail!("screen recording is not implemented yet")
    }
}
