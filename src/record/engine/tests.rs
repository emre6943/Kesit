//! End-to-end check against the real screen (needs Screen Recording
//! permission for the process running the tests, i.e. the terminal):
//! `cargo test -- --ignored records_a_region_with_a_pause`.

use std::thread::sleep;
use std::time::Duration;

use objc2_av_foundation::{AVMediaTypeVideo, AVURLAsset};
use objc2_core_graphics::{CGDisplayBounds, CGMainDisplayID};
use objc2_foundation::{NSString, NSURL};

use super::Recorder;
use crate::platform::ScreenRect;
use crate::record::RecordTarget;

#[test]
#[ignore = "records the real screen; needs Screen Recording permission"]
fn records_a_region_with_a_pause() {
    let bounds = CGDisplayBounds(CGMainDisplayID());
    let monitor = ScreenRect {
        x: bounds.origin.x as f32,
        y: bounds.origin.y as f32,
        width: bounds.size.width as f32,
        height: bounds.size.height as f32,
    };
    let target = RecordTarget {
        rect: ScreenRect {
            x: monitor.x + 100.0,
            y: monitor.y + 100.0,
            width: 300.0,
            height: 200.0,
        },
        monitor,
        scale: 2.0,
    };
    let dir = std::env::temp_dir().join(format!("kesit-rec-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("clip.mp4");

    let recorder = match Recorder::start(&target, &out) {
        Ok(r) => r,
        Err(e) => panic!("start failed: {e:#}"),
    };
    sleep(Duration::from_millis(750));
    recorder.pause();
    assert!(recorder.is_paused());
    let at_pause = recorder.elapsed();
    sleep(Duration::from_millis(500));
    assert_eq!(
        recorder.elapsed(),
        at_pause,
        "elapsed is frozen while paused"
    );
    recorder.resume();
    sleep(Duration::from_millis(750));
    let elapsed = recorder.elapsed();
    let path = recorder.stop().expect("stop");
    assert_eq!(path, out);
    assert!(
        (elapsed.as_secs_f64() - 1.5).abs() < 0.2,
        "elapsed {elapsed:?}"
    );

    let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()));
    // SAFETY: synchronous inspection of a finished local file.
    #[allow(deprecated)]
    let (duration, size) = unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        let duration = asset.duration().seconds();
        let tracks = asset.tracksWithMediaType(AVMediaTypeVideo.unwrap());
        let track = tracks.firstObject().expect("a video track");
        (duration, track.naturalSize())
    };
    // `KESIT_REC_TEST_KEEP=1` keeps the clip for inspection (e.g. ffprobe).
    if std::env::var_os("KESIT_REC_TEST_KEEP").is_some() {
        eprintln!("kept {}", path.display());
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
    eprintln!(
        "recorded {duration:.3} s, {}×{}, elapsed {elapsed:?}",
        size.width, size.height
    );
    assert!((duration - 1.5).abs() <= 0.4, "duration {duration}");
    assert_eq!((size.width, size.height), (600.0, 400.0));
}

#[test]
#[ignore = "touches ScreenCaptureKit; needs Screen Recording permission"]
fn dropping_without_stop_discards_the_file() {
    let bounds = CGDisplayBounds(CGMainDisplayID());
    let monitor = ScreenRect {
        x: bounds.origin.x as f32,
        y: bounds.origin.y as f32,
        width: bounds.size.width as f32,
        height: bounds.size.height as f32,
    };
    let target = RecordTarget {
        rect: ScreenRect {
            x: monitor.x + 10.0,
            y: monitor.y + 10.0,
            width: 100.0,
            height: 100.0,
        },
        monitor,
        scale: 1.0,
    };
    let out = std::env::temp_dir().join(format!("kesit-rec-drop-{}.mp4", std::process::id()));
    let recorder = Recorder::start(&target, &out).expect("start");
    sleep(Duration::from_millis(300));
    drop(recorder);
    assert!(!out.exists());
}
