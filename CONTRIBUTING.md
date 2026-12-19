---
author: Chin_Jing1998
last_modified_by: Chin_Jing1998
revision_date: 2026-12-19
---

# Contributing

Thanks for contributing to Context Lens. This repository is a pure Rust workspace optimized for deterministic testing and fast native execution.

## Scope

The default terminal HUD stays a compact local statusline. New display options stay opt-in unless fixing an incorrect default.

We will not accept:

- `extra-cmd` in `config.json`, or raw multiline extra-cmd output. The command stays on argv behind `CONTEXT_LENS_ALLOW_EXTRA_CMD`.
- Per-window `timeFormat` knobs. Use `display.timeFormat`.
- Per-metric color slots beyond the existing `colors.*` keys.
- Timer-based fade for Skills or MCP. Use `showTools`, `showSkills`, and `showMcp`.
- A hardcoded catalog of Anthropic-compatible proxies. Use `display.providerName`.
- OS disk or other system gauges. Use `extra-cmd`.
- HUD-side guesses for advisor or multi-iteration context double-count, or for local models that omit `context_window`. Those require same-invocation stdin fixtures.

## Development

Prerequisites: Rust (`rust-toolchain.toml`), `wasm32-unknown-unknown` target, and `trunk`.

```bash
cargo xtask build-web
cargo xtask arch-check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

`crates/lens-hud-runtime/tests/golden_parity.rs` compares rendered output byte-for-byte against `tests/golden/expected.txt`, and `corpus_parity.rs` checks all fixtures in `tests/corpus/`. Keep tests deterministic by pinning timestamps and using isolated temporary directories.

## Pull Requests

- Keep changes focused and describe both the problem and the fix.
- Add tests for behavior changes, or explain why they are not needed.
- Treat text from stdin, transcripts, git, accessibility APIs, and config files as untrusted: sanitize it before rendering.
- Update both `README.md` and `README.zh.md` whenever a terminal HUD config key is added or renamed.
- Do not commit generated artifacts under `target/`, `crates/lens-web/dist/`, or `desktop/build/`.

Releases are cut by maintainers; see [RELEASING.md](RELEASING.md).
