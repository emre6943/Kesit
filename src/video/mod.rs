//! Video playback, annotated export and file clipboard (macOS only).
//! OWNER: video agent. Public API below is the contract; keep it.

#[cfg(target_os = "macos")]
mod player;
#[cfg(target_os = "macos")]
pub use player::Player;

#[cfg(target_os = "macos")]
mod export;
#[cfg(target_os = "macos")]
pub use export::{copy_file_to_clipboard, export_annotated};

/// One decoded video frame, straight RGBA, `width * height * 4` bytes.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Presentation time of this frame.
    pub time: std::time::Duration,
}
