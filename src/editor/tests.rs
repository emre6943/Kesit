//! Headless editor tests: real egui frames with synthetic input.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use image::RgbaImage;

use super::Editor;
use crate::annotate::{Annotation, Tool};
use crate::config::Config;
use crate::shapes;

const SCREEN: (f32, f32) = (900.0, 600.0);

struct Harness {
    ctx: egui::Context,
    ed: Editor,
}

impl Harness {
    /// A 400×200 white image at scale 1; the canvas maps it 1:1, centred.
    fn new() -> Self {
        let ctx = egui::Context::default();
        let img = RgbaImage::from_pixel(400, 200, image::Rgba([255, 255, 255, 255]));
        let ed = Editor::new(&ctx, img, 1.0, Config::default());
        let mut h = Self { ctx, ed };
        let _ = h.frame(vec![]);
        h
    }

    /// Runs one frame and returns how long egui may wait before the next.
    fn frame(&mut self, events: Vec<Event>) -> std::time::Duration {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(SCREEN.0, SCREEN.1))),
            events,
            focused: true,
            ..Default::default()
        };
        let ed = &mut self.ed;
        let mut out = self.ctx.run_ui(input, |ui| ed.frame_ui(ui));
        out.textures_delta.clear();
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(std::time::Duration::ZERO, |v| v.repaint_delay)
    }

    /// Screen position of image pixel `p` (image is centred below the toolbar).
    fn at(&self, p: (f32, f32)) -> Pos2 {
        let top = super::TOOLBAR_HEIGHT;
        let cx = SCREEN.0 / 2.0;
        let cy = top + (SCREEN.1 - top) / 2.0;
        pos2(cx - 200.0 + p.0, cy - 100.0 + p.1)
    }

    fn button(&mut self, pos: Pos2, pressed: bool, modifiers: Modifiers) {
        let _ = self.frame(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        }]);
    }

    fn click(&mut self, p: (f32, f32)) {
        let pos = self.at(p);
        let _ = self.frame(vec![Event::PointerMoved(pos)]);
        self.button(pos, true, Modifiers::NONE);
        self.button(pos, false, Modifiers::NONE);
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        let (a, b) = (self.at(from), self.at(to));
        let _ = self.frame(vec![Event::PointerMoved(a)]);
        self.button(a, true, Modifiers::NONE);
        for i in 1..=4 {
            let t = i as f32 / 4.0;
            let _ = self.frame(vec![Event::PointerMoved(a + (b - a) * t)]);
        }
        self.button(b, false, Modifiers::NONE);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        let _ = self.frame(vec![
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            },
            Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers,
            },
        ]);
    }

    fn rect_at(&mut self, a: (f32, f32), b: (f32, f32)) {
        self.ed.tool = Tool::Rect;
        self.drag(a, b);
    }
}

fn text_of(shape: &Annotation) -> Option<&str> {
    match shape {
        Annotation::Text { text, .. } => Some(text),
        _ => None,
    }
}

#[test]
fn typed_text_is_kept() {
    let mut h = Harness::new();
    h.ed.tool = Tool::Text;
    h.click((50.0, 50.0));
    assert!(h.ed.draft.is_some(), "the click opens a text field");
    let _ = h.frame(vec![Event::Text("Hello".into())]);
    let _ = h.frame(vec![Event::Paste(" world".into())]);
    assert_eq!(
        h.ed.draft.as_ref().map(|d| d.text.as_str()),
        Some("Hello world")
    );
    h.key(Key::Enter, Modifiers::NONE);
    assert!(h.ed.draft.is_none());
    assert_eq!(h.ed.shapes.len(), 1);
    assert_eq!(text_of(&h.ed.shapes[0]), Some("Hello world"));
}

