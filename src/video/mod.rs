//! Video playback, annotated export and file clipboard (macOS only).
//! OWNER: video agent. Public API below is the contract; keep it.

#[cfg(target_os = "macos")]
// Not wired into the UI yet (the editor's video mode will use it); drop
// these allows once it is.
#[allow(dead_code)]
mod av;
#[cfg(target_os = "macos")]
#[allow(dead_code)]
mod player;
#[cfg(target_os = "macos")]
#[allow(unused_imports)]
pub use player::Player;

#[cfg(target_os = "macos")]
#[allow(dead_code)]
mod export;
#[cfg(target_os = "macos")]
#[allow(unused_imports)]
pub use export::{copy_file_to_clipboard, export_annotated};

#[allow(dead_code)] // see the note above
/// One decoded video frame, straight RGBA, `width * height * 4` bytes.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Presentation time of this frame.
    pub time: std::time::Duration,
}
