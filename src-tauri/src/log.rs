//! Persistent log of backup runs. Lives at `<destination>/logs/backup.log`,
//! plain text — one line per run.

use anyhow::{Context, Result};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Ok,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub timestamp: DateTime<Local>,
    pub outcome: Outcome,
    pub manual: bool,
    pub message: String,
}

/// `<dest>/logs/backup.log` — append a single line for each backup run.
pub fn log_path(dest_dir: &Path) -> PathBuf {
    dest_dir.join("logs").join("backup.log")
}

pub fn append(dest_dir: &Path, outcome: Outcome, manual: bool, message: &str) -> Result<()> {
    let path = log_path(dest_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
    let outcome_str = match outcome {
        Outcome::Ok => "OK",
        Outcome::Fail => "FAIL",
    };
    let kind = if manual { " (manual)" } else { "" };
    let line = format!("[{}] {}{}: {}\n", stamp, outcome_str, kind, message);
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    f.write_all(line.as_bytes())?;
    Ok(())
}

/// Parse a single line in our log format. Returns `None` if the line is
/// malformed — we tolerate junk rather than failing a health check on a
/// stray manual edit.
pub fn parse_line(line: &str) -> Option<LogEntry> {
    // Format: `[YYYY-MM-DD HH:MM:SS] OK|FAIL[ (manual)]: message`
    let line = line.trim_end();
    let after_open = line.strip_prefix('[')?;
    let (stamp_str, rest) = after_open.split_once("] ")?;
    let stamp = NaiveDateTime::parse_from_str(stamp_str, "%Y-%m-%d %H:%M:%S").ok()?;
    let timestamp = Local.from_local_datetime(&stamp).single()?;

    let (head, message) = rest.split_once(": ")?;
    let manual = head.contains("(manual)");
    let outcome = if head.starts_with("OK") {
        Outcome::Ok
    } else if head.starts_with("FAIL") {
        Outcome::Fail
    } else {
        return None;
    };
    Some(LogEntry {
        timestamp,
        outcome,
        manual,
        message: message.to_string(),
    })
}

pub fn read_recent(dest_dir: &Path, limit: usize) -> Result<Vec<LogEntry>> {
    let path = log_path(dest_dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path)
        .with_context(|| format!("reading {}", path.display()))?;
    let mut entries: Vec<_> = text.lines().filter_map(parse_line).collect();
    entries.reverse(); // newest first
    entries.truncate(limit);
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parse_ok_line() {
        let line = "[2026-05-02 03:00:00] OK: /tmp/foo.tar.gz (89K)";
        let e = parse_line(line).unwrap();
        assert_eq!(e.outcome, Outcome::Ok);
        assert!(!e.manual);
        assert_eq!(e.message, "/tmp/foo.tar.gz (89K)");
    }

    #[test]
    fn parse_fail_line() {
        let line = "[2026-05-02 03:00:00] FAIL: /Volumes/EXT not mounted";
        let e = parse_line(line).unwrap();
        assert_eq!(e.outcome, Outcome::Fail);
        assert!(!e.manual);
    }

    #[test]
    fn parse_manual_line() {
        let line = "[2026-05-02 12:34:56] OK (manual): /tmp/foo.tar.gz (89K, 176 entries)";
        let e = parse_line(line).unwrap();
        assert_eq!(e.outcome, Outcome::Ok);
        assert!(e.manual);
    }

    #[test]
    fn malformed_lines_are_dropped() {
        assert!(parse_line("").is_none());
        assert!(parse_line("garbage").is_none());
        assert!(parse_line("[bad-stamp] OK: ...").is_none());
        assert!(parse_line("[2026-05-02 03:00:00] WHAT: ...").is_none());
    }

    #[test]
    fn append_then_read_round_trip() {
        let tmp = TempDir::new().unwrap();
        append(tmp.path(), Outcome::Ok, false, "first").unwrap();
        append(tmp.path(), Outcome::Fail, false, "second").unwrap();
        append(tmp.path(), Outcome::Ok, true, "third").unwrap();

        let entries = read_recent(tmp.path(), 10).unwrap();
        assert_eq!(entries.len(), 3);
        // Newest first.
        assert_eq!(entries[0].message, "third");
        assert!(entries[0].manual);
        assert_eq!(entries[1].outcome, Outcome::Fail);
        assert_eq!(entries[2].message, "first");
    }

    #[test]
    fn missing_log_returns_empty() {
        let tmp = TempDir::new().unwrap();
        let entries = read_recent(tmp.path(), 10).unwrap();
        assert!(entries.is_empty());
    }
}
