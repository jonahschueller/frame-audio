//! The settings window: cards of setting rows in the panel's style, with
//! native controls (a switch and a pop-up button) on the right.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezierPath, NSControlStateValueOff, NSControlStateValueOn, NSEvent,
    NSEventModifierFlags, NSPopUpButton, NSSwitch, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use super::theme::{self as t, Weight};

/// Limiter ceilings offered in the "Max output" menu, in dB.
const CEILING_CHOICES: [f32; 4] = [-0.3, -1.0, -3.0, -6.0];

const WIDTH: f64 = 360.0;
const PAD: f64 = 20.0;
/// Room for the transparent title bar above the content.
const TITLE_BAR_H: f64 = 32.0;
const CARD_PAD: f64 = 12.0;
const LIMITER_ROW_H: f64 = 52.0;
const CEILING_ROW_H: f64 = 44.0;
const POPUP_W: f64 = 100.0;

/// What the settings show.
#[derive(Clone, Copy, Default)]
pub struct SettingsModel {
    pub limiter: bool,
    pub ceiling_db: f32,
}

pub enum SettingsEvent {
    SetLimiter(bool),
    SetCeiling(f32),
}

type Handler = Rc<dyn Fn(SettingsEvent)>;

/// Where everything goes; the view has a fixed layout.
struct Layout {
    section_label_y: f64,
    card: NSRect,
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
        let section_label_y = TITLE_BAR_H + 8.0;
        let top = section_label_y + 22.0;
        let limiter_row = t::rect(x, top, w, LIMITER_ROW_H);
        let divider_y = top + LIMITER_ROW_H;
        let ceiling_row = t::rect(x, divider_y, w, CEILING_ROW_H);
        let bottom = divider_y + CEILING_ROW_H;
        let version_y = bottom + 14.0;
        Self {
            section_label_y,
            card: t::rect(PAD, top, WIDTH - 2.0 * PAD, bottom - top),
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
    layout: Layout,
    handler: RefCell<Option<Handler>>,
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
            layout,
            handler: RefCell::new(None),
            limiter_switch: OnceCell::new(),
            ceiling_menu: OnceCell::new(),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.add_limiter_switch(mtm);
        this.add_ceiling_menu(mtm);
        this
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
        t::text("Limiter", PAD + 2.0, l.section_label_y, &t::label());
        t::surface_rect(l.card, 12.0);

        let row = l.limiter_row;
        t::text("Limiter", row.origin.x, row.origin.y + 9.0, &t::row_title());
        t::text("Prevents clipping at the output", row.origin.x, row.origin.y + 27.0, &t::row_subtitle());

        t::fill(t::rect(row.origin.x, l.divider_y, row.size.width, 1.0), 0.0, &t::ring());

        // "Max output" only applies while the limiter is on.
        let row = l.ceiling_row;
        let color = if model.limiter { t::text_primary() } else { t::text_tertiary() };
        let title = t::attrs(&t::sans(13.0, Weight::Medium), &color, 0.0);
        let size = t::measure("Max output", &title);
        t::text("Max output", row.origin.x, row.origin.y + (row.size.height - size.height) / 2.0, &title);

        let version = format!("Frame Audio {}", env!("CARGO_PKG_VERSION"));
        let version_attrs = t::attrs(&t::sans(11.0, Weight::Regular), &t::text_tertiary(), 0.0);
        t::text_center(&version, t::rect(0.0, l.version_y, WIDTH, 14.0), &version_attrs);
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
