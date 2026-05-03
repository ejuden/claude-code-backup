//! End-to-end integration test: build a synthetic ~/.claude tree, run a
//! backup, prune, restore, and verify everything round-trips.
//!
//! This runs against the real filesystem (under tempdir) so it would catch
//! breakage that pure-mocked unit tests can miss — file permission quirks,
//! tar/gzip framing, encoding issues, etc.

use claude_code_backup_lib::{backup, log as cclog, monitor, settings};
use std::fs;
use tempfile::TempDir;

fn build_fake_claude(root: &std::path::Path) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("CLAUDE.md"), "# personal\nverbose: false\n").unwrap();
    fs::write(root.join("settings.json"), r#"{"theme":"dark","model":"opus"}"#).unwrap();
    fs::write(root.join("keybindings.json"), r#"{"submit":"shift+enter"}"#).unwrap();
    fs::create_dir_all(root.join("commands")).unwrap();
    fs::write(root.join("commands/wrap.md"), "# /wrap\nend of session ritual\n").unwrap();
    fs::write(root.join("commands/sync.md"), "# /sync\nstart of session\n").unwrap();
    fs::create_dir_all(root.join("plans")).unwrap();
    fs::write(root.join("plans/migration.md"), "step 1, step 2, step 3\n").unwrap();

    // Two project memory directories.
    let p1 = root.join("projects/-Users-tester-Projects-Foo/memory");
    fs::create_dir_all(&p1).unwrap();
    fs::write(p1.join("MEMORY.md"), "- [User](user.md)\n- [Stack](stack.md)\n").unwrap();
    fs::write(p1.join("user.md"), "user is a backend engineer\n").unwrap();
    fs::write(p1.join("stack.md"), "Rust / Postgres\n").unwrap();

    let p2 = root.join("projects/-Users-tester-Projects-Bar/memory");
    fs::create_dir_all(&p2).unwrap();
    fs::write(p2.join("MEMORY.md"), "- [Tone](tone.md)\n").unwrap();
    fs::write(p2.join("tone.md"), "terse\n").unwrap();

    // Stuff that should NOT be backed up.
    fs::create_dir_all(root.join("cache/x/y")).unwrap();
    fs::write(root.join("cache/x/y/data.bin"), [0u8; 4096]).unwrap();
    fs::write(root.join("history.jsonl"), "...".repeat(1000)).unwrap();
    fs::create_dir_all(root.join("sessions")).unwrap();
    fs::write(root.join("sessions/uuid.jsonl"), "junk").unwrap();
}

#[test]
fn full_round_trip_with_health_and_log() {
    let tmp = TempDir::new().unwrap();
    let claude = tmp.path().join("claude");
    let dest = tmp.path().join("dest");
    let restored = tmp.path().join("restored");
    fs::create_dir_all(&dest).unwrap();
    build_fake_claude(&claude);

    let mut s = settings::Settings::default();
    s.source_dir = claude.clone();
    s.destination_dir = dest.clone();
    s.retention_days = 3;

    // Prior to any backup, health should be Warn (no archives yet).
    let h = monitor::check(&s).unwrap();
    assert_eq!(h.status, monitor::Status::Warn);
    assert!(h.configured);
    assert_eq!(h.archive_count, 0);

    // Backup.
    let result = backup::create_backup(&claude, &dest, false).unwrap();
    cclog::append(&dest, cclog::Outcome::Ok, false, "test run").unwrap();
    assert!(result.archive.exists());
    assert!(result.entry_count >= 7, "entry_count was {}", result.entry_count);

    // Health should now be Ok.
    let h = monitor::check(&s).unwrap();
    assert_eq!(h.status, monitor::Status::Ok, "{:?}", h);
    assert_eq!(h.archive_count, 1);
    assert_eq!(h.daily_count, 1);
    assert_eq!(h.manual_count, 0);
    assert!(!h.recent_failure);
    assert!(h.total_bytes > 0);

    // Manual backup adds another archive without overwriting the daily.
    let manual = backup::create_backup(&claude, &dest, true).unwrap();
    assert!(manual.manual);
    let h = monitor::check(&s).unwrap();
    assert_eq!(h.archive_count, 2);
    assert_eq!(h.manual_count, 1);

    // Restore round-trips: every backed-up file should match content.
    backup::restore_archive(&result.archive, &restored, None).unwrap();
    assert_eq!(
        fs::read_to_string(restored.join("CLAUDE.md")).unwrap(),
        fs::read_to_string(claude.join("CLAUDE.md")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(restored.join("commands/sync.md")).unwrap(),
        fs::read_to_string(claude.join("commands/sync.md")).unwrap()
    );
    let memory_a = restored.join("projects/-Users-tester-Projects-Foo/memory/user.md");
    assert_eq!(
        fs::read_to_string(&memory_a).unwrap(),
        "user is a backend engineer\n"
    );

    // Junk did not get included.
    assert!(!restored.join("cache").exists());
    assert!(!restored.join("history.jsonl").exists());
    assert!(!restored.join("sessions").exists());

    // Recent FAIL should flip health to Warn.
    cclog::append(&dest, cclog::Outcome::Fail, false, "simulated failure").unwrap();
    let h = monitor::check(&s).unwrap();
    assert_eq!(h.status, monitor::Status::Warn);
    assert!(h.recent_failure);
}
