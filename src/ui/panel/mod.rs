//! The panel's content: one custom-drawn view with two native controls on
//! top (the level knob and the limiter switch).
//!
//! It is laid out from a [`Model`] (what to show), animates meters fed by
//! [`PanelView::push_levels`], and reports user input as [`Event`]s.
//! Coordinates are flipped (origin top-left) so layout reads top to bottom.

mod controls;
mod draw;
mod layout;
mod meters;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezierPath, NSControlStateValueOn, NSEvent, NSSlider, NSSwitch, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::theme as t;
use crate::audio::MeterReading;
use crate::audio::dsp::MIN_DB;
use crate::state::StatusKind;
use controls::{Actions, NativeControls};
use draw::Scene;
use layout::{Hit, Layout, MAX_DB};
use meters::MeterDisplay;

pub use layout::WIDTH;

/// What the panel shows. Built by the controller from the app state.
#[derive(Clone, Default)]
pub struct Model {
    pub enabled: bool,
    pub status: StatusKind,
    pub status_text: String,
    pub detail: Option<String>,
    pub input_name: Option<String>,
    pub input_channels: u16,
    pub channel_options: Vec<Vec<u16>>,
    pub selected_option: Option<usize>,
    pub output_name: Option<String>,
    pub output_channels: u16,
    pub volume_db: f32,
    pub limiter: bool,
    pub ceiling_db: f32,
}

/// User input, reported to the controller.
pub enum Event {
    TogglePower,
    /// Open the source device menu below this rect (view coordinates).
    PickInput(NSRect),
    PickOutput(NSRect),
    SelectChannels(usize),
    Volume(f32),
    SetLimiter(bool),
    Quit,
}

type Handler = Rc<dyn Fn(Event)>;

pub struct PanelIvars {
    model: RefCell<Model>,
    layout: RefCell<Layout>,
    meters: RefCell<MeterDisplay>,
    hover: Cell<Option<Hit>>,
    handler: RefCell<Option<Handler>>,
    controls: OnceCell<NativeControls>,
    /// Paint an opaque background (for PNG snapshots; the window normally
    /// supplies a translucent one).
    opaque: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioPanelView"]
    #[ivars = PanelIvars]
    pub struct PanelView;

    impl PanelView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        #[unsafe(method(levelChanged:))]
        fn level_changed(&self, sender: &NSSlider) {
            self.emit(Event::Volume(snap(sender.doubleValue() as f32)));
        }

        #[unsafe(method(limiterSwitched:))]
        fn limiter_switched(&self, sender: &NSSwitch) {
            self.emit(Event::SetLimiter(sender.state() == NSControlStateValueOn));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(event) = self.hit(self.point(event)).and_then(|hit| self.click_event(hit)) {
                self.emit(event);
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.set_hover(self.hit(self.point(event)));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.set_hover(None);
        }

        /// Scrolling over the level track nudges the volume.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if self.hit(self.point(event)) != Some(Hit::Level) {
                return;
            }
            let step = if event.hasPreciseScrollingDeltas() { 0.1 } else { 1.0 };
            let current = self.ivars().model.borrow().volume_db.max(MIN_DB);
            let db = snap((current + event.scrollingDeltaY() as f32 * step).clamp(MIN_DB, MAX_DB));
            if db != current {
                self.emit(Event::Volume(db));
            }
        }
    }
);

