# Changelog

## v0.1.0 — Initial release

Cross-platform tray app that backs up `~/.claude` on a daily schedule and reports health from the menu bar (macOS) or system tray (Windows).

### Features

- **Tray icon health indicator** — green for healthy, red for stale / failed / low disk / not configured. Single icon per session, hover for status + destination path.
- **Daily scheduled backup** while the app is running, at a user-chosen time. Catch-up logic runs the backup whenever the machine wakes if the scheduled time was missed.
- **Manual backup and restore** from the tray menu or settings window.
- **Restore preview** — see the top-level entries (and total size per dir) inside an archive before committing to a restore.
- **Reveal in Finder / Explorer** — jump from the Archives list to the file in the OS file manager with one click.
- **Auto-launch at login** — opt-in, wired through the platform's native autostart (LaunchAgent on macOS, registry Run key on Windows).
- **Native notifications** when the status flips Ok → Warn (debounced; only fires on the edge, not on every refresh).
- **Optional encryption** — when a passphrase is set, archives are written as `.tar.gz.age` (passphrase-encrypted via `age`). Restore detects the extension and decrypts. Lose the passphrase, lose the archive.
- **Auto-detect username on restore** — rewrites `-Users-OLD-Projects-*` directories to `-Users-NEW-*` so memory loads under the current account when restoring across machines.
- **Retention pruning** — keeps the last *N* daily archives; never auto-prunes manuals.
- **Single shared log** at `<destination>/logs/backup.log`, plain text.
- **Activity tab** — last 50 backup runs at a glance (timestamp, OK/FAIL, manual flag, message).
- **Single-instance enforcement** — double-launching surfaces the existing window instead of starting a duplicate.
- **Destination writability check** — a probe write at save time catches paused Dropbox / OneDrive, offline drives, broken perms before 3 AM.
- **Free-space warning** — flags low headroom at the destination filesystem.

### What it does NOT do

- No auto-update mechanism — download new releases manually.
- No code signing on either platform — Gatekeeper / SmartScreen will warn on first launch.
- No cloud-bucket destinations (S3 / GCS / R2) — pick a synced local folder (Dropbox, iCloud, OneDrive) or external drive.
- No GUI for inspecting individual archive contents (use Finder / Explorer).
- The legacy launchd / Task Scheduler job (if you previously installed one) is left alone — disable it manually if you want this app to be the sole backup driver.

### Tested on

- macOS 13+ (Apple Silicon — universal builds via CI)
- Windows 11 (x86_64 and aarch64)

### Test coverage

- 28 unit tests covering archive create / list / prune / restore (encrypted and plain), log parsing, health computation, settings serialization + writability probe, username remapping, archive preview.
- 1 integration test covering full filesystem round-trip with a synthetic `.claude` tree.
- CI runs the suite on macOS, Windows (x64 + ARM64), and Linux.
