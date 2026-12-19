---
author: Chin_Jing1998
last_modified_by: Chin_Jing1998
revision_date: 2026-12-19
---

# Releasing

Context Lens distributes native macOS (`Context Lens.app` ZIP) and Windows (`setup.exe` / `portable.exe`) desktop packages alongside the unified `context-lens` CLI and Claude Code plugin metadata.

## Release Checklist

1. Update release versions consistently across:
   - `Cargo.toml` (`[workspace.package].version`)
   - `crates/lens-web/Cargo.toml`
   - `.claude-plugin/plugin.json`
   - `.claude-plugin/marketplace.json`
   - `CHANGELOG.md`
2. Verify build and tests:
   ```bash
   cargo xtask arch-check
   cargo xtask build-web
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo clippy --manifest-path crates/lens-web/Cargo.toml --target wasm32-unknown-unknown -- -D warnings
   cargo test --workspace
   ```
3. Build platform bundles and verify checksums:
   - macOS: `cargo xtask build-macos-app` (or `--notarize` with Developer ID credentials), then run `--self-test` and `codesign --verify --deep --strict "desktop/build/Context Lens.app"`.
   - Windows: `cargo xtask bundle-windows` on `windows-latest`, then run `ContextLens.exe --smoke-test`.
4. Commit and tag:
   - `git tag vX.Y.Z`
5. Publish:
   - Push the tag to trigger `.github/workflows/release.yml` and attach platform packages plus `SHA256SUMS.txt`.
