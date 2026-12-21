//! The level slider: a native NSSlider that draws only its knob, laid over
//! the custom-drawn track with the output meters.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSSlider, NSSliderCell, NSView};
use objc2_foundation::NSRect;

use super::layout::{Level, MAX_DB};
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

pub struct LevelSlider(Retained<NSSlider>);

impl LevelSlider {
    /// Creates the slider as a subview of `parent`, sending `action` to
    /// `target` while it moves.
    pub fn new(mtm: MainThreadMarker, parent: &NSView, target: &AnyObject, action: Sel) -> Self {
        let cell: Retained<KnobOnlySliderCell> = unsafe { msg_send![KnobOnlySliderCell::alloc(mtm), init] };
        let slider = NSSlider::new(mtm);
        slider.setCell(Some(&cell));
        slider.setMinValue(MIN_DB as f64);
        slider.setMaxValue(MAX_DB as f64);
        slider.setContinuous(true);
        unsafe {
            slider.setTarget(Some(target));
            slider.setAction(Some(action));
        }
        parent.addSubview(&slider);
        Self(slider)
    }

    /// Sizes the slider so its knob center travels exactly along the
    /// track's dB scale.
    pub fn place(&self, level: &Level) {
        let knob = self.0.knobThickness();
        let x0 = level.x_for_db(MIN_DB);
        let x1 = level.x_for_db(MAX_DB);
        let height = self.0.fittingSize().height;
        let track = level.track;
        self.0.setFrame(t::rect(
            x0 - knob / 2.0,
            track.origin.y + (track.size.height - height) / 2.0,
            x1 - x0 + knob,
            height,
        ));
    }

    pub fn set_value(&self, db: f32) {
        self.0.setDoubleValue(db as f64);
    }
}
