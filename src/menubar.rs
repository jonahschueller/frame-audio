//! Menu bar UI: an NSStatusItem that opens a transient NSPopover with native
//! controls. Unlike an NSMenu, the popover stays open while you change
//! settings. The app runs with the "accessory" activation policy, so it has
//! no Dock icon.

use std::cell::{Cell, OnceCell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBezierPath, NSBitmapImageFileType, NSButton, NSColor, NSControlSize,
    NSControlStateValueOff, NSControlStateValueOn, NSFont, NSFontWeightRegular, NSImage,
    NSLevelIndicator, NSLevelIndicatorStyle, NSLineBreakMode, NSPopUpButton, NSPopover,
    NSPopoverBehavior, NSPopoverDelegate, NSSlider, NSStatusBar, NSStatusItem, NSSwitch,
    NSTextAlignment, NSTextField, NSVariableStatusItemLength, NSView, NSViewController,
};
use objc2_foundation::{
    NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRectEdge, NSSize, NSString,
    NSTimer, ns_string,
};

use crate::audio::devices;
use crate::audio::dsp::{MIN_DB, gain_to_db};
use crate::config::Config;
use crate::state::State;

const MAX_DB: f64 = 6.0;
const WIDTH: f64 = 320.0;
const PAD: f64 = 16.0;
const LABEL_W: f64 = 70.0;
/// Range shown by the level meters, in dBFS.
const METER_FLOOR_DB: f32 = -60.0;
const TICK_SECONDS: f64 = 1.0 / 20.0;

static SNAPSHOT_BACKGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

define_class!(
    /// Plain view with a top-left origin, so layout reads top to bottom.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioFlippedView"]
    struct FlippedView;

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// The popover supplies the real background; snapshots need an
        /// opaque one to be readable.
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            if SNAPSHOT_BACKGROUND.load(std::sync::atomic::Ordering::Relaxed) {
                NSColor::windowBackgroundColor().setFill();
                NSBezierPath::fillRect(dirty);
            }
        }
    }
);

struct Widgets {
    popover: Retained<NSPopover>,
    monitoring: Retained<NSSwitch>,
    status: Retained<NSTextField>,
    input: Retained<NSPopUpButton>,
    channels: Retained<NSPopUpButton>,
    output: Retained<NSPopUpButton>,
    volume: Retained<NSSlider>,
    volume_value: Retained<NSTextField>,
    meter_in: Retained<NSLevelIndicator>,
    meter_out: Retained<NSLevelIndicator>,
    limiter: Retained<NSSwitch>,
    limiter_info: Retained<NSTextField>,
}

struct Ivars {
    state: RefCell<State>,
    status_item: OnceCell<Retained<NSStatusItem>>,
    widgets: OnceCell<Widgets>,
    shown_running: Cell<Option<bool>>,
    meter_levels: Cell<(f64, f64)>,
    /// Development aids: `FRAME_AUDIO_SHOW_PANEL=1` opens the panel on
    /// launch; `FRAME_AUDIO_SNAPSHOT=<file.png>` also renders it to a PNG and
    /// quits.
    show_on_launch: Cell<bool>,
    snapshot: RefCell<Option<std::path::PathBuf>>,
    ticks: Cell<u32>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioController"]
    #[ivars = Ivars]
    struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSPopoverDelegate for Controller {
        #[unsafe(method(popoverDidClose:))]
        fn popover_did_close(&self, _notification: &NSNotification) {
            // Volume changes are saved here rather than on every slider tick.
            self.ivars().state.borrow().save();
        }
    }

    impl Controller {
        #[unsafe(method(togglePopover:))]
        fn toggle_popover(&self, _sender: Option<&AnyObject>) {
            let w = self.widgets();
            if w.popover.isShown() {
                w.popover.close();
                return;
            }
            let Some(button) = self.ivars().status_item.get().and_then(|i| i.button(self.mtm()))
            else {
                return;
            };
            self.ivars().state.borrow_mut().refresh_devices();
            self.sync();
            NSApplication::sharedApplication(self.mtm()).activate();
            w.popover.showRelativeToRect_ofView_preferredEdge(button.bounds(), &button, NSRectEdge::MinY);
        }

