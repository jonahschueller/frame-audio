//! Connects the app state to the menu bar UI: the status item toggles the
//! panel, panel events change the state, and a 30 Hz timer drives meters
//! and route recovery.

use std::cell::{Cell, OnceCell, RefCell};
use std::time::{Duration, Instant};

use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem, NSScreen, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{
    NSObject, NSObjectProtocol, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer, ns_string,
};

use super::dev::{self, DevOptions, SNAPSHOT_AFTER_TICKS};
use super::dismiss::DismissMonitors;
use super::panel::{Event, Model, PanelView};
use super::settings::{LaunchModel, SettingsEvent, SettingsModel, SettingsWindow};
use super::window::PanelWindow;
use crate::launch_at_login::LaunchAtLogin;
use crate::state::State;

const TICK_SECONDS: f64 = 1.0 / 30.0;
/// How long after an automatic dismissal a status item click is treated as
/// part of that same click.
const DISMISS_GRACE: Duration = Duration::from_millis(400);

pub struct Ivars {
    state: RefCell<State>,
    status_item: OnceCell<Retained<NSStatusItem>>,
    window: OnceCell<PanelWindow>,
    /// Created when first opened.
    settings: OnceCell<SettingsWindow>,
    /// Installed while the panel is open.
    monitors: RefCell<Option<DismissMonitors>>,
    /// Whether the status icon currently shows a running route.
    icon_running: Cell<Option<bool>>,
    /// Whether the app has been active since the panel opened; once it
    /// resigns (Cmd-Tab, Mission Control, ...) the panel closes.
    was_active: Cell<bool>,
    /// When the panel last closed by itself. The menu bar is outside the
    /// app, so a click on the status item first dismisses the panel through
    /// the outside-click monitor and only then reaches `togglePanel:`, which
    /// must not reopen it.
    dismissed_at: Cell<Option<Instant>>,
    dev: DevOptions,
    ticks: Cell<u32>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioController"]
    #[ivars = Ivars]
    pub struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    impl Controller {
        #[unsafe(method(togglePanel:))]
        fn toggle_panel(&self, _sender: Option<&AnyObject>) {
            let just_dismissed = self.ivars().dismissed_at.take().is_some_and(|t| t.elapsed() < DISMISS_GRACE);
            if self.is_open() {
                self.close();
            } else if !just_dismissed {
                self.open();
            }
        }

        #[unsafe(method(selectInput:))]
        fn select_input(&self, sender: &NSMenuItem) {
            if let Some(id) = device_id(sender) {
                self.update(|s| s.select_input(&id), true);
            }
        }

        #[unsafe(method(selectOutput:))]
        fn select_output(&self, sender: &NSMenuItem) {
            if let Some(id) = device_id(sender) {
                self.update(|s| s.select_output(&id), true);
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &NSTimer) {
            self.on_tick();
        }
    }
);

impl Controller {
    /// Creates the controller with its status item, panel and timer.
    pub fn install(mtm: MainThreadMarker, state: State, dev: DevOptions) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            state: RefCell::new(state),
            status_item: OnceCell::new(),
            window: OnceCell::new(),
            settings: OnceCell::new(),
            monitors: RefCell::new(None),
            icon_running: Cell::new(None),
            was_active: Cell::new(false),
            dismissed_at: Cell::new(None),
            dev,
            ticks: Cell::new(0),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        Self::install_panel(&this);
        this.install_status_item();
        this.start_timer();
        this
    }

    fn install_panel(this: &Retained<Self>) {
        let panel = PanelView::new(this.mtm());
        let weak = Weak::from_retained(this);
        panel.set_handler(move |event| {
            if let Some(controller) = weak.load() {
                controller.handle(event);
            }
        });
        let _ = this.ivars().window.set(PanelWindow::new(this.mtm(), panel));
        this.sync();
    }

    fn install_status_item(&self) {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(self.mtm()) {
            unsafe {
                button.setTarget(Some(self.target()));
                button.setAction(Some(sel!(togglePanel:)));
            }
        }
        let _ = self.ivars().status_item.set(item);
        self.refresh_icon();
    }

    /// Runs the timer in the common modes, so meters and recovery keep going
    /// while the slider is dragged or a menu is open.
    fn start_timer(&self) {
        unsafe {
            let timer = NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                TICK_SECONDS,
                self.target(),
                sel!(tick:),
                None,
                true,
            );
            NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
    }

    fn target(&self) -> &AnyObject {
        self.as_ref()
    }

    fn window(&self) -> &PanelWindow {
        self.ivars().window.get().expect("panel installed")
    }

    fn panel(&self) -> &PanelView {
        self.window().panel()
    }

    // --- Opening and closing ------------------------------------------------

    fn is_open(&self) -> bool {
        self.window().is_visible()
    }

    fn open(&self) {
        self.ivars().state.borrow_mut().refresh_devices();
        self.sync();
        // Peaks have piled up since the panel was last open.
        self.ivars().state.borrow().take_meters();
        self.panel().reset_levels();
        let (anchor, screen) = self.status_item_frame();
        self.window().show_below(anchor, screen);
        self.ivars().was_active.set(false);
        self.install_dismiss_monitors();
    }

