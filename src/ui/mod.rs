//! Menu bar UI: an NSStatusItem that opens a transient NSPopover holding the
//! custom-drawn [`panel::PanelView`]. The app runs with the "accessory"
//! activation policy, so it has no Dock icon.

mod panel;
mod theme;

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSBitmapImageFileType, NSControlStateValueOff,
    NSControlStateValueOn, NSImage, NSMenu, NSMenuItem, NSPopover, NSPopoverBehavior,
    NSPopoverDelegate, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSViewController,
};
use objc2_foundation::{
    NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRectEdge,
    NSString, NSTimer, ns_string,
};

use crate::config::Config;
use crate::state::State;
use panel::{Event, Model, PanelView};

const TICK_SECONDS: f64 = 1.0 / 30.0;

struct Ivars {
    state: RefCell<State>,
    status_item: OnceCell<Retained<NSStatusItem>>,
    popover: OnceCell<Retained<NSPopover>>,
    panel: OnceCell<Retained<PanelView>>,
    shown_running: Cell<Option<bool>>,
    /// Development aids: `FRAME_AUDIO_SHOW_PANEL=1` opens the panel on
    /// launch; `FRAME_AUDIO_SNAPSHOT=<file.png>` renders it to a PNG and
    /// quits (`FRAME_AUDIO_DEMO=1` adds sample meter levels).
    show_on_launch: Cell<bool>,
    snapshot: RefCell<Option<PathBuf>>,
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
            // Volume changes are saved here rather than on every drag step.
            self.ivars().state.borrow().save();
        }
    }

    impl Controller {
        #[unsafe(method(togglePopover:))]
        fn toggle_popover(&self, _sender: Option<&AnyObject>) {
            let popover = self.popover();
            if popover.isShown() {
                popover.close();
                return;
            }
            let Some(button) = self.ivars().status_item.get().and_then(|i| i.button(self.mtm()))
            else {
                return;
            };
            self.ivars().state.borrow_mut().refresh_devices();
            self.sync();
            NSApplication::sharedApplication(self.mtm()).activate();
            popover.showRelativeToRect_ofView_preferredEdge(button.bounds(), &button, NSRectEdge::MinY);
        }

        #[unsafe(method(selectInput:))]
        fn select_input(&self, sender: &NSMenuItem) {
            let tag = sender.tag() as usize;
            self.update(|s| s.select_input(tag), true);
        }

        #[unsafe(method(selectOutput:))]
        fn select_output(&self, sender: &NSMenuItem) {
            let tag = sender.tag() as usize;
            self.update(|s| s.select_output(tag), true);
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &NSTimer) {
            self.on_tick();
        }
    }
);

