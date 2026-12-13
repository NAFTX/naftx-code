# AGENTS.md — NAFTX Code (`naftx/naftx-code`)

## Project Overview
**NAFTX Code** (`naftx`) is a native, local-first, privacy-respecting AI coding orchestrator and unified Skills/MCP manager written in Rust. It follows a strict **client/server architecture**:
- **Server (`naftxd`):** Owns all state, git worktrees, PTY/ACP agent processes, MCP stdio pools, OS keychain secrets, and SQLite storage.
- **Clients ("Renderers"):** Thin state renderers that connect to `naftxd` over WebSockets/HTTP (local `127.0.0.1` or Bring-Your-Own-Tunnel like Tailscale/Cloudflare/SSH):
  1. `naftx-desktop` (GPUI native desktop GUI)
  2. Embedded mobile PWA (`rust-embed` fallback served by `naftxd`)
  3. Future native SwiftUI (iOS) and Jetpack Compose (Android) apps via `naftx-ffi` (`uniffi`).


---

## Workspace & Crate Architecture
Rust 2024 edition Cargo workspace (`resolver = "2"`):
- `crates/naftx-core`: Pure Rust domain engine.
  - `config.rs`: Manages `~/.config/naftx/config.toml` (`telemetry_enabled = false`, `theme = "naftx-night"`).
  - `db.rs`: SQLite via `rusqlite` (`bundled`). Must use hard `DELETE` + `VACUUM` (never soft-delete flags).
  - `pty.rs`: Agent process runner (`portable-pty` + `tokio`) inside isolated `git2` worktrees.
  - `trust.rs`: Project trust policy, path normalization, and project-local agent config inspection.
  - `telemetry.rs`: Single-file (<150 lines) auditable opt-in diagnostics client.
- `crates/naftx-extensions`: Unified Agent Skills (`SKILL.md` YAML frontmatter + progressive disclosure parser, symlink/config sync across `.agents/skills/`, `~/.claude/skills/`, `~/.codex/skills/`) and MCP server manager (stdio pooling + OS keychain secret injection via `keyring`).
- `crates/naftx-protocol`: FFI-safe `serde` message protocol (plain `struct`s and `enum`s—no raw lifetimes or trait objects in public API) + `axum` HTTP/WebSocket server bound strictly to `127.0.0.1` with QR-code pairing tokens and `rust-embed` mobile PWA fallback.
- `crates/naftx-ffi`: Thin `uniffi` (`0.32`, proc-macro mode, no `.udl` file) bindings crate (`crate-type = ["staticlib", "cdylib", "lib"]`) exposing `naftx-protocol` client methods to Swift/Kotlin.
- `crates/naftx-desktop`: Native desktop client on the official GPUI (`gpui` + `gpui_platform`, with its own small widgets in `src/ui/`) that connects to `naftxd` (auto-spawning it locally if not running). Must **never** access `git2`, `portable-pty`, `rusqlite`, or `keyring` directly—all mutations go through `naftx-protocol`.
- `crates/naftx-cli`: `clap` binary named `naftx` (`naftx .`, `naftx daemon`, `naftx mcp`, `naftx skill`, `naftx pair`, `naftx trust`).

---

## Non-Negotiable Privacy & Security Invariants
1. **Zero Telemetry by Default:** `telemetry_enabled` defaults to `false`. Zero DNS lookups or HTTP calls may occur on startup unless `config.telemetry_enabled == true` AND `DO_NOT_TRACK != "1"`.
2. **No Cross-Tool Auth Scraping:** Never read `~/.claude`, `~/.codex`, or external credential files to fingerprint users. Local diagnostic IDs must use a freshly generated random UUIDv4 inside `~/.config/naftx/` combined with a daily rotating salt.
3. **Hard Deletion:** Deleting a thread or message must execute a real SQLite `DELETE` and `VACUUM` so deleted data does not persist on disk.
4. **Localhost-Only Binding:** `naftxd` binds only to `127.0.0.1` by default. Remote mobile access relies on Bring-Your-Own-Tunnel (Tailscale, Cloudflare Tunnel, SSH) paired with QR-exchanged session tokens.
5. **Keychain Secrets:** MCP server API keys/tokens live in the OS keychain (`keyring`), injected into child process `env` only at spawn time—never written to plaintext config files.
6. **Explicit Project Trust:** Every project must be explicitly trusted by a local client before any agent or terminal session may start in it (enforced in `naftx-core` against the canonical source project root; worktrees under `<home>/worktrees` map to their source project). Config inspection reads only files inside the project root, paired devices cannot grant or revoke trust, and revoking trust executes a hard `DELETE` + `VACUUM`.

---

## Visual & UI Guidelines (`naftx-desktop`)
- **Default Theme (`naftx-night`):**
  - Base background: `#08080a`
  - Elevated panels/sidebars: `#111116`
  - Borders/dividers: `#1f1f28`
  - Primary neon-pink accent: `#ec4899` (hover/highlight: `#f472b6`)
- **First-Boot Onboarding:** Display a non-intrusive modal with two equally weighted choices: **[Share Anonymous Diagnostics]** and **[Keep Disabled]**. Persist the choice immediately and never re-prompt.

---

## Coding & Verification Standards
- Prefer small, focused modules with explicit error types (`thiserror` in library crates, `anyhow` in CLI/desktop binaries).
- Before finishing any task, verify:
  - `cargo fmt --check`
  - `cargo clippy --workspace -- -D warnings`
  - `cargo test --workspace`
