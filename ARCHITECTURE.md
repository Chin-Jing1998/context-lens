---
author: Chin_Jing1998
last_modified_by: Chin_Jing1998
revision_date: 2026-12-19
---

# Architecture

Context Lens is implemented as a pure Rust Cargo Workspace (`edition = "2024"`, `#![deny(clippy::unwrap_used)]`). Pure logic crates are statically isolated from filesystem, network, and process spawning via `cargo xtask arch-check`.

```mermaid
flowchart TD
    T["lens-types (Shared DTOs, formatting, sanitization)"]
    HC["lens-hud-core (Pure HUD logic: zero IO/net/process)"]
    HR["lens-hud-runtime (HUD runtime, O_NOFOLLOW IO, probes)"]
    LC["lens-core (Multi-client collector, pricing, SQLite ledger, active session)"]
    LW["lens-web (Leptos 0.8 CSR + Trunk WASM frontend)"]
    LS["lens-server (Axum 0.8 loopback HTTP + embedded WASM assets)"]
    CLI["lens-cli (context-lens binary: hud, serve, list, watch, desktop, codex, agy-statusline, setup)"]
    DT["lens-desktop (ContextLens native app: macOS AppKit/WKWebView + Windows Win32/WebView2)"]
    XT["xtask (arch-check, build-web, icons, build-macos-app, bundle-windows)"]

    HC --> T
    HR --> HC
    HR --> T
    LC --> T
    LW --> T
    LS --> LC
    LS --> T
    LS -. "rust-embed crates/lens-web/dist/" .-> LW
    CLI --> HR
    CLI --> LC
    CLI --> LS
    CLI --> T
    DT --> LS
    DT --> LC
    DT --> T
```

## Crate Responsibilities

| Crate | Purpose | Isolation / Runtime Boundary |
| --- | --- | --- |
| `crates/lens-types` | Shared DTOs, model metadata, sanitization, ANSI width/wrapping, OSC 8 hyperlinks, number formatting | Pure crate; zero `std::fs`, `std::net`, `std::process`, `reqwest`, `rusqlite`, or `tokio` |
| `crates/lens-hud-core` | Terminal HUD config normalization (111 keys), i18n, layout, renderers, transcript/stdin state reducers | Pure crate; statically checked by `cargo xtask arch-check` |
| `crates/lens-hud-runtime` | HUD runtime: `O_NOFOLLOW` safe reads, git/jj/auth/memory probes, transcript tailing, `doctor`/`schema`/`preview`/`set`/`report`/`install` | Runs inside `context-lens hud` |
| `crates/lens-core` | Multi-client session collectors (Claude Code, Claude Desktop, Codex, Antigravity SQLite+Protobuf, Orca SQLite/CLI/WSL), prompt window analysis, official/custom pricing, SQLite+Zstd cost ledger, active session resolver, update checker | Local read-only inspection + GitHub release check |
| `crates/lens-web` | Leptos 0.8 CSR frontend compiled to `wasm32-unknown-unknown` via Trunk into `crates/lens-web/dist/` | Strict CSP (`script-src 'self' 'wasm-unsafe-eval'`), zero inline scripts |
| `crates/lens-server` | Axum 0.8 local loopback server (`127.0.0.1`), Host/Origin/`Sec-Fetch-Site` 403 guards, 11 `/api/*` endpoints, embedded WASM static bundle | Loopback only; shared by CLI `serve` and in-process desktop shell |
| `crates/lens-cli` | Unified `context-lens` CLI executable (`hud`, `serve`, `list`, `watch`, `desktop`, `codex`, `agy-statusline`, `setup`) | Single native binary without external runtime |
| `crates/lens-desktop` | Native `ContextLens` desktop shell: macOS `objc2` AppKit/CoreGraphics/CoreText/WKWebView + Accessibility FFI; Windows Win32 layered `tiny-skia` ball/orbit + UIA + `wry` WebView2 + tray/single-instance | Hosts `lens-server` in-process; zero embedded Node.js or Electron |
| `crates/xtask` | Workspace build automation: `arch-check`, `build-web`, `icons`, `build-macos-app`, `bundle-windows` | Development and release tooling |

## Security and Isolation Guarantees

- Pure crates (`lens-types`, `lens-hud-core`) cannot depend on IO, networking, or process-spawning crates, verified on every CI run by `cargo xtask arch-check`.
- `lens-server` binds exclusively to `127.0.0.1`, enforces Host/Origin/`Sec-Fetch-Site` allowlists (HTTP 403 on violations), applies strict Content-Security-Policy without `'unsafe-inline'`, and bounds request body sizes (`64 KiB` for JSON config/telemetry, `4 MiB` for client logs).
- `lens-hud-runtime` uses `O_NOFOLLOW` / `FILE_FLAG_OPEN_REPARSE_POINT` semantics and private permissions (`0600`) when reading or writing local status snapshots and configuration files.
- Untrusted stdin, transcripts, git output, and accessibility strings are stripped of ANSI escape sequences, control characters, and bidirectional overrides before rendering.
