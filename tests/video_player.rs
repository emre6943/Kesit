//! `video::Player` end to end. AVPlayer only makes progress on the main
//! thread with a running run loop, which libtest's worker threads lack, so
//! this target has no test harness: `main` runs the checks on the real main
//! thread and pumps the run loop between polls, like the app's UI thread.

#[cfg(target_os = "macos")]
#[allow(dead_code)] // only part of the crate's code is used here
#[path = "../src/annotate.rs"]
mod annotate;
#[cfg(target_os = "macos")]
#[allow(dead_code, unused_imports)] // only the player is used here
#[path = "../src/video/mod.rs"]
mod video;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use objc2_foundation::{NSDate, NSRunLoop};

    fn pump() {
        let until = NSDate::dateWithTimeIntervalSinceNow(0.005);
        NSRunLoop::mainRunLoop().runUntilDate(&until);
    }

    fn wait_for_frame(player: &mut video::Player) -> Option<video::Frame> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some(frame) = player.poll_frame() {
                return Some(frame);
            }
            pump();
        }
        None
    }

    // 160×120, 30 frames at 30 fps; frame i has blue = 8 i.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/clip-160x120-30f.mp4");

    let worker = std::thread::spawn({
        let path = path.clone();
        move || video::Player::open(&path).is_err()
    });
    assert!(
        worker.join().expect("worker thread"),
        "refuses a non-main thread"
    );

    let mut player = video::Player::open(&path).expect("open");
    assert_eq!(player.size(), (160, 120));
    assert_eq!(player.duration(), Duration::from_secs(1));
    assert!(!player.is_playing());

    let first = wait_for_frame(&mut player).expect("first frame while paused");
    assert_eq!((first.width, first.height), (160, 120));
    assert_eq!(first.rgba.len(), 160 * 120 * 4);
    assert_eq!(first.time, Duration::ZERO);
    println!("first frame ok");

    // Paused seek: the frame at 0.5 s (index 15, blue ≈ 120) arrives.
    let started = Instant::now();
    player.seek(Duration::from_millis(500));
    let frame = wait_for_frame(&mut player).expect("frame after paused seek");
    println!("paused seek delivered in {:?}", started.elapsed());
    assert_eq!(frame.time, Duration::from_millis(500));
    let blue = frame.rgba[(60 * 160 + 120) * 4 + 2];
    assert!(blue.abs_diff(120) <= 12, "blue {blue}");
    assert_eq!(player.position(), Duration::from_millis(500));
    for _ in 0..20 {
        pump();
        assert!(player.poll_frame().is_none(), "no repeats while paused");
    }

    // Play to the end; then play again restarts from zero.
    player.play();
    assert!(player.is_playing());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut played = 0;
    while player.is_playing() && Instant::now() < deadline {
        if player.poll_frame().is_some() {
            played += 1;
        }
        pump();
    }
    println!("played {played} frames of the second half");
    assert!(!player.is_playing(), "stops at the end");
    assert!(played >= 10, "only {played} frames while playing");
    assert!(player.position() + Duration::from_millis(1) >= player.duration());
    player.play();
    assert!(player.position() < Duration::from_millis(200));
    let frame = wait_for_frame(&mut player).expect("frame after restart");
    assert!(frame.time < Duration::from_millis(300));
    player.pause();
    assert!(!player.is_playing());
    println!("video_player: all checks passed");
}
