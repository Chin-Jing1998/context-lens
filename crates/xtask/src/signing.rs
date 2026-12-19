use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

pub fn sign_desktop(app: &Path, identity: Option<&str>) -> Result<()> {
    if let Some(id) = identity
        && !id.starts_with("Developer ID Application:")
    {
        bail!("Distribution signing requires a Developer ID Application identity");
    }

    if let Some(id) = identity {
        run_checked(
            "codesign",
            &[
                "--force",
                "--sign",
                id,
                "--options",
                "runtime",
                "--timestamp",
                &app.to_string_lossy(),
            ],
        )?;
    } else {
        run_checked(
            "codesign",
            &["--force", "--sign", "-", &app.to_string_lossy()],
        )?;
        eprintln!(
            "Local ad-hoc signature: browser-downloaded macOS packages require Developer ID signing and notarization for Gatekeeper."
        );
    }

    run_checked(
        "codesign",
        &["--verify", "--deep", "--strict", &app.to_string_lossy()],
    )?;
    Ok(())
}

pub fn notarize_desktop(app: &Path, profile: Option<&str>) -> Result<Value> {
    let profile = profile.ok_or_else(|| {
        anyhow::anyhow!(
            "Apple notarization requires CONTEXT_LENS_MAC_NOTARY_PROFILE, an existing notarytool keychain profile"
        )
    })?;

    let details = capture_signature(app)?;
    let has_dev_id = details
        .lines()
        .any(|l| l.starts_with("Authority=Developer ID Application:"));
    let has_runtime = details
        .lines()
        .any(|l| l.starts_with("CodeDirectory ") && l.contains("runtime"));
    if !has_dev_id || !has_runtime {
        bail!("Apple notarization requires Developer ID signing and Hardened Runtime");
    }

    let tmp = std::env::temp_dir().join(format!("context-lens-notary-{}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let archive = tmp.join("Context Lens.zip");

    let res = (|| -> Result<Value> {
        run_checked(
            "ditto",
            &[
                "-c",
                "-k",
                "--sequesterRsrc",
                "--keepParent",
                &app.to_string_lossy(),
                &archive.to_string_lossy(),
            ],
        )?;
        let out = Command::new("xcrun")
            .args([
                "notarytool",
                "submit",
                &archive.to_string_lossy(),
                "--keychain-profile",
                profile,
                "--wait",
                "--output-format",
                "json",
            ])
            .output()
            .context("failed to execute xcrun notarytool")?;
        if !out.status.success() {
            bail!(
                "notarytool failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let parsed: Value = serde_json::from_slice(&out.stdout)?;
        if parsed.get("status").and_then(Value::as_str) != Some("Accepted") {
            bail!(
                "Apple notarization did not accept the application: {}",
                parsed
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            );
        }
        run_checked("xcrun", &["stapler", "staple", &app.to_string_lossy()])?;
        run_checked("xcrun", &["stapler", "validate", &app.to_string_lossy()])?;
        run_checked(
            "spctl",
            &[
                "--assess",
                "--type",
                "execute",
                "--verbose=4",
                &app.to_string_lossy(),
            ],
        )?;
        Ok(parsed)
    })();

    let _ = std::fs::remove_dir_all(&tmp);
    res
}

fn capture_signature(app: &Path) -> Result<String> {
    let out = Command::new("codesign")
        .args(["-dvv", &app.to_string_lossy()])
        .output()
        .context("failed to execute codesign -dvv")?;
    if !out.status.success() {
        bail!("Cannot inspect the macOS application signature");
    }
    Ok(String::from_utf8_lossy(&out.stderr).into_owned())
}

fn run_checked(bin: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(bin)
        .args(args)
        .output()
        .with_context(|| format!("failed to run {bin}"))?;
    if !out.status.success() {
        bail!(
            "{bin} {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}
