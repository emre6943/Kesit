//! Annotated export (AVAssetReader → `annotate::render` per frame →
//! AVAssetWriter) and file clipboard.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use block2::RcBlock;
use image::RgbaImage;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{NSPasteboard, NSPasteboardWriting};
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderStatus, AVAssetReaderTrackOutput, AVAssetWriter,
    AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus, AVFileTypeMPEG4,
    AVMediaTypeVideo, AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPrimariesKey, AVVideoColorPropertiesKey,
    AVVideoCompressionPropertiesKey, AVVideoHeightKey, AVVideoTransferFunction_ITU_R_709_2,
    AVVideoTransferFunctionKey, AVVideoWidthKey, AVVideoYCbCrMatrix_ITU_R_709_2,
    AVVideoYCbCrMatrixKey,
};
use objc2_core_media::CMTime;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

use super::av;
use crate::annotate::{self, Annotation};

/// Writes `src` to `dst` (MP4, H.264) with `annotations` drawn on every
/// frame, in the video's pixel coordinates. With no annotations it copies
/// the file. `progress` is updated with per-mille done (0..=1000). Blocks;
/// call it from a worker thread.
///
/// Never overwrites: fails if `dst` exists. The file is written next to
/// `dst` under a temporary name and moved into place at the end.
pub fn export_annotated(
    src: &Path,
    dst: &Path,
    annotations: &[Annotation],
    progress: &AtomicU32,
) -> Result<()> {
    progress.store(0, Ordering::Relaxed);
    ensure!(!dst.exists(), "{} already exists", dst.display());
    let temp = TempFile::next_to(dst)?;
    if annotations.is_empty() {
        std::fs::copy(src, &temp.path)
            .with_context(|| format!("copying {} to {}", src.display(), temp.path.display()))?;
    } else {
        transcode(src, &temp.path, annotations, progress)?;
    }
    temp.persist(dst)?;
    progress.store(1000, Ordering::Relaxed);
    Ok(())
}

/// A file in a private, freshly created directory next to the destination
/// (mode 0700, unique name, `create_dir` fails rather than reusing one), so
/// no other user can plant a link at the path the writer opens. The
/// directory is removed on drop unless the file was persisted.
struct TempFile {
    dir: PathBuf,
    /// The file inside `dir`; it does not exist until written.
    path: PathBuf,
}

impl TempFile {
    fn next_to(dst: &Path) -> Result<TempFile> {
        use std::os::unix::fs::DirBuilderExt as _;
        use std::sync::atomic::AtomicU64;
        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let parent = dst
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = dst
            .file_name()
            .context("the destination has no file name")?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        for _ in 0..16 {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!(
                ".kesit-export-{}-{nanos:x}-{n}",
                std::process::id()
            ));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    let path = dir.join(name);
                    return Ok(TempFile { dir, path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("creating a temporary folder in {}", parent.display())
                    });
                }
            }
        }
        bail!("cannot create a temporary folder in {}", parent.display())
    }

    /// Moves the file to `dst` without replacing anything there.
    fn persist(self, dst: &Path) -> Result<()> {
        match std::fs::hard_link(&self.path, dst) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                bail!("{} already exists", dst.display())
            }
            // File systems without hard links (exFAT, some network shares):
            // copy into a destination created exclusively (O_EXCL).
            Err(_) => {
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dst)
                    .with_context(|| format!("creating {}", dst.display()))?;
                let mut input = std::fs::File::open(&self.path)?;
                std::io::copy(&mut input, &mut out)
                    .with_context(|| format!("writing {}", dst.display()))?;
                Ok(())
            }
        }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// How annotations are applied to each frame.
enum Painter<'a> {
    /// Pixelate needs the frame's own pixels: full render per frame.
    Render(&'a [Annotation]),
    /// Everything else is the same on every frame: one overlay (straight
    /// RGBA, transparent elsewhere) composited over each frame.
    Overlay(RgbaImage),
}

