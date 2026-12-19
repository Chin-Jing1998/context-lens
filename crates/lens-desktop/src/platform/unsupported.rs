use crate::prefs::LaunchConfig;
use anyhow::bail;

pub fn run_desktop(_launch: LaunchConfig, _args: &[String]) -> anyhow::Result<()> {
    bail!(
        "Context Lens native desktop shell supports macOS and Windows. Run `context-lens serve` on this platform."
    );
}
