//! Where everything in the panel goes, computed once per model change.
//!
//! The panel is a vertical stack of sections. Each section is placed at the
//! current `y` and advances it past itself.

use objc2_foundation::{NSPoint, NSRect};

use super::Model;
use super::draw::detail_attrs;
use crate::audio::devices;
use crate::audio::dsp::MIN_DB;
use crate::ui::theme as t;

pub const WIDTH: f64 = 320.0;
pub const PAD: f64 = 16.0;
/// Upper end of the level scale, in dB.
pub const MAX_DB: f32 = 6.0;

const POWER_W: f64 = 92.0;
const POWER_H: f64 = 26.0;
const CARD_PAD: f64 = 12.0;
const DEVICE_ROW_H: f64 = 26.0;
const CHIP_H: f64 = 24.0;
const CHIP_GAP: f64 = 4.0;
/// Mono slots per chip row; a stereo chip spans two.
const CHIP_SLOTS: u16 = 8;
const CHIP_LABEL_W: f64 = 48.0;
const TRACK_H: f64 = 28.0;
/// Inset of the dB scale from the track's ends.
const TRACK_PAD: f64 = 10.0;
const LIMITER_H: f64 = 52.0;
/// Room for the native switch (about 52 pt wide on macOS 26+).
const SWITCH_W: f64 = 52.0;
const DETAIL_MAX_H: f64 = 48.0;

/// Interactive areas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Power,
    Input,
    Output,
    Chip(usize),
    Level,
    Quit,
}

#[derive(Default)]
pub struct Layout {
    pub height: f64,
    pub header: Header,
    pub route: Route,
    pub level: Level,
    pub limiter: Limiter,
    pub footer: Footer,
}

impl Layout {
    pub fn new(m: &Model) -> Self {
        let mut y = PAD;
        let header = Header::place(&mut y);
        y += 12.0;
        let route = Route::place(m, &mut y);
        y += 20.0;
        let level = Level::place(&mut y);
        y += 20.0;
        let limiter = Limiter::place(&mut y);
        y += 16.0;
        let footer = Footer::place(m.detail.as_deref(), &mut y);
        y += PAD - 2.0;
        Self { height: y, header, route, level, limiter, footer }
    }

    pub fn hit(&self, p: NSPoint) -> Option<Hit> {
        let r = &self.route;
        if t::contains(t::inset(self.header.power, -4.0, -4.0), p) {
            Some(Hit::Power)
        } else if t::contains(r.input_row, p) {
            Some(Hit::Input)
        } else if t::contains(r.output_row, p) {
            Some(Hit::Output)
        } else if let Some(chip) = r.chips.chips.iter().find(|c| t::contains(c.rect, p)) {
            Some(Hit::Chip(chip.option))
        } else if t::contains(t::inset(self.level.track, 0.0, -6.0), p) {
            Some(Hit::Level)
        } else if t::contains(self.footer.quit, p) {
            Some(Hit::Quit)
        } else {
            None
        }
    }
}

/// Title and the Monitor/Live button.
#[derive(Default)]
pub struct Header {
    pub title_y: f64,
    pub power: NSRect,
}

impl Header {
    fn place(y: &mut f64) -> Self {
        let header = Self { title_y: *y, power: t::rect(WIDTH - PAD - POWER_W, *y, POWER_W, POWER_H) };
        *y += POWER_H;
        header
    }
}

/// The card with source device, channel chips and output device.
#[derive(Default)]
pub struct Route {
    pub card: NSRect,
    /// Content column inside the card.
    pub inner_x: f64,
    pub inner_w: f64,
    pub source_label_y: f64,
    pub input_row: NSRect,
    pub input_meter: NSRect,
    pub chips: ChipGrid,
    pub divider_y: f64,
    pub output_label_y: f64,
    pub output_row: NSRect,
}

impl Route {
    fn place(m: &Model, y: &mut f64) -> Self {
        let top = *y;
        let inner_x = PAD + CARD_PAD;
        let inner_w = WIDTH - 2.0 * (PAD + CARD_PAD);
        let device_row = |y: f64| t::rect(inner_x - 6.0, y - 4.0, inner_w + 12.0, DEVICE_ROW_H);
        let mut r = Self { inner_x, inner_w, ..Self::default() };

        *y += CARD_PAD;
        r.source_label_y = *y;
        *y += 20.0;
        r.input_row = device_row(*y);
        *y += DEVICE_ROW_H;
        r.input_meter = t::rect(inner_x, *y, inner_w, 2.0);
        *y += 2.0 + 12.0;

        r.chips = ChipGrid::place(&m.channel_options, inner_x, inner_w, y);
        *y += 16.0;
        r.divider_y = *y;
        *y += 14.0;

        r.output_label_y = *y;
        *y += 20.0;
        r.output_row = device_row(*y);
        *y += 22.0 + CARD_PAD;

        r.card = t::rect(PAD, top, WIDTH - 2.0 * PAD, *y - top);
        r
    }
}

pub struct Chip {
    pub rect: NSRect,
    /// Index into `Model::channel_options`.
    pub option: usize,
    pub label: String,
}