impl<'a> Painter<'a> {
    fn new(annotations: &'a [Annotation], width: u32, height: u32) -> Result<Painter<'a>> {
        if annotations
            .iter()
            .any(|a| matches!(a, Annotation::Pixelate { .. }))
        {
            Ok(Painter::Render(annotations))
        } else {
            let overlay = annotate::render(&RgbaImage::new(width, height), annotations)
                .context("rendering the annotation overlay")?;
            Ok(Painter::Overlay(overlay))
        }
    }

    fn paint(&self, frame: RgbaImage) -> Result<RgbaImage> {
        match self {
            Painter::Render(annotations) => annotate::render(&frame, annotations),
            Painter::Overlay(overlay) => {
                let mut frame = frame;
                composite(&mut frame, overlay);
                Ok(frame)
            }
        }
    }
}

/// Source-over of a straight-alpha `overlay` onto an opaque `frame` of the
/// same size.
fn composite(frame: &mut RgbaImage, overlay: &RgbaImage) {
    for (d, s) in frame
        .as_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(overlay.as_raw().as_chunks::<4>().0)
    {
        let a = u32::from(s[3]);
        match a {
            0 => {}
            255 => d[..3].copy_from_slice(&s[..3]),
            _ => {
                for i in 0..3 {
                    let v = u32::from(s[i]) * a + u32::from(d[i]) * (255 - a);
                    d[i] = ((v + 127) / 255) as u8;
                }
            }
        }
        d[3] = 255;
    }
}

/// Reads BGRA frames of a file's video track.
pub(super) struct Reader {
    reader: Retained<AVAssetReader>,
    output: Retained<AVAssetReaderTrackOutput>,
    pub width: u32,
    pub height: u32,
    pub duration: Duration,
    /// Average bits per second of the source track.
    pub bit_rate: f32,
}

impl Reader {
    pub fn open(path: &Path) -> Result<Reader> {
        let asset = av::open_asset(path)?;
        let track = av::video_track(&asset)?;
        // SAFETY: plain property reads and documented constructors; the
        // settings dictionary has the documented shape.
        unsafe {
            let size = track.naturalSize();
            let duration = av::to_duration(asset.duration());
            let bit_rate = track.estimatedDataRate();
            let reader = AVAssetReader::assetReaderWithAsset_error(&asset)
                .map_err(|e| anyhow!("opening a reader: {}", av::describe(Some(e))))?;
            let settings = av::bgra_attributes(None);
            let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                &track,
                Some(&settings),
            );
            output.setAlwaysCopiesSampleData(false);
            ensure!(reader.canAddOutput(&output), "cannot read the video track");
            reader.addOutput(&output);
            ensure!(
                reader.startReading(),
                "starting to read failed: {}",
                av::describe(reader.error())
            );
            Ok(Reader {
                reader,
                output,
                width: size.width.round() as u32,
                height: size.height.round() as u32,
                duration,
                bit_rate,
            })
        }
    }

    /// The next frame as RGBA with its presentation time, `None` at the end.
    pub fn next_frame(&mut self) -> Result<Option<(RgbaImage, CMTime)>> {
        autoreleasepool(|_| {
            // SAFETY: the output belongs to a reader that is reading.
            let Some(sample) = (unsafe { self.output.copyNextSampleBuffer() }) else {
                // SAFETY: plain property reads.
                return match unsafe { self.reader.status() } {
                    AVAssetReaderStatus::Completed => Ok(None),
                    _ => bail!(
                        "reading the video failed: {}",
                        av::describe(unsafe { self.reader.error() })
                    ),
                };
            };
            // SAFETY: `sample` is a valid sample buffer.
            let (time, image) =
                unsafe { (sample.presentation_time_stamp(), sample.image_buffer()) };
            let image = image.context("a video sample has no image")?;
            let locked = av::Locked::new(&image, true)?;
            let (w, h) = (locked.width as u32, locked.height as u32);
            let frame = RgbaImage::from_raw(w, h, locked.to_rgba())
                .context("a decoded frame has the wrong size")?;
            Ok(Some((frame, time)))
        })
    }
}

/// Writes RGBA frames to an H.264 MP4.
pub(super) struct Writer {
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    started: bool,
    width: u32,
    height: u32,
}

