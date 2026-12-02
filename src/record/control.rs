//! The recording control: a small pill (red dot, elapsed time, pause /
//! resume, stop) beside the region and a click-through dashed frame around
//! it, both windows of this process so the recorder leaves them out of the
//! video. On stop the clip opens in the viewer.

use std::time::Duration;

use anyhow::Result;
use egui::{Color32, FontId, Rect, Sense, Shape, Stroke, pos2, vec2};

use super::RecordTarget;
use crate::config::Config;
use crate::gui::{self, DebugShot};
use crate::icons::{self, Icon};
use crate::platform::ScreenRect;

/// Size of the control pill, in points.
pub(crate) const PILL: (f32, f32) = (164.0, 40.0);
/// Space between the region's frame and the pill.
const GAP: f32 = 8.0;
/// How far the dashed frame sits outside the region.
const FRAME_OUTSET: f32 = 3.0;
/// Margin kept from the monitor's edges.
const EDGE: f32 = 8.0;
/// Kept free at the top of a monitor for the menu bar.
const TOP_RESERVED: f32 = 32.0;
/// The window titles, also the native windows' names.
const CONTROL_TITLE: &str = "Kesit recording";
const FRAME_TITLE: &str = "Kesit recording frame";

const RED: Color32 = Color32::from_rgb(0xFF, 0x3B, 0x30);

/// What the control needs from a recording in progress (the engine's
/// `Recorder`, or a simulation in tests and the debug demo).
pub(crate) trait Session {
    fn pause(&self);
    fn resume(&self);
    fn is_paused(&self) -> bool;
    fn elapsed(&self) -> Duration;
}

#[cfg(target_os = "macos")]
impl Session for super::engine::Recorder {
    fn pause(&self) {
        super::engine::Recorder::pause(self);
    }
    fn resume(&self) {
        super::engine::Recorder::resume(self);
    }
    fn is_paused(&self) -> bool {
        super::engine::Recorder::is_paused(self)
    }
    fn elapsed(&self) -> Duration {
        super::engine::Recorder::elapsed(self)
    }
}

/// Top-left corner of the pill (size `pill`) for a recording of `region` on
/// `monitor`: centred below the region's frame, else above it, else inside
/// its bottom edge (a region that fills the monitor). Always on `monitor`.
pub(crate) fn pill_position(
    region: ScreenRect,
    monitor: ScreenRect,
    pill: (f32, f32),
) -> (f32, f32) {
    let (w, h) = pill;
    let (top, bottom) = (monitor.y + TOP_RESERVED, monitor.y + monitor.height - EDGE);
    let below = region.y + region.height + FRAME_OUTSET + GAP;
    let above = region.y - FRAME_OUTSET - GAP - h;
    let y = if below + h <= bottom {
        below
    } else if above >= top {
        above
    } else {
        (region.y + region.height - GAP - h).clamp(top, (bottom - h).max(top))
    };
    let x = region.x + (region.width - w) / 2.0;
    let (min_x, max_x) = (monitor.x + EDGE, monitor.x + monitor.width - EDGE - w);
    (x.clamp(min_x, max_x.max(min_x)), y)
}

/// The dashed frame's window: `region` grown by the outset, kept on
/// `monitor` (for a full-monitor region it runs along the inside).
pub(crate) fn frame_rect(region: ScreenRect, monitor: ScreenRect) -> ScreenRect {
    let x0 = (region.x - FRAME_OUTSET).max(monitor.x);
    let y0 = (region.y - FRAME_OUTSET).max(monitor.y);
    let x1 = (region.x + region.width + FRAME_OUTSET).min(monitor.x + monitor.width);
    let y1 = (region.y + region.height + FRAME_OUTSET).min(monitor.y + monitor.height);
    ScreenRect {
        x: x0,
        y: y0,
        width: (x1 - x0).max(1.0),
        height: (y1 - y0).max(1.0),
    }
}

/// `mm:ss`, or `h:mm:ss` from an hour on.
pub(crate) fn format_elapsed(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// Records `target`, shows the control until Stop, then opens the viewer.
pub fn run(target: RecordTarget, config: Config) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        record_then_view(target, config)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (target, config);
        anyhow::bail!("screen recording is only available on macOS for now")
    }
}

