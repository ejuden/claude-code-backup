# Contributing

Thanks for considering a contribution. The bar is low and the codebase is small — clone, change, `cargo test`, open a PR.

## Quick start

```bash
git clone https://github.com/ejuden/claude-code-backup.git
cd claude-code-backup/src-tauri
cargo install tauri-cli --version "^2.0" --locked   # one-time
cargo test            # 28 unit + 1 integration, all should pass
cargo tauri dev       # runs the app with hot reload
```

## Working with Claude Code

This project is deliberately Claude-Code-friendly. The repo's [`CLAUDE.md`](CLAUDE.md) briefs Claude on the architecture, the format-compatibility rules ("Don't touch" section), and the project's conventions. To contribute via Claude:

```bash
cd claude-code-backup
claude
```

Then describe the change in plain English. Claude will read CLAUDE.md, follow the conventions, write tests, and run them. Review the diff, push, open the PR. Mention "drafted with Claude Code" in the PR description if you want — it's not required, but reviewers find it helpful to know which parts to look at extra carefully.

## Project layout

- `src-tauri/src/` — all the logic. The library crate (`lib.rs`) holds everything that doesn't need a Tauri runtime; `main.rs` only handles tray, menus, scheduler, and Tauri command wiring.
- `src-tauri/tests/integration.rs` — full filesystem round-trip test (real archives, real disk).
- `frontend/` — the settings panel. Plain HTML/CSS/vanilla JS, no build step. The Tauri runtime injects `window.__TAURI__` for `invoke()` and `listen()`.
- `screenshots/` — committed product imagery referenced from the README.

## House rules

- **Tests for new logic.** New behavior in `backup.rs`, `monitor.rs`, `log.rs`, or `settings.rs` should land with unit tests in the same file. New end-to-end behavior should land with an integration test.
- **No new heavy dependencies without discussion.** A 10 MB tray app is a feature.
- **No `.unwrap()` outside tests.** Use `?` and `anyhow::Result` for fallible code; surface user-friendly messages from Tauri commands as `Result<_, String>`.
- **Cross-platform code by default.** If a function uses `cfg(target_os = "...")`, comment why and provide an alternative for the other platforms.
- **The "Don't touch" section in [CLAUDE.md](CLAUDE.md)** — archive naming, tar prefix, log format, file whitelist. Changing any of these silently breaks recovery from existing archives. If you have a strong reason to change one, open an issue first.

## Sending a PR

1. Open an issue first for anything substantial — saves you wasted work if I have a different design in mind.
2. Fork, branch, make the change, add tests, run `cargo test`.
3. Keep commits focused. Don't bundle a refactor and a feature in one commit.
4. Use the PR template — it asks for the *why* (the diff is the *what*) and a brief test plan.

## What's tested vs. what isn't

Unit + integration tests cover all of the non-Tauri logic — backup creation, archive listing, retention, restore (encrypted and plain), log parsing, health computation, settings serialization + writability, path encoding. CI runs on macOS, Windows (x64 + ARM64), and Ubuntu.

The Tauri-specific code (tray, menus, scheduler thread, notification firing, autostart, single-instance) is *not* covered by automated tests. Manual testing is expected for changes there. If you can think of a sensible way to integration-test the tray, please open an issue.