/// Channel chips laid out like a patchbay: rows of mono slots, with each
/// stereo pair spanning the two mono slots it consists of. Stereo rows come
/// first, then mono rows.
#[derive(Default)]
pub struct ChipGrid {
    pub chips: Vec<Chip>,
    /// Row captions ("Stereo", "Mono") and their y.
    pub row_labels: Vec<(f64, &'static str)>,
    /// Where to say there is nothing to choose, if there are no options.
    pub empty_y: Option<f64>,
}

impl ChipGrid {
    fn place(options: &[Vec<u16>], x: f64, w: f64, y: &mut f64) -> Self {
        let mut grid = Self::default();
        if options.is_empty() {
            grid.empty_y = Some(*y);
            *y += 16.0;
            return grid;
        }
        let x = x + CHIP_LABEL_W;
        let slot_w = (w - CHIP_LABEL_W - (CHIP_SLOTS - 1) as f64 * CHIP_GAP) / CHIP_SLOTS as f64;

        let stereo = chip_specs(options, 2, devices::channel_label);
        let mono = chip_specs(options, 1, |channels| (channels[0] + 1).to_string());
        let stereo_rows = grid.add_rows(*y, "Stereo", stereo, x, slot_w);
        *y += stereo_rows as f64 * (CHIP_H + CHIP_GAP);
        let mono_rows = grid.add_rows(*y, "Mono", mono, x, slot_w);
        *y += mono_rows as f64 * (CHIP_H + CHIP_GAP) - CHIP_GAP;
        grid
    }

    /// Adds chips in rows starting at `top`; returns the number of rows used.
    fn add_rows(&mut self, top: f64, caption: &'static str, specs: Vec<ChipSpec>, x: f64, slot_w: f64) -> u16 {
        let mut rows = 0;
        for spec in specs {
            let (row, col) = (spec.slot / CHIP_SLOTS, spec.slot % CHIP_SLOTS);
            let rect = t::rect(
                x + col as f64 * (slot_w + CHIP_GAP),
                top + row as f64 * (CHIP_H + CHIP_GAP),
                spec.span as f64 * slot_w + (spec.span - 1) as f64 * CHIP_GAP,
                CHIP_H,
            );
            self.chips.push(Chip { rect, option: spec.option, label: spec.label });
            rows = rows.max(row + 1);
        }
        if rows > 0 {
            self.row_labels.push((top, caption));
        }
        rows
    }
}

/// A chip before placement: it occupies `span` slots from `slot` (its first
/// channel), so a pair sits above the two mono channels it is made of.
struct ChipSpec {
    option: usize,
    label: String,
    slot: u16,
    span: u16,
}

/// Chips for the channel options with `span` channels.
fn chip_specs(options: &[Vec<u16>], span: usize, label: impl Fn(&[u16]) -> String) -> Vec<ChipSpec> {
    options
        .iter()
        .enumerate()
        .filter(|(_, channels)| channels.len() == span)
        .map(|(option, channels)| ChipSpec { option, label: label(channels), slot: channels[0], span: span as u16 })
        .collect()
}

/// The level control: a track holding the output meters and the native
/// slider knob, with a dB scale below.
#[derive(Default)]
pub struct Level {
    pub label_y: f64,
    pub track: NSRect,
    pub scale_y: f64,
}

impl Level {
    fn place(y: &mut f64) -> Self {
        let label_y = *y;
        *y += 24.0;
        let track = t::rect(PAD, *y, WIDTH - 2.0 * PAD, TRACK_H);
        *y += TRACK_H + 6.0;
        let scale_y = *y;
        *y += 13.0;
        Self { label_y, track, scale_y }
    }

    /// The x position of `db` on the track's scale.
    pub fn x_for_db(&self, db: f32) -> f64 {
        let p = ((db.clamp(MIN_DB, MAX_DB) - MIN_DB) / (MAX_DB - MIN_DB)) as f64;
        self.track.origin.x + TRACK_PAD + p * (self.track.size.width - 2.0 * TRACK_PAD)
    }
}

/// The limiter card: title, ceiling, gain reduction meter and switch.
#[derive(Default)]
pub struct Limiter {
    pub card: NSRect,
    pub switch: NSRect,
    pub reduction_bar: NSRect,
}

impl Limiter {
    fn place(y: &mut f64) -> Self {
        let card = t::rect(PAD, *y, WIDTH - 2.0 * PAD, LIMITER_H);
        let switch =
            t::rect(card.origin.x + card.size.width - CARD_PAD - SWITCH_W, card.origin.y + 14.0, SWITCH_W, 24.0);
        let bar_x = card.origin.x + 150.0;
        let reduction_bar = t::rect(bar_x, card.origin.y + 32.0, switch.origin.x - 16.0 - bar_x, 3.0);
        *y += LIMITER_H;
        Self { card, switch, reduction_bar }
    }
}

/// Status line, Quit, and an optional wrapped detail message.
#[derive(Default)]
pub struct Footer {
    pub y: f64,
    pub quit: NSRect,
    pub detail: Option<NSRect>,
}

impl Footer {
    /// Status text starts here, after the status marker.
    pub const TEXT_X: f64 = PAD + 13.0;

    fn place(detail: Option<&str>, y: &mut f64) -> Self {
        let top = *y;
        let quit = t::rect(WIDTH - PAD - 36.0, top - 3.0, 40.0, 20.0);
        *y += 15.0;
        let detail = detail.map(|text| {
            let w = WIDTH - PAD - Self::TEXT_X;
            let h = t::text_height(text, w, &detail_attrs()).min(DETAIL_MAX_H);
            let rect = t::rect(Self::TEXT_X, *y + 3.0, w, h);
            *y += 3.0 + h;
            rect
        });
        Self { y: top, quit, detail }
    }
}