#[test]
fn shift_enter_adds_a_line_and_copy_stays_in_the_text_field() {
    let mut h = Harness::new();
    h.ed.tool = Tool::Text;
    h.click((50.0, 50.0));
    let _ = h.frame(vec![Event::Text("a".into())]);
    h.key(Key::Enter, Modifiers::SHIFT);
    let _ = h.frame(vec![Event::Text("b".into()), Event::Copy]);
    assert!(
        h.ed.draft.is_some(),
        "Cmd+C while typing does not copy the image"
    );
    h.click((300.0, 150.0));
    assert_eq!(text_of(&h.ed.shapes[0]), Some("a\nb"));
}

#[test]
fn escape_cancels_text_and_empty_text_is_dropped() {
    let mut h = Harness::new();
    h.ed.tool = Tool::Text;
    h.click((50.0, 50.0));
    let _ = h.frame(vec![Event::Text("gone".into())]);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.ed.draft.is_none() && h.ed.shapes.is_empty());
    h.click((50.0, 50.0));
    h.click((300.0, 150.0));
    assert!(h.ed.shapes.is_empty());
}

#[test]
fn double_click_re_edits_text() {
    let mut h = Harness::new();
    h.ed.shapes.push(Annotation::Text {
        pos: (50.0, 50.0),
        text: "Old".into(),
        color: [0, 0, 0],
        size: 24.0,
    });
    h.ed.tool = Tool::Select;
    h.click((60.0, 60.0));
    h.click((60.0, 60.0));
    assert_eq!(h.ed.draft.as_ref().and_then(|d| d.editing), Some(0));
    let _ = h.frame(vec![Event::Text("!".into())]);
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(h.ed.shapes.len(), 1);
    assert_eq!(text_of(&h.ed.shapes[0]), Some("Old!"));
    h.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(text_of(&h.ed.shapes[0]), Some("Old"));
}

#[test]
fn draw_select_move_resize_undo() {
    let mut h = Harness::new();
    h.rect_at((20.0, 20.0), (120.0, 80.0));
    assert_eq!(h.ed.shapes.len(), 1);
    // Grab the outline directly with the rectangle tool still active.
    h.drag((20.0, 50.0), (40.0, 60.0));
    assert_eq!(h.ed.shapes.len(), 1, "grabbing moves instead of drawing");
    assert_eq!(h.ed.selected, Some(0));
    assert_eq!(
        shapes::bounds(&h.ed.shapes[0]),
        ((40.0, 30.0), (140.0, 90.0))
    );
    // Resize from the bottom-right handle.
    h.drag((140.0, 90.0), (160.0, 100.0));
    assert_eq!(
        shapes::bounds(&h.ed.shapes[0]),
        ((40.0, 30.0), (160.0, 100.0))
    );
    h.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(
        shapes::bounds(&h.ed.shapes[0]),
        ((40.0, 30.0), (140.0, 90.0))
    );
    h.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(
        shapes::bounds(&h.ed.shapes[0]),
        ((20.0, 20.0), (120.0, 80.0))
    );
    h.key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(
        shapes::bounds(&h.ed.shapes[0]),
        ((40.0, 30.0), (140.0, 90.0))
    );
}

#[test]
fn select_tool_grabs_interior_and_clicking_empty_deselects() {
    let mut h = Harness::new();
    h.rect_at((20.0, 20.0), (120.0, 80.0));
    h.ed.tool = Tool::Select;
    h.click((70.0, 50.0));
    assert_eq!(h.ed.selected, Some(0));
    h.click((300.0, 180.0));
    assert_eq!(h.ed.selected, None);
    assert_eq!(h.ed.shapes.len(), 1, "the select tool never draws");
}

#[test]
fn nudge_and_delete() {
    let mut h = Harness::new();
    h.rect_at((20.0, 20.0), (120.0, 80.0));
    h.ed.tool = Tool::Select;
    h.click((70.0, 50.0));
    h.key(Key::ArrowRight, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::SHIFT);
    assert_eq!(
        shapes::bounds(&h.ed.shapes[0]),
        ((21.0, 30.0), (121.0, 90.0))
    );
    h.key(Key::Backspace, Modifiers::NONE);
    assert!(h.ed.shapes.is_empty() && h.ed.selected.is_none());
    h.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(
        shapes::bounds(&h.ed.shapes[0]),
        ((21.0, 30.0), (121.0, 90.0))
    );
}