    fn close(&self) {
        self.ivars().monitors.borrow_mut().take();
        self.window().hide();
        // Volume changes are saved here rather than on every slider step.
        self.ivars().state.borrow().save();
    }

    /// Closes the panel on the user's behalf (not via the status item).
    fn dismiss(&self) {
        if self.is_open() {
            self.ivars().dismissed_at.set(Some(Instant::now()));
            self.close();
        }
    }

    fn install_dismiss_monitors(&self) {
        let weak = Weak::new(self);
        let on_click = move || {
            if let Some(controller) = weak.load() {
                controller.dismiss();
            }
        };
        let weak = Weak::new(self);
        let on_escape = move || {
            if let Some(controller) = weak.load() {
                controller.close();
            }
        };
        let monitors = DismissMonitors::install(on_click, on_escape);
        *self.ivars().monitors.borrow_mut() = Some(monitors);
    }

    /// The status item's screen frame and screen, to place the panel under.
    fn status_item_frame(&self) -> (Option<NSRect>, Option<Retained<NSScreen>>) {
        let button_window = self.ivars().status_item.get().and_then(|item| item.button(self.mtm())?.window());
        match button_window {
            Some(window) => (Some(window.frame()), window.screen()),
            None => (None, None),
        }
    }

    // --- Panel events -------------------------------------------------------

    fn handle(&self, event: Event) {
        match event {
            Event::TogglePower => self.update(|s| s.config.enabled = !s.config.enabled, true),
            Event::SelectChannels(index) => self.update(|s| s.select_channels(index), true),
            Event::OpenSettings => self.open_settings(),
            Event::Volume(db) => {
                self.ivars().state.borrow_mut().set_volume_db(db);
                self.panel().set_volume(db);
            }
            Event::PickInput(anchor) => self.pick_device(anchor, Direction::Input),
            Event::PickOutput(anchor) => self.pick_device(anchor, Direction::Output),
            Event::Quit => {
                self.ivars().state.borrow().save();
                NSApplication::sharedApplication(self.mtm()).terminate(None);
            }
        }
    }

    /// Closes the panel and shows the settings window.
    fn open_settings(&self) {
        self.close();
        let settings = self.ivars().settings.get_or_init(|| {
            let weak = Weak::new(self);
            SettingsWindow::new(self.mtm(), move |event| {
                if let Some(controller) = weak.load() {
                    controller.handle_settings(event);
                }
            })
        });
        settings.set_model(settings_model(&self.ivars().state.borrow()));
        self.refresh_launch_at_login(false);
        settings.show();
    }

    fn handle_settings(&self, event: SettingsEvent) {
        match event {
            SettingsEvent::Focused => self.refresh_launch_at_login(false),
            SettingsEvent::SetLaunchAtLogin(on) => {
                let result = LaunchAtLogin::set(on);
                if let Err(e) = &result {
                    eprintln!("changing launch at login failed: {e:#}");
                }
                self.refresh_launch_at_login(result.is_err());
            }
            SettingsEvent::OpenLoginItems => LaunchAtLogin::open_system_settings(),
            SettingsEvent::SetLimiter(on) => self.update(|s| s.set_limiter(on), false),
            SettingsEvent::SetCeiling(db) => self.update(|s| s.set_limiter_ceiling_db(db), false),
        }
    }

    /// Shows what macOS currently has for "Launch at login".
    fn refresh_launch_at_login(&self, failed: bool) {
        if let Some(settings) = self.ivars().settings.get() {
            settings.set_launch(LaunchModel { status: LaunchAtLogin::current(), failed });
        }
    }

