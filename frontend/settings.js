const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);

async function loadSettings() {
  const s = await invoke("cmd_get_settings");
  $("source_dir").value = s.source_dir || "";
  $("destination_dir").value = s.destination_dir || "";
  $("schedule_hour").value = s.schedule_hour;
  $("schedule_minute").value = s.schedule_minute;
  $("retention_days").value = s.retention_days;
  $("stale_threshold_hours").value = s.stale_threshold_hours;
  $("refresh_interval_minutes").value = s.refresh_interval_minutes;
  $("catch_up_on_launch").checked = !!s.catch_up_on_launch;
  $("auto_launch").checked = !!s.auto_launch;
  $("notify_on_red").checked = s.notify_on_red !== false;
  $("encryption_passphrase").value = s.encryption_passphrase || "";
}

async function saveSettings() {
  const newSettings = {
    source_dir: $("source_dir").value,
    destination_dir: $("destination_dir").value,
    schedule_hour: parseInt($("schedule_hour").value, 10) || 0,
    schedule_minute: parseInt($("schedule_minute").value, 10) || 0,
    retention_days: parseInt($("retention_days").value, 10) || 30,
    stale_threshold_hours: parseInt($("stale_threshold_hours").value, 10) || 25,
    refresh_interval_minutes: parseInt($("refresh_interval_minutes").value, 10) || 5,
    catch_up_on_launch: $("catch_up_on_launch").checked,
    auto_launch: $("auto_launch").checked,
    notify_on_red: $("notify_on_red").checked,
    encryption_passphrase: $("encryption_passphrase").value,
  };
  const status = $("save-status");
  status.textContent = "";
  try {
    await invoke("cmd_save_settings", { newSettings });
    status.textContent = "Saved.";
    status.className = "hint ok";
    setTimeout(() => { status.textContent = ""; }, 2500);
    refreshHealth();
    refreshArchives();
    refreshActivity();
  } catch (e) {
    status.textContent = "Save failed: " + e;
    status.className = "hint warn";
  }
}

async function refreshHealth() {
  try {
    const h = await invoke("cmd_get_health");
    renderHealth(h);
  } catch (e) {
    $("status-summary").textContent = "Error: " + e;
  }
}

function renderHealth(h) {
  $("status-summary").textContent = h.summary;
  const dot = $("status-dot");
  dot.className = "dot " + h.status;

  // Surface the most recent FAIL message inline so users don't have to dig
  // through the log to learn why the icon went red.
  const detail = $("status-detail");
  if (h.last_failure_message && h.recent_failure) {
    detail.textContent = "Last failure: " + h.last_failure_message;
    detail.classList.remove("hidden");
  } else if (h.issues && h.issues.length > 0 && h.status !== "ok") {
    detail.textContent = h.issues.join(" · ");
    detail.classList.remove("hidden");
  } else {
    detail.classList.add("hidden");
  }
}

async function refreshArchives() {
  let archives = [];
  try {
    archives = await invoke("cmd_list_archives");
  } catch (e) {
    console.warn(e);
  }
  const tbody = document.querySelector("#archives-table tbody");
  tbody.innerHTML = "";
  if (!archives || archives.length === 0) {
    $("archives-empty").classList.remove("hidden");
    return;
  }
  $("archives-empty").classList.add("hidden");
  for (const a of archives) {
    const tr = document.createElement("tr");
    const enc = a.filename.endsWith(".age") ? " 🔒" : "";
    tr.innerHTML = `
      <td>${escapeHtml(a.filename)}${enc}</td>
      <td>${formatDate(a.modified)}</td>
      <td>${humanBytes(a.size_bytes)}</td>
      <td>${a.kind}</td>
      <td><button class="link" data-reveal="${escapeHtml(a.path)}">Reveal</button></td>
    `;
    tbody.appendChild(tr);
  }
  // Wire up Reveal buttons.
  tbody.querySelectorAll("button[data-reveal]").forEach((btn) => {
    btn.addEventListener("click", () => {
      invoke("cmd_reveal_in_finder", { path: btn.dataset.reveal })
        .catch((e) => alert("Reveal failed: " + e));
    });
  });
}

