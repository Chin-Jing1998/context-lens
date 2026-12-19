pub mod app;
pub mod ax;
pub mod draw;
pub mod system;

use crate::prefs::LaunchConfig;
use anyhow::Result;

pub fn self_test_native_rendering() -> Result<()> {
    draw::self_test_native_rendering()
}

pub fn self_test_menu() -> Result<()> {
    app::self_test_macos_menu()
}

pub fn run_desktop(launch: LaunchConfig, args: &[String]) -> Result<()> {
    app::run_macos_app(launch, args)
}
