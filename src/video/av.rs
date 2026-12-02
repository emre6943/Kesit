//! AVFoundation / CoreVideo plumbing shared by playback and export: assets,
//! time conversion, BGRA pixel buffers.

use std::path::Path;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetTrack, AVMediaTypeVideo, AVURLAsset, AVURLAssetPreferPreciseDurationAndTimingKey,
};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::{CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferPool,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString, NSURL};

/// How long to wait for AVFoundation to load an asset's tracks or to finish
/// writing a file.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Converts a CoreVideo/CoreFoundation string key to the bridged NSString.
fn cf_key(key: &CFString) -> &NSString {
    // SAFETY: CFString and NSString are toll-free bridged; the reference
    // keeps the same lifetime.
    unsafe { &*(key as *const CFString).cast::<NSString>() }
}

/// Pixel buffer attributes asking for 32-bit BGRA, optionally of a fixed
/// size.
pub fn bgra_attributes(size: Option<(u32, u32)>) -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: the extern statics are immutable constants provided by
    // CoreVideo.
    let (format_key, width_key, height_key) = unsafe {
        (
            cf_key(kCVPixelBufferPixelFormatTypeKey),
            cf_key(kCVPixelBufferWidthKey),
            cf_key(kCVPixelBufferHeightKey),
        )
    };
    let mut keys = vec![format_key];
    let mut values = vec![NSNumber::new_u32(kCVPixelFormatType_32BGRA)];
    if let Some((w, h)) = size {
        keys.extend([width_key, height_key]);
        values.extend([NSNumber::new_u32(w), NSNumber::new_u32(h)]);
    }
    let values: Vec<&AnyObject> = values.iter().map(|v| v.as_ref()).collect();
    NSDictionary::from_slices(&keys, &values)
}

pub fn file_url(path: &Path) -> Result<Retained<NSURL>> {
    let absolute =
        std::path::absolute(path).with_context(|| format!("resolving {}", path.display()))?;
    NSURL::from_file_path(&absolute)
        .with_context(|| format!("making a file URL for {}", absolute.display()))
}

/// Opens `path` as an asset with precise timing (exact duration, accurate
/// seeks).
pub fn open_asset(path: &Path) -> Result<Retained<AVURLAsset>> {
    ensure!(path.is_file(), "{} is not a file", path.display());
    let url = file_url(path)?;
    // SAFETY: the key is an immutable AVFoundation constant; the options
    // dictionary has the documented NSString → NSNumber shape.
    unsafe {
        let precise = NSNumber::new_bool(true);
        let options = NSDictionary::from_slices(
            &[AVURLAssetPreferPreciseDurationAndTimingKey],
            &[precise.as_ref() as &AnyObject],
        );
        Ok(AVURLAsset::URLAssetWithURL_options(&url, Some(&options)))
    }
}

/// The asset's first video track, loaded asynchronously and waited for.
/// Never call it from a thread that AVFoundation needs to call back on
/// (it calls back on its own queue, so any thread is fine in practice).
pub fn video_track(asset: &AVURLAsset) -> Result<Retained<AVAssetTrack>> {
    let (tx, rx) = mpsc::sync_channel::<Result<Retained<AVAssetTrack>, String>>(1);
    let handler = RcBlock::new(
        move |tracks: *mut NSArray<AVAssetTrack>, error: *mut NSError| {
            // SAFETY: AVFoundation passes either a valid array or null, and an
            // error or null, both valid for the duration of the call.
            let result = match unsafe { tracks.as_ref() } {
                Some(tracks) => tracks
                    .firstObject()
                    .ok_or_else(|| "the file has no video track".to_owned()),
                None => Err(unsafe { error.as_ref() }
                    .map(|e| e.localizedDescription().to_string())
                    .unwrap_or_else(|| "unknown error".to_owned())),
            };
            let _ = tx.try_send(result);
        },
    );
    // SAFETY: AVMediaTypeVideo is an immutable constant; the handler only
    // touches a channel sender, which is safe to use from another thread.
    unsafe {
        let video = AVMediaTypeVideo.context("AVMediaTypeVideo is missing")?;
        asset.loadTracksWithMediaType_completionHandler(video, &handler);
    }
    rx.recv_timeout(LOAD_TIMEOUT)
        .map_err(|_| anyhow!("timed out loading the video track"))?
        .map_err(|e| anyhow!("loading the video track: {e}"))
}

pub fn is_valid(t: CMTime) -> bool {
    t.flags.contains(CMTimeFlags::Valid)
        && !t.flags.intersects(
            CMTimeFlags::PositiveInfinity | CMTimeFlags::NegativeInfinity | CMTimeFlags::Indefinite,
        )
        && t.timescale > 0
}

/// Converts a valid, non-negative CMTime to a Duration (invalid → zero).
pub fn to_duration(t: CMTime) -> Duration {
    if !is_valid(t) || t.value <= 0 {
        return Duration::ZERO;
    }
    let scale = t.timescale as u128;
    let nanos = t.value as u128 * 1_000_000_000 / scale;
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// Converts a Duration to a CMTime with nanosecond resolution.
pub fn to_cmtime(d: Duration) -> CMTime {
    let nanos = i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
    CMTime {
        value: nanos,
        timescale: 1_000_000_000,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    }
}

/// `CMTime` zero, without touching the extern static.
pub fn cm_zero() -> CMTime {
    to_cmtime(Duration::ZERO)
}

/// BGRA rows (each `stride` bytes, possibly padded) → tightly packed RGBA
/// with opaque alpha.
pub fn bgra_to_rgba(src: &[u8], stride: usize, width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 4];
    for (row, dst) in out.chunks_exact_mut(width * 4).enumerate() {
        let start = row * stride;
        let Some(src) = src.get(start..start + width * 4) else {
            break;
        };
        for (d, s) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0)
        {
            *d = [s[2], s[1], s[0], 255];
        }
    }
    out
}