#[test]
fn colour_change_applies_to_selection_as_one_step() {
    let mut h = Harness::new();
    h.rect_at((20.0, 20.0), (120.0, 80.0));
    h.ed.tool = Tool::Select;
    h.click((70.0, 50.0));
    h.ed.set_color([0, 0, 255]);
    assert!(matches!(
        h.ed.shapes[0],
        Annotation::Rect {
            color: [0, 0, 255],
            ..
        }
    ));
    h.key(Key::Z, Modifiers::COMMAND);
    assert!(!matches!(
        h.ed.shapes[0],
        Annotation::Rect {
            color: [0, 0, 255],
            ..
        }
    ));
}

#[test]
fn tool_shortcuts() {
    let mut h = Harness::new();
    for (key, tool) in [
        (Key::V, Tool::Select),
        (Key::H, Tool::Highlighter),
        (Key::B, Tool::Pixelate),
        (Key::F, Tool::Fill),
        (Key::T, Tool::Text),
    ] {
        h.key(key, Modifiers::NONE);
        assert_eq!(h.ed.tool, tool);
    }
    // While typing, letters are text, not shortcuts.
    h.click((50.0, 50.0));
    let _ = h.frame(vec![Event::Text("v".into())]);
    assert_eq!(h.ed.tool, Tool::Text);
}

#[test]
fn highlighter_and_pixelate_draw() {
    let mut h = Harness::new();
    h.ed.tool = Tool::Highlighter;
    h.drag((20.0, 150.0), (200.0, 150.0));
    h.ed.tool = Tool::Pixelate;
    h.drag((250.0, 20.0), (350.0, 80.0));
    assert!(matches!(h.ed.shapes[0], Annotation::Highlight { .. }));
    assert!(matches!(h.ed.shapes[1], Annotation::Pixelate { .. }));
}

#[test]
fn fill_tool_fills_toggles_and_undoes() {
    let mut h = Harness::new();
    h.rect_at((20.0, 20.0), (120.0, 80.0));
    h.ed.tool = Tool::Fill;
    h.ed.color = [0, 0, 255];
    let fill = |h: &Harness| match h.ed.shapes[0] {
        Annotation::Rect { fill, .. } => fill,
        _ => panic!("not a rect"),
    };
    h.click((70.0, 50.0));
    assert_eq!(fill(&h), Some([0, 0, 255]));
    assert_eq!(h.ed.shapes.len(), 1, "fill never creates a shape");
    // Same colour again removes the fill; another colour replaces it.
    h.click((70.0, 50.0));
    assert_eq!(fill(&h), None);
    h.ed.color = [0, 255, 0];
    h.click((70.0, 50.0));
    assert_eq!(fill(&h), Some([0, 255, 0]));
    h.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(fill(&h), None);
    // A click outside every shape does nothing.
    h.click((300.0, 150.0));
    assert_eq!(fill(&h), None);
    // Filled, the rectangle moves when dragged from its inside.
    h.ed.tool = Tool::Fill;
    h.click((70.0, 50.0));
    h.ed.tool = Tool::Rect;
    h.drag((70.0, 50.0), (80.0, 60.0));
    assert_eq!(h.ed.shapes.len(), 1, "dragging a filled shape moves it");
}

#[test]
fn idle_editor_does_not_repaint() {
    let mut h = Harness::new();
    h.rect_at((20.0, 20.0), (120.0, 80.0));
    for _ in 0..3 {
        let _ = h.frame(vec![]);
    }
    assert_eq!(h.frame(vec![]), std::time::Duration::MAX);
}

