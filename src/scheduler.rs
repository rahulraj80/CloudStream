use crate::config::{AppConfig, PerformanceProfile, SyncMode, ThermalPolicy};
use crate::rclone_backend::RcloneBackend;
use crate::smart_sync::{SmartActivityLedger, SmartTier};
use crate::thermal::{self, SsdThermalReading, TelemetrySample, ThermalOverrideState};
use chrono::{DateTime, Duration as ChronoDuration, Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tracing::{info, warn};

/// Commands triggered immediately from the GUI, System Tray, or CLI.
#[derive(Debug, Clone)]
pub enum SyncCommand {
    SyncAllNow,
    SyncTier0Now,
    SyncNamedTierNow(String),
    SyncSingleFolderNow(String),
}

/// Live shared runtime state read by the GUI, System Tray, and Scheduler.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeState {
    pub sync_mode: SyncMode,
    pub performance: PerformanceProfile,
    pub thermal_policy: ThermalPolicy,
    pub pause_until_utc: Option<DateTime<Utc>>,
    pub paused_indefinitely: bool,
    pub latest_thermal: Option<SsdThermalReading>,
    pub thermal_override: ThermalOverrideState,
    pub is_syncing: bool,
    pub active_sync_folder: Option<String>,
    /// Live disk throughput calculated from cumulative NVMe / IOCTL_DISK_PERFORMANCE counters
    pub live_read_mb_s: f64,
    pub live_write_mb_s: f64,
    /// Opt-in telemetry history recording (OFF by default to stay ultra-light)
    pub record_telemetry: bool,
    pub history_sample_secs: u64,
    pub history_max_points: usize,
    pub history: VecDeque<TelemetrySample>,
    /// Subsystem online flags for Dashboard status cards
    pub rcd_online: bool,
    pub winfsp_mounted: bool,
    pub cfapi_connected: bool,
    /// Multi-remote live active mounts `(remote_name, mount_target)`
    #[serde(default)]
    pub active_mounts: Vec<(String, String)>,
    /// Multi-remote live active CFAPI Sync Roots `(remote_name, sync_root_path)`
    #[serde(default)]
    pub active_cfapi_roots: Vec<(String, String)>,
    /// Per-remote virtual drive mount error reasons (cleared on successful mount/reload)
    #[serde(default)]
    pub mount_errors: BTreeMap<String, String>,
    /// Remotes currently monitored via cursor-based Cloud Delta polling
    #[serde(default)]
    pub cloud_delta_active_remotes: Vec<String>,
    /// Count of redundant `rclone bisync` runs skipped because neither local nor cloud changed
    #[serde(default)]
    pub cloud_delta_skipped: u64,
    /// Count of offline folder syncs triggered early by Cloud Delta change alerts
    #[serde(default)]
    pub cloud_delta_triggers: u64,
    /// In-memory activity log ring buffer (last 200 events)
    pub logs: VecDeque<String>,
}

