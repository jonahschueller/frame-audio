//! Where everything in the panel goes, computed once per model change.
//!
//! The panel shows the signal chain as a column of stage cards
//! (Source → Level → Limiter → Output) joined by links. The limiter stage is
//! left out when the limiter is switched off in the settings.
//!
//! Each section is placed at the current `y` and advances it past itself.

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
const HEADER_H: f64 = 26.0;
const CARD_PAD: f64 = 12.0;
/// Content column inside a card.
pub const INNER_X: f64 = PAD + CARD_PAD;
pub const INNER_W: f64 = WIDTH - 2.0 * INNER_X;
/// Vertical gap between chain stages, where the link is drawn.
const LINK_H: f64 = 18.0;
const DEVICE_ROW_H: f64 = 26.0;
const CHIP_H: f64 = 24.0;
const CHIP_GAP: f64 = 4.0;
/// Mono slots per chip row; a stereo chip spans two.
const CHIP_SLOTS: u16 = 8;
const CHIP_LABEL_W: f64 = 48.0;
const TRACK_H: f64 = 28.0;
/// Inset of the dB scale from the track's ends.
const TRACK_PAD: f64 = 10.0;
/// Room for the gain reduction value next to its meter.
const REDUCTION_VALUE_W: f64 = 56.0;
const DETAIL_MAX_H: f64 = 48.0;

/// Interactive areas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Power,
    Input,
    Output,
    Chip(usize),
    Level,
    Settings,
    Quit,
}

#[derive(Default)]
pub struct Layout {
    pub height: f64,
    pub header: Header,
    pub chain: Chain,
    pub footer: Footer,
}

impl Layout {
    pub fn new(m: &Model) -> Self {
        let mut y = PAD;
        let header = Header::place(&mut y);
        y += 12.0;
        let chain = Chain::place(m, &mut y);
        y += 16.0;
        let footer = Footer::place(m.detail.as_deref(), &mut y);
        y += PAD - 2.0;
        Self { height: y, header, chain, footer }
    }

    pub fn hit(&self, p: NSPoint) -> Option<Hit> {
        if t::contains(t::inset(self.header.power, -4.0, -4.0), p) {
            return Some(Hit::Power);
        }
        self.chain.hit(p).or_else(|| self.footer.hit(p))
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
        let header = Self { title_y: *y, power: t::rect(WIDTH - PAD - POWER_W, *y, POWER_W, HEADER_H) };
        *y += HEADER_H;
        header
    }
}

// --- Chain ------------------------------------------------------------------

#[derive(Default)]
pub struct Chain {
    pub source: Source,
    pub level: Level,
    pub limiter: Option<Limiter>,
    pub output: Output,
    /// Gaps between stages (top and bottom y), in signal order.
    pub links: Vec<(f64, f64)>,
}

impl Chain {
    fn place(m: &Model, y: &mut f64) -> Self {
        let mut links = Vec::new();
        let mut link = |y: &mut f64| {
            links.push((*y, *y + LINK_H));
            *y += LINK_H;
        };
        let source = Source::place(m, y);
        link(y);
        let level = Level::place(y);
        link(y);
        let limiter = m.limiter.then(|| {
            let limiter = Limiter::place(y);
            link(y);
            limiter
        });
        let output = Output::place(y);
        Self { source, level, limiter, output, links }
    }

    fn hit(&self, p: NSPoint) -> Option<Hit> {
        if t::contains(self.source.device_row, p) {
            Some(Hit::Input)
        } else if let Some(chip) = self.source.chips.chips.iter().find(|c| t::contains(c.rect, p)) {
            Some(Hit::Chip(chip.option))
        } else if t::contains(t::inset(self.level.track, 0.0, -6.0), p) {
            Some(Hit::Level)
        } else if t::contains(self.output.device_row, p) {
            Some(Hit::Output)
        } else {
            None
        }
    }
}

/// A card spanning the panel's content width.
fn card(top: f64, bottom: f64) -> NSRect {
    t::rect(PAD, top, WIDTH - 2.0 * PAD, bottom - top)
}

/// A clickable device name inside a card, with its baseline area at `y`.
fn device_row(y: f64) -> NSRect {
    t::rect(INNER_X - 6.0, y - 4.0, INNER_W + 12.0, DEVICE_ROW_H)
}

/// The source stage: device, input meter and channel chips.
#[derive(Default)]
pub struct Source {
    pub card: NSRect,
    pub label_y: f64,
    pub device_row: NSRect,
    pub meter: NSRect,
    pub chips: ChipGrid,
}

