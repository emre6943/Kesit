//! Video mode of the editor (the recording viewer): the canvas shows the
//! player's current frame under the annotations, a playback bar sits below
//! it, and Copy / Save export the clip with the annotations burned into
//! every frame on a worker thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Result, anyhow};
use egui::{Color32, FontId, Rect, Sense, Stroke, pos2, vec2};
use image::RgbaImage;

use super::{Editor, toolbar};
use crate::annotate::Annotation;
use crate::export;
use crate::gui;
use crate::icons::Icon;
use crate::record;
use crate::video::Frame;

/// Height of the playback bar, in points.
pub(super) const BAR_HEIGHT: f32 = 44.0;
/// Frames to keep repainting while a frame is expected (after opening or
/// seeking) but has not arrived; about two seconds at 60 Hz.
const FRAME_WAIT: u32 = 120;
/// How often the export progress is redrawn.
const EXPORT_TICK: Duration = Duration::from_millis(100);

/// What the viewer needs from a video player (`video::Player` on macOS, a
/// fake in tests).
pub(crate) trait Playback {
    /// Size of the video in pixels.
    fn size(&self) -> (u32, u32);
    fn duration(&self) -> Duration;
    fn position(&self) -> Duration;
    fn is_playing(&self) -> bool;
    fn play(&mut self);
    fn pause(&mut self);
    fn seek(&mut self, to: Duration);
    /// The frame for the current position if it changed since the last call.
    fn poll_frame(&mut self) -> Option<Frame>;
}

#[cfg(target_os = "macos")]
impl Playback for crate::video::Player {
    fn size(&self) -> (u32, u32) {
        crate::video::Player::size(self)
    }
    fn duration(&self) -> Duration {
        crate::video::Player::duration(self)
    }
    fn position(&self) -> Duration {
        crate::video::Player::position(self)
    }
    fn is_playing(&self) -> bool {
        crate::video::Player::is_playing(self)
    }
    fn play(&mut self) {
        crate::video::Player::play(self);
    }
    fn pause(&mut self) {
        crate::video::Player::pause(self);
    }
    fn seek(&mut self, to: Duration) {
        crate::video::Player::seek(self, to);
    }
    fn poll_frame(&mut self) -> Option<Frame> {
        crate::video::Player::poll_frame(self)
    }
}

/// Opens `path` in the platform's player.
pub(super) fn open_player(path: &Path) -> Result<Box<dyn Playback>> {
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(crate::video::Player::open(path)?))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        anyhow::bail!("video playback is only available on macOS for now")
    }
}

fn export_video(
    src: &Path,
    dst: &Path,
    annotations: &[Annotation],
    progress: &AtomicU32,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        crate::video::export_annotated(src, dst, annotations, progress)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (src, dst, annotations, progress);
        anyhow::bail!("video export is only available on macOS for now")
    }
}

fn copy_file(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        crate::video::copy_file_to_clipboard(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        anyhow::bail!("copying a video is only available on macOS for now")
    }
}

/// `mm:ss`, or `h:mm:ss` from an hour on.
pub(super) fn format_time(d: Duration) -> String {
    record::format_elapsed(d)
}

/// The time at `fraction` (clamped to 0..=1) of `duration`.
pub(super) fn time_at(fraction: f32, duration: Duration) -> Duration {
    let f = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    duration.mul_f64(f64::from(f))
}

