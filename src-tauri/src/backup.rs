//! Archive creation, listing, retention pruning, and restore.
//!
//! Backups are gzipped tarballs named `claude-config-YYYY-MM-DD.tar.gz`
//! (scheduled / overwritten daily) or `claude-config-manual-YYYY-MM-DD-HHMMSS.tar.gz`
//! (off-schedule, never overwritten). Plain `.tar.gz` so any user can
//! recover with `tar -xzf` if the app ever breaks.

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Local, TimeZone};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use tar::Archive;
use walkdir::WalkDir;

/// One archive on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveInfo {
    pub path: PathBuf,
    pub filename: String,
    pub size_bytes: u64,
    pub modified: DateTime<Local>,
    pub kind: ArchiveKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveKind {
    /// `claude-config-YYYY-MM-DD.tar.gz` — daily, eligible for retention pruning.
    Daily,
    /// `claude-config-manual-YYYY-MM-DD-HHMMSS.tar.gz` — never auto-pruned.
    Manual,
    /// Anything else in the destination dir (a stray file the user dropped in).
    Other,
}

impl ArchiveKind {
    fn from_filename(name: &str) -> Self {
        // Accept both `.tar.gz` and `.tar.gz.age` (the encrypted variant).
        let stripped = name.strip_suffix(".age").unwrap_or(name);
        if !stripped.ends_with(".tar.gz") {
            return Self::Other;
        }
        if stripped.starts_with("claude-config-manual-") {
            Self::Manual
        } else if stripped.starts_with("claude-config-") {
            Self::Daily
        } else {
            Self::Other
        }
    }
}

/// Whether an archive at `path` is age-encrypted (filename ends in `.age`).
pub fn is_encrypted(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()) == Some("age")
}

/// Open a passphrase-encrypted age stream for reading. Returns the decrypted
/// byte stream wrapped over `input`. Errors include "wrong passphrase" and
/// "not a passphrase-encrypted archive" (e.g. recipients-based age files).
fn open_age_passphrase<R: Read + 'static>(
    input: R,
    passphrase: &str,
) -> Result<Box<dyn Read>> {
    let decryptor = match age::Decryptor::new(input)
        .map_err(|e| anyhow!("age decrypt init: {}", e))?
    {
        age::Decryptor::Passphrase(d) => d,
        _ => return Err(anyhow!(
            "Archive is encrypted with a recipient identity, not a passphrase"
        )),
    };
    let reader = decryptor
        .decrypt(
            &age::secrecy::SecretString::from(passphrase.to_string()),
            None,
        )
        .map_err(|e| anyhow!("age decrypt (wrong passphrase?): {}", e))?;
    Ok(Box::new(reader))
}

/// Result of a backup run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupResult {
    pub archive: PathBuf,
    pub size_bytes: u64,
    pub entry_count: u64,
    pub manual: bool,
}

/// Append every file under `includes` (paths relative to `source_dir`) to
/// `tar`, archiving them under a synthetic `.claude/` prefix. Returns the
/// count of file entries written. Directory entries are skipped — restore
/// recreates them implicitly via parent dirs.
fn append_includes<W: Write>(
    tar: &mut tar::Builder<W>,
    source_dir: &Path,
    includes: &[PathBuf],
) -> Result<u64> {
    let prefix = Path::new(".claude");
    let mut entry_count: u64 = 0;
    for rel in includes {
        let abs = source_dir.join(rel);
        let archived_as = prefix.join(rel);
        if abs.is_dir() {
            for entry in WalkDir::new(&abs).follow_links(false) {
                let entry = entry?;
                let p = entry.path();
                let sub_rel = p
                    .strip_prefix(&abs)
                    .map_err(|e| anyhow!("strip_prefix: {}", e))?;
                let archived_sub = archived_as.join(sub_rel);
                if entry.file_type().is_dir() {
                    continue;
                } else if entry.file_type().is_file() {
                    let mut f = File::open(p)
                        .with_context(|| format!("opening {}", p.display()))?;
                    tar.append_file(&archived_sub, &mut f)
                        .with_context(|| format!("appending {}", p.display()))?;
                    entry_count += 1;
                }
            }
        } else if abs.is_file() {
            let mut f = File::open(&abs)
                .with_context(|| format!("opening {}", abs.display()))?;
            tar.append_file(&archived_as, &mut f)
                .with_context(|| format!("appending {}", abs.display()))?;
            entry_count += 1;
        }
    }
    Ok(entry_count)
}

