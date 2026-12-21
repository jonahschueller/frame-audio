//! Closing the panel the way menu bar extras close: on a click anywhere
//! outside it, or on Escape.

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask};

const KEY_ESCAPE: u16 = 53;

/// Event monitors installed while the panel is open. Removed on drop.
pub struct DismissMonitors(Vec<Retained<AnyObject>>);

impl DismissMonitors {
    /// Calls `on_outside_click` for clicks in other apps (including the menu
    /// bar) and `on_escape` when Escape is pressed in this app.
    pub fn install(on_outside_click: impl Fn() + 'static, on_escape: impl Fn() + 'static) -> Self {
        let clicks = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        let outside = RcBlock::new(move |_event: NonNull<NSEvent>| on_outside_click());
        let global = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(clicks, &outside);

        let keys = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            if unsafe { event.as_ref() }.keyCode() == KEY_ESCAPE {
                on_escape();
                return std::ptr::null_mut();
            }
            event.as_ptr()
        });
        let local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &keys) };

        Self(global.into_iter().chain(local).collect())
    }
}

impl Drop for DismissMonitors {
    fn drop(&mut self) {
        for monitor in self.0.drain(..) {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}
