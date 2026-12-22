# Recwren

Windows tray screen recorder: one exe, Rust + windows-rs.

## Layout

- `crates/core`: platform-independent logic, `#![forbid(unsafe_code)]`, no `windows` dependency. Put testable logic here.
- `crates/app`: `recwren.exe`; Windows code lives under `src/platform/`.
- `xtask`: development tasks, never shipped.

## Verify

- `cargo xtask verify`: fmt, clippy, dependency allowlist, tests, release exe size. Run before every commit.
- `cargo xtask verify --plan`: whether the change needs the real layer.
- `cargo xtask verify --real [--long] [--exe <path>]`: records on an interactive desktop; needs a GPU, and an audio device for the sync check.
- `cargo xtask dist`: builds the release exe once with its SHA-256. Test that exact exe before handing it over.
- `cargo xtask doctor`: checks the toolchain.

Report layers that did not run as not run, never as passed.

## Tests

- Drive tests through the CLI and SendInput; do not add IPC control or test-only implementations.
- When the real layer finds a logic bug, add a reproducing case in `crates/core` with the fix.
