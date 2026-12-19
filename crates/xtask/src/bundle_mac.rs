use crate::{signing, web_build};
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const BUNDLE_ID: &str = "io.github.Chin-Jing1998.context-lens";
const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

pub fn run(
    root: &Path,
    port: u16,
    notarize: bool,
    install: bool,
    open: bool,
    skip_web: bool,
) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("build-macos-app must run on macOS");
    }
    if port == 0 {
        bail!("Desktop port must be between 1 and 65535");
    }
    if notarize
        && (std::env::var("CONTEXT_LENS_MAC_SIGNING_IDENTITY").is_err()
            || std::env::var("CONTEXT_LENS_MAC_NOTARY_PROFILE").is_err())
    {
        bail!(
            "--notarize requires CONTEXT_LENS_MAC_SIGNING_IDENTITY and CONTEXT_LENS_MAC_NOTARY_PROFILE"
        );
    }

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

    let desktop_bin = root.join("target/release/ContextLens");
    if !desktop_bin.exists() {
        bail!(
            "compiled desktop binary not found at {}",
            desktop_bin.display()
        );
    }
    let cli_bin = root.join("target/release/context-lens");

    let app = root.join("desktop/build/Context Lens.app");
    let macos_dir = app.join("Contents/MacOS");
    let res_dir = app.join("Contents/Resources");
    fs::create_dir_all(&macos_dir)?;
    fs::create_dir_all(&res_dir)?;

    let target_bin = macos_dir.join("ContextLens");
    fs::copy(&desktop_bin, &target_bin)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target_bin, fs::Permissions::from_mode(0o755))?;
    }
    strip_macos_binary(&target_bin)?;
    if cli_bin.exists() {
        let target_cli = macos_dir.join("context-lens");
        fs::copy(&cli_bin, &target_cli)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target_cli, fs::Permissions::from_mode(0o755))?;
        }
        strip_macos_binary(&target_cli)?;
    }

    let version = env!("CARGO_PKG_VERSION");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>ContextLens</string>
<key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
<key>CFBundleName</key><string>Context Lens</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{version}</string>
<key>CFBundleIconFile</key><string>ContextLens</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
<key>LSMinimumSystemVersion</key><string>13.5</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSAppTransportSecurity</key><dict><key>NSAllowsLocalNetworking</key><true/></dict>
</dict></plist>
"#
    );
    fs::write(app.join("Contents/Info.plist"), plist)?;

    let icns = root.join("desktop/assets/ContextLens.icns");
    if icns.exists() {
        fs::copy(&icns, res_dir.join("ContextLens.icns"))?;
    }
    let license = root.join("LICENSE");
    if license.exists() {
        fs::copy(&license, res_dir.join("LICENSE"))?;
    }

    let mut launch = serde_json::json!({ "port": port });
    if let Ok(home) = std::env::var("CONTEXT_LENS_HOME")
        && !home.is_empty()
    {
        launch["home"] = serde_json::Value::String(home);
    }
    let launch_path = res_dir.join("launch.json");
    fs::write(&launch_path, serde_json::to_string(&launch)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&launch_path, fs::Permissions::from_mode(0o600))?;
    }

    let identity = std::env::var("CONTEXT_LENS_MAC_SIGNING_IDENTITY").ok();
    signing::sign_desktop(&app, identity.as_deref())?;

    if notarize {
        let profile = std::env::var("CONTEXT_LENS_MAC_NOTARY_PROFILE").ok();
        signing::notarize_desktop(&app, profile.as_deref())?;
    }

    let final_path = if install { install_desktop(&app)? } else { app };

    if open && !install {
        let _ = Command::new("open").args(["-a"]).arg(&final_path).status();
    }

    println!("{}", final_path.display());
    Ok(())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn archive_backup(app: &Path, home: &Path) -> Result<PathBuf> {
    let plist = app.join("Contents/Info.plist");
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
        .arg(&plist)
        .output()?;
    if String::from_utf8_lossy(&out.stdout).trim() != BUNDLE_ID {
        bail!("The backup is not a managed Context Lens application");
    }
    let folder = home.join("Library/Application Support/Context Lens/Backups");
    fs::create_dir_all(&folder)?;
    let mut basename = app
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Context Lens")
        .to_owned();
    if basename == "Context Lens" {
        basename = format!("{basename}.previous-{}", epoch_ms());
    }
    let mut archive = folder.join(format!("{basename}.zip"));
    if archive.exists() {
        archive = folder.join(format!("{basename}-{}.zip", epoch_ms()));
    }
    let tmp = archive.with_extension("zip.tmp");
    let status = Command::new("ditto")
        .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
        .arg(app)
        .arg(&tmp)
        .status()?;
    if !status.success() {
        bail!("ditto backup failed");
    }
    let verify = Command::new("unzip").args(["-t"]).arg(&tmp).output()?;
    if !verify.status.success() {
        bail!("backup archive verification failed");
    }
    fs::rename(&tmp, &archive)?;
    let _ = Command::new(LSREGISTER).args(["-u"]).arg(app).output();
    fs::remove_dir_all(app)?;
    Ok(archive)
}

