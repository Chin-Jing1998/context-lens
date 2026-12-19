use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;

pub fn run(root: &Path) -> Result<()> {
    let web_dir = root.join("crates/lens-web");
    if !web_dir.exists() {
        bail!("crates/lens-web does not exist yet");
    }
    let status = Command::new("trunk")
        .args(["build", "--release"])
        .current_dir(&web_dir)
        .status()
        .context("failed to execute trunk build --release")?;
    if !status.success() {
        bail!("trunk build failed with status {status}");
    }
    println!("Built WASM frontend at {}", web_dir.join("dist").display());
    Ok(())
}
