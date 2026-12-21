//! Visual language: quiet and flat. Neutral surfaces with hairline rings,
//! sentence-case labels in medium/semibold weights, selection shown as a
//! lighter (inverted) surface, and color reserved for small markers and
//! signal meters. No glows.
//!
//! Neutrals derive from `labelColor`, so they resolve correctly in light and
//! dark mode when used inside `drawRect:`.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBezierPath, NSColor, NSFont, NSFontAttributeName, NSFontWeight, NSFontWeightMedium,
    NSFontWeightRegular, NSFontWeightSemibold, NSForegroundColorAttributeName, NSGraphicsContext,
    NSKernAttributeName, NSShadow, NSStringDrawing,
};
use objc2_foundation::{NSAttributedStringKey, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString};

pub type Attrs = Retained<NSDictionary<NSAttributedStringKey, AnyObject>>;

// --- Colors -----------------------------------------------------------------

fn srgb(r: u8, g: u8, b: u8) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0)
}

/// The label color at a given opacity: the basis for all neutrals.
pub fn ink(alpha: f64) -> Retained<NSColor> {
    NSColor::labelColor().colorWithAlphaComponent(alpha)
}

pub fn text_primary() -> Retained<NSColor> {
    ink(0.92)
}

pub fn text_secondary() -> Retained<NSColor> {
    ink(0.55)
}

pub fn text_tertiary() -> Retained<NSColor> {
    ink(0.36)
}

/// Surface of cards and controls.
pub fn surface() -> Retained<NSColor> {
    ink(0.05)
}

/// Hairline ring around surfaces.
pub fn ring() -> Retained<NSColor> {
    ink(0.09)
}

/// The panel background, used for text drawn on an inverted (selected) surface.
pub fn background() -> Retained<NSColor> {
    NSColor::windowBackgroundColor()
}

/// Signal meters.
pub fn signal() -> Retained<NSColor> {
    srgb(92, 184, 110)
}

pub fn warn() -> Retained<NSColor> {
    srgb(233, 185, 63)
}

pub fn clip() -> Retained<NSColor> {
    srgb(222, 92, 80)
}

/// Small square markers that tell the source and the output apart.
pub fn marker_source() -> Retained<NSColor> {
    srgb(79, 138, 214)
}

pub fn marker_output() -> Retained<NSColor> {
    srgb(79, 179, 167)
}

// --- Fonts ------------------------------------------------------------------

pub enum Weight {
    Regular,
    Medium,
    Semibold,
}

fn weight(w: Weight) -> NSFontWeight {
    unsafe {
        match w {
            Weight::Regular => NSFontWeightRegular,
            Weight::Medium => NSFontWeightMedium,
            Weight::Semibold => NSFontWeightSemibold,
        }
    }
}

pub fn sans(size: f64, w: Weight) -> Retained<NSFont> {
    NSFont::systemFontOfSize_weight(size, weight(w))
}

pub fn digits(size: f64, w: Weight) -> Retained<NSFont> {
    NSFont::monospacedDigitSystemFontOfSize_weight(size, weight(w))
}

// --- Text -------------------------------------------------------------------

pub fn attrs(font: &NSFont, color: &NSColor, kern: f64) -> Attrs {
    let kern = NSNumber::numberWithDouble(kern);
    unsafe {
        NSDictionary::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName, NSKernAttributeName],
            &[font as &AnyObject, color as &AnyObject, &kern as &AnyObject],
        )
    }
}

/// Small section label ("Source", "Level"): sentence case, medium, muted.
pub fn label() -> Attrs {
    attrs(&sans(12.0, Weight::Medium), &text_secondary(), 0.0)
}

pub fn measure(text: &str, a: &Attrs) -> NSSize {
    unsafe { NSString::from_str(text).sizeWithAttributes(Some(a)) }
}

/// Draws `text` with its top-left corner at (x, y).
pub fn text(text: &str, x: f64, y: f64, a: &Attrs) -> NSSize {
    let s = NSString::from_str(text);
    unsafe {
        s.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(a));
        s.sizeWithAttributes(Some(a))
    }
}

/// Draws `text` with its top-right corner at (right, y).
pub fn text_right(t: &str, right: f64, y: f64, a: &Attrs) -> NSSize {
    let size = measure(t, a);
    text(t, right - size.width, y, a)
}

/// Draws `text` centered in `r`.
pub fn text_center(t: &str, r: NSRect, a: &Attrs) {
    let size = measure(t, a);
    text(
        t,
        r.origin.x + (r.size.width - size.width) / 2.0,
        r.origin.y + (r.size.height - size.height) / 2.0,
        a,
    );
}

/// Shortens `t` with an ellipsis until it fits `width`.
pub fn fit(t: &str, width: f64, a: &Attrs) -> String {
    if measure(t, a).width <= width {
        return t.to_owned();
    }
    let mut chars: Vec<char> = t.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>().trim_end().to_owned() + "…";
        if measure(&candidate, a).width <= width {
            return candidate;
        }
    }
    "…".into()
}

// --- Shapes -----------------------------------------------------------------

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

pub fn inset(r: NSRect, dx: f64, dy: f64) -> NSRect {
    rect(r.origin.x + dx, r.origin.y + dy, r.size.width - 2.0 * dx, r.size.height - 2.0 * dy)
}

pub fn contains(r: NSRect, p: NSPoint) -> bool {
    p.x >= r.origin.x
        && p.x <= r.origin.x + r.size.width
        && p.y >= r.origin.y
        && p.y <= r.origin.y + r.size.height
}

pub fn rounded(r: NSRect, radius: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius)
}

pub fn fill(r: NSRect, radius: f64, color: &NSColor) {
    color.setFill();
    rounded(r, radius).fill();
}

/// Hairline ring drawn inside `r`.
pub fn stroke(r: NSRect, radius: f64, color: &NSColor) {
    color.setStroke();
    let path = rounded(inset(r, 0.5, 0.5), (radius - 0.5).max(0.0));
    path.setLineWidth(1.0);
    path.stroke();
}

/// A surface: fill plus hairline ring.
pub fn surface_rect(r: NSRect, radius: f64) {
    fill(r, radius, &surface());
    stroke(r, radius, &ring());
}

/// Runs `f` with a small drop shadow (for the fader knob and toggle knobs).
pub fn with_shadow(f: impl FnOnce()) {
    NSGraphicsContext::saveGraphicsState_class();
    let shadow = NSShadow::new();
    shadow.setShadowColor(Some(&NSColor::blackColor().colorWithAlphaComponent(0.3)));
    shadow.setShadowBlurRadius(3.0);
    shadow.setShadowOffset(NSSize::new(0.0, -1.0));
    shadow.set();
    f();
    NSGraphicsContext::restoreGraphicsState_class();
}

/// Runs `f` clipped to `r` with corner `radius`.
pub fn clipped(r: NSRect, radius: f64, f: impl FnOnce()) {
    NSGraphicsContext::saveGraphicsState_class();
    rounded(r, radius).addClip();
    f();
    NSGraphicsContext::restoreGraphicsState_class();
}
