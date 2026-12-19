---
author: Chin_Jing1998
last_modified_by: Chin_Jing1998
revision_date: 2026-12-19
---

# CLAUDE.md

This file provides guidance for working in the Context Lens Rust repository.

## Project Overview

Context Lens is a pure Rust multi-client context, usage, cost, and activity monitor for Claude Code, Claude Desktop, Codex, Antigravity (`agy`), and Orca. It ships as a single native CLI (`context-lens`) and native desktop applications (`ContextLens` on macOS and Windows) with an embedded Leptos WASM detail interface.

## Build & Verification Commands

```bash
cargo xtask arch-check                 # Verify pure-crate IO/net/process isolation
cargo xtask build-web                  # Build crates/lens-web WASM assets via Trunk
cargo test --workspace                 # Run all unit, golden parity, corpus, API, CLI, and desktop tests
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --manifest-path crates/lens-web/Cargo.toml --target wasm32-unknown-unknown -- -D warnings
cargo fmt --all -- --check
```

### Desktop Packaging

```bash
# macOS (Apple Silicon / Intel)
cargo xtask build-macos-app
"desktop/build/Context Lens.app/Contents/MacOS/ContextLens" --self-test
codesign --verify --deep --strict "desktop/build/Context Lens.app"

# Windows (x64, run on Windows with MSVC + NSIS)
cargo xtask bundle-windows
```

### CLI Entrypoints

```bash
cargo run -p lens-cli -- --help
cargo run -p lens-cli -- list --json
cargo run -p lens-cli -- watch --once --json
cargo run -p lens-cli -- serve --port 47831
cargo run -p lens-cli -- hud doctor
cargo run -p lens-cli -- setup inspect --shell posix
```

## Architecture Rules

- Keep `crates/lens-types` and `crates/lens-hud-core` completely pure (no `std::fs`, `std::net`, `std::process`, `reqwest`, `rusqlite`, `tokio`).
- Workspace lints forbid `.unwrap()` (`unwrap_used = "deny"`). Use explicit error handling or `.expect(...)` only inside tests.
- Never add `'unsafe-inline'` to `lens-server` CSP headers or inline `<script>` blocks to `crates/lens-web/index.html`.
- Keep all 111 terminal HUD config keys documented in both `README.md` and `README.zh.md` (`readme_options` test checks full parity).
- Formal UI copy follows `AGENTS.md`: display only core metrics, categories, required field names, and controls without explanatory disclaimers.
