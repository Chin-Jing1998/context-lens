use crate::web_build;
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::Path;
use std::process::Command;

pub fn run(root: &Path, skip_web: bool) -> Result<()> {
    if !skip_web && root.join("crates/lens-web").exists() {
        web_build::run(root)?;
    }

    let status = Command::new("cargo")
        .args(["build", "--release", "-p", "lens-desktop", "-p", "lens-cli"])
        .current_dir(root)
        .status()
        .context("failed to build lens-desktop and lens-cli release binaries")?;
    if !status.success() {
        bail!("cargo build --release -p lens-desktop -p lens-cli failed");
    }

    let out_dir = root.join("desktop/build/windows");
    fs::create_dir_all(&out_dir)?;

    let desktop_name = if cfg!(windows) {
        "ContextLens.exe"
    } else {
        "ContextLens"
    };
    let cli_name = if cfg!(windows) {
        "context-lens.exe"
    } else {
        "context-lens"
    };
    let desktop_built = root.join("target/release").join(desktop_name);
    if !desktop_built.exists() {
        bail!(
            "compiled desktop binary not found at {}",
            desktop_built.display()
        );
    }
    let version = env!("CARGO_PKG_VERSION");
    let portable = out_dir.join(format!("Context-Lens-{version}-win-x64-portable.exe"));
    fs::copy(&desktop_built, &portable)?;

    let cli_built = root.join("target/release").join(cli_name);
    if cli_built.exists() {
        let cli_out = out_dir.join(cli_name);
        fs::copy(&cli_built, &cli_out)?;
    }
    println!(
        "Prepared Windows portable artifact at {}",
        portable.display()
    );
    Ok(())
}
