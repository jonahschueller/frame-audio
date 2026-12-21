//! Native menu bar UI (NSStatusItem + NSMenu). The app runs with the
//! "accessory" activation policy, so it has no Dock icon.

use std::cell::{OnceCell, RefCell};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSControlStateValueOff, NSControlStateValueOn,
    NSImage, NSMenu, NSMenuDelegate, NSMenuItem, NSSlider, NSStatusBar, NSStatusItem, NSView,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, ns_string};

use crate::audio::devices::{self, DeviceInfo};
use crate::audio::dsp::MIN_DB;
use crate::audio::{Engine, RouteSpec, Shared};
use crate::config::Config;

const MAX_DB: f64 = 6.0;

struct State {
    host: cpal::Host,
    config: Config,
    shared: Arc<Shared>,
    engine: Option<Engine>,
    status: String,
    /// Snapshots taken when the menu was built; menu item tags index into them.
    devices: Vec<DeviceInfo>,
    channel_options: Vec<Vec<u16>>,
}

impl State {
    fn device_name(&self, id: Option<&str>) -> Option<String> {
        let id = id?;
        Some(
            self.devices
                .iter()
                .find(|d| d.id == id)
                .map_or_else(|| "(disconnected)".to_owned(), |d| d.name.clone()),
        )
    }

    fn input_device(&self) -> Option<&DeviceInfo> {
        let id = self.config.input_device.as_deref()?;
        self.devices.iter().find(|d| d.id == id)
    }

    /// Stops the current route and starts a new one if monitoring is on.
    fn apply(&mut self) {
        self.engine = None;
        let _ = self.shared.take_stream_error();
        let c = &self.config;
        if !c.enabled {
            self.status = "Monitoring off".into();
            return;
        }
        let (Some(input), Some(output)) = (c.input_device.clone(), c.output_device.clone()) else {
            self.status = "Choose an input and output".into();
            return;
        };
        let spec = RouteSpec {
            input_device: input,
            output_device: output,
            input_channels: c.input_channels.clone(),
        };
        match Engine::start(&self.host, &spec, self.shared.clone()) {
            Ok(engine) => {
                let buffer = engine.buffer_frames.map_or(String::new(), |b| format!(", {b} frames"));
                self.status = format!("Running · {} Hz{buffer}", engine.sample_rate);
                self.engine = Some(engine);
            }
            Err(e) => self.status = format!("Error: {e:#}"),
        }
    }

    fn save(&self) {
        if let Err(e) = self.config.save() {
            eprintln!("failed to save config: {e:#}");
        }
    }
}