    /// Pops up a device menu below `anchor` (panel coordinates).
    fn pick_device(&self, anchor: NSRect, direction: Direction) {
        let menu = device_menu(self.mtm(), &self.ivars().state.borrow(), direction, self.target());
        let at = NSPoint::new(anchor.origin.x + 4.0, anchor.origin.y + anchor.size.height + 2.0);
        menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(self.panel()));
    }

    /// Applies a change, persists it, optionally restarts the route, and
    /// refreshes the panel.
    fn update(&self, change: impl FnOnce(&mut State), restart: bool) {
        {
            let mut state = self.ivars().state.borrow_mut();
            change(&mut state);
            if restart {
                state.apply();
            }
            state.save();
        }
        self.sync();
        self.refresh_icon();
    }

    /// Pushes the current state into the panel and fits the window to it.
    fn sync(&self) {
        let state = self.ivars().state.borrow();
        self.panel().set_model(panel_model(&state));
        self.window().fit_to_panel();
        if let Some(settings) = self.ivars().settings.get() {
            settings.set_model(settings_model(&state));
        }
    }

    // --- Timer --------------------------------------------------------------

    fn on_tick(&self) {
        let ticks = self.ivars().ticks.get() + 1;
        self.ivars().ticks.set(ticks);
        if ticks == 1 && self.ivars().dev.show_on_launch {
            self.open();
        }
        self.close_if_deactivated();
        self.recover_route();
        if self.is_open() {
            let reading = self.ivars().state.borrow().take_meters();
            self.panel().push_levels(&reading);
        }
        if ticks == SNAPSHOT_AFTER_TICKS {
            self.take_snapshot();
        }
    }

    /// Closes the panel once the app stops being active (Cmd-Tab, Mission
    /// Control, ...). Polled, because the panel opens before activation
    /// completes.
    fn close_if_deactivated(&self) {
        if !self.is_open() || self.ivars().dev.snapshot.is_some() {
            return;
        }
        if NSApplication::sharedApplication(self.mtm()).isActive() {
            self.ivars().was_active.set(true);
        } else if self.ivars().was_active.get() {
            self.dismiss();
        }
    }

    fn recover_route(&self) {
        let changed = self.ivars().state.borrow_mut().recover();
        if changed && self.is_open() {
            self.sync();
        }
        self.refresh_icon();
    }

    fn take_snapshot(&self) {
        let dev = &self.ivars().dev;
        let Some(path) = &dev.snapshot else { return };
        let result = if dev.snapshot_settings {
            self.open_settings();
            let settings = self.ivars().settings.get().expect("just opened");
            dev::write_snapshot(settings.view(), path)
        } else {
            dev::write_panel_snapshot(self.panel(), path, dev.demo)
        };
        if let Err(e) = result {
            eprintln!("snapshot failed: {e:#}");
        }
        NSApplication::sharedApplication(self.mtm()).terminate(None);
    }

    /// Shows whether a route is running in the menu bar icon.
    fn refresh_icon(&self) {
        let running = self.ivars().state.borrow().running();
        if self.ivars().icon_running.replace(Some(running)) == Some(running) {
            return;
        }
        let Some(button) = self.ivars().status_item.get().and_then(|item| item.button(self.mtm())) else {
            return;
        };
        let symbol = if running { ns_string!("waveform") } else { ns_string!("waveform.slash") };
        let image =
            NSImage::imageWithSystemSymbolName_accessibilityDescription(symbol, Some(ns_string!("Frame Audio")));
        button.setImage(image.as_deref());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}

/// A menu of the devices with channels in `direction`, the selected one
/// checked. Items carry the device id, because the device list can change
/// while the menu is open.
fn device_menu(mtm: MainThreadMarker, state: &State, direction: Direction, target: &AnyObject) -> Retained<NSMenu> {
    let (selected, action) = match direction {
        Direction::Input => (&state.config.input_device, sel!(selectInput:)),
        Direction::Output => (&state.config.output_device, sel!(selectOutput:)),
    };
    let menu = NSMenu::new(mtm);
    for device in &state.devices {
        let (channels, title) = match direction {
            Direction::Input => (device.input_channels, format!("{}  ·  {} ch", device.name, device.input_channels)),
            Direction::Output => (device.output_channels, device.name.clone()),
        };
        if channels == 0 {
            continue;
        }
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&title),
                Some(action),
                ns_string!(""),
            )
        };
        unsafe {
            item.setTarget(Some(target));
            item.setRepresentedObject(Some(&NSString::from_str(&device.id)));
        }
        let checked = selected.as_deref() == Some(device.id.as_str());
        item.setState(if checked { NSControlStateValueOn } else { NSControlStateValueOff });
        menu.addItem(&item);
    }
    menu
}

/// The device id carried by an item of [`device_menu`].
fn device_id(item: &NSMenuItem) -> Option<String> {
    Some(item.representedObject()?.downcast_ref::<NSString>()?.to_string())
}

/// What the panel should show for `state`.
fn panel_model(state: &State) -> Model {
    let config = &state.config;
    let device = |id: &Option<String>| id.as_deref().and_then(|id| state.devices.iter().find(|d| d.id == id));
    // A configured device that is not connected still shows, by placeholder.
    let name = |id: &Option<String>| {
        id.as_ref().map(|_| device(id).map_or_else(|| "Disconnected device".to_owned(), |d| d.name.clone()))
    };
    Model {
        enabled: config.enabled,
        status: state.status_kind(),
        status_text: state.status.clone(),
        detail: state.detail.clone(),
        input_name: name(&config.input_device),
        input_channels: device(&config.input_device).map_or(0, |d| d.input_channels),
        channel_options: state.channel_options.clone(),
        selected_option: state.channel_options.iter().position(|o| *o == config.input_channels),
        output_name: name(&config.output_device),
        output_channels: device(&config.output_device).map_or(0, |d| d.output_channels),
        volume_db: config.volume_db,
        limiter: config.limiter_enabled,
        ceiling_db: config.limiter_ceiling_db,
    }
}

fn settings_model(state: &State) -> SettingsModel {
    SettingsModel { limiter: state.config.limiter_enabled, ceiling_db: state.config.limiter_ceiling_db }
}
