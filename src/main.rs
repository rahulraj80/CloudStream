mod cfapi;
mod config;
mod gui;
mod ipc;
mod rclone_backend;
mod scheduler;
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
            match thermal::read_ssd_thermal(&cfg.thermal) {
                Ok(r) => {
                    println!("{}", r.summary_line());
                    println!("Sensors (°C)   : {:?}", r.sensors_c);
                    if let (Some(w), Some(c)) = (r.warning_threshold_c, r.critical_threshold_c) {
                        println!("Factory Limits : Warning={}°C | Critical={}°C", w, c);
                    }
                    if let (Some(poh), Some(us), Some(me)) =
                        (r.power_on_hours, r.unsafe_shutdowns, r.media_errors)
                    {
                        println!(
                            "NVMe Counters  : PowerOn={}h | UnsafeShutdowns={} | MediaErrors={}",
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
                Err(e) => println!("{}", e),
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
            let cfg = AppConfig::load_or_create(&cfg_path)?;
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

                let interval = std::time::Duration::from_secs(5);
                while !shutdown.load(Ordering::Relaxed) {
                    match thermal::read_direct_thermal(cfg.thermal.drive_index) {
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

            state
                .lock()
                .unwrap()
                .push_log(format!("CloudStream v{} started.", env!("CARGO_PKG_VERSION")));

            // Start background async engines inside the Tokio runtime (ZERO OpenGL/winit in daemon!)
            let bg_cfg = cfg_shared.clone();
            let bg_cfg_path = cfg_path.clone();
            let bg_state = state.clone();
            let bg_ledger = ledger.clone();
            let bg_cmd_tx = cmd_tx.clone();
            let bg_shutdown = shutdown.clone();
            let rt_handle = rt.handle().clone();

            let (mut backend, mut winfsp_mount, _cfapi_conn) = rt.block_on(async {
                let mut backend = RcloneBackend::new(cfg.rclone.clone());
                match backend.start_rcd().await {
                    Ok(()) => {
                        if let Ok(mut st) = bg_state.lock() {
                            st.rcd_online = true;
                            st.push_log("rclone rcd online.");
                        }
                    }
                    Err(e) => {
                        warn!("rclone rcd startup warning: {}", e);
                        if let Ok(mut st) = bg_state.lock() {
                            st.push_log(format!("rclone rcd warning: {}", e));
                        }
                    }
                }

                let mut winfsp_mount = WinFspMount::new(cfg.rclone.clone(), cfg.winfsp.clone());
                if cfg.winfsp.enabled {
                    match winfsp_mount.start() {
                        Ok(()) => {
                            if let Ok(mut st) = bg_state.lock() {
                                st.winfsp_mounted = true;
                                st.push_log(format!(
                                    "{} mount {} ready.",
                                    winfsp::mount_engine_name(),
                                    cfg.winfsp.drive_letter
                                ));
                            }
                        }
                        Err(e) => {
                            warn!("Mount warning: {}", e);
                            if let Ok(mut st) = bg_state.lock() {
                                st.push_log(format!("Mount warning: {}", e));
                            }
                        }
                    }
                }

                let cfapi_conn = if cfg.cfapi.enabled {
                    match cfapi::CfApiConnection::connect(
                        &cfg.cfapi,
                        backend.base_url().to_string(),
                        backend.remote_name().to_string(),
                        rt_handle.clone(),
                    ) {
                        Ok(conn) => {
                            if let Ok(mut st) = bg_state.lock() {
                                st.cfapi_connected = true;
                                st.push_log(format!(
                                    "CFAPI Sync Root connected at {} (on-demand browsing ready)",
                                    cfg.cfapi.sync_root_path
                                ));
                            }
                            if cfg.cfapi.upload_watcher_enabled {
                                let (up_tx, up_rx) = mpsc::unbounded_channel();
                                smart_sync::spawn_cfapi_upload_watcher(
                                    cfg.cfapi.sync_root_path.clone(),
                                    up_tx,
                                    bg_shutdown.clone(),
                                );
                                tokio::spawn(scheduler::spawn_cfapi_upload_worker(
                                    bg_cfg.clone(),
                                    bg_state.clone(),
                                    up_rx,
                                    bg_shutdown.clone(),
                                ));
                            }
                            Some(conn)
                        }
                        Err(e) => {
                            warn!("CFAPI Sync Root warning: {}", e);
                            if let Ok(mut st) = bg_state.lock() {
                                st.push_log(format!("CFAPI note: {}", e));
                            }
                            None
                        }
                    }
                } else {
                    None
                };

                if cfg.bisync.enabled {
                    smart_sync::spawn_offline_activity_watcher(
                        cfg.bisync.offline_root.clone(),
                        cfg.all_offline_folders(),
                        bg_ledger.clone(),
                        bg_shutdown.clone(),
                    );
                }

                tokio::spawn(scheduler::spawn_thermal_monitor(
                    cfg.clone(),
                    bg_state.clone(),
                    bg_shutdown.clone(),
                ));

                tokio::spawn(scheduler::run_sync_orchestrator(
                    bg_cfg.clone(),
                    bg_state.clone(),
                    bg_ledger.clone(),
                    cmd_rx,
                    bg_shutdown.clone(),
                ));

                tokio::spawn(ipc::spawn_ipc_server(
                    ipc_port,
                    bg_cfg.clone(),
                    bg_cfg_path,
                    bg_state.clone(),
                    bg_ledger.clone(),
                    bg_cmd_tx,
                    bg_shutdown.clone(),
                ));

                (backend, winfsp_mount, cfapi_conn)
            });

            // Launch native System Tray (left-click spawns short-lived `cloudstream ui`)
            let cfg_path_str = cfg_path.to_string_lossy().into_owned();
            if !no_tray {
                tray::run_tray_thread(
                    cfg.cfapi.sync_root_path.clone(),
                    cfg.winfsp.drive_letter.clone(),
                    cfg.bisync.offline_root.clone(),
                    cfg_path_str.clone(),
                    state.clone(),
                    cmd_tx.clone(),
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

            winfsp_mount.stop();
            backend.stop();
        }
    }

    Ok(())
}
