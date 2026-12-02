//! ScreenCaptureKit → AVAssetWriter recorder (H.264 MP4, no audio).
//! OWNER: engine agent. Public API below is the contract; keep it.
//!
//! An `SCStream` delivers BGRA frames of the region on a private serial
//! dispatch queue to `StreamOutput`, which retimes them (pauses leave no gap,
//! see `timing`) and appends them to an `AVAssetWriterInput`. Everything the
//! callback touches lives in one `Mutex<State>`, shared with `Recorder`.

mod layout;
mod timing;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterStatus, AVFileTypeMPEG4, AVMediaTypeVideo,
    AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPrimariesKey, AVVideoColorPropertiesKey,
    AVVideoCompressionPropertiesKey, AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey,
    AVVideoMaxKeyFrameIntervalKey, AVVideoTransferFunction_ITU_R_709_2, AVVideoTransferFunctionKey,
    AVVideoWidthKey, AVVideoYCbCrMatrix_ITU_R_709_2, AVVideoYCbCrMatrixKey,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_core_media::{CMClock, CMSampleBuffer, CMSampleTimingInfo, CMTime, CMTimeFlags};
use objc2_core_video::kCVPixelFormatType_32BGRA;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString, NSURL};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

use self::layout::{StreamGeometry, contains, stream_geometry};
use self::timing::{Timeline, to_nanos};
use super::RecordTarget;

/// Frames per second the stream is asked for (at most; SCK only sends
/// frames when the region changes).
const FPS: i32 = 60;
/// How long to wait for a ScreenCaptureKit / AVFoundation completion handler.
const HANDLER_TIMEOUT: Duration = Duration::from_secs(10);
/// `SCStreamErrorUserDeclined`: Screen Recording permission is missing.
const SC_ERROR_USER_DECLINED: isize = -3801;
const PERMISSION_HINT: &str = "Kesit needs the Screen Recording permission: allow it in System \
     Settings → Privacy & Security → Screen & System Audio Recording, then try again";

/// A recording in progress. Dropping it without `stop` discards the file.
pub struct Recorder {
    stream: Retained<SCStream>,
    output: Retained<StreamOutput>,
    _queue: DispatchRetained<DispatchQueue>,
    state: Arc<Mutex<State>>,
    path: PathBuf,
    /// Set by `stop`, so `Drop` leaves the finished file alone.
    finished: bool,
}

// SAFETY: the ObjC objects are atomically reference counted; the stream is
// only told to stop (SCStream's methods may be called from any thread), and
// the writer objects are only touched through the `Mutex<State>`.
unsafe impl Send for Recorder {}

// Used by `record::control` (UI agent), not wired up yet.
#[allow(dead_code)]
impl Recorder {
    /// Starts recording `target` into the MP4 file `out` (overwritten).
    /// The calling process's own windows are excluded from the video.
    /// Fails with a readable message when Screen Recording permission is
    /// missing.
    ///
    /// Blocks until the stream runs (typically 50–300 ms). Do not call it
    /// from a thread that the completion handlers need: they run on
    /// ScreenCaptureKit's own queues, so the main thread is fine.
    pub fn start(target: &RecordTarget, out: &Path) -> Result<Recorder> {
        let path = absolute(out)?;
        let content = shareable_content()?;
        let display = pick_display(&content, target)?;
        // SAFETY: `frame` is a plain property getter on a valid SCDisplay.
        let display_frame = rect_tuple(unsafe { display.frame() });
        let r = target.rect;
        let geometry = stream_geometry(
            (
                f64::from(r.x),
                f64::from(r.y),
                f64::from(r.width),
                f64::from(r.height),
            ),
            display_frame,
            f64::from(target.scale),
        )
        .ok_or_else(|| anyhow!("the recording region is empty or off screen"))?;

        let filter = content_filter(&content, &display);
        let config = stream_config(&geometry);

        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
        }
        let (writer, input) = make_writer(&path, &geometry)?;
        let state = Arc::new(Mutex::new(State {
            writer,
            input,
            timeline: Timeline::new(host_now()),
            session_started: false,
            frames: 0,
            accepting: true,
            failure: None,
        }));

