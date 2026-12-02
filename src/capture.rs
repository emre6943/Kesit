//! `kesit capture`: freeze every monitor, let the user drag a selection on
//! full-screen overlays (one window per monitor; a drag may cross them), then
//! open the editor on the stitched crop. A right-drag records the region
//! instead (see `crate::record`).

use anyhow::{Context, Result, anyhow};
use egui::{Color32, FontId, Pos2, Rect, Stroke, StrokeKind, TextureHandle, pos2, vec2};
use image::RgbaImage;

use std::path::Path;

use crate::config::Config;
use crate::editor;
use crate::geometry::{self, MonitorArea, Stitch};
use crate::gui;
use crate::lock;
use crate::platform::{self, ScreenRect};
use crate::record::{self, RecordTarget};

/// A frozen screenshot of one monitor.
pub struct MonitorShot {
    /// Physical pixels.
    pub image: RgbaImage,
    /// The monitor in global logical coordinates.
    pub screen: ScreenRect,
}

/// Every monitor, frozen at the same moment. The first is the one under the
/// cursor: its overlay is the root window and takes keyboard focus.
pub struct Shot {
    pub monitors: Vec<MonitorShot>,
}

impl Shot {
    fn areas(&self) -> Vec<MonitorArea> {
        self.monitors
            .iter()
            .map(|m| MonitorArea {
                screen: m.screen,
                image: m.image.dimensions(),
            })
            .collect()
    }

    /// The monitor containing the global point `p`.
    fn monitor_at(&self, p: Pos2) -> Option<usize> {
        self.monitors.iter().position(|m| {
            let s = m.screen;
            p.x >= s.x && p.x < s.x + s.width && p.y >= s.y && p.y < s.y + s.height
        })
    }
}

/// What the user selected on the overlays.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub stitch: Stitch,
    /// The monitor the editor opens on: where the selection ended.
    pub monitor: usize,
}

/// How the overlays were left (other than cancelled).
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// A left-drag or click: annotate a screenshot of the selection.
    Shot(Selection),
    /// A right-drag or right click: record that region.
    Record(RecordTarget),
}

pub fn run() -> Result<()> {
    let Some(overlay_lock) = lock::try_lock(&lock::overlay_lock_path()?)? else {
        eprintln!("kesit: a selection is already on screen");
        return Ok(());
    };
    let config = Config::load();
    let shot = grab().context("capturing the screen")?;
    let outcome = select(&shot)?;
    drop(overlay_lock);
    match outcome {
        None => Ok(()),
        Some(Outcome::Shot(selection)) => {
            let image = compose(&shot, &selection.stitch);
            let screen = shot.monitors[selection.monitor].screen;
            drop(shot);
            editor::run(image, selection.stitch.scale, screen, config)
        }
        Some(Outcome::Record(target)) => {
            // The frozen screenshots are not needed while recording.
            drop(shot);
            record::run(target, config)
        }
    }
}

/// Builds the selected image: each monitor's piece, scaled to the output
/// scale where its monitor is less sharp. Gaps between monitors of
/// different sizes stay transparent.
fn compose(shot: &Shot, stitch: &Stitch) -> RgbaImage {
    if let [piece] = stitch.pieces.as_slice() {
        let c = piece.crop;
        let image = &shot.monitors[piece.monitor].image;
        return image::imageops::crop_imm(image, c.x, c.y, c.width, c.height).to_image();
    }
    let mut out = RgbaImage::new(stitch.width, stitch.height);
    for piece in &stitch.pieces {
        let (c, d) = (piece.crop, piece.dest);
        let image = &shot.monitors[piece.monitor].image;
        let part = image::imageops::crop_imm(image, c.x, c.y, c.width, c.height).to_image();
        let part = if (c.width, c.height) == (d.width, d.height) {
            part
        } else {
            image::imageops::resize(
                &part,
                d.width,
                d.height,
                image::imageops::FilterType::Triangle,
            )
        };
        image::imageops::replace(&mut out, &part, i64::from(d.x), i64::from(d.y));
    }
    out
}

