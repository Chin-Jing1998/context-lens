pub mod app;
pub mod ax;
pub mod draw;

use crate::prefs::LaunchConfig;
use anyhow::Result;

pub fn self_test_native_rendering() -> Result<()> {
    draw::self_test_native_rendering()
}

pub fn run_desktop(launch: LaunchConfig, args: &[String]) -> Result<()> {
    app::run_macos_app(launch, args)
}
