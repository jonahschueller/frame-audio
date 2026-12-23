//! The settings window: cards of setting rows in the panel's style, with
//! native controls (a checkbox, a switch and buttons) on the right.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezierPath, NSButton, NSControlStateValueOff, NSControlStateValueOn, NSEvent,
    NSEventModifierFlags, NSPopUpButton, NSSwitch, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, ns_string};

use super::theme::{self as t, Weight};
use crate::launch_at_login::LaunchAtLogin;

/// Limiter ceilings offered in the "Max output" menu, in dB.
const CEILING_CHOICES: [f32; 4] = [-0.3, -1.0, -3.0, -6.0];

const WIDTH: f64 = 360.0;
const PAD: f64 = 20.0;
/// Room for the transparent title bar above the content.
const TITLE_BAR_H: f64 = 32.0;
const CARD_PAD: f64 = 12.0;
/// From the top of a section label to its card.
const LABEL_H: f64 = 22.0;
const SECTION_GAP: f64 = 18.0;
/// Height of a row with a subtitle.
const TALL_ROW_H: f64 = 52.0;
const CEILING_ROW_H: f64 = 44.0;
const POPUP_W: f64 = 100.0;

/// The audio settings to show.
#[derive(Clone, Copy, Default)]
pub struct SettingsModel {
    pub limiter: bool,
    pub ceiling_db: f32,
}

/// What the "Launch at login" row shows.
#[derive(Clone, Copy)]
pub struct LaunchModel {
    pub status: LaunchAtLogin,
    /// The last attempt to change it failed.
    pub failed: bool,
}

pub enum SettingsEvent {
    /// The window got the focus, perhaps after a visit to System Settings.
    Focused,
    SetLaunchAtLogin(bool),
    OpenLoginItems,
    SetLimiter(bool),
    SetCeiling(f32),
}

type Handler = Rc<dyn Fn(SettingsEvent)>;

/// Where everything goes; the view has a fixed layout.
struct Layout {
    general_label_y: f64,
    launch_card: NSRect,
    launch_row: NSRect,
    limiter_label_y: f64,
    limiter_card: NSRect,
    limiter_row: NSRect,
    divider_y: f64,
    ceiling_row: NSRect,
    version_y: f64,
    height: f64,
}

impl Layout {
    fn new() -> Self {
        let x = PAD + CARD_PAD;
        let w = WIDTH - 2.0 * x;
        let card = |top: f64, bottom: f64| t::rect(PAD, top, WIDTH - 2.0 * PAD, bottom - top);

        let general_label_y = TITLE_BAR_H + 8.0;
        let top = general_label_y + LABEL_H;
        let launch_row = t::rect(x, top, w, TALL_ROW_H);
        let bottom = top + TALL_ROW_H;
        let launch_card = card(top, bottom);

        let limiter_label_y = bottom + SECTION_GAP;
        let top = limiter_label_y + LABEL_H;
        let limiter_row = t::rect(x, top, w, TALL_ROW_H);
        let divider_y = top + TALL_ROW_H;
        let ceiling_row = t::rect(x, divider_y, w, CEILING_ROW_H);
        let bottom = divider_y + CEILING_ROW_H;
        let version_y = bottom + 14.0;
        Self {
            general_label_y,
            launch_card,
            launch_row,
            limiter_label_y,
            limiter_card: card(top, bottom),
            limiter_row,
            divider_y,
            ceiling_row,
            version_y,
            height: version_y + 14.0 + PAD,
        }
    }
}

pub struct SettingsIvars {
    model: RefCell<SettingsModel>,
    launch: Cell<LaunchModel>,
    layout: Layout,
    handler: RefCell<Option<Handler>>,
    launch_checkbox: OnceCell<Retained<NSButton>>,
    /// Replaces the checkbox while macOS needs the user's approval.
    login_items_button: OnceCell<Retained<NSButton>>,
    limiter_switch: OnceCell<Retained<NSSwitch>>,
    ceiling_menu: OnceCell<Retained<NSPopUpButton>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioSettingsView"]
    #[ivars = SettingsIvars]
    pub struct SettingsView;

    impl SettingsView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        #[unsafe(method(launchToggled:))]
        fn launch_toggled(&self, sender: &NSButton) {
            self.emit(SettingsEvent::SetLaunchAtLogin(sender.state() == NSControlStateValueOn));
        }

        #[unsafe(method(openLoginItems:))]
        fn open_login_items(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::OpenLoginItems);
        }

        #[unsafe(method(limiterSwitched:))]
        fn limiter_switched(&self, sender: &NSSwitch) {
            self.emit(SettingsEvent::SetLimiter(sender.state() == NSControlStateValueOn));
        }

        #[unsafe(method(ceilingChosen:))]
        fn ceiling_chosen(&self, sender: &NSPopUpButton) {
            if let Some(&db) = usize::try_from(sender.indexOfSelectedItem()).ok().and_then(|i| CEILING_CHOICES.get(i)) {
                self.emit(SettingsEvent::SetCeiling(db));
            }
        }
    }
);