/// `kesit edit <image>`: opens the editor on an existing image, centred on
/// the monitor under the cursor and shown at that monitor's scale.
pub fn edit_file(path: &Path) -> Result<()> {
    let config = Config::load();
    let image = read_image(path).with_context(|| format!("reading {}", path.display()))?;
    if image.width() == 0 || image.height() == 0 {
        return Err(anyhow!("{} is empty", path.display()));
    }
    let (screen, scale) = cursor_monitor()?;
    editor::run(image, scale, screen, config)
}

/// `kesit view <video>`: opens the viewer (the editor in video mode) on a
/// recording, centred on the monitor under the cursor.
pub fn view_file(path: &Path) -> Result<()> {
    let config = Config::load();
    let (screen, scale) = cursor_monitor()?;
    editor::run_video(path, scale, screen, config)
}

/// The monitor under the cursor (else the primary one) in global logical
/// points, and its pixels per point.
pub fn cursor_monitor() -> Result<(ScreenRect, f32)> {
    monitor_geometry(&pick_monitor()?)
}

/// Largest side `kesit edit` accepts; an 8K screenshot is 7680 wide.
const MAX_IMAGE_SIDE: u32 = 16_384;
/// Decoder allocation cap. The editor holds a few copies of the image (the
/// original, the pixelated preview, the export), so this bounds the total.
const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;

/// Decodes by content, not extension, with size limits checked before any
/// pixel buffer is allocated.
fn read_image(path: &Path) -> Result<RgbaImage> {
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    Ok(reader.decode()?.to_rgba8())
}

fn pick_monitor() -> Result<xcap::Monitor> {
    if let Some((x, y)) = platform::cursor_position() {
        match xcap::Monitor::from_point(x, y) {
            Ok(m) => return Ok(m),
            Err(err) => eprintln!("kesit: no monitor at cursor ({x}, {y}): {err}"),
        }
    }
    let monitors = xcap::Monitor::all().map_err(|e| anyhow!("listing monitors: {e}"))?;
    let primary = monitors
        .iter()
        .position(|m| m.is_primary().unwrap_or(false))
        .unwrap_or(0);
    monitors
        .into_iter()
        .nth(primary)
        .context("no monitors found")
}

fn xcap_err(what: &'static str) -> impl Fn(xcap::XCapError) -> anyhow::Error {
    move |e| anyhow!("{what}: {e}")
}

/// The monitor in global logical coordinates, and its pixels per point.
fn monitor_geometry(monitor: &xcap::Monitor) -> Result<(ScreenRect, f32)> {
    let x = monitor.x().map_err(xcap_err("monitor x"))? as f32;
    let y = monitor.y().map_err(xcap_err("monitor y"))? as f32;
    let w = monitor.width().map_err(xcap_err("monitor width"))? as f32;
    let h = monitor.height().map_err(xcap_err("monitor height"))? as f32;
    let scale = monitor.scale_factor().unwrap_or(1.0).max(0.1);
    // macOS reports monitor bounds in points already; X11 reports pixels.
    let to_logical = if cfg!(target_os = "macos") {
        1.0
    } else {
        scale
    };
    let screen = ScreenRect {
        x: x / to_logical,
        y: y / to_logical,
        width: w / to_logical,
        height: h / to_logical,
    };
    Ok((screen, scale))
}

/// Grabs the monitor under the cursor, then every other one. Only the first
/// is required; another that fails is left without an overlay.
pub fn grab() -> Result<Shot> {
    let first = grab_monitor(&pick_monitor()?)?;
    let mut monitors = vec![first];
    match xcap::Monitor::all() {
        Ok(all) => {
            for monitor in all {
                let same = monitor_geometry(&monitor)
                    .is_ok_and(|(screen, _)| monitors.iter().any(|m| m.screen == screen));
                if same {
                    continue;
                }
                match grab_monitor(&monitor) {
                    Ok(shot) => monitors.push(shot),
                    Err(err) => eprintln!("kesit: skipping a monitor: {err:#}"),
                }
            }
        }
        Err(err) => eprintln!("kesit: listing monitors: {err}"),
    }
    Ok(Shot { monitors })
}

