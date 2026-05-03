# Claude Code Backup

If you've spent hours customizing your `~/.claude` — slash commands, project memories, settings, plans, scripts — you don't want to lose any of it to a disk failure, a botched migration, or an accidental `rm -rf`. This is a small, native tray app that backs it up daily, shows green/red health at a glance, and lets you restore with one click.

> Status: **v0.1, alpha.** Tested on macOS 13+ and Windows 11 (x86_64 + ARM64). Feedback and PRs very welcome — see [Contributing](#contributing) for the easiest paths in.

![Settings window on Windows 11](screenshots/windows/02-settings-window-zoomed.png)

*Settings window on Windows 11 ARM (native build). The status dot is gray because no destination is configured yet — pick one in the Backup folder field.*

## What it backs up

A deliberate whitelist — caches, sessions, history, and other ephemeral state are excluded since they're regenerated on first launch in a fresh install:

- `~/.claude/CLAUDE.md` — your global personal instructions
- `~/.claude/settings.json`, `settings.local.json`, `keybindings.json`
- `~/.claude/commands/` — your custom slash commands
- `~/.claude/plans/` — saved plan files
- `~/.claude/scripts/` — your shell helpers
- `~/.claude/projects/*/memory/` — every project's auto-memory directory

It deliberately **does not** include caches, sessions, history, telemetry, or any other ephemeral state — those are regenerated on first launch in a fresh install and would only bloat the archive.

## Features

- **Tray icon health indicator** — green for healthy, red for anything needing attention. Hover for status + destination path.
- **Daily scheduled backup** while the app is running, at a time you choose. If the machine is asleep at the scheduled time, the backup runs whenever you next wake it.
- **Manual backup / restore** from the tray menu or the Settings window.
- **Restore preview** — see what's inside an archive (top-level entries + size) before clicking Restore.
- **Reveal in Finder / Explorer** — jump from the Archives list to the file with one click.
- **Auto-launch at login** — opt-in, native (LaunchAgent on macOS, Run-key on Windows).
- **Native notifications** when the status flips red, debounced so you don't get spammed.
- **Optional encryption** — set a passphrase and archives are written as `.tar.gz.age` (passphrase-encrypted via [age](https://github.com/FiloSottile/age)).
- **Auto-detect username on restore** — rewrites `-Users-OLD-Projects-*` directories to `-Users-NEW-*` so memory loads under your current account.
- **Retention pruning** — keeps the last *N* daily archives; never auto-prunes manuals.
- **Activity tab** — last 50 backup runs at a glance.
- **Single-instance** — double-launching surfaces the existing window instead of starting a duplicate.
- **Native binaries** — ~5 MB, no Electron, no runtime to install on macOS.

## Archive format

Archives are plain gzipped tarballs:

- `claude-config-YYYY-MM-DD.tar.gz` for dailies
- `claude-config-manual-YYYY-MM-DD-HHMMSS.tar.gz` for manual backups

Recoverable with `tar -xzf` from any shell, no special tooling required. The log at `<destination>/logs/backup.log` is plain text.

If you turn on the optional passphrase, archives become `claude-config-…tar.gz.age` (passphrase-encrypted with [age](https://github.com/FiloSottile/age)). Decrypt with `age -d -p` and pipe into `tar -xzf` if you ever need to recover without the app.

## Install

### macOS

Until signed releases ship, build from source:

```bash
git clone https://github.com/ejuden/claude-code-backup.git
cd claude-code-backup/src-tauri
cargo install tauri-cli --version "^2.0" --locked
cargo tauri build
```

The bundled `.app` lands at `src-tauri/target/release/bundle/macos/Claude Code Backup.app`. Drag it to `/Applications`. On first launch, macOS Gatekeeper will warn — right-click → Open the first time to bypass.

### Windows

```powershell
git clone https://github.com/ejuden/claude-code-backup.git
cd claude-code-backup\src-tauri
cargo install tauri-cli --version "^2.0" --locked
cargo tauri build
```

The MSI lands at `src-tauri\target\release\bundle\msi\`. Double-click to install. SmartScreen will warn until releases are signed — click "More info" → "Run anyway".

### Prerequisites for building

- **Rust** 1.77 or newer (`rustup default stable`)
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)
- **Windows:** Visual Studio Build Tools 2022 with the "Desktop development with C++" workload, plus Microsoft Edge WebView2 (already on Windows 11 by default)

## Configuration

First launch auto-opens the Settings window because no destination is configured yet. Pick:

- **Source folder** — defaults to `~/.claude`. Almost no one needs to change this.
- **Backup folder** — required. Pick a synced folder (Dropbox, iCloud, OneDrive) or an external drive. Archives and logs land here.
- **Daily time** (24-hour) and **retention** (default 30 days)
- **Stale threshold** — hours after which the icon goes red if the latest backup is too old (default 25h)
- **Refresh interval** — how often the tray icon re-checks (default 5 min)
- **Launch at login** (optional) — auto-start with the OS so you don't have to remember to relaunch.
- **Notify when status goes red** (default on) — fire a native notification on the Ok → Warn transition.
- **Encryption passphrase** (optional) — when set, archives are encrypted with `age`. Lose this and you cannot restore.

Settings persist to:

| OS | Path |
|---|---|
| macOS | `~/Library/Application Support/ClaudeCodeBackup/settings.json` |
| Windows | `%APPDATA%\ClaudeCodeBackup\settings.json` |
| Linux | `~/.config/ClaudeCodeBackup/settings.json` |

## Architecture

```
ClaudeCodeBackup/
├── src-tauri/              # Tauri 2.0 + Rust backend
│   ├── Cargo.toml
│   ├── tauri.conf.json
│   ├── capabilities/
│   ├── icons/
│   └── src/
│       ├── main.rs         # tray, menu, scheduler, Tauri commands
│       ├── lib.rs
│       ├── settings.rs     # JSON-backed Settings struct
│       ├── backup.rs       # archive create / list / prune / restore
│       ├── log.rs          # backup.log read/append/parse
│       └── monitor.rs      # health check that drives the tray color
│   └── tests/
│       └── integration.rs  # full round-trip test
├── frontend/               # static HTML/CSS/JS settings panel
└── .github/workflows/ci.yml
```

All non-Tauri logic lives in the library crate so it's testable without a GUI runtime. There is no frontend build step — the settings window is plain HTML/CSS/vanilla JS that calls `window.__TAURI__.core.invoke(...)` to reach Rust commands.

## Development

```bash
cd src-tauri

# Watch mode (loads frontend from disk, hot-reloads Rust on save).
cargo tauri dev

# Run the test suite.
cargo test

# Build a release binary without bundling (fastest iteration).
cargo build --release
./target/release/claude-code-backup
```

The library is fully testable on its own:

```bash
cargo test --lib                 # unit tests only
cargo test --tests               # integration tests only
cargo test                       # everything
```

## How the scheduler decides when to back up

When the app launches and every `refresh_interval_minutes` thereafter, the monitor thread asks: *"Has today's daily backup happened yet?"*

- If today's `claude-config-YYYY-MM-DD.tar.gz` already exists → skip
- If we're past today's scheduled time AND no backup exists today → run one, log it, prune
- Otherwise → wait

This means: if your machine is asleep at 3am, the scheduled backup runs whenever you next wake the machine and the app refreshes — you won't permanently miss a day.

## What it does NOT do (yet)

- No auto-update mechanism (download new releases manually for now)
- No code signing on either platform — Gatekeeper / SmartScreen warnings are expected
- No cloud-bucket destinations (S3 / GCS / R2) — pick a synced local folder (Dropbox, iCloud, OneDrive) or external drive. The app does *not* abstract the destination, by design — keeping the binary small and dependency-free is a feature.
- No GUI for inspecting individual archive contents (use Finder / Explorer, or the built-in Restore Preview)
- The legacy launchd / Task Scheduler job (if you previously installed one) is left alone — disable it manually if you want this app to be the sole backup driver

## Contributing

PRs welcome. The codebase is small (~2500 lines of Rust + ~400 lines of HTML/JS/CSS) and fully tested. The bar is low: clone, change, `cargo test`, open a PR. See [CONTRIBUTING.md](CONTRIBUTING.md) for the conventions.

### Contributing with Claude Code

This project ships with a [`CLAUDE.md`](CLAUDE.md) at the repo root that briefs Claude Code on the architecture, the load-bearing format choices ("Don't touch" rules), and the project's conventions. If you have [Claude Code](https://claude.ai/code) installed:

```bash
git clone https://github.com/ejuden/claude-code-backup.git
cd claude-code-backup
claude
```

Then you can ask in plain English: *"Add a 'Test backup' button to the Archives tab that does a dry-run without writing"* or *"Linux autostart isn't supported yet — wire it up via `tauri-plugin-autostart`."* The CLAUDE.md tells Claude what's safe to change, what to leave alone, and how to verify the change. After it's done, review the diff, run `cargo test`, and open a PR.

### Good first contributions

Smaller-scoped pickups, in roughly increasing order of effort:

- **Linux native notifications** — `tauri-plugin-notification` may need `libnotify` glue; verify on Ubuntu / Fedora.
- **Linux autostart** — XDG `.desktop` entry under `~/.config/autostart/`; the `tauri-plugin-autostart` crate may already handle this.
- **"Test backup" dry-run button** — runs through the backup logic without actually writing the archive, surfaces what *would* be included and the estimated size.
- **Open-archive-with-default-app button** — for unencrypted archives, let users open with their archive viewer (Finder Preview, 7-Zip, etc.).
- **Settings import / export** — round-trip the `settings.json` for moving between machines.
- **Localization** — currently English only; the strings are all in `frontend/index.html` and a few in `main.rs` for the tray menu.

### Bigger projects (open an issue first to discuss)

- Cloud-bucket destinations (S3, GCS, R2) — would need a `Destination` abstraction across `backup.rs` / `monitor.rs` / `log.rs` and probably bumps the binary past 10 MB.
- Differential / incremental backups (currently every backup is a full archive).
- Auto-update mechanism (Sparkle on macOS, custom on Windows).
- Code signing on both platforms.

## License

MIT — see [LICENSE](LICENSE).

## Credits

Built on [Tauri 2.0](https://tauri.app), [chrono](https://crates.io/crates/chrono), [tar-rs](https://crates.io/crates/tar), [flate2](https://crates.io/crates/flate2), and [age](https://github.com/FiloSottile/age).
