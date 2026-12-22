# Recwren

Small single-exe Windows screen recorder: tray app, desktop/window/region capture, key and click overlay drawn into an MP4.
Rust + windows-rs only. Windows 10 2004+ x64.

## Layout

- `crates/core`: platform-independent logic (`#![forbid(unsafe_code)]`, no `windows` dependency).
- `crates/app`: `recwren.exe`. Windows code lives under `src/platform/`.
- `xtask`: development tasks; never shipped.
- `docs/` (git-ignored): requirements, settings mockup, technical plan. Read them before changing behavior.

## Verify

- `cargo xtask verify`: fast layer (fmt, clippy, dependency allowlist, tests, release exe size). Run before every commit.
- `cargo xtask verify --real`: real layer; needs an interactive desktop and, for final numbers, the user's machine.
- `cargo xtask verify --real --long`: adds the 10-minute audio sync and idle runs; run before a release.
- `cargo xtask dist`: builds the release exe once into `target/dist/<version>/` with its SHA-256. Release checks run on that file with `--exe`, and that same file is published.
- `cargo xtask verify --plan` shows whether the change requires the real layer; `cargo xtask doctor` checks the toolchain.

Report required layers that did not run as not run, never as passed.

## Stop and ask the user before

- Changing requirements, metric budgets (technical plan section 7), the CLI v1 contract, or the INI format version.
- Adding any dependency (the allowlist lives in `xtask`).
- Changing contract test vectors or comparison tolerances; cite the requirement that justifies the change.
- Publishing a release.

## Never

- Add auto-update, an installer, registry writes, log files, telemetry, fragmented MP4, crash resume, notification blocking, pause, countdown, autostart, or elevation by default.
- Add ffmpeg, a GUI framework, an async runtime, serde, or clap.
- Add IPC control protocols or a second test-only implementation; drive tests through the CLI and SendInput.
- Commit `docs/` or create README.md.

When the real layer finds a logic bug, add a reproducing case in `crates/core` with the fix.