impl SettingsView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let layout = Layout::new();
        let frame = t::rect(0.0, 0.0, WIDTH, layout.height);
        let this = Self::alloc(mtm).set_ivars(SettingsIvars {
            model: RefCell::new(SettingsModel::default()),
            launch: Cell::new(LaunchModel { status: LaunchAtLogin::Unavailable, failed: false }),
            layout,
            handler: RefCell::new(None),
            launch_checkbox: OnceCell::new(),
            login_items_button: OnceCell::new(),
            limiter_switch: OnceCell::new(),
            ceiling_menu: OnceCell::new(),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.add_launch_controls(mtm);
        this.add_limiter_switch(mtm);
        this.add_ceiling_menu(mtm);
        this
    }

    fn add_launch_controls(&self, mtm: MainThreadMarker) {
        let row = self.ivars().layout.launch_row;
        let target = Some(self.as_ref() as &AnyObject);
        // The row draws the title, so the checkbox has none of its own.
        let checkbox = unsafe {
            NSButton::checkboxWithTitle_target_action(ns_string!(""), target, Some(sel!(launchToggled:)), mtm)
        };
        checkbox.setFrame(t::right_aligned(row, checkbox.fittingSize()));
        self.addSubview(&checkbox);
        let _ = self.ivars().launch_checkbox.set(checkbox);

        let button = unsafe {
            NSButton::buttonWithTitle_target_action(ns_string!("Open…"), target, Some(sel!(openLoginItems:)), mtm)
        };
        button.setFrame(t::right_aligned(row, button.fittingSize()));
        button.setHidden(true);
        self.addSubview(&button);
        let _ = self.ivars().login_items_button.set(button);
    }

    fn add_limiter_switch(&self, mtm: MainThreadMarker) {
        let switch = NSSwitch::new(mtm);
        unsafe {
            switch.setTarget(Some(self.as_ref() as &AnyObject));
            switch.setAction(Some(sel!(limiterSwitched:)));
        }
        switch.setFrame(t::right_aligned(self.ivars().layout.limiter_row, switch.fittingSize()));
        self.addSubview(&switch);
        let _ = self.ivars().limiter_switch.set(switch);
    }

    fn add_ceiling_menu(&self, mtm: MainThreadMarker) {
        let menu = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), NSRect::ZERO, false);
        for db in CEILING_CHOICES {
            menu.addItemWithTitle(&NSString::from_str(&format!("{db} dB").replace('-', "−")));
        }
        unsafe {
            menu.setTarget(Some(self.as_ref() as &AnyObject));
            menu.setAction(Some(sel!(ceilingChosen:)));
        }
        let size = NSSize::new(POPUP_W, menu.fittingSize().height);
        menu.setFrame(t::right_aligned(self.ivars().layout.ceiling_row, size));
        self.addSubview(&menu);
        let _ = self.ivars().ceiling_menu.set(menu);
    }

    fn set_handler(&self, f: impl Fn(SettingsEvent) + 'static) {
        *self.ivars().handler.borrow_mut() = Some(Rc::new(f));
    }

    fn set_model(&self, model: SettingsModel) {
        if let Some(switch) = self.ivars().limiter_switch.get() {
            switch.setState(if model.limiter { NSControlStateValueOn } else { NSControlStateValueOff });
        }
        if let Some(menu) = self.ivars().ceiling_menu.get() {
            menu.selectItemAtIndex(closest_ceiling(model.ceiling_db) as isize);
            menu.setEnabled(model.limiter);
        }
        *self.ivars().model.borrow_mut() = model;
        self.setNeedsDisplay(true);
    }

    fn set_launch(&self, launch: LaunchModel) {
        let needs_approval = launch.status == LaunchAtLogin::NeedsApproval;
        if let Some(checkbox) = self.ivars().launch_checkbox.get() {
            let on = launch.status == LaunchAtLogin::On;
            checkbox.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            checkbox.setEnabled(launch.status != LaunchAtLogin::Unavailable);
            checkbox.setHidden(needs_approval);
        }
        if let Some(button) = self.ivars().login_items_button.get() {
            button.setHidden(!needs_approval);
        }
        self.ivars().launch.set(launch);
        self.setNeedsDisplay(true);
    }

    fn emit(&self, event: SettingsEvent) {
        let handler = self.ivars().handler.borrow().clone();
        if let Some(handler) = handler {
            handler(event);
        }
    }

    fn draw(&self) {
        let (l, model) = (&self.ivars().layout, *self.ivars().model.borrow());
        t::background().setFill();
        NSBezierPath::fillRect(self.bounds());
        t::text("General", PAD + 2.0, l.general_label_y, &t::label());
        t::surface_rect(l.launch_card, 12.0);
        draw_tall_row(l.launch_row, "Launch at login", launch_subtitle(self.ivars().launch.get()));

        t::text("Limiter", PAD + 2.0, l.limiter_label_y, &t::label());
        t::surface_rect(l.limiter_card, 12.0);
        draw_tall_row(l.limiter_row, "Limiter", "Prevents clipping at the output");

        let row = l.ceiling_row;
        t::fill(t::rect(row.origin.x, l.divider_y, row.size.width, 1.0), 0.0, &t::ring());

        // "Max output" only applies while the limiter is on.
        let color = if model.limiter { t::text_primary() } else { t::text_tertiary() };
        let title = t::attrs(&t::sans(13.0, Weight::Medium), &color, 0.0);
        let size = t::measure("Max output", &title);
        t::text("Max output", row.origin.x, row.origin.y + (row.size.height - size.height) / 2.0, &title);

        let version = format!("Frame Audio {}", env!("CARGO_PKG_VERSION"));
        let version_attrs = t::attrs(&t::sans(11.0, Weight::Regular), &t::text_tertiary(), 0.0);
        t::text_center(&version, t::rect(0.0, l.version_y, WIDTH, 14.0), &version_attrs);
    }
}