        #[unsafe(method(monitoringChanged:))]
        fn monitoring_changed(&self, sender: &NSSwitch) {
            let on = sender.state() == NSControlStateValueOn;
            self.update(|s| s.config.enabled = on, true);
        }

        #[unsafe(method(inputChanged:))]
        fn input_changed(&self, sender: &NSPopUpButton) {
            let tag = sender.selectedTag();
            self.update(|s| s.select_input(tag as usize), true);
        }

        #[unsafe(method(channelsChanged:))]
        fn channels_changed(&self, sender: &NSPopUpButton) {
            let tag = sender.selectedTag();
            self.update(|s| s.select_channels(tag as usize), true);
        }

        #[unsafe(method(outputChanged:))]
        fn output_changed(&self, sender: &NSPopUpButton) {
            let tag = sender.selectedTag();
            self.update(|s| s.select_output(tag as usize), true);
        }

        #[unsafe(method(volumeChanged:))]
        fn volume_changed(&self, sender: &NSSlider) {
            let db = sender.doubleValue() as f32;
            let db = if db <= MIN_DB + 0.5 { MIN_DB } else { (db * 2.0).round() / 2.0 };
            self.ivars().state.borrow_mut().set_volume_db(db);
            self.widgets().volume_value.setStringValue(&NSString::from_str(&volume_text(db)));
        }

        #[unsafe(method(limiterChanged:))]
        fn limiter_changed(&self, sender: &NSSwitch) {
            let on = sender.state() == NSControlStateValueOn;
            self.update(|s| s.set_limiter(on), false);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            self.ivars().state.borrow().save();
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &NSTimer) {
            let ticks = self.ivars().ticks.get() + 1;
            self.ivars().ticks.set(ticks);
            if self.ivars().show_on_launch.replace(false) {
                let _: () = unsafe { msg_send![self, togglePopover: None::<&AnyObject>] };
            }
            if ticks == 10
                && let Some(path) = self.ivars().snapshot.borrow_mut().take()
            {
                if let Err(e) = self.write_snapshot(&path) {
                    eprintln!("snapshot failed: {e:#}");
                }
                NSApplication::sharedApplication(self.mtm()).terminate(None);
            }
            let changed = self.ivars().state.borrow_mut().recover();
            let w = self.widgets();
            if changed && w.popover.isShown() {
                self.sync();
            }
            self.refresh_icon();
            if w.popover.isShown() {
                self.update_meters();
            }
        }
    }
);

