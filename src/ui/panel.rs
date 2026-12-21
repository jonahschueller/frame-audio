//! The popover's content: one custom-drawn view.
//!
//! It is laid out from a [`Model`] (what to show), animates level meters
//! fed by [`PanelView::push_levels`], and reports user input as [`Event`]s.
//! Coordinates are flipped (origin top-left) so layout reads top to bottom.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSLineCapStyle,
    NSSlider, NSSliderCell, NSSwitch, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::theme::{self as t, Weight};
use crate::audio::devices;
use crate::audio::dsp::{MIN_DB, gain_to_db};
use crate::state::StatusKind;

pub const WIDTH: f64 = 320.0;
const PAD: f64 = 16.0;
/// Upper end of the fader scale, in dB.
pub const MAX_DB: f32 = 6.0;
const METER_FALL_DB: f32 = 1.0; // per tick (30 Hz) → 30 dB/s
const PEAK_HOLD_TICKS: u32 = 45;
const GR_RANGE_DB: f32 = 12.0;
const SCALE_MARKS: [f32; 6] = [-48.0, -36.0, -24.0, -12.0, 0.0, 6.0];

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
    /// The native limiter switch changed.
    SetLimiter(bool),
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Power,
    Input,
    Output,
    Chip(usize),
    Fader,
    Quit,
}

/// Displayed meter state, in dB (floored at `MIN_DB`).
struct Meters {
    input: f32,
    out: [f32; 2],
    hold: [f32; 2],
    hold_age: [u32; 2],
    gr: f32,
}

impl Default for Meters {
    fn default() -> Self {
        Self { input: MIN_DB, out: [MIN_DB; 2], hold: [MIN_DB; 2], hold_age: [0; 2], gr: 0.0 }
    }
}

struct Chip {
    rect: NSRect,
    option: usize,
    label: String,
}

