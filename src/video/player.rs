//! AVPlayer + AVPlayerItemVideoOutput playback. OWNER: video agent.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{AnyThread, MainThreadMarker};
use objc2_av_foundation::{
    AVPlayer, AVPlayerActionAtItemEnd, AVPlayerItem, AVPlayerItemVideoOutput,
};
use objc2_core_media::{CMTime, CMTimeFlags};

use super::{Frame, av};

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
}

/// Plays a video file without sound and hands out its frames as RGBA.
///
/// Main thread only (AVPlayer is a main-thread class): create it and call
/// every method from the UI thread.
pub struct Player {
    player: Retained<AVPlayer>,
    output: Retained<AVPlayerItemVideoOutput>,
    size: (u32, u32),
    duration: Duration,
}

impl Player {
    /// Opens `path`, paused at the start.
    pub fn open(path: &Path) -> Result<Player> {
        let mtm = MainThreadMarker::new().context("video playback must run on the main thread")?;
        let asset = av::open_asset(path)?;
        let track = av::video_track(&asset)?;
        let attributes = av::bgra_attributes(None);
        // SAFETY: documented constructors and property accessors, used on
        // the main thread (`mtm`); the attributes dictionary has the
        // documented shape.
        let mut player = unsafe {
            let size = track.naturalSize();
            let duration = av::to_duration(asset.duration());
            let item = AVPlayerItem::playerItemWithAsset(&asset, mtm);
            let output = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
                AVPlayerItemVideoOutput::alloc(),
                Some(&attributes),
            );
            item.addOutput(&output);
            let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
            player.setActionAtItemEnd(AVPlayerActionAtItemEnd::Pause);
            Player {
                player,
                output,
                size: (size.width.round() as u32, size.height.round() as u32),
                duration,
            }
        };
        // Makes the output deliver the first frame while paused.
        player.seek(Duration::ZERO);
        Ok(player)
    }

    /// Size of the video in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn position(&self) -> Duration {
        // SAFETY: plain property read.
        av::to_duration(unsafe { self.player.currentTime() }).min(self.duration)
    }

    pub fn is_playing(&self) -> bool {
        // SAFETY: plain property read.
        unsafe { self.player.rate() != 0.0 }
    }

    /// Plays from the current position; at the end it restarts from zero.
    pub fn play(&mut self) {
        // Within a millisecond of the end counts as the end.
        if self.position() + Duration::from_millis(1) >= self.duration {
            self.seek(Duration::ZERO);
        }
        // SAFETY: plain method call on the main thread.
        unsafe { self.player.play() };
    }

    pub fn pause(&mut self) {
        // SAFETY: plain method call on the main thread.
        unsafe { self.player.pause() };
    }

    /// Seeks precisely (frame-accurate), keeping the play/pause state.
    pub fn seek(&mut self, to: Duration) {
        let to = av::to_cmtime(to.min(self.duration));
        let zero = av::cm_zero();
        // SAFETY: plain method call on the main thread with valid times.
        unsafe {
            self.player
                .seekToTime_toleranceBefore_toleranceAfter(to, zero, zero)
        };
    }

    /// The frame for the current position if it changed since the last
    /// call (call once per UI frame); `None` when nothing new is available.
    pub fn poll_frame(&mut self) -> Option<Frame> {
        autoreleasepool(|_| {
            // SAFETY: `mach_absolute_time` has no preconditions; the output
            // calls are plain queries with valid times and a valid
            // out-pointer.
            unsafe {
                let now = i64::try_from(mach_absolute_time()).ok()?;
                let item_time = self.output.itemTimeForMachAbsoluteTime(now);
                if !av::is_valid(item_time) || !self.output.hasNewPixelBufferForItemTime(item_time)
                {
                    return None;
                }
                let mut shown = CMTime {
                    value: 0,
                    timescale: 0,
                    flags: CMTimeFlags::empty(),
                    epoch: 0,
                };
                let buffer = self
                    .output
                    .copyPixelBufferForItemTime_itemTimeForDisplay(item_time, &mut shown)?;
                let locked = av::Locked::new(&buffer, true).ok()?;
                let time = if av::is_valid(shown) {
                    shown
                } else {
                    item_time
                };
                Some(Frame {
                    width: locked.width as u32,
                    height: locked.height as u32,
                    rgba: locked.to_rgba(),
                    time: av::to_duration(time),
                })
            }
        })
    }
}
