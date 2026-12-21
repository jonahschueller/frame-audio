//! Menu bar UI: an NSStatusItem that opens a borderless, translucent panel
//! window holding the custom-drawn [`panel::PanelView`]. The panel closes on
//! any click outside it or on Escape. The app runs with the "accessory"
//! activation policy, so it has no Dock icon.

mod panel;
mod theme;

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSBackingStoreType,
    NSBitmapImageFileType, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEvent,
    NSEventMask, NSGlassEffectView, NSImage, NSMenu, NSMenuItem, NSPanel, NSScreen, NSStatusBar, NSStatusItem,
    NSStatusWindowLevel, NSVariableStatusItemLength, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSAppearanceCustomization, NSView,
};
use objc2_foundation::{NSArray, NSDictionary, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSTimer, ns_string};

use crate::config::Config;
use crate::state::State;
use panel::{Event, Model, PanelView};

/// How long after an automatic dismissal a status item click is treated as
/// part of that same click.
const DISMISS_GRACE: Duration = Duration::from_millis(400);

const TICK_SECONDS: f64 = 1.0 / 30.0;
const CORNER_RADIUS: f64 = 24.0;
/// Gap between the menu bar and the panel.
const GAP: f64 = 6.0;
const KEY_ESCAPE: u16 = 53;
/// Transparent margin around the glass inside the window, so the glass's
/// own shadow and rim are not clipped by the (rectangular) window bounds.
const MARGIN: f64 = 32.0;

/// Window frame for a panel of `size` whose visible top-left is at (x, top).
fn window_frame(x: f64, top: f64, size: NSSize) -> NSRect {
    NSRect::new(
        NSPoint::new(x - MARGIN, top - size.height - MARGIN),
        NSSize::new(size.width + 2.0 * MARGIN, size.height + 2.0 * MARGIN),
    )
}