#[cfg(target_os = "macos")]
fn record_then_view(target: RecordTarget, config: Config) -> Result<()> {
    use anyhow::Context as _;

    let dir = super::recordings_dir()?;
    let now = jiff::ZonedDateTime::now().datetime();
    let out = crate::export::free_path(&dir, &super::file_name(now))?;
    let recorder =
        super::engine::Recorder::start(&target, &out).context("starting the recording")?;
    let shown = show(&recorder, target);
    let path = recorder.stop().context("finishing the recording")?;
    shown?;
    eprintln!("kesit: recorded {}", path.display());
    crate::editor::run_video(&path, target.scale, target.monitor, config)
}

/// Shows the control and the frame until Stop is clicked or the control
/// window is closed.
fn show(session: &dyn Session, target: RecordTarget) -> Result<()> {
    let (x, y) = pill_position(target.rect, target.monitor, PILL);
    let viewport = egui::ViewportBuilder::default()
        .with_title(CONTROL_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(true)
        .with_has_shadow(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_active(false)
        .with_position(pos2(x, y))
        .with_inner_size(vec2(PILL.0, PILL.1));
    gui::run(CONTROL_TITLE, viewport, move |_cc| {
        Box::new(Control::new(session, target))
    })
}

/// Debug builds only: the control around a region of the monitor under the
/// cursor, with a simulated recorder; Stop just closes it.
#[cfg(debug_assertions)]
pub fn demo() -> Result<()> {
    let (monitor, scale) = crate::capture::cursor_monitor()?;
    let rect = ScreenRect {
        x: (monitor.x + monitor.width * 0.2).round(),
        y: (monitor.y + monitor.height * 0.2).round(),
        width: (monitor.width * 0.6).round(),
        height: (monitor.height * 0.5).round(),
    };
    let session = SimulatedSession::default();
    show(
        &session,
        RecordTarget {
            rect,
            monitor,
            scale,
        },
    )
}

/// A recorder stand-in that only keeps time.
#[cfg(any(test, debug_assertions))]
pub(crate) struct SimulatedSession {
    started: std::time::Instant,
    paused_at: std::cell::Cell<Option<std::time::Instant>>,
    paused_total: std::cell::Cell<Duration>,
}

#[cfg(any(test, debug_assertions))]
impl Default for SimulatedSession {
    fn default() -> Self {
        Self {
            started: std::time::Instant::now(),
            paused_at: Default::default(),
            paused_total: Default::default(),
        }
    }
}

#[cfg(any(test, debug_assertions))]
impl Session for SimulatedSession {
    fn pause(&self) {
        if self.paused_at.get().is_none() {
            self.paused_at.set(Some(std::time::Instant::now()));
        }
    }
    fn resume(&self) {
        if let Some(at) = self.paused_at.take() {
            self.paused_total
                .set(self.paused_total.get() + at.elapsed());
        }
    }
    fn is_paused(&self) -> bool {
        self.paused_at.get().is_some()
    }
    fn elapsed(&self) -> Duration {
        let end = self.paused_at.get().unwrap_or_else(std::time::Instant::now);
        end.duration_since(self.started)
            .saturating_sub(self.paused_total.get())
    }
}

/// Where the pill's parts are, for a pill filling `rect`.
struct PillLayout {
    dot: egui::Pos2,
    time: egui::Pos2,
    pause: Rect,
    stop: Rect,
}

impl PillLayout {
    const BUTTON: f32 = 28.0;

    fn new(rect: Rect) -> Self {
        let cy = rect.center().y;
        let stop = Rect::from_center_size(
            pos2(rect.max.x - 6.0 - Self::BUTTON / 2.0, cy),
            vec2(Self::BUTTON, Self::BUTTON),
        );
        let pause = stop.translate(vec2(-(Self::BUTTON + 4.0), 0.0));
        Self {
            dot: pos2(rect.min.x + 18.0, cy),
            time: pos2(rect.min.x + 30.0, cy),
            pause,
            stop,
        }
    }
}

struct Control<'a> {
    session: &'a dyn Session,
    target: RecordTarget,
    shot: DebugShot,
}

impl<'a> Control<'a> {
    fn new(session: &'a dyn Session, target: RecordTarget) -> Self {
        Self {
            session,
            target,
            shot: DebugShot::from_env(),
        }
    }

    /// The pill; closes the window on Stop.
    fn pill_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        // Dragging the pill's background moves the window.
        let bg = ui.interact(rect, egui::Id::unique("kesit-pill"), Sense::drag());
        if bg.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let layout = PillLayout::new(rect);
        let paused = self.session.is_paused();
        let painter = ui.painter();
        painter.rect_filled(rect, rect.height() / 2.0, Color32::from_gray(28));
        painter.rect_stroke(
            rect.shrink(0.5),
            rect.height() / 2.0,
            Stroke::new(1.0, Color32::from_white_alpha(28)),
            egui::StrokeKind::Inside,
        );
        if paused {
            painter.circle_stroke(layout.dot, 5.0, Stroke::new(1.5, Color32::from_gray(170)));
        } else {
            painter.circle_filled(layout.dot, 5.0, RED);
        }
        let elapsed = self.session.elapsed();
        painter.text(
            layout.time,
            egui::Align2::LEFT_CENTER,
            format_elapsed(elapsed),
            FontId::monospace(14.0),
            Color32::WHITE,
        );
        let (icon, tip) = if paused {
            (Icon::Play, "Resume recording")
        } else {
            (Icon::Pause, "Pause recording")
        };
        if pill_button(ui, layout.pause, icon, Color32::WHITE, "pause")
            .on_hover_text(tip)
            .clicked()
        {
            if paused {
                self.session.resume();
            } else {
                self.session.pause();
            }
        }
        if pill_button(ui, layout.stop, Icon::Stop, RED, "stop")
            .on_hover_text("Stop and open the recording")
            .clicked()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // Wake up when the shown second changes; nothing moves while paused.
        if !self.session.is_paused() {
            let into_second = elapsed.subsec_millis() as u64;
            ctx.request_repaint_after(Duration::from_millis(1000 - into_second + 5));
        }
    }

    /// The click-through dashed frame around the region, its own window.
    fn show_frame(&self, ctx: &egui::Context) {
        let r = frame_rect(self.target.rect, self.target.monitor);
        let viewport = egui::ViewportBuilder::default()
            .with_title(FRAME_TITLE)
            .with_decorations(false)
            .with_resizable(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_active(false)
            .with_mouse_passthrough(true)
            .with_position(pos2(r.x, r.y))
            .with_inner_size(vec2(r.width, r.height));
        let id = egui::ViewportId::from_hash_of("kesit-record-frame");
        ctx.show_viewport_immediate(id, viewport, |ui, _class| {
            paint_frame(ui.painter(), ui.max_rect());
        });
    }
}

/// A round icon button inside the pill.
fn pill_button(
    ui: &mut egui::Ui,
    rect: Rect,
    icon: Icon,
    color: Color32,
    id: &str,
) -> egui::Response {
    let resp = ui.interact(
        rect,
        egui::Id::unique(("kesit-pill-button", id)),
        Sense::click(),
    );
    let painter = ui.painter();
    if resp.is_pointer_button_down_on() {
        painter.circle_filled(
            rect.center(),
            rect.width() / 2.0,
            Color32::from_white_alpha(50),
        );
    } else if resp.hovered() {
        painter.circle_filled(
            rect.center(),
            rect.width() / 2.0,
            Color32::from_white_alpha(28),
        );
    }
    icons::paint(
        painter,
        Rect::from_center_size(rect.center(), vec2(14.0, 14.0)),
        icon,
        color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A red dashed rectangle along the inside of `rect`.
fn paint_frame(painter: &egui::Painter, rect: Rect) {
    let r = rect.shrink(1.0);
    let corners = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    painter.extend(Shape::dashed_line(
        &corners,
        Stroke::new(2.0, RED),
        6.0,
        4.0,
    ));
}

impl eframe::App for Control<'_> {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shot.tick(&ctx);
        self.show_frame(&ctx);
        self.pill_ui(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2};

    const MONITOR: ScreenRect = ScreenRect {
        x: 0.0,
        y: 0.0,
        width: 1512.0,
        height: 982.0,
    };

    fn rect(x: f32, y: f32, width: f32, height: f32) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn pill_goes_below_the_region_centred() {
        let region = rect(400.0, 200.0, 600.0, 300.0);
        let (x, y) = pill_position(region, MONITOR, PILL);
        assert_eq!(x, 700.0 - PILL.0 / 2.0);
        assert_eq!(y, 500.0 + FRAME_OUTSET + GAP);
    }

    #[test]
    fn pill_goes_above_a_region_at_the_bottom() {
        let region = rect(400.0, 600.0, 600.0, 382.0);
        let (_, y) = pill_position(region, MONITOR, PILL);
        assert_eq!(y, 600.0 - FRAME_OUTSET - GAP - PILL.1);
    }

    #[test]
    fn pill_goes_inside_a_full_screen_region() {
        let (x, y) = pill_position(MONITOR, MONITOR, PILL);
        assert_eq!(x, (MONITOR.width - PILL.0) / 2.0);
        assert_eq!(y, MONITOR.height - GAP - PILL.1);
    }

    #[test]
    fn pill_stays_on_a_secondary_monitor() {
        let monitor = rect(1512.0, -200.0, 1920.0, 1080.0);
        // A thin region at the far right edge, flush with the top.
        let region = rect(3400.0, -200.0, 32.0, 1080.0);
        let (x, y) = pill_position(region, monitor, PILL);
        assert_eq!(x, 1512.0 + 1920.0 - EDGE - PILL.0);
        assert!(y >= monitor.y && y + PILL.1 <= monitor.y + monitor.height);
    }

    #[test]
    fn frame_surrounds_the_region_but_stays_on_the_monitor() {
        let region = rect(100.0, 100.0, 200.0, 100.0);
        assert_eq!(frame_rect(region, MONITOR), rect(97.0, 97.0, 206.0, 106.0));
        assert_eq!(frame_rect(MONITOR, MONITOR), MONITOR);
    }

    #[test]
    fn elapsed_time_format() {
        assert_eq!(format_elapsed(Duration::from_millis(5_999)), "00:05");
        assert_eq!(format_elapsed(Duration::from_secs(754)), "12:34");
        assert_eq!(format_elapsed(Duration::from_secs(3_725)), "1:02:05");
    }

    /// Runs one frame of the pill at its real size.
    fn frame(
        control: &mut Control<'_>,
        ctx: &egui::Context,
        events: Vec<Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(PILL.0, PILL.1))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| control.pill_ui(ui));
        out.textures_delta.clear();
        out
    }

    fn click(control: &mut Control<'_>, ctx: &egui::Context, at: Pos2) -> egui::FullOutput {
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(control, ctx, vec![Event::PointerMoved(at)]);
        let _ = frame(control, ctx, vec![button(true)]);
        frame(control, ctx, vec![button(false)])
    }

    fn closes(out: &egui::FullOutput) -> bool {
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.commands.contains(&egui::ViewportCommand::Close))
    }

    #[test]
    fn pause_resume_and_stop_buttons() {
        let session = SimulatedSession::default();
        let target = RecordTarget {
            rect: rect(100.0, 100.0, 300.0, 200.0),
            monitor: MONITOR,
            scale: 2.0,
        };
        let mut control = Control::new(&session, target);
        let ctx = egui::Context::default();
        let layout = PillLayout::new(Rect::from_min_size(Pos2::ZERO, vec2(PILL.0, PILL.1)));
        let out = click(&mut control, &ctx, layout.pause.center());
        assert!(session.is_paused());
        assert!(!closes(&out));
        let _ = click(&mut control, &ctx, layout.pause.center());
        assert!(!session.is_paused());
        let out = click(&mut control, &ctx, layout.stop.center());
        assert!(closes(&out));
    }
}
