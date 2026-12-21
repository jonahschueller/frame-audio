//! Menu bar UI: a status item that opens a borderless Liquid Glass panel
//! with the custom-drawn [`panel::PanelView`]. The app runs with the
//! "accessory" activation policy, so it has no Dock icon.

mod controller;
mod dev;
mod dismiss;
mod panel;
mod settings;
mod theme;
mod window;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

use crate::config::Config;
use crate::state::State;
use controller::Controller;
use dev::DevOptions;

pub fn run() -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().ok_or_else(|| anyhow::anyhow!("must run on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    dev::apply_forced_appearance(&app);

    let mut state = State::new(Config::load());
    state.apply();

    let _controller = Controller::install(mtm, state, DevOptions::from_env());
    app.run();
    Ok(())
}