/// How far `position` is into `duration`, 0..=1 (0 for an empty video).
pub(super) fn fraction_of(position: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        0.0
    } else {
        (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) as f32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportKind {
    Copy,
    Save,
}

/// An export running on a worker thread.
pub(super) struct ExportJob {
    kind: ExportKind,
    dst: PathBuf,
    /// Per mille done, updated by the exporter.
    progress: Arc<AtomicU32>,
    handle: JoinHandle<Result<()>>,
}

pub(super) struct VideoState {
    pub(super) player: Box<dyn Playback>,
    /// The recording on disk.
    pub(super) path: PathBuf,
    pub(super) export: Option<ExportJob>,
    /// While the scrub bar is held: whether playback resumes on release.
    scrub: Option<bool>,
    /// The last position asked for while scrubbing, shown instead of the
    /// player's (which lags behind the seek).
    scrub_to: Option<Duration>,
    /// Frames left to repaint while waiting for a frame to arrive.
    waiting: u32,
    /// Presentation time of the frame on screen.
    frame_time: Option<Duration>,
    /// The scrub bar's track on the last frame (tests click on it).
    pub(super) track: Rect,
}

impl VideoState {
    pub(super) fn new(player: Box<dyn Playback>, path: PathBuf) -> Self {
        Self {
            player,
            path,
            export: None,
            scrub: None,
            scrub_to: None,
            waiting: FRAME_WAIT,
            frame_time: None,
            track: Rect::NOTHING,
        }
    }

    pub(super) fn exporting(&self) -> bool {
        self.export.is_some()
    }

    fn toggle(&mut self) {
        if self.player.is_playing() {
            self.player.pause();
        } else {
            self.player.play();
        }
        self.waiting = FRAME_WAIT;
    }

    fn seek(&mut self, to: Duration) {
        if self.scrub_to != Some(to) {
            self.scrub_to = Some(to);
            self.player.seek(to);
            self.waiting = FRAME_WAIT;
        }
    }

    /// The time shown in the bar: where the scrub bar is held, else the
    /// frame on screen while paused, else the player's position.
    fn shown_position(&self) -> Duration {
        if let Some(to) = self.scrub_to.filter(|_| self.scrub.is_some()) {
            return to;
        }
        match self.frame_time {
            Some(t) if !self.player.is_playing() => t,
            _ => self.player.position(),
        }
    }
}

impl Editor {
    pub(super) fn exporting(&self) -> bool {
        self.video.as_ref().is_some_and(VideoState::exporting)
    }

    /// Space in video mode.
    pub(super) fn toggle_playback(&mut self) {
        if let Some(video) = &mut self.video {
            video.toggle();
        }
    }

    /// At the start of a frame in video mode: shows a new frame if the
    /// player has one and finishes a done export.
    pub(super) fn video_frame(&mut self, ctx: &egui::Context) {
        let Some(video) = &mut self.video else {
            return;
        };
        let frame = video.player.poll_frame();
        if let Some(f) = &frame {
            video.waiting = 0;
            video.frame_time = Some(f.time);
        } else {
            video.waiting = video.waiting.saturating_sub(1);
        }
        if let Some(frame) = frame
            && let Some(img) = RgbaImage::from_raw(frame.width, frame.height, frame.rgba)
        {
            self.show_frame(ctx, img);
        }
        self.poll_export(ctx);
    }

    /// At the end of a frame in video mode (after this frame's play, pause
    /// and seek): asks for the next frame while playing, scrubbing or
    /// waiting for a frame, and never otherwise.
    pub(super) fn video_repaint(&self, ctx: &egui::Context) {
        if let Some(video) = &self.video
            && (video.player.is_playing() || video.waiting > 0 || video.scrub.is_some())
        {
            ctx.request_repaint();
        }
    }

    /// Makes `img` the image under the annotations.
    fn show_frame(&mut self, ctx: &egui::Context, img: RgbaImage) {
        if let Some(textures) = &mut self.textures {
            gui::update_texture(ctx, &mut textures.image, &img, egui::TextureOptions::LINEAR);
            // Re-made from the new frame by `prepare_textures` if needed.
            textures.pixelated = None;
        }
        self.image = img;
    }

    fn poll_export(&mut self, ctx: &egui::Context) {
        let Some(video) = &mut self.video else {
            return;
        };
        let Some(job) = &video.export else {
            return;
        };
        if !job.handle.is_finished() {
            let pct = job.progress.load(Ordering::Relaxed).min(1000) / 10;
            let verb = match job.kind {
                ExportKind::Copy => "Preparing the video",
                ExportKind::Save => "Saving the video",
            };
            self.toast(ctx, format!("{verb}… {pct}%"), false);
            ctx.request_repaint_after(EXPORT_TICK);
            return;
        }
        let Some(job) = video.export.take() else {
            return;
        };
        let result = job
            .handle
            .join()
            .unwrap_or_else(|_| Err(anyhow!("the export stopped unexpectedly")));
        if result.is_err() {
            let _ = std::fs::remove_file(&job.dst);
        }
        self.export_done(ctx, job.kind, &job.dst, result);
    }

    fn export_done(&mut self, ctx: &egui::Context, kind: ExportKind, dst: &Path, done: Result<()>) {
        match (kind, done) {
            (_, Err(err)) => self.toast(ctx, format!("Export failed: {err:#}"), true),
            (ExportKind::Copy, Ok(())) => match copy_file(dst) {
                Ok(()) if self.config.close_after_copy => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Ok(()) => self.toast(ctx, "Copied the video to the clipboard", false),
                Err(err) => self.toast(ctx, format!("Copy failed: {err:#}"), true),
            },
            (ExportKind::Save, Ok(())) => {
                eprintln!("kesit: saved {}", dst.display());
                if self.config.reveal_after_save
                    && let Err(err) = export::reveal(dst)
                {
                    eprintln!("kesit: {err:#}");
                }
                if self.config.close_after_save {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    let name = dst.file_name().unwrap_or_default().to_string_lossy();
                    self.toast(ctx, format!("Saved {name}"), false);
                }
            }
        }
    }

    /// Copy in video mode: the recording itself without annotations, else
    /// an annotated export into the recordings folder.
    pub(super) fn copy_video(&mut self, ctx: &egui::Context) {
        self.commit_draft();
        let Some(video) = &self.video else {
            return;
        };
        if video.exporting() {
            return;
        }
        if self.shapes.is_empty() {
            let path = video.path.clone();
            self.export_done(ctx, ExportKind::Copy, &path, Ok(()));
            return;
        }
        let dst = record::recordings_dir().and_then(|dir| export::free_path(&dir, &timed_name()));
        self.start_export(ctx, ExportKind::Copy, dst);
    }

    /// Save in video mode: an MP4 in the save folder (a copy of the
    /// recording when there are no annotations).
    pub(super) fn save_video(&mut self, ctx: &egui::Context) {
        self.commit_draft();
        if self.video.as_ref().is_none_or(VideoState::exporting) {
            return;
        }
        let dir = self.config.save_dir.clone();
        let dst = std::fs::create_dir_all(&dir)
            .map_err(|e| anyhow!("creating {}: {e}", dir.display()))
            .and_then(|()| export::free_path(&dir, &timed_name()));
        self.start_export(ctx, ExportKind::Save, dst);
    }

    fn start_export(&mut self, ctx: &egui::Context, kind: ExportKind, dst: Result<PathBuf>) {
        let dst = match dst {
            Ok(dst) => dst,
            Err(err) => {
                let what = if kind == ExportKind::Copy {
                    "Copy"
                } else {
                    "Save"
                };
                self.toast(ctx, format!("{what} failed: {err:#}"), true);
                return;
            }
        };
        let Some(video) = &mut self.video else {
            return;
        };
        let progress = Arc::new(AtomicU32::new(0));
        let (src, out, shapes, done) = (
            video.path.clone(),
            dst.clone(),
            self.shapes.clone(),
            progress.clone(),
        );
        let wake = ctx.clone();
        let handle = std::thread::spawn(move || {
            let result = export_video(&src, &out, &shapes, &done);
            wake.request_repaint();
            result
        });
        video.export = Some(ExportJob {
            kind,
            dst,
            progress,
            handle,
        });
        ctx.request_repaint();
    }

    /// On exit: lets a running Save finish, so closing the window does not
    /// leave half a file in the save folder. A Copy export is abandoned.
    pub(super) fn finish_save_on_exit(&mut self) {
        if let Some(video) = &mut self.video
            && let Some(job) = video.export.take_if(|job| job.kind == ExportKind::Save)
        {
            match job.handle.join() {
                Ok(Ok(())) => eprintln!("kesit: saved {}", job.dst.display()),
                Ok(Err(err)) => eprintln!("kesit: saving the video failed: {err:#}"),
                Err(_) => eprintln!("kesit: saving the video failed"),
            }
        }
    }
}

/// `Kesit Recording <now>.mp4`.
fn timed_name() -> String {
    record::file_name(jiff::ZonedDateTime::now().datetime())
}

/// The playback bar: play/pause, `position / duration`, scrub track.
pub(super) fn bar(ed: &mut Editor, ui: &mut egui::Ui) {
    let dark = ui.visuals().dark_mode;
    let Some(video) = &mut ed.video else {
        return;
    };
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 0.0);
        let playing = video.player.is_playing();
        let (icon, tip) = if playing {
            (Icon::Pause, "Pause (Space)")
        } else {
            (Icon::Play, "Play (Space)")
        };
        if toolbar::icon_button(ui, icon, false, true, dark)
            .on_hover_text(tip)
            .clicked()
        {
            video.toggle();
        }
        let duration = video.player.duration();
        let position = video.shown_position().min(duration);
        let text = format!("{} / {}", format_time(position), format_time(duration));
        ui.label(
            egui::RichText::new(text)
                .font(FontId::monospace(12.5))
                .color(ui.visuals().strong_text_color()),
        );
        let width = (ui.available_width() - 4.0).max(40.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click_and_drag());
        video.track = rect;
        scrub(video, ui, &resp, rect, duration);
        paint_track(
            ui,
            rect,
            fraction_of(video.shown_position(), duration),
            dark,
        );
    });
}

