//! Pause-aware timestamp arithmetic for the recorder (pure, tested).
//!
//! All times are nanoseconds on the host clock, the clock ScreenCaptureKit
//! stamps its sample buffers with. A pause is a span `[from, to)` of that
//! clock: frames presented inside it are dropped, and frames after it are
//! shifted back by its length, so the file has no gap and `elapsed` leaves
//! the paused time out.

/// The recorder's view of time: when it started, and where it was paused.
#[derive(Debug, Clone)]
pub(super) struct Timeline {
    start: i64,
    /// Closed pauses, in order, each `[from, to)`.
    pauses: Vec<(i64, i64)>,
    /// Start of the pause in progress, if any.
    paused_at: Option<i64>,
    /// Output time of the last accepted frame.
    last_out: Option<i64>,
}

impl Timeline {
    pub(super) fn new(start: i64) -> Self {
        Self {
            start,
            pauses: Vec::new(),
            paused_at: None,
            last_out: None,
        }
    }

    pub(super) fn is_paused(&self) -> bool {
        self.paused_at.is_some()
    }

    /// Starts a pause at `now`; a second pause while paused is ignored.
    pub(super) fn pause(&mut self, now: i64) {
        if self.paused_at.is_none() {
            self.paused_at = Some(now.max(self.resume_floor()));
        }
    }

    /// Ends the pause in progress at `now`; ignored when not paused.
    pub(super) fn resume(&mut self, now: i64) {
        if let Some(from) = self.paused_at.take() {
            self.pauses.push((from, now.max(from)));
        }
    }

    /// The earliest time a new pause may start: pauses never overlap.
    fn resume_floor(&self) -> i64 {
        self.pauses.last().map_or(i64::MIN, |&(_, to)| to)
    }

    /// Maps a source time to output time, or `None` when it falls in a pause.
    fn shift(&self, t: i64) -> Option<i64> {
        if self.paused_at.is_some_and(|from| t >= from) {
            return None;
        }
        let mut offset = 0;
        for &(from, to) in &self.pauses {
            if t < from {
                break;
            }
            if t < to {
                return None;
            }
            offset += to - from;
        }
        Some(t - offset)
    }

    /// Output time for a frame presented at `pts`, or `None` when the frame
    /// must be dropped (inside a pause, or not after the previous frame).
    pub(super) fn frame(&mut self, pts: i64) -> Option<i64> {
        let out = self.shift(pts)?;
        if self.last_out.is_some_and(|last| out <= last) {
            return None;
        }
        self.last_out = Some(out);
        Some(out)
    }

    /// Output time at which the recording ends when stopped at `now`.
    /// Never before the last frame, so the session end is valid.
    pub(super) fn end(&self, now: i64) -> i64 {
        let t = self.paused_at.map_or(now, |from| from.min(now));
        let paused: i64 = self.pauses.iter().map(|&(from, to)| to - from).sum();
        let end = t - paused;
        self.last_out.map_or(end, |last| end.max(last))
    }

    /// Recorded time since `start`, without paused spans.
    pub(super) fn elapsed(&self, now: i64) -> i64 {
        let t = self.paused_at.map_or(now, |from| from.min(now));
        let paused: i64 = self.pauses.iter().map(|&(from, to)| to - from).sum();
        (t - self.start - paused).max(0)
    }
}

/// A CoreMedia time (`value / timescale` seconds) in nanoseconds, or `None`
/// when the time is invalid, infinite or has no timescale.
pub(super) fn to_nanos(value: i64, timescale: i32, valid_finite: bool) -> Option<i64> {
    if !valid_finite || timescale <= 0 {
        return None;
    }
    let ns = i128::from(value) * 1_000_000_000 / i128::from(timescale);
    i64::try_from(ns).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn frames_without_pause_pass_through() {
        let mut t = Timeline::new(0);
        assert_eq!(t.frame(10 * MS), Some(10 * MS));
        assert_eq!(t.frame(26 * MS), Some(26 * MS));
        assert_eq!(t.end(1000 * MS), 1000 * MS);
        assert_eq!(t.elapsed(1000 * MS), 1000 * MS);
    }

    #[test]
    fn pause_drops_frames_and_closes_the_gap() {
        let mut t = Timeline::new(0);
        assert_eq!(t.frame(100 * MS), Some(100 * MS));
        t.pause(200 * MS);
        assert!(t.is_paused());
        assert_eq!(t.frame(250 * MS), None);
        t.resume(700 * MS);
        assert!(!t.is_paused());
        // A late frame from before the pause still keeps its time.
        assert_eq!(t.frame(150 * MS), Some(150 * MS));
        assert_eq!(t.frame(650 * MS), None, "inside the closed pause");
        assert_eq!(t.frame(700 * MS), Some(200 * MS), "no gap after resume");
        assert_eq!(t.frame(800 * MS), Some(300 * MS));
        assert_eq!(t.end(1000 * MS), 500 * MS);
        assert_eq!(t.elapsed(1000 * MS), 500 * MS);
    }

    #[test]
    fn output_is_strictly_monotonic() {
        let mut t = Timeline::new(0);
        assert_eq!(t.frame(100 * MS), Some(100 * MS));
        assert_eq!(t.frame(100 * MS), None);
        assert_eq!(t.frame(90 * MS), None);
        assert_eq!(t.frame(101 * MS), Some(101 * MS));
    }

    #[test]
    fn several_pauses_accumulate() {
        let mut t = Timeline::new(0);
        t.pause(100 * MS);
        t.resume(300 * MS);
        t.pause(400 * MS);
        t.resume(450 * MS);
        assert_eq!(t.frame(500 * MS), Some(250 * MS));
        assert_eq!(t.elapsed(600 * MS), 350 * MS);
    }

    #[test]
    fn elapsed_freezes_while_paused_and_stop_while_paused_ends_at_pause() {
        let mut t = Timeline::new(1000 * MS);
        t.pause(1400 * MS);
        assert_eq!(t.elapsed(1400 * MS), 400 * MS);
        assert_eq!(t.elapsed(9000 * MS), 400 * MS);
        assert_eq!(t.end(9000 * MS), 1400 * MS);
    }

    #[test]
    fn repeated_pause_and_resume_are_ignored() {
        let mut t = Timeline::new(0);
        t.resume(50 * MS);
        t.pause(100 * MS);
        t.pause(200 * MS);
        t.resume(300 * MS);
        t.resume(400 * MS);
        assert_eq!(t.elapsed(500 * MS), 300 * MS);
    }

    #[test]
    fn end_is_never_before_the_last_frame() {
        let mut t = Timeline::new(0);
        assert_eq!(t.frame(500 * MS), Some(500 * MS));
        assert_eq!(t.end(400 * MS), 500 * MS);
    }

    #[test]
    fn elapsed_is_never_negative() {
        let t = Timeline::new(1000 * MS);
        assert_eq!(t.elapsed(0), 0);
    }

    #[test]
    fn nanos_conversion() {
        assert_eq!(to_nanos(3, 2, true), Some(1_500_000_000));
        assert_eq!(to_nanos(1, 600, true), Some(1_666_666));
        assert_eq!(to_nanos(1, 0, true), None);
        assert_eq!(to_nanos(1, 1, false), None);
        assert_eq!(to_nanos(i64::MAX, 1, true), None);
    }
}
