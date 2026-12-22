# Repository Guidelines

## Project Structure & Module Organization

This Rust 2021 workspace implements a manual, peer-to-peer clipboard bridge over Tailscale.

- `crates/peercarry-core/src/`: shared models, redb storage (`store/`), transfer engine (`engine/`) and durable transfer queue (`transfer_jobs/`), HTTP client (`client/`) and server (`server/`), configuration, desktop settings (`desktop_settings/`), synced notebooks (`notebook/`, `notebook_sync/`), AI monitoring (`ai_monitor/`), and peer discovery. Platform clipboard adapters live in `src/clipboard/`.
- `crates/peercarry-cli/src/`: the `peercarry` command-line application (`args.rs`, `backend.rs`, `commands/`, `service/`, `ai.rs`).
- `crates/peercarry-tray/src/`: desktop tray application (`main.rs`, `state.rs`, `menu.rs`, `window.rs`, `worker.rs`, `quick_panel.rs`, `auto_update.rs`, `i18n.rs`).
- Supporting workspace crates: `crates/peercarry-updater/` (signed update checker/stager), `crates/peercarry-automation/`, `crates/peercarry-login-assist/`, and `crates/peercarry-vault/`.
- Embedded desktop UI assets in `crates/peercarry-core/`: `timeline.html`, `timeline.css`, `timeline/*.js`, `notebook.js`, `notebook/*.js`, `notebook.css`, `quick.html`, `transfer-center.js`, `ui-locale.js`, `device-preferences.js`; concatenated at compile time with no separate frontend build.
- Companion clients and deployment configs live in `apps/` (`apps/mobile`, `apps/login-assist-browser`) and `deploy/`.
- Tests live in inline Rust modules, `crates/*/tests/`, `scripts/tests/*.test.cjs`, and `scripts/release/test_*.py`. `target/` contains generated build artifacts and is ignored.

## Build, Test, and Development Commands

Run commands from the repository root:

- `cargo build --release`: build workspace applications into `target/release/`.
- `cargo build -p peercarry-cli`: build only the CLI.
- `cargo run -p peercarry-cli -- --help`: inspect CLI options.
- `cargo run -p peercarry-cli -- serve`: start the daemon.
- `cargo run -p peercarry-tray`: launch the tray with its embedded service.
- `cargo test --workspace`: run all Rust workspace tests.
- `cargo fmt --all -- --check`: check Rust formatting.
- `cargo clippy --workspace --all-targets -- -D warnings`: verify zero Rust/Clippy lint diagnostics.
- `node --test scripts/tests/*.test.cjs`: run embedded desktop Web UI tests.
- `python3 -m unittest discover -s scripts/release -p 'test_*.py'`: run release packaging/manifest tests.

Use stable Rust; Windows requires MSVC and Visual Studio build tools. Linux tray builds require GTK, libxdo, and WebKitGTK development libraries listed in `README.md`. Cross-device checks require authenticated Tailscale peers. Avoid simultaneous daemon/tray instances sharing one redb store.

## Coding Style & Naming Conventions

Use rustfmt defaults, four-space Rust indentation, `snake_case` functions/modules, `PascalCase` types, and `SCREAMING_SNAKE_CASE` constants. Keep shared behavior in core and OS-specific code behind target configuration. Follow existing error types and tracing patterns. Update both supported languages when changing tray labels.

## Testing Guidelines

Use Rust's built-in `#[test]` harness within `#[cfg(test)] mod tests` or `tests/` integration files, and Node's built-in `node:test` runner under `scripts/tests/`. Name tests after behavior, such as `same_text_fingerprints_equal`. Run focused checks with `cargo test -p peercarry-core`. No numeric coverage threshold is configured. Add regression tests for changed behavior; report manual clipboard, tray, and peer-transfer checks separately, including untested platforms.

## Commit & Pull Request Guidelines

History mixes descriptive subjects with `feat:`, `feat(core):`, and `chore:` prefixes; prefer these prefixes with concise, specific subjects. PRs should describe behavior changes, link applicable issues, list validation and platform limitations, and include screenshots for timeline/tray changes.

## Security & Architecture Constraints

Preserve explicit capture/pull actions: receiving an entry must not automatically overwrite the clipboard. Keep large payloads fetched on demand. Preserve loopback restrictions on sensitive endpoints and entry-based file access. Never commit authentication tokens, clipboard contents, or local databases.