impl PanelView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PanelIvars {
            model: RefCell::new(Model::default()),
            layout: RefCell::new(Layout::default()),
            meters: RefCell::new(MeterDisplay::default()),
            hover: Cell::new(None),
            handler: RefCell::new(None),
            controls: OnceCell::new(),
            opaque: Cell::new(false),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: t::rect(0.0, 0.0, WIDTH, 100.0)] };
        this.track_mouse();
        let actions = Actions { level_changed: sel!(levelChanged:), limiter_switched: sel!(limiterSwitched:) };
        let controls = NativeControls::new(mtm, &this, this.as_ref(), actions);
        let _ = this.ivars().controls.set(controls);
        this
    }

    pub fn set_handler(&self, f: impl Fn(Event) + 'static) {
        *self.ivars().handler.borrow_mut() = Some(Rc::new(f));
    }

    pub fn set_opaque_background(&self, on: bool) {
        self.ivars().opaque.set(on);
    }

    /// Replaces the model, re-lays out, and resizes the view to fit.
    pub fn set_model(&self, model: Model) {
        let layout = Layout::new(&model);
        if let Some(controls) = self.ivars().controls.get() {
            controls.place(&layout);
            controls.set_volume(model.volume_db);
            controls.set_limiter(model.limiter);
        }
        let height = layout.height;
        *self.ivars().model.borrow_mut() = model;
        *self.ivars().layout.borrow_mut() = layout;
        if (self.frame().size.height - height).abs() > 0.5 {
            self.setFrameSize(NSSize::new(WIDTH, height));
        }
        self.setNeedsDisplay(true);
    }

    /// The size the current layout needs.
    pub fn preferred_size(&self) -> NSSize {
        NSSize::new(WIDTH, self.ivars().layout.borrow().height)
    }

    pub fn set_volume(&self, db: f32) {
        self.ivars().model.borrow_mut().volume_db = db;
        if let Some(controls) = self.ivars().controls.get() {
            controls.set_volume(db);
        }
        self.setNeedsDisplay(true);
    }

    /// Advances the meters by one UI tick.
    pub fn push_levels(&self, reading: &MeterReading) {
        self.ivars().meters.borrow_mut().push(reading);
        self.setNeedsDisplay(true);
    }

    /// Shows a live route with plausible meter values (for snapshots),
    /// without touching audio.
    pub fn show_demo(&self) {
        let mut model = self.ivars().model.borrow().clone();
        model.enabled = true;
        model.status = StatusKind::Live;
        model.status_text = "48 kHz · 128 samples".into();
        model.detail = std::env::var("FRAME_AUDIO_DEMO_DETAIL").ok();
        *self.ivars().meters.borrow_mut() = MeterDisplay::demo();
        self.set_model(model);
    }

    fn track_mouse(&self) {
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(self.as_ref() as &AnyObject),
                None,
            )
        };
        self.addTrackingArea(&area);
    }

    /// What a click on `hit` does. The level is handled by the native slider.
    fn click_event(&self, hit: Hit) -> Option<Event> {
        let layout = self.ivars().layout.borrow();
        Some(match hit {
            Hit::Power => Event::TogglePower,
            Hit::Input => Event::PickInput(layout.route.input_row),
            Hit::Output => Event::PickOutput(layout.route.output_row),
            Hit::Chip(option) => Event::SelectChannels(option),
            Hit::Quit => Event::Quit,
            Hit::Level => return None,
        })
    }

    fn set_hover(&self, hit: Option<Hit>) {
        if self.ivars().hover.replace(hit) != hit {
            self.setNeedsDisplay(true);
        }
    }

    fn emit(&self, event: Event) {
        let handler = self.ivars().handler.borrow().clone();
        if let Some(handler) = handler {
            handler(event);
        }
    }

    fn point(&self, event: &NSEvent) -> NSPoint {
        self.convertPoint_fromView(event.locationInWindow(), None)
    }

    fn hit(&self, p: NSPoint) -> Option<Hit> {
        self.ivars().layout.borrow().hit(p)
    }

    fn draw(&self) {
        if self.ivars().opaque.get() {
            // Snapshots: stand in for the translucent backdrop.
            t::background().setFill();
            NSBezierPath::fillRect(self.bounds());
        }
        Scene {
            model: &self.ivars().model.borrow(),
            layout: &self.ivars().layout.borrow(),
            meters: &self.ivars().meters.borrow(),
            hover: self.ivars().hover.get(),
        }
        .draw();
    }
}

/// Rounds to 0.5 dB, snapping the bottom of the range to mute.
fn snap(db: f32) -> f32 {
    if db <= MIN_DB + 0.5 { MIN_DB } else { (db * 2.0).round() / 2.0 }
}
