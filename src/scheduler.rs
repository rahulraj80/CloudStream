use crate::config::{AppConfig, PerformanceProfile, SyncMode, ThermalPolicy};
use crate::rclone_backend::RcloneBackend;
use crate::smart_sync::{SmartActivityLedger, SmartTier};
use crate::thermal::{self, SsdThermalReading, ThermalOverrideState};
use chrono::{DateTime, Duration as ChronoDuration, Local, Utc};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tracing::{info, warn};

/// Commands triggered immediately from the System Tray or CLI.
#[derive(Debug, Clone)]
pub enum SyncCommand {
    SyncAllNow,
    SyncTier0Now,
    SyncNamedTierNow(String),
}

/// Live shared runtime state read by both the Tray UI and the Scheduler.
#[derive(Debug, Clone)]
pub struct RuntimeState {
    pub sync_mode: SyncMode,
    pub performance: PerformanceProfile,
    pub thermal_policy: ThermalPolicy,
    pub pause_until_utc: Option<DateTime<Utc>>,
    pub paused_indefinitely: bool,
    pub latest_thermal: Option<SsdThermalReading>,
    pub thermal_override: ThermalOverrideState,
    pub is_syncing: bool,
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
        }
    }

    pub fn is_user_paused(&mut self) -> bool {
        if self.paused_indefinitely {
            return true;
        }
        if let Some(until) = self.pause_until_utc {
            if Utc::now() < until {
                return true;
            }
            // Timed pause has expired: auto-resume!
            self.pause_until_utc = None;
            info!("Timed sync pause expired; auto-resuming sync.");
        }
        false
    }

    pub fn pause_for_hours(&mut self, hours: i64) {
        self.paused_indefinitely = false;
        self.pause_until_utc = Some(Utc::now() + ChronoDuration::hours(hours));
        info!("User paused sync for {} hours.", hours);
    }

    pub fn pause_indefinitely(&mut self) {
        self.paused_indefinitely = true;
        self.pause_until_utc = None;
        info!("User paused sync indefinitely.");
    }

    pub fn resume(&mut self) {
        self.paused_indefinitely = false;
        self.pause_until_utc = None;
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

    /// Computes effective `(bwlimit, transfers)` by taking the user's PerformanceProfile
    /// and applying Thermal Guard override ONLY when the SSD is warm or hot.
    pub fn effective_speed(&self) -> Option<(&'static str, u32)> {
        match self.thermal_override {
            ThermalOverrideState::ThermalPause => None,
            ThermalOverrideState::SoftThrottle => Some(("15M", 1)),
            ThermalOverrideState::Cool => Some(self.performance.bwlimit_and_transfers()),
        }
    }

    pub fn tooltip_text(&self) -> String {
        let mode = match self.sync_mode {
            SyncMode::Smart => "Smart Sync",
            SyncMode::Scheduled => "Scheduled",
        };
        let ssd = match &self.latest_thermal {
            Some(r) => format!("SSD {}", r.compact_label()),
            None => "SSD N/A".into(),
        };
        if let Some(p) = self.pause_status_text() {
            format!("CloudStream — {} | {}", p, ssd)
        } else if self.thermal_override == ThermalOverrideState::ThermalPause {
            format!("CloudStream — Thermal Pause | {}", ssd)
        } else if self.is_syncing {
            format!("CloudStream — Syncing ({}) | {}", mode, ssd)
        } else {
            format!("CloudStream — {} | {}", mode, ssd)
        }
    }
}

/// Continuously polls SSD thermal state (every `poll_interval_secs`) and updates `RuntimeState`.
pub async fn spawn_thermal_monitor(
    cfg: AppConfig,
    state: Arc<Mutex<RuntimeState>>,
    shutdown: Arc<AtomicBool>,
) {
    let interval = Duration::from_secs(cfg.thermal.poll_interval_secs.max(5));
    while !shutdown.load(Ordering::Relaxed) {
        let reading = thermal::read_ssd_thermal(&cfg.thermal).ok();
        if let Ok(mut st) = state.lock() {
            let was_paused = st.thermal_override == ThermalOverrideState::ThermalPause;
            let next_override = thermal::evaluate_thermal_override(
                reading.as_ref(),
                st.thermal_policy,
                cfg.thermal.max_composite_temp_c,
                was_paused,
            );
            if next_override != st.thermal_override {
                info!(
                    "Thermal Guard state changed: {:?} -> {:?} ({})",
                    st.thermal_override,
                    next_override,
                    reading
                        .as_ref()
                        .map(|r| r.summary_line())
                        .unwrap_or_else(|| "telemetry N/A".into())
                );
            }
            st.latest_thermal = reading;
            st.thermal_override = next_override;
        }
        tokio::time::sleep(interval).await;
    }
}