async function refreshActivity() {
  let entries = [];
  try {
    entries = await invoke("cmd_get_recent_log", { limit: 50 });
  } catch (e) {
    console.warn(e);
  }
  const tbody = document.querySelector("#activity-table tbody");
  tbody.innerHTML = "";
  if (!entries || entries.length === 0) {
    $("activity-empty").classList.remove("hidden");
    return;
  }
  $("activity-empty").classList.add("hidden");
  for (const e of entries) {
    const tr = document.createElement("tr");
    const cls = e.outcome === "Ok" ? "ok" : "warn";
    tr.innerHTML = `
      <td>${formatDate(e.timestamp)}</td>
      <td><span class="badge ${cls}">${e.outcome}</span></td>
      <td>${e.manual ? "Yes" : ""}</td>
      <td class="msg">${escapeHtml(e.message)}</td>
    `;
    tbody.appendChild(tr);
  }
}

async function refreshAbout() {
  try {
    const info = await invoke("cmd_get_app_info");
    $("about-name").textContent = info.name;
    $("about-version").textContent = info.version;
    $("about-license").textContent = info.license;
    const link = $("about-repo");
    link.href = info.repo_url;
    link.textContent = info.repo_url + " →";
  } catch (e) {
    console.warn(e);
  }
}

function escapeHtml(s) {
  return String(s)
    .replace(/&/g, "&amp;").replace(/</g, "&lt;")
    .replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}
function formatDate(s) {
  try {
    const d = new Date(s);
    return d.toLocaleString();
  } catch { return s; }
}
function humanBytes(n) {
  if (n >= 1024 * 1024 * 1024) return (n / (1024**3)).toFixed(1) + " GB";
  if (n >= 1024 * 1024) return (n / (1024**2)).toFixed(1) + " MB";
  if (n >= 1024) return Math.round(n / 1024) + " KB";
  return n + " B";
}

// ===== Tabs =====
function activateTab(name) {
  document.querySelectorAll(".tab").forEach((x) => x.classList.remove("active"));
  document.querySelectorAll(".tab-panel").forEach((x) => x.classList.remove("active"));
  const tab = document.querySelector(`.tab[data-tab="${name}"]`);
  const panel = document.getElementById("tab-" + name);
  if (tab && panel) {
    tab.classList.add("active");
    panel.classList.add("active");
    if (name === "archives") refreshArchives();
    if (name === "activity") refreshActivity();
    if (name === "about") refreshAbout();
  }
}
document.querySelectorAll(".tab").forEach((t) => {
  t.addEventListener("click", () => activateTab(t.dataset.tab));
});

// ===== Pickers =====
document.querySelectorAll("button[data-pick]").forEach((btn) => {
  btn.addEventListener("click", async () => {
    const target = btn.dataset.pick;
    let path;
    if (target === "restore_archive") {
      path = await invoke("cmd_pick_file");
    } else {
      path = await invoke("cmd_pick_directory");
    }
    if (path) {
      $(target).value = path;
      if (target === "restore_archive") {
        await tryAutoDetectRemap(path);
      }
    }
  });
});

async function tryAutoDetectRemap(archivePath) {
  // For unencrypted archives we can read the username right away. For
  // encrypted ones we'd need the passphrase first — defer until restore.
  if (archivePath.endsWith(".age")) return;
  try {
    const oldUser = await invoke("cmd_detect_archive_username", { archivePath });
    if (oldUser) {
      $("remap_user_old").value = oldUser;
      $("remap_user_new").value = (await getCurrentUser()) || "";
    }
  } catch (e) { console.warn(e); }
}

async function getCurrentUser() {
  const src = $("source_dir").value;
  const m = src.match(/[\\\/](?:Users|home)[\\\/]([^\\\/]+)/);
  return m ? m[1] : "";
}