#[test]
fn pixelated_texture_is_made_on_first_use() {
    let mut h = Harness::new();
    let has_pixelated = |h: &Harness| {
        h.ed.textures
            .as_ref()
            .is_some_and(|t| t.pixelated.is_some())
    };
    assert!(!has_pixelated(&h));
    h.ed.tool = Tool::Pixelate;
    h.drag((250.0, 20.0), (350.0, 80.0));
    assert!(has_pixelated(&h));
}

/// State of [`FakePlayer`], shared with the test.
#[derive(Default)]
struct FakeState {
    playing: bool,
    position: std::time::Duration,
    seeks: Vec<std::time::Duration>,
    frames: Vec<crate::video::Frame>,
}

/// A player that plays nothing: frames are queued by the test.
struct FakePlayer(std::rc::Rc<std::cell::RefCell<FakeState>>);

impl super::video::Playback for FakePlayer {
    fn size(&self) -> (u32, u32) {
        (400, 200)
    }
    fn duration(&self) -> std::time::Duration {
        std::time::Duration::from_secs(10)
    }
    fn position(&self) -> std::time::Duration {
        self.0.borrow().position
    }
    fn is_playing(&self) -> bool {
        self.0.borrow().playing
    }
    fn play(&mut self) {
        self.0.borrow_mut().playing = true;
    }
    fn pause(&mut self) {
        self.0.borrow_mut().playing = false;
    }
    fn seek(&mut self, to: std::time::Duration) {
        let mut s = self.0.borrow_mut();
        s.position = to;
        s.seeks.push(to);
    }
    fn poll_frame(&mut self) -> Option<crate::video::Frame> {
        self.0.borrow_mut().frames.pop()
    }
}

/// An editor in video mode on a [`FakePlayer`]; the playback bar takes
/// its height from the canvas, so `Harness::at` does not apply.
fn video_harness() -> (Harness, std::rc::Rc<std::cell::RefCell<FakeState>>) {
    let state = std::rc::Rc::new(std::cell::RefCell::new(FakeState::default()));
    let ctx = egui::Context::default();
    let img = RgbaImage::from_pixel(400, 200, image::Rgba([0, 0, 0, 255]));
    let mut ed = Editor::new(&ctx, img, 1.0, Config::default());
    ed.video = Some(super::video::VideoState::new(
        Box::new(FakePlayer(state.clone())),
        "clip.mp4".into(),
    ));
    let mut h = Harness { ctx, ed };
    let _ = h.frame(vec![]);
    (h, state)
}