struct Ivars {
    state: RefCell<State>,
    status_item: OnceCell<Retained<NSStatusItem>>,
    volume_label: RefCell<Option<Retained<NSMenuItem>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioMenuController"]
    #[ivars = Ivars]
    struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSMenuDelegate for Controller {
        /// Rebuilt on every open, so device hot-plugging shows up.
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            self.rebuild(menu);
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            // Persist slider changes once the menu closes rather than on every tick.
            self.ivars().state.borrow().save();
        }
    }

    impl Controller {
        #[unsafe(method(toggleEnabled:))]
        fn toggle_enabled(&self, _sender: &NSMenuItem) {
            self.update(|s| s.config.enabled = !s.config.enabled, true);
        }

        #[unsafe(method(selectInput:))]
        fn select_input(&self, sender: &NSMenuItem) {
            self.update(
                |s| {
                    let Some(dev) = s.devices.get(sender.tag() as usize) else { return };
                    s.config.input_device = Some(dev.id.clone());
                    let max = dev.input_channels;
                    if s.config.input_channels.iter().any(|&c| c >= max) {
                        s.config.input_channels = devices::channel_options(max)
                            .into_iter()
                            .next()
                            .unwrap_or_default();
                    }
                },
                true,
            );
        }

        #[unsafe(method(selectChannels:))]
        fn select_channels(&self, sender: &NSMenuItem) {
            self.update(
                |s| {
                    if let Some(opt) = s.channel_options.get(sender.tag() as usize) {
                        s.config.input_channels = opt.clone();
                    }
                },
                true,
            );
        }

        #[unsafe(method(selectOutput:))]
        fn select_output(&self, sender: &NSMenuItem) {
            self.update(
                |s| {
                    if let Some(dev) = s.devices.get(sender.tag() as usize) {
                        s.config.output_device = Some(dev.id.clone());
                    }
                },
                true,
            );
        }

        #[unsafe(method(toggleLimiter:))]
        fn toggle_limiter(&self, _sender: &NSMenuItem) {
            self.update(
                |s| {
                    s.config.limiter_enabled = !s.config.limiter_enabled;
                    s.shared.limiter_enabled.store(s.config.limiter_enabled, std::sync::atomic::Ordering::Relaxed);
                },
                false,
            );
        }

        #[unsafe(method(volumeChanged:))]
        fn volume_changed(&self, sender: &NSSlider) {
            let db = sender.doubleValue() as f32;
            let db = if db <= MIN_DB + 0.5 { MIN_DB } else { (db * 2.0).round() / 2.0 };
            {
                let mut s = self.ivars().state.borrow_mut();
                s.config.volume_db = db;
                s.shared.volume_db.store(db);
            }
            if let Some(label) = self.ivars().volume_label.borrow().as_ref() {
                label.setTitle(&NSString::from_str(&volume_title(db)));
            }
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: &NSMenuItem) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }
);

fn volume_title(db: f32) -> String {
    if db <= MIN_DB {
        "Volume: muted".into()
    } else {
        format!("Volume: {db:+.1} dB")
    }
}

impl Controller {
    fn new(mtm: MainThreadMarker, state: State) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            state: RefCell::new(state),
            status_item: OnceCell::new(),
            volume_label: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn target(&self) -> &AnyObject {
        self.as_ref()
    }

    /// Applies a change, persists it, optionally restarts the route, and
    /// refreshes the menu bar icon.
    fn update(&self, f: impl FnOnce(&mut State), restart: bool) {
        let mut s = self.ivars().state.borrow_mut();
        f(&mut s);
        if restart {
            s.apply();
        }
        s.save();
        let running = s.engine.is_some();
        drop(s);
        self.refresh_icon(running);
    }

