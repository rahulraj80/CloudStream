mod cfapi;
mod cloud_delta;
mod config;
mod gui;
mod ipc;
mod rclone_backend;
mod scheduler;
mod setup;
mod smart_sync;
mod startup;
mod thermal;
mod tray;
mod winfsp;

use anyhow::Result;
use chrono::Local;
use clap::{Parser, Subcommand};
use config::AppConfig;
use rclone_backend::RcloneBackend;
use scheduler::RuntimeState;
use smart_sync::SmartActivityLedger;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tracing::{info, warn};
use winfsp::WinFspMount;

#[derive(Parser)]
#[command(
    name = "cloudstream",
    version,
    about = "Lightweight Rust Windows Cloud Files API (CFAPI) + WinFsp + unmodified rclone streaming engine with native GUI, Smart Sync & universal SSD thermal guard"
)]
struct Cli {
    /// Optional custom path to cloudstream.toml
    #[arg(long)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run CloudStream with full native GUI + System Tray + background cloud engines (default when launched with no arguments)
    Run {
        /// Run headless in System Tray only (do not open the GUI window)
        #[arg(long)]
        no_gui: bool,
        /// Disable system tray icon (headless console mode)
        #[arg(long)]
        no_tray: bool,
        /// Start minimized quietly in the System Tray (used for Windows login startup)
        #[arg(long)]
        minimized: bool,
    },
    /// Open the on-demand CloudStream desktop UI window (exits completely when closed to keep idle CPU at 0%)
    Ui {
        /// Open directly to the About & Links tab
        #[arg(long)]
        about: bool,
        /// Optional starting tab: dashboard, telemetry, smart, perf, settings, logs, about
        #[arg(long)]
        tab: Option<String>,
        /// Optional temporary theme override: dark, light, system
        #[arg(long)]
        theme: Option<String>,
        /// Hidden demo mode with anonymized sample state for documentation screenshots
        #[arg(long, hide = true)]
        demo: bool,
    },
    /// Generate or display the default cloudstream.toml configuration file
    InitConfig,
    /// Show system & CloudStream status (rclone, WinFsp, CFAPI root, Startup, SSD temp)
    Status,
    /// Read live SSD temperature, throughput & health across NVMe SMART / Windows Storage Temp / Shared Telemetry
    Temp,
    /// Show Smart Sync adaptive tiers, recent touches, and next due sync for every offline folder
    SmartStatus,
    /// Lightweight elevated telemetry publisher: writes live SSD temps + I/O counters to ProgramData for non-admin sessions
    ThermalDaemon,
    /// Install & start the elevated CloudStream-ThermalDaemon scheduled task (invoked via UAC from GUI or admin shell)
    InstallThermalDaemon,
    /// Register the Windows Cloud Files API (CldFlt) Sync Root and populate top-level placeholders
    RegisterRoot,
    /// Unregister the Windows Cloud Files API Sync Root
    UnregisterRoot,
    /// Mark a placeholder file/folder as "Always keep on this device" (CFAPI PINNED)
    Pin { path: PathBuf },
    /// Mark a placeholder file/folder as "Free up space" (CFAPI UNPINNED / cloud-only)
    Unpin { path: PathBuf },
    /// Trigger an immediate thermal-checked offline bisync run
    SyncNow {
        /// Target: "all", "tier0", "tier1", "tier2", etc.
        #[arg(long, default_value = "all")]
        tier: String,
    },
    /// Enable or disable self-contained Windows login auto-start
    Startup {
        #[command(subcommand)]
        action: StartupAction,
    },
}

#[derive(Subcommand)]
enum StartupAction {
    Enable,
    Disable,
    Status,
}

fn detach_console_if_gui() {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::System::Console::FreeConsole();
    }
}

#[cfg(windows)]
struct InstanceGuard(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(unix)]
#[allow(dead_code)]
struct InstanceGuard(std::fs::File);