fn copy_bundle(src: &Path, dst: &Path) -> Result<()> {
    let status = Command::new("ditto")
        .arg(src)
        .arg(dst)
        .status()
        .context("failed to run ditto to install Context Lens.app")?;
    if !status.success() {
        bail!("ditto install failed with status {status}");
    }
    Ok(())
}

fn install_desktop(app: &Path) -> Result<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").context("HOME is not set")?);
    let user_target = home.join("Applications/Context Lens.app");
    let system_target = PathBuf::from("/Applications/Context Lens.app");
    let target = if system_target.exists() && !user_target.exists() {
        system_target
    } else {
        user_target
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }

    let uid_out = Command::new("id").arg("-u").output()?;
    let uid = String::from_utf8_lossy(&uid_out.stdout).trim().to_owned();
    let domain = format!("gui/{uid}");
    let agent = home.join(format!("Library/LaunchAgents/{BUNDLE_ID}.plist"));

    let _ = Command::new("launchctl")
        .args(["bootout", &format!("{domain}/{BUNDLE_ID}")])
        .output();

    if target.exists() {
        let _ = archive_backup(&target, &home)?;
    }
    copy_bundle(app, &target)?;
    let _ = Command::new(LSREGISTER).args(["-f"]).arg(&target).output();

    if let Some(parent) = agent.parent() {
        fs::create_dir_all(parent)?;
    }
    if agent.exists() {
        let backup = agent.with_extension(format!("plist.backup-{}", epoch_ms()));
        fs::copy(&agent, backup)?;
    }
    if let Some(parent) = agent.parent() {
        let _ = prune_launch_agent_backups(parent, 3);
    }
    let exe = target.join("Contents/MacOS/ContextLens");
    let agent_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>Label</key><string>{BUNDLE_ID}</string>
<key>ProgramArguments</key><array><string>{}</string><string>--background</string></array>
<key>RunAtLoad</key><true/><key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#,
        xml_escape(&exe.to_string_lossy())
    );
    fs::write(&agent, agent_xml)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o600))?;
    }
    let boot = Command::new("launchctl")
        .args(["bootstrap", &domain])
        .arg(&agent)
        .output()?;
    if !boot.status.success() {
        bail!(
            "launchctl bootstrap failed: {}",
            String::from_utf8_lossy(&boot.stderr)
        );
    }
    Ok(target)
}

fn strip_macos_binary(path: &Path) -> Result<()> {
    let before = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let out = Command::new("/usr/bin/strip")
        .args(["-x"])
        .arg(path)
        .output()
        .with_context(|| format!("failed to invoke /usr/bin/strip on {}", path.display()))?;
    if !out.status.success() {
        bail!(
            "/usr/bin/strip -x {} failed: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let after = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    println!(
        "stripped {} ({before} -> {after} bytes)",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("binary")
    );
    Ok(())
}

fn prune_launch_agent_backups(dir: &Path, keep: usize) -> Result<usize> {
    let prefix = format!("{BUNDLE_ID}.plist.backup-");
    let mut backups: Vec<(u128, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some(ts_raw) = name_str.strip_prefix(&prefix) {
            let ts = ts_raw.parse::<u128>().unwrap_or(0);
            backups.push((ts, entry.path()));
        }
    }
    backups.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut removed = 0usize;
    for (_, path) in backups.into_iter().skip(keep) {
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_oldest_launch_agent_backups_keeping_latest_three() {
        let tmp = tempfile::tempdir().expect("tempdir");
        for ts in [100u128, 200, 300, 400, 500] {
            fs::write(
                tmp.path().join(format!("{BUNDLE_ID}.plist.backup-{ts}")),
                b"plist",
            )
            .expect("write backup");
        }
        fs::write(tmp.path().join(format!("{BUNDLE_ID}.plist")), b"active").expect("write active");
        fs::write(tmp.path().join("other.plist.backup-1"), b"other").expect("write other");

        let removed = prune_launch_agent_backups(tmp.path(), 3).expect("prune");
        assert_eq!(removed, 2);
        assert!(tmp.path().join(format!("{BUNDLE_ID}.plist")).exists());
        assert!(tmp.path().join("other.plist.backup-1").exists());
        assert!(
            !tmp.path()
                .join(format!("{BUNDLE_ID}.plist.backup-100"))
                .exists()
        );
        assert!(
            !tmp.path()
                .join(format!("{BUNDLE_ID}.plist.backup-200"))
                .exists()
        );
        assert!(
            tmp.path()
                .join(format!("{BUNDLE_ID}.plist.backup-300"))
                .exists()
        );
        assert!(
            tmp.path()
                .join(format!("{BUNDLE_ID}.plist.backup-400"))
                .exists()
        );
        assert!(
            tmp.path()
                .join(format!("{BUNDLE_ID}.plist.backup-500"))
                .exists()
        );
    }
}
