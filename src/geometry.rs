//! Pure geometry: selection to physical crop, multi-monitor stitching,
//! window sizing.

use crate::platform::ScreenRect;

/// Selections smaller than this (in logical points, either side) are treated
/// as clicks and ignored.
pub const MIN_SELECTION_POINTS: f32 = 4.0;

/// A crop rectangle in physical image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Converts a drag between two logical points (relative to the overlay's
/// top-left) into a crop of the physical screenshot.
///
/// The overlay shows the whole screenshot stretched over `view` logical
/// points, so the logical-to-physical ratio is taken from the image and view
/// sizes rather than trusted from the reported scale factor. The selection is
/// clamped to the view; outer edges are rounded outwards so a selection never
/// loses a partially covered pixel. Returns `None` for tiny selections or a
/// degenerate view. The overlay goes through [`stitch`], which reduces to this
/// on one monitor; kept as the reference its tests compare against.
#[cfg(test)]
pub fn selection_to_crop(
    a: (f32, f32),
    b: (f32, f32),
    view: (f32, f32),
    image: (u32, u32),
) -> Option<CropRect> {
    let (view_w, view_h) = view;
    let (img_w, img_h) = image;
    if !(view_w > 0.0 && view_h > 0.0) || img_w == 0 || img_h == 0 {
        return None;
    }
    let clamp_x = |v: f32| v.clamp(0.0, view_w);
    let clamp_y = |v: f32| v.clamp(0.0, view_h);
    let (x0, x1) = min_max(clamp_x(a.0), clamp_x(b.0));
    let (y0, y1) = min_max(clamp_y(a.1), clamp_y(b.1));
    if !(x1 - x0 >= MIN_SELECTION_POINTS && y1 - y0 >= MIN_SELECTION_POINTS) {
        return None;
    }
    Some(points_to_crop((x0, y0), (x1, y1), view, image))
}

/// Crops the points `(x0, y0)..(x1, y1)`, already clamped to `view` and
/// ordered, out of an `image` stretched over `view`. Outer edges round
/// outwards; the crop is at least one pixel on each side.
fn points_to_crop(
    (x0, y0): (f32, f32),
    (x1, y1): (f32, f32),
    (view_w, view_h): (f32, f32),
    (img_w, img_h): (u32, u32),
) -> CropRect {
    let sx = img_w as f32 / view_w;
    let sy = img_h as f32 / view_h;
    let px0 = ((x0 * sx).floor() as u32).min(img_w - 1);
    let py0 = ((y0 * sy).floor() as u32).min(img_h - 1);
    let px1 = ((x1 * sx).ceil() as u32).clamp(px0 + 1, img_w);
    let py1 = ((y1 * sy).ceil() as u32).clamp(py0 + 1, img_h);
    CropRect {
        x: px0,
        y: py0,
        width: px1 - px0,
        height: py1 - py0,
    }
}

/// One monitor as the stitcher sees it: where it sits in global logical
/// points and the size of its screenshot in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorArea {
    pub screen: ScreenRect,
    pub image: (u32, u32),
}

/// The part of a selection that falls on one monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    /// Index into the monitors passed to [`stitch`].
    pub monitor: usize,
    /// What to cut from that monitor's screenshot.
    pub crop: CropRect,
    /// Where it goes in the output image (scaled when the sizes differ).
    pub dest: CropRect,
}

/// How to build the output image of a selection that may span monitors.
#[derive(Debug, Clone, PartialEq)]
pub struct Stitch {
    pub width: u32,
    pub height: u32,
    /// Output pixels per logical point: the highest scale among the
    /// monitors the selection touches, so no part is downsampled.
    pub scale: f32,
    pub pieces: Vec<Piece>,
}

/// A monitor a selection touches, with the clamped corners in global points.
type Hit = (usize, (f32, f32), (f32, f32));

