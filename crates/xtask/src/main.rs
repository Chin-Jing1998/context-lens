mod arch_check;
mod bundle_mac;
mod bundle_win;
mod icons;
mod signing;
mod web_build;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "xtask",
    about = "Context Lens build, verification, and packaging tasks"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Enforce crate dependency boundaries and forbidden std IO imports in pure crates.
    ArchCheck,
    /// Generate PNG, ICO, ICNS, and tray icons from crates/lens-web/app-icon.svg using resvg.
    #[command(alias = "icons")]
    BuildIcons,
    /// Build the Leptos WASM frontend into crates/lens-web/dist via trunk.
    BuildWeb,
    /// Build and sign macOS Context Lens.app bundle (no Node.js runtime bundled).
    BuildMacosApp {
        #[arg(long, default_value_t = 47831)]
        port: u16,
        #[arg(long)]
        notarize: bool,
        #[arg(long)]
        install: bool,
        #[arg(long)]
        open: bool,
        #[arg(long)]
        skip_web: bool,
    },
    /// Assemble Windows release package and SHA256SUMS.txt.
    #[command(alias = "bundle-windows")]
    BuildWindowsBundle {
        #[arg(long)]
        skip_web: bool,
    },
}

pub fn workspace_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .unwrap_or(manifest_dir)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = workspace_root();
    match cli.command {
        Command::ArchCheck => arch_check::run(&root),
        Command::BuildIcons => icons::run(&root),
        Command::BuildWeb => web_build::run(&root),
        Command::BuildMacosApp {
            port,
            notarize,
            install,
            open,
            skip_web,
        } => bundle_mac::run(&root, port, notarize, install, open, skip_web),
        Command::BuildWindowsBundle { skip_web } => bundle_win::run(&root, skip_web),
    }
}
