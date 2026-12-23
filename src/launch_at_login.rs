//! Launching the app at login, through the login item macOS keeps for it.
//!
//! The setting is never stored in [`crate::config::Config`]: it can also be
//! changed in System Settings, so macOS is always asked for it.

use objc2_foundation::NSBundle;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchAtLogin {
    /// Not running from an app bundle, so there is nothing to register.
    Unavailable,
    Off,
    On,
    /// Registered, but switched off in System Settings. Only the user can
    /// allow it again, there.
    NeedsApproval,
}

impl LaunchAtLogin {
    pub fn current() -> Self {
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            return Self::Unavailable;
        }
        match unsafe { SMAppService::mainAppService().status() } {
            SMAppServiceStatus::Enabled => Self::On,
            SMAppServiceStatus::RequiresApproval => Self::NeedsApproval,
            // An app that was never registered can be reported as "not found".
            _ => Self::Off,
        }
    }

    /// Registers or unregisters the login item. Registering also fails when
    /// approval is needed; check [`Self::current`] to tell that apart.
    pub fn set(on: bool) -> anyhow::Result<()> {
        let service = unsafe { SMAppService::mainAppService() };
        let result = unsafe { if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() } };
        result.map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))
    }

    /// Opens the Login Items page of System Settings.
    pub fn open_system_settings() {
        unsafe { SMAppService::openSystemSettingsLoginItems() };
    }
}