/// Ensures only ONE process with `lock_name` runs per desktop user session.
#[cfg(windows)]
fn acquire_named_lock(lock_name: &str) -> Option<InstanceGuard> {
    let name: Vec<u16> = format!("Local\\{}\0", lock_name).encode_utf16().collect();
    unsafe {
        let h = windows::Win32::System::Threading::CreateMutexW(
            None,
            false,
            windows::core::PCWSTR(name.as_ptr()),
        )
        .ok()?;
        if windows::Win32::Foundation::GetLastError()
            == windows::Win32::Foundation::ERROR_ALREADY_EXISTS
        {
            let _ = windows::Win32::Foundation::CloseHandle(h);
            return None;
        }
        Some(InstanceGuard(h))
    }
}

#[cfg(unix)]
fn acquire_named_lock(lock_name: &str) -> Option<InstanceGuard> {
    use std::os::unix::io::AsRawFd;
    let dir = config::app_local_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let lock_path = dir.join(format!("{}.lock", lock_name));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .ok()?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        Some(InstanceGuard(file))
    } else {
        None
    }
}

#[cfg(windows)]
fn focus_existing_ui_window() {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    let title: Vec<u16> = format!("CloudStream v{}\0", env!("CARGO_PKG_VERSION"))
        .encode_utf16()
        .collect();
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

#[cfg(not(windows))]
fn focus_existing_ui_window() {}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let cfg_path = cli.config.unwrap_or_else(AppConfig::default_config_path);
    let command = cli.command.unwrap_or(Commands::Run {
        no_gui: false,
        no_tray: false,
        minimized: false,
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    match command {
        Commands::InitConfig => {
            let cfg = AppConfig::load_or_create(&cfg_path)?;
            println!("Configuration ready at: {}", cfg_path.display());
            println!("  rclone binary : {}", cfg.rclone.binary_path);
            println!("  rclone remote : {}:", cfg.rclone.remote_name);
            println!("  CFAPI root    : {}", cfg.cfapi.sync_root_path);
            println!("  WinFsp drive  : {}", cfg.winfsp.drive_letter);
            println!("  Offline root  : {}", cfg.bisync.offline_root);
            println!("  Sync mode     : {:?}", cfg.smart_sync.mode);
            println!("  Performance   : {}", cfg.performance.profile.label());
            println!("  Thermal Guard : {}", cfg.thermal.policy.label());
        }

        Commands::Temp => {
            let cfg = AppConfig::load_or_create(&cfg_path)?;
            println!("Monitor Method : {}", cfg.thermal.monitor_method.label());
            match thermal::read_ssd_thermal(&cfg.thermal) {
                Ok(r) => {
                    if let (Some(ref m), Some(ref b)) = (&r.drive_model, &r.drive_bus) {
                        println!("Drive          : {} ({})", m, b);
                    } else if let Some(info) = thermal::detect_drive_info(cfg.thermal.drive_index) {
                        println!("Drive          : {} ({})", info.model, info.bus_type);
                    }
                    println!("{}", r.summary_line());
                    println!("Sensors (°C)   : {:?}", r.sensors_c);
                    if let (Some(w), Some(c)) = (r.warning_threshold_c, r.critical_threshold_c) {
                        println!("Factory Limits : Warning={}°C | Critical={}°C", w, c);
                    }
                    if let (Some(poh), Some(us), Some(me)) =
                        (r.power_on_hours, r.unsafe_shutdowns, r.media_errors)
                    {
                        println!(
                            "Drive Counters : PowerOn={}h | UnsafeShutdowns={} | MediaErrors={}",
                            poh, us, me
                        );
                    }
                    let ov = thermal::evaluate_thermal_override(
                        Some(&r),
                        cfg.thermal.policy,
                        cfg.thermal.max_composite_temp_c,
                        false,
                    );
                    println!("Guard Decision : {}", ov.label());
                }
                Err(e) => {
                    if let Some(info) = thermal::detect_drive_info(cfg.thermal.drive_index) {
                        println!("Drive          : {} ({})", info.model, info.bus_type);
                    }
                    println!("{}", e);
                }
            }
        }

        Commands::SmartStatus => {
            let cfg = AppConfig::load_or_create(&cfg_path)?;
            let ledger = SmartActivityLedger::load_or_init(&cfg);
            println!(
                "=== CloudStream Smart Sync Status (Mode: {:?}) ===",
                cfg.smart_sync.mode
            );
            println!(
                "{:<52} {:<15} {:<8} {:<18} {:<18}",
                "Folder", "Smart Tier", "Interval", "Last Modified", "Last Synced"
            );
            println!("{}", "-".repeat(115));
            for folder in cfg.all_offline_folders() {
                let tier = ledger.compute_tier(&folder, &cfg.smart_sync);
                let mins = tier.interval_minutes(&cfg.smart_sync);
                let entry = ledger.folders.get(&folder);
                let last_mod = entry
                    .and_then(|e| e.last_modified_utc)
                    .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_else(|| "Never".into());
                let last_sync = entry
                    .and_then(|e| e.last_synced_utc)
                    .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_else(|| "Pending".into());
                let display_f = if folder.len() > 50 {
                    format!("...{}", &folder[folder.len() - 47..])
                } else {
                    folder
                };
                println!(
                    "{:<52} {:<15} {:<8} {:<18} {:<18}",
                    display_f,
                    tier.label(),
                    format!("{}m", mins),
                    last_mod,
                    last_sync
                );
            }
        }

        Commands::ThermalDaemon => {
            let mut cfg = AppConfig::load_or_create(&cfg_path)?;
            let cfg_watch = cfg_path.clone();
            rt.block_on(async move {
                info!(
                    "Starting CloudStream Thermal Telemetry Daemon -> {}",
                    cfg.thermal.shared_telemetry_path
                );
                let shutdown = Arc::new(AtomicBool::new(false));
                let sh = shutdown.clone();
                tokio::spawn(async move {
                    let _ = tokio::signal::ctrl_c().await;
                    sh.store(true, Ordering::Relaxed);
                });

                let mut last_cfg_mtime = std::fs::metadata(&cfg_watch)
                    .and_then(|m| m.modified())
                    .ok();
                let interval = std::time::Duration::from_secs(5);
                while !shutdown.load(Ordering::Relaxed) {
                    let cur_mtime = std::fs::metadata(&cfg_watch)
                        .and_then(|m| m.modified())
                        .ok();
                    if cur_mtime.is_some() && cur_mtime != last_cfg_mtime {
                        if let Ok(reloaded) = AppConfig::load_or_create(&cfg_watch) {
                            cfg = reloaded;
                            last_cfg_mtime = cur_mtime;
                            info!(
                                "Reloaded thermal config: drive_index={} monitor_method={:?}",
                                cfg.thermal.drive_index, cfg.thermal.monitor_method
                            );
                        }
                    }
                    match thermal::read_direct_thermal(
                        cfg.thermal.drive_index,
                        cfg.thermal.monitor_method,
                    ) {
                        Ok(reading) => {
                            if let Err(e) = thermal::write_shared_telemetry(
                                &cfg.thermal.shared_telemetry_path,
                                &reading,
                            ) {
                                warn!("Failed writing shared thermal telemetry: {}", e);
                            }
                        }
                        Err(e) => warn!("Thermal probe read failed: {}", e),
                    }
                    tokio::time::sleep(interval).await;
                }
            });
        }

        Commands::Status => {
            let cfg = AppConfig::load_or_create(&cfg_path)?;
            let backend = RcloneBackend::new(cfg.rclone.clone());
            let mount = WinFspMount::new(cfg.rclone.clone(), cfg.winfsp.clone());
            println!("=== CloudStream v{} Status ===", env!("CARGO_PKG_VERSION"));
            println!("Config File    : {}", cfg_path.display());
            println!("Sync Mode      : {:?}", cfg.smart_sync.mode);
            println!("Performance    : {}", cfg.performance.profile.label());
            println!("Thermal Guard  : {}", cfg.thermal.policy.label());
            println!("Monitor Method : {}", cfg.thermal.monitor_method.label());
            println!(
                "Telemetry Rec  : {}",
                if cfg.thermal.record_telemetry_history {
                    "ON"
                } else {
                    "OFF (default)"
                }
            );
            println!(
                "Official rclone: {} (exists={})",
                cfg.rclone.binary_path,
                backend.binary_exists()
            );
            println!(
                "rclone.conf    : {} (exists={})",
                cfg.rclone.config_path,
                backend.config_exists()
            );
            println!(
                "{:<15}: installed={}",
                format!("{} Runtime", winfsp::mount_engine_name()),
                winfsp::is_winfsp_installed()
            );
            println!(
                "Mount Target   : {} (mounted={})",
                cfg.winfsp.drive_letter,
                mount.is_drive_mounted()
            );
            println!(
                "CFAPI Root     : {} (enabled={})",
                cfg.cfapi.sync_root_path, cfg.cfapi.enabled
            );
            println!(
                "Auto-Startup   : {}",
                startup::get_startup_command().unwrap_or_else(|| "Not enabled".into())
            );
            match thermal::read_ssd_thermal(&cfg.thermal) {
                Ok(r) => println!("SSD Thermal    : {}", r.summary_line()),
                Err(_) => println!(
                    "SSD Thermal    : N/A (run elevated or run `cloudstream thermal-daemon`)"
                ),
            }
        }

        Commands::InstallThermalDaemon => {
            let msg = setup::install_thermal_daemon_elevated(&cfg_path)?;
            println!("{}", msg);
        }

        Commands::RegisterRoot => {
            let cfg = AppConfig::load_or_create(&cfg_path)?;
            rt.block_on(async {
                let mut backend = RcloneBackend::new(cfg.rclone.clone());
                backend.start_rcd().await?;
                cfapi::register_sync_root(&cfg.cfapi)?;
                let count =
                    cfapi::populate_directory(&cfg.cfapi, &backend, &cfg.cfapi.root_subpath)
                        .await?;
                println!(
                    "CFAPI Sync Root ready at {} ({} top-level cloud placeholders populated).",
                    cfg.cfapi.sync_root_path, count
                );
                Ok::<(), anyhow::Error>(())
            })?;
        }

        Commands::UnregisterRoot => {
            let cfg = AppConfig::load_or_create(&cfg_path)?;
            cfapi::unregister_sync_root(&cfg.cfapi)?;
            println!("Unregistered CFAPI Sync Root at {}", cfg.cfapi.sync_root_path);
        }

        Commands::Pin { path } => {
            cfapi::set_pin_state(&path, true)?;
            println!("Pinned (Always keep offline): {}", path.display());
        }

        Commands::Unpin { path } => {
            cfapi::set_pin_state(&path, false)?;
            println!("Unpinned (Cloud-only / Free up space): {}", path.display());
        }

        Commands::SyncNow { tier } => {
            let cfg = AppConfig::load_or_create(&cfg_path)?;
            rt.block_on(scheduler::run_cli_sync_now(&cfg, &tier));
        }

        Commands::Startup { action } => match action {
            StartupAction::Enable => {
                let cmd = startup::enable_startup()?;
                println!("Enabled Windows login startup: {}", cmd);
            }
            StartupAction::Disable => {
                startup::disable_startup()?;
                println!("Disabled Windows login startup.");
            }
            StartupAction::Status => {
                println!(
                    "Startup: {}",
                    startup::get_startup_command().unwrap_or_else(|| "Disabled".into())
                );
            }
        },

        Commands::Ui { about, tab, theme, demo } => {
            if !demo {
                let _ui_guard = match acquire_named_lock("CloudStreamUiSingleInstance") {
                    Some(g) => g,
                    None => {
                        focus_existing_ui_window();
                        return Ok(());
                    }
                };
                detach_console_if_gui();
                let cfg = AppConfig::load_or_create(&cfg_path)?;
                let ipc_port = ipc::ipc_port_for(&cfg);
                let start_tab = if about { Some("about".to_string()) } else { tab };
                let _ = gui::launch_gui(cfg_path, ipc_port, start_tab, theme, false);
            } else {
                let start_tab = if about { Some("about".to_string()) } else { tab };
                let _ = gui::launch_gui(cfg_path, 0, start_tab, theme, true);
            }
        }

        Commands::Run {
            no_gui,
            no_tray,
            minimized,
        } => {
            // Single-instance guard: if daemon is already running, simply open/focus the UI and exit!
            let _instance_mutex = match acquire_named_lock("CloudStreamGuiSingleInstance") {
                Some(h) => h,
                None => {
                    if !minimized && !no_gui {
                        tray::spawn_ui_process(&cfg_path.to_string_lossy(), false);
                        tray::notify_existing_instance_to_show();
                    }
                    return Ok(());
                }
            };

            if !no_gui {
                detach_console_if_gui();
            }

            let cfg = AppConfig::load_or_create(&cfg_path)?;
            let ipc_port = ipc::ipc_port_for(&cfg);
            let cfg_shared = Arc::new(Mutex::new(cfg.clone()));
            let state = Arc::new(Mutex::new(RuntimeState::from_config(&cfg)));
            let ledger = Arc::new(Mutex::new(SmartActivityLedger::load_or_init(&cfg)));
            let shutdown = Arc::new(AtomicBool::new(false));
            let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
            let (engine_tx, mut engine_rx) = mpsc::unbounded_channel::<ipc::EngineControlCmd>();

            state
                .lock()
                .unwrap()
                .push_log(format!("CloudStream v{} started.", env!("CARGO_PKG_VERSION")));

            // Helper: starts/reloads rclone rcd, all enabled virtual mounts, CFAPI Sync Roots & offline watchers
            struct LiveEngines {
                backend: RcloneBackend,
                mounts: Vec<WinFspMount>,
                cfapi_conns: Vec<cfapi::CfApiConnection>,
                watched_offline_roots: Vec<String>,
                watcher_shutdowns: Vec<Arc<AtomicBool>>,
            }

            async fn boot_engines(
                cfg: &AppConfig,
                bg_cfg: &Arc<Mutex<AppConfig>>,
                bg_state: &Arc<Mutex<RuntimeState>>,
                bg_ledger: &Arc<Mutex<SmartActivityLedger>>,
                bg_shutdown: &Arc<AtomicBool>,
                rt_handle: &tokio::runtime::Handle,
                existing_watched_roots: &mut Vec<String>,
                existing_cfapi_shutdowns: &mut Vec<Arc<AtomicBool>>,
            ) -> (RcloneBackend, Vec<WinFspMount>, Vec<cfapi::CfApiConnection>) {
                let mut rclone_cfg = cfg.rclone.clone();
                if let Some((found_bin, _)) = setup::detect_rclone_binary(&rclone_cfg.binary_path) {
                    let found_str = found_bin.to_string_lossy().into_owned();
                    if found_str != rclone_cfg.binary_path {
                        rclone_cfg.binary_path = found_str.clone();
                        if let Ok(mut c) = bg_cfg.lock() {
                            c.rclone.binary_path = found_str;
                        }
                    }
                }

                let mut backend = RcloneBackend::new(rclone_cfg.clone());
                let rcd_ok = match backend.start_rcd().await {
                    Ok(()) => {
                        if let Ok(mut st) = bg_state.lock() {
                            st.rcd_online = true;
                            st.push_log("rclone rcd online.");
                        }
                        true
                    }
                    Err(e) => {
                        warn!("rclone rcd startup warning: {}", e);
                        if let Ok(mut st) = bg_state.lock() {
                            st.rcd_online = false;
                            st.push_log(format!("rclone rcd standby: {}", e));
                        }
                        false
                    }
                };

                let mut mounts: Vec<WinFspMount> = Vec::new();
                let mut active_mounts: Vec<(String, String)> = Vec::new();
                let mut mount_errors: std::collections::BTreeMap<String, String> =
                    std::collections::BTreeMap::new();
                let mut cfapi_conns: Vec<cfapi::CfApiConnection> = Vec::new();
                let mut active_cfapi_roots: Vec<(String, String)> = Vec::new();

                if rcd_ok {
                    let detected_remotes =
                        setup::list_remotes(&rclone_cfg.binary_path, &rclone_cfg.config_path)
                            .unwrap_or_default();

                    for (idx, rem) in cfg.remotes.iter().enumerate() {
                        let rem_exists = detected_remotes.is_empty()
                            || detected_remotes
                                .iter()
                                .any(|d| d.name.eq_ignore_ascii_case(&rem.name));
                        if !rem_exists {
                            continue;
                        }

                        if rem.mount_enabled && !rem.mount_target.trim().is_empty() {
                            let mut rem_rc = rclone_cfg.clone();
                            rem_rc.remote_name = rem.name.clone();
                            let mut mcfg = cfg.winfsp.clone();
                            mcfg.enabled = true;
                            mcfg.drive_letter = rem.mount_target.clone();
                            mcfg.volume_name = rem.volume_name.clone();
                            let mut m = WinFspMount::new(rem_rc, mcfg);
                            match m.start() {
                                Ok(()) => {
                                    active_mounts.push((rem.name.clone(), rem.mount_target.clone()));
                                    mounts.push(m);
                                }
                                Err(e) => {
                                    warn!("Mount warning [{}]: {}", rem.name, e);
                                    mount_errors.insert(rem.name.clone(), e.to_string());
                                    if let Ok(mut st) = bg_state.lock() {
                                        st.push_log(format!("Mount error [{}]: {}", rem.name, e));
                                    }
                                }
                            }
                        }

                        if rem.cfapi_enabled && !rem.cfapi_sync_root.trim().is_empty() {
                            let suffix = if idx == 0 {
                                None
                            } else {
                                Some(rem.name.as_str())
                            };
                            let disp_name = if idx == 0 {
                                cfg.cfapi.display_name.clone()
                            } else {
                                format!("CloudStream ({})", rem.name)
                            };
                            match cfapi::CfApiConnection::connect_for_remote(
                                &cfg.cfapi,
                                &rem.cfapi_sync_root,
                                &disp_name,
                                suffix,
                                backend.base_url().to_string(),
                                rem.name.clone(),
                                rt_handle.clone(),
                            ) {
                                Ok(conn) => {
                                    active_cfapi_roots
                                        .push((rem.name.clone(), rem.cfapi_sync_root.clone()));
                                    if let Ok(mut st) = bg_state.lock() {
                                        st.push_log(format!(
                                            "CFAPI Sync Root connected [{}] at {}",
                                            rem.name, rem.cfapi_sync_root
                                        ));
                                    }
                                    if cfg.cfapi.upload_watcher_enabled {
                                        let wsh = Arc::new(AtomicBool::new(false));
                                        let (up_tx, up_rx) = mpsc::unbounded_channel();
                                        smart_sync::spawn_cfapi_upload_watcher(
                                            rem.cfapi_sync_root.clone(),
                                            up_tx,
                                            wsh.clone(),
                                        );
                                        tokio::spawn(scheduler::spawn_cfapi_upload_worker(
                                            rem.name.clone(),
                                            rem.cfapi_sync_root.clone(),
                                            bg_cfg.clone(),
                                            bg_state.clone(),
                                            up_rx,
                                            wsh.clone(),
                                        ));
                                        existing_cfapi_shutdowns.push(wsh);
                                    }
                                    cfapi_conns.push(conn);
                                }
                                Err(e) => {
                                    warn!("CFAPI warning [{}]: {}", rem.name, e);
                                    if let Ok(mut st) = bg_state.lock() {
                                        st.push_log(format!("CFAPI note [{}]: {}", rem.name, e));
                                    }
                                }
                            }
                        }
                    }
                }

                // Verify spawned mount processes survived initial login/handshake (honest status!)
                if !mounts.is_empty() {
                    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
                    let mut surviving = Vec::new();
                    for mut m in mounts {
                        if let Some(err) = m.check_exited_error() {
                            let rname = m.remote_name().to_string();
                            warn!("Mount exited immediately [{}]: {}", rname, err);
                            active_mounts.retain(|(n, _)| !n.eq_ignore_ascii_case(&rname));
                            mount_errors.insert(rname.clone(), err.clone());
                            if let Ok(mut st) = bg_state.lock() {
                                st.push_log(format!("Mount failed [{}]: {}", rname, err));
                            }
                        } else {
                            if let Ok(mut st) = bg_state.lock() {
                                st.push_log(format!(
                                    "{} mount {} ready for '{}'.",
                                    winfsp::mount_engine_name(),
                                    m.drive_target(),
                                    m.remote_name()
                                ));
                            }
                            surviving.push(m);
                        }
                    }
                    mounts = surviving;
                }

                if let Ok(mut st) = bg_state.lock() {
                    st.winfsp_mounted = !active_mounts.is_empty();
                    st.cfapi_connected = !active_cfapi_roots.is_empty();
                    st.active_mounts = active_mounts;
                    st.active_cfapi_roots = active_cfapi_roots;
                    st.mount_errors = mount_errors;
                }

                if cfg.bisync.enabled {
                    for root in cfg.all_offline_roots() {
                        if !existing_watched_roots
                            .iter()
                            .any(|x| x.eq_ignore_ascii_case(&root))
                        {
                            smart_sync::spawn_offline_activity_watcher(
                                root.clone(),
                                bg_cfg.clone(),
                                bg_ledger.clone(),
                                bg_shutdown.clone(),
                            );
                            existing_watched_roots.push(root);
                        }
                    }
                }

                (backend, mounts, cfapi_conns)
            }

            // Start background async engines inside the Tokio runtime (ZERO OpenGL/winit in daemon!)
            let bg_cfg = cfg_shared.clone();
            let bg_cfg_path = cfg_path.clone();
            let bg_state = state.clone();
            let bg_ledger = ledger.clone();
            let bg_cmd_tx = cmd_tx.clone();
            let bg_engine_tx = engine_tx.clone();
            let bg_shutdown = shutdown.clone();
            let rt_handle = rt.handle().clone();

            let engines = Arc::new(Mutex::new({
                let cleaned_locks = rclone_backend::cleanup_stale_bisync_locks();
                if cleaned_locks > 0 {
                    let msg = format!(
                        "Cleaned {} stale bisync lock file(s) from prior session.",
                        cleaned_locks
                    );
                    info!("{}", msg);
                    if let Ok(mut st) = bg_state.lock() {
                        st.push_log(msg);
                    }
                }
                let mut watched_roots = Vec::new();
                let mut watcher_sh = Vec::new();
                let (b, m, c) = rt.block_on(boot_engines(
                    &cfg,
                    &bg_cfg,
                    &bg_state,
                    &bg_ledger,
                    &bg_shutdown,
                    &rt_handle,
                    &mut watched_roots,
                    &mut watcher_sh,
                ));
                LiveEngines {
                    backend: b,
                    mounts: m,
                    cfapi_conns: c,
                    watched_offline_roots: watched_roots,
                    watcher_shutdowns: watcher_sh,
                }
            }));

            // Spawn background engine hot-reload + mount liveness monitor
            {
                let eng = engines.clone();
                let bg_cfg = cfg_shared.clone();
                let bg_state = state.clone();
                let bg_ledger = ledger.clone();
                let bg_shutdown = shutdown.clone();
                let rt_h = rt.handle().clone();
                rt.spawn(async move {
                    let mut ticks: u32 = 0;
                    while !bg_shutdown.load(Ordering::Relaxed) {
                        tokio::select! {
                            Some(ipc::EngineControlCmd::Reload) = engine_rx.recv() => {
                                info!("Hot-reloading CloudStream streaming engines...");
                                let (old_watched, old_sh) = {
                                    let mut g = eng.lock().unwrap();
                                    for sh in g.watcher_shutdowns.drain(..) {
                                        sh.store(true, Ordering::Relaxed);
                                    }
                                    for m in g.mounts.iter_mut() {
                                        m.stop();
                                    }
                                    g.mounts.clear();
                                    g.cfapi_conns.clear();
                                    g.backend.stop();
                                    (g.watched_offline_roots.clone(), Vec::new())
                                };
                                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                                let cfg_snap = bg_cfg.lock().unwrap().clone();
                                let mut watched = old_watched;
                                let mut wsh = old_sh;
                                let (b, m, c) = boot_engines(
                                    &cfg_snap,
                                    &bg_cfg,
                                    &bg_state,
                                    &bg_ledger,
                                    &bg_shutdown,
                                    &rt_h,
                                    &mut watched,
                                    &mut wsh,
                                ).await;
                                let mut g = eng.lock().unwrap();
                                g.backend = b;
                                g.mounts = m;
                                g.cfapi_conns = c;
                                g.watched_offline_roots = watched;
                                g.watcher_shutdowns = wsh;
                            }
                            _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {
                                ticks = ticks.wrapping_add(1);
                                if ticks % 6 == 0 {
                                    let mut exited: Vec<(String, String)> = Vec::new();
                                    if let Ok(mut g) = eng.lock() {
                                        g.mounts.retain_mut(|m| {
                                            if let Some(err) = m.check_exited_error() {
                                                exited.push((m.remote_name().to_string(), err));
                                                false
                                            } else {
                                                true
                                            }
                                        });
                                    }
                                    if !exited.is_empty() {
                                        if let Ok(mut st) = bg_state.lock() {
                                            for (rname, err) in exited {
                                                st.active_mounts.retain(|(n, _)| !n.eq_ignore_ascii_case(&rname));
                                                st.mount_errors.insert(rname.clone(), err.clone());
                                                st.push_log(format!("Mount stopped [{}]: {}", rname, err));
                                            }
                                            st.winfsp_mounted = !st.active_mounts.is_empty();
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            }

            rt.spawn(scheduler::spawn_thermal_monitor(
                cfg.clone(),
                bg_state.clone(),
                bg_shutdown.clone(),
            ));

            let delta_tracker = cloud_delta::CloudDeltaTracker::new();
            rt.spawn(cloud_delta::spawn_cloud_delta_watcher(
                bg_cfg.clone(),
                bg_state.clone(),
                delta_tracker.clone(),
                bg_shutdown.clone(),
            ));

            rt.spawn(scheduler::run_sync_orchestrator(
                bg_cfg.clone(),
                bg_state.clone(),
                bg_ledger.clone(),
                delta_tracker,
                cmd_rx,
                bg_shutdown.clone(),
            ));

            rt.spawn(ipc::spawn_ipc_server(
                ipc_port,
                bg_cfg.clone(),
                bg_cfg_path.clone(),
                bg_state.clone(),
                bg_ledger.clone(),
                bg_cmd_tx,
                bg_engine_tx.clone(),
                bg_shutdown.clone(),
            ));

            // Launch native System Tray (left-click spawns short-lived `cloudstream ui`)
            let cfg_path_str = cfg_path.to_string_lossy().into_owned();
            if !no_tray {
                tray::run_tray_thread(
                    bg_cfg.clone(),
                    bg_cfg_path,
                    state.clone(),
                    cmd_tx.clone(),
                    bg_engine_tx,
                    shutdown.clone(),
                );
            }

            // If launched interactively (not --minimized), open the on-demand UI window right away
            if !no_gui && !minimized {
                tray::spawn_ui_process(&cfg_path_str, false);
            }

            // Pure headless daemon event loop: 0.0% idle CPU, 0% GPU, ~21 MB RAM!
            let sh = shutdown.clone();
            rt.spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                sh.store(true, Ordering::Relaxed);
            });
            while !shutdown.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }

            if let Ok(mut g) = engines.lock() {
                for sh in g.watcher_shutdowns.drain(..) {
                    sh.store(true, Ordering::Relaxed);
                }
                for m in g.mounts.iter_mut() {
                    m.stop();
                }
                g.mounts.clear();
                g.cfapi_conns.clear();
                g.backend.stop();
            };
        }
    }

    Ok(())
}
