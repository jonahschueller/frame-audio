//! The borderless window that holds the panel on a Liquid Glass backdrop,
//! placed under the status item like a system menu bar extra.

use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType,
    NSColor, NSGlassEffectView, NSPanel, NSScreen, NSStatusWindowLevel, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize};

use super::panel::{PanelView, WIDTH};

const CORNER_RADIUS: f64 = 24.0;
/// Gap between the menu bar and the panel.
const GAP: f64 = 6.0;
/// Minimum distance from the screen edges.
const SCREEN_INSET: f64 = 8.0;
/// Transparent margin around the glass inside the window, so the glass's
/// own shadow and rim are not clipped by the (rectangular) window bounds.
const MARGIN: f64 = 32.0;

define_class!(
    /// Borderless panel that can become key (for Escape and an active
    /// Liquid Glass look).
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "FrameAudioPanelWindow"]
    struct KeyablePanel;

    impl KeyablePanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

/// Liquid Glass on macOS 26+, a translucent material before that.
enum Backdrop {
    Glass(Retained<NSGlassEffectView>),
    Material(Retained<NSVisualEffectView>),
}

impl Backdrop {
    fn new(mtm: MainThreadMarker, frame: NSRect, content: &NSView) -> Self {
        if AnyClass::get(c"NSGlassEffectView").is_some() {
            let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), frame);
            glass.setCornerRadius(CORNER_RADIUS);
            glass.setContentView(Some(content));
            return Self::Glass(glass);
        }
        let material = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
        material.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        material.setState(NSVisualEffectState::Active);
        material.setWantsLayer(true);
        if let Some(layer) = material.layer() {
            layer.setCornerRadius(CORNER_RADIUS);
            layer.setMasksToBounds(true);
        }
        material.addSubview(content);
        Self::Material(material)
    }

    fn view(&self) -> &NSView {
        match self {
            Self::Glass(glass) => glass,
            Self::Material(material) => material,
        }
    }

    /// Liquid Glass adapts by itself (a tint would skew its adaptation to
    /// the background). The fallback uses the darker HUD material in dark
    /// mode and the popover material in light mode.
    fn match_appearance(&self, mtm: MainThreadMarker) {
        if let Self::Material(material) = self {
            let dark = is_dark(mtm);
            material.setMaterial(if dark {
                NSVisualEffectMaterial::HUDWindow
            } else {
                NSVisualEffectMaterial::Popover
            });
        }
    }
}

fn is_dark(mtm: MainThreadMarker) -> bool {
    let candidates = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
    NSApplication::sharedApplication(mtm)
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&candidates))
        .is_some_and(|name| &*name == unsafe { NSAppearanceNameDarkAqua })
}

/// The panel's window and backdrop.
pub struct PanelWindow {
    window: Retained<KeyablePanel>,
    backdrop: Backdrop,
    panel: Retained<PanelView>,
}

impl PanelWindow {
    pub fn new(mtm: MainThreadMarker, panel: Retained<PanelView>) -> Self {
        let window = borderless_window(mtm);
        let container = NSView::new(mtm);
        window.setContentView(Some(&container));
        let backdrop = Backdrop::new(mtm, glass_frame(panel.preferred_size()), &panel);
        container.addSubview(backdrop.view());
        Self { window, backdrop, panel }
    }

    pub fn panel(&self) -> &PanelView {
        &self.panel
    }

    pub fn is_visible(&self) -> bool {
        self.window.isVisible()
    }

    /// Shows the panel centered under `anchor` (a screen rect, normally the
    /// status item), kept on screen, and makes it key.
    pub fn show_below(&self, anchor: Option<NSRect>, screen: Option<Retained<NSScreen>>) {
        let mtm = self.window.mtm();
        self.backdrop.match_appearance(mtm);
        let Some(screen) = screen.or_else(|| NSScreen::mainScreen(mtm)) else { return };
        let size = self.panel.preferred_size();
        let (x, top) = placement(size, anchor, screen.visibleFrame());
        self.set_frame(x, top, size);
        // Activate, like system menu bar extras: an inactive window renders
        // the glass in its flat "inactive" look and flips between the two.
        NSApplication::sharedApplication(mtm).activate();
        self.window.makeKeyAndOrderFront(None);
    }

    pub fn hide(&self) {
        self.window.orderOut(None);
    }

    /// Resizes the window to the panel's current size, keeping its top edge.
    pub fn fit_to_panel(&self) {
        let size = self.panel.preferred_size();
        let frame = self.window.frame();
        if (frame.size.height - size.height - 2.0 * MARGIN).abs() < 0.5 {
            return;
        }
        let top = frame.origin.y + frame.size.height - MARGIN;
        self.set_frame(frame.origin.x + MARGIN, top, size);
    }

    /// Places a panel of `size` with its visible top-left at (x, top).
    fn set_frame(&self, x: f64, top: f64, size: NSSize) {
        let frame = NSRect::new(
            NSPoint::new(x - MARGIN, top - size.height - MARGIN),
            NSSize::new(size.width + 2.0 * MARGIN, size.height + 2.0 * MARGIN),
        );
        self.window.setFrame_display(frame, true);
        self.backdrop.view().setFrame(glass_frame(size));
        self.panel.setFrame(NSRect::new(NSPoint::ZERO, size));
    }
}

/// The glass inside the window, inset by the margin.
fn glass_frame(size: NSSize) -> NSRect {
    NSRect::new(NSPoint::new(MARGIN, MARGIN), size)
}

/// Visible top-left of the panel: centered under `anchor`, or in the
/// top-right corner without one, clamped to the screen.
fn placement(size: NSSize, anchor: Option<NSRect>, visible: NSRect) -> (f64, f64) {
    let screen_right = visible.origin.x + visible.size.width;
    let (mid_x, top) = match anchor {
        Some(a) => (a.origin.x + a.size.width / 2.0, a.origin.y - GAP),
        None => (screen_right - size.width / 2.0 - 12.0, visible.origin.y + visible.size.height - GAP),
    };
    let min_x = visible.origin.x + SCREEN_INSET;
    let max_x = (screen_right - size.width - SCREEN_INSET).max(min_x);
    ((mid_x - size.width / 2.0).clamp(min_x, max_x), top)
}

/// A transparent, borderless window above the menu bar, on every space.
fn borderless_window(mtm: MainThreadMarker) -> Retained<KeyablePanel> {
    let window: Retained<KeyablePanel> = unsafe {
        msg_send![
            KeyablePanel::alloc(mtm),
            initWithContentRect: NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, 100.0)),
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
    window
}
