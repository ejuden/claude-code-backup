//! User-configurable settings, persisted to a JSON file in the OS-standard
//! application config directory.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    /// Source directory to back up. Defaults to `~/.claude` on the current user.
    pub source_dir: PathBuf,

    /// Destination directory where archives are written.
    /// Empty `PathBuf` means "not configured yet" — UI must prompt on first launch.
    pub destination_dir: PathBuf,

    /// 24-hour clock; backup runs at this time daily while the app is running.
    pub schedule_hour: u8,
    pub schedule_minute: u8,

    /// Number of daily archives to keep before pruning.
    pub retention_days: u32,

    /// Hours after which a missing daily archive flips the icon to red.
    pub stale_threshold_hours: u32,

    /// Tray-icon refresh cadence in minutes.
    pub refresh_interval_minutes: u32,

    /// Run a backup at app launch if the most recent archive is older than
    /// `stale_threshold_hours`. Off by default to avoid surprise I/O on login.
    pub catch_up_on_launch: bool,

    /// Launch the app at OS login. Wired through tauri-plugin-autostart.
    #[serde(default)]
    pub auto_launch: bool,

    /// Fire a native notification when health flips Ok → Warn (the icon turning
    /// red is otherwise easy to miss). Defaults on.
    #[serde(default = "default_true")]
    pub notify_on_red: bool,

    /// If set, archives are encrypted with this passphrase via `age` and
    /// written as `.tar.gz.age`. Restore requires the same passphrase. Empty
    /// string means no encryption.
    #[serde(default)]
    pub encryption_passphrase: String,
}

fn default_true() -> bool { true }

impl Default for Settings {
    fn default() -> Self {
        let source_dir = dirs::home_dir()
            .map(|h| h.join(".claude"))
            .unwrap_or_default();

        Self {
            source_dir,
            destination_dir: PathBuf::new(),
            schedule_hour: 3,
            schedule_minute: 0,
            retention_days: 30,
            stale_threshold_hours: 25,
            refresh_interval_minutes: 5,
            catch_up_on_launch: false,
            auto_launch: false,
            notify_on_red: true,
            encryption_passphrase: String::new(),
        }
    }
}

impl Settings {
    /// Returns the OS-standard path where settings.json lives.
    /// Mac:     ~/Library/Application Support/ClaudeCodeBackup/settings.json
    /// Windows: %APPDATA%\ClaudeCodeBackup\settings.json
    /// Linux:   ~/.config/ClaudeCodeBackup/settings.json
    pub fn config_path() -> Result<PathBuf> {
        let dir = dirs::config_dir()
            .context("could not resolve OS config directory")?
            .join("ClaudeCodeBackup");
        Ok(dir.join("settings.json"))
    }

    /// Load settings from disk. Returns `Settings::default()` if the file is
    /// missing — that's the first-run case and the caller is expected to
    /// prompt the user for a destination directory.
    pub fn load() -> Result<Self> {
        let path = Self::config_path()?;
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let s: Self = serde_json::from_str(&text)
            .with_context(|| format!("parsing {}", path.display()))?;
        Ok(s)
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::config_path()?;
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self)?;
        fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    /// Validate the user-supplied configuration. Returns a human-readable
    /// list of problems; empty Vec means "ready to run".
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();

        if self.destination_dir.as_os_str().is_empty() {
            issues.push("Destination directory is not set.".into());
        } else if !self.destination_dir.exists() {
            issues.push(format!(
                "Destination directory does not exist: {}",
                self.destination_dir.display()
            ));
        } else if let Err(e) = probe_writable(&self.destination_dir) {
            // Caught: Dropbox/OneDrive paused, drive offline, perms broken,
            // read-only mount, etc. Without this we'd only learn at 3 AM.
            issues.push(format!(
                "Destination is not writable: {} ({})",
                self.destination_dir.display(),
                e
            ));
        }

        if !self.source_dir.exists() {
            issues.push(format!(
                "Source directory does not exist: {}",
                self.source_dir.display()
            ));
        }

        if self.schedule_hour > 23 {
            issues.push(format!("Schedule hour out of range: {}", self.schedule_hour));
        }
        if self.schedule_minute > 59 {
            issues.push(format!(
                "Schedule minute out of range: {}",
                self.schedule_minute
            ));
        }
        if self.retention_days == 0 {
            issues.push("Retention days must be at least 1.".into());
        }
        if self.refresh_interval_minutes == 0 {
            issues.push("Refresh interval must be at least 1 minute.".into());
        }

        issues
    }
}

/// Try to write and immediately delete a tiny probe file in `dir`. Returns
/// the underlying I/O error if it fails — the caller surfaces this as a
/// validation issue. Cheaper than waiting for the real backup to fail.
pub fn probe_writable(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(".ccb-probe");
    fs::write(&probe, b"")?;
    fs::remove_file(&probe)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn defaults_are_sensible() {
        let s = Settings::default();
        assert_eq!(s.schedule_hour, 3);
        assert_eq!(s.retention_days, 30);
        assert_eq!(s.stale_threshold_hours, 25);
        assert!(!s.source_dir.as_os_str().is_empty(),
                "source_dir should default to ~/.claude");
        assert!(s.destination_dir.as_os_str().is_empty(),
                "destination_dir should be empty until user picks one");
    }

    #[test]
    fn round_trip_via_disk() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("settings.json");

        let mut s = Settings::default();
        s.destination_dir = dir.path().join("dest");
        s.retention_days = 7;
        s.save_to(&path).unwrap();

        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded, s);
    }

    #[test]
    fn missing_file_returns_default() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("does-not-exist.json");
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded, Settings::default());
    }

    #[test]
    fn validate_flags_unset_destination() {
        let s = Settings::default();
        let issues = s.validate();
        assert!(issues.iter().any(|i| i.contains("Destination")));
    }

    #[test]
    fn validate_flags_bad_schedule() {
        let mut s = Settings::default();
        s.destination_dir = std::env::temp_dir();
        s.schedule_hour = 25;
        s.schedule_minute = 70;
        let issues = s.validate();
        assert!(issues.iter().any(|i| i.contains("hour")));
        assert!(issues.iter().any(|i| i.contains("minute")));
    }

    #[test]
    fn probe_writable_works_on_writable_dir() {
        let dir = TempDir::new().unwrap();
        assert!(probe_writable(dir.path()).is_ok());
        // Probe file was cleaned up.
        assert!(!dir.path().join(".ccb-probe").exists());
    }

    #[test]
    #[cfg(unix)]
    fn probe_writable_fails_on_readonly_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let mut perms = fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o555); // r-xr-xr-x — no write
        fs::set_permissions(dir.path(), perms).unwrap();
        let result = probe_writable(dir.path());
        // Restore so TempDir can clean up.
        let mut perms = fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(dir.path(), perms).unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn validate_flags_zero_retention() {
        let mut s = Settings::default();
        s.destination_dir = std::env::temp_dir();
        s.retention_days = 0;
        let issues = s.validate();
        assert!(issues.iter().any(|i| i.contains("Retention")));
    }
}