/// Turns a drag between two global logical points into the pieces of each
/// monitor it covers. The output is the bounding box of those pieces; parts
/// of it no monitor covers (beside a shorter monitor, say) stay transparent.
/// A selection on one monitor gives exactly
/// [`selection_to_crop`]'s crop. Returns `None` for tiny selections or ones
/// that miss every monitor.
pub fn stitch(a: (f32, f32), b: (f32, f32), monitors: &[MonitorArea]) -> Option<Stitch> {
    if ![a.0, a.1, b.0, b.1].iter().all(|v| v.is_finite()) {
        return None;
    }
    let (x0, x1) = min_max(a.0, b.0);
    let (y0, y1) = min_max(a.1, b.1);
    let mut hits: Vec<Hit> = Vec::new();
    for (i, m) in monitors.iter().enumerate() {
        let s = m.screen;
        if !(s.width > 0.0 && s.height > 0.0) || m.image.0 == 0 || m.image.1 == 0 {
            continue;
        }
        let (ix0, ix1) = (x0.max(s.x), x1.min(s.x + s.width));
        let (iy0, iy1) = (y0.max(s.y), y1.min(s.y + s.height));
        if ix1 > ix0 && iy1 > iy0 {
            hits.push((i, (ix0, iy0), (ix1, iy1)));
        }
    }
    let bx0 = hits.iter().map(|h| h.1.0).reduce(f32::min)?;
    let by0 = hits.iter().map(|h| h.1.1).reduce(f32::min)?;
    let bx1 = hits.iter().map(|h| h.2.0).reduce(f32::max)?;
    let by1 = hits.iter().map(|h| h.2.1).reduce(f32::max)?;
    if !(bx1 - bx0 >= MIN_SELECTION_POINTS && by1 - by0 >= MIN_SELECTION_POINTS) {
        return None;
    }
    let local_crop = |&(i, (gx0, gy0), (gx1, gy1)): &Hit| {
        let m = monitors[i];
        let s = m.screen;
        points_to_crop(
            (gx0 - s.x, gy0 - s.y),
            (gx1 - s.x, gy1 - s.y),
            (s.width, s.height),
            m.image,
        )
    };
    let pixels_per_point = |i: usize| monitors[i].image.0 as f32 / monitors[i].screen.width;
    if let [hit] = hits.as_slice() {
        let crop = local_crop(hit);
        return Some(Stitch {
            width: crop.width,
            height: crop.height,
            scale: pixels_per_point(hit.0),
            pieces: vec![Piece {
                monitor: hit.0,
                crop,
                dest: CropRect {
                    x: 0,
                    y: 0,
                    width: crop.width,
                    height: crop.height,
                },
            }],
        });
    }
    let scale = hits
        .iter()
        .map(|h| pixels_per_point(h.0))
        .fold(1.0_f32, f32::max);
    let width = (((bx1 - bx0) * scale).ceil() as u32).max(1);
    let height = (((by1 - by0) * scale).ceil() as u32).max(1);
    let pieces = hits
        .iter()
        .map(|hit| {
            let (_, (gx0, gy0), (gx1, gy1)) = *hit;
            let dx0 = (((gx0 - bx0) * scale).floor() as u32).min(width - 1);
            let dy0 = (((gy0 - by0) * scale).floor() as u32).min(height - 1);
            let dx1 = (((gx1 - bx0) * scale).ceil() as u32).clamp(dx0 + 1, width);
            let dy1 = (((gy1 - by0) * scale).ceil() as u32).clamp(dy0 + 1, height);
            Piece {
                monitor: hit.0,
                crop: local_crop(hit),
                dest: CropRect {
                    x: dx0,
                    y: dy0,
                    width: dx1 - dx0,
                    height: dy1 - dy0,
                },
            }
        })
        .collect();
    Some(Stitch {
        width,
        height,
        scale,
        pieces,
    })
}

