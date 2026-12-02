//! Region → stream geometry (pure, tested).

/// A rectangle in points: `(x, y, width, height)`.
pub(super) type Rect = (f64, f64, f64, f64);

/// H.264's largest frame at level 5.2 (36864 macroblocks), e.g. 4096 × 2304.
const MAX_PIXELS: f64 = 4096.0 * 2304.0;
/// Largest side the encoder accepts.
const MAX_SIDE: f64 = 4096.0;

/// What the stream captures and at what size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct StreamGeometry {
    /// The region relative to the display's top-left corner, in points.
    pub source: Rect,
    /// Output size in pixels, both even.
    pub width: usize,
    pub height: usize,
}

pub(super) fn contains(frame: Rect, x: f64, y: f64) -> bool {
    let (fx, fy, fw, fh) = frame;
    x >= fx && x < fx + fw && y >= fy && y < fy + fh
}

/// The part of `rect` (global points) on `display` (global points), with the
/// output size at `scale` pixels per point, capped to what H.264 encodes.
/// `None` when the region does not overlap the display or is degenerate.
pub(super) fn stream_geometry(rect: Rect, display: Rect, scale: f64) -> Option<StreamGeometry> {
    let (rx, ry, rw, rh) = rect;
    let (dx, dy, dw, dh) = display;
    let left = rx.max(dx);
    let top = ry.max(dy);
    let right = (rx + rw).min(dx + dw);
    let bottom = (ry + rh).min(dy + dh);
    let (w, h) = (right - left, bottom - top);
    // Written so that NaN anywhere fails the check.
    let usable = w >= 1.0 && h >= 1.0 && scale.is_finite() && scale > 0.0;
    if !usable {
        return None;
    }
    let (mut pw, mut ph) = (w * scale, h * scale);
    let shrink = (MAX_SIDE / pw.max(ph))
        .min((MAX_PIXELS / (pw * ph)).sqrt())
        .min(1.0);
    pw *= shrink;
    ph *= shrink;
    Some(StreamGeometry {
        source: (left - dx, top - dy, w, h),
        width: even(pw),
        height: even(ph),
    })
}

/// Nearest even pixel count, at least 2 (H.264 works on 2×2 chroma blocks).
fn even(v: f64) -> usize {
    let n = ((v / 2.0).round() * 2.0).max(2.0);
    n as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_is_relative_to_display_and_scaled() {
        let g = stream_geometry(
            (1540.0, 100.0, 300.0, 200.0),
            (1440.0, 0.0, 1920.0, 1080.0),
            2.0,
        )
        .unwrap();
        assert_eq!(g.source, (100.0, 100.0, 300.0, 200.0));
        assert_eq!((g.width, g.height), (600, 400));
    }

    #[test]
    fn sizes_are_even() {
        let g = stream_geometry((0.0, 0.0, 101.0, 51.0), (0.0, 0.0, 500.0, 500.0), 1.0).unwrap();
        assert_eq!((g.width % 2, g.height % 2), (0, 0));
        let g = stream_geometry((0.0, 0.0, 1.0, 1.0), (0.0, 0.0, 500.0, 500.0), 1.0).unwrap();
        assert_eq!((g.width, g.height), (2, 2));
    }

    #[test]
    fn region_is_clamped_to_the_display() {
        let g = stream_geometry(
            (-50.0, 900.0, 200.0, 400.0),
            (0.0, 0.0, 1000.0, 1000.0),
            1.0,
        )
        .unwrap();
        assert_eq!(g.source, (0.0, 900.0, 150.0, 100.0));
    }

    #[test]
    fn no_overlap_or_bad_scale_is_none() {
        assert!(
            stream_geometry((2000.0, 0.0, 10.0, 10.0), (0.0, 0.0, 100.0, 100.0), 1.0).is_none()
        );
        assert!(stream_geometry((0.0, 0.0, 10.0, 10.0), (0.0, 0.0, 100.0, 100.0), 0.0).is_none());
        assert!(stream_geometry((0.0, 0.0, 0.5, 10.0), (0.0, 0.0, 100.0, 100.0), 1.0).is_none());
    }

    #[test]
    fn huge_regions_are_capped_for_h264() {
        // A full 5K display at 2x: 5120 × 2880 points → 10240 × 5760 pixels.
        let g =
            stream_geometry((0.0, 0.0, 5120.0, 2880.0), (0.0, 0.0, 5120.0, 2880.0), 2.0).unwrap();
        assert!(g.width <= 4096 && g.height <= 4096);
        assert!((g.width * g.height) as f64 <= MAX_PIXELS + 4.0 * 4096.0);
        let aspect = g.width as f64 / g.height as f64;
        assert!((aspect - 16.0 / 9.0).abs() < 0.01);
    }

    #[test]
    fn contains_uses_half_open_edges() {
        let f = (0.0, 0.0, 10.0, 10.0);
        assert!(contains(f, 0.0, 0.0));
        assert!(!contains(f, 10.0, 5.0));
    }
}