    fn refresh_icon(&self, running: bool) {
        let Some(item) = self.ivars().status_item.get() else { return };
        let Some(button) = item.button(self.mtm()) else { return };
        let symbol = if running { ns_string!("waveform") } else { ns_string!("waveform.slash") };
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            symbol,
            Some(ns_string!("Frame Audio")),
        );
        button.setImage(image.as_deref());
    }

    fn install(&self) {
        let mtm = self.mtm();
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let menu = NSMenu::new(mtm);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        item.setMenu(Some(&menu));
        let _ = self.ivars().status_item.set(item);
        let running = self.ivars().state.borrow().engine.is_some();
        self.refresh_icon(running);
    }

    fn item(&self, title: &str, action: Option<Sel>) -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.mtm()),
                &NSString::from_str(title),
                action,
                ns_string!(""),
            )
        };
        if action.is_some() {
            unsafe { item.setTarget(Some(self.target())) };
        }
        item
    }

    fn checked(&self, title: &str, action: Sel, on: bool, tag: isize) -> Retained<NSMenuItem> {
        let item = self.item(title, Some(action));
        item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        item.setTag(tag);
        item
    }

    fn submenu(&self, title: &str, items: &[Retained<NSMenuItem>]) -> Retained<NSMenuItem> {
        let parent = self.item(title, None);
        let menu = NSMenu::new(self.mtm());
        if items.is_empty() {
            let none = self.item("None available", None);
            none.setEnabled(false);
            menu.addItem(&none);
        }
        for i in items {
            menu.addItem(i);
        }
        parent.setSubmenu(Some(&menu));
        parent
    }

    fn rebuild(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        menu.removeAllItems();

        let mut s = self.ivars().state.borrow_mut();
        s.devices = devices::list(&s.host);
        if let Some(err) = s.shared.take_stream_error() {
            s.status = format!("Stream error: {err}");
        }
        s.channel_options = devices::channel_options(s.input_device().map_or(0, |d| d.input_channels));

        let status = self.item(&s.status, None);
        status.setEnabled(false);
        menu.addItem(&status);
        menu.addItem(&self.checked("Monitoring", sel!(toggleEnabled:), s.config.enabled, 0));
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        // Input device.
        let inputs: Vec<_> = s
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.input_channels > 0)
            .map(|(i, d)| {
                let title = format!("{} ({} ch)", d.name, d.input_channels);
                let on = s.config.input_device.as_deref() == Some(d.id.as_str());
                self.checked(&title, sel!(selectInput:), on, i as isize)
            })
            .collect();
        let input_name = s.device_name(s.config.input_device.as_deref()).unwrap_or("none".into());
        menu.addItem(&self.submenu(&format!("Input: {input_name}"), &inputs));

        // Input channels.
        let channels: Vec<_> = s
            .channel_options
            .iter()
            .enumerate()
            .map(|(i, opt)| {
                let kind = if opt.len() == 1 { "mono" } else { "stereo" };
                let title = format!("{} ({kind})", devices::channel_label(opt));
                self.checked(&title, sel!(selectChannels:), *opt == s.config.input_channels, i as isize)
            })
            .collect();
        let ch_title = format!("Channels: {}", devices::channel_label(&s.config.input_channels));
        menu.addItem(&self.submenu(&ch_title, &channels));

        // Output device.
        let outputs: Vec<_> = s
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.output_channels > 0)
            .map(|(i, d)| {
                let on = s.config.output_device.as_deref() == Some(d.id.as_str());
                self.checked(&d.name, sel!(selectOutput:), on, i as isize)
            })
            .collect();
        let output_name = s.device_name(s.config.output_device.as_deref()).unwrap_or("none".into());
        menu.addItem(&self.submenu(&format!("Output: {output_name}"), &outputs));
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        // Volume slider.
        let label = self.item(&volume_title(s.config.volume_db), None);
        label.setEnabled(false);
        menu.addItem(&label);
        let slider = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                s.config.volume_db as f64,
                MIN_DB as f64,
                MAX_DB,
                Some(self.target()),
                Some(sel!(volumeChanged:)),
                mtm,
            )
        };
        slider.setContinuous(true);
        slider.setFrame(NSRect::new(NSPoint::new(20.0, 3.0), NSSize::new(200.0, 24.0)));
        let container = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(240.0, 30.0)),
        );
        container.addSubview(&slider);
        let slider_item = self.item("", None);
        slider_item.setView(Some(&container));
        menu.addItem(&slider_item);
        *self.ivars().volume_label.borrow_mut() = Some(label);

        let limiter_title = format!("Limiter ({:.1} dBFS ceiling)", s.config.limiter_ceiling_db);
        menu.addItem(&self.checked(&limiter_title, sel!(toggleLimiter:), s.config.limiter_enabled, 0));
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let quit = self.item("Quit Frame Audio", Some(sel!(quit:)));
        quit.setKeyEquivalent(ns_string!("q"));
        menu.addItem(&quit);
    }
}

pub fn run() -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().ok_or_else(|| anyhow::anyhow!("must run on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let config = Config::load();
    let host = cpal::default_host();
    let shared = Shared::new(config.volume_db, config.limiter_enabled, config.limiter_ceiling_db);
    let mut state = State {
        devices: devices::list(&host),
        host,
        config,
        shared,
        engine: None,
        status: String::new(),
        channel_options: Vec::new(),
    };
    state.apply();

    let controller = Controller::new(mtm, state);
    controller.install();
    app.run();
    drop(controller);
    Ok(())
}