impl Controller {
    fn new(mtm: MainThreadMarker, state: State) -> Retained<Self> {
        let snapshot: Option<PathBuf> = std::env::var_os("FRAME_AUDIO_SNAPSHOT").map(Into::into);
        let this = Self::alloc(mtm).set_ivars(Ivars {
            state: RefCell::new(state),
            status_item: OnceCell::new(),
            popover: OnceCell::new(),
            panel: OnceCell::new(),
            shown_running: Cell::new(None),
            show_on_launch: Cell::new(
                snapshot.is_some() || std::env::var_os("FRAME_AUDIO_SHOW_PANEL").is_some(),
            ),
            snapshot: RefCell::new(snapshot),
            ticks: Cell::new(0),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn popover(&self) -> &NSPopover {
        self.ivars().popover.get().expect("UI installed")
    }

    fn panel(&self) -> &PanelView {
        self.ivars().panel.get().expect("UI installed")
    }

    fn target(&self) -> &AnyObject {
        self.as_ref()
    }

    fn handle(&self, event: Event) {
        match event {
            Event::TogglePower => self.update(|s| s.config.enabled = !s.config.enabled, true),
            Event::SelectChannels(i) => self.update(|s| s.select_channels(i), true),
            Event::ToggleLimiter => {
                self.update(|s| { let on = !s.config.limiter_enabled; s.set_limiter(on) }, false)
            }
            Event::Volume(db) => {
                self.ivars().state.borrow_mut().set_volume_db(db);
                self.panel().set_volume(db);
            }
            Event::PickInput(anchor) => self.pick_device(anchor, true),
            Event::PickOutput(anchor) => self.pick_device(anchor, false),
            Event::Quit => {
                self.ivars().state.borrow().save();
                NSApplication::sharedApplication(self.mtm()).terminate(None);
            }
        }
    }

    /// Pops up a device menu below `anchor` (panel coordinates).
    fn pick_device(&self, anchor: NSRect, input: bool) {
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        {
            let s = self.ivars().state.borrow();
            let selected = if input { &s.config.input_device } else { &s.config.output_device };
            for (i, d) in s.devices.iter().enumerate() {
                let channels = if input { d.input_channels } else { d.output_channels };
                if channels == 0 {
                    continue;
                }
                let action = if input { sel!(selectInput:) } else { sel!(selectOutput:) };
                let title = if input { format!("{}  ·  {channels} ch", d.name) } else { d.name.clone() };
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(&title),
                        Some(action),
                        ns_string!(""),
                    )
                };
                unsafe { item.setTarget(Some(self.target())) };
                item.setTag(i as isize);
                let on = selected.as_deref() == Some(d.id.as_str());
                item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
                menu.addItem(&item);
            }
        }
        let at = NSPoint::new(anchor.origin.x + 4.0, anchor.origin.y + anchor.size.height + 2.0);
        menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(self.panel()));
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

    /// Pushes the current state into the panel.
    fn sync(&self) {
        let model = {
            let s = self.ivars().state.borrow();
            let name = |id: &Option<String>| {
                id.as_deref().map(|id| {
                    s.devices
                        .iter()
                        .find(|d| d.id == id)
                        .map_or_else(|| "Disconnected device".to_owned(), |d| d.name.clone())
                })
            };
            let output = s
                .config
                .output_device
                .as_deref()
                .and_then(|id| s.devices.iter().find(|d| d.id == id));
            Model {
                enabled: s.config.enabled,
                status: s.status_kind(),
                status_text: s.status.clone(),
                input_name: name(&s.config.input_device),
                input_channels: s.input_device().map_or(0, |d| d.input_channels),
                channel_options: s.channel_options.clone(),
                selected_option: s.channel_options.iter().position(|o| *o == s.config.input_channels),
                output_name: name(&s.config.output_device),
                output_channels: output.map_or(0, |d| d.output_channels),
                volume_db: s.config.volume_db,
                limiter: s.config.limiter_enabled,
                ceiling_db: s.config.limiter_ceiling_db,
            }
        };
        let panel = self.panel();
        panel.set_model(model);
        self.popover().setContentSize(panel.frame().size);
    }

    fn on_tick(&self) {
        let ticks = self.ivars().ticks.get() + 1;
        self.ivars().ticks.set(ticks);
        if self.ivars().show_on_launch.replace(false) {
            let _: () = unsafe { msg_send![self, togglePopover: None::<&AnyObject>] };
        }

        let changed = self.ivars().state.borrow_mut().recover();
        let shown = self.popover().isShown();
        if changed && shown {
            self.sync();
        }
        self.refresh_icon();
        if shown {
            let (input, out, gr) = {
                let s = self.ivars().state.borrow();
                let sh = &s.shared;
                (
                    sh.input_peak.take(),
                    [sh.output_peaks[0].take(), sh.output_peaks[1].take()],
                    sh.limiter_reduction_db.load(),
                )
            };
            self.panel().push_levels(input, out, gr);
        }

        if ticks == 15
            && let Some(path) = self.ivars().snapshot.borrow_mut().take()
        {
            if let Err(e) = self.write_snapshot(&path) {
                eprintln!("snapshot failed: {e:#}");
            }
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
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

    fn write_snapshot(&self, path: &Path) -> anyhow::Result<()> {
        let panel = self.panel();
        if std::env::var_os("FRAME_AUDIO_DEMO").is_some() {
            panel.demo();
        }
        panel.set_opaque_background(true);
        let bounds = panel.bounds();
        let rep = panel
            .bitmapImageRepForCachingDisplayInRect(bounds)
            .ok_or_else(|| anyhow::anyhow!("cannot allocate bitmap"))?;
        panel.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }
        .ok_or_else(|| anyhow::anyhow!("PNG encoding failed"))?;
        std::fs::write(path, png.to_vec())?;
        Ok(())
    }

    fn install(this: &Retained<Self>) {
        let mtm = this.mtm();
        let panel = PanelView::new(mtm);
        let weak = Weak::from_retained(this);
        panel.set_handler(move |event| {
            if let Some(c) = weak.load() {
                c.handle(event);
            }
        });

        let vc = NSViewController::new(mtm);
        vc.setView(&panel);
        let popover = NSPopover::new(mtm);
        popover.setContentViewController(Some(&vc));
        popover.setBehavior(NSPopoverBehavior::Transient);
        if let Some(appearance) = NSApplication::sharedApplication(mtm).appearance() {
            popover.setAppearance(Some(&appearance));
        }
        popover.setDelegate(Some(ProtocolObject::from_ref(&**this)));
        let _ = this.ivars().popover.set(popover);
        let _ = this.ivars().panel.set(panel);
        this.sync();

        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            unsafe {
                button.setTarget(Some(this.target()));
                button.setAction(Some(sel!(togglePopover:)));
            }
        }
        let _ = this.ivars().status_item.set(item);
        this.refresh_icon();

        unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                TICK_SECONDS,
                this.target(),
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
    // Development aid: force an appearance with FRAME_AUDIO_APPEARANCE=light|dark.
    if let Ok(mode) = std::env::var("FRAME_AUDIO_APPEARANCE") {
        let name = unsafe { if mode == "light" { NSAppearanceNameAqua } else { NSAppearanceNameDarkAqua } };
        app.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    }

    let mut state = State::new(Config::load());
    state.apply();

    let controller = Controller::new(mtm, state);
    Controller::install(&controller);
    app.run();
    drop(controller);
    Ok(())
}