fn draw_tall_row(row: NSRect, title: &str, subtitle: &str) {
    t::text(title, row.origin.x, row.origin.y + 9.0, &t::row_title());
    t::text(subtitle, row.origin.x, row.origin.y + 27.0, &t::row_subtitle());
}

fn launch_subtitle(launch: LaunchModel) -> &'static str {
    match launch.status {
        LaunchAtLogin::Unavailable => "Only available in the bundled app",
        LaunchAtLogin::NeedsApproval => "Allow it in System Settings first",
        _ if launch.failed => "macOS couldn’t change this setting",
        LaunchAtLogin::Off | LaunchAtLogin::On => "Resumes monitoring if it was on",
    }
}

/// Index of the offered ceiling nearest to `db`.
fn closest_ceiling(db: f32) -> usize {
    let distance = |i: &usize| ((CEILING_CHOICES[*i] - db).abs() * 1000.0) as u32;
    (0..CEILING_CHOICES.len()).min_by_key(distance).unwrap_or(0)
}

define_class!(
    /// A window that closes on Esc and Cmd-W. The app has no menu bar, so
    /// there is no "Close" menu item to provide Cmd-W.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioSettingsWindow"]
    struct ClosableWindow;

    impl ClosableWindow {
        #[unsafe(method(becomeKeyWindow))]
        fn become_key_window(&self) {
            let _: () = unsafe { msg_send![super(self), becomeKeyWindow] };
            if let Some(view) = self.contentView().and_then(|v| v.downcast::<SettingsView>().ok()) {
                view.emit(SettingsEvent::Focused);
            }
        }

        /// Esc.
        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            self.performClose(None);
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            if is_command_w(event) {
                self.performClose(None);
                true
            } else {
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            }
        }
    }
);

fn is_command_w(event: &NSEvent) -> bool {
    let modifiers = event.modifierFlags() & NSEventModifierFlags::DeviceIndependentFlagsMask;
    modifiers == NSEventModifierFlags::Command
        && event.charactersIgnoringModifiers().is_some_and(|c| c.to_string().eq_ignore_ascii_case("w"))
}

/// A small, fixed-size window with a transparent title bar.
pub struct SettingsWindow {
    window: Retained<ClosableWindow>,
    view: Retained<SettingsView>,
}

impl SettingsWindow {
    pub fn new(mtm: MainThreadMarker, on_event: impl Fn(SettingsEvent) + 'static) -> Self {
        let view = SettingsView::new(mtm);
        view.set_handler(on_event);
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::FullSizeContentView;
        let window: Retained<ClosableWindow> = unsafe {
            msg_send![
                ClosableWindow::alloc(mtm),
                initWithContentRect: NSRect::new(NSPoint::ZERO, view.frame().size),
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ]
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("Settings"));
        window.setTitlebarAppearsTransparent(true);
        window.setContentView(Some(&view));
        window.center();
        Self { window, view }
    }

    pub fn set_model(&self, model: SettingsModel) {
        self.view.set_model(model);
    }

    pub fn set_launch(&self, launch: LaunchModel) {
        self.view.set_launch(launch);
    }

    pub fn view(&self) -> &NSView {
        &self.view
    }

    /// Brings the window to the front (the app has no Dock icon, so it is
    /// activated explicitly).
    pub fn show(&self) {
        NSApplication::sharedApplication(self.window.mtm()).activate();
        self.window.makeKeyAndOrderFront(None);
    }
}
