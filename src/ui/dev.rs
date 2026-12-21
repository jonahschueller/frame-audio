//! Development aids, configured through environment variables:
//!
//! - `FRAME_AUDIO_SHOW_PANEL=1` opens the panel at launch.
//! - `FRAME_AUDIO_SNAPSHOT=<file.png>` renders the panel to a PNG and quits.
//! - `FRAME_AUDIO_DEMO=1` shows sample levels in the snapshot, without audio.
//! - `FRAME_AUDIO_SNAPSHOT_SETTINGS=1` snapshots the settings window instead.
//! - `FRAME_AUDIO_APPEARANCE=light|dark` forces an appearance.

use std::path::{Path, PathBuf};

use anyhow::anyhow;
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSBitmapImageFileType, NSView,
};
use objc2_foundation::NSDictionary;

use super::panel::PanelView;

/// UI ticks to wait before taking a snapshot, so layout and meters settle.
pub const SNAPSHOT_AFTER_TICKS: u32 = 15;

pub struct DevOptions {
    pub show_on_launch: bool,
    pub snapshot: Option<PathBuf>,
    pub demo: bool,
    pub snapshot_settings: bool,
}

impl DevOptions {
    pub fn from_env() -> Self {
        let snapshot: Option<PathBuf> = std::env::var_os("FRAME_AUDIO_SNAPSHOT").map(Into::into);
        Self {
            show_on_launch: snapshot.is_some() || std::env::var_os("FRAME_AUDIO_SHOW_PANEL").is_some(),
            snapshot,
            demo: std::env::var_os("FRAME_AUDIO_DEMO").is_some(),
            snapshot_settings: std::env::var_os("FRAME_AUDIO_SNAPSHOT_SETTINGS").is_some(),
        }
    }
}

pub fn apply_forced_appearance(app: &NSApplication) {
    let Ok(mode) = std::env::var("FRAME_AUDIO_APPEARANCE") else { return };
    let name = unsafe { if mode == "light" { NSAppearanceNameAqua } else { NSAppearanceNameDarkAqua } };
    app.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}

/// Renders the panel on an opaque background into a PNG file.
pub fn write_panel_snapshot(panel: &PanelView, path: &Path, demo: bool) -> anyhow::Result<()> {
    if demo {
        panel.show_demo();
    }
    panel.set_opaque_background(true);
    write_snapshot(panel, path)
}

/// Renders `view` and its subviews into a PNG file.
pub fn write_snapshot(view: &NSView, path: &Path) -> anyhow::Result<()> {
    let bounds = view.bounds();
    let rep = view.bitmapImageRepForCachingDisplayInRect(bounds).ok_or_else(|| anyhow!("cannot allocate bitmap"))?;
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
        .ok_or_else(|| anyhow!("PNG encoding failed"))?;
    std::fs::write(path, png.to_vec())?;
    Ok(())
}
