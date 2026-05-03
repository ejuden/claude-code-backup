//! Health check that drives the tray icon color.

use crate::backup::{list_archives, total_archive_bytes};
use crate::log::{read_recent, Outcome};
use crate::settings::Settings;
use anyhow::Result;
use chrono::{DateTime, Duration, Local};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Everything looks good — recent backup, no failures, drive accessible.
    Ok,
    /// Something requires attention — stale backup, recent FAIL, drive missing.
    Warn,
    /// State is indeterminate — destination not configured, log absent.
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthReport {
    pub status: Status,
    pub summary: String,
    pub issues: Vec<String>,

    pub destination_accessible: bool,
    pub latest_backup: Option<DateTime<Local>>,
    pub latest_backup_age_hours: Option<i64>,
    pub archive_count: usize,
    pub daily_count: usize,
    pub manual_count: usize,
    pub total_bytes: u64,
    pub recent_failure: bool,
    pub configured: bool,

    /// Free disk space at the destination filesystem. None if the platform
    /// query failed (e.g. unmounted volume between exists() and statvfs()).
    pub free_bytes: Option<u64>,

    /// Most recent FAIL log entry's message (last 7 days), so the UI can
    /// surface a useful detail instead of just "Recent FAIL entry."
    pub last_failure_message: Option<String>,
}

/// Run the full health check given current settings.
pub fn check(settings: &Settings) -> Result<HealthReport> {
    let mut report = HealthReport {
        status: Status::Unknown,
        summary: String::new(),
        issues: Vec::new(),
        destination_accessible: false,
        latest_backup: None,
        latest_backup_age_hours: None,
        archive_count: 0,
        daily_count: 0,
        manual_count: 0,
        total_bytes: 0,
        recent_failure: false,
        configured: false,
        free_bytes: None,
        last_failure_message: None,
    };

    let dest = &settings.destination_dir;
    if dest.as_os_str().is_empty() {
        report.summary = "Destination not configured. Open Settings to choose one.".into();
        report.issues.push("Destination directory not set.".into());
        return Ok(report);
    }
    report.configured = true;

    if !dest.exists() {
        report.status = Status::Warn;
        report.summary = format!(
            "Destination directory not accessible: {}",
            dest.display()
        );
        report.issues.push(report.summary.clone());
        return Ok(report);
    }
    report.destination_accessible = true;

    let archives = list_archives(dest)?;
    report.archive_count = archives.len();
    report.daily_count = archives
        .iter()
        .filter(|a| matches!(a.kind, crate::backup::ArchiveKind::Daily))
        .count();
    report.manual_count = archives
        .iter()
        .filter(|a| matches!(a.kind, crate::backup::ArchiveKind::Manual))
        .count();
    report.total_bytes = total_archive_bytes(dest).unwrap_or(0);

    if archives.is_empty() {
        report.status = Status::Warn;
        report.summary = "No backups yet — run a backup now.".into();
        report.issues.push("No archives found in destination.".into());
        return Ok(report);
    }

    let latest = archives.first().unwrap();
    report.latest_backup = Some(latest.modified);
    let age = Local::now().signed_duration_since(latest.modified);
    report.latest_backup_age_hours = Some(age.num_hours());

    // Check for recent FAIL entries in the log. Capture the most recent
    // failure message so the UI can show *why* it failed, not just *that*
    // it did.
    let recent_log = read_recent(dest, 50).unwrap_or_default();
    let week_ago = Local::now() - Duration::days(7);
    let recent_fails: Vec<_> = recent_log
        .iter()
        .filter(|e| e.outcome == Outcome::Fail && e.timestamp >= week_ago)
        .collect();
    report.recent_failure = !recent_fails.is_empty();
    report.last_failure_message = recent_fails.first().map(|e| e.message.clone());

    // Free-space check: warn if remaining headroom is less than the average
    // archive size × retention, since pruning won't save us if a single
    // backup can't fit.
    report.free_bytes = free_bytes(dest);
    if let Some(free) = report.free_bytes {
        let avg_size = if !archives.is_empty() {
            report.total_bytes / archives.len() as u64
        } else {
            0
        };
        let needed = avg_size.saturating_mul(settings.retention_days as u64).max(avg_size * 3);
        if avg_size > 0 && free < needed {
            report.issues.push(format!(
                "Low free space at destination: {} free, ~{} needed for {} retention",
                human_bytes(free),
                human_bytes(needed),
                settings.retention_days
            ));
        }
    }

    let stale_threshold = Duration::hours(settings.stale_threshold_hours as i64);
    let is_stale = age > stale_threshold;
    let low_space_issue_present = report
        .issues
        .iter()
        .any(|i| i.starts_with("Low free space"));

    if is_stale {
        report.issues.push(format!(
            "Latest backup is {} hours old (threshold: {}h)",
            age.num_hours(),
            settings.stale_threshold_hours
        ));
    }
    if report.recent_failure {
        let detail = report
            .last_failure_message
            .as_deref()
            .unwrap_or("see log for details");
        report
            .issues
            .push(format!("Recent FAIL: {}", detail));
    }

    report.status = if is_stale || report.recent_failure || low_space_issue_present {
        Status::Warn
    } else {
        Status::Ok
    };
    report.summary = match report.status {
        Status::Ok => format!(
            "Healthy. Last backup {}h ago, {} archives, {}.",
            age.num_hours(),
            archives.len(),
            human_bytes(report.total_bytes)
        ),
        Status::Warn => report
            .issues
            .first()
            .cloned()
            .unwrap_or_else(|| "Attention required".into()),
        Status::Unknown => "Indeterminate".into(),
    };

    Ok(report)
}