impl RuntimeState {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            sync_mode: cfg.smart_sync.mode,
            performance: cfg.performance.profile,
            thermal_policy: if cfg.thermal.enabled {
                cfg.thermal.policy
            } else {
                ThermalPolicy::Off
            },
            pause_until_utc: None,
            paused_indefinitely: false,
            latest_thermal: None,
            thermal_override: ThermalOverrideState::Cool,
            is_syncing: false,
            active_sync_folder: None,
            live_read_mb_s: 0.0,
            live_write_mb_s: 0.0,
            record_telemetry: cfg.thermal.record_telemetry_history,
            history_sample_secs: cfg.thermal.history_sample_secs.max(2),
            history_max_points: cfg.thermal.history_max_points.max(60),
            history: VecDeque::new(),
            rcd_online: false,
            winfsp_mounted: false,
            cfapi_connected: false,
            active_mounts: Vec::new(),
            active_cfapi_roots: Vec::new(),
            mount_errors: BTreeMap::new(),
            cloud_delta_active_remotes: Vec::new(),
            cloud_delta_skipped: 0,
            cloud_delta_triggers: 0,
            logs: VecDeque::with_capacity(200),
        }
    }

    pub fn push_log(&mut self, msg: impl Into<String>) {
        let ts = Local::now().format("%H:%M:%S");
        let line = format!("[{}] {}", ts, msg.into());
        if self.logs.len() >= 200 {
            self.logs.pop_front();
        }
        self.logs.push_back(line);
    }

    pub fn is_user_paused(&mut self) -> bool {
        if self.paused_indefinitely {
            return true;
        }
        if let Some(until) = self.pause_until_utc {
            if Utc::now() < until {
                return true;
            }
            self.pause_until_utc = None;
            self.push_log("Timed sync pause expired; auto-resumed.");
            info!("Timed sync pause expired; auto-resuming sync.");
        }
        false
    }

    pub fn pause_for_hours(&mut self, hours: i64) {
        self.paused_indefinitely = false;
        self.pause_until_utc = Some(Utc::now() + ChronoDuration::hours(hours));
        self.push_log(format!("Paused sync for {} hours.", hours));
        info!("User paused sync for {} hours.", hours);
    }

    pub fn pause_indefinitely(&mut self) {
        self.paused_indefinitely = true;
        self.pause_until_utc = None;
        self.push_log("Paused sync indefinitely.");
        info!("User paused sync indefinitely.");
    }

    pub fn resume(&mut self) {
        self.paused_indefinitely = false;
        self.pause_until_utc = None;
        self.push_log("Resumed sync.");
        info!("User resumed sync.");
    }

    pub fn pause_status_text(&self) -> Option<String> {
        if self.paused_indefinitely {
            return Some("Paused (Indefinite)".into());
        }
        if let Some(until) = self.pause_until_utc {
            if Utc::now() < until {
                let local_until = until.with_timezone(&Local);
                return Some(format!("Paused until {}", local_until.format("%H:%M")));
            }
        }
        None
    }

    /// Decoupled override: applies user's PerformanceProfile when Cool,
    /// steps down to 15 MB/s when Warm, and pauses when Hot.
    pub fn effective_speed(&self) -> Option<(&'static str, u32)> {
        match self.thermal_override {
            ThermalOverrideState::ThermalPause => None,
            ThermalOverrideState::SoftThrottle => Some(("15M", 1)),
            ThermalOverrideState::Cool => Some(self.performance.bwlimit_and_transfers()),
        }
    }

    /// Rich multi-line hover tooltip (fits safely within Windows 127-char NOTIFYICONDATAW.szTip).
    pub fn tooltip_text(&self) -> String {
        let mode = match self.sync_mode {
            SyncMode::Smart => "Smart Sync",
            SyncMode::Scheduled => "Scheduled",
        };
        let status_line = if let Some(p) = self.pause_status_text() {
            format!("CloudStream — {}", p)
        } else if self.thermal_override == ThermalOverrideState::ThermalPause {
            "CloudStream — Thermal Pause".into()
        } else if self.is_syncing {
            format!("CloudStream — Syncing ({})", mode)
        } else {
            format!("CloudStream — {}", mode)
        };

        let therm_tag = match self.thermal_override {
            ThermalOverrideState::Cool => "Cool",
            ThermalOverrideState::SoftThrottle => "Warm",
            ThermalOverrideState::ThermalPause => "Hot!",
        };
        let ssd_line = match &self.latest_thermal {
            Some(r) => format!("SSD: {} ({})", r.compact_label(), therm_tag),
            None => "SSD: Standby (N/A)".into(),
        };

        let io_line = format!(
            "I/O: R {:.1} / W {:.1} MB/s",
            self.live_read_mb_s, self.live_write_mb_s
        );

        let perf_short = match self.performance {
            PerformanceProfile::Quiet => "Quiet 15M",
            PerformanceProfile::Normal => "Normal 40M",
            PerformanceProfile::FullSpeed => "Full Speed",
        };
        let guard_short = match self.thermal_policy {
            ThermalPolicy::Conservative => "Conservative",
            ThermalPolicy::Balanced => "Balanced",
            ThermalPolicy::Relaxed => "Relaxed",
            ThermalPolicy::Off => "Off",
        };
        let cfg_line = format!("{} | Guard: {}", perf_short, guard_short);

        format!("{}\n{}\n{}\n{}", status_line, ssd_line, io_line, cfg_line)
    }

    /// Compact single-line header for popup context menus.
    pub fn status_header_text(&self) -> String {
        let mode = match self.sync_mode {
            SyncMode::Smart => "Smart Sync",
            SyncMode::Scheduled => "Scheduled",
        };
        let ssd = match &self.latest_thermal {
            Some(r) => format!("SSD {}", r.compact_label()),
            None => "SSD N/A".into(),
        };
        if let Some(p) = self.pause_status_text() {
            format!("{} | {}", p, ssd)
        } else if self.is_syncing {
            format!("Syncing ({}) | {}", mode, ssd)
        } else {
            format!("{} | {}", mode, ssd)
        }
    }
}