/// Debounced consumer for files saved anywhere inside the CFAPI Sync Root (e.g. `C:\Users\<user>\CloudStream`).
/// Waits `upload_debounce_secs` after the last save, then uploads just that single file via `rclone copyto`.
pub async fn spawn_cfapi_upload_worker(
    cfg: AppConfig,
    state: Arc<Mutex<RuntimeState>>,
    mut rx: UnboundedReceiver<String>,
    shutdown: Arc<AtomicBool>,
) {
    let debounce = Duration::from_secs(cfg.cfapi.upload_debounce_secs.max(2));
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
            // Thermal Pause active — wait until SSD cools down
            continue;
        };

        for rel in ready {
            pending.remove(&rel);
            let local_file = PathBuf::from(&cfg.cfapi.sync_root_path).join(rel.replace('/', "\\"));
            let rclone_cfg = cfg.rclone.clone();
            let rel_clone = rel.clone();
            let bw = bwlimit.to_string();
            let _ = tokio::task::spawn_blocking(move || {
                let backend = RcloneBackend::new(rclone_cfg);
                if let Err(e) = backend.upload_single_file(&local_file, &rel_clone, &bw) {
                    warn!("CFAPI single-file upload warning for '{}': {}", rel_clone, e);
                }
            })
            .await;
        }
    }
}