$("remap_user_enabled").addEventListener("change", (e) => {
  const on = e.target.checked;
  $("remap_user_old").disabled = !on;
  $("remap_user_new").disabled = !on;
});

// ===== Buttons =====
$("save").addEventListener("click", saveSettings);

$("backup-now").addEventListener("click", async () => {
  const btn = $("backup-now");
  btn.disabled = true;
  btn.textContent = "Backing up…";
  try {
    await invoke("cmd_run_backup_now");
    btn.textContent = "Done";
    setTimeout(() => { btn.textContent = "Backup Now"; }, 1500);
    refreshHealth();
    refreshArchives();
    refreshActivity();
  } catch (e) {
    btn.textContent = "Failed";
    alert("Backup failed: " + e);
    setTimeout(() => { btn.textContent = "Backup Now"; }, 1500);
  } finally {
    btn.disabled = false;
  }
});

$("open-dest").addEventListener("click", () => invoke("cmd_open_destination").catch((e) => alert(e)));
$("open-log").addEventListener("click", () => invoke("cmd_open_log").catch((e) => alert(e)));
$("refresh-activity").addEventListener("click", refreshActivity);

$("preview").addEventListener("click", async () => {
  const archive = $("restore_archive").value;
  if (!archive) { alert("Pick an archive first."); return; }
  const passphrase = archive.endsWith(".age")
    ? ($("restore_passphrase").value || null)
    : null;
  if (archive.endsWith(".age") && !passphrase) {
    alert("This archive is encrypted. Enter the passphrase to preview.");
    return;
  }
  const panel = $("preview-panel");
  const tbody = document.querySelector("#preview-table tbody");
  tbody.innerHTML = "";
  panel.classList.remove("hidden");
  try {
    const entries = await invoke("cmd_peek_archive", { archivePath: archive, passphrase });
    if (!entries || entries.length === 0) {
      tbody.innerHTML = '<tr><td colspan="3"><em>Empty</em></td></tr>';
    } else {
      for (const e of entries) {
        const tr = document.createElement("tr");
        tr.innerHTML = `
          <td>${escapeHtml(e.path)}</td>
          <td>${humanBytes(e.size_bytes)}</td>
          <td>${e.is_dir ? "dir" : "file"}</td>
        `;
        tbody.appendChild(tr);
      }
    }
  } catch (e) {
    tbody.innerHTML = `<tr><td colspan="3" class="warn">Preview failed: ${escapeHtml(String(e))}</td></tr>`;
  }
});

$("restore").addEventListener("click", async () => {
  const archive = $("restore_archive").value;
  const target = $("restore_target").value;
  if (!archive || !target) {
    alert("Pick an archive and a target directory.");
    return;
  }
  if (!confirm("Restore " + archive + "\ninto\n" + target + "\n\nAny existing content will be stashed first. Continue?")) {
    return;
  }
  const status = $("restore-status");
  status.textContent = "Restoring…";
  status.className = "hint";
  try {
    const remap = $("remap_user_enabled").checked
      ? $("remap_user_old").value || null
      : null;
    const passphrase = archive.endsWith(".age")
      ? ($("restore_passphrase").value || null)
      : null;
    const result = await invoke("cmd_restore_archive_encrypted", {
      archivePath: archive,
      targetPath: target,
      remapUsername: remap,
      passphrase,
    });
    status.textContent = result.stashed
      ? "Restored. Previous content stashed at: " + result.stashed
      : "Restored.";
    status.className = "hint ok";
  } catch (e) {
    status.textContent = "Restore failed: " + e;
    status.className = "hint warn";
  }
});

// ===== Live updates =====
listen("health-updated", (event) => {
  renderHealth(event.payload);
});
listen("operation-outcome", (event) => {
  const o = event.payload;
  if (o.detail) console.log(o.message + ": " + o.detail);
});
listen("show-tab", (event) => {
  if (typeof event.payload === "string") activateTab(event.payload);
});

// Initial load.
loadSettings()
  .then(refreshHealth)
  .then(refreshArchives)
  .then(refreshActivity);