/// Tightly packed RGBA → BGRA rows of `stride` bytes; padding is left as is.
pub fn rgba_to_bgra(src: &[u8], width: usize, dst: &mut [u8], stride: usize) {
    for (row, src) in src.chunks_exact(width * 4).enumerate() {
        let start = row * stride;
        let Some(dst) = dst.get_mut(start..start + width * 4) else {
            break;
        };
        for (d, s) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0)
        {
            *d = [s[2], s[1], s[0], 255];
        }
    }
}

/// A locked BGRA pixel buffer; unlocks on drop.
pub struct Locked<'a> {
    buffer: &'a CVPixelBuffer,
    flags: CVPixelBufferLockFlags,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    base: NonNull<u8>,
}

impl<'a> Locked<'a> {
    pub fn new(buffer: &'a CVPixelBuffer, read_only: bool) -> Result<Locked<'a>> {
        let format = CVPixelBufferGetPixelFormatType(buffer);
        ensure!(
            format == kCVPixelFormatType_32BGRA,
            "unexpected pixel format {format:#x} (want BGRA)"
        );
        let flags = if read_only {
            CVPixelBufferLockFlags::ReadOnly
        } else {
            CVPixelBufferLockFlags::empty()
        };
        // SAFETY: `buffer` is a valid pixel buffer; the lock is paired with
        // the unlock in `Drop`.
        let status = unsafe { CVPixelBufferLockBaseAddress(buffer, flags) };
        if status != kCVReturnSuccess {
            bail!("locking a pixel buffer failed ({status})");
        }
        let locked = Locked {
            buffer,
            flags,
            width: CVPixelBufferGetWidth(buffer),
            height: CVPixelBufferGetHeight(buffer),
            stride: CVPixelBufferGetBytesPerRow(buffer),
            base: NonNull::dangling(),
        };
        let base = NonNull::new(CVPixelBufferGetBaseAddress(buffer).cast::<u8>())
            .context("pixel buffer has no base address")?;
        ensure!(
            locked.stride >= locked.width * 4,
            "pixel buffer rows are too short"
        );
        Ok(Locked { base, ..locked })
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: while locked, the base address points to `stride * height`
        // readable bytes owned by the buffer.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr(), self.stride * self.height) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        debug_assert!(!self.flags.contains(CVPixelBufferLockFlags::ReadOnly));
        // SAFETY: as in `bytes`; the buffer was locked for writing and
        // `&mut self` makes this the only view.
        unsafe { std::slice::from_raw_parts_mut(self.base.as_ptr(), self.stride * self.height) }
    }

    /// The pixels as packed RGBA.
    pub fn to_rgba(&self) -> Vec<u8> {
        bgra_to_rgba(self.bytes(), self.stride, self.width, self.height)
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: paired with the successful lock in `new`.
        unsafe { CVPixelBufferUnlockBaseAddress(self.buffer, self.flags) };
    }
}

/// A fresh buffer from `pool`.
pub fn pool_buffer(pool: &CVPixelBufferPool) -> Result<CFRetained<CVPixelBuffer>> {
    let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
    // SAFETY: `out` is a valid out-pointer; on success it receives a +1
    // reference, which `CFRetained::from_raw` takes over.
    unsafe {
        let status = CVPixelBufferPool::create_pixel_buffer(None, pool, NonNull::from(&mut out));
        if status != kCVReturnSuccess {
            bail!("getting a pixel buffer from the pool failed ({status})");
        }
        let out = NonNull::new(out).context("the pool returned no pixel buffer")?;
        Ok(CFRetained::from_raw(out))
    }
}

/// Describes an NSError for an anyhow message.
pub fn describe(error: Option<Retained<NSError>>) -> String {
    error
        .map(|e| e.localizedDescription().to_string())
        .unwrap_or_else(|| "unknown error".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_rgba_round_trip_respects_stride() {
        // 2×2 pixels, rows padded to 12 bytes.
        let stride = 12;
        let mut bgra = vec![0xAAu8; stride * 2];
        bgra[0..8].copy_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0]);
        bgra[12..20].copy_from_slice(&[7, 8, 9, 0, 10, 11, 12, 0]);
        let rgba = bgra_to_rgba(&bgra, stride, 2, 2);
        assert_eq!(
            rgba,
            [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]
        );
        let mut back = vec![0xAAu8; stride * 2];
        rgba_to_bgra(&rgba, 2, &mut back, stride);
        assert_eq!(&back[0..8], &[1, 2, 3, 255, 4, 5, 6, 255]);
        assert_eq!(&back[8..12], &[0xAA; 4], "padding untouched");
        assert_eq!(&back[12..20], &[7, 8, 9, 255, 10, 11, 12, 255]);
    }

    #[test]
    fn cmtime_conversions() {
        let t = to_cmtime(Duration::from_millis(1500));
        assert!(is_valid(t));
        assert_eq!(to_duration(t), Duration::from_millis(1500));
        let t = CMTime {
            value: 1,
            timescale: 30,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        assert_eq!(to_duration(t), Duration::from_nanos(33_333_333));
        let invalid = CMTime {
            value: 5,
            timescale: 1,
            flags: CMTimeFlags::empty(),
            epoch: 0,
        };
        assert!(!is_valid(invalid));
        assert_eq!(to_duration(invalid), Duration::ZERO);
    }
}