impl Source {
    fn place(m: &Model, y: &mut f64) -> Self {
        let top = *y;
        *y += CARD_PAD;
        let label_y = *y;
        *y += 20.0;
        let device_row = device_row(*y);
        *y += DEVICE_ROW_H;
        let meter = t::rect(INNER_X, *y, INNER_W, 2.0);
        *y += 2.0 + 12.0;
        let chips = ChipGrid::place(&m.channel_options, INNER_X, INNER_W, y);
        *y += CARD_PAD + 2.0;
        Self { card: card(top, *y), label_y, device_row, meter, chips }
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

/// The level stage: a track holding the output meters and the native slider
/// knob, with a dB scale below.
#[derive(Default)]
pub struct Level {
    pub card: NSRect,
    pub label_y: f64,
    pub track: NSRect,
    pub scale_y: f64,
}

impl Level {
    fn place(y: &mut f64) -> Self {
        let top = *y;
        *y += CARD_PAD;
        let label_y = *y;
        *y += 22.0;
        let track = t::rect(INNER_X - 4.0, *y, INNER_W + 8.0, TRACK_H);
        *y += TRACK_H + 6.0;
        let scale_y = *y;
        *y += 13.0 + CARD_PAD - 2.0;
        Self { card: card(top, *y), label_y, track, scale_y }
    }

    /// The x position of `db` on the track's scale.
    pub fn x_for_db(&self, db: f32) -> f64 {
        let p = ((db.clamp(MIN_DB, MAX_DB) - MIN_DB) / (MAX_DB - MIN_DB)) as f64;
        self.track.origin.x + TRACK_PAD + p * (self.track.size.width - 2.0 * TRACK_PAD)
    }
}

/// The limiter stage: label and ceiling, then the gain reduction meter
/// with its value.
#[derive(Default)]
pub struct Limiter {
    pub card: NSRect,
    pub label_y: f64,
    pub reduction_bar: NSRect,
    /// Baseline area of the reduction value, right-aligned to the card.
    pub reduction_value_y: f64,
}

impl Limiter {
    fn place(y: &mut f64) -> Self {
        let top = *y;
        *y += CARD_PAD;
        let label_y = *y;
        *y += 22.0;
        let reduction_value_y = *y;
        let reduction_bar = t::rect(INNER_X, *y + 6.0, INNER_W - REDUCTION_VALUE_W, 3.0);
        *y += 14.0 + CARD_PAD;
        Self { card: card(top, *y), label_y, reduction_bar, reduction_value_y }
    }
}

/// The output stage: the output device.
#[derive(Default)]
pub struct Output {
    pub card: NSRect,
    pub label_y: f64,
    pub device_row: NSRect,
}

impl Output {
    fn place(y: &mut f64) -> Self {
        let top = *y;
        *y += CARD_PAD;
        let label_y = *y;
        *y += 20.0;
        let device_row = device_row(*y);
        *y += 22.0 + CARD_PAD;
        Self { card: card(top, *y), label_y, device_row }
    }
}

// --- Footer -----------------------------------------------------------------

/// Status line, the settings gear, Quit, and an optional wrapped detail.
#[derive(Default)]
pub struct Footer {
    pub y: f64,
    pub settings: NSRect,
    pub quit: NSRect,
    pub detail: Option<NSRect>,
}

impl Footer {
    /// Status text starts here, after the status marker.
    pub const TEXT_X: f64 = PAD + 13.0;

    fn place(detail: Option<&str>, y: &mut f64) -> Self {
        let top = *y;
        let quit = t::rect(WIDTH - PAD - 36.0, top - 3.0, 40.0, 20.0);
        let settings = t::rect(quit.origin.x - 26.0, top - 3.0, 22.0, 20.0);
        *y += 15.0;
        let detail = detail.map(|text| {
            let w = WIDTH - PAD - Self::TEXT_X;
            let h = t::text_height(text, w, &detail_attrs()).min(DETAIL_MAX_H);
            let rect = t::rect(Self::TEXT_X, *y + 3.0, w, h);
            *y += 3.0 + h;
            rect
        });
        Self { y: top, settings, quit, detail }
    }

    fn hit(&self, p: NSPoint) -> Option<Hit> {
        if t::contains(self.settings, p) {
            Some(Hit::Settings)
        } else if t::contains(self.quit, p) {
            Some(Hit::Quit)
        } else {
            None
        }
    }
}