fn grab_monitor(monitor: &xcap::Monitor) -> Result<MonitorShot> {
    let (screen, _) = monitor_geometry(monitor)?;
    let image = monitor.capture_image().map_err(xcap_err(
        "capturing the monitor (is Screen Recording permission granted?)",
    ))?;
    if image.width() == 0 || image.height() == 0 {
        return Err(anyhow!("the screenshot is empty"));
    }
    Ok(MonitorShot { image, screen })
}

/// Title of the overlay window on monitor `i`; extra overlays are found by
/// it (see `platform::setup_overlay_window_titled`).
fn overlay_title(i: usize) -> String {
    if i == 0 {
        "Kesit".to_owned()
    } else {
        format!("Kesit overlay {i}")
    }
}

fn overlay_viewport(i: usize, s: ScreenRect) -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(overlay_title(i))
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(false)
        .with_has_shadow(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_position(pos2(s.x, s.y))
        .with_inner_size(vec2(s.width, s.height))
}

/// Shows the overlays and returns what was chosen, or `None` if cancelled.
fn select(shot: &Shot) -> Result<Option<Outcome>> {
    let mut result: Option<Outcome> = None;
    let viewport = overlay_viewport(0, shot.monitors[0].screen);
    {
        let result = &mut result;
        gui::run("Kesit", viewport, move |_cc| {
            Box::new(Overlay::new(shot, result))
        })?;
    }
    Ok(result)
}

/// A drag in progress, in global logical points.
#[derive(Debug, Clone, Copy)]
struct Drag {
    /// The monitor whose window got the press; the window system keeps
    /// sending it the drag, with positions beyond its edges, until release.
    owner: usize,
    start: Pos2,
    current: Pos2,
    /// A right-drag: records instead of taking a screenshot, and stays on
    /// the monitor where it started.
    record: bool,
}

impl Drag {
    fn button(&self) -> egui::PointerButton {
        if self.record {
            egui::PointerButton::Secondary
        } else {
            egui::PointerButton::Primary
        }
    }
}

struct Overlay<'a> {
    shot: &'a Shot,
    areas: Vec<MonitorArea>,
    /// Per monitor, uploaded on its first frame (see `gui::load_texture`).
    textures: Vec<Option<TextureHandle>>,
    drag: Option<Drag>,
    /// The monitor the pointer was last seen over; Enter selects it.
    hover: Option<usize>,
    /// Set once the first drag starts; hides the hint for good.
    dragged: bool,
    /// Set when the overlays are closing, so no other window acts after.
    closing: bool,
    result: &'a mut Option<Outcome>,
    /// Frames shown so far, counted only during native window setup.
    setup_frames: u32,
}

impl<'a> Overlay<'a> {
    fn new(shot: &'a Shot, result: &'a mut Option<Outcome>) -> Self {
        Self {
            shot,
            areas: shot.areas(),
            textures: vec![None; shot.monitors.len()],
            drag: None,
            hover: None,
            dragged: false,
            closing: false,
            result,
            setup_frames: 0,
        }
    }

    fn close(&mut self, ctx: &egui::Context) {
        self.closing = true;
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
    }

    fn finish(&mut self, ctx: &egui::Context, stitch: Stitch, monitor: usize) {
        *self.result = Some(Outcome::Shot(Selection { stitch, monitor }));
        self.close(ctx);
    }

    /// What a recording drag from `start` to `end` records: the region on
    /// the monitor where it started, or that whole monitor for a click.
    fn record_target(&self, start: Pos2, end: Pos2, fallback: usize) -> Option<RecordTarget> {
        let m = self.shot.monitor_at(start).unwrap_or(fallback);
        let monitor = self.shot.monitors.get(m)?;
        let screen = monitor.screen;
        let rect = if start.distance(end) <= geometry::MIN_SELECTION_POINTS {
            screen
        } else {
            geometry::record_region((start.x, start.y), (end.x, end.y), screen)?
        };
        let scale = if screen.width > 0.0 {
            monitor.image.width() as f32 / screen.width
        } else {
            1.0
        };
        Some(RecordTarget {
            rect,
            monitor: screen,
            scale,
        })
    }

    fn stitch(&self, a: Pos2, b: Pos2) -> Option<Stitch> {
        geometry::stitch((a.x, a.y), (b.x, b.y), &self.areas)
    }

