//! Drawing of the panel, section by section, from a model, its layout and
//! the meter levels.

use objc2_app_kit::{NSBezierPath, NSColor, NSLineCapStyle};
use objc2_foundation::{NSPoint, NSRect};

use super::Model;
use super::layout::{self, ChipGrid, Footer, Hit, Layout, PAD, WIDTH};
use super::meters::MeterDisplay;
use crate::audio::dsp::MIN_DB;
use crate::state::StatusKind;
use crate::ui::theme::{self as t, Weight};

const SCALE_MARKS: [f32; 6] = [-48.0, -36.0, -24.0, -12.0, 0.0, 6.0];
/// Meter colors switch to warn above this level and to clip above `CLIP_DB`.
const WARN_DB: f32 = -6.0;
const CLIP_DB: f32 = -1.0;
/// Gain reduction that fills the limiter's meter.
const REDUCTION_RANGE_DB: f32 = 12.0;
const CARD_RADIUS: f64 = 12.0;

/// Everything one frame of the panel is drawn from.
pub struct Scene<'a> {
    pub model: &'a Model,
    pub layout: &'a Layout,
    pub meters: &'a MeterDisplay,
    pub hover: Option<Hit>,
}

impl Scene<'_> {
    pub fn draw(&self) {
        self.header();
        self.route();
        self.level();
        self.limiter();
        self.footer();
    }

    fn hovering(&self, hit: Hit) -> bool {
        self.hover == Some(hit)
    }

    fn header(&self) {
        let header = &self.layout.header;
        let title = t::attrs(&t::sans(14.0, Weight::Semibold), &t::text_primary(), -0.2);
        t::text("Frame Audio", PAD, header.title_y + 2.0, &title);
        let m = self.model;
        power_button(header.power, m.enabled, m.status, self.meters.output_level(), self.hovering(Hit::Power));
    }

    // --- Route card ---------------------------------------------------------

    fn route(&self) {
        let (m, r) = (self.model, &self.layout.route);
        t::surface_rect(r.card, CARD_RADIUS);
        let right = r.inner_x + r.inner_w;

        t::text("Source", r.inner_x, r.source_label_y, &t::label());
        if m.input_name.is_some() && m.input_channels > 0 {
            let n = m.input_channels;
            let count = format!("{n} channel{}", if n == 1 { "" } else { "s" });
            t::text_right(&count, right, r.source_label_y, &meta_attrs());
        }
        let hover = self.hovering(Hit::Input);
        device_row(r.input_row, m.input_name.as_deref(), "Choose a source", &t::marker_source(), hover);
        input_meter(r.input_meter, self.meters.input);

        self.chips(&r.chips, r.inner_x);
        connector(r.inner_x, r.inner_w, r.divider_y, m.status == StatusKind::Live);

        t::text("Output", r.inner_x, r.output_label_y, &t::label());
        if m.output_name.is_some() && m.output_channels > 0 {
            let channels = if m.output_channels >= 2 { "Channels 1–2" } else { "Channel 1" };
            t::text_right(channels, right, r.output_label_y, &meta_attrs());
        }
        let hover = self.hovering(Hit::Output);
        device_row(r.output_row, m.output_name.as_deref(), "Choose an output", &t::marker_output(), hover);
    }

    fn chips(&self, grid: &ChipGrid, x: f64) {
        let caption = t::attrs(&t::sans(11.0, Weight::Regular), &t::text_tertiary(), 0.0);
        for (y, text) in &grid.row_labels {
            t::text(text, x, y + 5.0, &caption);
        }
        if let Some(y) = grid.empty_y {
            t::text("Choose a source to pick its channels", x, y, &meta_attrs());
        }
        for chip in &grid.chips {
            let selected = self.model.selected_option == Some(chip.option);
            chip_button(chip.rect, &chip.label, selected, self.hovering(Hit::Chip(chip.option)));
        }
    }

    // --- Level --------------------------------------------------------------

    fn level(&self) {
        let level = &self.layout.level;
        let db = self.model.volume_db;
        t::text("Level", PAD, level.label_y, &t::label());
        let value = if db <= MIN_DB { "Muted".to_owned() } else { format!("{} dB", fmt_db(db)) };
        let value_attrs = t::attrs(&t::digits(13.0, Weight::Medium), &t::text_primary(), 0.0);
        t::text_right(&value, WIDTH - PAD, level.label_y - 1.0, &value_attrs);

        // The track holds the stereo output meters on the slider's dB scale;
        // the native slider draws the knob on top.
        let track = level.track;
        t::fill(track, 8.0, &t::ink(if self.hovering(Hit::Level) { 0.08 } else { 0.05 }));
        t::stroke(track, 8.0, &t::ring());
        for (channel, lane_y) in [track.origin.y + 10.0, track.origin.y + 15.0].into_iter().enumerate() {
            meter_lane(level, lane_y, self.meters.output[channel], self.meters.hold[channel]);
        }
        unity_marks(level);
        scale(level);
    }

    // --- Limiter ------------------------------------------------------------

    fn limiter(&self) {
        let card = self.layout.limiter.card;
        t::surface_rect(card, CARD_RADIUS);
        let x = card.origin.x + 12.0;
        let title = t::attrs(&t::sans(13.0, Weight::Medium), &t::text_primary(), 0.0);
        t::text("Limiter", x, card.origin.y + 9.0, &title);
        let ceiling = format!("Max output {} dB", fmt_db(self.model.ceiling_db).trim_end_matches(".0"));
        let subtitle = t::attrs(&t::sans(12.0, Weight::Regular), &t::text_secondary(), 0.0);
        t::text(&ceiling, x, card.origin.y + 27.0, &subtitle);

        let reduction = if self.model.limiter { self.meters.reduction } else { 0.0 };
        reduction_meter(self.layout.limiter.reduction_bar, card.origin.y + 11.0, reduction);
    }

    // --- Footer -------------------------------------------------------------

    fn footer(&self) {
        let (m, footer) = (self.model, &self.layout.footer);
        let (marker, color) = match m.status {
            StatusKind::Live => (t::signal(), t::text_secondary()),
            StatusKind::Off => (t::ink(0.25), t::text_tertiary()),
            StatusKind::Waiting => (t::warn(), t::text_secondary()),
            StatusKind::Error => (t::clip(), t::text_secondary()),
        };
        t::fill(t::rect(PAD, footer.y + 4.5, 6.0, 6.0), 1.5, &marker);
        let status = t::attrs(&t::sans(12.0, Weight::Regular), &color, 0.0);
        let text = t::fit(&m.status_text, WIDTH - 2.0 * PAD - 70.0, &status);
        t::text(&text, Footer::TEXT_X, footer.y, &status);

        if let (Some(rect), Some(detail)) = (footer.detail, &m.detail) {
            t::text_in(detail, rect, &detail_attrs());
        }

        let quit = if self.hovering(Hit::Quit) { t::text_primary() } else { t::text_secondary() };
        t::text_right("Quit", WIDTH - PAD, footer.y, &t::attrs(&t::sans(12.0, Weight::Medium), &quit, 0.0));
    }
}