/// Unified scheduler supporting BOTH Smart Sync (adaptive Tier 0..3) and Scheduled Sync (fixed tiers),
/// immediate manual sync triggers from the Tray, and lazy 5-minute ledger persistence.
pub async fn run_sync_orchestrator(
    cfg: AppConfig,
    state: Arc<Mutex<RuntimeState>>,
    ledger: Arc<Mutex<SmartActivityLedger>>,
    mut cmd_rx: UnboundedReceiver<SyncCommand>,
    shutdown: Arc<AtomicBool>,
) {
    let mut last_flush = tokio::time::Instant::now();
    let mut scheduled_last_run: HashMap<String, DateTime<Utc>> = HashMap::new();

    // Small boot settle delay (15s) before first automatic sweep; manual Sync Now works immediately!
    let boot_ready_at = tokio::time::Instant::now() + Duration::from_secs(15);

    while !shutdown.load(Ordering::Relaxed) {
        // 1. Handle immediate manual Sync commands from Tray
        let mut immediate_cmd: Option<SyncCommand> = None;
        tokio::select! {
            cmd = cmd_rx.recv() => {
                immediate_cmd = cmd;
            }
            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
        }

        if let Some(cmd) = immediate_cmd {
            handle_immediate_command(&cfg, &state, &ledger, cmd).await;
            continue;
        }

        // 2. Lazy flush of Smart Sync activity ledger (at most once every 5 min, only if dirty)
        if last_flush.elapsed() >= Duration::from_secs(300) {
            if let Ok(mut guard) = ledger.lock() {
                let _ = guard.flush_if_dirty();
            }
            last_flush = tokio::time::Instant::now();
        }

        if !cfg.bisync.enabled || tokio::time::Instant::now() < boot_ready_at {
            continue;
        }

        // 3. Check user pause & thermal override
        let (mode, user_paused, speed) = {
            let mut st = state.lock().unwrap();
            let p = st.is_user_paused();
            let sp = st.effective_speed();
            (st.sync_mode, p, sp)
        };
        if user_paused {
            continue;
        }
        let Some((bwlimit, transfers)) = speed else {
            continue;
        };

        // 4. Execute due folders according to active mode (Smart vs Scheduled)
        match mode {
            SyncMode::Smart => {
                let due_folders: Vec<(String, SmartTier)> = {
                    let guard = ledger.lock().unwrap();
                    cfg.all_offline_folders()
                        .into_iter()
                        .filter(|f| guard.is_due_for_sync(f, &cfg.smart_sync))
                        .map(|f| {
                            let t = guard.compute_tier(&f, &cfg.smart_sync);
                            (f, t)
                        })
                        .collect()
                };

                for (folder, tier) in due_folders {
                    if shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                    // Re-check pause & thermal guard before EVERY folder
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

                    info!(
                        "Smart Sync [{}] syncing '{}'...",
                        tier.label(),
                        folder
                    );
                    sync_single_folder(&cfg, &state, &ledger, &folder, cur_bw, cur_tr).await;
                }
            }
            SyncMode::Scheduled => {
                let now = Utc::now();
                for tier in &cfg.bisync.tiers {
                    let due = match scheduled_last_run.get(&tier.name) {
                        None => true,
                        Some(last) => {
                            (now - *last) >= ChronoDuration::minutes(tier.interval_minutes as i64)
                        }
                    };
                    if !due {
                        continue;
                    }
                    info!("Scheduled Sync running tier '{}'...", tier.name);
                    for folder in &tier.folders {
                        if shutdown.load(Ordering::Relaxed) {
                            break;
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
                        sync_single_folder(&cfg, &state, &ledger, folder, cur_bw, cur_tr).await;
                    }
                    scheduled_last_run.insert(tier.name.clone(), Utc::now());
                }
            }
        }
        let _ = (bwlimit, transfers);
    }

    // Final clean flush of smart activity state on shutdown
    if let Ok(mut guard) = ledger.lock() {
        let _ = guard.flush_if_dirty();
    }
}

async fn handle_immediate_command(
    cfg: &AppConfig,
    state: &Arc<Mutex<RuntimeState>>,
    ledger: &Arc<Mutex<SmartActivityLedger>>,
    cmd: SyncCommand,
) {
    let speed = {
        let st = state.lock().unwrap();
        st.effective_speed()
    };
    let Some((bwlimit, transfers)) = speed else {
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
    };

    if folders.is_empty() {
        info!("Sync Immediately: no folders matched target.");
        return;
    }

    info!("Sync Immediately triggered for {} folder(s)...", folders.len());
    for folder in folders {
        sync_single_folder(cfg, state, ledger, &folder, bwlimit, transfers).await;
    }
}

pub async fn sync_single_folder(
    cfg: &AppConfig,
    state: &Arc<Mutex<RuntimeState>>,
    ledger: &Arc<Mutex<SmartActivityLedger>>,
    folder: &str,
    bwlimit: &str,
    transfers: u32,
) {
    if let Ok(mut st) = state.lock() {
        st.is_syncing = true;
    }

    let rclone_cfg = cfg.rclone.clone();
    let bisync_cfg = cfg.bisync.clone();
    let f = folder.to_string();
    let bw = bwlimit.to_string();

    let res = tokio::task::spawn_blocking(move || {
        let backend = RcloneBackend::new(rclone_cfg);
        backend.run_bisync_folder(&bisync_cfg, &f, &bw, transfers)
    })
    .await;

    if let Ok(mut st) = state.lock() {
        st.is_syncing = false;
    }

    match res {
        Ok(Ok(())) => {
            if let Ok(mut guard) = ledger.lock() {
                guard.mark_synced(folder);
            }
        }
        Ok(Err(e)) => warn!("Bisync error on '{}': {}", folder, e),
        Err(e) => warn!("Bisync task join error on '{}': {}", folder, e),
    }

    // Brief cool-down pause between folders to keep SSD controller temperature steady
    tokio::time::sleep(Duration::from_secs(2)).await;
}

/// Helper for one-shot CLI `cloudstream sync-now`.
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
    handle_immediate_command(cfg, &state, &ledger, cmd).await;
    if let Ok(mut g) = ledger.lock() {
        let _ = g.flush_if_dirty();
    };
}

pub type SyncCommandSender = UnboundedSender<SyncCommand>;