/// Continuously polls SSD thermal state + calculates live disk Read/Write MB/s delta from
/// cumulative kernel counters (zero extra disk I/O). Only appends to the history ring buffer
/// if the user has opted into `record_telemetry = true`.
pub async fn spawn_thermal_monitor(
    cfg: AppConfig,
    state: Arc<Mutex<RuntimeState>>,
    shutdown: Arc<AtomicBool>,
) {
    let mut last_io: Option<(Instant, u64, u64)> = None;

    while !shutdown.load(Ordering::Relaxed) {
        let reading = thermal::read_ssd_thermal(&cfg.thermal).ok();
        let now_inst = Instant::now();

        let (mut read_mb_s, mut write_mb_s) = (0.0f64, 0.0f64);
        if let Some(ref r) = reading {
            if let (Some(rb), Some(wb)) = (r.total_bytes_read, r.total_bytes_written) {
                if let Some((prev_t, prev_r, prev_w)) = last_io {
                    let dt = now_inst.duration_since(prev_t).as_secs_f64();
                    if dt > 0.25 {
                        read_mb_s = (rb.saturating_sub(prev_r) as f64) / (1_048_576.0 * dt);
                        write_mb_s = (wb.saturating_sub(prev_w) as f64) / (1_048_576.0 * dt);
                    }
                }
                last_io = Some((now_inst, rb, wb));
            }
        }

        let sleep_secs = {
            if let Ok(mut st) = state.lock() {
                let was_paused = st.thermal_override == ThermalOverrideState::ThermalPause;
                let next_override = thermal::evaluate_thermal_override(
                    reading.as_ref(),
                    st.thermal_policy,
                    cfg.thermal.max_composite_temp_c,
                    was_paused,
                );
                if next_override != st.thermal_override {
                    let msg = format!(
                        "Thermal Guard: {:?} -> {:?} ({})",
                        st.thermal_override,
                        next_override,
                        reading
                            .as_ref()
                            .map(|r| r.compact_label())
                            .unwrap_or_else(|| "N/A".into())
                    );
                    st.push_log(msg.clone());
                    info!("{}", msg);
                }

                st.live_read_mb_s = read_mb_s;
                st.live_write_mb_s = write_mb_s;
                st.thermal_override = next_override;

                if st.record_telemetry {
                    if let Some(ref r) = reading {
                        let sample = TelemetrySample {
                            timestamp_utc: Utc::now(),
                            composite_temp_c: r.composite_temp_c,
                            peak_temp_c: r.peak_temp_c,
                            read_mb_s,
                            write_mb_s,
                        };
                        while st.history.len() >= st.history_max_points {
                            st.history.pop_front();
                        }
                        st.history.push_back(sample);
                    }
                }

                st.latest_thermal = reading;
                if st.record_telemetry {
                    st.history_sample_secs.max(2)
                } else {
                    cfg.thermal.poll_interval_secs.max(5)
                }
            } else {
                cfg.thermal.poll_interval_secs.max(5)
            }
        };

        // Wake early if shutdown requested
        for _ in 0..sleep_secs {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

/// Debounced consumer for files saved anywhere inside a remote's CFAPI Sync Root.
pub async fn spawn_cfapi_upload_worker(
    remote_name: String,
    sync_root: String,
    cfg: Arc<Mutex<AppConfig>>,
    state: Arc<Mutex<RuntimeState>>,
    mut rx: UnboundedReceiver<String>,
    shutdown: Arc<AtomicBool>,
) {
    let mut pending: HashMap<String, tokio::time::Instant> = HashMap::new();

    while !shutdown.load(Ordering::Relaxed) {
        tokio::select! {
            maybe_rel = rx.recv() => {
                if let Some(rel) = maybe_rel {
                    pending.insert(rel, tokio::time::Instant::now());
                } else {
                    break;
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }

        let (debounce_secs, rclone_cfg) = {
            let c = cfg.lock().unwrap();
            (
                c.cfapi.upload_debounce_secs.max(2),
                c.rclone.clone(),
            )
        };
        let debounce = Duration::from_secs(debounce_secs);
        let now = tokio::time::Instant::now();
        let ready: Vec<String> = pending
            .iter()
            .filter(|(_, ts)| now.duration_since(**ts) >= debounce)
            .map(|(k, _)| k.clone())
            .collect();

        if ready.is_empty() {
            continue;
        }

        let (paused, speed) = {
            let mut st = state.lock().unwrap();
            let p = st.is_user_paused();
            let sp = st.effective_speed();
            (p, sp)
        };
        if paused {
            continue;
        }
        let Some((bwlimit, _)) = speed else {
            continue;
        };

        for rel in ready {
            pending.remove(&rel);
            let local_file = PathBuf::from(&sync_root).join(rel.replace('/', "\\"));
            let rc = rclone_cfg.clone();
            let rem = remote_name.clone();
            let rel_clone = rel.clone();
            let bw = bwlimit.to_string();
            let st_clone = state.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let backend = RcloneBackend::new(rc);
                match backend.upload_single_file_to_remote(&rem, &local_file, &rel_clone, &bw) {
                    Ok(()) => {
                        if let Ok(mut st) = st_clone.lock() {
                            st.push_log(format!("Uploaded CFAPI file [{}]: {}", rem, rel_clone));
                        }
                    }
                    Err(e) => {
                        warn!("CFAPI single-file upload warning [{}] '{}': {}", rem, rel_clone, e);
                        if let Ok(mut st) = st_clone.lock() {
                            st.push_log(format!("Upload warning [{}] ({}): {}", rem, rel_clone, e));
                        }
                    }
                }
            })
            .await;
        }
    }
}

/// Unified scheduler supporting Smart Sync (Tier 0..3), Scheduled Sync (fixed tiers),
/// live config edits from GUI, immediate manual triggers, and lazy 5-minute ledger flush.
pub async fn run_sync_orchestrator(
    cfg: Arc<Mutex<AppConfig>>,
    state: Arc<Mutex<RuntimeState>>,
    ledger: Arc<Mutex<SmartActivityLedger>>,
    delta_tracker: crate::cloud_delta::CloudDeltaTracker,
    mut cmd_rx: UnboundedReceiver<SyncCommand>,
    shutdown: Arc<AtomicBool>,
) {
    let mut last_flush = tokio::time::Instant::now();
    let mut last_remote_types_refresh = tokio::time::Instant::now() - Duration::from_secs(600);
    let mut remote_types: HashMap<String, String> = HashMap::new();
    let mut scheduled_last_run: HashMap<String, DateTime<Utc>> = HashMap::new();
    let mut last_skip_check: HashMap<String, DateTime<Utc>> = HashMap::new();
    let mut failed_backoff: HashMap<String, tokio::time::Instant> = HashMap::new();
    const FAILURE_BACKOFF_SECS: u64 = 1800; // 30 min backoff on failing folders (e.g. missing remote dir)
    let boot_ready_at = tokio::time::Instant::now() + Duration::from_secs(15);

    while !shutdown.load(Ordering::Relaxed) {
        let mut immediate_cmd: Option<SyncCommand> = None;
        tokio::select! {
            cmd = cmd_rx.recv() => {
                immediate_cmd = cmd;
            }
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
        }

        if let Some(cmd) = immediate_cmd {
            failed_backoff.clear();
            let cfg_snap = cfg.lock().unwrap().clone();
            handle_immediate_command(&cfg_snap, &state, &ledger, &remote_types, cmd).await;
            continue;
        }

        if last_flush.elapsed() >= Duration::from_secs(300) {
            if let Ok(mut guard) = ledger.lock() {
                let _ = guard.flush_if_dirty();
            }
            last_flush = tokio::time::Instant::now();
        }

        let cfg_snap = cfg.lock().unwrap().clone();
        if !cfg_snap.bisync.enabled || tokio::time::Instant::now() < boot_ready_at {
            continue;
        }

        if last_remote_types_refresh.elapsed() >= Duration::from_secs(300) {
            let bin = cfg_snap.rclone.binary_path.clone();
            let conf = cfg_snap.rclone.config_path.clone();
            if let Ok(list) = tokio::task::spawn_blocking(move || crate::setup::list_remotes(&bin, &conf)).await {
                if let Ok(remotes) = list {
                    remote_types = remotes
                        .into_iter()
                        .map(|r| (r.name.to_ascii_lowercase(), r.remote_type))
                        .collect();
                }
            }
            last_remote_types_refresh = tokio::time::Instant::now();
        }

        let (mode, user_paused, speed) = {
            let mut st = state.lock().unwrap();
            let p = st.is_user_paused();
            let sp = st.effective_speed();
            (st.sync_mode, p, sp)
        };
        if user_paused || speed.is_none() {
            continue;
        }

        let poll_secs = cfg_snap.smart_sync.cloud_delta_poll_secs.clamp(30, 600);
        let max_delta_age = poll_secs * 3 + 60;
        let safety_hours = cfg_snap.smart_sync.safety_reconcile_hours.max(1) as i64;

        // 1. Immediate pull for any offline folders flagged by Cloud Delta change alerts!
        let cloud_dirty = delta_tracker.take_dirty_folders();
        for folder in cloud_dirty {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            if let Some(until) = failed_backoff.get(&folder) {
                if tokio::time::Instant::now() < *until {
                    continue;
                }
            }
            let cur_speed = {
                let mut st = state.lock().unwrap();
                if st.is_user_paused() {
                    break;
                }
                st.effective_speed()
            };
            let Some((cur_bw, cur_tr)) = cur_speed else {
                warn!("Thermal Guard paused Cloud Delta pull mid-cycle.");
                break;
            };
            if let Ok(mut st) = state.lock() {
                st.push_log(format!("Cloud change detected — syncing '{}'...", folder));
            }
            info!("Cloud Delta triggered immediate sync for '{}'...", folder);
            let ok = sync_single_folder(&cfg_snap, &state, &ledger, &remote_types, &folder, cur_bw, cur_tr).await;
            delta_tracker.clear_dirty_folder(&folder);
            last_skip_check.remove(&folder);
            if ok {
                failed_backoff.remove(&folder);
            } else {
                failed_backoff.insert(
                    folder.clone(),
                    tokio::time::Instant::now() + Duration::from_secs(FAILURE_BACKOFF_SECS),
                );
            }
        }

        // Helper closure: checks whether a due folder can skip launching rclone bisync completely
        let can_skip_idle = |folder: &str| -> bool {
            if !cfg_snap.smart_sync.cloud_delta_enabled {
                return false;
            }
            let (pending_local, last_synced) = ledger
                .lock()
                .ok()
                .and_then(|g| {
                    g.folders
                        .get(folder)
                        .map(|e| (e.has_pending_local_changes, e.last_synced_utc))
                })
                .unwrap_or((true, None));
            if pending_local {
                return false;
            }
            let Some(last_ts) = last_synced else {
                return false;
            };
            if (Utc::now() - last_ts) >= ChronoDuration::hours(safety_hours) {
                return false;
            }
            let targets = cfg_snap.target_remotes_for_folder(folder);
            if targets.is_empty() {
                return false;
            }
            targets
                .iter()
                .all(|(prof, _, _)| delta_tracker.is_remote_delta_active(&prof.name, max_delta_age))
        };

        match mode {
            SyncMode::Smart => {
                let due_folders: Vec<(String, SmartTier)> = {
                    let guard = ledger.lock().unwrap();
                    cfg_snap
                        .all_offline_folders()
                        .into_iter()
                        .filter(|f| guard.is_due_for_sync(f, &cfg_snap.smart_sync))
                        .map(|f| {
                            let t = guard.compute_tier(&f, &cfg_snap.smart_sync);
                            (f, t)
                        })
                        .collect()
                };

                for (folder, tier) in due_folders {
                    if shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Some(until) = failed_backoff.get(&folder) {
                        if tokio::time::Instant::now() < *until {
                            continue;
                        }
                    }
                    if can_skip_idle(&folder) {
                        let interval = ChronoDuration::minutes(tier.interval_minutes(&cfg_snap.smart_sync) as i64);
                        let should_log_skip = last_skip_check
                            .get(&folder)
                            .map(|t| (Utc::now() - *t) >= interval)
                            .unwrap_or(true);
                        if should_log_skip {
                            last_skip_check.insert(folder.clone(), Utc::now());
                            let total_skipped = delta_tracker.record_skipped_bisync();
                            if let Ok(mut st) = state.lock() {
                                st.cloud_delta_skipped = total_skipped;
                            }
                        }
                        continue;
                    }
                    let cur_speed = {
                        let mut st = state.lock().unwrap();
                        if st.is_user_paused() {
                            break;
                        }
                        st.effective_speed()
                    };
                    let Some((cur_bw, cur_tr)) = cur_speed else {
                        warn!("Thermal Guard paused Smart Sync mid-cycle.");
                        break;
                    };

                    info!("Smart Sync [{}] syncing '{}'...", tier.label(), folder);
                    let ok = sync_single_folder(&cfg_snap, &state, &ledger, &remote_types, &folder, cur_bw, cur_tr).await;
                    last_skip_check.remove(&folder);
                    if ok {
                        failed_backoff.remove(&folder);
                    } else {
                        failed_backoff.insert(
                            folder.clone(),
                            tokio::time::Instant::now() + Duration::from_secs(FAILURE_BACKOFF_SECS),
                        );
                    }
                }
            }
            SyncMode::Scheduled => {
                let now = Utc::now();
                for tier in &cfg_snap.bisync.tiers {
                    let due = match scheduled_last_run.get(&tier.name) {
                        None => true,
                        Some(last) => {
                            (now - *last) >= ChronoDuration::minutes(tier.interval_minutes as i64)
                        }
                    };
                    if !due {
                        continue;
                    }
                    for folder in &tier.folders {
                        if shutdown.load(Ordering::Relaxed) {
                            break;
                        }
                        if can_skip_idle(folder) {
                            let total_skipped = delta_tracker.record_skipped_bisync();
                            if let Ok(mut st) = state.lock() {
                                st.cloud_delta_skipped = total_skipped;
                            }
                            continue;
                        }
                        let cur_speed = {
                            let mut st = state.lock().unwrap();
                            if st.is_user_paused() {
                                break;
                            }
                            st.effective_speed()
                        };
                        let Some((cur_bw, cur_tr)) = cur_speed else {
                            warn!("Thermal Guard paused Scheduled Sync mid-cycle.");
                            break;
                        };
                        sync_single_folder(&cfg_snap, &state, &ledger, &remote_types, folder, cur_bw, cur_tr)
                            .await;
                    }
                    scheduled_last_run.insert(tier.name.clone(), Utc::now());
                }
            }
        }
    }

    if let Ok(mut guard) = ledger.lock() {
        let _ = guard.flush_if_dirty();
    }
}

async fn handle_immediate_command(
    cfg: &AppConfig,
    state: &Arc<Mutex<RuntimeState>>,
    ledger: &Arc<Mutex<SmartActivityLedger>>,
    remote_types: &HashMap<String, String>,
    cmd: SyncCommand,
) {
    let speed = {
        let st = state.lock().unwrap();
        st.effective_speed()
    };
    let Some((bwlimit, transfers)) = speed else {
        if let Ok(mut st) = state.lock() {
            st.push_log("Sync Now deferred by Thermal Guard (SSD hot).");
        }
        warn!("Manual Sync Now deferred by Thermal Guard (SSD too hot!).");
        return;
    };

    let folders: Vec<String> = match cmd {
        SyncCommand::SyncAllNow => cfg.all_offline_folders(),
        SyncCommand::SyncTier0Now => {
            let guard = ledger.lock().unwrap();
            cfg.all_offline_folders()
                .into_iter()
                .filter(|f| guard.compute_tier(f, &cfg.smart_sync) == SmartTier::Tier0Hot)
                .collect()
        }
        SyncCommand::SyncNamedTierNow(name) => cfg
            .bisync
            .tiers
            .iter()
            .filter(|t| t.name.eq_ignore_ascii_case(&name))
            .flat_map(|t| t.folders.clone())
            .collect(),
        SyncCommand::SyncSingleFolderNow(folder) => vec![folder],
    };

    if folders.is_empty() {
        if let Ok(mut st) = state.lock() {
            st.push_log("Sync Immediately: no folders matched.");
        }
        return;
    }

    if let Ok(mut st) = state.lock() {
        st.push_log(format!(
            "Sync Immediately started ({} folder(s), bwlimit={}, transfers={})",
            folders.len(),
            bwlimit,
            transfers
        ));
    }

    for folder in folders {
        sync_single_folder(cfg, state, ledger, remote_types, &folder, bwlimit, transfers).await;
    }
}

pub async fn sync_single_folder(
    cfg: &AppConfig,
    state: &Arc<Mutex<RuntimeState>>,
    ledger: &Arc<Mutex<SmartActivityLedger>>,
    remote_types: &HashMap<String, String>,
    folder_entry: &str,
    bwlimit: &str,
    transfers: u32,
) -> bool {
    let targets = cfg.target_remotes_for_folder(folder_entry);
    if targets.is_empty() {
        return false;
    }
    let primary_name = cfg.primary_remote_name().to_string();
    let allow_mkdir = targets.len() > 1;
    let mut all_ok = true;

    for (profile, rel_folder, local_path) in targets {
        if let Ok(mut st) = state.lock() {
            st.is_syncing = true;
            st.active_sync_folder = Some(format!("{}:{}", profile.display_label(), rel_folder));
        }

        let rclone_cfg = cfg.rclone.clone();
        let ignores = cfg.bisync.ignore_patterns.clone();
        let rem_name = profile.name.clone();
        let rem_type = remote_types
            .get(&rem_name.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        let is_primary = rem_name.eq_ignore_ascii_case(&primary_name);
        let rel = rel_folder.clone();
        let lp = local_path.clone();
        let bw = bwlimit.to_string();

        let res = tokio::task::spawn_blocking(move || {
            let backend = RcloneBackend::new(rclone_cfg);
            backend.run_bisync_for_remote(
                &rem_name,
                &rem_type,
                is_primary,
                &lp,
                &ignores,
                &rel,
                &bw,
                transfers,
                allow_mkdir,
            )
        })
        .await;

        let succeeded = matches!(res, Ok(Ok(())));
        if !succeeded {
            all_ok = false;
        }
        if let Ok(mut st) = state.lock() {
            st.is_syncing = false;
            st.active_sync_folder = None;
            match &res {
                Ok(Ok(())) => st.push_log(format!("Synced [{}:{}]", profile.name, rel_folder)),
                Ok(Err(e)) => st.push_log(format!("Sync warning [{}:{}]: {}", profile.name, rel_folder, e)),
                Err(e) => st.push_log(format!("Sync task error [{}:{}]: {}", profile.name, rel_folder, e)),
            }
        }
    }

    if all_ok {
        if let Ok(mut guard) = ledger.lock() {
            guard.mark_synced(folder_entry);
        }
    }

    tokio::time::sleep(Duration::from_secs(2)).await;
    all_ok
}

pub async fn run_cli_sync_now(cfg: &AppConfig, tier_filter: &str) {
    let state = Arc::new(Mutex::new(RuntimeState::from_config(cfg)));
    if let Ok(r) = thermal::read_ssd_thermal(&cfg.thermal) {
        let mut st = state.lock().unwrap();
        st.thermal_override = thermal::evaluate_thermal_override(
            Some(&r),
            st.thermal_policy,
            cfg.thermal.max_composite_temp_c,
            false,
        );
        st.latest_thermal = Some(r);
    }
    let ledger = Arc::new(Mutex::new(SmartActivityLedger::load_or_init(cfg)));
    let cmd = if tier_filter.eq_ignore_ascii_case("all") {
        SyncCommand::SyncAllNow
    } else if tier_filter.eq_ignore_ascii_case("tier0") {
        SyncCommand::SyncTier0Now
    } else {
        SyncCommand::SyncNamedTierNow(tier_filter.to_string())
    };
    let empty_types = HashMap::new();
    handle_immediate_command(cfg, &state, &ledger, &empty_types, cmd).await;
    if let Ok(mut g) = ledger.lock() {
        let _ = g.flush_if_dirty();
    };
}

pub type SyncCommandSender = UnboundedSender<SyncCommand>;
