use crate::config::{
    AppConfig, BisyncTier, FolderMappingMode, PerformanceProfile, RemoteProfile, SyncMode,
    ThemePreference, ThermalPolicy,
};
use crate::scheduler::{RuntimeState, SyncCommand, SyncCommandSender};
use crate::smart_sync::{FolderActivity, SmartActivityLedger};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};

/// Signal sent from IPC to the daemon's `EngineManager` to hot-reload `rcd`, mounts, and CFAPI roots.
#[derive(Debug, Clone)]
pub enum EngineControlCmd {
    Reload,
}

pub type EngineControlSender = UnboundedSender<EngineControlCmd>;

/// Returns the localhost IPC port derived cleanly from `rcd_port` (default `55722`).
pub fn ipc_port_for(cfg: &AppConfig) -> u16 {
    cfg.rclone.rcd_port.saturating_add(1)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub config: AppConfig,
    pub config_path: String,
    pub state: RuntimeState,
    pub ledger_folders: HashMap<String, FolderActivity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UiAction {
    SyncAllNow,
    SyncTier0Now,
    SyncSingleFolder(String),
    PauseHours(i64),
    PauseIndefinitely,
    Resume,
    SetSyncMode(SyncMode),
    SetPerformance(PerformanceProfile),
    SetThermalPolicy(ThermalPolicy),
    SetTelemetryRecording { enabled: bool, sample_secs: u64 },
    ClearHistory,
    ClearLogs,
    AddFolder {
        folder: String,
        tier_idx: usize,
        #[serde(default)]
        remote_target: Option<String>,
        #[serde(default)]
        smart_pin: Option<String>,
    },
    RemoveFolder { folder: String },
    UpdateSmartSchedule {
        tier0_minutes: u64,
        tier1_minutes: u64,
        tier2_minutes: u64,
        tier3_minutes: u64,
        hot_window_hours: i64,
        warm_window_hours: i64,
        cool_window_days: i64,
    },
    UpdateFixedTiers {
        tiers: Vec<BisyncTier>,
    },
    SetFolderSmartPin {
        folder: String,
        tier_key: Option<String>,
    },
    SetFolderFixedTier {
        folder: String,
        tier_idx: usize,
    },
    SetFolderMappingMode(FolderMappingMode),
    SetFolderRemote {
        folder: String,
        remote_target: String,
    },
    SetCloudDeltaEnabled(bool),
    SetTheme(ThemePreference),
    SaveAppSettings(AppConfig),
    ReloadEngines,
    SetRcloneBinaryAndReload {
        binary_path: String,
        config_path: Option<String>,
    },
    SaveRemotesAndReload {
        remotes: Vec<RemoteProfile>,
    },
    RemoveRemoteCleanup {
        name: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResponse {
    pub ok: bool,
    pub message: String,
}

/// Spawns a tiny localhost-only HTTP/JSON IPC server inside the headless daemon so the
/// on-demand `cloudstream ui` process can render live state and dispatch actions without
/// the daemon ever touching OpenGL/winit.
pub async fn spawn_ipc_server(
    port: u16,
    cfg: Arc<Mutex<AppConfig>>,
    cfg_path: PathBuf,
    state: Arc<Mutex<RuntimeState>>,
    ledger: Arc<Mutex<SmartActivityLedger>>,
    cmd_tx: SyncCommandSender,
    engine_tx: EngineControlSender,
    shutdown: Arc<AtomicBool>,
) {
    let addr = format!("127.0.0.1:{}", port);
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => {
            info!("Localhost UI IPC server listening on http://{}", addr);
            l
        }
        Err(e) => {
            warn!("Failed to bind localhost UI IPC on {}: {}", addr, e);
            return;
        }
    };

    while !shutdown.load(Ordering::Relaxed) {
        tokio::select! {
            accept_res = listener.accept() => {
                if let Ok((mut stream, _)) = accept_res {
                    let cfg = cfg.clone();
                    let cfg_path = cfg_path.clone();
                    let state = state.clone();
                    let ledger = ledger.clone();
                    let cmd_tx = cmd_tx.clone();
                    let engine_tx = engine_tx.clone();
                    tokio::spawn(async move {
                        let _ = handle_connection(&mut stream, &cfg, &cfg_path, &state, &ledger, &cmd_tx, &engine_tx).await;
                    });
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}

async fn handle_connection(
    stream: &mut tokio::net::TcpStream,
    cfg: &Arc<Mutex<AppConfig>>,
    cfg_path: &PathBuf,
    state: &Arc<Mutex<RuntimeState>>,
    ledger: &Arc<Mutex<SmartActivityLedger>>,
    cmd_tx: &SyncCommandSender,
    engine_tx: &EngineControlSender,
) -> Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return Ok(());
        }
    }

    let (first_line, content_len) = {
        let headers_str = String::from_utf8_lossy(&buf[..header_end]);
        let fl = headers_str.lines().next().unwrap_or("").to_string();
        let cl: usize = headers_str
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0)
            .min(1024 * 1024);
        (fl, cl)
    };

    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    let body = &buf[header_end..(header_end + content_len).min(buf.len())];

    let (status_line, resp_json) = if first_line.starts_with("GET /snapshot") {
        let snap = UiSnapshot {
            config: cfg.lock().unwrap().clone(),
            config_path: cfg_path.to_string_lossy().into_owned(),
            state: state.lock().unwrap().clone(),
            ledger_folders: ledger.lock().unwrap().folders.clone(),
        };
        (
            "HTTP/1.1 200 OK",
            serde_json::to_string(&snap).unwrap_or_else(|_| "{}".into()),
        )
    } else if first_line.starts_with("POST /action") {
        match serde_json::from_slice::<UiAction>(body) {
            Ok(action) => {
                let res = apply_action(action, cfg, cfg_path, state, ledger, cmd_tx, engine_tx);
                (
                    "HTTP/1.1 200 OK",
                    serde_json::to_string(&res).unwrap_or_else(|_| "{}".into()),
                )
            }
            Err(e) => {
                let res = ActionResponse {
                    ok: false,
                    message: format!("Invalid action JSON: {}", e),
                };
                (
                    "HTTP/1.1 400 Bad Request",
                    serde_json::to_string(&res).unwrap_or_else(|_| "{}".into()),
                )
            }
        }
    } else {
        (
            "HTTP/1.1 404 Not Found",
            r#"{"ok":false,"message":"Not found"}"#.into(),
        )
    };

    let http_resp = format!(
        "{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status_line,
        resp_json.len(),
        resp_json
    );
    stream.write_all(http_resp.as_bytes()).await?;
    let _ = stream.shutdown().await;
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Persists runtime mode, performance, thermal policy, and telemetry recording flags back to `cloudstream.toml`.
pub fn persist_config_direct(
    cfg: &Arc<Mutex<AppConfig>>,
    cfg_path: &PathBuf,
    state: &Arc<Mutex<RuntimeState>>,
) -> ActionResponse {
    persist_config(cfg, cfg_path, state)
}

fn persist_config(
    cfg: &Arc<Mutex<AppConfig>>,
    cfg_path: &PathBuf,
    state: &Arc<Mutex<RuntimeState>>,
) -> ActionResponse {
    let mut c = cfg.lock().unwrap();
    if let Ok(st) = state.lock() {
        c.smart_sync.mode = st.sync_mode;
        c.performance.profile = st.performance;
        c.thermal.policy = st.thermal_policy;
        c.thermal.enabled = st.thermal_policy != ThermalPolicy::Off;
        c.thermal.record_telemetry_history = st.record_telemetry;
        c.thermal.history_sample_secs = st.history_sample_secs;
    }
    match c.save(cfg_path) {
        Ok(()) => ActionResponse {
            ok: true,
            message: format!("Saved settings to {}", cfg_path.display()),
        },
        Err(e) => ActionResponse {
            ok: false,
            message: format!("Failed saving config: {}", e),
        },
    }
}

fn apply_action(
    action: UiAction,
    cfg: &Arc<Mutex<AppConfig>>,
    cfg_path: &PathBuf,
    state: &Arc<Mutex<RuntimeState>>,
    ledger: &Arc<Mutex<SmartActivityLedger>>,
    cmd_tx: &SyncCommandSender,
    engine_tx: &EngineControlSender,
) -> ActionResponse {
    match action {
        UiAction::SyncAllNow => {
            let _ = cmd_tx.send(SyncCommand::SyncAllNow);
            ActionResponse {
                ok: true,
                message: "Triggered immediate bisync for all offline folders.".into(),
            }
        }
        UiAction::SyncTier0Now => {
            let _ = cmd_tx.send(SyncCommand::SyncTier0Now);
            ActionResponse {
                ok: true,
                message: "Triggered immediate Tier 0 (Hot) sync.".into(),
            }
        }
        UiAction::SyncSingleFolder(folder) => {
            let _ = cmd_tx.send(SyncCommand::SyncSingleFolderNow(folder.clone()));
            ActionResponse {
                ok: true,
                message: format!("Queued immediate sync for '{}'", folder),
            }
        }
        UiAction::PauseHours(h) => {
            state.lock().unwrap().pause_for_hours(h);
            ActionResponse {
                ok: true,
                message: format!("Paused sync for {} hours.", h),
            }
        }
        UiAction::PauseIndefinitely => {
            state.lock().unwrap().pause_indefinitely();
            ActionResponse {
                ok: true,
                message: "Paused sync indefinitely.".into(),
            }
        }
        UiAction::Resume => {
            state.lock().unwrap().resume();
            ActionResponse {
                ok: true,
                message: "Resumed sync.".into(),
            }
        }
        UiAction::SetSyncMode(mode) => {
            state.lock().unwrap().sync_mode = mode;
            persist_config(cfg, cfg_path, state)
        }
        UiAction::SetPerformance(perf) => {
            state.lock().unwrap().performance = perf;
            persist_config(cfg, cfg_path, state)
        }
        UiAction::SetThermalPolicy(pol) => {
            state.lock().unwrap().thermal_policy = pol;
            persist_config(cfg, cfg_path, state)
        }
        UiAction::SetTelemetryRecording {
            enabled,
            sample_secs,
        } => {
            {
                let mut st = state.lock().unwrap();
                st.record_telemetry = enabled;
                st.history_sample_secs = sample_secs.max(2);
                st.push_log(format!(
                    "Live telemetry history recording set to {} ({}s).",
                    enabled,
                    sample_secs.max(2)
                ));
            }
            persist_config(cfg, cfg_path, state)
        }
        UiAction::ClearHistory => {
            state.lock().unwrap().history.clear();
            ActionResponse {
                ok: true,
                message: "Cleared telemetry history buffer.".into(),
            }
        }
        UiAction::ClearLogs => {
            state.lock().unwrap().logs.clear();
            ActionResponse {
                ok: true,
                message: "Cleared activity log.".into(),
            }
        }
        UiAction::AddFolder {
            folder,
            tier_idx,
            remote_target,
            smart_pin,
        } => {
            let clean = folder.trim().replace('\\', "/").trim_matches('/').to_string();
            if !clean.is_empty() {
                let mut c = cfg.lock().unwrap();
                while c.bisync.tiers.len() <= tier_idx {
                    let next_num = c.bisync.tiers.len() + 1;
                    c.bisync.tiers.push(BisyncTier {
                        name: format!("tier{}", next_num),
                        interval_minutes: 60,
                        folders: Vec::new(),
                    });
                }
                let already_exists = c
                    .bisync
                    .tiers
                    .iter()
                    .any(|t| t.folders.iter().any(|f| f.eq_ignore_ascii_case(&clean)));
                if !already_exists {
                    c.bisync.tiers[tier_idx].folders.push(clean.clone());
                }
                if let Some(rt) = remote_target {
                    c.set_folder_remote(&clean, &rt);
                }
                if let Some(pin) = smart_pin {
                    c.smart_sync.set_pinned_tier(&clean, Some(pin));
                }
                drop(c);
                if let Ok(mut lg) = ledger.lock() {
                    lg.folders
                        .entry(clean.clone())
                        .or_insert_with(|| FolderActivity {
                            folder: clean.clone(),
                            last_modified_utc: None,
                            last_synced_utc: None,
                            recent_touches: 0,
                            has_pending_local_changes: false,
                        });
                }
                state
                    .lock()
                    .unwrap()
                    .push_log(format!("Added offline folder '{}'.", clean));
            }
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok && !clean.is_empty() {
                resp.message = format!("Added '{}' to Offline Sync.", clean);
            }
            resp
        }
        UiAction::RemoveFolder { folder } => {
            {
                let mut c = cfg.lock().unwrap();
                for t in &mut c.bisync.tiers {
                    t.folders.retain(|f| !f.eq_ignore_ascii_case(&folder));
                }
                c.smart_sync.set_pinned_tier(&folder, None);
                c.bisync
                    .folder_remotes
                    .retain(|k, _| !k.eq_ignore_ascii_case(&folder));
            }
            if let Ok(mut lg) = ledger.lock() {
                lg.folders.retain(|k, _| !k.eq_ignore_ascii_case(&folder));
                lg.dirty = true;
            }
            state
                .lock()
                .unwrap()
                .push_log(format!("Removed '{}' from offline sync.", folder));
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = format!("Removed '{}' from offline sync (cloud files untouched).", folder);
            }
            resp
        }
        UiAction::UpdateSmartSchedule {
            tier0_minutes,
            tier1_minutes,
            tier2_minutes,
            tier3_minutes,
            hot_window_hours,
            warm_window_hours,
            cool_window_days,
        } => {
            {
                let mut c = cfg.lock().unwrap();
                c.smart_sync.tier0_minutes = tier0_minutes.max(1);
                c.smart_sync.tier1_minutes = tier1_minutes.max(5);
                c.smart_sync.tier2_minutes = tier2_minutes.max(15);
                c.smart_sync.tier3_minutes = tier3_minutes.max(60);
                c.smart_sync.hot_window_hours = hot_window_hours.max(1);
                c.smart_sync.warm_window_hours = warm_window_hours.max(c.smart_sync.hot_window_hours);
                c.smart_sync.cool_window_days = cool_window_days.max(1);
            }
            state
                .lock()
                .unwrap()
                .push_log("Updated Smart Sync tier intervals & activity windows (applied live).");
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = "Smart Sync schedule saved and applied live.".into();
            }
            resp
        }
        UiAction::UpdateFixedTiers { tiers } => {
            {
                let mut c = cfg.lock().unwrap();
                let mut cleaned: Vec<BisyncTier> = tiers
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut t)| {
                        let name = t.name.trim().to_string();
                        t.name = if name.is_empty() {
                            format!("tier{}", i + 1)
                        } else {
                            name
                        };
                        t.interval_minutes = t.interval_minutes.max(5);
                        t
                    })
                    .collect();
                if cleaned.is_empty() {
                    cleaned.push(BisyncTier {
                        name: "tier1".into(),
                        interval_minutes: 30,
                        folders: Vec::new(),
                    });
                }
                c.bisync.tiers = cleaned;
            }
            state
                .lock()
                .unwrap()
                .push_log("Updated Scheduled Sync tier intervals (applied live).");
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = "Scheduled Sync tier intervals saved and applied live.".into();
            }
            resp
        }
        UiAction::SetFolderSmartPin { folder, tier_key } => {
            {
                let mut c = cfg.lock().unwrap();
                c.smart_sync.set_pinned_tier(&folder, tier_key.clone());
            }
            let desc = tier_key
                .as_deref()
                .unwrap_or("Auto (Smart)");
            state
                .lock()
                .unwrap()
                .push_log(format!("Set Smart Tier for '{}' -> {}", folder, desc));
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = format!("Updated '{}' tier to {}.", folder, desc);
            }
            resp
        }
        UiAction::SetFolderFixedTier { folder, tier_idx } => {
            let tier_name = {
                let mut c = cfg.lock().unwrap();
                c.set_folder_fixed_tier(&folder, tier_idx);
                c.bisync
                    .tiers
                    .get(tier_idx)
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| format!("tier{}", tier_idx + 1))
            };
            state
                .lock()
                .unwrap()
                .push_log(format!("Moved '{}' to fixed tier '{}'.", folder, tier_name));
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = format!("Moved '{}' to '{}'.", folder, tier_name);
            }
            resp
        }
        UiAction::SetCloudDeltaEnabled(enabled) => {
            {
                let mut c = cfg.lock().unwrap();
                c.smart_sync.cloud_delta_enabled = enabled;
            }
            if let Ok(mut st) = state.lock() {
                if !enabled {
                    st.cloud_delta_active_remotes.clear();
                }
                st.push_log(if enabled {
                    "Cloud Change Alerts (Delta Watch) enabled."
                } else {
                    "Cloud Change Alerts (Delta Watch) disabled."
                });
            }
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = if enabled {
                    "Cloud Change Alerts (Delta Watch) enabled.".into()
                } else {
                    "Cloud Change Alerts (Delta Watch) disabled.".into()
                };
            }
            resp
        }
        UiAction::SetTheme(theme) => {
            {
                let mut c = cfg.lock().unwrap();
                c.ui.theme = theme;
            }
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = format!("Theme set to {:?}.", theme);
            }
            resp
        }
        UiAction::SetFolderMappingMode(mode) => {
            {
                let mut c = cfg.lock().unwrap();
                c.bisync.mapping_mode = mode;
            }
            let desc = match mode {
                FolderMappingMode::PerRemote => "Separate Folders per Remote",
                FolderMappingMode::MirrorAll => "Mirror Same Folders to Every Active Remote",
            };
            state
                .lock()
                .unwrap()
                .push_log(format!("Folder mapping mode set to '{}'.", desc));
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = format!("Folder mapping set to: {}.", desc);
            }
            resp
        }
        UiAction::SetFolderRemote {
            folder,
            remote_target,
        } => {
            {
                let mut c = cfg.lock().unwrap();
                c.set_folder_remote(&folder, &remote_target);
            }
            let label = if remote_target.trim() == "*" {
                "All Active Remotes (Mirror)".to_string()
            } else {
                remote_target.clone()
            };
            state
                .lock()
                .unwrap()
                .push_log(format!("Assigned '{}' -> {}", folder, label));
            let mut resp = persist_config(cfg, cfg_path, state);
            if resp.ok {
                resp.message = format!("Assigned '{}' to {}.", folder, label);
            }
            resp
        }
        UiAction::ReloadEngines => {
            let _ = engine_tx.send(EngineControlCmd::Reload);
            ActionResponse {
                ok: true,
                message: "Reloading cloud streaming engines...".into(),
            }
        }
        UiAction::SetRcloneBinaryAndReload {
            binary_path,
            config_path,
        } => {
            {
                let mut c = cfg.lock().unwrap();
                c.rclone.binary_path = binary_path;
                if let Some(cp) = config_path {
                    c.rclone.config_path = cp;
                }
            }
            let resp = persist_config(cfg, cfg_path, state);
            let _ = engine_tx.send(EngineControlCmd::Reload);
            if resp.ok {
                ActionResponse {
                    ok: true,
                    message: "Updated rclone path and reloaded cloud engines!".into(),
                }
            } else {
                resp
            }
        }
        UiAction::SaveRemotesAndReload { remotes } => {
            {
                let mut c = cfg.lock().unwrap();
                c.remotes = remotes;
                c.normalize_remotes();
            }
            let resp = persist_config(cfg, cfg_path, state);
            let _ = engine_tx.send(EngineControlCmd::Reload);
            if resp.ok {
                ActionResponse {
                    ok: true,
                    message: "Saved cloud accounts & streaming settings; reloading drives live!".into(),
                }
            } else {
                resp
            }
        }
        UiAction::RemoveRemoteCleanup { name } => {
            let removed = {
                let mut c = cfg.lock().unwrap();
                c.remove_remote_and_mappings(&name)
            };
            if let Some(ref prof) = removed {
                if prof.cfapi_enabled && !prof.cfapi_sync_root.trim().is_empty() {
                    let _ = crate::cfapi::unregister_sync_root_path(&prof.cfapi_sync_root);
                }
            }
            {
                let mut st = state.lock().unwrap();
                st.active_mounts
                    .retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
                st.active_cfapi_roots
                    .retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
                st.mount_errors
                    .retain(|k, _| !k.eq_ignore_ascii_case(&name));
                st.winfsp_mounted = !st.active_mounts.is_empty();
                st.cfapi_connected = !st.active_cfapi_roots.is_empty();
                st.push_log(format!(
                    "Removed cloud account '{}' and cleaned up mounts/mappings.",
                    name
                ));
            }
            let resp = persist_config(cfg, cfg_path, state);
            let _ = engine_tx.send(EngineControlCmd::Reload);
            if resp.ok {
                ActionResponse {
                    ok: true,
                    message: format!("Removed '{}' and reloaded drives cleanly.", name),
                }
            } else {
                resp
            }
        }
        UiAction::SaveAppSettings(new_cfg) => {
            let reload_needed = {
                let mut c = cfg.lock().unwrap();
                let mut any_vol_changed = false;
                for nr in &new_cfg.remotes {
                    if let Some(cur) = c
                        .remotes
                        .iter()
                        .find(|r| r.name.eq_ignore_ascii_case(&nr.name))
                    {
                        if cur.volume_name != nr.volume_name {
                            any_vol_changed = true;
                        }
                    }
                }
                let need_reload = c.rclone.binary_path != new_cfg.rclone.binary_path
                    || c.rclone.config_path != new_cfg.rclone.config_path
                    || c.rclone.rcd_port != new_cfg.rclone.rcd_port
                    || c.winfsp.enabled != new_cfg.winfsp.enabled
                    || c.winfsp.drive_letter != new_cfg.winfsp.drive_letter
                    || c.winfsp.volume_name != new_cfg.winfsp.volume_name
                    || any_vol_changed
                    || c.winfsp.network_mode != new_cfg.winfsp.network_mode
                    || c.winfsp.vfs_cache_max_size != new_cfg.winfsp.vfs_cache_max_size
                    || c.winfsp.vfs_cache_max_age != new_cfg.winfsp.vfs_cache_max_age
                    || c.winfsp.vfs_read_chunk_size != new_cfg.winfsp.vfs_read_chunk_size
                    || c.winfsp.cache_dir != new_cfg.winfsp.cache_dir
                    || c.cfapi.enabled != new_cfg.cfapi.enabled
                    || c.cfapi.sync_root_path != new_cfg.cfapi.sync_root_path
                    || c.cfapi.upload_watcher_enabled != new_cfg.cfapi.upload_watcher_enabled
                    || c.bisync.offline_root != new_cfg.bisync.offline_root;

                // Preserve live schedule/tiers/performance/thermal-policy owned by dedicated tabs,
                // and preserve current primary remote identity managed by Setup & Accounts.
                let cur_primary_name = c.rclone.remote_name.clone();
                let old_primary_vol = c.winfsp.volume_name.clone();
                c.rclone = new_cfg.rclone;
                if !cur_primary_name.is_empty() {
                    c.rclone.remote_name = cur_primary_name;
                }
                c.winfsp = new_cfg.winfsp;
                c.cfapi.enabled = new_cfg.cfapi.enabled;
                c.cfapi.sync_root_path = new_cfg.cfapi.sync_root_path;
                c.cfapi.upload_watcher_enabled = new_cfg.cfapi.upload_watcher_enabled;
                c.cfapi.upload_debounce_secs = new_cfg.cfapi.upload_debounce_secs.max(2);
                c.bisync.enabled = new_cfg.bisync.enabled;
                c.bisync.offline_root = new_cfg.bisync.offline_root;
                c.smart_sync.cloud_delta_enabled = new_cfg.smart_sync.cloud_delta_enabled;
                c.smart_sync.cloud_delta_poll_secs = new_cfg.smart_sync.cloud_delta_poll_secs.clamp(30, 600);
                c.smart_sync.safety_reconcile_hours = new_cfg.smart_sync.safety_reconcile_hours.clamp(1, 72);
                c.thermal.drive_index = new_cfg.thermal.drive_index;
                c.thermal.poll_interval_secs = new_cfg.thermal.poll_interval_secs.max(3);
                c.thermal.max_composite_temp_c = new_cfg.thermal.max_composite_temp_c.clamp(45, 85);

                // Sync customizable mount/display names for ALL connected accounts!
                for nr in &new_cfg.remotes {
                    let trimmed = nr.volume_name.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(cur) = c
                        .remotes
                        .iter_mut()
                        .find(|r| r.name.eq_ignore_ascii_case(&nr.name))
                    {
                        cur.volume_name = trimmed.to_string();
                    }
                }

                // Keep primary remote profile (remotes[0]) in sync so normalize_remotes() never reverts Settings edits!
                let p_mount_enabled = c.winfsp.enabled;
                let p_drive_letter = c.winfsp.drive_letter.trim().to_string();
                let p_winfsp_vol = c.winfsp.volume_name.trim().to_string();
                let p_cfapi_enabled = c.cfapi.enabled;
                let p_cfapi_root = c.cfapi.sync_root_path.trim().to_string();
                let p_offline_root = c.bisync.offline_root.trim().to_string();
                let mut resolved_primary_vol = p_winfsp_vol.clone();
                if let Some(primary) = c.remotes.first_mut() {
                    primary.mount_enabled = p_mount_enabled;
                    if !p_drive_letter.is_empty() {
                        primary.mount_target = p_drive_letter;
                    }
                    if p_winfsp_vol != old_primary_vol && !p_winfsp_vol.is_empty() {
                        primary.volume_name = p_winfsp_vol;
                    } else if !primary.volume_name.trim().is_empty() {
                        resolved_primary_vol = primary.volume_name.clone();
                    }
                    primary.cfapi_enabled = p_cfapi_enabled;
                    if !p_cfapi_root.is_empty() {
                        primary.cfapi_sync_root = p_cfapi_root;
                    }
                    if !p_offline_root.is_empty() {
                        primary.offline_root = p_offline_root;
                    }
                }
                if !resolved_primary_vol.is_empty() {
                    c.winfsp.volume_name = resolved_primary_vol;
                }
                need_reload
            };
            state.lock().unwrap().push_log(if reload_needed {
                "Saved settings to cloudstream.toml & hot-reloading streaming engines live."
            } else {
                "Saved settings to cloudstream.toml (applied live)."
            });
            let mut resp = persist_config(cfg, cfg_path, state);
            if reload_needed {
                let _ = engine_tx.send(EngineControlCmd::Reload);
            }
            if resp.ok {
                resp.message = if reload_needed {
                    "Settings saved and applied live! Virtual drives are reloading.".into()
                } else {
                    "Settings saved and applied live.".into()
                };
            }
            resp
        }
    }
}