/// Seeks while the track is held; playback pauses meanwhile and resumes on
/// release if it was playing.
fn scrub(
    video: &mut VideoState,
    ui: &egui::Ui,
    resp: &egui::Response,
    rect: Rect,
    duration: Duration,
) {
    let held = resp.is_pointer_button_down_on();
    if held && let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
        if video.scrub.is_none() {
            let was_playing = video.player.is_playing();
            if was_playing {
                video.player.pause();
            }
            video.scrub = Some(was_playing);
            video.scrub_to = None;
        }
        let fraction = (p.x - rect.min.x) / rect.width().max(1.0);
        video.seek(time_at(fraction, duration));
    } else if let Some(resume) = video.scrub.take() {
        video.scrub_to = None;
        if resume {
            video.player.play();
        }
    }
    if resp.hovered() || held {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

fn paint_track(ui: &egui::Ui, rect: Rect, fraction: f32, dark: bool) {
    let painter = ui.painter();
    let y = rect.center().y;
    let track = Rect::from_min_max(pos2(rect.min.x, y - 2.0), pos2(rect.max.x, y + 2.0));
    let rail = if dark {
        Color32::from_gray(70)
    } else {
        Color32::from_gray(200)
    };
    painter.rect_filled(track, 2.0, rail);
    let x = rect.min.x + rect.width() * fraction;
    let accent = gui::accent(dark);
    painter.rect_filled(
        Rect::from_min_max(track.min, pos2(x, track.max.y)),
        2.0,
        accent,
    );
    painter.circle(
        pos2(x, y),
        6.5,
        Color32::WHITE,
        Stroke::new(1.0, Color32::from_black_alpha(60)),
    );
}

/// Debug builds only: a "player" showing a still image at 0:04 of 0:12,
/// for `KESIT_DEBUG_DEMO=video` (inspecting the viewer without a video).
#[cfg(debug_assertions)]
pub(super) struct StillPlayer {
    pub(super) size: (u32, u32),
    pub(super) playing: bool,
}

#[cfg(debug_assertions)]
impl Playback for StillPlayer {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn duration(&self) -> Duration {
        Duration::from_secs(12)
    }
    fn position(&self) -> Duration {
        Duration::from_secs(4)
    }
    fn is_playing(&self) -> bool {
        self.playing
    }
    fn play(&mut self) {
        self.playing = true;
    }
    fn pause(&mut self) {
        self.playing = false;
    }
    fn seek(&mut self, _to: Duration) {}
    fn poll_frame(&mut self) -> Option<Frame> {
        None
    }
}
