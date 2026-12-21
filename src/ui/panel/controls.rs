//! The native AppKit controls placed on top of the custom-drawn panel: the
//! level slider's knob and the limiter switch.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSControlStateValueOff, NSControlStateValueOn, NSSlider, NSSliderCell, NSSwitch, NSView};
use objc2_foundation::NSRect;

use super::layout::{Layout, MAX_DB};
use crate::audio::dsp::MIN_DB;
use crate::ui::theme as t;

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

/// Actions the controls send to their target.
pub struct Actions {
    pub level_changed: Sel,
    pub limiter_switched: Sel,
}

pub struct NativeControls {
    level: Retained<NSSlider>,
    limiter: Retained<NSSwitch>,
}

impl NativeControls {
    /// Creates the controls as subviews of `parent`, sending `actions` to
    /// `target`.
    pub fn new(mtm: MainThreadMarker, parent: &NSView, target: &AnyObject, actions: Actions) -> Self {
        let level = level_slider(mtm);
        let limiter = NSSwitch::new(mtm);
        unsafe {
            level.setTarget(Some(target));
            level.setAction(Some(actions.level_changed));
            limiter.setTarget(Some(target));
            limiter.setAction(Some(actions.limiter_switched));
        }
        parent.addSubview(&level);
        parent.addSubview(&limiter);
        Self { level, limiter }
    }

    pub fn place(&self, layout: &Layout) {
        self.place_level(layout);
        self.place_limiter(layout.limiter.switch);
    }

    pub fn set_volume(&self, db: f32) {
        self.level.setDoubleValue(db as f64);
    }

    pub fn set_limiter(&self, on: bool) {
        self.limiter.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    }

    /// Sizes the slider so its knob center travels exactly along the
    /// track's dB scale.
    fn place_level(&self, layout: &Layout) {
        let level = &layout.level;
        let knob = self.level.knobThickness();
        let x0 = level.x_for_db(MIN_DB);
        let x1 = level.x_for_db(MAX_DB);
        let height = self.level.fittingSize().height;
        let track = level.track;
        self.level.setFrame(t::rect(
            x0 - knob / 2.0,
            track.origin.y + (track.size.height - height) / 2.0,
            x1 - x0 + knob,
            height,
        ));
    }

    /// Right-aligns the switch in its slot, vertically centered.
    fn place_limiter(&self, slot: NSRect) {
        let size = self.limiter.fittingSize();
        self.limiter.setFrame(t::rect(
            slot.origin.x + slot.size.width - size.width,
            slot.origin.y + (slot.size.height - size.height) / 2.0,
            size.width,
            size.height,
        ));
    }
}

fn level_slider(mtm: MainThreadMarker) -> Retained<NSSlider> {
    let cell: Retained<KnobOnlySliderCell> = unsafe { msg_send![KnobOnlySliderCell::alloc(mtm), init] };
    let slider = NSSlider::new(mtm);
    slider.setCell(Some(&cell));
    slider.setMinValue(MIN_DB as f64);
    slider.setMaxValue(MAX_DB as f64);
    slider.setContinuous(true);
    slider
}