    fn whole_monitor(&self, i: usize) -> Option<Stitch> {
        let s = self.shot.monitors[i].screen;
        self.stitch(pos2(s.x, s.y), pos2(s.x + s.width, s.y + s.height))
    }
}

impl eframe::App for Overlay<'_> {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // The native windows exist from the first frame on; repeat the setup
        // for a couple of frames in case the window server moved them.
        let setup = self.setup_frames < 3;
        if setup {
            let focus = self.setup_frames > 0;
            if !platform::setup_overlay_window(frame, self.shot.monitors[0].screen, focus)
                && self.setup_frames == 0
            {
                #[cfg(target_os = "linux")]
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        let first_frame = self.setup_frames == 0;
        for i in 1..self.shot.monitors.len() {
            let screen = self.shot.monitors[i].screen;
            let id = egui::ViewportId::from_hash_of(("kesit-overlay", i));
            ctx.show_viewport_immediate(id, overlay_viewport(i, screen), |ui, _class| {
                if setup
                    && !platform::setup_overlay_window_titled(&overlay_title(i), screen)
                    && first_frame
                {
                    #[cfg(target_os = "linux")]
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                }
                self.monitor_ui(ui, i);
            });
        }
        if setup {
            self.setup_frames += 1;
            ctx.request_repaint();
        }
        self.monitor_ui(ui, 0);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }
}

