// Hide the console window on Windows in release builds. Without this, a tray
// app would still pop a black cmd window every time it launches.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Datelike, Local};
use claude_code_backup_lib::{backup, log as cclog, monitor, settings};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIconBuilder, TrayIconEvent};
use tauri::{
    image::Image, AppHandle, Emitter, Manager, RunEvent, State, WindowEvent,
};

#[derive(Default)]
struct AppState {
    settings: Mutex<settings::Settings>,
    last_health: Mutex<Option<monitor::HealthReport>>,
    last_scheduled_run_day: Mutex<Option<chrono::NaiveDate>>,
    /// Last status we observed — drives "edge" detection so we only fire a
    /// notification on the Ok → Warn transition, not every refresh while red.
    last_status: Mutex<Option<monitor::Status>>,
}

#[derive(Serialize, Clone)]
struct OperationOutcome {
    ok: bool,
    message: String,
    detail: Option<String>,
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let state = Arc::new(AppState::default());

    // Load persisted settings up front so the tray label can render correctly
    // even before the user opens the settings window.
    if let Ok(s) = settings::Settings::load() {
        if let Ok(mut guard) = state.settings.lock() {
            *guard = s;
        }
    }

    let state_for_setup = state.clone();
    let state_for_runtime = state.clone();

    tauri::Builder::default()
        // Single-instance plugin must be registered FIRST. If a second copy of
        // the binary is launched (double-click while the tray app is already
        // running), the second one fires this callback and exits, and we use
        // the callback to surface the existing settings window.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(win) = app.get_webview_window("settings") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None, // CLI args to pass on autostart — none.
        ))
        .manage(state_for_runtime)
        .invoke_handler(tauri::generate_handler![
            cmd_get_settings,
            cmd_save_settings,
            cmd_get_health,
            cmd_run_backup_now,
            cmd_list_archives,
            cmd_restore_archive,
            cmd_restore_archive_encrypted,
            cmd_peek_archive,
            cmd_detect_archive_username,
            cmd_open_destination,
            cmd_open_log,
            cmd_reveal_in_finder,
            cmd_get_recent_log,
            cmd_get_app_info,
            cmd_pick_directory,
            cmd_pick_file,
        ])
        .setup(move |app| {
            build_tray(app, state_for_setup.clone())?;
            spawn_monitor_loop(app.handle().clone(), state_for_setup.clone());

            // First-run UX: if the destination is unconfigured, auto-show
            // the settings window so the user can pick one. Otherwise stay
            // hidden — we live in the menu bar.
            let unconfigured = state_for_setup
                .settings
                .lock()
                .ok()
                .map(|s| s.destination_dir.as_os_str().is_empty())
                .unwrap_or(true);
            if unconfigured {
                if let Some(win) = app.handle().get_webview_window("settings") {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build Tauri app")
        .run(|app_handle, event| match event {
            RunEvent::WindowEvent {
                event: WindowEvent::CloseRequested { api, .. },
                label,
                ..
            } => {
                // Closing ANY window hides it instead of quitting the whole
                // app — we live in the menu bar. We only ever have the
                // settings window today, but dropping the label check makes
                // this robust to future windows AND to Windows-side close
                // paths (Alt+F4, taskbar Close, etc.) that previously got
                // through the conditional and quit the app.
                api.prevent_close();
                if let Some(win) = app_handle.get_webview_window(&label) {
                    let _ = win.hide();
                }
            }
            RunEvent::ExitRequested { api, .. } => {
                // Allow exit only via our explicit Quit menu item.
                api.prevent_exit();
            }
            _ => {}
        });
}

fn build_tray(app: &mut tauri::App, state: Arc<AppState>) -> tauri::Result<()> {
    let handle = app.handle();

    let status_item = MenuItem::with_id(handle, "status", "Checking…", false, None::<&str>)?;
    let backup_item = MenuItem::with_id(handle, "backup_now", "Backup Now", true, None::<&str>)?;
    let restore_item = MenuItem::with_id(handle, "restore", "Restore…", true, None::<&str>)?;
    let settings_item = MenuItem::with_id(handle, "settings", "Open Settings", true, None::<&str>)?;
    let open_dest = MenuItem::with_id(handle, "open_dest", "Open Backups Folder", true, None::<&str>)?;
    let open_log = MenuItem::with_id(handle, "open_log", "Open Log", true, None::<&str>)?;
    let refresh = MenuItem::with_id(handle, "refresh", "Refresh", true, None::<&str>)?;
    let about_item = MenuItem::with_id(
        handle,
        "about",
        format!("About Claude Code Backup ({})", env!("CARGO_PKG_VERSION")),
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(handle, "quit", "Quit", true, None::<&str>)?;

    let menu = Menu::with_items(
        handle,
        &[
            &status_item,
            &PredefinedMenuItem::separator(handle)?,
            &backup_item,
            &restore_item,
            &PredefinedMenuItem::separator(handle)?,
            &settings_item,
            &open_dest,
            &open_log,
            &refresh,
            &PredefinedMenuItem::separator(handle)?,
            &about_item,
            &quit,
        ],
    )?;

    // Start red — flips to green only after a successful health check.
    // No "unknown" icon: any state that isn't proven OK is treated as needing
    // attention, so the user only ever sees red or green in the menu bar.
    let icon_bytes = include_bytes!("../icons/tray-warn.png");
    let icon = Image::from_bytes(icon_bytes)?;

    // `icon_as_template` makes macOS tint the icon to match the menu-bar
    // style, which would erase our intentional color (red/green/gray). Off
    // on both platforms.
    //
    // `show_menu_on_left_click(true)` makes both clicks open the menu on
    // both platforms. Right-click opens the menu by default whenever a menu
    // is attached — Windows users expect that, and macOS users get it as a
    // bonus. The explicit setter just makes the cross-platform intent obvious.
    TrayIconBuilder::with_id("main")
        .icon(icon)
        .icon_as_template(false)
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip("Claude Code Backup\nNot configured yet — click for menu")
        .on_menu_event({
            let state = state.clone();
            move |app, event| {
                let id = event.id().as_ref();
                match id {
                    "backup_now" => {
                        let app = app.clone();
                        let state = state.clone();
                        std::thread::spawn(move || {
                            run_manual_backup(&app, state);
                        });
                    }
                    "restore" => {
                        show_settings_window(app, "restore");
                    }
                    "settings" => {
                        show_settings_window(app, "settings");
                    }
                    "open_dest" => {
                        if let Ok(s) = state.settings.lock() {
                            if !s.destination_dir.as_os_str().is_empty() {
                                let _ = open_path(app, &s.destination_dir);
                            }
                        }
                    }
                    "open_log" => {
                        if let Ok(s) = state.settings.lock() {
                            if !s.destination_dir.as_os_str().is_empty() {
                                let _ = open_path(app, &cclog::log_path(&s.destination_dir));
                            }
                        }
                    }
                    "refresh" => {
                        let app = app.clone();
                        let state = state.clone();
                        std::thread::spawn(move || {
                            refresh_status(&app, state);
                        });
                    }
                    "about" => {
                        // The About content lives in the settings window's
                        // About tab — open the window and emit an event that
                        // tells the JS to switch tabs.
                        show_settings_window(app, "about");
                        let _ = app.emit("show-tab", "about");
                    }
                    "quit" => app.exit(0),
                    _ => {}
                }
            }
        })
        .on_tray_icon_event(|_tray, event| {
            if let TrayIconEvent::Click { .. } = event {
                // Click handled implicitly via menu open.
            }
        })
        .build(handle)?;

    // Initial async refresh.
    let state2 = state.clone();
    let handle2 = handle.clone();
    std::thread::spawn(move || {
        refresh_status(&handle2, state2);
    });

    Ok(())
}

fn show_settings_window(app: &AppHandle, _hint: &str) {
    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn open_path(app: &AppHandle, path: &std::path::Path) -> tauri::Result<()> {
    let path_str = path.to_string_lossy().to_string();
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_path(path_str, None::<&str>).ok();
    Ok(())
}

fn run_manual_backup(app: &AppHandle, state: Arc<AppState>) {
    let settings = match state.settings.lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    let issues = settings.validate();
    if !issues.is_empty() {
        notify_outcome(app, false, "Cannot run backup", Some(issues.join("\n")));
        return;
    }
    match backup::create_backup(&settings.source_dir, &settings.destination_dir, true) {
        Ok(r) => {
            let _ = cclog::append(
                &settings.destination_dir,
                cclog::Outcome::Ok,
                true,
                &format!(
                    "{} ({}, {} entries)",
                    r.archive.display(),
                    monitor::human_bytes(r.size_bytes),
                    r.entry_count
                ),
            );
            notify_outcome(
                app,
                true,
                "Backup complete",
                Some(format!(
                    "{}\n{} entries, {}",
                    r.archive.display(),
                    r.entry_count,
                    monitor::human_bytes(r.size_bytes)
                )),
            );
            refresh_status(app, state);
        }
        Err(e) => {
            let _ = cclog::append(
                &settings.destination_dir,
                cclog::Outcome::Fail,
                true,
                &format!("manual backup failed: {}", e),
            );
            notify_outcome(app, false, "Backup failed", Some(format!("{}", e)));
            refresh_status(app, state);
        }
    }
}

fn refresh_status(app: &AppHandle, state: Arc<AppState>) {
    let settings = match state.settings.lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    let report = match monitor::check(&settings) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("health check failed: {}", e);
            return;
        }
    };

    // Two-state icon: green = OK, red = anything else (Warn or Unknown).
    let icon_bytes: &[u8] = match report.status {
        monitor::Status::Ok => include_bytes!("../icons/tray-ok.png"),
        monitor::Status::Warn | monitor::Status::Unknown => {
            include_bytes!("../icons/tray-warn.png")
        }
    };

    if let Some(tray) = app.tray_by_id("main") {
        if let Ok(img) = Image::from_bytes(icon_bytes) {
            let _ = tray.set_icon(Some(img));
        }
        // Multi-line tooltip: status summary on top, destination path below
        // so the user can verify-at-a-glance which folder is being backed up
        // without opening the settings window.
        let dest_line = if settings.destination_dir.as_os_str().is_empty() {
            "Destination not configured".to_string()
        } else {
            format!("→ {}", settings.destination_dir.display())
        };
        let tooltip = format!("Claude Code Backup\n{}\n{}", report.summary, dest_line);
        let _ = tray.set_tooltip(Some(&tooltip));
    }

    if let Ok(mut guard) = state.last_health.lock() {
        *guard = Some(report.clone());
    }

    // Notification edge detection: only fire when the status TRANSITIONS
    // from Ok to Warn — not on every refresh, and not on first boot. The
    // user explicitly opted in via settings.notify_on_red.
    let prev = state.last_status.lock().ok().and_then(|g| *g);
    let now_status = report.status;
    if let Ok(mut g) = state.last_status.lock() {
        *g = Some(now_status);
    }
    if settings.notify_on_red
        && prev == Some(monitor::Status::Ok)
        && now_status == monitor::Status::Warn
    {
        use tauri_plugin_notification::NotificationExt;
        let body = report
            .last_failure_message
            .clone()
            .unwrap_or_else(|| report.summary.clone());
        let _ = app
            .notification()
            .builder()
            .title("Claude Code Backup — Attention required")
            .body(body)
            .show();
    }

    let _ = app.emit("health-updated", &report);
}

fn notify_outcome(app: &AppHandle, ok: bool, title: &str, body: Option<String>) {
    let payload = OperationOutcome {
        ok,
        message: title.to_string(),
        detail: body,
    };
    let _ = app.emit("operation-outcome", &payload);
}

fn spawn_monitor_loop(app: AppHandle, state: Arc<AppState>) {
    std::thread::spawn(move || loop {
        let interval_min = state
            .settings
            .lock()
            .ok()
            .map(|s| s.refresh_interval_minutes)
            .unwrap_or(5)
            .max(1);
        // Catch up on missed scheduled backups whenever we wake.
        maybe_run_scheduled_backup(&app, &state);
        refresh_status(&app, state.clone());
        std::thread::sleep(Duration::from_secs(interval_min as u64 * 60));
    });
}

fn maybe_run_scheduled_backup(app: &AppHandle, state: &Arc<AppState>) {
    let settings = match state.settings.lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    if !settings.validate().is_empty() {
        return;
    }
    let now = Local::now();
    let today = now.date_naive();
    let target = match Local
        .with_ymd_and_hms(now.year(), now.month(), now.day(),
                          settings.schedule_hour as u32,
                          settings.schedule_minute as u32, 0)
        .single()
    {
        Some(t) => t,
        None => return,
    };

    // Already past today's scheduled time?
    if now < target {
        return;
    }

    {
        let last = state.last_scheduled_run_day.lock().ok().and_then(|g| *g);
        if last == Some(today) {
            return;
        }
    }

    // Skip if there's already a daily archive from today.
    if let Ok(archives) = backup::list_archives(&settings.destination_dir) {
        if archives.iter().any(|a| {
            matches!(a.kind, backup::ArchiveKind::Daily)
                && a.modified.date_naive() == today
        }) {
            if let Ok(mut g) = state.last_scheduled_run_day.lock() {
                *g = Some(today);
            }
            return;
        }
    }

    match backup::create_backup(&settings.source_dir, &settings.destination_dir, false) {
        Ok(r) => {
            let _ = cclog::append(
                &settings.destination_dir,
                cclog::Outcome::Ok,
                false,
                &format!(
                    "{} ({}, {} entries)",
                    r.archive.display(),
                    monitor::human_bytes(r.size_bytes),
                    r.entry_count
                ),
            );
            let _ = backup::prune_daily(&settings.destination_dir, settings.retention_days);
            if let Ok(mut g) = state.last_scheduled_run_day.lock() {
                *g = Some(today);
            }
            refresh_status(app, state.clone());
        }
        Err(e) => {
            let _ = cclog::append(
                &settings.destination_dir,
                cclog::Outcome::Fail,
                false,
                &format!("scheduled backup failed: {}", e),
            );
        }
    }
}

use chrono::TimeZone;

// ===== Tauri commands =====

#[tauri::command]
fn cmd_get_settings(state: State<'_, Arc<AppState>>) -> Result<settings::Settings, String> {
    state
        .settings
        .lock()
        .map(|g| g.clone())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_save_settings(
    new_settings: settings::Settings,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<settings::Settings, String> {
    new_settings.save().map_err(|e| e.to_string())?;
    if let Ok(mut guard) = state.settings.lock() {
        *guard = new_settings.clone();
    }

    // Sync OS-level auto-launch state to match what the user just saved.
    // Errors here are non-fatal — surface via the operation-outcome channel
    // so the user can act, but don't fail the whole save.
    use tauri_plugin_autostart::ManagerExt;
    let mgr = app.autolaunch();
    let want = new_settings.auto_launch;
    let res = if want { mgr.enable() } else { mgr.disable() };
    if let Err(e) = res {
        notify_outcome(
            &app,
            false,
            "Auto-launch toggle failed",
            Some(format!("{}", e)),
        );
    }

    let st = state.inner().clone();
    std::thread::spawn(move || refresh_status(&app, st));
    Ok(new_settings)
}

#[tauri::command]
fn cmd_get_health(
    state: State<'_, Arc<AppState>>,
) -> Result<monitor::HealthReport, String> {
    let s = state
        .settings
        .lock()
        .map(|g| g.clone())
        .map_err(|e| e.to_string())?;
    monitor::check(&s).map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_run_backup_now(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<backup::BackupResult, String> {
    let s = state
        .settings
        .lock()
        .map(|g| g.clone())
        .map_err(|e| e.to_string())?;
    let issues = s.validate();
    if !issues.is_empty() {
        return Err(issues.join("\n"));
    }
    let r = backup::create_backup(&s.source_dir, &s.destination_dir, true)
        .map_err(|e| e.to_string())?;
    cclog::append(
        &s.destination_dir,
        cclog::Outcome::Ok,
        true,
        &format!(
            "{} ({}, {} entries)",
            r.archive.display(),
            monitor::human_bytes(r.size_bytes),
            r.entry_count
        ),
    )
    .ok();
    let st = state.inner().clone();
    std::thread::spawn(move || refresh_status(&app, st));
    Ok(r)
}

#[tauri::command]
fn cmd_list_archives(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<backup::ArchiveInfo>, String> {
    let s = state
        .settings
        .lock()
        .map(|g| g.clone())
        .map_err(|e| e.to_string())?;
    backup::list_archives(&s.destination_dir).map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_restore_archive(
    archive_path: String,
    target_path: String,
    remap_username: Option<String>,
) -> Result<backup::RestoreResult, String> {
    let archive = PathBuf::from(archive_path);
    let target = PathBuf::from(target_path);
    let new_user = whoami_string();
    let remap = remap_username.as_deref().map(|old| (old, new_user.as_str()));
    backup::restore_archive(&archive, &target, remap).map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_detect_archive_username(archive_path: String) -> Result<Option<String>, String> {
    let p = PathBuf::from(archive_path);
    backup::detect_archive_username(&p).map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_open_destination(state: State<'_, Arc<AppState>>, app: AppHandle) -> Result<(), String> {
    let s = state.settings.lock().map_err(|e| e.to_string())?.clone();
    if s.destination_dir.as_os_str().is_empty() {
        return Err("Destination is not configured".into());
    }
    open_path(&app, &s.destination_dir).map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_open_log(state: State<'_, Arc<AppState>>, app: AppHandle) -> Result<(), String> {
    let s = state.settings.lock().map_err(|e| e.to_string())?.clone();
    open_path(&app, &cclog::log_path(&s.destination_dir)).map_err(|e| e.to_string())
}

#[tauri::command]
async fn cmd_pick_directory(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
    app.dialog().file().pick_folder(move |path| {
        let _ = tx.send(path.map(|p| p.to_string()));
    });
    rx.recv().map_err(|e| e.to_string())
}

#[tauri::command]
async fn cmd_pick_file(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
    app.dialog()
        .file()
        .add_filter("Backup archive", &["tar.gz", "gz"])
        .pick_file(move |path| {
            let _ = tx.send(path.map(|p| p.to_string()));
        });
    rx.recv().map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_restore_archive_encrypted(
    archive_path: String,
    target_path: String,
    remap_username: Option<String>,
    passphrase: Option<String>,
) -> Result<backup::RestoreResult, String> {
    let archive = PathBuf::from(archive_path);
    let target = PathBuf::from(target_path);
    let new_user = whoami_string();
    let remap = remap_username.as_deref().map(|old| (old, new_user.as_str()));
    backup::restore_archive_with_passphrase(&archive, &target, remap, passphrase.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_peek_archive(
    archive_path: String,
    passphrase: Option<String>,
) -> Result<Vec<backup::ArchivePreviewEntry>, String> {
    let archive = PathBuf::from(archive_path);
    backup::peek_archive(&archive, passphrase.as_deref(), 50).map_err(|e| e.to_string())
}

#[tauri::command]
fn cmd_reveal_in_finder(path: String) -> Result<(), String> {
    let p = std::path::Path::new(&path);
    if !p.exists() {
        return Err(format!("Path does not exist: {}", path));
    }
    #[cfg(target_os = "macos")]
    {
        // `open -R <path>` reveals (selects) the file in Finder rather than
        // opening it.
        std::process::Command::new("open")
            .arg("-R")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "windows")]
    {
        // explorer.exe /select,<path>  → opens the parent dir with the file
        // selected. Comma is mandatory; quoting handled by Command.
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", path))
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        // Linux has no universal "reveal" — open the parent directory.
        if let Some(parent) = p.parent() {
            std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[tauri::command]
fn cmd_get_recent_log(
    limit: usize,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<cclog::LogEntry>, String> {
    let s = state.settings.lock().map_err(|e| e.to_string())?.clone();
    if s.destination_dir.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    cclog::read_recent(&s.destination_dir, limit).map_err(|e| e.to_string())
}

#[derive(Serialize, Clone)]
struct AppInfo {
    name: String,
    version: String,
    repo_url: String,
    license: String,
}

#[tauri::command]
fn cmd_get_app_info() -> AppInfo {
    AppInfo {
        name: "Claude Code Backup".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        repo_url: "https://github.com/ejuden/claude-code-backup".into(),
        license: "MIT".into(),
    }
}

fn whoami_string() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default()
}
