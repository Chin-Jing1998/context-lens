use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Resolve,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    dependencies: Vec<String>,
}

const PURE_CRATES: [&str; 2] = ["lens-types", "lens-hud-core"];

const FORBIDDEN_DEPS: [&str; 13] = [
    "tokio",
    "reqwest",
    "rusqlite",
    "axum",
    "hyper",
    "wry",
    "tao",
    "tauri",
    "objc2",
    "windows",
    "crossterm",
    "tray-icon",
    "muda",
];

const FORBIDDEN_STD_PATTERNS: [&str; 4] =
    ["std::fs", "std::net", "std::process", "std::env::set_var"];

pub fn run(root: &Path) -> Result<()> {
    let output = Command::new("cargo")
        .args(["metadata", "--format-version", "1"])
        .current_dir(root)
        .output()
        .context("failed to execute cargo metadata")?;
    if !output.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let meta: Metadata =
        serde_json::from_slice(&output.stdout).context("failed to parse cargo metadata JSON")?;

    let id_to_name: HashMap<&str, &str> = meta
        .packages
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    let deps_by_id: HashMap<&str, &[String]> = meta
        .resolve
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.dependencies.as_slice()))
        .collect();

    let mut violations = Vec::new();

    for pure in PURE_CRATES {
        let Some(pkg) = meta.packages.iter().find(|p| p.name == pure) else {
            continue;
        };
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(pkg.id.as_str());
        while let Some(id) = queue.pop_front() {
            if !visited.insert(id) {
                continue;
            }
            if let Some(deps) = deps_by_id.get(id) {
                for dep_id in *deps {
                    if let Some(dep_name) = id_to_name.get(dep_id.as_str())
                        && FORBIDDEN_DEPS.contains(dep_name)
                    {
                        violations.push(format!(
                            "crate `{pure}` transitively depends on forbidden crate `{dep_name}`"
                        ));
                    }
                    queue.push_back(dep_id.as_str());
                }
            }
        }
    }

    let hud_core_src = root.join("crates/lens-hud-core/src");
    if hud_core_src.exists() {
        scan_dir_for_forbidden(&hud_core_src, &mut violations)?;
    }

    if !violations.is_empty() {
        for v in &violations {
            eprintln!("arch-check violation: {v}");
        }
        bail!(
            "architecture check failed with {} violation(s)",
            violations.len()
        );
    }

    println!("arch-check passed: pure crates obey compile-time IO/network/process isolation.");
    Ok(())
}

fn scan_dir_for_forbidden(dir: &Path, violations: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            scan_dir_for_forbidden(&path, violations)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let content = fs::read_to_string(&path)?;
            for (line_idx, line) in content.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                for pat in FORBIDDEN_STD_PATTERNS {
                    if trimmed.contains(pat) {
                        violations.push(format!(
                            "{}:{}: forbidden usage `{pat}` in pure crate lens-hud-core",
                            path.display(),
                            line_idx + 1
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}