impl Writer {
    pub fn create(path: &Path, width: u32, height: u32, bit_rate: f32) -> Result<Writer> {
        ensure!(width > 0 && height > 0, "the video has no size");
        let url = av::file_url(path)?;
        // SAFETY: documented constructors with dictionaries of the
        // documented shapes; the keys are immutable AVFoundation constants.
        unsafe {
            let file_type = AVFileTypeMPEG4.context("AVFileTypeMPEG4 is missing")?;
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, file_type)
                .map_err(|e| anyhow!("creating the writer: {}", av::describe(Some(e))))?;
            let missing = || anyhow!("an AVVideoSettings key is missing");
            let bit_rate = NSNumber::new_f64(f64::from(bit_rate.max(0.0)));
            let compression = NSDictionary::from_slices(
                &[AVVideoAverageBitRateKey.ok_or_else(missing)?],
                &[bit_rate.as_ref() as &AnyObject],
            );
            // Tag BT.709 explicitly: an untagged file is decoded with a
            // different matrix than it was encoded with, and every export
            // generation would shift the colours.
            let bt709 = [
                AVVideoColorPrimaries_ITU_R_709_2.ok_or_else(missing)?,
                AVVideoTransferFunction_ITU_R_709_2.ok_or_else(missing)?,
                AVVideoYCbCrMatrix_ITU_R_709_2.ok_or_else(missing)?,
            ];
            let color = NSDictionary::from_slices(
                &[
                    AVVideoColorPrimariesKey.ok_or_else(missing)?,
                    AVVideoTransferFunctionKey.ok_or_else(missing)?,
                    AVVideoYCbCrMatrixKey.ok_or_else(missing)?,
                ],
                &bt709.map(|v| v.as_ref() as &AnyObject),
            );
            let codec: &NSString = AVVideoCodecTypeH264.ok_or_else(missing)?;
            let (w, h) = (NSNumber::new_u32(width), NSNumber::new_u32(height));
            let settings = NSDictionary::from_slices(
                &[
                    AVVideoCodecKey.ok_or_else(missing)?,
                    AVVideoWidthKey.ok_or_else(missing)?,
                    AVVideoHeightKey.ok_or_else(missing)?,
                    AVVideoCompressionPropertiesKey.ok_or_else(missing)?,
                    AVVideoColorPropertiesKey.ok_or_else(missing)?,
                ],
                &[
                    codec.as_ref() as &AnyObject,
                    w.as_ref(),
                    h.as_ref(),
                    compression.as_ref(),
                    color.as_ref(),
                ],
            );
            let video = AVMediaTypeVideo.context("AVMediaTypeVideo is missing")?;
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                video,
                Some(&settings),
            );
            input.setExpectsMediaDataInRealTime(false);
            ensure!(writer.canAddInput(&input), "cannot add a video input");
            writer.addInput(&input);
            let attributes = av::bgra_attributes(Some((width, height)));
            let adaptor = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                &input,
                Some(&attributes),
            );
            ensure!(
                writer.startWriting(),
                "starting to write failed: {}",
                av::describe(writer.error())
            );
            Ok(Writer {
                writer,
                input,
                adaptor,
                started: false,
                width,
                height,
            })
        }
    }

    pub fn append(&mut self, frame: &RgbaImage, time: CMTime) -> Result<()> {
        ensure!(
            frame.dimensions() == (self.width, self.height),
            "frame size changed mid-video"
        );
        autoreleasepool(|_| {
            // SAFETY: the writer is writing; plain calls and property reads.
            unsafe {
                if !self.started {
                    self.writer.startSessionAtSourceTime(time);
                    self.started = true;
                }
                while !self.input.isReadyForMoreMediaData() {
                    if self.writer.status() != AVAssetWriterStatus::Writing {
                        bail!("writing failed: {}", av::describe(self.writer.error()));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                let pool = self
                    .adaptor
                    .pixelBufferPool()
                    .context("the writer has no pixel buffer pool")?;
                let buffer = av::pool_buffer(&pool)?;
                {
                    let mut locked = av::Locked::new(&buffer, false)?;
                    ensure!(
                        (locked.width, locked.height)
                            == (self.width as usize, self.height as usize),
                        "pool buffer has the wrong size"
                    );
                    let stride = locked.stride;
                    av::rgba_to_bgra(
                        frame.as_raw(),
                        self.width as usize,
                        locked.bytes_mut(),
                        stride,
                    );
                }
                if !self
                    .adaptor
                    .appendPixelBuffer_withPresentationTime(&buffer, time)
                {
                    bail!(
                        "appending a frame failed: {}",
                        av::describe(self.writer.error())
                    );
                }
            }
            Ok(())
        })
    }

    pub fn finish(self) -> Result<()> {
        ensure!(self.started, "the video has no frames");
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        let done = RcBlock::new(move || {
            let _ = tx.try_send(());
        });
        // SAFETY: the handler only signals a channel, which is safe from any
        // thread.
        unsafe {
            self.input.markAsFinished();
            self.writer.finishWritingWithCompletionHandler(&done);
        }
        rx.recv_timeout(av::LOAD_TIMEOUT)
            .map_err(|_| anyhow!("timed out finishing the video"))?;
        // SAFETY: plain property reads.
        unsafe {
            match self.writer.status() {
                AVAssetWriterStatus::Completed => Ok(()),
                _ => bail!(
                    "finishing the video failed: {}",
                    av::describe(self.writer.error())
                ),
            }
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: cancelling is allowed while writing; otherwise it is a
        // no-op guarded by the status check.
        unsafe {
            if self.writer.status() == AVAssetWriterStatus::Writing {
                self.writer.cancelWriting();
            }
        }
    }
}

/// Bit rate for the export: at least the source's, and at least ~0.15 bits
/// per pixel per frame at 30 fps (≈9 Mbit/s at 1080p) so screen text stays
/// crisp.
fn export_bit_rate(source: f32, width: u32, height: u32) -> f32 {
    source.max(width as f32 * height as f32 * 30.0 * 0.15)
}

fn transcode(
    src: &Path,
    dst: &Path,
    annotations: &[Annotation],
    progress: &AtomicU32,
) -> Result<()> {
    let mut reader = Reader::open(src).with_context(|| format!("opening {}", src.display()))?;
    let (w, h) = (reader.width, reader.height);
    let painter = Painter::new(annotations, w, h)?;
    let mut writer = Writer::create(dst, w, h, export_bit_rate(reader.bit_rate, w, h))
        .with_context(|| format!("creating {}", dst.display()))?;
    let total = reader.duration.as_secs_f64();
    while let Some((frame, time)) = reader.next_frame()? {
        let frame = painter.paint(frame)?;
        writer.append(&frame, time)?;
        if total > 0.0 {
            let done = av::to_duration(time).as_secs_f64() / total;
            progress.store((done * 1000.0).clamp(0.0, 999.0) as u32, Ordering::Relaxed);
        }
    }
    writer.finish()
}

/// Puts the file itself on the clipboard (as a file URL), so it pastes
/// into Finder, Slack, Mail and the like.
pub fn copy_file_to_clipboard(path: &Path) -> Result<()> {
    ensure!(path.is_file(), "{} is not a file", path.display());
    let url = av::file_url(path)?;
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let objects =
        NSArray::from_retained_slice(&[ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
            url,
        )]);
    ensure!(
        pasteboard.writeObjects(&objects),
        "the clipboard refused the file"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a `frames`-frame clip at 30 fps whose pixels encode the frame
    /// index (a horizontal gradient shifted per frame).
    pub fn write_test_clip(path: &Path, width: u32, height: u32, frames: u32) {
        let mut writer = Writer::create(path, width, height, 2_000_000.0).expect("writer");
        for i in 0..frames {
            let frame = RgbaImage::from_fn(width, height, |x, y| {
                image::Rgba([
                    (x * 255 / width) as u8,
                    (y * 255 / height) as u8,
                    (i * 8) as u8,
                    255,
                ])
            });
            let time = CMTime {
                value: i64::from(i),
                timescale: 30,
                flags: objc2_core_media::CMTimeFlags::Valid,
                epoch: 0,
            };
            writer.append(&frame, time).expect("append");
        }
        writer.finish().expect("finish");
    }

    pub fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kesit-video-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn sample_annotations() -> Vec<Annotation> {
        vec![
            Annotation::Rect {
                a: (10.0, 10.0),
                b: (50.0, 40.0),
                color: [255, 0, 0],
                width: 3.0,
                fill: Some([0, 0, 255]),
            },
            Annotation::Highlight {
                points: vec![(0.0, 100.0), (150.0, 100.0)],
                color: [255, 255, 0],
                width: 12.0,
            },
            Annotation::Text {
                pos: (60.0, 50.0),
                text: "Hi".into(),
                color: [0, 200, 0],
                size: 24.0,
            },
            Annotation::Arrow {
                from: (100.0, 10.0),
                to: (150.0, 60.0),
                color: [255, 0, 255],
                width: 4.0,
            },
        ]
    }

    #[test]
    fn overlay_composite_matches_render() {
        let (w, h) = (160, 120);
        let base = RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x * 255 / w) as u8, (y * 255 / h) as u8, 90, 255])
        });
        let annotations = sample_annotations();
        let expected = annotate::render(&base, &annotations).expect("render");
        let painter = Painter::new(&annotations, w, h).expect("painter");
        assert!(matches!(painter, Painter::Overlay(_)));
        let got = painter.paint(base).expect("paint");
        let max_diff = expected
            .as_raw()
            .iter()
            .zip(got.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        // Rounding differs by at most a couple of levels (8-bit
        // premultiplied blending in tiny-skia vs one exact blend here).
        assert!(max_diff <= 2, "overlay differs from render by {max_diff}");
    }

    #[test]
    fn pixelate_uses_full_render() {
        let annotations = [Annotation::Pixelate {
            a: (0.0, 0.0),
            b: (8.0, 8.0),
            block: 4,
        }];
        let painter = Painter::new(&annotations, 16, 16).expect("painter");
        assert!(matches!(painter, Painter::Render(_)));
    }

    #[test]
    fn composite_blends_and_keeps_opaque() {
        let mut frame = RgbaImage::from_pixel(3, 1, image::Rgba([100, 100, 100, 255]));
        let mut overlay = RgbaImage::new(3, 1);
        overlay.put_pixel(1, 0, image::Rgba([200, 0, 0, 255]));
        overlay.put_pixel(2, 0, image::Rgba([200, 0, 0, 128]));
        composite(&mut frame, &overlay);
        assert_eq!(frame.get_pixel(0, 0).0, [100, 100, 100, 255]);
        assert_eq!(frame.get_pixel(1, 0).0, [200, 0, 0, 255]);
        assert_eq!(frame.get_pixel(2, 0).0, [150, 50, 50, 255]);
    }

    fn decode_all(path: &Path) -> (Reader, Vec<(RgbaImage, Duration)>) {
        let mut reader = Reader::open(path).expect("open result");
        let mut frames = Vec::new();
        while let Some((frame, time)) = reader.next_frame().expect("decode") {
            frames.push((frame, av::to_duration(time)));
        }
        (reader, frames)
    }

    fn close(a: [u8; 4], b: [u8; 3], tolerance: u8) -> bool {
        a[..3]
            .iter()
            .zip(b)
            .all(|(x, y)| x.abs_diff(y) <= tolerance)
    }

    #[test]
    fn export_draws_annotations_on_every_frame() {
        let dir = temp_dir("export");
        let src = dir.join("src.mp4");
        let dst = dir.join("out.mp4");
        write_test_clip(&src, 160, 120, 30);
        let annotations = vec![
            Annotation::Rect {
                a: (10.0, 10.0),
                b: (60.0, 50.0),
                color: [255, 0, 0],
                width: 4.0,
                fill: Some([0, 0, 255]),
            },
            Annotation::Pixelate {
                a: (96.0, 64.0),
                b: (160.0, 120.0),
                block: 16,
            },
        ];
        let progress = AtomicU32::new(0);
        export_annotated(&src, &dst, &annotations, &progress).expect("export");
        assert_eq!(progress.load(Ordering::Relaxed), 1000);

        let (src_reader, src_frames) = decode_all(&src);
        let (out_reader, frames) = decode_all(&dst);
        assert_eq!((out_reader.width, out_reader.height), (160, 120));
        assert_eq!(frames.len(), 30);
        assert_eq!(frames.len(), src_frames.len());
        assert_eq!(out_reader.duration, src_reader.duration);
        for (i, ((_, t_out), (_, t_src))) in frames.iter().zip(&src_frames).enumerate() {
            assert_eq!(t_out, t_src, "frame {i} keeps its time");
        }
        for i in [0, 15, 29] {
            let (frame, _) = &frames[i];
            // Fill inside the rect, outline on its edge.
            let fill = frame.get_pixel(35, 30).0;
            assert!(close(fill, [0, 0, 255], 40), "frame {i}: fill {fill:?}");
            let edge = frame.get_pixel(35, 10).0;
            assert!(close(edge, [255, 0, 0], 40), "frame {i}: outline {edge:?}");
            // Pixelated: a 16×16 block is (nearly) flat although the source
            // is a gradient there.
            let block: Vec<[u8; 4]> = (98..110)
                .flat_map(|x| (66..78).map(move |y| (x, y)))
                .map(|(x, y)| frame.get_pixel(x, y).0)
                .collect();
            let spread = |c: usize| {
                let v = block.iter().map(|p| p[c]);
                v.clone().max().unwrap_or(0) - v.min().unwrap_or(0)
            };
            assert!(
                spread(0) <= 12 && spread(1) <= 12,
                "frame {i}: block not flat"
            );
            // Outside the annotations, the frame matches the source frame
            // (both went through H.264, so allow codec noise).
            let plain = frame.get_pixel(120, 20).0;
            let source = src_frames[i].0.get_pixel(120, 20).0;
            assert!(
                close(plain, [source[0], source[1], source[2]], 12),
                "frame {i}: {plain:?} vs source {source:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_without_annotations_copies_and_never_overwrites() {
        let dir = temp_dir("copy");
        let src = dir.join("src.mp4");
        let dst = dir.join("out.mp4");
        write_test_clip(&src, 64, 48, 5);
        let progress = AtomicU32::new(0);
        export_annotated(&src, &dst, &[], &progress).expect("copy");
        assert_eq!(std::fs::read(&src).ok(), std::fs::read(&dst).ok());
        assert_eq!(progress.load(Ordering::Relaxed), 1000);
        assert!(export_annotated(&src, &dst, &[], &progress).is_err());
        let leftovers = std::fs::read_dir(&dir)
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .filter(|e| e.file_name().to_string_lossy().contains("kesit-export"))
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(leftovers, 0, "temp files are cleaned up");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_of_a_missing_file_fails_cleanly() {
        let dir = temp_dir("missing");
        let dst = dir.join("out.mp4");
        let annotations = sample_annotations();
        let err = export_annotated(
            &dir.join("nope.mp4"),
            &dst,
            &annotations,
            &AtomicU32::new(0),
        );
        assert!(err.is_err());
        assert_eq!(std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(1), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Clobbers the user's clipboard, so it only runs on request:
    /// `cargo test -- --ignored clipboard`.
    #[test]
    #[ignore = "replaces the clipboard contents"]
    fn clipboard_holds_the_file_url() {
        let dir = temp_dir("clipboard");
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"not really a video").expect("write");
        copy_file_to_clipboard(&file).expect("copy");
        // SAFETY: the pasteboard type is an immutable AppKit constant.
        let url = unsafe {
            NSPasteboard::generalPasteboard().stringForType(objc2_app_kit::NSPasteboardTypeFileURL)
        }
        .expect("a file URL on the clipboard")
        .to_string();
        let back = objc2_foundation::NSURL::URLWithString(&NSString::from_str(&url))
            .and_then(|u| u.to_file_path())
            .expect("a file path");
        assert_eq!(
            back.canonicalize().ok(),
            file.canonicalize().ok(),
            "clipboard holds {url}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