        let output = StreamOutput::new(state.clone());
        let queue = DispatchQueue::new("org.kesit.record", DispatchQueueAttr::SERIAL);
        let delegate = ProtocolObject::<dyn SCStreamDelegate>::from_ref(&*output);
        // SAFETY: filter and configuration are fully set up; the delegate is
        // kept alive by `Recorder::output` for the stream's lifetime.
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(delegate),
            )
        };
        let sink = ProtocolObject::<dyn SCStreamOutput>::from_ref(&*output);
        // SAFETY: `queue` is a serial queue kept alive by the recorder, and the
        // output's callback only touches `Mutex`-guarded state.
        let added = unsafe {
            stream.addStreamOutput_type_sampleHandlerQueue_error(
                sink,
                SCStreamOutputType::Screen,
                Some(&queue),
            )
        };
        let recorder = Recorder {
            stream,
            output,
            _queue: queue,
            state,
            path,
            finished: false,
        };
        if let Err(e) = added {
            bail!("could not attach the stream output: {}", describe(&e));
        }
        // On error, `recorder` drops: the writer is cancelled, the file removed.
        recorder.call_stream(|stream, block| {
            // SAFETY: `block` lives until the handler has run (we wait on it).
            unsafe { stream.startCaptureWithCompletionHandler(Some(block)) }
        })?;
        Ok(recorder)
    }

    /// Stops adding frames; the video has no gap where the pause was.
    pub fn pause(&self) {
        let now = host_now();
        lock(&self.state).timeline.pause(now);
    }

    pub fn resume(&self) {
        let now = host_now();
        lock(&self.state).timeline.resume(now);
    }

    pub fn is_paused(&self) -> bool {
        lock(&self.state).timeline.is_paused()
    }

    /// Recorded time so far, without paused spans.
    pub fn elapsed(&self) -> Duration {
        let now = host_now();
        let ns = lock(&self.state).timeline.elapsed(now);
        Duration::from_nanos(u64::try_from(ns).unwrap_or(0))
    }

    /// Finishes the file and returns its path. Blocks until it is written
    /// (stopping the stream plus finishing the MP4: usually under 0.5 s).
    pub fn stop(mut self) -> Result<PathBuf> {
        let now = host_now();
        let stopped = self.stop_stream();
        let mut state = lock(&self.state);
        state.accepting = false;
        if state.frames == 0 {
            // SAFETY: cancelling a writer that is writing or failed is allowed.
            unsafe { state.writer.cancelWriting() };
            drop(state);
            let _ = std::fs::remove_file(&self.path);
            self.finished = true;
            let why = stopped.err().map(|e| format!(": {e}")).unwrap_or_default();
            bail!("no frames were recorded{why}");
        }
        let end = state.timeline.end(now);
        // SAFETY: the session was started at the first frame, which is not
        // after `end` (`Timeline::end` never precedes the last frame).
        unsafe {
            state.writer.endSessionAtSourceTime(cmtime(end));
            state.input.markAsFinished();
        }
        let writer = state.writer.clone();
        let failure = state.failure.take();
        drop(state);

        let (tx, rx) = mpsc::channel();
        let block = RcBlock::new(move || {
            let _ = tx.send(());
        });
        // SAFETY: the handler only sends on a channel, which is thread-safe.
        unsafe { writer.finishWritingWithCompletionHandler(&block) };
        wait(&rx, "finishing the video file")?;
        self.finished = true;
        // SAFETY: plain property getters.
        let status = unsafe { writer.status() };
        if status != AVAssetWriterStatus::Completed {
            let _ = std::fs::remove_file(&self.path);
            let err = unsafe { writer.error() }
                .map(|e| describe(&e))
                .or(failure)
                .unwrap_or_else(|| format!("writer status {}", status.0));
            bail!("could not write the video: {err}");
        }
        Ok(self.path.clone())
    }

    /// Stops the stream and waits for it; later callbacks are ignored.
    fn stop_stream(&self) -> Result<()> {
        let result = self.call_stream(|stream, block| {
            // SAFETY: `block` lives until the handler has run (we wait on it).
            unsafe { stream.stopCaptureWithCompletionHandler(Some(block)) }
        });
        let sink = ProtocolObject::<dyn SCStreamOutput>::from_ref(&*self.output);
        // SAFETY: the output was added in `start`; removing it after the stop
        // just drops the stream's reference. A failure here is harmless.
        let _ = unsafe {
            self.stream
                .removeStreamOutput_type_error(sink, SCStreamOutputType::Screen)
        };
        result
    }

    /// Calls a stream method taking an `NSError` completion handler and
    /// waits for the handler.
    fn call_stream(
        &self,
        call: impl FnOnce(&SCStream, &block2::DynBlock<dyn Fn(*mut NSError)>),
    ) -> Result<()> {
        let (tx, rx) = mpsc::channel::<Option<String>>();
        let block = RcBlock::new(move |err: *mut NSError| {
            // SAFETY: SCK passes a valid NSError or null.
            let msg = unsafe { err.as_ref() }.map(describe);
            let _ = tx.send(msg);
        });
        call(&self.stream, &block);
        match wait(&rx, "the screen capture stream")? {
            None => Ok(()),
            Some(msg) => Err(anyhow!(msg)),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let _ = self.stop_stream();
        let state = lock(&self.state);
        // SAFETY: cancelling is allowed in any writer state.
        unsafe { state.writer.cancelWriting() };
        drop(state);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What the sample callback and the recorder share.
struct State {
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    timeline: Timeline,
    session_started: bool,
    frames: u64,
    /// False once stopping or after an append failed.
    accepting: bool,
    /// The first writer or stream error, for the report on `stop`.
    failure: Option<String>,
}

// SAFETY: the writer objects are atomically reference counted and are only
// used while the surrounding Mutex is held, i.e. by one thread at a time.
unsafe impl Send for State {}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    // A panic while holding the lock is caught (see `StreamOutput`); the state
    // is still consistent enough to stop and clean up.
    state.lock().unwrap_or_else(|e| e.into_inner())
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `StreamOutput`
    // does not implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<Mutex<State>>]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            // Never unwind into ScreenCaptureKit.
            let _ = catch_unwind(AssertUnwindSafe(|| on_sample(self.ivars(), sample, kind)));
        }
    }

    unsafe impl SCStreamDelegate for StreamOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn stream_did_stop(&self, _stream: &SCStream, error: &NSError) {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let mut state = lock(self.ivars());
                state.accepting = false;
                state
                    .failure
                    .get_or_insert_with(|| format!("the capture stopped: {}", describe(error)));
            }));
        }
    }
);