fn volume_text(db: f32) -> String {
    if db <= MIN_DB { "muted".into() } else { format!("{db:+.1} dB") }
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn label(text: &str, mtm: MainThreadMarker) -> Retained<NSTextField> {
    NSTextField::labelWithString(&NSString::from_str(text), mtm)
}

fn secondary(field: &NSTextField, size: f64) {
    field.setFont(Some(&NSFont::systemFontOfSize(size)));
    field.setTextColor(Some(&NSColor::secondaryLabelColor()));
}

/// Maps a linear peak to the meter's 0..1 range.
fn meter_position(peak: f32) -> f64 {
    let db = gain_to_db(peak).max(METER_FLOOR_DB);
    ((db - METER_FLOOR_DB) / -METER_FLOOR_DB) as f64
}

impl Controller {
    fn new(mtm: MainThreadMarker, state: State) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            state: RefCell::new(state),
            status_item: OnceCell::new(),
            widgets: OnceCell::new(),
            shown_running: Cell::new(None),
            meter_levels: Cell::new((0.0, 0.0)),
            show_on_launch: Cell::new(
                std::env::var_os("FRAME_AUDIO_SHOW_PANEL").is_some()
                    || std::env::var_os("FRAME_AUDIO_SNAPSHOT").is_some(),
            ),
            snapshot: RefCell::new(std::env::var_os("FRAME_AUDIO_SNAPSHOT").map(Into::into)),
            ticks: Cell::new(0),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn write_snapshot(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let view = self
            .widgets()
            .popover
            .contentViewController()
            .map(|vc| vc.view())
            .ok_or_else(|| anyhow::anyhow!("no panel view"))?;
        let bounds = view.bounds();
        SNAPSHOT_BACKGROUND.store(true, std::sync::atomic::Ordering::Relaxed);
        let rep = view
            .bitmapImageRepForCachingDisplayInRect(bounds)
            .ok_or_else(|| anyhow::anyhow!("cannot allocate bitmap"))?;
        view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }
        .ok_or_else(|| anyhow::anyhow!("PNG encoding failed"))?;
        std::fs::write(path, png.to_vec())?;
        Ok(())
    }

    fn widgets(&self) -> &Widgets {
        self.ivars().widgets.get().expect("UI installed")
    }

    fn target(&self) -> &AnyObject {
        self.as_ref()
    }

    /// Applies a change, persists it, optionally restarts the route, and
    /// refreshes the panel.
    fn update(&self, f: impl FnOnce(&mut State), restart: bool) {
        {
            let mut s = self.ivars().state.borrow_mut();
            f(&mut s);
            if restart {
                s.apply();
            }
            s.save();
        }
        self.sync();
        self.refresh_icon();
    }

    fn refresh_icon(&self) {
        let running = self.ivars().state.borrow().running();
        if self.ivars().shown_running.replace(Some(running)) == Some(running) {
            return;
        }
        let Some(button) = self.ivars().status_item.get().and_then(|i| i.button(self.mtm())) else {
            return;
        };
        let symbol = if running { ns_string!("waveform") } else { ns_string!("waveform.slash") };
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            symbol,
            Some(ns_string!("Frame Audio")),
        );
        button.setImage(image.as_deref());
    }

    fn update_meters(&self) {
        let s = self.ivars().state.borrow();
        let w = self.widgets();
        let (prev_in, prev_out) = self.ivars().meter_levels.get();
        // Peak hold with a gentle fall-off so the meters stay readable.
        let fall = 0.03;
        let level_in = meter_position(s.shared.input_peak.take()).max(prev_in - fall);
        let level_out = meter_position(s.shared.output_peak.take()).max(prev_out - fall);
        self.ivars().meter_levels.set((level_in, level_out));
        w.meter_in.setDoubleValue(level_in);
        w.meter_out.setDoubleValue(level_out);

        let gr = s.shared.limiter_reduction_db.load();
        let info = if s.config.limiter_enabled && gr < -0.1 {
            format!("Ceiling {:.1} dBFS · reducing {gr:.1} dB", s.config.limiter_ceiling_db)
        } else {
            format!("Ceiling {:.1} dBFS", s.config.limiter_ceiling_db)
        };
        w.limiter_info.setStringValue(&NSString::from_str(&info));
    }

    /// Writes the current state into every control.
    fn sync(&self) {
        let s = self.ivars().state.borrow();
        let w = self.widgets();
        let on_off = |b: bool| if b { NSControlStateValueOn } else { NSControlStateValueOff };

        w.monitoring.setState(on_off(s.config.enabled));
        w.limiter.setState(on_off(s.config.limiter_enabled));
        w.status.setStringValue(&NSString::from_str(&s.status));
        w.volume.setDoubleValue(s.config.volume_db as f64);
        w.volume_value.setStringValue(&NSString::from_str(&volume_text(s.config.volume_db)));

        let fill = |popup: &NSPopUpButton, items: Vec<(isize, String)>, selected: Option<isize>| {
            popup.removeAllItems();
            let Some(menu) = popup.menu() else { return };
            // Added through the menu: NSPopUpButton's own addItemWithTitle
            // replaces items with the same title (two devices can share a name).
            let add = |title: &NSString, tag: isize| {
                let item = unsafe { menu.addItemWithTitle_action_keyEquivalent(title, None, ns_string!("")) };
                item.setTag(tag);
            };
            if selected.is_none() {
                add(ns_string!("Choose…"), -1);
            }
            popup.setEnabled(!items.is_empty());
            for (tag, title) in items {
                add(&NSString::from_str(&title), tag);
            }
            popup.selectItemWithTag(selected.unwrap_or(-1));
        };

        let selected_device = |id: Option<&str>| {
            id.and_then(|id| s.devices.iter().position(|d| d.id == id)).map(|i| i as isize)
        };
        let inputs = s
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.input_channels > 0)
            .map(|(i, d)| (i as isize, format!("{} ({} ch)", d.name, d.input_channels)))
            .collect();
        fill(&w.input, inputs, selected_device(s.config.input_device.as_deref()));

        let outputs = s
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.output_channels > 0)
            .map(|(i, d)| (i as isize, d.name.clone()))
            .collect();
        fill(&w.output, outputs, selected_device(s.config.output_device.as_deref()));

        let channels = s
            .channel_options
            .iter()
            .enumerate()
            .map(|(i, opt)| {
                let kind = if opt.len() == 1 { "mono" } else { "stereo" };
                (i as isize, format!("{} ({kind})", devices::channel_label(opt)))
            })
            .collect();
        let selected = s
            .channel_options
            .iter()
            .position(|o| *o == s.config.input_channels)
            .map(|i| i as isize);
        fill(&w.channels, channels, selected);
    }

    fn popup(&self, frame: NSRect, action: Sel) -> Retained<NSPopUpButton> {
        let p = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(self.mtm()), frame, false);
        unsafe {
            p.setTarget(Some(self.target()));
            p.setAction(Some(action));
        }
        p
    }

    fn switch(&self, frame: NSRect, action: Sel) -> Retained<NSSwitch> {
        let s = NSSwitch::initWithFrame(NSSwitch::alloc(self.mtm()), frame);
        s.setControlSize(NSControlSize::Small);
        unsafe {
            s.setTarget(Some(self.target()));
            s.setAction(Some(action));
        }
        s
    }

    fn meter(&self, frame: NSRect) -> Retained<NSLevelIndicator> {
        let m = NSLevelIndicator::initWithFrame(NSLevelIndicator::alloc(self.mtm()), frame);
        m.setLevelIndicatorStyle(NSLevelIndicatorStyle::ContinuousCapacity);
        m.setMinValue(0.0);
        m.setMaxValue(1.0);
        m.setWarningValue(meter_position(crate::audio::dsp::db_to_gain(-6.0)));
        m.setCriticalValue(meter_position(crate::audio::dsp::db_to_gain(-1.0)));
        m
    }

    /// Builds the panel. Coordinates are top-down (see `FlippedView`).
    fn build_panel(&self) -> (Retained<NSView>, Widgets) {
        let mtm = self.mtm();
        let inner = WIDTH - 2.0 * PAD;
        let mut y = PAD;
        let content: Retained<FlippedView> =
            unsafe { msg_send![FlippedView::alloc(mtm), initWithFrame: rect(0.0, 0.0, WIDTH, 0.0)] };
        let add = |v: &NSView| content.addSubview(v);

        // Header: title + monitoring switch.
        let title = label("Frame Audio", mtm);
        title.setFont(Some(&NSFont::boldSystemFontOfSize(14.0)));
        title.setFrame(rect(PAD, y + 2.0, 200.0, 20.0));
        add(&title);
        let monitoring = self.switch(rect(WIDTH - PAD - 40.0, y, 40.0, 24.0), sel!(monitoringChanged:));
        add(&monitoring);
        y += 26.0;

        let status = label("", mtm);
        secondary(&status, 11.0);
        status.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        status.setMaximumNumberOfLines(2);
        status.setFrame(rect(PAD, y, inner, 30.0));
        add(&status);
        y += 36.0;

        // Routing.
        let row = |text: &str, action: Sel, y: &mut f64| {
            let l = label(text, mtm);
            l.setFrame(rect(PAD, *y + 5.0, LABEL_W, 18.0));
            add(&l);
            let p = self.popup(rect(PAD + LABEL_W, *y, inner - LABEL_W, 26.0), action);
            add(&p);
            *y += 32.0;
            p
        };
        let input = row("Input", sel!(inputChanged:), &mut y);
        let channels = row("Channels", sel!(channelsChanged:), &mut y);
        let output = row("Output", sel!(outputChanged:), &mut y);
        y += 8.0;

        // Volume.
        let vol_label = label("Volume", mtm);
        vol_label.setFrame(rect(PAD, y, 100.0, 18.0));
        add(&vol_label);
        let volume_value = label("", mtm);
        volume_value.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(12.0, unsafe {
            NSFontWeightRegular
        })));
        volume_value.setAlignment(NSTextAlignment::Right);
        volume_value.setFrame(rect(WIDTH - PAD - 100.0, y, 100.0, 18.0));
        add(&volume_value);
        y += 20.0;
        let volume = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                0.0,
                MIN_DB as f64,
                MAX_DB,
                Some(self.target()),
                Some(sel!(volumeChanged:)),
                mtm,
            )
        };
        volume.setContinuous(true);
        volume.setFrame(rect(PAD, y, inner, 24.0));
        add(&volume);
        y += 32.0;

        // Meters.
        let meter_row = |text: &str, y: &mut f64| {
            let l = label(text, mtm);
            secondary(&l, 11.0);
            l.setFrame(rect(PAD, *y, 30.0, 14.0));
            add(&l);
            let m = self.meter(rect(PAD + 30.0, *y + 1.0, inner - 30.0, 12.0));
            add(&m);
            *y += 18.0;
            m
        };
        let meter_in = meter_row("In", &mut y);
        let meter_out = meter_row("Out", &mut y);
        y += 10.0;

        // Limiter.
        let lim_label = label("Limiter", mtm);
        lim_label.setFrame(rect(PAD, y, 100.0, 18.0));
        add(&lim_label);
        let limiter = self.switch(rect(WIDTH - PAD - 40.0, y + 2.0, 40.0, 24.0), sel!(limiterChanged:));
        add(&limiter);
        let limiter_info = label("", mtm);
        secondary(&limiter_info, 11.0);
        limiter_info.setFrame(rect(PAD, y + 18.0, inner - 50.0, 14.0));
        add(&limiter_info);
        y += 44.0;

        let quit = unsafe {
            NSButton::buttonWithTitle_target_action(ns_string!("Quit"), Some(self.target()), Some(sel!(quit:)), mtm)
        };
        quit.setControlSize(NSControlSize::Small);
        quit.setFrame(rect(WIDTH - PAD - 60.0, y, 60.0, 24.0));
        add(&quit);
        y += 24.0 + PAD;

        content.setFrame(rect(0.0, 0.0, WIDTH, y));
        let popover = NSPopover::new(mtm);
        let widgets = Widgets {
            popover,
            monitoring,
            status,
            input,
            channels,
            output,
            volume,
            volume_value,
            meter_in,
            meter_out,
            limiter,
            limiter_info,
        };
        (content.into_super(), widgets)
    }

    fn install(&self) {
        let mtm = self.mtm();
        let (content, widgets) = self.build_panel();
        let vc = NSViewController::new(mtm);
        vc.setView(&content);
        widgets.popover.setContentViewController(Some(&vc));
        widgets.popover.setContentSize(content.frame().size);
        widgets.popover.setBehavior(NSPopoverBehavior::Transient);
        widgets.popover.setDelegate(Some(ProtocolObject::from_ref(self)));
        let _ = self.ivars().widgets.set(widgets);

        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            unsafe {
                button.setTarget(Some(self.target()));
                button.setAction(Some(sel!(togglePopover:)));
            }
        }
        let _ = self.ivars().status_item.set(item);
        self.refresh_icon();

        unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                TICK_SECONDS,
                self.target(),
                sel!(tick:),
                None,
                true,
            );
        }
    }
}

pub fn run() -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().ok_or_else(|| anyhow::anyhow!("must run on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let mut state = State::new(Config::load());
    state.apply();

    let controller = Controller::new(mtm, state);
    controller.install();
    app.run();
    drop(controller);
    Ok(())
}