/// Every rect the panel draws or hit-tests, computed once per model change.
#[derive(Default)]
struct Layout {
    height: f64,
    header_y: f64,
    power: NSRect,
    card: NSRect,
    inner_x: f64,
    inner_w: f64,
    source_label_y: f64,
    input_row: NSRect,
    input_meter: NSRect,
    chips: Vec<Chip>,
    row_labels: Vec<(f64, &'static str)>,
    no_chips_y: Option<f64>,
    divider_y: f64,
    output_label_y: f64,
    output_row: NSRect,
    level_y: f64,
    track: NSRect,
    scale_y: f64,
    limiter_card: NSRect,
    toggle: NSRect,
    gr_bar: NSRect,
    quit: NSRect,
    footer_y: f64,
    detail: Option<NSRect>,
}

const CHIP_H: f64 = 24.0;
const POWER_W: f64 = 92.0;

fn detail_attrs() -> t::Attrs {
    t::attrs(&t::sans(11.5, Weight::Regular), &t::text_tertiary(), 0.0)
}
const CHIP_GAP: f64 = 4.0;

fn layout(m: &Model) -> Layout {
    let mut l = Layout::default();
    let mut y = PAD;

    l.header_y = y;
    l.power = t::rect(WIDTH - PAD - POWER_W, y, POWER_W, 26.0);
    y += 26.0 + 12.0;

    // Route card.
    let card_top = y;
    l.inner_x = PAD + 12.0;
    l.inner_w = WIDTH - 2.0 * PAD - 24.0;
    let mut cy = card_top + 12.0;
    l.source_label_y = cy;
    cy += 20.0;
    l.input_row = t::rect(l.inner_x - 6.0, cy - 4.0, l.inner_w + 12.0, 26.0);
    cy += 26.0;
    l.input_meter = t::rect(l.inner_x, cy, l.inner_w, 2.0);
    cy += 2.0 + 12.0;

    // Channel chips: a patchbay grid of 8 slots per row, with each stereo
    // pair spanning the two mono slots it consists of.
    let label_w = 48.0;
    let chips_x = l.inner_x + label_w;
    let slot = ((l.inner_w - label_w) - 7.0 * CHIP_GAP) / 8.0;
    let pairs: Vec<(usize, u16)> = m
        .channel_options
        .iter()
        .enumerate()
        .filter(|(_, o)| o.len() == 2)
        .map(|(i, o)| (i, o[0] / 2))
        .collect();
    let monos: Vec<(usize, u16)> = m
        .channel_options
        .iter()
        .enumerate()
        .filter(|(_, o)| o.len() == 1)
        .map(|(i, o)| (i, o[0]))
        .collect();
    if pairs.is_empty() && monos.is_empty() {
        l.no_chips_y = Some(cy);
        cy += 16.0;
    } else {
        let row = CHIP_H + CHIP_GAP;
        let pair_rows = pairs.iter().map(|&(_, p)| p / 4 + 1).max().unwrap_or(0) as f64;
        for &(option, p) in &pairs {
            let x = chips_x + (p % 4) as f64 * 2.0 * (slot + CHIP_GAP);
            let yy = cy + (p / 4) as f64 * row;
            let label = devices::channel_label(&m.channel_options[option]);
            l.chips.push(Chip { rect: t::rect(x, yy, 2.0 * slot + CHIP_GAP, CHIP_H), option, label });
        }
        if pair_rows > 0.0 {
            l.row_labels.push((cy, "Stereo"));
        }
        let mono_top = cy + pair_rows * row;
        let mono_rows = monos.iter().map(|&(_, c)| c / 8 + 1).max().unwrap_or(0) as f64;
        for &(option, c) in &monos {
            let x = chips_x + (c % 8) as f64 * (slot + CHIP_GAP);
            let yy = mono_top + (c / 8) as f64 * row;
            l.chips.push(Chip { rect: t::rect(x, yy, slot, CHIP_H), option, label: (c + 1).to_string() });
        }
        if mono_rows > 0.0 {
            l.row_labels.push((mono_top, "Mono"));
        }
        cy = mono_top + mono_rows * row - CHIP_GAP;
    }
    cy += 16.0;
    l.divider_y = cy;
    cy += 14.0;
    l.output_label_y = cy;
    cy += 20.0;
    l.output_row = t::rect(l.inner_x - 6.0, cy - 4.0, l.inner_w + 12.0, 26.0);
    cy += 22.0 + 12.0;
    l.card = t::rect(PAD, card_top, WIDTH - 2.0 * PAD, cy - card_top);
    y = cy + 20.0;

    // Level fader.
    l.level_y = y;
    y += 24.0;
    l.track = t::rect(PAD, y, WIDTH - 2.0 * PAD, 28.0);
    y += 28.0 + 6.0;
    l.scale_y = y;
    y += 13.0 + 20.0;

    // Limiter.
    l.limiter_card = t::rect(PAD, y, WIDTH - 2.0 * PAD, 52.0);
    let lc = l.limiter_card;
    // Room for the native switch (about 52 pt wide on macOS 26+).
    l.toggle = t::rect(lc.origin.x + lc.size.width - 12.0 - 52.0, lc.origin.y + 14.0, 52.0, 24.0);
    let gr_x = lc.origin.x + 150.0;
    l.gr_bar = t::rect(gr_x, lc.origin.y + 32.0, l.toggle.origin.x - 16.0 - gr_x, 3.0);
    y += 52.0 + 16.0;

    l.footer_y = y;
    l.quit = t::rect(WIDTH - PAD - 36.0, y - 3.0, 40.0, 20.0);
    y += 15.0;
    if let Some(detail) = &m.detail {
        let w = WIDTH - 2.0 * PAD - 13.0;
        let h = t::text_height(detail, w, &detail_attrs()).min(48.0);
        l.detail = Some(t::rect(PAD + 13.0, y + 3.0, w, h));
        y += 3.0 + h;
    }
    y += PAD - 2.0;
    l.height = y;
    l
}

/// Fader / meter scale: dB → x inside the track.
fn x_for_db(track: NSRect, db: f32) -> f64 {
    let pad = 10.0;
    let p = ((db.clamp(MIN_DB, MAX_DB) - MIN_DB) / (MAX_DB - MIN_DB)) as f64;
    track.origin.x + pad + p * (track.size.width - 2.0 * pad)
}

fn db_for_x(track: NSRect, x: f64) -> f32 {
    let pad = 10.0;
    let p = ((x - track.origin.x - pad) / (track.size.width - 2.0 * pad)).clamp(0.0, 1.0) as f32;
    snap(MIN_DB + p * (MAX_DB - MIN_DB))
}

fn snap(db: f32) -> f32 {
    if db <= MIN_DB + 0.5 { MIN_DB } else { (db * 2.0).round() / 2.0 }
}

fn fmt_db(db: f32) -> String {
    let s = format!("{db:.1}");
    if db > 0.05 {
        format!("+{s}")
    } else if db < -0.05 {
        s.replace('-', "−")
    } else {
        "0.0".into()
    }
}

define_class!(
    /// Slider cell that draws only the native knob: the panel draws the
    /// track itself, with the output meters inside it.
    #[unsafe(super(NSSliderCell))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioKnobOnlySliderCell"]
    struct KnobOnlySliderCell;

    impl KnobOnlySliderCell {
        #[unsafe(method(drawBarInside:flipped:))]
        fn draw_bar_inside(&self, _rect: NSRect, _flipped: bool) {}
    }
);

type Handler = Rc<dyn Fn(Event)>;

pub struct PanelIvars {
    model: RefCell<Model>,
    layout: RefCell<Layout>,
    meters: RefCell<Meters>,
    hover: Cell<Option<Hit>>,
    dragging: Cell<bool>,
    handler: RefCell<Option<Handler>>,
    /// Native switch for the limiter, placed at `Layout::toggle`.
    limiter_switch: OnceCell<Retained<NSSwitch>>,
    /// Native slider (knob only) for the level, laid over `Layout::track`.
    level_slider: OnceCell<Retained<NSSlider>>,
    /// Paint an opaque background (for PNG snapshots; the popover normally
    /// supplies its own translucent one).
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
            let p = self.point(event);
            let Some(hit) = self.hit(p) else { return };
            let event = match hit {
                Hit::Power => Event::TogglePower,
                Hit::Input => Event::PickInput(self.ivars().layout.borrow().input_row),
                Hit::Output => Event::PickOutput(self.ivars().layout.borrow().output_row),
                Hit::Chip(i) => Event::SelectChannels(i),
                Hit::Quit => Event::Quit,
                Hit::Fader => {
                    let db = if event.clickCount() >= 2 {
                        0.0
                    } else {
                        db_for_x(self.ivars().layout.borrow().track, p.x)
                    };
                    self.ivars().dragging.set(true);
                    Event::Volume(db)
                }
            };
            self.emit(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().dragging.get() {
                let x = self.point(event).x;
                let db = db_for_x(self.ivars().layout.borrow().track, x);
                self.emit(Event::Volume(db));
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            self.ivars().dragging.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let hit = self.hit(self.point(event));
            if self.ivars().hover.replace(hit) != hit {
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            if self.ivars().hover.replace(None).is_some() {
                self.setNeedsDisplay(true);
            }
        }

        /// Scrolling over the fader nudges the volume.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if self.hit(self.point(event)) != Some(Hit::Fader) {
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
            meters: RefCell::new(Meters::default()),
            hover: Cell::new(None),
            dragging: Cell::new(false),
            handler: RefCell::new(None),
            limiter_switch: OnceCell::new(),
            level_slider: OnceCell::new(),
            opaque: Cell::new(false),
        });
        let this: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: t::rect(0.0, 0.0, WIDTH, 100.0)] };
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(this.as_ref() as &AnyObject),
                None,
            )
        };
        this.addTrackingArea(&area);

        let switch = NSSwitch::new(mtm);
        unsafe {
            switch.setTarget(Some(this.as_ref() as &AnyObject));
            switch.setAction(Some(sel!(limiterSwitched:)));
        }
        this.addSubview(&switch);
        let _ = this.ivars().limiter_switch.set(switch);

        let cell: Retained<KnobOnlySliderCell> = unsafe { msg_send![KnobOnlySliderCell::alloc(mtm), init] };
        let slider = NSSlider::new(mtm);
        slider.setCell(Some(&cell));
        slider.setMinValue(MIN_DB as f64);
        slider.setMaxValue(MAX_DB as f64);
        slider.setContinuous(true);
        unsafe {
            slider.setTarget(Some(this.as_ref() as &AnyObject));
            slider.setAction(Some(sel!(levelChanged:)));
        }
        this.addSubview(&slider);
        let _ = this.ivars().level_slider.set(slider);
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
        let new_layout = layout(&model);
        let height = new_layout.height;
        if let Some(switch) = self.ivars().limiter_switch.get() {
            let size = switch.fittingSize();
            let r = new_layout.toggle;
            switch.setFrame(t::rect(
                r.origin.x + r.size.width - size.width,
                r.origin.y + (r.size.height - size.height) / 2.0,
                size.width,
                size.height,
            ));
            switch.setState(if model.limiter { NSControlStateValueOn } else { NSControlStateValueOff });
        }
        if let Some(slider) = self.ivars().level_slider.get() {
            // Size the slider so its knob center travels exactly along the
            // track's dB scale.
            let track = new_layout.track;
            let knob = slider.knobThickness();
            let x0 = x_for_db(track, MIN_DB);
            let x1 = x_for_db(track, MAX_DB);
            let h = slider.fittingSize().height;
            slider.setFrame(t::rect(
                x0 - knob / 2.0,
                track.origin.y + (track.size.height - h) / 2.0,
                x1 - x0 + knob,
                h,
            ));
            slider.setDoubleValue(model.volume_db as f64);
        }
        *self.ivars().model.borrow_mut() = model;
        *self.ivars().layout.borrow_mut() = new_layout;
        if (self.frame().size.height - height).abs() > 0.5 {
            self.setFrameSize(NSSize::new(WIDTH, height));
        }
        self.setNeedsDisplay(true);
    }

    /// The size the current layout needs.
    pub fn preferred_size(&self) -> NSSize {
        NSSize::new(WIDTH, self.ivars().layout.borrow().height)
    }

    pub fn model(&self) -> Model {
        self.ivars().model.borrow().clone()
    }

    pub fn set_volume(&self, db: f32) {
        self.ivars().model.borrow_mut().volume_db = db;
        if let Some(slider) = self.ivars().level_slider.get() {
            slider.setDoubleValue(db as f64);
        }
        self.setNeedsDisplay(true);
    }

    /// Feeds new peak values (linear) and limiter gain reduction (dB).
    pub fn push_levels(&self, input: f32, out: [f32; 2], gr_db: f32) {
        let mut m = self.ivars().meters.borrow_mut();
        let to_db = |peak: f32| gain_to_db(peak).max(MIN_DB);
        m.input = to_db(input).max(m.input - METER_FALL_DB);
        for (k, &peak) in out.iter().enumerate() {
            let db = to_db(peak);
            m.out[k] = db.max(m.out[k] - METER_FALL_DB);
            if db >= m.hold[k] {
                m.hold[k] = db;
                m.hold_age[k] = 0;
            } else {
                m.hold_age[k] += 1;
                if m.hold_age[k] > PEAK_HOLD_TICKS {
                    m.hold[k] = (m.hold[k] - METER_FALL_DB).max(m.out[k]);
                }
            }
        }
        m.gr = if gr_db < m.gr { gr_db } else { (m.gr + 0.6).min(0.0) };
        drop(m);
        self.setNeedsDisplay(true);
    }

    /// Shows a live route with plausible meter values (for snapshots), without
    /// touching audio.
    pub fn demo(&self) {
        {
            let mut model = self.ivars().model.borrow_mut();
            model.enabled = true;
            model.status = StatusKind::Live;
            model.status_text = "48 kHz · 128 samples".into();
            model.detail = std::env::var("FRAME_AUDIO_DEMO_DETAIL").ok();
        }
        let mut m = self.ivars().meters.borrow_mut();
        m.input = -14.0;
        m.out = [-9.5, -11.0];
        m.hold = [-4.5, -7.0];
        m.gr = -2.4;
    }

    fn emit(&self, event: Event) {
        let handler = self.ivars().handler.borrow().clone();
        if let Some(h) = handler {
            h(event);
        }
    }

    fn point(&self, event: &NSEvent) -> NSPoint {
        self.convertPoint_fromView(event.locationInWindow(), None)
    }

    fn hit(&self, p: NSPoint) -> Option<Hit> {
        let l = self.ivars().layout.borrow();
        if t::contains(t::inset(l.power, -4.0, -4.0), p) {
            return Some(Hit::Power);
        }
        if t::contains(l.input_row, p) {
            return Some(Hit::Input);
        }
        if t::contains(l.output_row, p) {
            return Some(Hit::Output);
        }
        if let Some(c) = l.chips.iter().find(|c| t::contains(c.rect, p)) {
            return Some(Hit::Chip(c.option));
        }
        if t::contains(t::inset(l.track, 0.0, -6.0), p) {
            return Some(Hit::Fader);
        }
        if t::contains(l.quit, p) {
            return Some(Hit::Quit);
        }
        None
    }

    // --- Drawing ------------------------------------------------------------

    fn draw(&self) {
        let m = self.ivars().model.borrow();
        let l = self.ivars().layout.borrow();
        let meters = self.ivars().meters.borrow();
        let hover = self.ivars().hover.get();

        let bounds = self.bounds();
        if self.ivars().opaque.get() {
            // Snapshots: stand in for the translucent material.
            t::background().setFill();
            NSBezierPath::fillRect(bounds);
        }

        t::text(
            "Frame Audio",
            PAD,
            l.header_y + 2.0,
            &t::attrs(&t::sans(14.0, Weight::Semibold), &t::text_primary(), -0.2),
        );
        let level = meters.out[0].max(meters.out[1]);
        power_button(l.power, m.enabled, m.status, level, hover == Some(Hit::Power));

        self.draw_route(&m, &l, &meters, hover);
        self.draw_fader(&m, &l, &meters, hover);
        self.draw_limiter(&m, &l, &meters);
        self.draw_footer(&m, &l, hover);
    }

    fn draw_route(&self, m: &Model, l: &Layout, meters: &Meters, hover: Option<Hit>) {
        t::surface_rect(l.card, 12.0);
        let right = l.inner_x + l.inner_w;
        let meta = t::attrs(&t::sans(12.0, Weight::Regular), &t::text_tertiary(), 0.0);

        // Source.
        t::text("Source", l.inner_x, l.source_label_y, &t::label());
        if m.input_name.is_some() && m.input_channels > 0 {
            let n = m.input_channels;
            t::text_right(&format!("{n} channel{}", if n == 1 { "" } else { "s" }), right, l.source_label_y, &meta);
        }
        device_row(l.input_row, m.input_name.as_deref(), "Choose a source", &t::marker_source(), hover == Some(Hit::Input));

        // Input meter: a hairline under the device name.
        t::fill(l.input_meter, 1.0, &t::ink(0.07));
        let level = ((meters.input - MIN_DB) / -MIN_DB).clamp(0.0, 1.0) as f64;
        if level > 0.0 {
            let mut r = l.input_meter;
            r.size.width *= level;
            let color = if meters.input > -1.0 { t::clip() } else { t::signal() };
            t::fill(r, 1.0, &color);
        }

        // Channel chips.
        let row_label = t::attrs(&t::sans(11.0, Weight::Regular), &t::text_tertiary(), 0.0);
        for (y, text) in &l.row_labels {
            t::text(text, l.inner_x, y + 5.0, &row_label);
        }
        if let Some(y) = l.no_chips_y {
            t::text("Choose a source to pick its channels", l.inner_x, y, &meta);
        }
        for chip in &l.chips {
            let selected = m.selected_option == Some(chip.option);
            let hovering = hover == Some(Hit::Chip(chip.option));
            let text_color = if selected {
                t::fill(chip.rect, 6.0, &t::ink(0.9));
                t::background()
            } else {
                t::fill(chip.rect, 6.0, &t::ink(if hovering { 0.11 } else { 0.06 }));
                t::stroke(chip.rect, 6.0, &t::ink(0.08));
                t::ink(if hovering { 0.92 } else { 0.72 })
            };
            let weight = if selected { Weight::Semibold } else { Weight::Medium };
            t::text_center(&chip.label, chip.rect, &t::attrs(&t::digits(12.0, weight), &text_color, 0.0));
        }

        // Connector: a hairline with a small arrow, green while signal flows.
        let cx = l.inner_x + l.inner_w / 2.0;
        let y = l.divider_y;
        t::fill(t::rect(l.inner_x, y, l.inner_w / 2.0 - 12.0, 1.0), 0.0, &t::ring());
        t::fill(t::rect(cx + 12.0, y, l.inner_w / 2.0 - 12.0, 1.0), 0.0, &t::ring());
        let arrow = if m.status == StatusKind::Live { t::signal() } else { t::text_tertiary() };
        arrow.setStroke();
        let p = NSBezierPath::bezierPath();
        p.moveToPoint(NSPoint::new(cx, y - 4.5));
        p.lineToPoint(NSPoint::new(cx, y + 5.0));
        p.moveToPoint(NSPoint::new(cx - 3.5, y + 1.5));
        p.lineToPoint(NSPoint::new(cx, y + 5.0));
        p.lineToPoint(NSPoint::new(cx + 3.5, y + 1.5));
        p.setLineWidth(1.4);
        p.setLineCapStyle(NSLineCapStyle::Round);
        p.stroke();

        // Output.
        t::text("Output", l.inner_x, l.output_label_y, &t::label());
        if m.output_name.is_some() && m.output_channels > 0 {
            let ch = if m.output_channels >= 2 { "Channels 1–2" } else { "Channel 1" };
            t::text_right(ch, right, l.output_label_y, &meta);
        }
        device_row(l.output_row, m.output_name.as_deref(), "Choose an output", &t::marker_output(), hover == Some(Hit::Output));
    }

    fn draw_fader(&self, m: &Model, l: &Layout, meters: &Meters, hover: Option<Hit>) {
        t::text("Level", PAD, l.level_y, &t::label());
        let value = if m.volume_db <= MIN_DB { "Muted".to_owned() } else { format!("{} dB", fmt_db(m.volume_db)) };
        t::text_right(&value, WIDTH - PAD, l.level_y - 1.0, &t::attrs(&t::digits(13.0, Weight::Medium), &t::text_primary(), 0.0));

        // Track with the stereo output meters inside, on the fader's dB scale.
        let track = l.track;
        let active = hover == Some(Hit::Fader) || self.ivars().dragging.get();
        t::fill(track, 8.0, &t::ink(if active { 0.08 } else { 0.05 }));
        t::stroke(track, 8.0, &t::ring());
        let x0 = x_for_db(track, MIN_DB);
        let x_warn = x_for_db(track, -6.0);
        let x_clip = x_for_db(track, -1.0);
        let lane_w = x_for_db(track, MAX_DB) - x0;
        for (k, lane_y) in [track.origin.y + 10.0, track.origin.y + 15.0].into_iter().enumerate() {
            let lane = t::rect(x0, lane_y, lane_w, 3.0);
            t::fill(lane, 1.5, &t::ink(0.07));
            let level = meters.out[k];
            if level > MIN_DB {
                let x = x_for_db(track, level);
                t::clipped(lane, 1.5, || {
                    t::fill(t::rect(x0, lane_y, (x.min(x_warn) - x0).max(0.0), 3.0), 0.0, &t::signal());
                    if x > x_warn {
                        t::fill(t::rect(x_warn, lane_y, x.min(x_clip) - x_warn, 3.0), 0.0, &t::warn());
                    }
                    if x > x_clip {
                        t::fill(t::rect(x_clip, lane_y, x - x_clip, 3.0), 0.0, &t::clip());
                    }
                });
            }
            let hold = meters.hold[k];
            if hold > MIN_DB + 1.0 {
                let x = x_for_db(track, hold);
                let color = if hold > -1.0 { t::clip() } else if hold > -6.0 { t::warn() } else { t::signal() };
                t::fill(t::rect(x - 1.0, lane_y, 2.0, 3.0), 1.0, &color);
            }
        }

        // Unity mark.
        let x_unity = x_for_db(track, 0.0);
        t::fill(t::rect(x_unity - 0.5, track.origin.y + 4.0, 1.0, 3.0), 0.0, &t::ink(0.25));
        t::fill(t::rect(x_unity - 0.5, track.origin.y + track.size.height - 7.0, 1.0, 3.0), 0.0, &t::ink(0.25));

        // The knob is the native slider (see `place_controls`).

        // Scale.
        for db in SCALE_MARKS {
            let label = if db > 0.0 { format!("+{db:.0}") } else { format!("{db:.0}").replace('-', "−") };
            let a = t::attrs(&t::digits(10.0, Weight::Regular), &t::text_tertiary(), 0.0);
            let size = t::measure(&label, &a);
            t::text(&label, x_for_db(track, db) - size.width / 2.0, l.scale_y, &a);
        }
    }

    fn draw_limiter(&self, m: &Model, l: &Layout, meters: &Meters) {
        let card = l.limiter_card;
        t::surface_rect(card, 12.0);
        let x = card.origin.x + 12.0;
        t::text("Limiter", x, card.origin.y + 9.0, &t::attrs(&t::sans(13.0, Weight::Medium), &t::text_primary(), 0.0));
        t::text(
            &format!("Max output {} dB", fmt_db(m.ceiling_db).trim_end_matches(".0")),
            x,
            card.origin.y + 27.0,
            &t::attrs(&t::sans(12.0, Weight::Regular), &t::text_secondary(), 0.0),
        );

        // Gain reduction, filling right to left.
        let bar = l.gr_bar;
        let gr = if m.limiter { meters.gr } else { 0.0 };
        let value = if gr < -0.05 { format!("{} dB", fmt_db(gr)) } else { String::new() };
        let value_color = if gr < -0.05 { t::text_secondary() } else { t::text_tertiary() };
        t::text_right(&value, bar.origin.x + bar.size.width, card.origin.y + 11.0, &t::attrs(&t::digits(11.0, Weight::Regular), &value_color, 0.0));
        t::fill(bar, 1.5, &t::ink(0.07));
        let amount = (-gr / GR_RANGE_DB).clamp(0.0, 1.0) as f64;
        if amount > 0.0 {
            let w = bar.size.width * amount;
            t::fill(t::rect(bar.origin.x + bar.size.width - w, bar.origin.y, w, bar.size.height), 1.5, &t::warn());
        }

    }

    fn draw_footer(&self, m: &Model, l: &Layout, hover: Option<Hit>) {
        let (marker, color) = match m.status {
            StatusKind::Live => (t::signal(), t::text_secondary()),
            StatusKind::Off => (t::ink(0.25), t::text_tertiary()),
            StatusKind::Waiting => (t::warn(), t::text_secondary()),
            StatusKind::Error => (t::clip(), t::text_secondary()),
        };
        t::fill(t::rect(PAD, l.footer_y + 4.5, 6.0, 6.0), 1.5, &marker);
        let a = t::attrs(&t::sans(12.0, Weight::Regular), &color, 0.0);
        let text = t::fit(&m.status_text, WIDTH - 2.0 * PAD - 70.0, &a);
        t::text(&text, PAD + 13.0, l.footer_y, &a);

        if let (Some(r), Some(detail)) = (l.detail, &m.detail) {
            t::text_in(detail, r, &detail_attrs());
        }

        let quit = if hover == Some(Hit::Quit) { t::text_primary() } else { t::text_secondary() };
        t::text_right("Quit", WIDTH - PAD, l.footer_y, &t::attrs(&t::sans(12.0, Weight::Medium), &quit, 0.0));
    }
}