/// What to include in a backup. Whitelist of paths under `~/.claude` —
/// caches, sessions, history, and other ephemeral state are deliberately
/// excluded since they're regenerated on first launch in a fresh install.
fn included_relative_paths(source_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let candidates = [
        "CLAUDE.md",
        "settings.json",
        "settings.local.json",
        "keybindings.json",
        "commands",
        "plans",
        "scripts",
    ];
    for name in candidates {
        let p = source_dir.join(name);
        if p.exists() {
            out.push(PathBuf::from(name));
        }
    }
    // All per-project memory directories.
    let projects_dir = source_dir.join("projects");
    if projects_dir.is_dir() {
        if let Ok(entries) = fs::read_dir(&projects_dir) {
            for entry in entries.flatten() {
                let memdir = entry.path().join("memory");
                if memdir.is_dir() {
                    if let Ok(rel) = memdir.strip_prefix(source_dir) {
                        out.push(rel.to_path_buf());
                    }
                }
            }
        }
    }
    out
}

/// Backwards-compatible wrapper: unencrypted backup.
pub fn create_backup(
    source_dir: &Path,
    dest_dir: &Path,
    manual: bool,
) -> Result<BackupResult> {
    create_backup_encrypted(source_dir, dest_dir, manual, None)
}

/// Create a backup archive at `dest_dir`. Returns the archive path + stats.
///
/// `manual = true` produces a never-pruned archive named with a full timestamp.
/// `manual = false` produces a date-stamped daily archive that overwrites any
/// existing same-day file (same-day re-runs replace, not stack).
///
/// If `passphrase` is `Some`, the gzipped tar bytes are encrypted with `age`
/// and written as `.tar.gz.age`. The on-disk file is uncrackable without the
/// passphrase — so guard it well, this app does not store recovery info.
pub fn create_backup_encrypted(
    source_dir: &Path,
    dest_dir: &Path,
    manual: bool,
    passphrase: Option<&str>,
) -> Result<BackupResult> {
    if !source_dir.exists() {
        return Err(anyhow!(
            "Source directory does not exist: {}",
            source_dir.display()
        ));
    }
    if !dest_dir.exists() {
        return Err(anyhow!(
            "Destination directory does not exist: {}",
            dest_dir.display()
        ));
    }

    let now = Local::now();
    let base_name = if manual {
        format!("claude-config-manual-{}.tar.gz", now.format("%Y-%m-%d-%H%M%S"))
    } else {
        format!("claude-config-{}.tar.gz", now.format("%Y-%m-%d"))
    };
    let filename = if passphrase.is_some() {
        format!("{}.age", base_name)
    } else {
        base_name
    };
    let archive_path = dest_dir.join(&filename);

    let includes = included_relative_paths(source_dir);
    if includes.is_empty() {
        return Err(anyhow!(
            "Nothing to back up under {} — no recognized files or memory dirs.",
            source_dir.display()
        ));
    }

    let file = File::create(&archive_path)
        .with_context(|| format!("creating {}", archive_path.display()))?;
    let buf = BufWriter::new(file);

    // The two branches differ only in their teardown — encryption requires
    // an explicit `finish()` on the age writer (its Drop does NOT write the
    // auth tag, so going through Box<dyn Write> truncates the file).
    let entry_count = if let Some(pass) = passphrase {
        let encryptor = age::Encryptor::with_user_passphrase(
            age::secrecy::SecretString::from(pass.to_string())
        );
        let mut age_writer = encryptor
            .wrap_output(buf)
            .map_err(|e| anyhow!("age encrypt init: {}", e))?;
        let count = {
            let gz = GzEncoder::new(&mut age_writer, Compression::default());
            let mut tar = tar::Builder::new(gz);
            let count = append_includes(&mut tar, source_dir, &includes)?;
            let gz = tar.into_inner()?;
            gz.finish()?;
            count
        };
        // Critical: writes age auth tag. Without this the file is truncated.
        age_writer
            .finish()
            .context("finalizing age stream")?;
        count
    } else {
        let gz = GzEncoder::new(buf, Compression::default());
        let mut tar = tar::Builder::new(gz);
        let count = append_includes(&mut tar, source_dir, &includes)?;
        let gz = tar.into_inner()?;
        let buf = gz.finish()?;
        buf.into_inner()
            .map_err(|e| anyhow!("flushing archive: {}", e.into_error()))?
            .sync_all()?;
        count
    };

    let size_bytes = fs::metadata(&archive_path)?.len();

    Ok(BackupResult {
        archive: archive_path,
        size_bytes,
        entry_count,
        manual,
    })
}