/// Lightweight synchronous localhost IPC client used by the short-lived `cloudstream ui` window.
#[derive(Clone)]
pub struct IpcClient {
    addr: SocketAddr,
}

impl IpcClient {
    pub fn new(port: u16) -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
        }
    }

    pub fn fetch_snapshot(&self) -> Result<UiSnapshot> {
        let body = self.request("GET /snapshot HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")?;
        let snap: UiSnapshot = serde_json::from_slice(&body)?;
        Ok(snap)
    }

    pub fn send_action(&self, action: &UiAction) -> Result<ActionResponse> {
        let payload = serde_json::to_string(action)?;
        let req = format!(
            "POST /action HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let body = self.request(&req)?;
        let resp: ActionResponse = serde_json::from_slice(&body)?;
        Ok(resp)
    }

    fn request(&self, raw_http: &str) -> Result<Vec<u8>> {
        let mut stream = TcpStream::connect_timeout(&self.addr, Duration::from_millis(600))?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        stream.write_all(raw_http.as_bytes())?;
        let mut raw = Vec::with_capacity(4096);
        stream.read_to_end(&mut raw)?;
        let pos = find_subslice(&raw, b"\r\n\r\n")
            .ok_or_else(|| anyhow!("Malformed IPC response from daemon"))?;
        Ok(raw[pos + 4..].to_vec())
    }
}