fn min_max(a: f32, b: f32) -> (f32, f32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Scales `content` down (never up) so it fits inside `max`, keeping the
/// aspect ratio. Returns the scale factor applied.
pub fn fit_scale(content: (f32, f32), max: (f32, f32)) -> f32 {
    if !(content.0 > 0.0 && content.1 > 0.0) {
        return 1.0;
    }
    (max.0 / content.0).min(max.1 / content.1).clamp(0.0, 1.0)
}

/// Editor window inner size for an image of `image_points` logical points
/// shown with `pad` points of backdrop on every side below a toolbar of
/// `toolbar_h`. The image is scaled down (never up) to fit 90% of `screen`;
/// the window is never smaller than `min` (whose width is the toolbar's).
pub fn editor_window_size(
    image_points: (f32, f32),
    toolbar_h: f32,
    pad: f32,
    screen: (f32, f32),
    min: (f32, f32),
) -> (f32, f32) {
    let max = (
        screen.0 * 0.9 - 2.0 * pad,
        screen.1 * 0.9 - toolbar_h - 2.0 * pad,
    );
    let s = fit_scale(image_points, (max.0.max(1.0), max.1.max(1.0)));
    let w = (image_points.0 * s + 2.0 * pad).max(min.0);
    let h = (image_points.1 * s + 2.0 * pad + toolbar_h).max(min.1);
    (w.round(), h.round())
}

/// The region a recording drag between the global points `a` and `b`
/// covers, clamped to `monitor` (a recording never spans monitors) and
/// rounded outwards to whole points. Returns `None` when what is left is
/// smaller than [`MIN_SELECTION_POINTS`] on a side.
pub fn record_region(a: (f32, f32), b: (f32, f32), monitor: ScreenRect) -> Option<ScreenRect> {
    if ![a.0, a.1, b.0, b.1].iter().all(|v| v.is_finite()) {
        return None;
    }
    let (x0, x1) = min_max(a.0, b.0);
    let (y0, y1) = min_max(a.1, b.1);
    let m = monitor;
    let x0 = x0.floor().max(m.x);
    let y0 = y0.floor().max(m.y);
    let x1 = x1.ceil().min(m.x + m.width);
    let y1 = y1.ceil().min(m.y + m.height);
    if !(x1 - x0 >= MIN_SELECTION_POINTS && y1 - y0 >= MIN_SELECTION_POINTS) {
        return None;
    }
    Some(ScreenRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: ScreenRect = ScreenRect {
        x: 0.0,
        y: 0.0,
        width: 500.0,
        height: 300.0,
    };

    #[test]
    fn record_region_clamps_to_its_monitor_and_rounds_out() {
        let r = record_region((450.2, 100.7), (600.0, 400.0), MONITOR).expect("region");
        assert_eq!(
            r,
            ScreenRect {
                x: 450.0,
                y: 100.0,
                width: 50.0,
                height: 200.0
            }
        );
        // Reversed drags are the same region.
        assert_eq!(
            record_region((600.0, 400.0), (450.2, 100.7), MONITOR),
            Some(r)
        );
    }

    #[test]
    fn record_region_refuses_slivers() {
        assert_eq!(record_region((10.0, 10.0), (12.0, 200.0), MONITOR), None);
        // Mostly on another monitor: only a sliver is left on this one.
        assert_eq!(record_region((498.0, 10.0), (800.0, 200.0), MONITOR), None);
        assert_eq!(record_region((f32::NAN, 0.0), (10.0, 10.0), MONITOR), None);
    }

    #[test]
    fn retina_doubles() {
        let c = selection_to_crop((10.0, 20.0), (110.0, 70.0), (1512.0, 982.0), (3024, 1964))
            .expect("crop");
        assert_eq!(
            c,
            CropRect {
                x: 20,
                y: 40,
                width: 200,
                height: 100
            }
        );
    }

    #[test]
    fn non_retina_identity_and_reversed_drag() {
        let c = selection_to_crop(
            (300.0, 200.0),
            (100.0, 50.0),
            (1920.0, 1080.0),
            (1920, 1080),
        )
        .expect("crop");
        assert_eq!(
            c,
            CropRect {
                x: 100,
                y: 50,
                width: 200,
                height: 150
            }
        );
    }

    #[test]
    fn fractional_points_round_outwards() {
        let c = selection_to_crop((10.3, 10.3), (20.6, 20.6), (100.0, 100.0), (200, 200))
            .expect("crop");
        assert_eq!(c.x, 20);
        assert_eq!(c.y, 20);
        assert_eq!(c.width, 42 - 20);
        assert_eq!(c.height, 42 - 20);
    }

    #[test]
    fn clamps_to_screen() {
        let c = selection_to_crop(
            (-50.0, -50.0),
            (5000.0, 5000.0),
            (1512.0, 982.0),
            (3024, 1964),
        )
        .expect("crop");
        assert_eq!(
            c,
            CropRect {
                x: 0,
                y: 0,
                width: 3024,
                height: 1964
            }
        );
        let c = selection_to_crop(
            (1500.0, 970.0),
            (1600.0, 1100.0),
            (1512.0, 982.0),
            (3024, 1964),
        )
        .expect("crop at edge");
        assert_eq!(c.x + c.width, 3024);
        assert_eq!(c.y + c.height, 1964);
    }

    #[test]
    fn tiny_selections_ignored() {
        assert!(
            selection_to_crop((10.0, 10.0), (10.0, 10.0), (100.0, 100.0), (200, 200)).is_none()
        );
        assert!(
            selection_to_crop((10.0, 10.0), (12.0, 80.0), (100.0, 100.0), (200, 200)).is_none()
        );
        assert!(
            selection_to_crop((10.0, 10.0), (80.0, 13.9), (100.0, 100.0), (200, 200)).is_none()
        );
        // Entirely off-screen collapses to a sliver and is ignored.
        assert!(
            selection_to_crop((-50.0, -50.0), (-10.0, -10.0), (100.0, 100.0), (200, 200)).is_none()
        );
        assert!(
            selection_to_crop((10.0, 10.0), (14.0, 14.0), (100.0, 100.0), (200, 200)).is_some()
        );
    }

    #[test]
    fn degenerate_inputs() {
        assert!(selection_to_crop((0.0, 0.0), (50.0, 50.0), (0.0, 100.0), (200, 200)).is_none());
        assert!(selection_to_crop((0.0, 0.0), (50.0, 50.0), (100.0, 100.0), (0, 200)).is_none());
        assert!(
            selection_to_crop((f32::NAN, 0.0), (50.0, 50.0), (100.0, 100.0), (200, 200)).is_none()
        );
    }

    fn area(x: f32, y: f32, w: f32, h: f32, scale: u32) -> MonitorArea {
        MonitorArea {
            screen: ScreenRect {
                x,
                y,
                width: w,
                height: h,
            },
            image: (w as u32 * scale, h as u32 * scale),
        }
    }

    fn crop(x: u32, y: u32, width: u32, height: u32) -> CropRect {
        CropRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn stitch_on_one_monitor_matches_selection_to_crop() {
        let monitors = [
            area(0.0, 0.0, 1512.0, 982.0, 2),
            area(1512.0, 0.0, 1920.0, 1080.0, 1),
        ];
        let s = stitch((10.3, 20.0), (110.6, 70.0), &monitors).expect("stitch");
        let c = selection_to_crop((10.3, 20.0), (110.6, 70.0), (1512.0, 982.0), (3024, 1964))
            .expect("crop");
        assert_eq!(s.pieces.len(), 1);
        assert_eq!(s.pieces[0].crop, c);
        assert_eq!(s.pieces[0].dest, crop(0, 0, c.width, c.height));
        assert_eq!((s.width, s.height, s.scale), (c.width, c.height, 2.0));
        // On the second monitor, in its own coordinates.
        let s = stitch((1612.0, 50.0), (1712.0, 150.0), &monitors).expect("stitch");
        assert_eq!(s.pieces[0].monitor, 1);
        assert_eq!(s.pieces[0].crop, crop(100, 50, 100, 100));
        assert_eq!(s.scale, 1.0);
    }

    #[test]
    fn stitch_across_monitors_upscales_to_the_sharpest() {
        let monitors = [
            area(0.0, 0.0, 1920.0, 1080.0, 1),
            area(1920.0, 0.0, 1920.0, 1080.0, 2),
        ];
        let s = stitch((2200.0, 600.0), (1800.0, 500.0), &monitors).expect("stitch");
        assert_eq!((s.width, s.height, s.scale), (800, 200, 2.0));
        assert_eq!(
            s.pieces,
            vec![
                Piece {
                    monitor: 0,
                    crop: crop(1800, 500, 120, 100),
                    dest: crop(0, 0, 240, 200),
                },
                Piece {
                    monitor: 1,
                    crop: crop(0, 1000, 560, 200),
                    dest: crop(240, 0, 560, 200),
                },
            ]
        );
    }

    #[test]
    fn stitch_clamps_to_the_monitors_and_ignores_misses() {
        // Different heights side by side: the bounding box spans both, the
        // area below the shorter monitor stays empty.
        let monitors = [
            area(0.0, 0.0, 100.0, 100.0, 1),
            area(100.0, 0.0, 100.0, 50.0, 1),
        ];
        let s = stitch((-20.0, -20.0), (500.0, 500.0), &monitors).expect("stitch");
        assert_eq!((s.width, s.height), (200, 100));
        assert_eq!(s.pieces[1].dest, crop(100, 0, 100, 50));
        assert!(stitch((300.0, 300.0), (400.0, 400.0), &monitors).is_none());
        assert!(stitch((10.0, 10.0), (12.0, 80.0), &monitors).is_none());
        assert!(stitch((f32::NAN, 10.0), (50.0, 80.0), &monitors).is_none());
        assert!(stitch((0.0, 0.0), (50.0, 50.0), &[]).is_none());
    }

    #[test]
    fn window_sizing() {
        // Small crop: the window is as wide as the toolbar, never narrower.
        assert_eq!(
            editor_window_size((100.0, 50.0), 52.0, 24.0, (1512.0, 982.0), (760.0, 360.0)),
            (760.0, 360.0)
        );
        // Medium crop: shown 1:1 with padding on every side.
        assert_eq!(
            editor_window_size((900.0, 500.0), 52.0, 24.0, (1512.0, 982.0), (760.0, 360.0)),
            (948.0, 600.0)
        );
        // Huge crop: scaled down to fit 90% of the screen, padding included.
        let (w, h) = editor_window_size(
            (3000.0, 2000.0),
            52.0,
            24.0,
            (1512.0, 982.0),
            (760.0, 360.0),
        );
        assert!(w <= 1512.0 * 0.9 + 0.5 && h <= 982.0 * 0.9 + 0.5, "{w}x{h}");
        // The toolbar minimum wins even on a tiny screen.
        let (w, _) = editor_window_size((10.0, 10.0), 52.0, 24.0, (600.0, 400.0), (760.0, 360.0));
        assert_eq!(w, 760.0);
        assert!(fit_scale((3000.0, 2000.0), (100.0, 100.0)) < 0.05);
        assert_eq!(fit_scale((10.0, 10.0), (100.0, 100.0)), 1.0);
    }
}