impl Overlay<'_> {
    /// One frame of monitor `i`'s overlay (everything except native window
    /// setup). Its window shows that monitor at `view`; positions are turned
    /// into global points with the monitor's origin.
    fn monitor_ui(&mut self, ui: &mut egui::Ui, i: usize) {
        if self.closing {
            return;
        }
        let ctx = ui.ctx().clone();
        ctx.set_cursor_icon(egui::CursorIcon::Crosshair);

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            *self.result = None;
            self.close(&ctx);
            return;
        }

        let view = ui.max_rect();
        let screen = self.shot.monitors[i].screen;
        let to_global = vec2(screen.x, screen.y) - view.min.to_vec2();
        let (enter, double) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary),
            )
        });
        if enter || double {
            let m = if double { i } else { self.hover.unwrap_or(i) };
            if let Some(stitch) = self.whole_monitor(m) {
                self.finish(&ctx, stitch, m);
                return;
            }
        }
        let texture = self.textures[i].get_or_insert_with(|| {
            gui::load_texture(
                &ctx,
                "screenshot",
                &self.shot.monitors[i].image,
                egui::TextureOptions::LINEAR,
            )
        });
        let painter = ui.painter();
        painter.image(
            texture.id(),
            view,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );

        let button = self
            .drag
            .map_or(egui::PointerButton::Primary, |d| d.button());
        let (primary, secondary, down, released, pos) = ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.secondary_pressed(),
                i.pointer.button_down(button),
                i.pointer.button_released(button),
                i.pointer.latest_pos(),
            )
        });
        let global = pos.map(|p| p + to_global);
        if pos.is_some_and(|p| view.contains(p)) {
            self.hover = Some(i);
        }
        // Pressing the other button during a drag cancels it.
        let cancel = self
            .drag
            .is_some_and(|d| if d.record { primary } else { secondary });
        if cancel {
            self.drag = None;
        } else if (primary || secondary)
            && let Some(g) = global
        {
            self.drag = Some(Drag {
                owner: i,
                start: g,
                current: g,
                record: secondary && !primary,
            });
        } else if down
            && let Some(drag) = &mut self.drag
            && drag.owner == i
            && let Some(g) = global
        {
            drag.current = g;
            self.dragged |= drag.start.distance(g) > geometry::MIN_SELECTION_POINTS;
        }
        if released
            && let Some(drag) = self.drag
            && drag.owner == i
        {
            self.drag = None;
            let end = global.unwrap_or(drag.current);
            if drag.record {
                if let Some(target) = self.record_target(drag.start, end, i) {
                    *self.result = Some(Outcome::Record(target));
                    self.close(&ctx);
                    return;
                }
            } else {
                self.finish_shot(&ctx, drag, end, i);
                if self.closing {
                    return;
                }
            }
        }

        self.paint_drag(painter, view, to_global, i);
        if self.drag.is_none()
            && let Some(p) = pos
        {
            crosshair(painter, view, p);
        }
        if !self.dragged {
            hint(painter, view);
        }
    }

    /// Ends a screenshot drag released at `end` on monitor `i`'s window.
    fn finish_shot(&mut self, ctx: &egui::Context, drag: Drag, end: Pos2, i: usize) {
        // A click without a drag takes the whole monitor it landed on.
        if drag.start.distance(end) <= geometry::MIN_SELECTION_POINTS {
            let m = self.shot.monitor_at(drag.start).unwrap_or(i);
            if let Some(stitch) = self.whole_monitor(m) {
                self.finish(ctx, stitch, m);
                return;
            }
        }
        if let Some(stitch) = self.stitch(drag.start, end) {
            let m = self.shot.monitor_at(end).unwrap_or(i);
            self.finish(ctx, stitch, m);
        }
    }

    /// The selection being dragged, as seen on monitor `i`'s window: the
    /// rest dimmed, a white outline for a screenshot, a red one and a
    /// "REC" label for a recording (which is clamped to its monitor).
    fn paint_drag(&self, painter: &egui::Painter, view: Rect, to_global: egui::Vec2, i: usize) {
        let Some(drag) = self.drag else {
            return;
        };
        let (sel, label) = if drag.record {
            match self.record_target(drag.start, drag.current, drag.owner) {
                Some(t) if drag.start.distance(drag.current) > geometry::MIN_SELECTION_POINTS => {
                    let r = t.rect;
                    let rect = Rect::from_min_size(pos2(r.x, r.y), vec2(r.width, r.height));
                    let px = |v: f32| (v * t.scale).round() as u32;
                    let label = format!("● REC  {} × {}", px(r.width), px(r.height));
                    (rect, Some(label))
                }
                _ => (Rect::NOTHING, None),
            }
        } else {
            let label = self
                .stitch(drag.start, drag.current)
                .map(|st| format!("{} × {}", st.width, st.height));
            (Rect::from_two_pos(drag.start, drag.current), label)
        };
        let shown = sel.translate(-to_global).intersect(view);
        if !shown.is_positive() {
            painter.rect_filled(view, 0.0, DIM);
            return;
        }
        dim_outside(painter, view, shown);
        let outline = if drag.record {
            Stroke::new(2.0, REC_RED)
        } else {
            Stroke::new(1.0, Color32::WHITE)
        };
        painter.rect_stroke(shown, 0.0, outline, StrokeKind::Outside);
        // The label goes on the monitor the pointer is on (for a recording,
        // the one it is clamped to).
        let label_monitor = if drag.record {
            self.shot.monitor_at(drag.start)
        } else {
            self.shot.monitor_at(drag.current)
        };
        if label_monitor.unwrap_or(drag.owner) == i
            && let Some(text) = label
        {
            size_label(painter, view, shown, text);
        }
    }
}

const DIM: Color32 = Color32::from_black_alpha(110);
/// Outline of a region about to be recorded.
const REC_RED: Color32 = Color32::from_rgb(0xFF, 0x3B, 0x30);

fn dim_outside(painter: &egui::Painter, view: Rect, sel: Rect) {
    let rects = [
        Rect::from_min_max(view.min, pos2(view.max.x, sel.min.y)),
        Rect::from_min_max(pos2(view.min.x, sel.max.y), view.max),
        Rect::from_min_max(pos2(view.min.x, sel.min.y), pos2(sel.min.x, sel.max.y)),
        Rect::from_min_max(pos2(sel.max.x, sel.min.y), pos2(view.max.x, sel.max.y)),
    ];
    for r in rects {
        if r.is_positive() {
            painter.rect_filled(r, 0.0, DIM);
        }
    }
}

fn crosshair(painter: &egui::Painter, view: Rect, p: Pos2) {
    let stroke = Stroke::new(1.0, Color32::from_white_alpha(90));
    painter.line_segment([pos2(view.min.x, p.y), pos2(view.max.x, p.y)], stroke);
    painter.line_segment([pos2(p.x, view.min.y), pos2(p.x, view.max.y)], stroke);
}