pub fn detail_attrs() -> t::Attrs {
    t::attrs(&t::sans(11.5, Weight::Regular), &t::text_tertiary(), 0.0)
}

fn meta_attrs() -> t::Attrs {
    t::attrs(&t::sans(12.0, Weight::Regular), &t::text_tertiary(), 0.0)
}

/// Formats a dB value with a real minus sign and an explicit plus.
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

fn level_color(db: f32) -> objc2::rc::Retained<NSColor> {
    if db > CLIP_DB {
        t::clip()
    } else if db > WARN_DB {
        t::warn()
    } else {
        t::signal()
    }
}

/// The main on/off control.
///
/// Off: a "Monitor" pill with a speaker. On: "Live" on a lightly green-tinted
/// pill, with a speaker whose waves fill with the output level; hovering
/// turns it into "Stop".
fn power_button(r: NSRect, on: bool, status: StatusKind, level_db: f32, hovering: bool) {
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
    t::fill(r, r.size.height / 2.0, &fill);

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
    chevron(x + 16.0 + size.width + 9.0, cy, hovering);
}

/// An up/down chevron centered at (x, cy), hinting at a menu.
fn chevron(x: f64, cy: f64, hovering: bool) {
    t::ink(if hovering { 0.7 } else { 0.35 }).setStroke();
    for (dy, dir) in [(-2.5, -1.0), (2.5, 1.0)] {
        let p = NSBezierPath::bezierPath();
        p.moveToPoint(NSPoint::new(x - 3.0, cy + dy - dir * 1.5));
        p.lineToPoint(NSPoint::new(x, cy + dy + dir * 1.5));
        p.lineToPoint(NSPoint::new(x + 3.0, cy + dy - dir * 1.5));
        p.setLineWidth(1.3);
        p.setLineCapStyle(NSLineCapStyle::Round);
        p.stroke();
    }
}

/// The input meter: a hairline under the source device's name.
fn input_meter(r: NSRect, db: f32) {
    t::fill(r, 1.0, &t::ink(0.07));
    let level = ((db - MIN_DB) / -MIN_DB).clamp(0.0, 1.0) as f64;
    if level > 0.0 {
        let mut filled = r;
        filled.size.width *= level;
        let color = if db > CLIP_DB { t::clip() } else { t::signal() };
        t::fill(filled, 1.0, &color);
    }
}