/// A device name with its color marker and an up/down chevron.
fn device_row(row: NSRect, name: Option<&str>, placeholder: &str, marker: &NSColor, hovering: bool) {
    if hovering {
        t::fill(row, 7.0, &t::ink(0.05));
    }
    let x = row.origin.x + 6.0;
    let cy = row.origin.y + row.size.height / 2.0;
    let empty = t::ink(0.2);
    t::fill(t::rect(x, cy - 4.0, 8.0, 8.0), 2.0, if name.is_some() { marker } else { &empty });

    let (label, color) = match name {
        Some(n) => (n, t::text_primary()),
        None => (placeholder, t::text_tertiary()),
    };
    let a = t::attrs(&t::sans(15.0, Weight::Semibold), &color, -0.2);
    let label = t::fit(label, row.size.width - 50.0, &a);
    let size = t::measure(&label, &a);
    t::text(&label, x + 16.0, cy - size.height / 2.0, &a);

    let chevron_x = x + 16.0 + size.width + 9.0;
    t::ink(if hovering { 0.7 } else { 0.35 }).setStroke();
    for (dy, dir) in [(-2.5, -1.0), (2.5, 1.0)] {
        let p = NSBezierPath::bezierPath();
        p.moveToPoint(NSPoint::new(chevron_x - 3.0, cy + dy - dir * 1.5));
        p.lineToPoint(NSPoint::new(chevron_x, cy + dy + dir * 1.5));
        p.lineToPoint(NSPoint::new(chevron_x + 3.0, cy + dy - dir * 1.5));
        p.setLineWidth(1.3);
        p.setLineCapStyle(NSLineCapStyle::Round);
        p.stroke();
    }
}