/// The usage hint at the top centre, until the first drag.
fn hint(painter: &egui::Painter, view: Rect) {
    let text = "Drag to select  ·  Right-drag to record  ·  Click or Enter for full screen  ·  Esc to cancel";
    let galley = painter.layout_no_wrap(text.into(), FontId::proportional(14.0), Color32::WHITE);
    let pad = vec2(14.0, 8.0);
    let size = galley.size() + pad * 2.0;
    let min = pos2(view.center().x - size.x / 2.0, view.min.y + 64.0);
    painter.rect_filled(
        Rect::from_min_size(min, size),
        10.0,
        Color32::from_black_alpha(170),
    );
    painter.galley(min + pad, galley, Color32::WHITE);
}

/// `text` (the size in output pixels) below the selection, or inside it at
/// the bottom edge of the screen.
fn size_label(painter: &egui::Painter, view: Rect, sel: Rect, text: String) {
    let galley = painter.layout_no_wrap(text, FontId::proportional(13.0), Color32::WHITE);
    let pad = vec2(6.0, 3.0);
    let size = galley.size() + pad * 2.0;
    let mut min = pos2(sel.min.x, sel.max.y + 6.0);
    if min.y + size.y > view.max.y {
        min.y = sel.max.y - size.y - 6.0;
    }
    min.x = min
        .x
        .clamp(view.min.x, (view.max.x - size.x).max(view.min.x));
    let bg = Rect::from_min_size(min, size);
    painter.rect_filled(bg, 4.0, Color32::from_black_alpha(190));
    painter.galley(min + pad, galley, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::CropRect;
    use egui::{Event, Key, Modifiers, PointerButton};

    /// Runs frames of monitor `i`'s overlay on its own context (one per
    /// window, as in eframe) and returns the repaint delay egui asked for last.
    fn run_frames(
        overlay: &mut Overlay<'_>,
        ctx: &egui::Context,
        i: usize,
        frames: Vec<Vec<Event>>,
    ) -> std::time::Duration {
        let s = overlay.shot.monitors[i].screen;
        let mut delay = std::time::Duration::ZERO;
        for events in frames {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(s.width, s.height))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| overlay.monitor_ui(ui, i));
            out.textures_delta.clear();
            delay = out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(std::time::Duration::ZERO, |v| v.repaint_delay);
        }
        delay
    }

    fn monitor(x: f32, width: f32, height: f32, scale: u32) -> MonitorShot {
        MonitorShot {
            image: RgbaImage::new(width as u32 * scale, height as u32 * scale),
            screen: ScreenRect {
                x,
                y: 0.0,
                width,
                height,
            },
        }
    }

    /// A Retina screen with a 1x monitor to its right.
    fn shot() -> Shot {
        Shot {
            monitors: vec![
                monitor(0.0, 500.0, 300.0, 2),
                monitor(500.0, 400.0, 300.0, 1),
            ],
        }
    }

    fn press(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    /// The screenshot selection the overlays ended with.
    fn selection(result: Option<Outcome>) -> Selection {
        match result {
            Some(Outcome::Shot(sel)) => sel,
            other => panic!("expected a screenshot selection, got {other:?}"),
        }
    }

    /// The recording target the overlays ended with.
    fn recording(result: Option<Outcome>) -> RecordTarget {
        match result {
            Some(Outcome::Record(target)) => target,
            other => panic!("expected a recording, got {other:?}"),
        }
    }

    fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn only_crop(sel: &Selection) -> (usize, CropRect) {
        assert_eq!(sel.stitch.pieces.len(), 1, "{sel:?}");
        (sel.stitch.pieces[0].monitor, sel.stitch.pieces[0].crop)
    }

    #[test]
    fn enter_selects_the_hovered_monitor() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let enter = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        // Keyboard focus is on monitor 0, the pointer is over monitor 1.
        let _ = run_frames(
            &mut o,
            &egui::Context::default(),
            1,
            vec![vec![Event::PointerMoved(pos2(50.0, 50.0))]],
        );
        let _ = run_frames(
            &mut o,
            &egui::Context::default(),
            0,
            vec![vec![], vec![enter]],
        );
        let sel = selection(result);
        assert_eq!(sel.monitor, 1);
        assert_eq!(
            only_crop(&sel),
            (
                1,
                CropRect {
                    x: 0,
                    y: 0,
                    width: 400,
                    height: 300
                }
            )
        );
        assert_eq!(sel.stitch.scale, 1.0);
    }

    #[test]
    fn single_click_selects_that_monitor() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let p = pos2(100.0, 100.0);
        let _ = run_frames(
            &mut o,
            &egui::Context::default(),
            0,
            vec![
                vec![Event::PointerMoved(p)],
                vec![press(p, true)],
                vec![press(p, false)],
            ],
        );
        let sel = selection(result);
        assert_eq!(sel.monitor, 0);
        assert_eq!(only_crop(&sel).1.width, 1000);
    }

    #[test]
    fn double_click_selects_that_monitor() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let p = pos2(100.0, 100.0);
        let _ = run_frames(
            &mut o,
            &egui::Context::default(),
            0,
            vec![
                vec![Event::PointerMoved(p)],
                vec![press(p, true)],
                vec![press(p, false)],
                vec![press(p, true)],
                vec![press(p, false)],
            ],
        );
        let sel = selection(result);
        assert_eq!(only_crop(&sel).1.width, 1000);
        assert_eq!(sel.stitch.scale, 2.0);
    }

    #[test]
    fn drag_selects_a_region_and_hides_the_hint() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let ctx = egui::Context::default();
        let (a, b) = (pos2(10.0, 20.0), pos2(110.0, 70.0));
        let _ = run_frames(
            &mut o,
            &ctx,
            0,
            vec![
                vec![Event::PointerMoved(a)],
                vec![press(a, true)],
                vec![Event::PointerMoved(b)],
            ],
        );
        assert!(o.dragged);
        let _ = run_frames(&mut o, &ctx, 0, vec![vec![press(b, false)]]);
        let sel = selection(result);
        assert_eq!(sel.monitor, 0);
        assert_eq!(
            only_crop(&sel),
            (
                0,
                CropRect {
                    x: 20,
                    y: 40,
                    width: 200,
                    height: 100
                }
            )
        );
    }

    #[test]
    fn drag_on_the_second_monitor_uses_its_own_pixels() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let ctx = egui::Context::default();
        let (a, b) = (pos2(10.0, 20.0), pos2(110.0, 70.0));
        let _ = run_frames(
            &mut o,
            &ctx,
            1,
            vec![
                vec![Event::PointerMoved(a)],
                vec![press(a, true)],
                vec![Event::PointerMoved(b)],
                vec![press(b, false)],
            ],
        );
        let sel = selection(result);
        assert_eq!(sel.monitor, 1);
        assert_eq!(
            only_crop(&sel),
            (
                1,
                CropRect {
                    x: 10,
                    y: 20,
                    width: 100,
                    height: 50
                }
            )
        );
    }

    #[test]
    fn drag_across_monitors_stitches_both() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let ctx = egui::Context::default();
        // Pressed on monitor 0, released 100 points into monitor 1: the
        // window keeps getting the drag with positions beyond its right edge.
        let (a, b) = (pos2(450.0, 100.0), pos2(600.0, 200.0));
        let _ = run_frames(
            &mut o,
            &ctx,
            0,
            vec![
                vec![Event::PointerMoved(a)],
                vec![press(a, true)],
                vec![Event::PointerMoved(b)],
                vec![press(b, false)],
            ],
        );
        let sel = selection(result);
        assert_eq!(sel.monitor, 1);
        let st = &sel.stitch;
        assert_eq!((st.width, st.height, st.scale), (300, 200, 2.0));
        assert_eq!(st.pieces.len(), 2);
        assert_eq!(
            st.pieces[0].crop,
            CropRect {
                x: 900,
                y: 200,
                width: 100,
                height: 200
            }
        );
        assert_eq!(
            st.pieces[1].crop,
            CropRect {
                x: 0,
                y: 100,
                width: 100,
                height: 100
            }
        );

        let image = compose(&shot, st);
        assert_eq!(image.dimensions(), (300, 200));
    }

    #[test]
    fn compose_places_and_scales_each_piece() {
        let mut shot = shot();
        for p in shot.monitors[0].image.pixels_mut() {
            *p = image::Rgba([255, 0, 0, 255]);
        }
        for p in shot.monitors[1].image.pixels_mut() {
            *p = image::Rgba([0, 0, 255, 255]);
        }
        let st = geometry::stitch((450.0, 100.0), (600.0, 200.0), &shot.areas()).expect("stitch");
        let image = compose(&shot, &st);
        assert_eq!(image.get_pixel(50, 50).0, [255, 0, 0, 255]);
        assert_eq!(image.get_pixel(250, 150).0, [0, 0, 255, 255]);
    }

    #[test]
    fn right_drag_records_the_region_clamped_to_its_monitor() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let ctx = egui::Context::default();
        // Pressed on the Retina monitor, released 100 points into the next.
        let (a, b) = (pos2(400.0, 100.0), pos2(600.0, 250.0));
        let _ = run_frames(
            &mut o,
            &ctx,
            0,
            vec![
                vec![Event::PointerMoved(a)],
                vec![button(a, PointerButton::Secondary, true)],
                vec![Event::PointerMoved(b)],
            ],
        );
        assert!(o.dragged);
        let _ = run_frames(
            &mut o,
            &ctx,
            0,
            vec![vec![button(b, PointerButton::Secondary, false)]],
        );
        let target = recording(result);
        assert_eq!(
            target.rect,
            ScreenRect {
                x: 400.0,
                y: 100.0,
                width: 100.0,
                height: 150.0
            }
        );
        assert_eq!(target.monitor, shot.monitors[0].screen);
        assert_eq!(target.scale, 2.0);
    }

    #[test]
    fn right_click_records_the_whole_monitor() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let p = pos2(100.0, 100.0);
        let _ = run_frames(
            &mut o,
            &egui::Context::default(),
            1,
            vec![
                vec![Event::PointerMoved(p)],
                vec![button(p, PointerButton::Secondary, true)],
                vec![button(p, PointerButton::Secondary, false)],
            ],
        );
        let target = recording(result);
        assert_eq!(target.rect, shot.monitors[1].screen);
        assert_eq!(target.monitor, shot.monitors[1].screen);
        assert_eq!(target.scale, 1.0);
    }

    #[test]
    fn right_press_during_a_drag_cancels_it() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let (a, b) = (pos2(10.0, 20.0), pos2(110.0, 70.0));
        let _ = run_frames(
            &mut o,
            &egui::Context::default(),
            0,
            vec![
                vec![Event::PointerMoved(a)],
                vec![press(a, true)],
                vec![Event::PointerMoved(b)],
                vec![button(b, PointerButton::Secondary, true)],
                vec![press(b, false)],
                vec![button(b, PointerButton::Secondary, false)],
            ],
        );
        assert!(o.drag.is_none() && !o.closing);
        drop(o);
        assert!(result.is_none());
    }

    #[test]
    fn escape_on_any_monitor_cancels() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let esc = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let _ = run_frames(&mut o, &egui::Context::default(), 1, vec![vec![esc]]);
        assert!(o.closing);
        assert!(result.is_none());
    }

    #[test]
    fn idle_overlay_does_not_repaint() {
        let shot = shot();
        let mut result = None;
        let mut o = Overlay::new(&shot, &mut result);
        let p = pos2(100.0, 100.0);
        let frames = vec![vec![Event::PointerMoved(p)], vec![], vec![], vec![]];
        let ctx = egui::Context::default();
        assert_eq!(
            run_frames(&mut o, &ctx, 0, frames),
            std::time::Duration::MAX
        );
    }

    #[test]
    fn edit_refuses_oversized_images() {
        let dir = std::env::temp_dir().join(format!("kesit-decode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let wide = dir.join("wide.png");
        RgbaImage::new(MAX_IMAGE_SIDE + 1, 1)
            .save(&wide)
            .expect("write");
        assert!(read_image(&wide).is_err());
        let ok = dir.join("ok.png");
        RgbaImage::new(8, 4).save(&ok).expect("write");
        assert_eq!(read_image(&ok).expect("decode").dimensions(), (8, 4));
        let not_png = dir.join("not.png");
        std::fs::write(&not_png, b"not an image").expect("write");
        assert!(read_image(&not_png).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