#[test]
fn space_toggles_playback_but_not_while_typing() {
    let (mut h, state) = video_harness();
    for _ in 0..200 {
        let _ = h.frame(vec![]);
    }
    let delay = h.frame(vec![Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(state.borrow().playing);
    assert_eq!(
        delay,
        std::time::Duration::ZERO,
        "playing asks for frames at once"
    );
    h.key(Key::Space, Modifiers::NONE);
    assert!(!state.borrow().playing);
    h.ed.start_text((10.0, 10.0));
    let _ = h.frame(vec![]);
    h.key(Key::Space, Modifiers::NONE);
    assert!(!state.borrow().playing, "Space is text while typing");
}

#[test]
fn space_does_nothing_for_a_still_image() {
    let mut h = Harness::new();
    h.key(Key::Space, Modifiers::NONE);
    assert!(h.ed.video.is_none() && h.ed.shapes.is_empty());
}

#[test]
fn new_frames_become_the_image_and_refresh_pixelation() {
    let (mut h, state) = video_harness();
    h.ed.shapes.push(Annotation::Pixelate {
        a: (10.0, 10.0),
        b: (100.0, 100.0),
        block: 8,
    });
    let _ = h.frame(vec![]);
    assert!(
        h.ed.textures
            .as_ref()
            .is_some_and(|t| t.pixelated.is_some())
    );
    state.borrow_mut().frames.push(crate::video::Frame {
        width: 400,
        height: 200,
        rgba: [255, 0, 0, 255].repeat(400 * 200),
        time: std::time::Duration::from_secs(1),
    });
    let _ = h.frame(vec![]);
    assert_eq!(h.ed.image.get_pixel(5, 5).0, [255, 0, 0, 255]);
    assert!(
        h.ed.textures
            .as_ref()
            .is_some_and(|t| t.pixelated.is_some()),
        "the pixelated copy is re-made from the new frame"
    );
    // A malformed frame is ignored.
    state.borrow_mut().frames.push(crate::video::Frame {
        width: 400,
        height: 200,
        rgba: vec![0; 12],
        time: std::time::Duration::ZERO,
    });
    let _ = h.frame(vec![]);
    assert_eq!(h.ed.image.get_pixel(5, 5).0, [255, 0, 0, 255]);
}

#[test]
fn scrubbing_seeks_and_resumes_playback() {
    let (mut h, state) = video_harness();
    state.borrow_mut().playing = true;
    let _ = h.frame(vec![]);
    let track = h.ed.video.as_ref().map(|v| v.track).expect("video");
    assert!(track.is_positive(), "{track:?}");
    let at = |f: f32| pos2(track.min.x + track.width() * f, track.center().y);
    let _ = h.frame(vec![Event::PointerMoved(at(0.5))]);
    h.button(at(0.5), true, Modifiers::NONE);
    assert!(!state.borrow().playing, "playback pauses while scrubbing");
    let _ = h.frame(vec![Event::PointerMoved(at(0.25))]);
    h.button(at(0.25), false, Modifiers::NONE);
    let _ = h.frame(vec![]);
    let seeks = state.borrow().seeks.clone();
    let secs: Vec<f32> = seeks.iter().map(|d| d.as_secs_f32()).collect();
    assert!(
        (secs[0] - 5.0).abs() < 0.1 && (secs[secs.len() - 1] - 2.5).abs() < 0.1,
        "{secs:?}"
    );
    assert!(state.borrow().playing, "playback resumes after the scrub");
}

#[test]
fn video_repaints_only_while_playing_or_waiting_for_a_frame() {
    let (mut h, state) = video_harness();
    // Waiting for the first frame, then giving up.
    assert_eq!(h.frame(vec![]), std::time::Duration::ZERO);
    for _ in 0..200 {
        let _ = h.frame(vec![]);
    }
    assert_eq!(h.frame(vec![]), std::time::Duration::MAX);
    state.borrow_mut().playing = true;
    assert_eq!(h.frame(vec![]), std::time::Duration::ZERO);
    state.borrow_mut().playing = false;
    // A frame arrives: nothing more to wait for.
    state.borrow_mut().frames.push(crate::video::Frame {
        width: 400,
        height: 200,
        rgba: [9, 9, 9, 255].repeat(400 * 200),
        time: std::time::Duration::ZERO,
    });
    let _ = h.frame(vec![]);
    let _ = h.frame(vec![]);
    assert_eq!(h.frame(vec![]), std::time::Duration::MAX);
}

#[test]
fn playback_helpers() {
    use super::video::{format_time, fraction_of, time_at};
    use std::time::Duration;
    let ten = Duration::from_secs(10);
    assert_eq!(format_time(Duration::from_millis(65_900)), "01:05");
    assert_eq!(time_at(0.25, ten), Duration::from_millis(2_500));
    assert_eq!(time_at(-1.0, ten), Duration::ZERO);
    assert_eq!(time_at(7.0, ten), ten);
    assert_eq!(time_at(f32::NAN, ten), Duration::ZERO);
    assert_eq!(fraction_of(Duration::from_secs(5), ten), 0.5);
    assert_eq!(fraction_of(Duration::from_secs(50), ten), 1.0);
    assert_eq!(fraction_of(Duration::from_secs(5), Duration::ZERO), 0.0);
}