/// Free bytes on the filesystem holding `path`. Returns None if the platform
/// query fails (e.g. drive disappeared between the exists() check and now).
///
/// Uses libc::statvfs on Unix and GetDiskFreeSpaceExW on Windows. We could
/// pull in a crate (`fs4`, `sysinfo`) for this but both have wide dep trees;
/// a 30-line cfg-split is leaner.
pub fn free_bytes(path: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let cstr = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::statvfs(cstr.as_ptr(), &mut stat) };
        if rc != 0 {
            return None;
        }
        // f_bavail is blocks available to non-root user; f_frsize is the
        // fundamental block size. Both u64 on Linux/macOS.
        Some(stat.f_bavail as u64 * stat.f_frsize as u64)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_to_caller: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        // SAFETY: pointers are valid for the call's duration; wide is null-terminated.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_to_caller,
                &mut total,
                &mut total_free,
            )
        };
        if ok == 0 {
            None
        } else {
            Some(free_to_caller)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

pub fn human_bytes(n: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if n >= GB {
        format!("{:.1} GB", n as f64 / GB as f64)
    } else if n >= MB {
        format!("{:.1} MB", n as f64 / MB as f64)
    } else if n >= KB {
        format!("{:.0} KB", n as f64 / KB as f64)
    } else {
        format!("{} B", n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::create_backup;
    use crate::log;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    fn fake_claude(root: &Path) {
        fs::create_dir_all(root).unwrap();
        fs::write(root.join("CLAUDE.md"), "x").unwrap();
        fs::write(root.join("settings.json"), "{}").unwrap();
    }

    #[test]
    fn unconfigured_destination_yields_unknown() {
        let s = Settings::default(); // destination_dir empty
        let r = check(&s).unwrap();
        assert_eq!(r.status, Status::Unknown);
        assert!(!r.configured);
    }

    #[test]
    fn missing_destination_yields_warn() {
        let mut s = Settings::default();
        s.destination_dir = Path::new("/this/path/should/not/exist/anywhere").to_path_buf();
        let r = check(&s).unwrap();
        assert_eq!(r.status, Status::Warn);
        assert!(r.configured);
        assert!(!r.destination_accessible);
    }

    #[test]
    fn empty_destination_yields_warn() {
        let tmp = TempDir::new().unwrap();
        let mut s = Settings::default();
        s.destination_dir = tmp.path().to_path_buf();
        let r = check(&s).unwrap();
        assert_eq!(r.status, Status::Warn);
        assert_eq!(r.archive_count, 0);
    }

    #[test]
    fn fresh_backup_yields_ok() {
        let tmp = TempDir::new().unwrap();
        let claude = tmp.path().join("claude");
        let dest = tmp.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        fake_claude(&claude);

        let mut s = Settings::default();
        s.source_dir = claude.clone();
        s.destination_dir = dest.clone();

        create_backup(&claude, &dest, false).unwrap();
        log::append(&dest, log::Outcome::Ok, false, "test").unwrap();

        let r = check(&s).unwrap();
        assert_eq!(r.status, Status::Ok, "{:?}", r);
        assert_eq!(r.archive_count, 1);
        assert!(!r.recent_failure);
    }

    #[test]
    fn recent_fail_log_entry_yields_warn() {
        let tmp = TempDir::new().unwrap();
        let claude = tmp.path().join("claude");
        let dest = tmp.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        fake_claude(&claude);

        let mut s = Settings::default();
        s.source_dir = claude.clone();
        s.destination_dir = dest.clone();

        create_backup(&claude, &dest, false).unwrap();
        log::append(&dest, log::Outcome::Fail, false, "drive missing").unwrap();

        let r = check(&s).unwrap();
        assert_eq!(r.status, Status::Warn);
        assert!(r.recent_failure);
    }

    #[test]
    fn human_bytes_formats() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(900), "900 B");
        assert_eq!(human_bytes(2048), "2 KB");
        assert_eq!(human_bytes(2 * 1024 * 1024), "2.0 MB");
    }
}