/// List all archives in `dest_dir`, newest first.
pub fn list_archives(dest_dir: &Path) -> Result<Vec<ArchiveInfo>> {
    if !dest_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dest_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let filename = match path.file_name().and_then(|s| s.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        if !filename.ends_with(".tar.gz") {
            continue;
        }
        let kind = ArchiveKind::from_filename(&filename);
        if kind == ArchiveKind::Other {
            continue;
        }
        let meta = entry.metadata()?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| {
                let secs = t
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs() as i64;
                Local.timestamp_opt(secs, 0).single()
            })
            .unwrap_or_else(Local::now);

        out.push(ArchiveInfo {
            path: path.clone(),
            filename,
            size_bytes: meta.len(),
            modified,
            kind,
        });
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified));
    Ok(out)
}

/// Prune daily archives down to `keep` entries. Manual archives are never pruned.
/// Returns the list of paths that were deleted.
pub fn prune_daily(dest_dir: &Path, keep: u32) -> Result<Vec<PathBuf>> {
    let archives = list_archives(dest_dir)?;
    let mut dailies: Vec<_> = archives
        .into_iter()
        .filter(|a| a.kind == ArchiveKind::Daily)
        .collect();
    // Already newest-first from list_archives.
    let mut deleted = Vec::new();
    if dailies.len() as u32 > keep {
        for old in dailies.split_off(keep as usize) {
            fs::remove_file(&old.path)
                .with_context(|| format!("removing {}", old.path.display()))?;
            deleted.push(old.path);
        }
    }
    Ok(deleted)
}

/// Restore an archive into a target directory. Stashes any pre-existing
/// content at `target` to `target.pre-restore-YYYYMMDD-HHMMSS` first.
///
/// If the archive was created on a different machine with a different
/// username, the encoded project paths inside `.claude/projects/` will not
/// match the new account. The caller can pass `username_remap = Some((old, new))`
/// to rewrite them at restore time.
pub fn restore_archive(
    archive: &Path,
    target: &Path,
    username_remap: Option<(&str, &str)>,
) -> Result<RestoreResult> {
    restore_archive_with_passphrase(archive, target, username_remap, None)
}