impl StreamOutput {
    fn new(state: Arc<Mutex<State>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(state);
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// Retimes one screen frame and appends it to the writer.
fn on_sample(state: &Mutex<State>, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
    if kind != SCStreamOutputType::Screen || !frame_is_complete(sample) {
        return;
    }
    // SAFETY: `sample` is a valid buffer for the duration of the callback.
    let Some(pts) = nanos(unsafe { sample.presentation_time_stamp() }) else {
        return;
    };
    let mut state = lock(state);
    if !state.accepting {
        return;
    }
    let Some(out) = state.timeline.frame(pts) else {
        return;
    };
    // SAFETY: plain property getter.
    if !unsafe { state.input.isReadyForMoreMediaData() } {
        return; // The encoder is behind: drop this frame rather than block.
    }
    let Some(retimed) = retime(sample, out) else {
        return;
    };
    if !state.session_started {
        // SAFETY: the writer is in the Writing state (started in `make_writer`).
        unsafe { state.writer.startSessionAtSourceTime(cmtime(out)) };
        state.session_started = true;
    }
    // SAFETY: `retimed` is a valid BGRA sample buffer with a time after the
    // session start and after every earlier append.
    if unsafe { state.input.appendSampleBuffer(&retimed) } {
        state.frames += 1;
    } else {
        state.accepting = false;
        // SAFETY: plain property getter.
        let err = unsafe { state.writer.error() }
            .map(|e| describe(&e))
            .unwrap_or_else(|| "unknown error".into());
        state
            .failure
            .get_or_insert_with(|| format!("appending a frame failed: {err}"));
    }
}

/// True when the frame carries new content (`SCFrameStatus::Complete`);
/// idle, blank and suspended frames have no image to write.
fn frame_is_complete(sample: &CMSampleBuffer) -> bool {
    // SAFETY: valid buffer; `false` means the array is not created.
    let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
        return false;
    };
    // SAFETY: CFArray of CFDictionary is toll-free bridged to NSArray of
    // NSDictionary, and `attachments` keeps the array alive while we read it.
    let array: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { CFRetained::as_ptr(&attachments).cast().as_ref() };
    let Some(info) = array.firstObject() else {
        return false;
    };
    // SAFETY: an extern static NSString provided by ScreenCaptureKit.
    let key: &NSString = unsafe { SCStreamFrameInfoStatus };
    info.objectForKey(key)
        .and_then(|v| v.downcast::<NSNumber>().ok())
        .is_some_and(|n| n.integerValue() == SCFrameStatus::Complete.0)
}

/// A copy of `sample` presented at `out` nanoseconds.
fn retime(sample: &CMSampleBuffer, out: i64) -> Option<CFRetained<CMSampleBuffer>> {
    let timing = CMSampleTimingInfo {
        duration: INVALID_TIME,
        presentationTimeStamp: cmtime(out),
        decodeTimeStamp: INVALID_TIME,
    };
    let mut copy: *mut CMSampleBuffer = ptr::null_mut();
    // SAFETY: one timing entry for the one sample; `copy` is a valid out
    // pointer and receives a +1 reference on success.
    let status = unsafe {
        CMSampleBuffer::create_copy_with_new_timing(
            None,
            sample,
            1,
            &timing,
            NonNull::from(&mut copy),
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: on success `copy` is an owned (+1) sample buffer.
    NonNull::new(copy).map(|p| unsafe { CFRetained::from_raw(p) })
}

const INVALID_TIME: CMTime = CMTime {
    value: 0,
    timescale: 0,
    flags: CMTimeFlags(0),
    epoch: 0,
};

fn cmtime(nanos: i64) -> CMTime {
    CMTime {
        value: nanos,
        timescale: 1_000_000_000,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    }
}

fn nanos(t: CMTime) -> Option<i64> {
    let ok = t.flags.contains(CMTimeFlags::Valid)
        && !t.flags.intersects(
            CMTimeFlags::PositiveInfinity | CMTimeFlags::NegativeInfinity | CMTimeFlags::Indefinite,
        );
    to_nanos(t.value, t.timescale, ok)
}

/// Now on the host clock, the clock SCK stamps its frames with.
fn host_now() -> i64 {
    // SAFETY: the host clock is a process-wide singleton; reading it is
    // thread-safe.
    let t = unsafe { CMClock::host_time_clock().time() };
    nanos(t).unwrap_or(0)
}

fn rect_tuple(r: CGRect) -> layout::Rect {
    (r.origin.x, r.origin.y, r.size.width, r.size.height)
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

/// The displays and applications SCK can capture (needs the permission).
fn shareable_content() -> Result<Retained<SCShareableContent>> {
    struct Handoff(Result<Retained<SCShareableContent>, String>);
    // SAFETY: SCShareableContent is an immutable snapshot; moving the
    // reference to the waiting thread is fine.
    unsafe impl Send for Handoff {}

    let (tx, rx) = mpsc::channel::<Handoff>();
    let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        // SAFETY: SCK passes either a valid content object or a valid error.
        let result = match unsafe { Retained::retain(content) } {
            Some(content) => Ok(content),
            None => Err(unsafe { err.as_ref() }
                .map(describe)
                .unwrap_or_else(|| "no shareable content".into())),
        };
        let _ = tx.send(Handoff(result));
    });
    // SAFETY: the handler only sends on a channel.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    wait(&rx, "the list of displays")?
        .0
        .map_err(|e| anyhow!("could not list the displays: {e}"))
}

/// The display holding the region's centre, else the target monitor's.
fn pick_display(
    content: &SCShareableContent,
    target: &RecordTarget,
) -> Result<Retained<SCDisplay>> {
    // SAFETY: plain property getters on a valid snapshot.
    let displays = unsafe { content.displays() };
    let centre = |r: crate::platform::ScreenRect| {
        (
            f64::from(r.x) + f64::from(r.width) / 2.0,
            f64::from(r.y) + f64::from(r.height) / 2.0,
        )
    };
    for (x, y) in [centre(target.rect), centre(target.monitor)] {
        if let Some(d) = displays
            .iter()
            .find(|d| contains(rect_tuple(unsafe { d.frame() }), x, y))
        {
            return Ok(d);
        }
    }
    bail!("the recording region is not on any display")
}

/// The display, without any window of this process.
fn content_filter(content: &SCShareableContent, display: &SCDisplay) -> Retained<SCContentFilter> {
    let pid = std::process::id();
    // SAFETY: plain property getters on a valid snapshot.
    let own: Vec<_> = unsafe { content.applications() }
        .iter()
        .filter(|app| u32::try_from(unsafe { app.processID() }).is_ok_and(|p| p == pid))
        .collect();
    let apps = NSArray::from_retained_slice(&own);
    let none = NSArray::new();
    // SAFETY: `display` and `apps` come from the same shareable content.
    unsafe {
        SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
            SCContentFilter::alloc(),
            display,
            &apps,
            &none,
        )
    }
}

fn stream_config(g: &StreamGeometry) -> Retained<SCStreamConfiguration> {
    let (x, y, w, h) = g.source;
    // SAFETY: plain property setters on a fresh configuration.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setSourceRect(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)));
        config.setWidth(g.width);
        config.setHeight(g.height);
        config.setShowsCursor(true);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setMinimumFrameInterval(CMTime {
            value: 1,
            timescale: FPS,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });
        config.setQueueDepth(6);
        // BGRA tagged sRGB (BT.709 primaries), matching the BT.709 tags the
        // writer puts on the H.264 stream.
        config.setColorSpaceName(kCGColorSpaceSRGB);
        config
    }
}