/// A channel chip; the selected one is drawn inverted.
fn chip_button(r: NSRect, label: &str, selected: bool, hovering: bool) {
    let text_color = if selected {
        t::fill(r, 6.0, &t::ink(0.9));
        t::background()
    } else {
        t::fill(r, 6.0, &t::ink(if hovering { 0.11 } else { 0.06 }));
        t::stroke(r, 6.0, &t::ink(0.08));
        t::ink(if hovering { 0.92 } else { 0.72 })
    };
    let weight = if selected { Weight::Semibold } else { Weight::Medium };
    t::text_center(label, r, &t::attrs(&t::digits(12.0, weight), &text_color, 0.0));
}

/// The divider between source and output: a hairline with a small arrow,
/// green while signal flows.
fn connector(x: f64, w: f64, y: f64, live: bool) {
    let cx = x + w / 2.0;
    t::fill(t::rect(x, y, w / 2.0 - 12.0, 1.0), 0.0, &t::ring());
    t::fill(t::rect(cx + 12.0, y, w / 2.0 - 12.0, 1.0), 0.0, &t::ring());
    (if live { t::signal() } else { t::text_tertiary() }).setStroke();
    let p = NSBezierPath::bezierPath();
    p.moveToPoint(NSPoint::new(cx, y - 4.5));
    p.lineToPoint(NSPoint::new(cx, y + 5.0));
    p.moveToPoint(NSPoint::new(cx - 3.5, y + 1.5));
    p.lineToPoint(NSPoint::new(cx, y + 5.0));
    p.lineToPoint(NSPoint::new(cx + 3.5, y + 1.5));
    p.setLineWidth(1.4);
    p.setLineCapStyle(NSLineCapStyle::Round);
    p.stroke();
}

/// One output channel's meter inside the level track: green, then amber
/// and red segments above the warn and clip levels, plus a peak marker.
fn meter_lane(level: &layout::Level, y: f64, db: f32, hold_db: f32) {
    const H: f64 = 3.0;
    let x0 = level.x_for_db(MIN_DB);
    let lane = t::rect(x0, y, level.x_for_db(layout::MAX_DB) - x0, H);
    t::fill(lane, H / 2.0, &t::ink(0.07));

    if db > MIN_DB {
        let x = level.x_for_db(db);
        let x_warn = level.x_for_db(WARN_DB);
        let x_clip = level.x_for_db(CLIP_DB);
        t::clipped(lane, H / 2.0, || {
            t::fill(t::rect(x0, y, (x.min(x_warn) - x0).max(0.0), H), 0.0, &t::signal());
            if x > x_warn {
                t::fill(t::rect(x_warn, y, x.min(x_clip) - x_warn, H), 0.0, &t::warn());
            }
            if x > x_clip {
                t::fill(t::rect(x_clip, y, x - x_clip, H), 0.0, &t::clip());
            }
        });
    }
    if hold_db > MIN_DB + 1.0 {
        let x = level.x_for_db(hold_db);
        t::fill(t::rect(x - 1.0, y, 2.0, H), 1.0, &level_color(hold_db));
    }
}

/// Small ticks at 0 dB on the track's top and bottom edges.
fn unity_marks(level: &layout::Level) {
    let x = level.x_for_db(0.0) - 0.5;
    let track = level.track;
    t::fill(t::rect(x, track.origin.y + 4.0, 1.0, 3.0), 0.0, &t::ink(0.25));
    t::fill(t::rect(x, track.origin.y + track.size.height - 7.0, 1.0, 3.0), 0.0, &t::ink(0.25));
}

/// dB labels under the track.
fn scale(level: &layout::Level) {
    let a = t::attrs(&t::digits(10.0, Weight::Regular), &t::text_tertiary(), 0.0);
    for db in SCALE_MARKS {
        let label = if db > 0.0 { format!("+{db:.0}") } else { format!("{db:.0}").replace('-', "−") };
        let size = t::measure(&label, &a);
        t::text(&label, level.x_for_db(db) - size.width / 2.0, level.scale_y, &a);
    }
}

/// The limiter's gain reduction: a bar filling right to left, with the
/// value above it while the limiter is working.
fn reduction_meter(bar: NSRect, value_y: f64, reduction_db: f32) {
    let active = reduction_db < -0.05;
    if active {
        let a = t::attrs(&t::digits(11.0, Weight::Regular), &t::text_secondary(), 0.0);
        t::text_right(&format!("{} dB", fmt_db(reduction_db)), bar.origin.x + bar.size.width, value_y, &a);
    }
    t::fill(bar, 1.5, &t::ink(0.07));
    let amount = (-reduction_db / REDUCTION_RANGE_DB).clamp(0.0, 1.0) as f64;
    if amount > 0.0 {
        let w = bar.size.width * amount;
        t::fill(t::rect(bar.origin.x + bar.size.width - w, bar.origin.y, w, bar.size.height), 1.5, &t::warn());
    }
}
