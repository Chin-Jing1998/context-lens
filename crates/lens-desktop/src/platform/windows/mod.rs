pub mod app;
pub mod render;
pub mod uia;

use crate::prefs::LaunchConfig;
use anyhow::Result;

pub fn run_desktop(launch: LaunchConfig, args: &[String]) -> Result<()> {
    app::run_windows_app(launch, args)
}