/// An MP4 writer with one real-time H.264 input, already writing.
fn make_writer(
    path: &Path,
    g: &StreamGeometry,
) -> Result<(Retained<AVAssetWriter>, Retained<AVAssetWriterInput>)> {
    let path_str = path
        .to_str()
        .ok_or_else(|| anyhow!("the recording path is not valid UTF-8"))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path_str));
    let file_type = av_const(unsafe { AVFileTypeMPEG4 }, "AVFileTypeMPEG4")?;
    // SAFETY: a file URL and a declared file type.
    let writer = unsafe {
        AVAssetWriter::initWithURL_fileType_error(AVAssetWriter::alloc(), &url, file_type)
    }
    .map_err(|e| anyhow!("could not create the video file: {}", describe(&e)))?;

    let num = |v: usize| NSNumber::numberWithUnsignedInteger(v);
    let bitrate = num((g.width * g.height * 6).max(1_000_000));
    let compression: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
        &[
            av_const(
                unsafe { AVVideoAverageBitRateKey },
                "AVVideoAverageBitRateKey",
            )?,
            av_const(
                unsafe { AVVideoExpectedSourceFrameRateKey },
                "AVVideoExpectedSourceFrameRateKey",
            )?,
            av_const(
                unsafe { AVVideoMaxKeyFrameIntervalKey },
                "AVVideoMaxKeyFrameIntervalKey",
            )?,
        ],
        &[
            bitrate.as_ref(),
            num(FPS as usize).as_ref(),
            num(FPS as usize * 2).as_ref(),
        ],
    );
    let width = num(g.width);
    let height = num(g.height);
    let codec = av_const(unsafe { AVVideoCodecTypeH264 }, "AVVideoCodecTypeH264")?;
    // Tag the stream as BT.709: untagged files decode with the wrong
    // range/matrix in some players (~15 levels off).
    let bt709 = |v: Option<&'static NSString>| av_const(v, "BT.709 colour constant");
    let color: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
        &[
            bt709(unsafe { AVVideoColorPrimariesKey })?,
            bt709(unsafe { AVVideoTransferFunctionKey })?,
            bt709(unsafe { AVVideoYCbCrMatrixKey })?,
        ],
        &[
            bt709(unsafe { AVVideoColorPrimaries_ITU_R_709_2 })?.as_ref(),
            bt709(unsafe { AVVideoTransferFunction_ITU_R_709_2 })?.as_ref(),
            bt709(unsafe { AVVideoYCbCrMatrix_ITU_R_709_2 })?.as_ref(),
        ],
    );
    let settings: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
        &[
            av_const(
                unsafe { AVVideoColorPropertiesKey },
                "AVVideoColorPropertiesKey",
            )?,
            av_const(unsafe { AVVideoCodecKey }, "AVVideoCodecKey")?,
            av_const(unsafe { AVVideoWidthKey }, "AVVideoWidthKey")?,
            av_const(unsafe { AVVideoHeightKey }, "AVVideoHeightKey")?,
            av_const(
                unsafe { AVVideoCompressionPropertiesKey },
                "AVVideoCompressionPropertiesKey",
            )?,
        ],
        &[
            color.as_ref(),
            codec.as_ref(),
            width.as_ref(),
            height.as_ref(),
            compression.as_ref(),
        ],
    );
    let media = av_const(unsafe { AVMediaTypeVideo }, "AVMediaTypeVideo")?;
    // SAFETY: `settings` uses the documented AVVideo* keys with values of the
    // documented types (NSString codec, NSNumber sizes, NSDictionary).
    let input = unsafe {
        AVAssetWriterInput::initWithMediaType_outputSettings(
            AVAssetWriterInput::alloc(),
            media,
            Some(&settings),
        )
    };
    // SAFETY: plain setters/getters; `startWriting` is called once, after the
    // only input was added.
    unsafe {
        input.setExpectsMediaDataInRealTime(true);
        if !writer.canAddInput(&input) {
            bail!(
                "the video encoder rejected a {}×{} H.264 stream",
                g.width,
                g.height
            );
        }
        writer.addInput(&input);
        if !writer.startWriting() {
            let err = writer
                .error()
                .map(|e| describe(&e))
                .unwrap_or_else(|| "unknown error".into());
            bail!("could not start writing the video: {err}");
        }
    }
    Ok((writer, input))
}

/// An AVFoundation string constant, which the bindings expose as optional
/// (weakly linked).
fn av_const(value: Option<&'static NSString>, name: &str) -> Result<&'static NSString> {
    value.ok_or_else(|| anyhow!("{name} is not available on this macOS"))
}

/// A readable message for an SCK/AVFoundation error, with the permission
/// hint when Screen Recording access was refused.
fn describe(err: &NSError) -> String {
    if err.code() == SC_ERROR_USER_DECLINED {
        return PERMISSION_HINT.into();
    }
    format!(
        "{} ({} {})",
        err.localizedDescription(),
        err.domain(),
        err.code()
    )
}

fn wait<T>(rx: &Receiver<T>, what: &str) -> Result<T> {
    rx.recv_timeout(HANDLER_TIMEOUT).map_err(|e| match e {
        RecvTimeoutError::Timeout => anyhow!("timed out waiting for {what}"),
        RecvTimeoutError::Disconnected => anyhow!("no answer while waiting for {what}"),
    })
}

#[cfg(test)]
mod tests;