/// Restore an archive, optionally decrypting it first with `passphrase` if
/// the file extension is `.age`.
pub fn restore_archive_with_passphrase(
    archive: &Path,
    target: &Path,
    username_remap: Option<(&str, &str)>,
    passphrase: Option<&str>,
) -> Result<RestoreResult> {
    if !archive.is_file() {
        return Err(anyhow!("Archive not found: {}", archive.display()));
    }

    let staging = tempfile::tempdir().context("creating staging tempdir")?;
    let staged_root = staging.path().to_path_buf();

    {
        let f = File::open(archive)?;
        let buf = BufReader::new(f);
        let source: Box<dyn Read> = if is_encrypted(archive) {
            let pass = passphrase.ok_or_else(|| {
                anyhow!("Archive is encrypted but no passphrase was provided")
            })?;
            Box::new(open_age_passphrase(buf, pass)?)
        } else {
            Box::new(buf)
        };
        let dec = GzDecoder::new(source);
        let mut a = Archive::new(dec);
        a.unpack(&staged_root)
            .with_context(|| format!("extracting {}", archive.display()))?;
    }

    let staged_claude = staged_root.join(".claude");
    if !staged_claude.is_dir() {
        return Err(anyhow!(
            "Archive does not contain a .claude/ tree (got: {})",
            staged_root.display()
        ));
    }

    if let Some((old_user, new_user)) = username_remap {
        if old_user != new_user {
            rewrite_project_paths(&staged_claude, old_user, new_user)?;
        }
    }

    let mut stashed: Option<PathBuf> = None;
    if target.exists() {
        let stash_path = target.with_file_name(format!(
            "{}.pre-restore-{}",
            target.file_name().and_then(|s| s.to_str()).unwrap_or(".claude"),
            Local::now().format("%Y%m%d-%H%M%S"),
        ));
        fs::rename(target, &stash_path)
            .with_context(|| format!("stashing {} -> {}", target.display(), stash_path.display()))?;
        stashed = Some(stash_path);
    }

    fs::create_dir_all(target)?;
    copy_dir_recursive(&staged_claude, target)?;

    Ok(RestoreResult {
        target: target.to_path_buf(),
        stashed,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreResult {
    pub target: PathBuf,
    pub stashed: Option<PathBuf>,
}

/// Detect the username encoded into a tarball's project directory names by
/// looking for an entry that starts with `-Users-<name>-` (mac/linux) or
/// `-C-Users-<name>-` (windows-style — we don't actually emit those today,
/// but keep the matcher tolerant).
pub fn detect_archive_username(archive: &Path) -> Result<Option<String>> {
    detect_archive_username_with_passphrase(archive, None)
}

pub fn detect_archive_username_with_passphrase(
    archive: &Path,
    passphrase: Option<&str>,
) -> Result<Option<String>> {
    let f = File::open(archive)?;
    let buf = BufReader::new(f);
    let source: Box<dyn Read> = if is_encrypted(archive) {
        let pass = passphrase.ok_or_else(|| {
            anyhow!("Archive is encrypted but no passphrase was provided")
        })?;
        Box::new(open_age_passphrase(buf, pass)?)
    } else {
        Box::new(buf)
    };
    let dec = GzDecoder::new(source);
    let mut a = Archive::new(dec);
    for entry in a.entries()? {
        let entry = entry?;
        let path = entry.path()?;
        let path_str = path.to_string_lossy();
        if let Some(rest) = path_str.strip_prefix(".claude/projects/-Users-") {
            if let Some((user, _)) = rest.split_once('-') {
                return Ok(Some(user.to_string()));
            }
        }
    }
    Ok(None)
}

/// Top-level entries of an archive — used by the Restore tab to preview
/// what's inside before the user commits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivePreviewEntry {
    pub path: String,
    pub size_bytes: u64,
    pub is_dir: bool,
}

/// Peek inside an archive and return up to `limit` entries grouped by their
/// top-level path component (e.g. `.claude/commands` vs `.claude/projects/...`).
/// Sizes are summed across all files under that path, so a project dir's row
/// shows the total memory size — useful when deciding "is this the archive I
/// want to restore from".
pub fn peek_archive(
    archive: &Path,
    passphrase: Option<&str>,
    limit: usize,
) -> Result<Vec<ArchivePreviewEntry>> {
    let f = File::open(archive)?;
    let buf = BufReader::new(f);
    let source: Box<dyn Read> = if is_encrypted(archive) {
        let pass = passphrase.ok_or_else(|| {
            anyhow!("Archive is encrypted but no passphrase was provided")
        })?;
        Box::new(open_age_passphrase(buf, pass)?)
    } else {
        Box::new(buf)
    };
    let dec = GzDecoder::new(source);
    let mut a = Archive::new(dec);

    use std::collections::BTreeMap;
    let mut groups: BTreeMap<String, (u64, bool)> = BTreeMap::new();
    for entry in a.entries()? {
        let entry = entry?;
        let path = entry.path()?.to_path_buf();
        let size = entry.size();
        // Strip the synthetic ".claude/" prefix and group by next segment.
        let stripped = path.strip_prefix(".claude").unwrap_or(&path);
        let mut comps = stripped.components();
        // Skip any leading separator.
        let head = match comps.next() {
            Some(c) => c.as_os_str().to_string_lossy().into_owned(),
            None => continue,
        };
        let has_more = comps.next().is_some();
        let key = head;
        let entry = groups.entry(key).or_insert((0, has_more));
        entry.0 += size;
        // If we ever see a sub-component, this top-level is a directory.
        if has_more {
            entry.1 = true;
        }
    }

    let mut out: Vec<_> = groups
        .into_iter()
        .map(|(path, (size, is_dir))| ArchivePreviewEntry {
            path,
            size_bytes: size,
            is_dir,
        })
        .collect();
    // Sort by size descending so big directories surface first.
    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    if out.len() > limit {
        out.truncate(limit);
    }
    Ok(out)
}

fn rewrite_project_paths(claude_dir: &Path, old_user: &str, new_user: &str) -> Result<()> {
    let projects_dir = claude_dir.join("projects");
    if !projects_dir.is_dir() {
        return Ok(());
    }
    let prefix = format!("-Users-{}-", old_user);
    let new_prefix = format!("-Users-{}-", new_user);
    let entries: Vec<_> = fs::read_dir(&projects_dir)?.filter_map(Result::ok).collect();
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy().into_owned();
        if let Some(suffix) = name_str.strip_prefix(&prefix) {
            let new_name = format!("{}{}", new_prefix, suffix);
            let from = projects_dir.join(&name_str);
            let to = projects_dir.join(&new_name);
            fs::rename(&from, &to)
                .with_context(|| format!("rename {} -> {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in WalkDir::new(src) {
        let entry = entry?;
        let src_path = entry.path();
        let rel = src_path.strip_prefix(src).map_err(|e| anyhow!("strip_prefix: {}", e))?;
        let dst_path = dst.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&dst_path)?;
        } else if entry.file_type().is_file() {
            if let Some(p) = dst_path.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// Total bytes used by all archives in `dest_dir`.
pub fn total_archive_bytes(dest_dir: &Path) -> Result<u64> {
    Ok(list_archives(dest_dir)?
        .into_iter()
        .map(|a| a.size_bytes)
        .sum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn make_fake_claude(root: &Path) {
        // Looks like a real ~/.claude with a CLAUDE.md, settings, a command,
        // and one project's memory dir.
        fs::write(root.join("CLAUDE.md"), "# global instructions\n").unwrap();
        fs::write(root.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();
        fs::create_dir_all(root.join("commands")).unwrap();
        fs::write(root.join("commands/wrap.md"), "# /wrap\n").unwrap();
        let mem = root.join("projects/-Users-tester-Projects-Foo/memory");
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join("MEMORY.md"), "- index\n").unwrap();
        fs::write(mem.join("user.md"), "user info\n").unwrap();
        // Junk that should NOT end up in the archive:
        fs::create_dir_all(root.join("cache")).unwrap();
        fs::write(root.join("cache/should_be_skipped.bin"), "noise").unwrap();
        fs::create_dir_all(root.join("sessions")).unwrap();
        fs::write(root.join("history.jsonl"), "...").unwrap();
    }

    #[test]
    fn round_trip_backup_restore_preserves_content() {
        let tmp = TempDir::new().unwrap();
        let claude = tmp.path().join("claude");
        let dest = tmp.path().join("dest");
        let restored = tmp.path().join("restored");
        fs::create_dir_all(&claude).unwrap();
        fs::create_dir_all(&dest).unwrap();
        make_fake_claude(&claude);

        let result = create_backup(&claude, &dest, false).unwrap();
        assert!(result.archive.exists());
        assert!(result.size_bytes > 0);
        assert!(result.entry_count >= 4, "should include at least 4 files, got {}", result.entry_count);
        assert!(!result.manual);

        let res = restore_archive(&result.archive, &restored, None).unwrap();
        assert_eq!(res.target, restored);

        // Whitelisted content survived.
        assert_eq!(
            fs::read_to_string(restored.join("CLAUDE.md")).unwrap(),
            "# global instructions\n"
        );
        assert_eq!(
            fs::read_to_string(restored.join("commands/wrap.md")).unwrap(),
            "# /wrap\n"
        );
        let mem = restored.join("projects/-Users-tester-Projects-Foo/memory");
        assert!(mem.join("MEMORY.md").is_file());
        assert!(mem.join("user.md").is_file());

        // Junk did NOT make it in.
        assert!(!restored.join("cache").exists(), "cache/ should be skipped");
        assert!(!restored.join("history.jsonl").exists(), "history.jsonl should be skipped");
        assert!(!restored.join("sessions").exists(), "sessions/ should be skipped");
    }

    #[test]
    fn manual_archives_have_timestamp_and_marker() {
        let tmp = TempDir::new().unwrap();
        let claude = tmp.path().join("claude");
        let dest = tmp.path().join("dest");
        fs::create_dir_all(&claude).unwrap();
        fs::create_dir_all(&dest).unwrap();
        make_fake_claude(&claude);

        let r = create_backup(&claude, &dest, true).unwrap();
        let name = r.archive.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("claude-config-manual-"), "got: {}", name);
        assert!(name.ends_with(".tar.gz"));
        assert!(r.manual);
    }

    #[test]
    fn list_archives_classifies_correctly() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("claude-config-2026-05-01.tar.gz"), b"x").unwrap();
        fs::write(tmp.path().join("claude-config-manual-2026-05-01-120000.tar.gz"), b"x").unwrap();
        fs::write(tmp.path().join("README.md"), b"x").unwrap();
        fs::write(tmp.path().join("not-ours.tar.gz"), b"x").unwrap();

        let archives = list_archives(tmp.path()).unwrap();
        assert_eq!(archives.len(), 2);
        let kinds: Vec<_> = archives.iter().map(|a| a.kind).collect();
        assert!(kinds.contains(&ArchiveKind::Daily));
        assert!(kinds.contains(&ArchiveKind::Manual));
    }

    #[test]
    fn prune_keeps_n_dailies_and_never_touches_manual() {
        use std::time::{Duration, SystemTime};
        let tmp = TempDir::new().unwrap();

        // Five dailies + two manuals, with descending mtimes so prune order is deterministic.
        let now = SystemTime::now();
        let one_day = Duration::from_secs(86400);

        let dailies = [
            "claude-config-2026-05-01.tar.gz",
            "claude-config-2026-04-30.tar.gz",
            "claude-config-2026-04-29.tar.gz",
            "claude-config-2026-04-28.tar.gz",
            "claude-config-2026-04-27.tar.gz",
        ];
        for (i, name) in dailies.iter().enumerate() {
            let p = tmp.path().join(name);
            fs::write(&p, b"x").unwrap();
            let mtime = now - one_day * i as u32;
            filetime::set_file_mtime(&p, filetime::FileTime::from_system_time(mtime)).ok();
        }
        let manuals = [
            "claude-config-manual-2026-04-01-120000.tar.gz",
            "claude-config-manual-2026-03-15-120000.tar.gz",
        ];
        for (i, name) in manuals.iter().enumerate() {
            let p = tmp.path().join(name);
            fs::write(&p, b"x").unwrap();
            let mtime = now - one_day * (10 + i as u32);
            filetime::set_file_mtime(&p, filetime::FileTime::from_system_time(mtime)).ok();
        }

        let deleted = prune_daily(tmp.path(), 3).unwrap();
        assert_eq!(deleted.len(), 2, "should delete oldest 2 dailies");

        // Both manuals still present.
        for m in &manuals {
            assert!(tmp.path().join(m).exists(), "manual {} was wrongly deleted", m);
        }
    }

    #[test]
    fn detect_archive_username_finds_old_user() {
        let tmp = TempDir::new().unwrap();
        let claude = tmp.path().join("claude");
        let dest = tmp.path().join("dest");
        fs::create_dir_all(&claude).unwrap();
        fs::create_dir_all(&dest).unwrap();
        make_fake_claude(&claude);
        let r = create_backup(&claude, &dest, false).unwrap();

        let user = detect_archive_username(&r.archive).unwrap();
        assert_eq!(user.as_deref(), Some("tester"));
    }

    #[test]
    fn encrypted_round_trip() {
        let tmp = TempDir::new().unwrap();
        let claude = tmp.path().join("claude");
        let dest = tmp.path().join("dest");
        let restored = tmp.path().join("restored");
        fs::create_dir_all(&claude).unwrap();
        fs::create_dir_all(&dest).unwrap();
        make_fake_claude(&claude);

        let r = create_backup_encrypted(&claude, &dest, false, Some("hunter2")).unwrap();
        assert!(r.archive.exists());
        assert!(r.archive.to_string_lossy().ends_with(".tar.gz.age"));
        assert!(is_encrypted(&r.archive));

        // Wrong passphrase fails.
        let bad = restore_archive_with_passphrase(
            &r.archive, &restored, None, Some("wrong"),
        );
        assert!(bad.is_err(), "wrong passphrase should fail");

        // No passphrase fails.
        let none = restore_archive_with_passphrase(&r.archive, &restored, None, None);
        assert!(none.is_err(), "missing passphrase should fail");

        // Correct passphrase succeeds.
        restore_archive_with_passphrase(
            &r.archive, &restored, None, Some("hunter2"),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(restored.join("CLAUDE.md")).unwrap(),
            "# global instructions\n"
        );
    }

    #[test]
    fn peek_archive_groups_top_level() {
        let tmp = TempDir::new().unwrap();
        let claude = tmp.path().join("claude");
        let dest = tmp.path().join("dest");
        fs::create_dir_all(&claude).unwrap();
        fs::create_dir_all(&dest).unwrap();
        make_fake_claude(&claude);

        let r = create_backup(&claude, &dest, false).unwrap();
        let entries = peek_archive(&r.archive, None, 50).unwrap();

        // We expect grouped top-level entries: CLAUDE.md, settings.json,
        // commands, projects.
        let names: Vec<_> = entries.iter().map(|e| e.path.as_str()).collect();
        assert!(names.contains(&"CLAUDE.md"), "missing CLAUDE.md, got {:?}", names);
        assert!(names.contains(&"settings.json"), "missing settings.json");
        assert!(names.iter().any(|n| n.starts_with("commands")));
        assert!(names.iter().any(|n| n.starts_with("projects")));

        // CLAUDE.md should be a file, commands should be a dir.
        let claude_md = entries.iter().find(|e| e.path == "CLAUDE.md").unwrap();
        assert!(!claude_md.is_dir);
        let commands = entries.iter().find(|e| e.path == "commands").unwrap();
        assert!(commands.is_dir);
    }

    #[test]
    fn restore_with_username_remap_renames_project_dirs() {
        let tmp = TempDir::new().unwrap();
        let claude = tmp.path().join("claude");
        let dest = tmp.path().join("dest");
        let restored = tmp.path().join("restored");
        fs::create_dir_all(&claude).unwrap();
        fs::create_dir_all(&dest).unwrap();
        make_fake_claude(&claude);

        let r = create_backup(&claude, &dest, false).unwrap();
        restore_archive(&r.archive, &restored, Some(("tester", "newuser"))).unwrap();

        assert!(
            restored.join("projects/-Users-newuser-Projects-Foo/memory/MEMORY.md").is_file(),
            "project path was not rewritten"
        );
        assert!(
            !restored.join("projects/-Users-tester-Projects-Foo").exists(),
            "old project path still exists"
        );
    }
}