define_class!(
    /// Borderless panel that can become key (for Escape and an active
    /// Liquid Glass look).
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioPanelWindow"]
    struct PanelWindow;

    impl PanelWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

struct Ivars {
    state: RefCell<State>,
    status_item: OnceCell<Retained<NSStatusItem>>,
    window: OnceCell<Retained<PanelWindow>>,
    /// Liquid Glass backdrop (macOS 26+), or the older material as fallback.
    glass: OnceCell<Retained<NSGlassEffectView>>,
    material: OnceCell<Retained<NSVisualEffectView>>,
    panel: OnceCell<Retained<PanelView>>,
    /// Event monitors installed while the panel is open.
    monitors: RefCell<Vec<Retained<AnyObject>>>,
    shown_running: Cell<Option<bool>>,
    /// Whether the app has been active since the panel opened; once it
    /// resigns (Cmd-Tab, Mission Control, ...) the panel closes.
    was_active: Cell<bool>,
    /// When the panel last closed by itself (outside click, app resigned).
    /// The menu bar is outside the app, so a click on the status item first
    /// dismisses the panel through the global monitor and only then reaches
    /// `togglePanel:`, which must not reopen it.
    dismissed_at: Cell<Option<Instant>>,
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

    impl Controller {
        #[unsafe(method(togglePanel:))]
        fn toggle_panel(&self, _sender: Option<&AnyObject>) {
            let just_dismissed = self
                .ivars()
                .dismissed_at
                .take()
                .is_some_and(|t| t.elapsed() < DISMISS_GRACE);
            if self.is_open() {
                self.close();
            } else if !just_dismissed {
                self.open();
            }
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
            window: OnceCell::new(),
            glass: OnceCell::new(),
            material: OnceCell::new(),
            panel: OnceCell::new(),
            monitors: RefCell::new(Vec::new()),
            shown_running: Cell::new(None),
            was_active: Cell::new(false),
            dismissed_at: Cell::new(None),
            show_on_launch: Cell::new(
                snapshot.is_some() || std::env::var_os("FRAME_AUDIO_SHOW_PANEL").is_some(),
            ),
            snapshot: RefCell::new(snapshot),
            ticks: Cell::new(0),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn window(&self) -> &PanelWindow {
        self.ivars().window.get().expect("UI installed")
    }

    fn panel(&self) -> &PanelView {
        self.ivars().panel.get().expect("UI installed")
    }

    fn target(&self) -> &AnyObject {
        self.as_ref()
    }

    fn is_open(&self) -> bool {
        self.window().isVisible()
    }

    fn open(&self) {
        self.ivars().state.borrow_mut().refresh_devices();
        self.sync();
        self.apply_material();
        self.position();
        let window = self.window();
        // Activate, like system menu bar extras: an inactive window renders
        // the glass in its flat "inactive" look and flips between the two.
        NSApplication::sharedApplication(self.mtm()).activate();
        window.makeKeyAndOrderFront(None);
        self.ivars().was_active.set(false);
        self.install_monitors();
    }

    /// Closes the panel on the user's behalf (not via the status item).
    fn dismiss(&self) {
        if self.is_open() {
            self.ivars().dismissed_at.set(Some(Instant::now()));
            self.close();
        }
    }

    fn close(&self) {
        for monitor in self.ivars().monitors.borrow_mut().drain(..) {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        self.window().orderOut(None);
        // Volume changes are saved here rather than on every drag step.
        self.ivars().state.borrow().save();
    }

    /// Closes the panel on clicks in other apps (global monitor) and on
    /// Escape (local monitor).
    fn install_monitors(&self) {
        let weak = Weak::new(self);
        let outside = RcBlock::new(move |_event: NonNull<NSEvent>| {
            if let Some(c) = weak.load() {
                c.dismiss();
            }
        });
        let clicks = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        let global = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(clicks, &outside);

        let weak = Weak::new(self);
        let keys = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let key = unsafe { event.as_ref() }.keyCode();
            if key == KEY_ESCAPE
                && let Some(c) = weak.load()
            {
                c.close();
                return std::ptr::null_mut();
            }
            event.as_ptr()
        });
        let local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &keys) };

        let mut monitors = self.ivars().monitors.borrow_mut();
        monitors.extend(global);
        monitors.extend(local);
    }

    /// Liquid Glass adapts by itself (no tint: a tint skews its adaptation to
    /// the background). The fallback material uses the darker HUD material in
    /// dark mode, the popover material in light.
    fn apply_material(&self) {
        let app = NSApplication::sharedApplication(self.mtm());
        let candidates = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
        let dark = app
            .effectiveAppearance()
            .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&candidates))
            .is_some_and(|n| &*n == unsafe { NSAppearanceNameDarkAqua });
        if let Some(material) = self.ivars().material.get() {
            material.setMaterial(if dark { NSVisualEffectMaterial::HUDWindow } else { NSVisualEffectMaterial::Popover });
        }
    }

    /// Places the panel below the status item, kept on screen.
    fn position(&self) {
        let size = self.panel().preferred_size();
        let window = self.window();
        let anchor = self
            .ivars()
            .status_item
            .get()
            .and_then(|i| i.button(self.mtm()))
            .and_then(|b| b.window())
            .map(|w| w.frame());
        let screen = anchor
            .and_then(|_| self.ivars().status_item.get()?.button(self.mtm())?.window()?.screen())
            .or_else(|| NSScreen::mainScreen(self.mtm()));
        let Some(screen) = screen else { return };
        let visible = screen.visibleFrame();
        let (mid_x, top) = match anchor {
            Some(a) => (a.origin.x + a.size.width / 2.0, a.origin.y - GAP),
            None => (visible.origin.x + visible.size.width - size.width / 2.0 - 12.0, visible.origin.y + visible.size.height - GAP),
        };
        let min_x = visible.origin.x + 8.0;
        let max_x = visible.origin.x + visible.size.width - size.width - 8.0;
        let x = (mid_x - size.width / 2.0).clamp(min_x, max_x.max(min_x));
        window.setFrame_display(window_frame(x, top, size), true);
        self.layout_backdrop(size);
    }

    /// Sizes the glass (or fallback material) and the panel inside the window.
    fn layout_backdrop(&self, size: NSSize) {
        let inner = NSRect::new(NSPoint::new(MARGIN, MARGIN), size);
        let local = NSRect::new(NSPoint::new(0.0, 0.0), size);
        if let Some(glass) = self.ivars().glass.get() {
            glass.setFrame(inner);
        }
        if let Some(material) = self.ivars().material.get() {
            material.setFrame(inner);
        }
        self.panel().setFrame(local);
    }

    /// Keeps the window the size of the panel, anchored at its top edge.
    fn fit_window(&self) {
        let size = self.panel().preferred_size();
        let window = self.window();
        let frame = window.frame();
        if (frame.size.height - size.height - 2.0 * MARGIN).abs() < 0.5 {
            return;
        }
        let top = frame.origin.y + frame.size.height - MARGIN;
        window.setFrame_display(window_frame(frame.origin.x + MARGIN, top, size), true);
        self.layout_backdrop(size);
    }

    fn handle(&self, event: Event) {
        match event {
            Event::TogglePower => self.update(|s| s.config.enabled = !s.config.enabled, true),
            Event::SelectChannels(i) => self.update(|s| s.select_channels(i), true),
            Event::SetLimiter(on) => self.update(|s| s.set_limiter(on), false),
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
                detail: s.detail.clone(),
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
        self.panel().set_model(model);
        self.fit_window();
    }

    fn on_tick(&self) {
        let ticks = self.ivars().ticks.get() + 1;
        self.ivars().ticks.set(ticks);
        if self.ivars().show_on_launch.replace(false) {
            self.open();
        }

        let mut open = self.is_open();
        if open && self.ivars().snapshot.borrow().is_none() {
            let active = NSApplication::sharedApplication(self.mtm()).isActive();
            if active {
                self.ivars().was_active.set(true);
            } else if self.ivars().was_active.get() {
                self.dismiss();
                open = false;
            }
        }
        let changed = self.ivars().state.borrow_mut().recover();
        if changed && open {
            self.sync();
        }
        self.refresh_icon();
        if open {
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
            panel.set_model(panel.model());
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

        // Window: borderless, transparent, non-activating, above the menu bar.
        let window: Retained<PanelWindow> = unsafe {
            msg_send![
                PanelWindow::alloc(mtm),
                initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(panel::WIDTH, 100.0)),
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ]
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        // The glass draws its own shadow; a window shadow would follow the
        // rectangular window bounds.
        window.setHasShadow(false);
        window.setLevel(NSStatusWindowLevel);
        window.setHidesOnDeactivate(false);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Transient
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        if let Some(appearance) = NSApplication::sharedApplication(mtm).appearance() {
            window.setAppearance(Some(&appearance));
        }

        // Backdrop: Liquid Glass where available, a translucent material
        // with rounded corners otherwise. The panel view sits on top.
        let container = NSView::new(mtm);
        window.setContentView(Some(&container));
        let inner = NSRect::new(NSPoint::new(MARGIN, MARGIN), panel.preferred_size());
        if AnyClass::get(c"NSGlassEffectView").is_some() {
            let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), inner);
            glass.setCornerRadius(CORNER_RADIUS);
            glass.setContentView(Some(&panel));
            container.addSubview(&glass);
            let _ = this.ivars().glass.set(glass);
        } else {
            let material = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), inner);
            material.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            material.setState(NSVisualEffectState::Active);
            material.setWantsLayer(true);
            if let Some(layer) = material.layer() {
                layer.setCornerRadius(CORNER_RADIUS);
                layer.setMasksToBounds(true);
            }
            material.addSubview(&panel);
            container.addSubview(&material);
            let _ = this.ivars().material.set(material);
        }

        let _ = this.ivars().window.set(window);
        let _ = this.ivars().panel.set(panel);
        this.sync();

        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            unsafe {
                button.setTarget(Some(this.target()));
                button.setAction(Some(sel!(togglePanel:)));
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
