# CLAUDE.md

Project context for Claude Code (claude.ai/code) — and for any human contributor who wants the same orientation. The "Don't touch" section in particular is load-bearing for both audiences.

## What this is

Cross-platform Tauri 2.0 tray app (Rust + vanilla HTML/JS) that backs up `~/.claude` on a daily schedule and reports health from the menu bar (macOS) or system tray (Windows). v0.1, alpha. ~1500 lines of Rust + ~300 lines of HTML/JS/CSS.

## Common commands

All commands run from `src-tauri/`:

```bash
cargo tauri dev              # hot-reload dev mode (frontend served from disk)
cargo tauri build            # full release bundle (.app/.dmg on mac, .msi/.exe on Windows)
cargo build --release        # binary only, no installer — fastest iteration
cargo test                   # everything (24 unit + 1 integration)
cargo test --lib             # unit tests only
cargo test --tests           # integration tests only
cargo test <name>            # single test by substring match
```

First-time-only: `cargo install tauri-cli --version "^2.0" --locked`.

## Architecture

```
src-tauri/src/
  lib.rs          # re-exports backup/log/monitor/settings as a library crate
  main.rs         # ONLY Tauri wiring: tray, menus, scheduler thread, #[tauri::command]s
  backup.rs       # archive create / list / prune / restore + username remap
  log.rs          # backup.log read/append/parse
  monitor.rs      # health check that drives the tray icon color
  settings.rs     # JSON-backed Settings struct + validation
frontend/         # static HTML/CSS/vanilla JS (NO build step) — calls window.__TAURI__.core.invoke()
```

**Lib/bin split is load-bearing.** Everything testable lives in the library crate (`claude_code_backup_lib`). `main.rs` only handles Tauri runtime concerns. When adding logic, default to a lib module — don't put business code in `main.rs`.

**`crate-type = ["rlib"]` only** in `Cargo.toml`. Adding `staticlib`/`cdylib` (which Tauri 2 mobile targets normally need) causes the bin's test target to link duplicate symbols and breaks `cargo test`. See commit `f337f97`. If mobile support is ever added, this needs revisiting.

## Don't touch

These are deliberate, byte-compatible choices so archives round-trip with plain `tar` / `gzip` for emergency recovery without the app. Changing any silently breaks `tar -xzf`-from-archive recovery:

- **Archive naming:** `claude-config-YYYY-MM-DD.tar.gz` (daily) / `claude-config-manual-YYYY-MM-DD-HHMMSS.tar.gz` (manual), with optional `.age` suffix when encrypted. `ArchiveKind::from_filename` pattern-matches on these prefixes — changing them breaks classification of existing archives in users' destination dirs.
- **Tar prefix:** every entry is stored under a synthetic `.claude/` root (see `create_backup` in `backup.rs`). Restore looks for that prefix and refuses archives without it.
- **Whitelist** in `included_relative_paths` (`backup.rs`): `CLAUDE.md`, `settings.json`, `settings.local.json`, `keybindings.json`, `commands/`, `plans/`, `scripts/`, plus every `projects/*/memory/` subdir. Anything else under `~/.claude` (caches, sessions, history, telemetry) is intentionally skipped — adding new entries here changes the size and contents of every future archive.
- **Log format:** `[YYYY-MM-DD HH:MM:SS] OK|FAIL[ (manual)]: message` at `<dest>/logs/backup.log`. `parse_line` and the Activity tab UI both depend on this exact shape — changing it breaks reading existing log files.

## Scheduler model

Lazy / catch-up rather than a real cron. The monitor thread (in `main.rs::spawn_monitor_loop`) wakes every `refresh_interval_minutes` and asks: *"Is `now >= today's scheduled time`, AND does no `claude-config-YYYY-MM-DD.tar.gz` exist for today?"* If yes, run a backup. Consequences:

- Sleeping past 3 AM doesn't permanently miss the backup — it runs on the next wake.
- Same-day re-runs **overwrite** the daily archive (manual archives never overwrite — they get a unique timestamp).
- Daily archives are eligible for `prune_daily(keep)`. Manual archives are **never** auto-pruned.

## House rules (from CONTRIBUTING.md)

- New behavior in `backup.rs`/`monitor.rs`/`log.rs`/`settings.rs` lands with unit tests in the same file. End-to-end behavior lands in `tests/integration.rs`.
- **No `.unwrap()` outside tests.** Use `?` and `anyhow::Result` for fallible code. Tauri commands return `Result<_, String>` — convert with `.map_err(|e| e.to_string())`.
- **No new heavy dependencies without discussion.** A 10 MB tray app is a feature.
- **Cross-platform by default.** If a function uses `cfg(target_os = "...")`, comment why and provide an alternative for the other platforms.
- The Tauri layer (tray, menus, scheduler) is **not** covered by automated tests in v0.1 — manually verify tray changes by running `cargo tauri dev`.

## CI

`.github/workflows/ci.yml` runs `cargo test` on macOS / Windows / Ubuntu, then bundles for four targets: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc` (Windows-on-ARM uses the `windows-11-arm` runner). Linux installs `libgtk-3-dev` / `libwebkit2gtk-4.1-dev` / `libayatana-appindicator3-dev` etc. before building. PRs build with `--no-bundle`; pushes to `main` produce uploadable artifacts.

## Settings persistence

`Settings::config_path()` resolves to OS-standard config dirs via the `dirs` crate:
- macOS: `~/Library/Application Support/ClaudeCodeBackup/settings.json`
- Windows: `%APPDATA%\ClaudeCodeBackup\settings.json`
- Linux: `~/.config/ClaudeCodeBackup/settings.json`

`destination_dir` is empty-`PathBuf` until the user picks one — that's the "first run" signal that auto-opens the settings window in `main.rs::setup`.
