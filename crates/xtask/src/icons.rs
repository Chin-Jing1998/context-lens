#[cfg(target_os = "macos")]
use anyhow::bail;
use anyhow::{Context, Result};
use resvg::tiny_skia::Pixmap;
use resvg::usvg::{Options, Transform, Tree};
use std::fs;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::Command;

const TRAY_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><circle cx="16" cy="16" r="12" fill="none" stroke="#172d45" stroke-width="3"/><circle cx="16" cy="16" r="4" fill="#172d45"/><circle cx="25" cy="6" r="3" fill="#287ee3"/></svg>"##;

fn render_svg_png(svg: &str, width: u32) -> Result<Vec<u8>> {
    let tree = Tree::from_str(svg, &Options::default()).context("failed to parse SVG")?;
    let size = tree.size();
    let scale = width as f32 / size.width();
    let height = (size.height() * scale).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(width, height).context("failed to allocate pixmap")?;
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().context("failed to encode PNG")
}

pub fn run(root: &Path) -> Result<()> {
    let assets = root.join("desktop/assets");
    let iconset = root.join("desktop/build/ContextLens.iconset");
    fs::create_dir_all(&assets)?;
    fs::create_dir_all(&iconset)?;

    let svg_path = {
        let web_svg = root.join("crates/lens-web/app-icon.svg");
        if web_svg.exists() {
            web_svg
        } else {
            root.join("desktop/assets/ContextLens.svg")
        }
    };
    let source = fs::read_to_string(&svg_path)
        .with_context(|| format!("failed to read {}", svg_path.display()))?;

    fs::write(
        assets.join("ContextLens.png"),
        render_svg_png(&source, 1024)?,
    )?;
    fs::copy(&svg_path, assets.join("ContextLens.svg"))?;

    for size in [16u32, 32, 128, 256, 512] {
        fs::write(
            iconset.join(format!("icon_{size}x{size}.png")),
            render_svg_png(&source, size)?,
        )?;
        fs::write(
            iconset.join(format!("icon_{size}x{size}@2x.png")),
            render_svg_png(&source, size * 2)?,
        )?;
    }

    // ICO stores independent PNG frames at each Windows shell size.
    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let mut frames = Vec::with_capacity(sizes.len());
    for size in sizes {
        frames.push((size, render_svg_png(&source, size)?));
    }
    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // icon type
    ico.extend_from_slice(&(frames.len() as u16).to_le_bytes());
    let mut offset = (6 + frames.len() * 16) as u32;
    for (size, bytes) in &frames {
        let dim = if *size == 256 { 0u8 } else { *size as u8 };
        ico.push(dim);
        ico.push(dim);
        ico.push(0); // palette
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // color planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
        ico.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += bytes.len() as u32;
    }
    for (_, bytes) in &frames {
        ico.extend_from_slice(bytes);
    }
    fs::write(assets.join("ContextLens.ico"), ico)?;
    fs::write(assets.join("tray.png"), render_svg_png(TRAY_SVG, 32)?)?;

    #[cfg(target_os = "macos")]
    {
        let status = Command::new("iconutil")
            .args(["-c", "icns"])
            .arg(&iconset)
            .arg("-o")
            .arg(assets.join("ContextLens.icns"))
            .status()
            .context("failed to run iconutil")?;
        if !status.success() {
            bail!("iconutil exited with status {status}");
        }
    }

    println!("{}", assets.join("ContextLens.png").display());
    Ok(())
}