/// The main on/off control.
///
/// Off: a "Monitor" pill with a speaker. On: "Live" on a lightly green-tinted
/// pill, with a speaker whose waves fill with the output level; hovering
/// turns it into "Stop".
fn power_button(r: NSRect, on: bool, status: StatusKind, level_db: f32, hovering: bool) {
    let radius = r.size.height / 2.0;
    let (symbol, value, label) = match (on, hovering) {
        (false, _) => ("speaker.wave.2", None, "Monitor"),
        (true, true) => ("stop.fill", None, "Stop"),
        (true, false) => {
            let level = ((level_db - MIN_DB) / -MIN_DB).clamp(0.0, 1.0) as f64;
            ("speaker.wave.3.fill", Some(level), "Live")
        }
    };
    let fill = match (on, status) {
        (true, StatusKind::Live) => t::signal().colorWithAlphaComponent(if hovering { 0.3 } else { 0.22 }),
        (true, StatusKind::Error) => t::clip().colorWithAlphaComponent(0.22),
        (true, _) => t::warn().colorWithAlphaComponent(0.22),
        (false, _) => t::ink(if hovering { 0.14 } else { 0.09 }),
    };
    t::fill(r, radius, &fill);

    let a = t::attrs(&t::sans(12.5, Weight::Semibold), &t::text_primary(), 0.0);
    let text = t::measure(label, &a);
    let icon = t::symbol(symbol, value, 11.0, &t::text_primary());
    let icon_w = icon.as_ref().map_or(0.0, |i| i.size().width);
    let gap = if icon.is_some() { 6.0 } else { 0.0 };
    let x = r.origin.x + (r.size.width - icon_w - gap - text.width) / 2.0;
    let cy = r.origin.y + r.size.height / 2.0;
    if let Some(icon) = icon {
        let size = icon.size();
        icon.drawInRect(t::rect(x, cy - size.height / 2.0, size.width, size.height));
    }
    t::text(label, x + icon_w + gap, cy - text.height / 2.0, &a);
}

