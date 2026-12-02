//! AVPlayer + AVPlayerItemVideoOutput playback. OWNER: video agent.

use std::path::Path;
use std::time::Duration;

use anyhow::Result;

use super::Frame;

pub struct Player {
    _private: (),
}

impl Player {
    /// Opens `path`, paused at the start.
    pub fn open(path: &Path) -> Result<Player> {
        let _ = path;
        anyhow::bail!("video playback is not implemented yet")
    }
    /// Size of the video in pixels.
    pub fn size(&self) -> (u32, u32) {
        (0, 0)
    }
    pub fn duration(&self) -> Duration {
        Duration::ZERO
    }
    pub fn position(&self) -> Duration {
        Duration::ZERO
    }
    pub fn is_playing(&self) -> bool {
        false
    }
    /// Plays from the current position; at the end it restarts from zero.
    pub fn play(&mut self) {}
    pub fn pause(&mut self) {}
    /// Seeks precisely (frame-accurate), keeping the play/pause state.
    pub fn seek(&mut self, to: Duration) {
        let _ = to;
    }
    /// The frame for the current position if it changed since the last
    /// call (call once per UI frame); `None` when nothing new is available.
    pub fn poll_frame(&mut self) -> Option<Frame> {
        None
    }
}
