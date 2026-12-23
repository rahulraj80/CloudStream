use crate::config::{
    app_local_data_dir, sanitize_segment, AppConfig, BisyncTier, FolderMappingMode,
    PerformanceProfile, RemoteProfile, SmartSyncConfig, SyncMode, ThemePreference,
    ThermalMonitorMethod, ThermalPolicy,
};
use crate::ipc::{IpcClient, UiAction, UiSnapshot};
use crate::scheduler::RuntimeState;
use crate::setup::{
    self, DetectedRemote, LoginFieldSpec, PrereqStatus, ProviderInfo, WizardPrompt,
    POPULAR_PROVIDERS,
};
use crate::smart_sync::{SmartActivityLedger, SmartTier};
use crate::startup;
use crate::thermal::{TelemetrySample, ThermalOverrideState};
use crate::tray::open_path_in_shell;
use crate::winfsp;
use anyhow::Result;
use chrono::Local;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const URL_REPO: &str = "https://github.com/rahulraj80/CloudStream";
const URL_DOCS: &str = "https://github.com/rahulraj80/CloudStream/blob/main/docs/USER_GUIDE.md";
const URL_RELEASES: &str = "https://github.com/rahulraj80/CloudStream/releases";
const URL_ISSUES: &str = "https://github.com/rahulraj80/CloudStream/issues";
const URL_LICENSE: &str = "https://github.com/rahulraj80/CloudStream/blob/main/LICENSE";
const URL_RCLONE: &str = "https://rclone.org";
const URL_WINFSP: &str = "https://winfsp.dev";
const URL_EGUI: &str = "https://www.egui.rs";

#[derive(Clone, Copy)]
struct ThemePalette {
    is_dark: bool,
    bg_canvas: Color32,
    bg_sidebar: Color32,
    bg_card: Color32,
    bg_chart: Color32,
    bg_nav_active: Color32,
    bg_nav_hover: Color32,
    bg_toast: Color32,
    border_subtle: Color32,
    grid_line: Color32,
    btn_inactive_bg: Color32,
    btn_inactive_stroke: Color32,
    btn_hover_bg: Color32,
    btn_hover_stroke: Color32,
    accent_cyan: Color32,
    accent_emerald: Color32,
    accent_amber: Color32,
    accent_coral: Color32,
    accent_violet: Color32,
    text_primary: Color32,
    text_secondary: Color32,
    text_muted: Color32,
    text_on_accent: Color32,
}

impl ThemePalette {
    fn dark() -> Self {
        Self {
            is_dark: true,
            bg_canvas: Color32::from_rgb(11, 17, 30),
            bg_sidebar: Color32::from_rgb(15, 23, 40),
            bg_card: Color32::from_rgb(22, 32, 51),
            bg_chart: Color32::from_rgb(12, 18, 30),
            bg_nav_active: Color32::from_rgb(22, 46, 72),
            bg_nav_hover: Color32::from_rgb(28, 41, 66),
            bg_toast: Color32::from_rgb(20, 48, 66),
            border_subtle: Color32::from_rgb(41, 56, 82),
            grid_line: Color32::from_rgb(30, 41, 59),
            btn_inactive_bg: Color32::from_rgb(30, 41, 61),
            btn_inactive_stroke: Color32::from_rgb(64, 84, 118),
            btn_hover_bg: Color32::from_rgb(43, 59, 86),
            btn_hover_stroke: Color32::from_rgb(88, 114, 156),
            accent_cyan: Color32::from_rgb(56, 189, 248),
            accent_emerald: Color32::from_rgb(52, 211, 153),
            accent_amber: Color32::from_rgb(251, 191, 36),
            accent_coral: Color32::from_rgb(251, 113, 133),
            accent_violet: Color32::from_rgb(167, 139, 250),
            text_primary: Color32::from_rgb(241, 245, 249),
            text_secondary: Color32::from_rgb(203, 213, 225),
            text_muted: Color32::from_rgb(148, 163, 184),
            text_on_accent: Color32::from_rgb(9, 13, 22),
        }
    }

    fn light() -> Self {
        Self {
            is_dark: false,
            bg_canvas: Color32::from_rgb(244, 247, 251),
            bg_sidebar: Color32::from_rgb(233, 240, 248),
            bg_card: Color32::from_rgb(255, 255, 255),
            bg_chart: Color32::from_rgb(248, 250, 252),
            bg_nav_active: Color32::from_rgb(219, 234, 254),
            bg_nav_hover: Color32::from_rgb(226, 232, 240),
            bg_toast: Color32::from_rgb(224, 242, 254),
            border_subtle: Color32::from_rgb(203, 213, 225),
            grid_line: Color32::from_rgb(226, 232, 240),
            btn_inactive_bg: Color32::from_rgb(241, 245, 249),
            btn_inactive_stroke: Color32::from_rgb(148, 163, 184),
            btn_hover_bg: Color32::from_rgb(226, 232, 240),
            btn_hover_stroke: Color32::from_rgb(100, 116, 139),
            accent_cyan: Color32::from_rgb(2, 132, 199),
            accent_emerald: Color32::from_rgb(5, 150, 105),
            accent_amber: Color32::from_rgb(217, 119, 6),
            accent_coral: Color32::from_rgb(225, 29, 72),
            accent_violet: Color32::from_rgb(124, 58, 237),
            text_primary: Color32::from_rgb(15, 23, 42),
            text_secondary: Color32::from_rgb(51, 65, 85),
            text_muted: Color32::from_rgb(100, 116, 139),
            text_on_accent: Color32::WHITE,
        }
    }
}

fn detect_system_dark_mode(ctx: &egui::Context) -> bool {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::System::Registry::{
            RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
        };
        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
            .encode_utf16()
            .collect();
        let value: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
        let mut data: u32 = 0;
        let mut data_size: u32 = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut data as *mut u32 as *mut std::ffi::c_void),
                Some(&mut data_size),
            )
        };
        if status.is_ok() {
            return data == 0;
        }
    }
    ctx.system_theme() != Some(egui::Theme::Light)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    SetupAccounts,
    Telemetry,
    SmartSync,
    PerformanceThermal,
    Settings,
    Logs,
    About,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TierFilter {
    All,
    Smart(SmartTier),
    Fixed(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogViewTab {
    Live,
    Mount,
    Bisync,
    Rcd,
}

enum SetupBgEvent {
    Progress(String),
    DiscoveryDone {
        prereq: PrereqStatus,
        remotes: Vec<DetectedRemote>,
        startup_enabled: bool,
    },
    RcloneInstalled(Result<setup::UpdateOutcome<(PathBuf, String)>, String>),
    MountDriverInstalled(Result<setup::UpdateOutcome<String>, String>),
    #[allow(dead_code)]
    ThermalHelperInstalled(Result<String, String>),
    AppUpdateChecked(Result<(String, String, bool), String>),
    TestRemoteDone { name: String, result: Result<String, String> },
    ProvidersLoaded(Result<Vec<ProviderInfo>, String>),
    EditOptionsLoaded { name: String, result: Result<BTreeMap<String, String>, String> },
    EditOptionsSaved { name: String, result: Result<(), String> },
    UpdateLoginDone { name: String, result: Result<String, String> },
    DeleteRemoteDone { name: String, result: Result<(), String> },
    WizardStep(Result<WizardPrompt, String>),
    WizardAuthVerified {
        name: String,
        detected_handle: Option<String>,
        result: Result<String, String>,
    },
    BrowseDirsDone {
        remote: String,
        subpath: String,
        result: Result<Vec<String>, String>,
    },
}

struct SetupUiState {
    demo_mode: bool,
    discovery_in_flight: bool,
    pending_autodetect_apply: bool,
    prereq: PrereqStatus,
    detected_remotes: Vec<DetectedRemote>,
    all_providers: Vec<ProviderInfo>,
    remotes_draft: Vec<RemoteProfile>,
    remotes_dirty: bool,
    remote_test_status: BTreeMap<String, (bool, String)>,
    // Inline Edit Options drawer (always includes profile fields + non-secret rclone options)
    editing_remote: Option<String>,
    edit_kv_draft: BTreeMap<String, String>,
    edit_profile_vol: String,
    edit_profile_offline: String,
    edit_profile_cfapi: String,
    edit_show_advanced: bool,
    // Inline Update Login drawer (for non-OAuth credential providers)
    updating_login_remote: Option<(String, String)>,
    updating_login_values: BTreeMap<String, String>,
    updating_login_show_pw: bool,
    confirm_delete_remote: Option<String>,
    confirm_reinstall_rclone: Option<String>,
    confirm_reinstall_driver: Option<String>,
    confirm_reinstall_helper: Option<String>,
    app_update_status: Option<(bool, String, String)>,
    bg_rx: Option<Receiver<SetupBgEvent>>,
    bg_busy_label: Option<String>,
    bg_cancel_pid: Arc<Mutex<Option<u32>>>,
    // Add / Wizard state
    add_remote_name: String,
    add_name_user_edited: bool,
    add_provider_type: String,
    add_provider_label: String,
    provider_search: String,
    add_form_values: BTreeMap<String, String>,
    add_show_passwords: bool,
    show_custom_oauth: bool,
    show_provider_guide: bool,
    wizard_active: bool,
    wizard_is_reconnect: bool,
    wizard_created_new_stub: bool,
    wizard_remote_name: String,
    wizard_provider_type: String,
    wizard_provider_label: String,
    wizard_prompt: Option<WizardPrompt>,
    wizard_answer: String,
}

pub struct CloudStreamGui {
    ipc: IpcClient,
    snap: UiSnapshot,
    daemon_connected: bool,
    last_refresh: Instant,
    cfg_path: PathBuf,
    logs_dir: PathBuf,
    logo_tex: egui::TextureHandle,
    rclone_version: String,
    startup_enabled: bool,
    tab: Tab,
    theme_pref: ThemePreference,
    applied_dark: Option<bool>,
    // Setup & Accounts state
    setup_ui: SetupUiState,
    // Smart Sync & Folders UI state
    new_folder_input: String,
    new_folder_tier: usize,
    new_folder_smart_pin: Option<String>,
    new_folder_remote: String,
    folder_search: String,
    tier_filter: TierFilter,
    remote_filter: String,
    confirm_remove_folder: Option<String>,
    // Cloud Folder Browser state
    browse_open: bool,
    browse_remote: String,
    browse_subpath: String,
    browse_dirs: Vec<String>,
    browse_loading: bool,
    browse_error: Option<String>,
    smart_draft: SmartSyncConfig,
    smart_dirty: bool,
    fixed_tiers_draft: Vec<BisyncTier>,
    fixed_dirty: bool,
    // Settings UI draft state
    settings_draft: AppConfig,
    settings_dirty: bool,
    // Logs UI state
    log_tab: LogViewTab,
    disk_log_content: String,
    disk_log_file_label: String,
    toast_msg: Option<(ToastKind, String)>,
}

fn platform_badge_label() -> String {
    let os = match std::env::consts::OS {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "macOS",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        other => other,
    };
    format!("{} {}", os, arch)
}

fn format_mount_open_path(drive_or_mount: &str) -> String {
    #[cfg(windows)]
    {
        format!("{}\\", drive_or_mount.trim_end_matches('\\'))
    }
    #[cfg(not(windows))]
    {
        drive_or_mount.to_string()
    }
}

fn export_csv_dir() -> PathBuf {
    if let Some(ud) = directories::UserDirs::new() {
        if let Some(desk) = ud.desktop_dir() {
            return desk.to_path_buf();
        }
        return ud.home_dir().to_path_buf();
    }
    PathBuf::from(".")
}

fn read_tail_lines(path: &std::path::Path, max_lines: usize) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return format!("(Log file not created yet: {})", path.display());
    };
    let start = bytes.len().saturating_sub(64 * 1024);
    let txt = String::from_utf8_lossy(&bytes[start..]);
    let lines: Vec<&str> = txt.lines().collect();
    if lines.is_empty() {
        return "(Log file is empty)".into();
    }
    let keep = lines.len().saturating_sub(max_lines);
    lines[keep..].join("\n")
}

fn build_demo_snapshot() -> UiSnapshot {
    use crate::smart_sync::FolderActivity;
    use crate::thermal::SsdThermalReading;
    use chrono::{Duration as ChronoDuration, Utc};
    use std::collections::HashMap;

    let mut cfg = AppConfig::default_for_current_user();
    cfg.rclone.binary_path = r"C:\Program Files\rclone\rclone.exe".into();
    cfg.rclone.config_path = r"C:\Users\Alex\AppData\Roaming\rclone\rclone.conf".into();
    cfg.cfapi.sync_root_path = r"C:\Users\Alex\CloudStream".into();
    cfg.bisync.offline_root = r"C:\Users\Alex\CloudStream_Offline".into();
    cfg.winfsp.drive_letter = "O:".into();
    cfg.winfsp.vfs_cache_max_size = "1G".into();
    cfg.remotes = vec![
        RemoteProfile {
            name: "OneDrive_alex".into(),
            sync_enabled: true,
            mount_enabled: true,
            mount_target: "O:".into(),
            volume_name: "OneDrive_alex".into(),
            cfapi_enabled: true,
            cfapi_sync_root: r"C:\Users\Alex\CloudStream".into(),
            offline_root: r"C:\Users\Alex\CloudStream_Offline".into(),
        },
        RemoteProfile {
            name: "Google_alex".into(),
            sync_enabled: true,
            mount_enabled: true,
            mount_target: "G:".into(),
            volume_name: "Google_alex".into(),
            cfapi_enabled: true,
            cfapi_sync_root: r"C:\Users\Alex\CloudStream - Google_alex".into(),
            offline_root: r"C:\Users\Alex\CloudStream_Offline_Google_alex".into(),
        },
    ];
    cfg.bisync.tiers = vec![
        BisyncTier {
            name: "tier1".into(),
            interval_minutes: 30,
            folders: vec![
                "Documents/ActiveProject".into(),
                "Notes/DailyJournal".into(),
                "Design/BrandAssets".into(),
                "Projects/CloudStream".into(),
            ],
        },
        BisyncTier {
            name: "tier2".into(),
            interval_minutes: 120,
            folders: vec![
                "Finance/Receipts".into(),
                "Reference/Specifications".into(),
                "Archives/2025_Backup".into(),
            ],
        },
    ];
    cfg.smart_sync.set_pinned_tier("Design/BrandAssets", Some("tier0".into()));

    let mut st = RuntimeState::from_config(&cfg);
    st.rcd_online = true;
    st.winfsp_mounted = true;
    st.cfapi_connected = true;
    st.active_mounts = vec![
        ("OneDrive_alex".into(), "O:".into()),
        ("Google_alex".into(), "G:".into()),
    ];
    st.active_cfapi_roots = vec![
        ("OneDrive_alex".into(), r"C:\Users\Alex\CloudStream".into()),
        ("Google_alex".into(), r"C:\Users\Alex\CloudStream - Google_alex".into()),
    ];
    st.cloud_delta_active_remotes = vec!["onedrive_alex".into(), "google_alex".into()];
    st.cloud_delta_skipped = 18;
    st.cloud_delta_triggers = 3;
    st.live_read_mb_s = 1.4;
    st.live_write_mb_s = 0.6;
    st.latest_thermal = Some(SsdThermalReading {
        source: "nvme_smart".into(),
        timestamp_utc: Utc::now(),
        drive_model: Some("Demo NVMe SSD".into()),
        drive_bus: Some("NVMe".into()),
        composite_temp_c: 36,
        sensors_c: vec![36, 48],
        peak_temp_c: 48,
        warning_threshold_c: Some(81),
        critical_threshold_c: Some(82),
        critical_warning: Some(0),
        available_spare_pct: Some(100),
        percentage_used: Some(17),
        power_on_hours: Some(19414),
        unsafe_shutdowns: Some(12),
        media_errors: Some(0),
        total_bytes_read: None,
        total_bytes_written: None,
    });
    st.push_log(format!("CloudStream v{} started (headless tray + daemon).", env!("CARGO_PKG_VERSION")));
    st.push_log("rclone rcd online on 127.0.0.1:55721 (remote: onedrive).");
    st.push_log("WinFsp virtual drive mounted on O: (network-mode, VFS cache cap 1G).");
    st.push_log("Smart Sync passive watcher active (0% idle CPU / 0 idle disk IOPS).");
    st.push_log("Smart Sync [Tier 0 (Hot)] synced 'Documents/ActiveProject' cleanly.");
    st.push_log("SSD Thermal Guard: Cool (NAND 36°C / Ctrl 48°C) — full chosen speed active.");

    let now = Utc::now();
    let mut folders = HashMap::new();
    let samples = [
        ("Documents/ActiveProject", 12 * 60, 4 * 60),
        ("Design/BrandAssets", 28 * 60, 5 * 60),
        ("Notes/DailyJournal", 6 * 3600, 18 * 60),
        ("Projects/CloudStream", 18 * 3600, 22 * 60),
        ("Finance/Receipts", 4 * 86400, 70 * 60),
        ("Reference/Specifications", 9 * 86400, 95 * 60),
        ("Archives/2025_Backup", 38 * 86400, 310 * 60),
    ];
    for (f, mod_s, sync_s) in samples {
        folders.insert(
            f.to_string(),
            FolderActivity {
                folder: f.to_string(),
                last_modified_utc: Some(now - ChronoDuration::seconds(mod_s)),
                last_synced_utc: Some(now - ChronoDuration::seconds(sync_s)),
                recent_touches: 3,
                has_pending_local_changes: false,
            },
        );
    }

    UiSnapshot {
        config: cfg,
        config_path: r"C:\Users\Alex\AppData\Roaming\CloudStream\cloudstream.toml".into(),
        state: st,
        ledger_folders: folders,
    }
}

pub fn launch_gui(
    cfg_path: PathBuf,
    ipc_port: u16,
    initial_tab_name: Option<String>,
    theme_override: Option<String>,
    demo_mode: bool,
) -> Result<()> {
    let icon_rgba = include_bytes!("../assets/cloudstream_64.rgba").to_vec();
    let icon_data = Arc::new(egui::IconData {
        rgba: icon_rgba.clone(),
        width: 64,
        height: 64,
    });

    let ipc = IpcClient::new(ipc_port);
    let (snap, daemon_connected) = if demo_mode {
        (build_demo_snapshot(), true)
    } else {
        match ipc.fetch_snapshot() {
            Ok(s) => (s, true),
            Err(_) => {
                let cfg = AppConfig::load_or_create(&cfg_path)
                    .unwrap_or_else(|_| AppConfig::default_for_current_user());
                let ledger = SmartActivityLedger::load_or_init(&cfg);
                let mut st = RuntimeState::from_config(&cfg);
                if let Ok(r) = crate::thermal::read_ssd_thermal(&cfg.thermal) {
                    st.latest_thermal = Some(r);
                }
                (
                    UiSnapshot {
                        config: cfg,
                        config_path: cfg_path.to_string_lossy().into_owned(),
                        state: st,
                        ledger_folders: ledger.folders,
                    },
                    false,
                )
            }
        }
    };

    let rclone_version = if demo_mode {
        "rclone v1.73.5".into()
    } else {
        "Checking...".into()
    };
    // Instant zero-I/O initialization so the GUI window ALWAYS opens in <50ms!
    let prereq = if demo_mode {
        PrereqStatus {
            rclone_installed: true,
            rclone_path: r"C:\Users\Alex\AppData\Local\CloudStream\bin\rclone.exe".into(),
            rclone_version: "rclone v1.73.5".into(),
            mount_engine_name: "WinFsp".into(),
            mount_driver_installed: true,
            mount_driver_version: "v2.2.26323".into(),
            thermal_helper_active: true,
            thermal_helper_version: format!("v{}", env!("CARGO_PKG_VERSION")),
            available_drive_letters: vec!["M:".into(), "N:".into(), "P:".into(), "Q:".into()],
        }
    } else {
        PrereqStatus {
            rclone_installed: true, // Updated asynchronously in background immediately after frame 1
            rclone_path: snap.config.rclone.binary_path.clone(),
            rclone_version: "Checking...".into(),
            mount_engine_name: winfsp::mount_engine_name().to_string(),
            mount_driver_installed: winfsp::is_winfsp_installed(),
            mount_driver_version: String::new(),
            thermal_helper_active: false,
            thermal_helper_version: String::new(),
            available_drive_letters: setup::available_windows_drive_letters(),
        }
    };
    let startup_enabled = if demo_mode {
        true
    } else {
        startup::get_startup_command().is_some()
    };
    let detected_remotes = if demo_mode {
        vec![
            DetectedRemote {
                name: "OneDrive_alex".into(),
                remote_type: "onedrive".into(),
                source: "file".into(),
                description: "Personal OneDrive".into(),
                has_auth: true,
            },
            DetectedRemote {
                name: "Google_alex".into(),
                remote_type: "drive".into(),
                source: "file".into(),
                description: "Google Drive".into(),
                has_auth: true,
            },
        ]
    } else {
        Vec::new()
    };
    let mut remote_test_status = BTreeMap::new();
    if demo_mode {
        remote_test_status.insert(
            "OneDrive_alex".into(),
            (true, "Connected · 443.8 GB / 1.12 TB used (39%)".into()),
        );
        remote_test_status.insert(
            "Google_alex".into(),
            (true, "Connected · 18.4 GB / 100.0 GB used (18%)".into()),
        );
    }
    let init_remotes_draft = snap.config.remotes.clone();
    let needs_first_run_setup = !demo_mode && snap.config.remotes.is_empty();
    let init_theme = match theme_override.as_deref().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("light") => ThemePreference::Light,
        Some("dark") => ThemePreference::Dark,
        Some("system") => ThemePreference::System,
        _ => snap.config.ui.theme,
    };
    let init_smart = snap.config.smart_sync.clone();
    let init_tiers = snap.config.bisync.tiers.clone();
    let init_settings = snap.config.clone();
    let init_new_remote = snap
        .config
        .remotes
        .first()
        .map(|r| r.name.clone())
        .unwrap_or_else(|| "*".into());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("CloudStream v{}", env!("CARGO_PKG_VERSION")))
            .with_icon(icon_data)
            .with_inner_size([1020.0, 680.0])
            .with_min_inner_size([860.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "CloudStream",
        options,
        Box::new(move |cc| {
            let is_dark = match init_theme {
                ThemePreference::Dark => true,
                ThemePreference::Light => false,
                ThemePreference::System => detect_system_dark_mode(&cc.egui_ctx),
            };
            let pal = if is_dark {
                ThemePalette::dark()
            } else {
                ThemePalette::light()
            };
            configure_theme(&cc.egui_ctx, &pal);

            let logo_img = egui::ColorImage::from_rgba_unmultiplied([64, 64], &icon_rgba);
            let logo_tex = cc.egui_ctx.load_texture(
                "cloudstream_logo",
                logo_img,
                egui::TextureOptions::LINEAR,
            );
            let initial_tab = match initial_tab_name
                .as_deref()
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("setup") | Some("accounts") | Some("wizard") => Tab::SetupAccounts,
                Some("telemetry") => Tab::Telemetry,
                Some("smart") | Some("smartsync") => Tab::SmartSync,
                Some("perf") | Some("thermal") => Tab::PerformanceThermal,
                Some("settings") => Tab::Settings,
                Some("logs") => Tab::Logs,
                Some("about") => Tab::About,
                Some(_) => Tab::Dashboard,
                None => {
                    if needs_first_run_setup {
                        Tab::SetupAccounts
                    } else {
                        Tab::Dashboard
                    }
                }
            };
            let (display_cfg_path, display_logs_dir) = if demo_mode {
                (
                    PathBuf::from(r"C:\Users\Alex\AppData\Roaming\CloudStream\cloudstream.toml"),
                    PathBuf::from(r"C:\Users\Alex\AppData\Local\CloudStream\logs"),
                )
            } else {
                (cfg_path, app_local_data_dir().join("logs"))
            };
            let mut gui = CloudStreamGui {
                ipc,
                snap,
                daemon_connected,
                last_refresh: if demo_mode {
                    Instant::now() + Duration::from_secs(3600)
                } else {
                    Instant::now()
                },
                cfg_path: display_cfg_path,
                logs_dir: display_logs_dir,
                logo_tex,
                rclone_version,
                startup_enabled,
                tab: initial_tab,
                theme_pref: init_theme,
                applied_dark: Some(is_dark),
                setup_ui: SetupUiState {
                    demo_mode,
                    discovery_in_flight: false,
                    pending_autodetect_apply: false,
                    prereq,
                    detected_remotes,
                    all_providers: Vec::new(),
                    remotes_draft: init_remotes_draft,
                    remotes_dirty: false,
                    remote_test_status,
                    editing_remote: None,
                    edit_kv_draft: BTreeMap::new(),
                    edit_profile_vol: String::new(),
                    edit_profile_offline: String::new(),
                    edit_profile_cfapi: String::new(),
                    edit_show_advanced: false,
                    updating_login_remote: None,
                    updating_login_values: BTreeMap::new(),
                    updating_login_show_pw: false,
                    confirm_delete_remote: None,
                    confirm_reinstall_rclone: None,
                    confirm_reinstall_driver: None,
                    confirm_reinstall_helper: None,
                    app_update_status: None,
                    bg_rx: None,
                    bg_busy_label: None,
                    bg_cancel_pid: Arc::new(Mutex::new(None)),
                    add_remote_name: if demo_mode { "MEGA_alex".into() } else { "Google_account".into() },
                    add_name_user_edited: false,
                    add_provider_type: if demo_mode { "mega".into() } else { "drive".into() },
                    add_provider_label: if demo_mode { "MEGA".into() } else { "Google Drive".into() },
                    provider_search: String::new(),
                    add_form_values: BTreeMap::new(),
                    add_show_passwords: false,
                    show_custom_oauth: false,
                    show_provider_guide: demo_mode,
                    wizard_active: false,
                    wizard_is_reconnect: false,
                    wizard_created_new_stub: false,
                    wizard_remote_name: String::new(),
                    wizard_provider_type: String::new(),
                    wizard_provider_label: String::new(),
                    wizard_prompt: None,
                    wizard_answer: String::new(),
                },
                new_folder_input: String::new(),
                new_folder_tier: 0,
                new_folder_smart_pin: None,
                new_folder_remote: init_new_remote,
                folder_search: String::new(),
                tier_filter: TierFilter::All,
                remote_filter: "all".into(),
                confirm_remove_folder: None,
                browse_open: false,
                browse_remote: String::new(),
                browse_subpath: String::new(),
                browse_dirs: Vec::new(),
                browse_loading: false,
                browse_error: None,
                smart_draft: init_smart,
                smart_dirty: false,
                fixed_tiers_draft: init_tiers,
                fixed_dirty: false,
                settings_draft: init_settings,
                settings_dirty: false,
                log_tab: LogViewTab::Live,
                disk_log_content: String::new(),
                disk_log_file_label: String::new(),
                toast_msg: None,
            };
            if !demo_mode {
                gui.refresh_setup_discovery();
            }
            Ok(Box::new(gui))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe GUI exited with error: {}", e))
}

fn configure_theme(ctx: &egui::Context, p: &ThemePalette) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(11.0, 6.0);
    ctx.set_style(style);

    let mut visuals = if p.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = p.bg_canvas;
    visuals.window_fill = p.bg_canvas;
    visuals.extreme_bg_color = p.bg_chart;
    visuals.faint_bg_color = p.bg_card;
    visuals.hyperlink_color = p.accent_cyan;
    visuals.widgets.noninteractive.bg_fill = p.bg_card;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
    visuals.widgets.inactive.bg_fill = p.btn_inactive_bg;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.btn_inactive_stroke);
    visuals.widgets.inactive.rounding = Rounding::same(7.0);
    visuals.widgets.hovered.bg_fill = p.btn_hover_bg;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.btn_hover_stroke);
    visuals.widgets.hovered.rounding = Rounding::same(7.0);
    visuals.widgets.active.bg_fill = if p.is_dark {
        Color32::from_rgb(28, 78, 128)
    } else {
        Color32::from_rgb(186, 230, 253)
    };
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.active.rounding = Rounding::same(7.0);
    visuals.selection.bg_fill = if p.is_dark {
        Color32::from_rgb(14, 116, 144)
    } else {
        Color32::from_rgb(186, 230, 253)
    };
    visuals.selection.stroke = Stroke::new(1.0_f32, p.text_primary);
    ctx.set_visuals(visuals);
}

fn card_frame(p: &ThemePalette) -> egui::Frame {
    egui::Frame::none()
        .fill(p.bg_card)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .rounding(Rounding::same(10.0))
        .inner_margin(egui::Margin::same(14.0))
}

fn pill(ui: &mut egui::Ui, label: &str, color: Color32, is_dark: bool) {
    let alpha = if is_dark { 28 } else { 22 };
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, color))
        .rounding(Rounding::same(12.0))
        .inner_margin(egui::Margin::symmetric(10.0, 3.0))
        .show(ui, |ui| {
            ui.label(RichText::new(label).color(color).size(12.0).strong());
        });
}

fn status_dot_label(
    ui: &mut egui::Ui,
    dot_color: Color32,
    title: &str,
    state_text: &str,
    p: &ThemePalette,
) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.2, dot_color);
        ui.label(RichText::new(title).size(13.5).strong().color(p.text_primary));
        ui.label(RichText::new("·").size(12.5).color(p.text_muted));
        ui.label(RichText::new(state_text).size(12.0).strong().color(dot_color));
    });
}

fn cta_button(
    ui: &mut egui::Ui,
    label: &str,
    accent: Color32,
    active: bool,
    p: &ThemePalette,
) -> egui::Response {
    if active {
        ui.add(
            egui::Button::new(RichText::new(label).size(12.5).strong().color(p.text_on_accent))
                .fill(accent)
                .stroke(Stroke::new(1.0_f32, accent))
                .rounding(Rounding::same(7.0))
                .min_size(Vec2::new(148.0, 31.0)),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        let tint = Color32::from_rgba_unmultiplied(
            accent.r(),
            accent.g(),
            accent.b(),
            if p.is_dark { 26 } else { 20 },
        );
        ui.add(
            egui::Button::new(RichText::new(label).size(12.5).strong().color(accent))
                .fill(tint)
                .stroke(Stroke::new(1.2_f32, accent))
                .rounding(Rounding::same(7.0))
                .min_size(Vec2::new(148.0, 31.0)),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

fn mode_toggle_button(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    p: &ThemePalette,
) -> egui::Response {
    let btn = if selected {
        egui::Button::new(RichText::new(label).size(13.0).strong().color(p.text_on_accent))
            .fill(p.accent_cyan)
            .stroke(Stroke::new(1.5_f32, p.accent_cyan))
            .rounding(Rounding::same(7.0))
            .min_size(Vec2::new(0.0, 32.0))
    } else {
        egui::Button::new(RichText::new(label).size(13.0).color(p.text_primary))
            .fill(p.btn_inactive_bg)
            .stroke(Stroke::new(1.2_f32, p.btn_inactive_stroke))
            .rounding(Rounding::same(7.0))
            .min_size(Vec2::new(0.0, 32.0))
    };
    ui.add(btn).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn filter_chip_button(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    color: Color32,
    p: &ThemePalette,
) -> egui::Response {
    let btn = if selected {
        egui::Button::new(RichText::new(label).size(11.5).strong().color(p.text_on_accent))
            .fill(color)
            .stroke(Stroke::new(1.2_f32, color))
            .rounding(Rounding::same(12.0))
    } else {
        egui::Button::new(RichText::new(label).size(11.5).color(p.text_secondary))
            .fill(p.btn_inactive_bg)
            .stroke(Stroke::new(1.0_f32, p.btn_inactive_stroke))
            .rounding(Rounding::same(12.0))
    };
    ui.add(btn).on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl CloudStreamGui {
    fn palette(&self, ctx: &egui::Context) -> ThemePalette {
        let is_dark = match self.theme_pref {
            ThemePreference::Dark => true,
            ThemePreference::Light => false,
            ThemePreference::System => detect_system_dark_mode(ctx),
        };
        if is_dark {
            ThemePalette::dark()
        } else {
            ThemePalette::light()
        }
    }

    fn apply_theme_if_needed(&mut self, ctx: &egui::Context) -> ThemePalette {
        let pal = self.palette(ctx);
        if self.applied_dark != Some(pal.is_dark) {
            configure_theme(ctx, &pal);
            self.applied_dark = Some(pal.is_dark);
        }
        pal
    }
}

impl eframe::App for CloudStreamGui {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Poll async setup/wizard events and repaint quickly while an install/OAuth step is active
        self.poll_setup_events();
        if self.setup_ui.bg_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }

        // Refresh live state from headless daemon every 2 seconds while window is open.
        if self.last_refresh.elapsed() >= Duration::from_secs(2) {
            self.refresh_from_daemon();
        }
        ctx.request_repaint_after(Duration::from_secs(2));

        let p = self.apply_theme_if_needed(ctx);

        // Left Sidebar Navigation
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(228.0)
            .frame(
                egui::Frame::none()
                    .fill(p.bg_sidebar)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .inner_margin(egui::Margin::same(14.0)),
            )
            .show(ctx, |ui| {
                // Branded Header with Custom App Icon
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.image(egui::load::SizedTexture::new(
                        self.logo_tex.id(),
                        Vec2::splat(36.0),
                    ));
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("CloudStream")
                                .size(19.0)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.label(
                            RichText::new(format!("v{}  •  Native Engine", env!("CARGO_PKG_VERSION")))
                                .size(11.0)
                                .color(p.accent_cyan),
                        );
                    });
                });

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);

                let nav_items = [
                    (Tab::Dashboard, "Overview", false),
                    (Tab::SetupAccounts, "Setup & Accounts", self.setup_ui.remotes_dirty),
                    (Tab::Telemetry, "Temp & Throughput", false),
                    (Tab::SmartSync, "Smart Sync & Folders", self.smart_dirty || self.fixed_dirty),
                    (Tab::PerformanceThermal, "Speed & Thermal Guard", false),
                    (Tab::Settings, "Settings", self.settings_dirty),
                    (Tab::Logs, "Logs", false),
                    (Tab::About, "About & Links", false),
                ];
                for (t, label, dirty) in nav_items {
                    if draw_nav_item(ui, t, label, self.tab == t, dirty, &p) {
                        self.tab = t;
                        if t == Tab::Logs && self.log_tab != LogViewTab::Live {
                            self.reload_disk_log();
                        }
                    }
                    ui.add_space(1.5);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    // Subtle Web Links Footer
                    ui.horizontal(|ui| {
                        let gh = ui.add(
                            egui::Label::new(
                                RichText::new("GitHub ↗").size(11.0).color(p.accent_cyan),
                            )
                            .sense(Sense::click()),
                        );
                        if gh.clicked() {
                            open_path_in_shell(URL_REPO);
                        }
                        gh.on_hover_cursor(egui::CursorIcon::PointingHand);

                        ui.label(RichText::new("•").size(11.0).color(p.text_muted));

                        let docs = ui.add(
                            egui::Label::new(
                                RichText::new("Guide ↗").size(11.0).color(p.text_muted),
                            )
                            .sense(Sense::click()),
                        );
                        if docs.clicked() {
                            open_path_in_shell(URL_DOCS);
                        }
                        docs.on_hover_cursor(egui::CursorIcon::PointingHand);

                        ui.label(RichText::new("•").size(11.0).color(p.text_muted));
                        ui.label(RichText::new("Apache-2.0").size(11.0).color(p.text_muted));
                    });

                    ui.add_space(8.0);

                    // Bottom-Left Dark / Light / System Theme Toggle (compact fixed-height row)
                    egui::Frame::none()
                        .fill(p.bg_card)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(egui::Margin::same(3.0))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            ui.horizontal(|ui| {
                                let modes = [
                                    (ThemePreference::Dark, "Dark", "Always use Dark theme"),
                                    (ThemePreference::Light, "Light", "Always use Light theme"),
                                    (ThemePreference::System, "System", "Follow OS Dark/Light theme"),
                                ];
                                for (pref, lbl, tip) in modes {
                                    let active = self.theme_pref == pref;
                                    let btn = if active {
                                        egui::Button::new(
                                            RichText::new(lbl)
                                                .size(11.5)
                                                .strong()
                                                .color(p.text_on_accent),
                                        )
                                        .fill(p.accent_cyan)
                                        .stroke(Stroke::NONE)
                                        .rounding(Rounding::same(6.0))
                                        .min_size(Vec2::new(62.0, 24.0))
                                    } else {
                                        egui::Button::new(
                                            RichText::new(lbl).size(11.5).color(p.text_muted),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .rounding(Rounding::same(6.0))
                                        .min_size(Vec2::new(62.0, 24.0))
                                    };
                                    if ui
                                        .add(btn)
                                        .on_hover_text(tip)
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        if self.theme_pref != pref {
                                            self.theme_pref = pref;
                                            self.applied_dark = None;
                                            self.dispatch(UiAction::SetTheme(pref), false);
                                        }
                                    }
                                }
                            });
                        });

                    ui.add_space(8.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Minimize to Tray")
                                    .size(12.5)
                                    .color(p.text_secondary),
                            )
                            .min_size(Vec2::new(198.0, 29.0)),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    ui.add_space(8.0);

                    {
                        let st = &self.snap.state;
                        let (temp_str, col) = match &st.latest_thermal {
                            Some(r) => {
                                let c = match st.thermal_override {
                                    ThermalOverrideState::Cool => p.accent_emerald,
                                    ThermalOverrideState::SoftThrottle => p.accent_amber,
                                    ThermalOverrideState::ThermalPause => p.accent_coral,
                                };
                                (format!("SSD: {}", r.compact_label()), c)
                            }
                            None => ("SSD Temp: N/A".into(), p.text_muted),
                        };
                        pill(ui, &temp_str, col, p.is_dark);
                        ui.add_space(5.0);

                        if !self.daemon_connected {
                            pill(ui, "Daemon Offline", p.accent_coral, p.is_dark);
                        } else if let Some(paused_lbl) = st.pause_status_text() {
                            pill(ui, &paused_lbl, p.accent_amber, p.is_dark);
                        } else if st.is_syncing {
                            pill(ui, "Syncing...", p.accent_cyan, p.is_dark);
                        } else {
                            let mode_lbl = match st.sync_mode {
                                SyncMode::Smart => "Smart Sync Active",
                                SyncMode::Scheduled => "Scheduled Active",
                            };
                            pill(ui, mode_lbl, p.accent_emerald, p.is_dark);
                        }
                    }
                });
            });

        // Main Content Canvas
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(p.bg_canvas).inner_margin(egui::Margin::same(20.0)))
            .show(ctx, |ui| {
                if let Some((kind, msg)) = self.toast_msg.clone() {
                    let accent = match kind {
                        ToastKind::Error => p.accent_coral,
                        ToastKind::Warning => p.accent_amber,
                        ToastKind::Success => p.accent_emerald,
                        ToastKind::Info => p.accent_cyan,
                    };
                    let bg = Color32::from_rgba_unmultiplied(
                        accent.r(),
                        accent.g(),
                        accent.b(),
                        if p.is_dark { 28 } else { 24 },
                    );
                    egui::Frame::none()
                        .fill(bg)
                        .stroke(Stroke::new(1.2_f32, accent))
                        .rounding(Rounding::same(7.0))
                        .inner_margin(egui::Margin::symmetric(12.0, 7.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(egui::Label::new(RichText::new(msg).color(accent).size(12.5).strong()).wrap());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("×").clicked() {
                                        self.toast_msg = None;
                                    }
                                });
                            });
                        });
                    ui.add_space(10.0);
                }

                egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                    Tab::Dashboard => self.render_dashboard(ui, &p),
                    Tab::SetupAccounts => self.render_setup_accounts(ui, &p),
                    Tab::Telemetry => self.render_telemetry(ui, &p),
                    Tab::SmartSync => self.render_smart_sync(ui, &p),
                    Tab::PerformanceThermal => self.render_perf_thermal(ui, &p),
                    Tab::Settings => self.render_settings(ui, &p),
                    Tab::Logs => self.render_logs(ui, &p),
                    Tab::About => self.render_about(ui, &p),
                });
            });
    }
}

impl CloudStreamGui {
    fn refresh_from_daemon(&mut self) {
        self.last_refresh = Instant::now();
        match self.ipc.fetch_snapshot() {
            Ok(s) => {
                if !self.smart_dirty {
                    self.smart_draft = s.config.smart_sync.clone();
                }
                if !self.fixed_dirty {
                    self.fixed_tiers_draft = s.config.bisync.tiers.clone();
                }
                if !self.settings_dirty {
                    self.settings_draft = s.config.clone();
                }
                if !self.setup_ui.remotes_dirty && !self.setup_ui.demo_mode {
                    self.setup_ui.remotes_draft = s.config.remotes.clone();
                }
                self.snap = s;
                self.daemon_connected = true;
            }
            Err(_) => {
                self.daemon_connected = false;
            }
        }
    }

    fn set_toast(&mut self, kind: ToastKind, msg: impl Into<String>) {
        self.toast_msg = Some((kind, msg.into()));
    }

    fn reload_disk_log(&mut self) {
        let path = match self.log_tab {
            LogViewTab::Live => return,
            LogViewTab::Bisync => self.logs_dir.join("bisync.log"),
            LogViewTab::Rcd => self.logs_dir.join("rcd.log"),
            LogViewTab::Mount => {
                // Concatenate latest lines of all per-remote mount_*.log files (plus legacy mount.log if present)
                let mut combined = String::new();
                if let Ok(entries) = std::fs::read_dir(&self.logs_dir) {
                    let mut paths: Vec<PathBuf> = entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.file_name()
                                .and_then(|n| n.to_str())
                                .map(|n| n.starts_with("mount") && n.ends_with(".log"))
                                .unwrap_or(false)
                        })
                        .collect();
                    paths.sort();
                    for mp in paths {
                        let fname = mp.file_name().and_then(|n| n.to_str()).unwrap_or("mount.log");
                        combined.push_str(&format!("=== {} ===\n{}\n\n", fname, read_tail_lines(&mp, 120)));
                    }
                }
                self.disk_log_file_label = format!("{}\\mount*.log", self.logs_dir.display());
                self.disk_log_content = if combined.trim().is_empty() {
                    "(No mount logs recorded yet)".into()
                } else {
                    combined
                };
                return;
            }
        };
        self.disk_log_file_label = path.display().to_string();
        self.disk_log_content = read_tail_lines(&path, 250);
    }

    #[allow(dead_code)]
    fn trigger_thermal_helper_install(&mut self) {
        let cfg_p = self.cfg_path.clone();
        let (tx, rx) = channel();
        self.setup_ui.bg_rx = Some(rx);
        self.setup_ui.bg_busy_label = Some("Approve UAC prompt to enable SSD Sensor Helper...".into());
        std::thread::spawn(move || {
            let res = setup::trigger_elevated_thermal_helper_install(&cfg_p)
                .map_err(|e| e.to_string());
            let _ = tx.send(SetupBgEvent::ThermalHelperInstalled(res));
        });
    }

    fn dispatch(&mut self, action: UiAction, show_toast: bool) {
        match self.ipc.send_action(&action) {
            Ok(resp) => {
                if !resp.ok {
                    self.set_toast(ToastKind::Error, resp.message);
                } else if show_toast {
                    self.set_toast(ToastKind::Success, resp.message);
                }
                self.refresh_from_daemon();
            }
            Err(e) => {
                self.daemon_connected = false;
                self.set_toast(ToastKind::Error, format!("Background daemon unreachable: {}", e));
            }
        }
    }

    fn render_dashboard(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        ui.label(RichText::new("Overview").size(22.0).strong().color(p.text_primary));
        ui.label(
            RichText::new("Lightweight cloud streaming, adaptive offline sync, and real-time SSD thermal protection.")
                .size(12.5)
                .color(p.text_muted),
        );
        ui.add_space(14.0);

        let st = self.snap.state.clone();
        let cfg = self.snap.config.clone();

        // Friendly first-run callout banner when rclone or accounts are not set up yet
        if !self.setup_ui.demo_mode
            && !self.setup_ui.discovery_in_flight
            && (!self.setup_ui.prereq.rclone_installed || self.setup_ui.detected_remotes.is_empty())
        {
            egui::Frame::none()
                .fill(p.bg_toast)
                .stroke(Stroke::new(1.2_f32, p.accent_cyan))
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("Finish Quick Setup to Connect Your Cloud")
                                    .size(14.5)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            let msg = if !self.setup_ui.prereq.rclone_installed {
                                "Step 1: Install rclone with one click, then connect OneDrive, Google Drive, Dropbox, or any cloud account."
                            } else {
                                "Step 2: Connect your first cloud account (browser sign-in — no terminal needed)."
                            };
                            ui.label(RichText::new(msg).size(12.0).color(p.text_muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if cta_button(ui, "Complete Setup >", p.accent_cyan, true, p).clicked() {
                                self.tab = Tab::SetupAccounts;
                            }
                        });
                    });
                });
            ui.add_space(12.0);
        }

        // Top Row: SSD Thermal Health + Sync Controls
        ui.columns(2, |cols| {
            // Card 1: SSD Thermal & Health
            card_frame(p).show(&mut cols[0], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("SSD Thermal & Health").size(15.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let col = match st.thermal_override {
                            ThermalOverrideState::Cool => p.accent_emerald,
                            ThermalOverrideState::SoftThrottle => p.accent_amber,
                            ThermalOverrideState::ThermalPause => p.accent_coral,
                        };
                        pill(ui, st.thermal_override.label(), col, p.is_dark);
                    });
                });
                ui.add_space(10.0);

                if let Some(ref r) = st.latest_thermal {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Peak / Controller").size(11.5).color(p.text_muted));
                            let tcol = if r.peak_temp_c >= 72 {
                                p.accent_coral
                            } else if r.peak_temp_c >= 65 {
                                p.accent_amber
                            } else {
                                p.accent_emerald
                            };
                            ui.label(RichText::new(format!("{}°C", r.peak_temp_c)).size(28.0).strong().color(tcol));
                        });
                        ui.add_space(24.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Composite / NAND").size(11.5).color(p.text_muted));
                            ui.label(RichText::new(format!("{}°C", r.composite_temp_c)).size(28.0).strong().color(p.accent_cyan));
                        });
                        ui.add_space(24.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Live Disk I/O").size(11.5).color(p.text_muted));
                            ui.label(
                                RichText::new(format!(
                                    "R {:.1}  /  W {:.1} MB/s",
                                    st.live_read_mb_s, st.live_write_mb_s
                                ))
                                .size(13.5)
                                .strong()
                                .color(p.text_primary),
                            );
                            if let (Some(sp), Some(w)) = (r.available_spare_pct, r.percentage_used) {
                                ui.label(
                                    RichText::new(format!("Spare {}%  •  Wear {}%", sp, w))
                                        .size(11.5)
                                        .color(p.text_muted),
                                );
                            }
                        });
                    });
                    ui.add_space(8.0);
                    let max_t = r.warning_threshold_c.unwrap_or(80) as f32;
                    let frac = ((r.peak_temp_c as f32) / max_t).clamp(0.0, 1.0);
                    let bar_col = if frac > 0.85 {
                        p.accent_coral
                    } else if frac > 0.72 {
                        p.accent_amber
                    } else {
                        p.accent_emerald
                    };
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .fill(bar_col)
                            .text(format!("{}°C / {}°C factory warning limit", r.peak_temp_c, max_t as i32)),
                    );
                    if r.drive_model.is_some() || r.drive_bus.is_some() {
                        ui.add_space(4.0);
                        let drive_lbl = match (&r.drive_model, &r.drive_bus) {
                            (Some(m), Some(b)) => format!("{} ({})", m, b),
                            (Some(m), None) => m.clone(),
                            (None, Some(b)) => b.clone(),
                            (None, None) => String::new(),
                        };
                        ui.label(
                            RichText::new(format!("Drive: {}  •  Source: {}", drive_lbl, r.source))
                                .size(11.0)
                                .color(p.text_muted),
                        );
                    }
                } else {
                    ui.label(
                        RichText::new("Live SSD temperatures & wear metrics require the optional one-click sensor helper.")
                            .size(12.5)
                            .color(p.text_muted),
                    );
                    #[cfg(windows)]
                    {
                        ui.add_space(8.0);
                        let is_busy = self.setup_ui.bg_rx.is_some();
                        if ui
                            .add_enabled(
                                !is_busy,
                                egui::Button::new(
                                    RichText::new("Enable SSD Sensor Helper (1-Click)")
                                        .size(12.0)
                                        .strong()
                                        .color(p.text_on_accent),
                                )
                                .fill(p.accent_cyan),
                            )
                            .clicked()
                        {
                            self.trigger_thermal_helper_install();
                        }
                    }
                }
            });

            // Card 2: Quick Sync Controls
            card_frame(p).show(&mut cols[1], |ui| {
                ui.label(RichText::new("Sync Controls").size(15.0).strong());
                if st.is_syncing {
                    let active_lbl = st
                        .active_sync_folder
                        .as_deref()
                        .unwrap_or("offline folder");
                    ui.label(
                        RichText::new(format!("Syncing now: {}", active_lbl))
                            .size(12.0)
                            .strong()
                            .color(p.accent_cyan),
                    );
                }
                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Sync All Now").strong().color(p.text_on_accent),
                            )
                            .fill(p.accent_cyan)
                            .min_size(Vec2::new(112.0, 32.0)),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.dispatch(UiAction::SyncAllNow, true);
                    }
                    if ui
                        .add(egui::Button::new("Sync Tier 0 (Hot)").min_size(Vec2::new(118.0, 32.0)))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.dispatch(UiAction::SyncTier0Now, true);
                    }
                });

                ui.add_space(10.0);
                ui.label(RichText::new("Pause Sync (OneDrive-style)").size(12.0).color(p.text_muted));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("2h").clicked() {
                        self.dispatch(UiAction::PauseHours(2), false);
                    }
                    if ui.button("8h").clicked() {
                        self.dispatch(UiAction::PauseHours(8), false);
                    }
                    if ui.button("24h").clicked() {
                        self.dispatch(UiAction::PauseHours(24), false);
                    }
                    if ui.button("Indefinite").clicked() {
                        self.dispatch(UiAction::PauseIndefinitely, false);
                    }
                    if st.pause_status_text().is_some() {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Resume").strong().color(p.text_on_accent))
                                    .fill(p.accent_emerald),
                            )
                            .clicked()
                        {
                            self.dispatch(UiAction::Resume, false);
                        }
                    }
                });

                ui.add_space(8.0);
                let eff_txt = match st.effective_speed() {
                    Some((bw, tr)) => format!(
                        "Effective Speed: {} ({} transfers)  •  Mode: {:?}",
                        if bw == "0" { "Uncapped" } else { bw },
                        tr,
                        st.sync_mode
                    ),
                    None => "Effective Speed: PAUSED by Thermal Guard".into(),
                };
                ui.label(RichText::new(eff_txt).size(12.0).color(p.text_muted));
            });
        });

        ui.add_space(14.0);

        // Redesigned Engine Status & Quick Access Card:
        // - rclone rcd engine status lives cleanly in the card header
        // - Quiet status dots above, prominent colored CTA buttons below!
        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Cloud Engines & Quick Access").size(15.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if cfg.remotes.len() > 1 {
                        if ui.small_button("Manage Accounts ↗").clicked() {
                            self.tab = Tab::SetupAccounts;
                        }
                        ui.add_space(10.0);
                    }
                    let rcd_col = if st.rcd_online { p.accent_emerald } else { p.accent_coral };
                    let rcd_txt = if st.rcd_online { "Online" } else { "Offline" };
                    let resp = ui
                        .horizontal(|ui| {
                            ui.label(RichText::new(rcd_txt).size(11.5).strong().color(rcd_col));
                            ui.label(RichText::new("rclone rcd:").size(11.5).color(p.text_muted));
                            let (rect, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                            ui.painter().circle_filled(rect.center(), 3.8, rcd_col);
                        })
                        .response;
                    resp.on_hover_text(format!(
                        "Local unmodified rclone Remote Control Daemon (127.0.0.1:{}) powering cloud streaming & Smart Sync.",
                        cfg.rclone.rcd_port
                    ));
                });
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(10.0);

            let engine = winfsp::mount_engine_name();
            if cfg.remotes.len() <= 1 {
                ui.columns(3, |cols| {
                    cols[0].vertical(|ui| {
                        let (dot_col, state_lbl) = if st.winfsp_mounted {
                            (p.accent_emerald, "Online")
                        } else if cfg.winfsp.enabled {
                            (p.accent_amber, "Standby")
                        } else {
                            (p.text_muted, "Disabled")
                        };
                        status_dot_label(ui, dot_col, &format!("{} Drive", engine), state_lbl, p);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "{}  ·  Cache cap {}",
                                cfg.winfsp.drive_letter, cfg.winfsp.vfs_cache_max_size
                            ))
                            .size(12.0)
                            .color(p.text_muted),
                        )
                        .on_hover_text("On-demand virtual drive backed by rclone VFS cache. Change cache cap anytime in Settings.");
                        ui.add_space(10.0);
                        let open_lbl = format!("Open {} Drive", cfg.winfsp.drive_letter);
                        if cta_button(ui, &open_lbl, p.accent_cyan, st.winfsp_mounted, p).clicked() {
                            open_path_in_shell(&format_mount_open_path(&cfg.winfsp.drive_letter));
                        }
                    });

                    cols[1].vertical(|ui| {
                        if cfg!(windows) {
                            let (dot_col, state_lbl) = if st.cfapi_connected {
                                (p.accent_emerald, "Online")
                            } else if cfg.cfapi.enabled {
                                (p.accent_amber, "Standby")
                            } else {
                                (p.text_muted, "Disabled")
                            };
                            status_dot_label(ui, dot_col, "CFAPI Sync Root", state_lbl, p);
                            ui.add_space(4.0);
                            ui.label(RichText::new(&cfg.cfapi.sync_root_path).size(11.5).color(p.text_muted))
                                .on_hover_text("Optional native Windows Explorer placeholder folder with per-file Pin / Unpin.");
                            ui.add_space(10.0);
                            if cta_button(ui, "Open CFAPI Folder", p.accent_cyan, st.cfapi_connected, p).clicked() {
                                open_path_in_shell(&cfg.cfapi.sync_root_path);
                            }
                        } else {
                            status_dot_label(ui, p.accent_cyan, "Native OS Mount", "Active", p);
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("On-demand streaming runs directly via native FUSE/NFS mount.")
                                    .size(11.5)
                                    .color(p.text_muted),
                            );
                        }
                    });

                    cols[2].vertical(|ui| {
                        let (dot_col, state_lbl) = if !cfg.bisync.enabled {
                            (p.text_muted, "Disabled")
                        } else if st.pause_status_text().is_some() {
                            (p.accent_amber, "Paused")
                        } else if st.rcd_online {
                            (p.accent_emerald, "Active")
                        } else {
                            (p.accent_amber, "Standby")
                        };
                        status_dot_label(ui, dot_col, "Offline Sync", state_lbl, p);
                        ui.add_space(4.0);
                        ui.label(RichText::new(&cfg.bisync.offline_root).size(11.5).color(p.text_muted))
                            .on_hover_text("Always-available local mirror synced bidirectionally via Smart Sync / Scheduled Sync tiers.");
                        ui.add_space(10.0);
                        if cta_button(ui, "Open Offline Folder", p.accent_emerald, cfg.bisync.enabled, p).clicked() {
                            open_path_in_shell(&cfg.bisync.offline_root);
                        }
                    });
                });
            } else {
                // Multi-remote clean 2-column grid showing every account's live Drive, CFAPI & Offline quick openers
                for pair in cfg.remotes.chunks(2) {
                    ui.columns(2, |cols| {
                        for (c_idx, rem) in pair.iter().enumerate() {
                            let is_mounted = st
                                .active_mounts
                                .iter()
                                .any(|(n, _)| n.eq_ignore_ascii_case(&rem.name));
                            let is_cfapi = st
                                .active_cfapi_roots
                                .iter()
                                .any(|(n, _)| n.eq_ignore_ascii_case(&rem.name));
                            egui::Frame::none()
                                .fill(p.bg_chart)
                                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::same(11.0))
                                .show(&mut cols[c_idx], |ui| {
                                    ui.horizontal(|ui| {
                                        let disp_lbl = rem.display_label();
                                        ui.label(RichText::new(&disp_lbl).size(14.0).strong().color(p.text_primary));
                                        if !disp_lbl.eq_ignore_ascii_case(&rem.name) {
                                            ui.label(RichText::new(format!("({})", rem.name)).size(11.0).color(p.text_muted));
                                        }
                                        if rem.mount_enabled {
                                            let has_err = st.mount_errors.contains_key(&rem.name);
                                            let col = if is_mounted {
                                                p.accent_emerald
                                            } else if has_err {
                                                p.accent_coral
                                            } else {
                                                p.accent_amber
                                            };
                                            let badge = if is_mounted {
                                                format!("{} {} (Online)", engine, rem.mount_target)
                                            } else if has_err {
                                                format!("{} Error", rem.mount_target)
                                            } else {
                                                format!("{} Standby", rem.mount_target)
                                            };
                                            pill(ui, &badge, col, p.is_dark);
                                        }
                                    });
                                    if let Some(merr) = st.mount_errors.get(&rem.name) {
                                        ui.add_space(4.0);
                                        if ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new(format!("{} — Fix in Setup >", merr))
                                                        .size(11.0)
                                                        .color(p.accent_coral),
                                                )
                                                .wrap()
                                                .sense(Sense::click()),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            self.tab = Tab::SetupAccounts;
                                        }
                                    }
                                    ui.add_space(6.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if rem.mount_enabled && !rem.mount_target.trim().is_empty() {
                                            let btn = if is_mounted {
                                                egui::Button::new(
                                                    RichText::new(format!("Open {}", rem.mount_target))
                                                        .size(12.0)
                                                        .strong()
                                                        .color(p.text_on_accent),
                                                )
                                                .fill(p.accent_cyan)
                                            } else {
                                                egui::Button::new(
                                                    RichText::new(format!("{} Offline", rem.mount_target))
                                                        .size(12.0)
                                                        .color(p.text_muted),
                                                )
                                            };
                                            if ui
                                                .add_enabled(is_mounted, btn)
                                                .on_disabled_hover_text("Drive is not currently mounted — check Setup & Accounts.")
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                open_path_in_shell(&format_mount_open_path(&rem.mount_target));
                                            }
                                        }
                                        if cfg!(windows) && rem.cfapi_enabled && !rem.cfapi_sync_root.trim().is_empty() {
                                            let lbl = if is_cfapi { "CFAPI Folder" } else { "CFAPI (Standby)" };
                                            if ui.button(lbl).on_hover_text(&rem.cfapi_sync_root).clicked() {
                                                open_path_in_shell(&rem.cfapi_sync_root);
                                            }
                                        }
                                        if rem.sync_enabled && !rem.offline_root.trim().is_empty() {
                                            if ui.button("Offline Folder").on_hover_text(&rem.offline_root).clicked() {
                                                open_path_in_shell(&rem.offline_root);
                                            }
                                        }
                                    });
                                });
                        }
                    });
                    ui.add_space(6.0);
                }
            }
        });
    }

    fn pick_unique_nickname(&self, base: &str) -> String {
        let mut cand = sanitize_segment(base);
        if cand.is_empty() {
            cand = "remote".into();
        }
        let mut n = 2;
        let orig = cand.clone();
        while self
            .setup_ui
            .detected_remotes
            .iter()
            .any(|r| r.name.eq_ignore_ascii_case(&cand))
        {
            cand = format!("{}_{}", orig, n);
            n += 1;
        }
        cand
    }

    fn seed_add_form_defaults(&mut self, rclone_type: &str) {
        self.setup_ui.add_form_values.clear();
        for spec in setup::login_fields_for_provider(rclone_type, &self.setup_ui.all_providers) {
            if !spec.default_val.is_empty() {
                self.setup_ui.add_form_values.insert(spec.key, spec.default_val);
            }
        }
    }

    fn rollback_new_stub_if_needed(&mut self, preserve_if_token_saved: bool) -> bool {
        if self.setup_ui.wizard_created_new_stub && !self.setup_ui.wizard_remote_name.trim().is_empty() {
            let bin = self.setup_ui.prereq.rclone_path.clone();
            let conf = self.snap.config.rclone.config_path.clone();
            let rem = self.setup_ui.wizard_remote_name.clone();
            if preserve_if_token_saved && setup::remote_has_oauth_token(&bin, &conf, &rem) {
                self.setup_ui.wizard_created_new_stub = false;
                return true;
            }
            let _ = setup::delete_remote(&bin, &conf, &rem);
            self.setup_ui.wizard_created_new_stub = false;
        }
        false
    }

    fn poll_setup_events(&mut self) {
        let mut events = Vec::new();
        if let Some(ref rx) = self.setup_ui.bg_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                SetupBgEvent::Progress(msg) => {
                    self.setup_ui.bg_busy_label = Some(msg);
                }
                SetupBgEvent::DiscoveryDone {
                    prereq,
                    remotes,
                    startup_enabled,
                } => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.discovery_in_flight = false;
                    self.setup_ui.bg_busy_label = None;
                    self.rclone_version = prereq.rclone_version.clone();
                    self.startup_enabled = startup_enabled;
                    let apply_autodetect = self.setup_ui.pending_autodetect_apply;
                    self.setup_ui.pending_autodetect_apply = false;
                    let detected_path = prereq.rclone_path.clone();
                    let detected_ok = prereq.rclone_installed;
                    self.setup_ui.prereq = prereq;
                    self.setup_ui.detected_remotes = remotes;
                    if apply_autodetect && detected_ok {
                        self.dispatch(
                            UiAction::SetRcloneBinaryAndReload {
                                binary_path: detected_path,
                                config_path: None,
                            },
                            true,
                        );
                    }
                    let added_new_auth = self.reconcile_remotes_draft();
                    if added_new_auth && !self.setup_ui.remotes_dirty {
                        let draft = self.setup_ui.remotes_draft.clone();
                        self.dispatch(UiAction::SaveRemotesAndReload { remotes: draft }, false);
                    }
                    // Keep Step 3 default nickname collision-free
                    if !self.setup_ui.add_name_user_edited {
                        let cur_name = self.setup_ui.add_remote_name.clone();
                        if self
                            .setup_ui
                            .detected_remotes
                            .iter()
                            .any(|r| r.name.eq_ignore_ascii_case(cur_name.trim()))
                        {
                            let sugg = setup::suggested_account_name(&self.setup_ui.add_provider_type, None);
                            self.setup_ui.add_remote_name = self.pick_unique_nickname(&sugg);
                        }
                    }
                    // Keep Step 3 default form values seeded
                    if self.setup_ui.add_form_values.is_empty() {
                        let ptype = self.setup_ui.add_provider_type.clone();
                        self.seed_add_form_defaults(&ptype);
                    }
                }
                SetupBgEvent::RcloneInstalled(res) => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match res {
                        Ok(setup::UpdateOutcome::AlreadyUpToDate { installed_ver, .. }) => {
                            self.setup_ui.confirm_reinstall_rclone = Some(installed_ver.clone());
                            self.set_toast(
                                ToastKind::Info,
                                format!(
                                    "rclone {} is already the latest version. Confirm below only if you want to reinstall.",
                                    installed_ver
                                ),
                            );
                        }
                        Ok(setup::UpdateOutcome::Updated((path, ver))) => {
                            self.setup_ui.confirm_reinstall_rclone = None;
                            let p_str = path.to_string_lossy().into_owned();
                            self.rclone_version = ver.clone();
                            self.setup_ui.prereq.rclone_installed = true;
                            self.setup_ui.prereq.rclone_path = p_str.clone();
                            self.setup_ui.prereq.rclone_version = ver.clone();
                            self.set_toast(ToastKind::Success, format!("Installed {} cleanly (no admin needed)!", ver));
                            self.dispatch(
                                UiAction::SetRcloneBinaryAndReload {
                                    binary_path: p_str,
                                    config_path: None,
                                },
                                false,
                            );
                            self.refresh_setup_discovery();
                        }
                        Err(e) => {
                            self.set_toast(ToastKind::Error, format!("rclone install failed: {}", e));
                        }
                    }
                }
                SetupBgEvent::MountDriverInstalled(res) => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match res {
                        Ok(setup::UpdateOutcome::AlreadyUpToDate { installed_ver, .. }) => {
                            self.setup_ui.confirm_reinstall_driver = Some(installed_ver.clone());
                            self.set_toast(
                                ToastKind::Info,
                                format!(
                                    "{} {} is already on the latest version. Confirm below only if you want to reinstall.",
                                    self.setup_ui.prereq.mount_engine_name, installed_ver
                                ),
                            );
                        }
                        Ok(setup::UpdateOutcome::Updated(msg)) => {
                            self.setup_ui.confirm_reinstall_driver = None;
                            self.setup_ui.prereq.mount_driver_installed = winfsp::is_winfsp_installed();
                            self.setup_ui.prereq.mount_driver_version =
                                winfsp::detect_mount_driver_version().unwrap_or_default();
                            self.set_toast(ToastKind::Success, msg);
                            self.dispatch(UiAction::ReloadEngines, false);
                            self.refresh_setup_discovery();
                        }
                        Err(e) => {
                            self.set_toast(ToastKind::Error, format!("Mount driver install failed: {}", e));
                        }
                    }
                }
                SetupBgEvent::ThermalHelperInstalled(res) => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    self.setup_ui.confirm_reinstall_helper = None;
                    match res {
                        Ok(msg) => {
                            self.setup_ui.prereq.thermal_helper_active = setup::check_thermal_helper_active();
                            self.setup_ui.prereq.thermal_helper_version =
                                setup::probe_installed_thermal_helper_version()
                                    .unwrap_or_else(|| format!("v{}", env!("CARGO_PKG_VERSION")));
                            self.set_toast(ToastKind::Success, msg);
                        }
                        Err(e) => {
                            self.set_toast(ToastKind::Warning, format!("Thermal helper note: {}", e));
                        }
                    }
                }
                SetupBgEvent::AppUpdateChecked(res) => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match res {
                        Ok((ver, url, up_to_date)) => {
                            self.setup_ui.app_update_status = Some((up_to_date, ver.clone(), url));
                            if up_to_date {
                                self.set_toast(
                                    ToastKind::Success,
                                    format!("CloudStream {} is already the latest version.", ver),
                                );
                            } else {
                                self.set_toast(
                                    ToastKind::Info,
                                    format!("Update available: CloudStream {} is ready to download.", ver),
                                );
                            }
                        }
                        Err(e) => {
                            self.set_toast(ToastKind::Error, format!("Could not check updates: {}", e));
                        }
                    }
                }
                SetupBgEvent::TestRemoteDone { name, result } => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match result {
                        Ok(msg) => {
                            self.setup_ui.remote_test_status.insert(name, (true, msg));
                        }
                        Err(e) => {
                            self.setup_ui.remote_test_status.insert(name, (false, e));
                        }
                    }
                }
                SetupBgEvent::ProvidersLoaded(res) => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match res {
                        Ok(list) => {
                            self.setup_ui.all_providers = list;
                        }
                        Err(e) => {
                            self.set_toast(ToastKind::Error, format!("Could not load provider catalog: {}", e));
                        }
                    }
                }
                SetupBgEvent::EditOptionsLoaded { name, result } => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match result {
                        Ok(kvs) => {
                            let prof = self
                                .setup_ui
                                .remotes_draft
                                .iter()
                                .find(|r| r.name.eq_ignore_ascii_case(&name));
                            self.setup_ui.edit_profile_vol = prof.map(|r| r.volume_name.clone()).unwrap_or_default();
                            self.setup_ui.edit_profile_offline = prof.map(|r| r.offline_root.clone()).unwrap_or_default();
                            self.setup_ui.edit_profile_cfapi = prof.map(|r| r.cfapi_sync_root.clone()).unwrap_or_default();
                            self.setup_ui.edit_show_advanced = false;
                            self.setup_ui.updating_login_remote = None;
                            self.setup_ui.editing_remote = Some(name);
                            self.setup_ui.edit_kv_draft = kvs;
                        }
                        Err(e) => {
                            self.set_toast(ToastKind::Error, format!("Failed reading remote options: {}", e));
                        }
                    }
                }
                SetupBgEvent::EditOptionsSaved { name, result } => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match result {
                        Ok(()) => {
                            if let Some(prof) = self
                                .setup_ui
                                .remotes_draft
                                .iter_mut()
                                .find(|r| r.name.eq_ignore_ascii_case(&name))
                            {
                                if !self.setup_ui.edit_profile_vol.trim().is_empty() {
                                    prof.volume_name = self.setup_ui.edit_profile_vol.trim().to_string();
                                }
                                if !self.setup_ui.edit_profile_offline.trim().is_empty() {
                                    prof.offline_root = self.setup_ui.edit_profile_offline.trim().to_string();
                                }
                                if !self.setup_ui.edit_profile_cfapi.trim().is_empty() {
                                    prof.cfapi_sync_root = self.setup_ui.edit_profile_cfapi.trim().to_string();
                                }
                            }
                            self.setup_ui.editing_remote = None;
                            self.setup_ui.edit_show_advanced = false;
                            self.setup_ui.remotes_dirty = false;
                            let draft = self.setup_ui.remotes_draft.clone();
                            self.dispatch(UiAction::SaveRemotesAndReload { remotes: draft }, false);
                            self.set_toast(ToastKind::Success, format!("Updated '{}' settings & reloading engines!", name));
                        }
                        Err(e) => {
                            self.set_toast(ToastKind::Error, format!("Failed updating '{}': {}", name, e));
                        }
                    }
                }
                SetupBgEvent::UpdateLoginDone { name, result } => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match result {
                        Ok(summary) => {
                            self.setup_ui.updating_login_remote = None;
                            self.setup_ui.updating_login_values.clear();
                            self.setup_ui.remote_test_status.insert(name.clone(), (true, summary));
                            self.dispatch(UiAction::ReloadEngines, false);
                            self.set_toast(ToastKind::Success, format!("Updated login for '{}' and verified connection!", name));
                        }
                        Err(e) => {
                            self.setup_ui.remote_test_status.insert(name.clone(), (false, e.clone()));
                            self.set_toast(ToastKind::Error, format!("Login verification failed for '{}': {}", name, e));
                        }
                    }
                }
                SetupBgEvent::DeleteRemoteDone { name, result } => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match result {
                        Ok(()) => {
                            self.setup_ui.detected_remotes.retain(|d| !d.name.eq_ignore_ascii_case(&name));
                            self.setup_ui.remotes_draft.retain(|r| !r.name.eq_ignore_ascii_case(&name));
                            self.setup_ui.remote_test_status.remove(&name);
                            self.setup_ui.confirm_delete_remote = None;
                            if self.setup_ui.editing_remote.as_deref().map(|e| e.eq_ignore_ascii_case(&name)).unwrap_or(false) {
                                self.setup_ui.editing_remote = None;
                            }
                            if self.setup_ui.updating_login_remote.as_ref().map(|(e, _)| e.eq_ignore_ascii_case(&name)).unwrap_or(false) {
                                self.setup_ui.updating_login_remote = None;
                            }
                            self.setup_ui.remotes_dirty = false;
                            self.dispatch(UiAction::RemoveRemoteCleanup { name: name.clone() }, false);
                            self.refresh_setup_discovery();
                            self.set_toast(
                                ToastKind::Success,
                                format!("Removed account '{}' completely (cloud files untouched).", name),
                            );
                        }
                        Err(e) => {
                            self.set_toast(ToastKind::Error, format!("Failed removing '{}': {}", name, e));
                        }
                    }
                }
                SetupBgEvent::WizardStep(res) => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    match res {
                        Ok(prompt) => {
                            if prompt.state.trim().is_empty() {
                                // Verify authentication BEFORE saving/mounting!
                                let bin = self.setup_ui.prereq.rclone_path.clone();
                                let conf = self.snap.config.rclone.config_path.clone();
                                let rem_name = self.setup_ui.wizard_remote_name.clone();
                                let ptype = self.setup_ui.wizard_provider_type.clone();
                                let is_reconnect = self.setup_ui.wizard_is_reconnect;
                                self.setup_ui.wizard_prompt = None;
                                let (tx, rx) = channel();
                                self.setup_ui.bg_rx = Some(rx);
                                self.setup_ui.bg_busy_label = Some(format!("Verifying login for '{}'...", rem_name));
                                std::thread::spawn(move || {
                                    let res = setup::test_remote_quota(&bin, &conf, &rem_name)
                                        .map_err(|e| e.to_string());
                                    let detected_handle = if res.is_ok() && !is_reconnect {
                                        setup::detect_account_handle(&bin, &conf, &rem_name, &ptype)
                                    } else {
                                        None
                                    };
                                    let _ = tx.send(SetupBgEvent::WizardAuthVerified {
                                        name: rem_name,
                                        detected_handle,
                                        result: res,
                                    });
                                });
                            } else {
                                let default_ans = prompt
                                    .option
                                    .as_ref()
                                    .map(|o| o.default_as_string())
                                    .unwrap_or_default();
                                self.setup_ui.wizard_answer = default_ans;
                                self.setup_ui.wizard_prompt = Some(prompt);
                            }
                        }
                        Err(e) => {
                            self.rollback_new_stub_if_needed(false);
                            self.setup_ui.wizard_active = false;
                            self.setup_ui.wizard_prompt = None;
                            self.set_toast(ToastKind::Error, format!("Account setup failed (rolled back): {}", e));
                        }
                    }
                }
                SetupBgEvent::WizardAuthVerified {
                    name,
                    detected_handle,
                    result,
                } => {
                    self.setup_ui.bg_rx = None;
                    self.setup_ui.bg_busy_label = None;
                    let was_reconnect = self.setup_ui.wizard_is_reconnect;
                    let ptype = self.setup_ui.wizard_provider_type.clone();
                    let user_edited = self.setup_ui.add_name_user_edited;
                    match result {
                        Ok(summary) => {
                            self.setup_ui.wizard_active = false;
                            self.setup_ui.wizard_created_new_stub = false;
                            self.setup_ui.wizard_prompt = None;
                            self.setup_ui.wizard_answer.clear();
                            self.setup_ui.add_form_values.clear();
                            self.setup_ui.add_name_user_edited = false;
                            self.setup_ui.remote_test_status.insert(name.clone(), (true, summary.clone()));
                            let suggested_vol = if !was_reconnect && !user_edited && detected_handle.is_some() {
                                setup::suggested_account_name(&ptype, detected_handle.as_deref())
                            } else {
                                setup::format_default_volume_name(&name, &ptype, None)
                            };
                            let display_name = suggested_vol.clone();
                            self.ensure_remote_profile_exists(&name, &ptype, Some(suggested_vol));
                            let draft = self.setup_ui.remotes_draft.clone();
                            self.setup_ui.remotes_dirty = false;
                            self.dispatch(UiAction::SaveRemotesAndReload { remotes: draft }, false);
                            self.refresh_setup_discovery();
                            self.set_toast(
                                ToastKind::Success,
                                if was_reconnect {
                                    format!("Reconnected '{}' — {}", display_name, summary)
                                } else {
                                    format!("Connected '{}' — {}", display_name, summary)
                                },
                            );
                        }
                        Err(e) => {
                            // Roll back unauthenticated stub so it never gets auto-mounted!
                            self.rollback_new_stub_if_needed(false);
                            self.setup_ui.wizard_active = false;
                            self.setup_ui.wizard_prompt = None;
                            self.setup_ui.wizard_answer.clear();
                            self.set_toast(
                                ToastKind::Error,
                                format!("Could not verify '{}' login (not mounted): {}", name, e),
                            );
                        }
                    }
                }
                SetupBgEvent::BrowseDirsDone {
                    remote,
                    subpath,
                    result,
                } => {
                    self.setup_ui.bg_rx = None;
                    self.browse_loading = false;
                    self.setup_ui.bg_busy_label = None;
                    self.browse_remote = remote;
                    self.browse_subpath = subpath;
                    match result {
                        Ok(dirs) => {
                            self.browse_dirs = dirs;
                            self.browse_error = None;
                        }
                        Err(e) => {
                            self.browse_dirs.clear();
                            self.browse_error = Some(e);
                        }
                    }
                }
            }
        }
    }

    fn refresh_setup_discovery(&mut self) {
        if self.setup_ui.demo_mode || self.setup_ui.discovery_in_flight {
            return;
        }
        if self.setup_ui.bg_rx.is_some() {
            // Avoid clobbering an active install/wizard receiver; simply refresh zero-I/O drive bitmask
            self.setup_ui.prereq.available_drive_letters = setup::available_windows_drive_letters();
            return;
        }
        self.setup_ui.discovery_in_flight = true;
        let configured_bin = self.snap.config.rclone.binary_path.clone();
        let rclone_conf = self.snap.config.rclone.config_path.clone();
        let (tx, rx) = channel();
        self.setup_ui.bg_rx = Some(rx);
        std::thread::spawn(move || {
            let prereq = setup::check_prerequisites(&configured_bin);
            let remotes = if prereq.rclone_installed {
                setup::list_remotes(&prereq.rclone_path, &rclone_conf).unwrap_or_default()
            } else {
                Vec::new()
            };
            let startup_enabled = startup::get_startup_command().is_some();
            let _ = tx.send(SetupBgEvent::DiscoveryDone {
                prereq,
                remotes,
                startup_enabled,
            });
        });
    }

    fn open_folder_picker_for_remote(&mut self, remote_name: &str) {
        self.tab = Tab::SmartSync;
        self.new_folder_remote = remote_name.to_string();
        self.remote_filter = remote_name.to_string();
        self.tier_filter = TierFilter::All;
        self.browse_open = true;
        self.browse_remote = remote_name.to_string();
        self.browse_subpath.clear();
        self.browse_dirs.clear();
        self.browse_error = None;
        if !self.setup_ui.demo_mode && self.setup_ui.bg_rx.is_none() {
            let bin = self.setup_ui.prereq.rclone_path.clone();
            let conf = self.snap.config.rclone.config_path.clone();
            let rem = remote_name.to_string();
            self.browse_loading = true;
            let (tx, rx) = channel();
            self.setup_ui.bg_rx = Some(rx);
            std::thread::spawn(move || {
                let res = setup::list_remote_dirs(&bin, &conf, &rem, "").map_err(|e| e.to_string());
                let _ = tx.send(SetupBgEvent::BrowseDirsDone {
                    remote: rem,
                    subpath: String::new(),
                    result: res,
                });
            });
        }
    }

    fn reconcile_remotes_draft(&mut self) -> bool {
        let mut added_new_auth = false;
        if !self.setup_ui.remotes_dirty && !self.setup_ui.detected_remotes.is_empty() {
            let det = &self.setup_ui.detected_remotes;
            self.setup_ui
                .remotes_draft
                .retain(|r| det.iter().any(|d| d.name.eq_ignore_ascii_case(&r.name)));
        }
        for d in &self.setup_ui.detected_remotes {
            if !d.has_auth {
                continue;
            }
            if !self
                .setup_ui
                .remotes_draft
                .iter()
                .any(|r| r.name.eq_ignore_ascii_case(&d.name))
            {
                let used: Vec<String> = self
                    .setup_ui
                    .remotes_draft
                    .iter()
                    .map(|r| r.mount_target.clone())
                    .collect();
                let next_drive =
                    setup::suggest_drive_letter_for_remote(&d.name, &d.remote_type, &used);
                let is_first = self.setup_ui.remotes_draft.is_empty();
                let (clean_off, clean_cf) = AppConfig::clean_secondary_account_paths(
                    &d.name,
                    &self.snap.config.bisync.offline_root,
                    &self.snap.config.cfapi.sync_root_path,
                );
                let was_in_saved = self
                    .snap
                    .config
                    .remotes
                    .iter()
                    .any(|r| r.name.eq_ignore_ascii_case(&d.name));
                self.setup_ui.remotes_draft.push(RemoteProfile {
                    name: d.name.clone(),
                    sync_enabled: true,
                    mount_enabled: self.setup_ui.prereq.mount_driver_installed,
                    mount_target: next_drive,
                    volume_name: if is_first {
                        setup::format_default_volume_name(&d.name, &d.remote_type, None)
                    } else {
                        setup::format_default_volume_name(&d.name, &d.remote_type, None)
                    },
                    cfapi_enabled: cfg!(windows) && is_first,
                    cfapi_sync_root: if is_first {
                        self.snap.config.cfapi.sync_root_path.clone()
                    } else {
                        clean_cf
                    },
                    offline_root: if is_first {
                        self.snap.config.bisync.offline_root.clone()
                    } else {
                        clean_off
                    },
                });
                if !was_in_saved {
                    added_new_auth = true;
                }
            }
        }
        added_new_auth
    }

    fn ensure_remote_profile_exists(
        &mut self,
        name: &str,
        provider_type: &str,
        preferred_vol: Option<String>,
    ) {
        if self
            .setup_ui
            .remotes_draft
            .iter()
            .any(|r| r.name.eq_ignore_ascii_case(name))
        {
            return;
        }
        let used: Vec<String> = self
            .setup_ui
            .remotes_draft
            .iter()
            .map(|r| r.mount_target.clone())
            .collect();
        let next_drive = setup::suggest_drive_letter_for_remote(name, provider_type, &used);
        let is_first = self.setup_ui.remotes_draft.is_empty();
        let (clean_off, clean_cf) = AppConfig::clean_secondary_account_paths(
            name,
            &self.snap.config.bisync.offline_root,
            &self.snap.config.cfapi.sync_root_path,
        );
        let vol = preferred_vol
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| setup::format_default_volume_name(name, provider_type, None));
        self.setup_ui.remotes_draft.push(RemoteProfile {
            name: name.to_string(),
            sync_enabled: true,
            mount_enabled: self.setup_ui.prereq.mount_driver_installed,
            mount_target: next_drive,
            volume_name: vol,
            cfapi_enabled: cfg!(windows) && is_first,
            cfapi_sync_root: if is_first {
                self.snap.config.cfapi.sync_root_path.clone()
            } else {
                clean_cf
            },
            offline_root: if is_first {
                self.snap.config.bisync.offline_root.clone()
            } else {
                clean_off
            },
        });
    }

    fn render_setup_accounts(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Setup & Cloud Accounts").size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Refresh").clicked() {
                    self.refresh_setup_discovery();
                }
            });
        });
        ui.label(
            RichText::new("Install prerequisites with one click, connect multiple cloud accounts without a terminal, and enable on-demand streaming everywhere.")
                .size(12.5)
                .color(p.text_muted),
        );
        ui.add_space(10.0);

        // Active background task banner (with Cancel button during browser OAuth!)
        if let Some(busy) = self.setup_ui.bg_busy_label.clone() {
            egui::Frame::none()
                .fill(p.bg_toast)
                .stroke(Stroke::new(1.2_f32, p.accent_cyan))
                .rounding(Rounding::same(8.0))
                .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(&busy).size(12.5).strong().color(p.accent_cyan));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.setup_ui.wizard_active && ui.button("Cancel").clicked() {
                                setup::cancel_active_wizard(&self.setup_ui.bg_cancel_pid);
                                let preserved = self.rollback_new_stub_if_needed(true);
                                self.setup_ui.bg_busy_label = None;
                                self.setup_ui.bg_rx = None;
                                self.setup_ui.wizard_active = false;
                                self.setup_ui.wizard_prompt = None;
                                if preserved {
                                    self.refresh_setup_discovery();
                                    self.set_toast(
                                        ToastKind::Success,
                                        "Sign-in already completed — saved account is available in Step 2.",
                                    );
                                } else {
                                    self.set_toast(ToastKind::Warning, "Cancelled account setup (no broken stub saved).");
                                }
                            }
                        });
                    });
                });
            ui.add_space(10.0);
        }

        let is_busy = self.setup_ui.bg_rx.is_some();

        // STEP 1: Prerequisites (1-Click Install)
        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                pill(ui, "Step 1", p.accent_cyan, p.is_dark);
                ui.label(RichText::new("Prerequisites (Auto-Detect & 1-Click Install)").size(15.0).strong());
            });
            ui.add_space(10.0);

            let num_cols = if cfg!(windows) { 3 } else { 2 };
            ui.columns(num_cols, |cols| {
                // rclone Engine
                egui::Frame::none()
                    .fill(p.bg_chart)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::same(11.0))
                    .show(&mut cols[0], |ui| {
                        let ok = self.setup_ui.prereq.rclone_installed;
                        status_dot_label(
                            ui,
                            if ok { p.accent_emerald } else { p.accent_coral },
                            "rclone Cloud Engine",
                            if ok { "Installed" } else { "Missing" },
                            p,
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(if ok {
                                format!("{} (no pre-installs needed)", self.setup_ui.prereq.rclone_version)
                            } else {
                                "Direct HTTPS download from rclone.org (SHA-256 verified, zero admin).".into()
                            })
                            .size(11.5)
                            .color(p.text_muted),
                        );
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if !ok {
                                if ui
                                    .add_enabled(
                                        !is_busy,
                                        egui::Button::new(
                                            RichText::new("Install rclone (1-Click)")
                                                .size(11.5)
                                                .strong()
                                                .color(p.text_on_accent),
                                        )
                                        .fill(p.accent_cyan),
                                    )
                                    .clicked()
                                {
                                    let (tx, rx) = channel();
                                    self.setup_ui.bg_rx = Some(rx);
                                    self.setup_ui.bg_busy_label = Some("Starting official rclone download...".into());
                                    std::thread::spawn(move || {
                                        let res = setup::check_or_update_rclone("", true, |m| {
                                            let _ = tx.send(SetupBgEvent::Progress(m.to_string()));
                                        })
                                        .map_err(|e| e.to_string());
                                        let _ = tx.send(SetupBgEvent::RcloneInstalled(res));
                                    });
                                }
                            } else if let Some(ver) = self.setup_ui.confirm_reinstall_rclone.clone() {
                                ui.label(
                                    RichText::new(format!("Already on latest ({}). Reinstall same version?", ver))
                                        .size(11.0)
                                        .color(p.accent_amber),
                                );
                                if ui
                                    .add_enabled(
                                        !is_busy,
                                        egui::Button::new(
                                            RichText::new(format!("Reinstall {}", ver))
                                                .size(11.0)
                                                .strong()
                                                .color(p.text_on_accent),
                                        )
                                        .fill(p.accent_amber),
                                    )
                                    .clicked()
                                {
                                    let cur_ver = self.setup_ui.prereq.rclone_version.clone();
                                    self.setup_ui.confirm_reinstall_rclone = None;
                                    let (tx, rx) = channel();
                                    self.setup_ui.bg_rx = Some(rx);
                                    self.setup_ui.bg_busy_label = Some(format!("Reinstalling rclone {}...", ver));
                                    std::thread::spawn(move || {
                                        let res = setup::check_or_update_rclone(&cur_ver, true, |m| {
                                            let _ = tx.send(SetupBgEvent::Progress(m.to_string()));
                                        })
                                        .map_err(|e| e.to_string());
                                        let _ = tx.send(SetupBgEvent::RcloneInstalled(res));
                                    });
                                }
                                if ui.small_button("Cancel").clicked() {
                                    self.setup_ui.confirm_reinstall_rclone = None;
                                }
                            } else if ui.add_enabled(!is_busy, egui::Button::new("Update rclone").small()).clicked() {
                                let cur_ver = self.setup_ui.prereq.rclone_version.clone();
                                let (tx, rx) = channel();
                                self.setup_ui.bg_rx = Some(rx);
                                self.setup_ui.bg_busy_label = Some("Checking latest official rclone version...".into());
                                std::thread::spawn(move || {
                                    let res = setup::check_or_update_rclone(&cur_ver, false, |m| {
                                        let _ = tx.send(SetupBgEvent::Progress(m.to_string()));
                                    })
                                    .map_err(|e| e.to_string());
                                    let _ = tx.send(SetupBgEvent::RcloneInstalled(res));
                                });
                            }
                            if ui.small_button("Auto-Detect").clicked() {
                                self.setup_ui.pending_autodetect_apply = true;
                                self.refresh_setup_discovery();
                            }
                        });
                    });

                // WinFsp / FUSE3 / macOS NFS
                egui::Frame::none()
                    .fill(p.bg_chart)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::same(11.0))
                    .show(&mut cols[1], |ui| {
                        let eng = self.setup_ui.prereq.mount_engine_name.clone();
                        let ok = self.setup_ui.prereq.mount_driver_installed;
                        let drv_ver = self.setup_ui.prereq.mount_driver_version.clone();
                        status_dot_label(
                            ui,
                            if ok { p.accent_emerald } else { p.accent_amber },
                            &format!("{} Drive Driver", eng),
                            if ok { "Ready" } else { "Optional" },
                            p,
                        );
                        ui.add_space(4.0);
                        let desc = if cfg!(windows) {
                            if ok {
                                if !drv_ver.is_empty() {
                                    format!("WinFsp {} — virtual drives (O:, G:, ...) ready.", drv_ver)
                                } else {
                                    "Virtual drives (O:, G:, ...) ready with zero indexing bloat.".into()
                                }
                            } else {
                                "Downloads official signed WinFsp MSI directly (no winget needed).".into()
                            }
                        } else if cfg!(target_os = "macos") {
                            "Built-in macOS NFS mount works out of the box (no Homebrew needed).".into()
                        } else if ok {
                            if !drv_ver.is_empty() {
                                format!("Kernel FUSE3 {} available for rootless cloud mounts.", drv_ver)
                            } else {
                                "Kernel FUSE3 is available for rootless cloud mounts.".into()
                            }
                        } else {
                            "Installs fuse3 directly via system package manager.".into()
                        };
                        ui.label(RichText::new(desc).size(11.5).color(p.text_muted));
                        ui.add_space(8.0);
                        if !ok {
                            if ui
                                .add_enabled(
                                    !is_busy,
                                    egui::Button::new(
                                        RichText::new(format!("Install {} (1-Click)", eng))
                                            .size(11.5)
                                            .strong()
                                            .color(p.text_on_accent),
                                    )
                                    .fill(p.accent_cyan),
                                )
                                .clicked()
                            {
                                let (tx, rx) = channel();
                                self.setup_ui.bg_rx = Some(rx);
                                self.setup_ui.bg_busy_label = Some(format!("Installing {}...", eng));
                                std::thread::spawn(move || {
                                    let res = setup::check_or_update_mount_driver("", true, |m| {
                                        let _ = tx.send(SetupBgEvent::Progress(m.to_string()));
                                    })
                                    .map_err(|e| e.to_string());
                                    let _ = tx.send(SetupBgEvent::MountDriverInstalled(res));
                                });
                            }
                        } else if !cfg!(target_os = "macos") {
                            ui.horizontal_wrapped(|ui| {
                                if let Some(ver) = self.setup_ui.confirm_reinstall_driver.clone() {
                                    ui.label(
                                        RichText::new(format!("Already on latest ({}). Reinstall same version?", ver))
                                            .size(11.0)
                                            .color(p.accent_amber),
                                    );
                                    if ui
                                        .add_enabled(
                                            !is_busy,
                                            egui::Button::new(
                                                RichText::new(format!("Reinstall {}", ver))
                                                    .size(11.0)
                                                    .strong()
                                                    .color(p.text_on_accent),
                                            )
                                            .fill(p.accent_amber),
                                        )
                                        .clicked()
                                    {
                                        let cur_ver = drv_ver.clone();
                                        self.setup_ui.confirm_reinstall_driver = None;
                                        let (tx, rx) = channel();
                                        self.setup_ui.bg_rx = Some(rx);
                                        self.setup_ui.bg_busy_label = Some(format!("Reinstalling {} {}...", eng, ver));
                                        std::thread::spawn(move || {
                                            let res = setup::check_or_update_mount_driver(&cur_ver, true, |m| {
                                                let _ = tx.send(SetupBgEvent::Progress(m.to_string()));
                                            })
                                            .map_err(|e| e.to_string());
                                            let _ = tx.send(SetupBgEvent::MountDriverInstalled(res));
                                        });
                                    }
                                    if ui.small_button("Cancel").clicked() {
                                        self.setup_ui.confirm_reinstall_driver = None;
                                    }
                                } else {
                                    ui.label(RichText::new("Ready for virtual drives").size(11.5).strong().color(p.accent_emerald));
                                    if ui
                                        .add_enabled(!is_busy, egui::Button::new(format!("Update {}", eng)).small())
                                        .clicked()
                                    {
                                        let cur_ver = drv_ver.clone();
                                        let (tx, rx) = channel();
                                        self.setup_ui.bg_rx = Some(rx);
                                        self.setup_ui.bg_busy_label = Some(format!("Checking latest {} version...", eng));
                                        std::thread::spawn(move || {
                                            let res = setup::check_or_update_mount_driver(&cur_ver, false, |m| {
                                                let _ = tx.send(SetupBgEvent::Progress(m.to_string()));
                                            })
                                            .map_err(|e| e.to_string());
                                            let _ = tx.send(SetupBgEvent::MountDriverInstalled(res));
                                        });
                                    }
                                }
                            });
                        } else {
                            ui.label(RichText::new("Ready for virtual drives").size(11.5).strong().color(p.accent_emerald));
                        }
                    });

                // Windows 1-Click Live SSD Sensor Helper (Zero PowerShell copy-paste!)
                #[cfg(windows)]
                egui::Frame::none()
                    .fill(p.bg_chart)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::same(11.0))
                    .show(&mut cols[2], |ui| {
                        let ok = self.setup_ui.prereq.thermal_helper_active;
                        let helper_ver = self.setup_ui.prereq.thermal_helper_version.clone();
                        let app_ver = format!("v{}", env!("CARGO_PKG_VERSION"));
                        let helper_up_to_date = helper_ver.is_empty()
                            || setup::is_installed_up_to_date(&helper_ver, &app_ver);
                        status_dot_label(
                            ui,
                            if ok { p.accent_emerald } else { p.accent_amber },
                            "SSD Sensor Helper",
                            if ok { "Active" } else { "Optional" },
                            p,
                        );
                        ui.add_space(4.0);
                        let desc = if ok {
                            if !helper_ver.is_empty() {
                                format!("Helper {} — live NVMe/SATA temps & I/O active.", helper_ver)
                            } else {
                                "Live NVMe/SATA temps & I/O active for Thermal Guard.".into()
                            }
                        } else {
                            "Enables live SSD temps & auto-throttling with 1 click (no scripts).".into()
                        };
                        ui.label(RichText::new(desc).size(11.5).color(p.text_muted));
                        ui.add_space(8.0);
                        if !ok {
                            if ui
                                .add_enabled(
                                    !is_busy,
                                    egui::Button::new(
                                        RichText::new("Enable Helper (1-Click)")
                                            .size(11.5)
                                            .strong()
                                            .color(p.text_on_accent),
                                    )
                                    .fill(p.accent_cyan),
                                )
                                .clicked()
                            {
                                self.trigger_thermal_helper_install();
                            }
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                if let Some(ver) = self.setup_ui.confirm_reinstall_helper.clone() {
                                    ui.label(
                                        RichText::new(format!("Already running {}. Reinstall same version (UAC)?", ver))
                                            .size(11.0)
                                            .color(p.accent_amber),
                                    );
                                    if ui
                                        .add_enabled(
                                            !is_busy,
                                            egui::Button::new(
                                                RichText::new(format!("Reinstall {}", ver))
                                                    .size(11.0)
                                                    .strong()
                                                    .color(p.text_on_accent),
                                            )
                                            .fill(p.accent_amber),
                                        )
                                        .clicked()
                                    {
                                        self.setup_ui.confirm_reinstall_helper = None;
                                        self.trigger_thermal_helper_install();
                                    }
                                    if ui.small_button("Cancel").clicked() {
                                        self.setup_ui.confirm_reinstall_helper = None;
                                    }
                                } else if !helper_up_to_date {
                                    if ui
                                        .add_enabled(
                                            !is_busy,
                                            egui::Button::new(
                                                RichText::new(format!("Update Helper ({} → {})", helper_ver, app_ver))
                                                    .size(11.0)
                                                    .strong()
                                                    .color(p.text_on_accent),
                                            )
                                            .fill(p.accent_cyan),
                                        )
                                        .clicked()
                                    {
                                        self.trigger_thermal_helper_install();
                                    }
                                } else {
                                    ui.label(RichText::new("Live NVMe/SATA ready").size(11.5).strong().color(p.accent_emerald));
                                    if ui
                                        .add_enabled(!is_busy, egui::Button::new("Update Helper").small())
                                        .clicked()
                                    {
                                        self.setup_ui.confirm_reinstall_helper = Some(app_ver.clone());
                                        self.set_toast(
                                            ToastKind::Info,
                                            format!("SSD Sensor Helper is already on the latest version ({}).", app_ver),
                                        );
                                    }
                                }
                            });
                        }
                    });
            });
        });

        ui.add_space(10.0);

        // STEP 2: Connected Cloud Accounts & Per-Account On-Demand Streaming
        let rclone_bin = self.setup_ui.prereq.rclone_path.clone();
        let rclone_conf = self.snap.config.rclone.config_path.clone();
        let avail_drives = self.setup_ui.prereq.available_drive_letters.clone();
        let active_mounts = self.snap.state.active_mounts.clone();
        let active_cfapi = self.snap.state.active_cfapi_roots.clone();
        let eng_name = self.setup_ui.prereq.mount_engine_name.clone();

        let mut req_test: Option<String> = None;
        let mut req_reconnect: Option<(String, String)> = None;
        let mut req_edit_load: Option<String> = None;
        let mut req_delete: Option<String> = None;
        let mut req_promote: Option<usize> = None;
        let mut req_open_folders: Option<String> = None;
        let mut req_save_remotes = false;

        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                pill(ui, "Step 2", p.accent_emerald, p.is_dark);
                ui.label(
                    RichText::new(format!(
                        "Connected Cloud Accounts & Streaming ({})",
                        self.setup_ui.detected_remotes.len()
                    ))
                    .size(15.0)
                    .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let is_dirty = self.setup_ui.remotes_dirty;
                    if ui
                        .add_enabled(
                            is_dirty,
                            egui::Button::new(
                                RichText::new(if is_dirty {
                                    "Save & Reload Drives *"
                                } else {
                                    "All Changes Saved"
                                })
                                .size(12.0)
                                .strong()
                                .color(if is_dirty { p.text_on_accent } else { p.text_muted }),
                            )
                            .fill(if is_dirty { p.accent_cyan } else { p.btn_inactive_bg }),
                        )
                        .clicked()
                    {
                        req_save_remotes = true;
                    }
                    if is_dirty && ui.small_button("Discard").clicked() {
                        self.setup_ui.remotes_draft = self.snap.config.remotes.clone();
                        self.setup_ui.remotes_dirty = false;
                    }
                });
            });
            ui.add_space(8.0);

            if self.setup_ui.detected_remotes.is_empty() {
                ui.label(
                    RichText::new("No cloud accounts connected yet. Use Step 3 below to sign in to OneDrive, Google Drive, Dropbox, or any other provider.")
                        .size(12.5)
                        .color(p.text_muted),
                );
            } else {
                for (d_idx, d) in self.setup_ui.detected_remotes.iter().enumerate() {
                    let prof_idx = self
                        .setup_ui
                        .remotes_draft
                        .iter()
                        .position(|r| r.name.eq_ignore_ascii_case(&d.name));
                    let is_primary = prof_idx == Some(0);
                    let is_mounted = active_mounts
                        .iter()
                        .any(|(n, _)| n.eq_ignore_ascii_case(&d.name));
                    #[cfg(windows)]
                    let is_cfapi = active_cfapi
                        .iter()
                        .any(|(n, _)| n.eq_ignore_ascii_case(&d.name));

                    egui::Frame::none()
                        .fill(p.bg_chart)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(egui::Margin::same(11.0))
                        .show(ui, |ui| {
                            // Top row: account identity + actions (never overlaps quota!)
                            ui.horizontal(|ui| {
                                let disp_name = prof_idx
                                    .and_then(|pi| self.setup_ui.remotes_draft.get(pi))
                                    .map(|r| r.display_label())
                                    .unwrap_or_else(|| setup::format_default_volume_name(&d.name, &d.remote_type, None));
                                ui.label(RichText::new(&disp_name).size(14.5).strong().color(p.text_primary));
                                if !disp_name.eq_ignore_ascii_case(&d.name) {
                                    ui.label(RichText::new(format!("({})", d.name)).size(11.5).color(p.text_muted));
                                }
                                pill(ui, &setup::friendly_provider_name(&d.remote_type), p.accent_cyan, p.is_dark);
                                if is_primary {
                                    pill(ui, "Primary", p.accent_emerald, p.is_dark);
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let is_confirm = self.setup_ui.confirm_delete_remote.as_deref() == Some(d.name.as_str());
                                    if is_confirm {
                                        if ui
                                            .add(
                                                egui::Button::new(RichText::new("Confirm Remove").size(11.5).color(Color32::WHITE))
                                                    .fill(p.accent_coral),
                                            )
                                            .clicked()
                                        {
                                            req_delete = Some(d.name.clone());
                                        }
                                        if ui.small_button("Keep").clicked() {
                                            self.setup_ui.confirm_delete_remote = None;
                                        }
                                    } else if ui.small_button("Remove").clicked() {
                                        self.setup_ui.confirm_delete_remote = Some(d.name.clone());
                                    }
                                    if !is_primary {
                                        if let Some(pidx) = prof_idx {
                                            if ui.small_button("Set Primary").clicked() {
                                                req_promote = Some(pidx);
                                            }
                                        }
                                    }
                                    if ui.add_enabled(!is_busy, egui::Button::new("Edit").small()).clicked() {
                                        req_edit_load = Some(d.name.clone());
                                    }
                                    let is_oauth = setup::provider_uses_oauth(&d.remote_type);
                                    let recon_lbl = if is_oauth {
                                        "Reconnect"
                                    } else {
                                        "Update Login"
                                    };
                                    if ui.add_enabled(!is_busy, egui::Button::new(recon_lbl).small()).clicked() {
                                        if is_oauth {
                                            req_reconnect = Some((d.name.clone(), d.remote_type.clone()));
                                        } else {
                                            self.setup_ui.editing_remote = None;
                                            self.setup_ui.updating_login_values.clear();
                                            for spec in setup::login_fields_for_provider(&d.remote_type, &self.setup_ui.all_providers) {
                                                if !spec.default_val.is_empty() {
                                                    self.setup_ui.updating_login_values.insert(spec.key, spec.default_val);
                                                }
                                            }
                                            self.setup_ui.updating_login_remote = Some((d.name.clone(), d.remote_type.clone()));
                                        }
                                    }
                                    if ui.add_enabled(!is_busy, egui::Button::new("Test & Quota").small()).clicked() {
                                        req_test = Some(d.name.clone());
                                    }
                                });
                            });
                            if let Some((ok, ref msg)) = self.setup_ui.remote_test_status.get(&d.name) {
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(msg)
                                        .size(11.5)
                                        .color(if *ok { p.accent_emerald } else { p.accent_coral }),
                                );
                            }
                            if let Some(merr) = self.snap.state.mount_errors.get(&d.name) {
                                ui.add_space(2.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("Mount error: {}", merr))
                                            .size(11.5)
                                            .color(p.accent_coral),
                                    )
                                    .wrap(),
                                );
                            }

                            // Structured 3-Row Streaming & Offline Folder Mapping Controls
                            if let Some(pidx) = prof_idx {
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(5.0);
                                let taken_by_others: Vec<String> = self
                                    .setup_ui
                                    .remotes_draft
                                    .iter()
                                    .enumerate()
                                    .filter(|(i, r)| *i != pidx && r.mount_enabled)
                                    .map(|(_, r)| r.mount_target.clone())
                                    .collect();
                                let drv_ready = self.setup_ui.prereq.mount_driver_installed;
                                let mapped_count = self.snap.config.count_offline_folders_for_remote(&d.name);
                                let is_mirror_all = self.snap.config.bisync.mapping_mode == FolderMappingMode::MirrorAll;
                                let rem = &mut self.setup_ui.remotes_draft[pidx];

                                // Row 1: On-Demand Streaming Virtual Drive
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .add_enabled(
                                            drv_ready,
                                            egui::Checkbox::new(&mut rem.mount_enabled, format!("Stream full cloud as {} drive:", eng_name)),
                                        )
                                        .on_disabled_hover_text(format!("Install {} in Step 1 above first to enable virtual drives.", eng_name))
                                        .changed()
                                    {
                                        self.setup_ui.remotes_dirty = true;
                                    }
                                    if cfg!(windows) {
                                        let cur_drv = rem.mount_target.clone();
                                        egui::ComboBox::from_id_salt(("rem_drv", d_idx))
                                            .width(66.0)
                                            .selected_text(if cur_drv.is_empty() { "Pick" } else { &cur_drv })
                                            .show_ui(ui, |ui| {
                                                if !cur_drv.is_empty() {
                                                    ui.selectable_value(&mut rem.mount_target, cur_drv.clone(), cur_drv.clone());
                                                }
                                                for drv in &avail_drives {
                                                    if taken_by_others.iter().any(|t| t.eq_ignore_ascii_case(drv)) {
                                                        continue;
                                                    }
                                                    if ui.selectable_label(rem.mount_target.eq_ignore_ascii_case(drv), drv).clicked() {
                                                        rem.mount_target = drv.clone();
                                                        self.setup_ui.remotes_dirty = true;
                                                    }
                                                }
                                            });
                                    } else if ui.add(egui::TextEdit::singleline(&mut rem.mount_target).desired_width(175.0)).changed() {
                                        self.setup_ui.remotes_dirty = true;
                                    }
                                    if is_mounted {
                                        pill(ui, "Mounted", p.accent_emerald, p.is_dark);
                                        if ui.small_button(format!("Open {}", rem.mount_target)).clicked() {
                                            open_path_in_shell(&format_mount_open_path(&rem.mount_target));
                                        }
                                    } else if rem.mount_enabled && self.setup_ui.remotes_dirty {
                                        pill(ui, "Unsaved — click Save & Reload *", p.accent_amber, p.is_dark);
                                    } else if !rem.mount_enabled {
                                        ui.label(RichText::new("(Off)").size(11.0).color(p.text_muted));
                                    }
                                });

                                // Row 2: Windows Explorer Cloud Placeholders (CFAPI, optional)
                                #[cfg(windows)]
                                {
                                    ui.add_space(3.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if ui
                                            .checkbox(
                                                &mut rem.cfapi_enabled,
                                                "Explorer Placeholders (0-byte cloud files + right-click Pin/Unpin)",
                                            )
                                            .changed()
                                        {
                                            self.setup_ui.remotes_dirty = true;
                                        }
                                        if rem.cfapi_enabled {
                                            ui.label(RichText::new(&rem.cfapi_sync_root).monospace().size(10.5).color(p.text_muted));
                                            if is_cfapi && ui.small_button("Open Folder").clicked() {
                                                open_path_in_shell(&rem.cfapi_sync_root);
                                            }
                                        }
                                    });
                                }

                                // Row 3: Offline Sync & Folder Mapping
                                ui.add_space(3.0);
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .checkbox(&mut rem.sync_enabled, "Sync selected folders for offline access")
                                        .changed()
                                    {
                                        self.setup_ui.remotes_dirty = true;
                                    }
                                    if rem.sync_enabled {
                                        let (badge_lbl, badge_col) = if is_mirror_all {
                                            (format!("Mirroring all {} folders", mapped_count), p.accent_violet)
                                        } else if mapped_count == 0 {
                                            ("0 folders mapped yet".into(), p.accent_amber)
                                        } else {
                                            (
                                                format!(
                                                    "{} offline folder{} mapped",
                                                    mapped_count,
                                                    if mapped_count == 1 { "" } else { "s" }
                                                ),
                                                p.accent_cyan,
                                            )
                                        };
                                        pill(ui, &badge_lbl, badge_col, p.is_dark);
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Choose Cloud Folders...")
                                                        .size(11.0)
                                                        .strong()
                                                        .color(p.text_on_accent),
                                                )
                                                .fill(p.accent_cyan),
                                            )
                                            .clicked()
                                        {
                                            req_open_folders = Some(d.name.clone());
                                        }
                                        if ui.small_button("Open Local Folder").clicked() {
                                            let _ = std::fs::create_dir_all(&rem.offline_root);
                                            open_path_in_shell(&rem.offline_root);
                                        }
                                    }
                                });
                            }

                            // Inline Update Login drawer (for non-OAuth credential/server providers)
                            if self
                                .setup_ui
                                .updating_login_remote
                                .as_ref()
                                .map(|(n, _)| n.eq_ignore_ascii_case(&d.name))
                                .unwrap_or(false)
                            {
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Update Credentials (leave unchanged fields blank; password is obscured in rclone.conf)")
                                        .size(11.5)
                                        .color(p.text_muted),
                                );
                                let specs = setup::login_fields_for_provider(&d.remote_type, &self.setup_ui.all_providers);
                                let mut submit_login = false;
                                let mut close_login = false;
                                egui::Grid::new(("upd_login_grid", d_idx))
                                    .num_columns(2)
                                    .spacing([12.0, 5.0])
                                    .show(ui, |ui| {
                                        for spec in &specs {
                                            ui.label(RichText::new(&spec.label).size(11.5).color(p.text_secondary));
                                            let val = self.setup_ui.updating_login_values.entry(spec.key.clone()).or_default();
                                            if !spec.choices.is_empty() {
                                                egui::ComboBox::from_id_salt(("upd_cb", d_idx, &spec.key))
                                                    .width(240.0)
                                                    .selected_text(if val.is_empty() { &spec.default_val } else { val.as_str() })
                                                    .show_ui(ui, |ui| {
                                                        for (cv, ch) in &spec.choices {
                                                            let lbl = if ch.is_empty() { cv.clone() } else { format!("{} — {}", cv, ch) };
                                                            ui.selectable_value(val, cv.clone(), lbl);
                                                        }
                                                    });
                                            } else {
                                                let resp = ui.add(
                                                    egui::TextEdit::singleline(val)
                                                        .password(spec.is_password && !self.setup_ui.updating_login_show_pw)
                                                        .hint_text(&spec.hint)
                                                        .desired_width(260.0),
                                                );
                                                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                                    submit_login = true;
                                                }
                                            }
                                            ui.end_row();
                                        }
                                    });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(
                                            !is_busy,
                                            egui::Button::new(RichText::new("Save & Verify Login").size(11.5).strong().color(p.text_on_accent))
                                                .fill(p.accent_cyan),
                                        )
                                        .clicked()
                                    {
                                        submit_login = true;
                                    }
                                    ui.checkbox(&mut self.setup_ui.updating_login_show_pw, "Show passwords");
                                    if ui.small_button("Cancel").clicked() {
                                        close_login = true;
                                    }
                                });
                                if close_login {
                                    self.setup_ui.updating_login_remote = None;
                                    self.setup_ui.updating_login_values.clear();
                                } else if submit_login {
                                    let bin = rclone_bin.clone();
                                    let conf = rclone_conf.clone();
                                    let name = d.name.clone();
                                    let kvs = self.setup_ui.updating_login_values.clone();
                                    let (tx, rx) = channel();
                                    self.setup_ui.bg_rx = Some(rx);
                                    self.setup_ui.bg_busy_label = Some(format!("Updating & verifying login for '{}'...", name));
                                    std::thread::spawn(move || {
                                        let res = setup::update_remote_login(&bin, &conf, &name, &kvs)
                                            .map_err(|e| e.to_string());
                                        let _ = tx.send(SetupBgEvent::UpdateLoginDone { name, result: res });
                                    });
                                }
                            }

                            // Plain-English Inline Edit Drawer (local paths + collapsible Advanced Provider Options)
                            if self.setup_ui.editing_remote.as_deref() == Some(d.name.as_str()) {
                                let (sync_on, cfapi_on) = prof_idx
                                    .and_then(|pi| self.setup_ui.remotes_draft.get(pi))
                                    .map(|r| (r.sync_enabled, r.cfapi_enabled))
                                    .unwrap_or((true, false));
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(5.0);
                                ui.label(
                                    RichText::new("Account Paths & Display Settings")
                                        .size(12.5)
                                        .strong()
                                        .color(p.text_primary),
                                );
                                ui.add_space(4.0);
                                let mut save_edit = false;
                                let mut close_edit = false;
                                egui::Grid::new(("edit_rem_grid", d_idx))
                                    .num_columns(3)
                                    .spacing([12.0, 5.0])
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("Drive Label").size(11.5).color(p.text_secondary));
                                        ui.add(egui::TextEdit::singleline(&mut self.setup_ui.edit_profile_vol).desired_width(290.0));
                                        ui.label(RichText::new("Shown in File Explorer").size(11.0).color(p.text_muted));
                                        ui.end_row();

                                        if sync_on {
                                            ui.label(RichText::new("Local Offline Sync Folder").size(11.5).color(p.text_secondary));
                                            ui.add(egui::TextEdit::singleline(&mut self.setup_ui.edit_profile_offline).desired_width(290.0));
                                            if ui.small_button("Open").clicked() {
                                                let _ = std::fs::create_dir_all(&self.setup_ui.edit_profile_offline);
                                                open_path_in_shell(&self.setup_ui.edit_profile_offline);
                                            }
                                            ui.end_row();
                                        }

                                        if cfg!(windows) && cfapi_on {
                                            ui.label(RichText::new("Explorer Placeholders Folder").size(11.5).color(p.text_secondary));
                                            ui.add(egui::TextEdit::singleline(&mut self.setup_ui.edit_profile_cfapi).desired_width(290.0));
                                            if ui.small_button("Open").clicked() {
                                                open_path_in_shell(&self.setup_ui.edit_profile_cfapi);
                                            }
                                            ui.end_row();
                                        }
                                    });

                                ui.add_space(5.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new("Choose which cloud folders stay synced offline:").size(11.5).color(p.text_muted));
                                    if ui.small_button("Choose Cloud Folders...").clicked() {
                                        req_open_folders = Some(d.name.clone());
                                    }
                                });

                                if !self.setup_ui.edit_kv_draft.is_empty() {
                                    ui.add_space(5.0);
                                    let adv_lbl = if self.setup_ui.edit_show_advanced {
                                        "▼ Hide Advanced Provider Options (Client ID, Shared Drive, etc.)"
                                    } else {
                                        "▶ Advanced Provider Options (Client ID, Shared Drive, etc.)"
                                    };
                                    if ui.small_button(adv_lbl).clicked() {
                                        self.setup_ui.edit_show_advanced = !self.setup_ui.edit_show_advanced;
                                    }
                                    if self.setup_ui.edit_show_advanced {
                                        ui.add_space(4.0);
                                        egui::Grid::new(("edit_rem_adv_grid", d_idx))
                                            .num_columns(3)
                                            .spacing([12.0, 4.0])
                                            .show(ui, |ui| {
                                                for (k, v) in self.setup_ui.edit_kv_draft.iter_mut() {
                                                    let (friendly, hint) = setup::friendly_rclone_option_label(k);
                                                    let label_txt = if friendly.is_empty() {
                                                        k.clone()
                                                    } else {
                                                        friendly.to_string()
                                                    };
                                                    ui.label(RichText::new(label_txt).size(11.5).color(p.text_secondary))
                                                        .on_hover_text(format!("rclone key: {}", k));
                                                    ui.add(egui::TextEdit::singleline(v).desired_width(290.0));
                                                    ui.label(RichText::new(hint).size(10.5).color(p.text_muted));
                                                    ui.end_row();
                                                }
                                            });
                                    }
                                }

                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("Save Account Settings").size(11.5).strong().color(p.text_on_accent))
                                                .fill(p.accent_cyan),
                                        )
                                        .clicked()
                                    {
                                        save_edit = true;
                                    }
                                    if ui.small_button("Cancel").clicked() {
                                        close_edit = true;
                                    }
                                });
                                if close_edit {
                                    self.setup_ui.editing_remote = None;
                                    self.setup_ui.edit_show_advanced = false;
                                } else if save_edit {
                                    let bin = rclone_bin.clone();
                                    let conf = rclone_conf.clone();
                                    let name = d.name.clone();
                                    let kvs = self.setup_ui.edit_kv_draft.clone();
                                    let (tx, rx) = channel();
                                    self.setup_ui.bg_rx = Some(rx);
                                    self.setup_ui.bg_busy_label = Some(format!("Saving '{}' settings...", name));
                                    std::thread::spawn(move || {
                                        let res = setup::update_remote_options(&bin, &conf, &name, &kvs)
                                            .map_err(|e| e.to_string());
                                        let _ = tx.send(SetupBgEvent::EditOptionsSaved { name, result: res });
                                    });
                                }
                            }
                        });
                    ui.add_space(6.0);
                }
            }
        });

        // Handle deferred account actions
        if let Some(name) = req_open_folders {
            self.open_folder_picker_for_remote(&name);
        }
        if req_save_remotes {
            self.setup_ui.remotes_dirty = false;
            let draft = self.setup_ui.remotes_draft.clone();
            self.dispatch(UiAction::SaveRemotesAndReload { remotes: draft }, true);
        }
        if let Some(pidx) = req_promote {
            let item = self.setup_ui.remotes_draft.remove(pidx);
            self.setup_ui.remotes_draft.insert(0, item);
            self.setup_ui.remotes_dirty = true;
            self.set_toast(ToastKind::Info, "Moved account to Primary. Click 'Save & Reload Drives *' to apply.");
        }
        if let Some(name) = req_test {
            let bin = rclone_bin.clone();
            let conf = rclone_conf.clone();
            let (tx, rx) = channel();
            self.setup_ui.bg_rx = Some(rx);
            self.setup_ui.bg_busy_label = Some(format!("Testing connection to '{}'...", name));
            std::thread::spawn(move || {
                let res = setup::test_remote_quota(&bin, &conf, &name).map_err(|e| e.to_string());
                let _ = tx.send(SetupBgEvent::TestRemoteDone { name, result: res });
            });
        }
        if let Some(name) = req_edit_load {
            let bin = rclone_bin.clone();
            let conf = rclone_conf.clone();
            let (tx, rx) = channel();
            self.setup_ui.bg_rx = Some(rx);
            self.setup_ui.bg_busy_label = Some(format!("Loading '{}' options...", name));
            std::thread::spawn(move || {
                let res = setup::get_editable_remote_options(&bin, &conf, &name).map_err(|e| e.to_string());
                let _ = tx.send(SetupBgEvent::EditOptionsLoaded { name, result: res });
            });
        }
        if let Some(name) = req_delete {
            let bin = rclone_bin.clone();
            let conf = rclone_conf.clone();
            let (tx, rx) = channel();
            self.setup_ui.bg_rx = Some(rx);
            self.setup_ui.bg_busy_label = Some(format!("Removing '{}'...", name));
            std::thread::spawn(move || {
                let res = setup::delete_remote(&bin, &conf, &name).map_err(|e| e.to_string());
                let _ = tx.send(SetupBgEvent::DeleteRemoteDone { name, result: res });
            });
        }
        if let Some((name, rtype)) = req_reconnect {
            let bin = rclone_bin.clone();
            let conf = rclone_conf.clone();
            let cancel = self.setup_ui.bg_cancel_pid.clone();
            self.setup_ui.wizard_active = true;
            self.setup_ui.wizard_is_reconnect = true;
            self.setup_ui.wizard_created_new_stub = false;
            self.setup_ui.wizard_remote_name = name.clone();
            self.setup_ui.wizard_provider_type = rtype.clone();
            self.setup_ui.wizard_provider_label = setup::friendly_provider_name(&rtype);
            self.setup_ui.wizard_prompt = None;
            let (tx, rx) = channel();
            self.setup_ui.bg_rx = Some(rx);
            self.setup_ui.bg_busy_label = Some(format!("Opening browser to reconnect '{}'...", name));
            std::thread::spawn(move || {
                let res = setup::wizard_start_reconnect(&bin, &conf, &name, &cancel)
                    .map_err(|e| e.to_string());
                let _ = tx.send(SetupBgEvent::WizardStep(res));
            });
        }

        ui.add_space(10.0);

        // STEP 3: Add Cloud Account (Direct Login OR Browser Sign-In + Built-In Newbie Guide)
        card_frame(p).show(ui, |ui| {
            let cur_is_oauth = setup::provider_uses_oauth(&self.setup_ui.add_provider_type);
            ui.horizontal(|ui| {
                pill(ui, "Step 3", p.accent_violet, p.is_dark);
                let step3_title = if cur_is_oauth {
                    "Add a Cloud Account (Browser Sign-In)"
                } else {
                    "Add a Cloud Account (Direct Login)"
                };
                ui.label(RichText::new(step3_title).size(15.0).strong());
            });
            ui.add_space(8.0);

            if !self.setup_ui.prereq.rclone_installed {
                ui.label(RichText::new("Complete Step 1 (Install rclone) first to add cloud accounts.").size(12.5).color(p.text_muted));
                return;
            }

            if self.setup_ui.wizard_active {
                if let Some(prompt) = self.setup_ui.wizard_prompt.clone() {
                    ui.label(
                        RichText::new(format!(
                            "Configuring '{}' ({})",
                            self.setup_ui.wizard_remote_name, self.setup_ui.wizard_provider_label
                        ))
                        .size(13.5)
                        .strong()
                        .color(p.accent_cyan),
                    );
                    if !prompt.error.trim().is_empty() {
                        ui.label(RichText::new(&prompt.error).size(12.0).color(p.accent_coral));
                    }
                    if let Some(ref opt) = prompt.option {
                        let friendly_title = setup::friendly_wizard_option_title(&opt.name);
                        let mut trigger_continue = false;
                        ui.add_space(6.0);
                        ui.label(RichText::new(friendly_title).size(13.0).strong());
                        if !opt.help.trim().is_empty() {
                            ui.add(egui::Label::new(RichText::new(&opt.help).size(11.5).color(p.text_muted)).wrap());
                        }
                        ui.add_space(6.0);
                        if opt.opt_type.eq_ignore_ascii_case("bool") {
                            ui.horizontal(|ui| {
                                if mode_toggle_button(ui, "Yes", self.setup_ui.wizard_answer == "true", p).clicked() {
                                    self.setup_ui.wizard_answer = "true".into();
                                }
                                if mode_toggle_button(ui, "No", self.setup_ui.wizard_answer == "false", p).clicked() {
                                    self.setup_ui.wizard_answer = "false".into();
                                }
                            });
                        } else if let Some(ref examples) = opt.examples {
                            if !examples.is_empty() {
                                for ex in examples.iter().take(12) {
                                    let is_sel = self.setup_ui.wizard_answer == ex.value;
                                    let lbl = if ex.help.is_empty() {
                                        ex.value.clone()
                                    } else {
                                        format!("{}  —  {}", ex.value, ex.help)
                                    };
                                    if ui.radio(is_sel, lbl).clicked() {
                                        self.setup_ui.wizard_answer = ex.value.clone();
                                    }
                                }
                                if !opt.exclusive {
                                    let r = ui.add(egui::TextEdit::singleline(&mut self.setup_ui.wizard_answer).hint_text("Or enter custom value").desired_width(300.0));
                                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                        trigger_continue = true;
                                    }
                                }
                            } else {
                                let r = ui.add(egui::TextEdit::singleline(&mut self.setup_ui.wizard_answer).password(opt.is_password).desired_width(320.0));
                                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    trigger_continue = true;
                                }
                            }
                        } else {
                            let r = ui.add(egui::TextEdit::singleline(&mut self.setup_ui.wizard_answer).password(opt.is_password).desired_width(320.0));
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                trigger_continue = true;
                            }
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !is_busy,
                                    egui::Button::new(RichText::new("Continue >").strong().color(p.text_on_accent))
                                        .fill(p.accent_cyan),
                                )
                                .clicked()
                            {
                                trigger_continue = true;
                            }
                            if ui.button("Cancel Wizard").clicked() {
                                setup::cancel_active_wizard(&self.setup_ui.bg_cancel_pid);
                                let preserved = self.rollback_new_stub_if_needed(true);
                                self.setup_ui.wizard_active = false;
                                self.setup_ui.wizard_prompt = None;
                                if preserved {
                                    self.refresh_setup_discovery();
                                    self.set_toast(
                                        ToastKind::Success,
                                        "Sign-in already completed — saved account is available in Step 2.",
                                    );
                                } else {
                                    self.set_toast(ToastKind::Warning, "Cancelled account setup (no broken stub saved).");
                                }
                            }
                        });
                        if trigger_continue && !is_busy {
                            let bin = rclone_bin.clone();
                            let conf = rclone_conf.clone();
                            let rem = self.setup_ui.wizard_remote_name.clone();
                            let is_rec = self.setup_ui.wizard_is_reconnect;
                            let st_tok = prompt.state.clone();
                            let ans = self.setup_ui.wizard_answer.clone();
                            let cancel = self.setup_ui.bg_cancel_pid.clone();
                            let (tx, rx) = channel();
                            self.setup_ui.bg_rx = Some(rx);
                            self.setup_ui.bg_busy_label = Some("Continuing setup (check browser if prompted)...".into());
                            std::thread::spawn(move || {
                                let res = setup::wizard_continue(&bin, &conf, &rem, is_rec, &st_tok, &ans, &cancel)
                                    .map_err(|e| e.to_string());
                                let _ = tx.send(SetupBgEvent::WizardStep(res));
                            });
                        }
                    } else {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Finalizing provider configuration...").size(12.5).color(p.text_muted));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !is_busy,
                                    egui::Button::new(RichText::new("Continue >").strong().color(p.text_on_accent))
                                        .fill(p.accent_cyan),
                                )
                                .clicked()
                            {
                                let bin = rclone_bin.clone();
                                let conf = rclone_conf.clone();
                                let rem = self.setup_ui.wizard_remote_name.clone();
                                let is_rec = self.setup_ui.wizard_is_reconnect;
                                let st_tok = prompt.state.clone();
                                let cancel = self.setup_ui.bg_cancel_pid.clone();
                                let (tx, rx) = channel();
                                self.setup_ui.bg_rx = Some(rx);
                                self.setup_ui.bg_busy_label = Some("Finalizing provider setup...".into());
                                std::thread::spawn(move || {
                                    let res = setup::wizard_continue(&bin, &conf, &rem, is_rec, &st_tok, "", &cancel)
                                        .map_err(|e| e.to_string());
                                    let _ = tx.send(SetupBgEvent::WizardStep(res));
                                });
                            }
                            if ui.button("Cancel Wizard").clicked() {
                                setup::cancel_active_wizard(&self.setup_ui.bg_cancel_pid);
                                let preserved = self.rollback_new_stub_if_needed(true);
                                self.setup_ui.wizard_active = false;
                                self.setup_ui.wizard_prompt = None;
                                if preserved {
                                    self.refresh_setup_discovery();
                                    self.set_toast(
                                        ToastKind::Success,
                                        "Sign-in already completed — saved account is available in Step 2.",
                                    );
                                } else {
                                    self.set_toast(ToastKind::Warning, "Cancelled account setup (no broken stub saved).");
                                }
                            }
                        });
                    }
                } else {
                    ui.label(RichText::new("Waiting for browser sign-in or rclone response...").color(p.text_muted));
                }
            } else {
                // Layman Popular Provider Tiles
                let mut picked_provider: Option<(String, String, String)> = None;
                ui.horizontal_wrapped(|ui| {
                    for prov in POPULAR_PROVIDERS {
                        let sel = self.setup_ui.add_provider_type == prov.rclone_type;
                        if filter_chip_button(ui, prov.label, sel, p.accent_cyan, p)
                            .on_hover_text(prov.hint)
                            .clicked()
                        {
                            picked_provider = Some((
                                prov.rclone_type.into(),
                                prov.label.into(),
                                prov.suggested_name.into(),
                            ));
                        }
                    }
                });
                if let Some((ptype, plabel, _suggested)) = picked_provider {
                    self.setup_ui.add_provider_type = ptype.clone();
                    self.setup_ui.add_provider_label = plabel;
                    self.setup_ui.add_name_user_edited = false;
                    let sugg = setup::suggested_account_name(&ptype, None);
                    self.setup_ui.add_remote_name = self.pick_unique_nickname(&sugg);
                    self.seed_add_form_defaults(&ptype);
                    self.setup_ui.show_custom_oauth = false;
                }

                ui.add_space(8.0);
                let clean_nick = sanitize_segment(self.setup_ui.add_remote_name.trim());
                let nick_exists = !clean_nick.is_empty()
                    && self
                        .setup_ui
                        .detected_remotes
                        .iter()
                        .any(|r| r.name.eq_ignore_ascii_case(&clean_nick));
                let login_fields: Vec<LoginFieldSpec> =
                    setup::login_fields_for_provider(&self.setup_ui.add_provider_type, &self.setup_ui.all_providers);
                let mut submit_create = false;

                // Inline credential fields for non-OAuth providers (MEGA, WebDAV, SFTP, S3, B2, SMB, FTP, etc.)
                if !login_fields.is_empty() {
                    egui::Frame::none()
                        .fill(p.bg_chart)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(egui::Margin::same(11.0))
                        .show(ui, |ui| {
                            egui::Grid::new("add_login_fields_grid")
                                .num_columns(2)
                                .spacing([14.0, 6.0])
                                .show(ui, |ui| {
                                    for spec in &login_fields {
                                        ui.label(RichText::new(&spec.label).size(12.0).color(p.text_secondary));
                                        let val = self.setup_ui.add_form_values.entry(spec.key.clone()).or_default();
                                        if !spec.choices.is_empty() {
                                            egui::ComboBox::from_id_salt(("add_cb", &spec.key))
                                                .width(260.0)
                                                .selected_text(if val.is_empty() { &spec.default_val } else { val.as_str() })
                                                .show_ui(ui, |ui| {
                                                    for (cv, ch) in &spec.choices {
                                                        let lbl = if ch.is_empty() { cv.clone() } else { format!("{} — {}", cv, ch) };
                                                        ui.selectable_value(val, cv.clone(), lbl);
                                                    }
                                                });
                                        } else {
                                            let resp = ui.add(
                                                egui::TextEdit::singleline(val)
                                                    .password(spec.is_password && !self.setup_ui.add_show_passwords)
                                                    .hint_text(&spec.hint)
                                                    .desired_width(290.0),
                                            );
                                            if resp.changed()
                                                && spec.key.eq_ignore_ascii_case("user")
                                                && !self.setup_ui.add_name_user_edited
                                            {
                                                let handle = val.trim();
                                                let sugg = if handle.is_empty() {
                                                    setup::suggested_account_name(&self.setup_ui.add_provider_type, None)
                                                } else {
                                                    setup::suggested_account_name(&self.setup_ui.add_provider_type, Some(handle))
                                                };
                                                self.setup_ui.add_remote_name = self.pick_unique_nickname(&sugg);
                                            }
                                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                                submit_create = true;
                                            }
                                        }
                                        ui.end_row();
                                    }
                                });
                            if login_fields.iter().any(|s| s.is_password) {
                                ui.add_space(4.0);
                                ui.checkbox(&mut self.setup_ui.add_show_passwords, "Show passwords");
                            }
                        });
                    ui.add_space(8.0);
                } else if cur_is_oauth {
                    // Optional Custom Client ID / App Key drawer for OAuth providers (recommended for Google Drive!)
                    let is_drive = self.setup_ui.add_provider_type.eq_ignore_ascii_case("drive");
                    let toggle_lbl = if is_drive {
                        "Use My Own Client ID & Secret (Recommended for Google Drive)"
                    } else {
                        "Optional: Use My Own Client ID / App Key"
                    };
                    if ui
                        .checkbox(&mut self.setup_ui.show_custom_oauth, toggle_lbl)
                        .changed()
                        && self.setup_ui.show_custom_oauth
                    {
                        self.setup_ui.show_provider_guide = true;
                    }
                    if self.setup_ui.show_custom_oauth {
                        egui::Frame::none()
                            .fill(p.bg_chart)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(egui::Margin::same(10.0))
                            .show(ui, |ui| {
                                egui::Grid::new("oauth_custom_grid")
                                    .num_columns(2)
                                    .spacing([14.0, 5.0])
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("Client ID / App Key").size(12.0).color(p.text_secondary));
                                        let cid = self.setup_ui.add_form_values.entry("client_id".into()).or_default();
                                        ui.add(egui::TextEdit::singleline(cid).hint_text("Leave blank to use rclone default").desired_width(340.0));
                                        ui.end_row();

                                        ui.label(RichText::new("Client Secret").size(12.0).color(p.text_secondary));
                                        let csec = self.setup_ui.add_form_values.entry("client_secret".into()).or_default();
                                        ui.add(
                                            egui::TextEdit::singleline(csec)
                                                .password(!self.setup_ui.add_show_passwords)
                                                .hint_text("Paste secret matching your Client ID")
                                                .desired_width(340.0),
                                        );
                                        ui.end_row();
                                    });
                                ui.checkbox(&mut self.setup_ui.add_show_passwords, "Show secret");
                            });
                    }
                    ui.add_space(6.0);
                }

                let missing_required: bool = login_fields.iter().any(|s| {
                    s.required
                        && self
                            .setup_ui
                            .add_form_values
                            .get(&s.key)
                            .map(|v| v.trim().is_empty())
                            .unwrap_or(true)
                });
                let can_submit = !is_busy && !clean_nick.is_empty() && !nick_exists && !missing_required;

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Account / Mount Name:").strong());
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.setup_ui.add_remote_name)
                                .hint_text("e.g. Google_rahulraj")
                                .desired_width(185.0),
                        )
                        .changed()
                    {
                        self.setup_ui.add_name_user_edited = true;
                    }
                    let action_lbl = if cur_is_oauth {
                        format!("Sign In & Connect {}", self.setup_ui.add_provider_label)
                    } else {
                        format!("Connect {}", self.setup_ui.add_provider_label)
                    };
                    if ui
                        .add_enabled(
                            can_submit,
                            egui::Button::new(
                                RichText::new(action_lbl)
                                    .size(12.5)
                                    .strong()
                                    .color(if can_submit { p.text_on_accent } else { p.text_muted }),
                            )
                            .fill(if can_submit { p.accent_cyan } else { p.btn_inactive_bg }),
                        )
                        .clicked()
                    {
                        submit_create = true;
                    }
                    if ui
                        .button(if self.setup_ui.show_provider_guide {
                            "Hide Setup Guide"
                        } else {
                            "Need Help? Step-by-Step Guide"
                        })
                        .clicked()
                    {
                        self.setup_ui.show_provider_guide = !self.setup_ui.show_provider_guide;
                    }
                    if self.setup_ui.all_providers.is_empty() {
                        if ui.add_enabled(!is_busy, egui::Button::new("All 70+ Providers...")).clicked() {
                            let bin = rclone_bin.clone();
                            let conf = rclone_conf.clone();
                            let (tx, rx) = channel();
                            self.setup_ui.bg_rx = Some(rx);
                            self.setup_ui.bg_busy_label = Some("Loading full rclone provider catalog...".into());
                            std::thread::spawn(move || {
                                let res = setup::list_all_providers(&bin, &conf).map_err(|e| e.to_string());
                                let _ = tx.send(SetupBgEvent::ProvidersLoaded(res));
                            });
                        }
                    }
                });

                if nick_exists {
                    ui.label(
                        RichText::new(format!(
                            "An account named '{}' already exists. Choose a unique nickname or use Update Login / Reconnect in Step 2 above.",
                            clean_nick
                        ))
                        .size(11.5)
                        .color(p.accent_coral),
                    );
                } else if missing_required {
                    ui.label(
                        RichText::new("Fill in all required fields (*) above to enable Connect.")
                            .size(11.5)
                            .color(p.accent_amber),
                    );
                }

                if submit_create && can_submit {
                    let bin = rclone_bin.clone();
                    let conf = rclone_conf.clone();
                    let name = clean_nick.clone();
                    let ptype = self.setup_ui.add_provider_type.clone();
                    let plbl = self.setup_ui.add_provider_label.clone();
                    let mut params = BTreeMap::new();
                    if cur_is_oauth {
                        if self.setup_ui.show_custom_oauth {
                            for k in ["client_id", "client_secret"] {
                                if let Some(v) = self.setup_ui.add_form_values.get(k) {
                                    if !v.trim().is_empty() {
                                        params.insert(k.to_string(), v.trim().to_string());
                                    }
                                }
                            }
                        }
                    } else {
                        for spec in &login_fields {
                            if let Some(v) = self.setup_ui.add_form_values.get(&spec.key) {
                                if !v.trim().is_empty() {
                                    params.insert(spec.key.clone(), v.trim().to_string());
                                }
                            }
                        }
                    }
                    let cancel = self.setup_ui.bg_cancel_pid.clone();
                    self.setup_ui.wizard_active = true;
                    self.setup_ui.wizard_is_reconnect = false;
                    self.setup_ui.wizard_created_new_stub = true;
                    self.setup_ui.wizard_remote_name = name.clone();
                    self.setup_ui.wizard_provider_type = ptype.clone();
                    self.setup_ui.wizard_provider_label = plbl;
                    self.setup_ui.wizard_prompt = None;
                    let (tx, rx) = channel();
                    self.setup_ui.bg_rx = Some(rx);
                    self.setup_ui.bg_busy_label = Some(if cur_is_oauth {
                        format!("Starting browser setup for '{}'...", name)
                    } else {
                        format!("Connecting '{}' and verifying login...", name)
                    });
                    std::thread::spawn(move || {
                        let res = setup::wizard_start_create(&bin, &conf, &name, &ptype, &params, &cancel)
                            .map_err(|e| e.to_string());
                        let _ = tx.send(SetupBgEvent::WizardStep(res));
                    });
                }

                // Built-In Newbie Step-by-Step Provider Guide Card
                if self.setup_ui.show_provider_guide {
                    let guide = setup::provider_setup_guide(&self.setup_ui.add_provider_type);
                    ui.add_space(8.0);
                    egui::Frame::none()
                        .fill(p.bg_toast)
                        .stroke(Stroke::new(1.0_f32, p.accent_cyan))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(egui::Margin::same(12.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("How to Set Up {} (Beginner Guide)", self.setup_ui.add_provider_label))
                                    .size(13.0)
                                    .strong()
                                    .color(p.accent_cyan),
                            );
                            ui.add(egui::Label::new(RichText::new(guide.summary).size(11.5).color(p.text_secondary)).wrap());
                            ui.add_space(5.0);
                            for step in guide.steps {
                                ui.add(egui::Label::new(RichText::new(*step).size(11.5).color(p.text_primary)).wrap());
                            }
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                for lnk in guide.links {
                                    if ui.small_button(lnk.label).clicked() {
                                        open_path_in_shell(lnk.url);
                                    }
                                }
                                for snip in guide.snippets {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new(snip.button_label).size(11.0).strong().color(p.text_on_accent))
                                                .fill(p.accent_emerald),
                                        )
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(snip.value.to_string());
                                        self.set_toast(ToastKind::Success, format!("Copied: {}", snip.value));
                                    }
                                }
                                if ui.small_button("Open Full Visual Guide ↗").clicked() {
                                    open_path_in_shell(&format!("{}{}", URL_DOCS, guide.user_guide_anchor));
                                }
                            });
                        });
                }

                if !self.setup_ui.all_providers.is_empty() {
                    ui.add_space(6.0);
                    let mut picked_cat: Option<(String, String)> = None;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Search 70+ providers:").size(12.0).color(p.text_muted));
                        ui.add(egui::TextEdit::singleline(&mut self.setup_ui.provider_search).desired_width(180.0));
                        let q = self.setup_ui.provider_search.trim().to_ascii_lowercase();
                        egui::ComboBox::from_id_salt("all_providers_combo")
                            .width(300.0)
                            .selected_text(&self.setup_ui.add_provider_label)
                            .show_ui(ui, |ui| {
                                for prov in &self.setup_ui.all_providers {
                                    if !q.is_empty()
                                        && !prov.description.to_ascii_lowercase().contains(&q)
                                        && !prov.prefix.to_ascii_lowercase().contains(&q)
                                    {
                                        continue;
                                    }
                                    let lbl = format!("{} ({})", prov.description, prov.prefix);
                                    if ui.selectable_label(self.setup_ui.add_provider_type == prov.prefix, lbl).clicked() {
                                        picked_cat = Some((prov.prefix.clone(), prov.description.clone()));
                                    }
                                }
                            });
                    });
                    if let Some((pref, desc)) = picked_cat {
                        self.setup_ui.add_provider_type = pref.clone();
                        self.setup_ui.add_provider_label = desc;
                        self.setup_ui.add_name_user_edited = false;
                        let sugg = setup::suggested_account_name(&pref, None);
                        self.setup_ui.add_remote_name = self.pick_unique_nickname(&sugg);
                        self.seed_add_form_defaults(&pref);
                        self.setup_ui.show_custom_oauth = false;
                    }
                }
            }
        });

        ui.add_space(10.0);

        // STEP 4: Multi-Account Folder Mapping Strategy (also configurable in Smart Sync & Folders)
        let mapping_mode = self.snap.config.bisync.mapping_mode;
        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                pill(ui, "Step 4", p.accent_amber, p.is_dark);
                ui.label(RichText::new("Offline Folder Mapping Strategy").size(15.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Manage Offline Folders →").clicked() {
                        self.tab = Tab::SmartSync;
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if filter_chip_button(
                    ui,
                    "Separate Folders per Account",
                    mapping_mode == FolderMappingMode::PerRemote,
                    p.accent_emerald,
                    p,
                )
                .clicked()
                    && mapping_mode != FolderMappingMode::PerRemote
                {
                    self.dispatch(UiAction::SetFolderMappingMode(FolderMappingMode::PerRemote), true);
                }
                if filter_chip_button(
                    ui,
                    "Mirror Same Folders Across All Accounts",
                    mapping_mode == FolderMappingMode::MirrorAll,
                    p.accent_violet,
                    p,
                )
                .clicked()
                    && mapping_mode != FolderMappingMode::MirrorAll
                {
                    self.dispatch(UiAction::SetFolderMappingMode(FolderMappingMode::MirrorAll), true);
                }
            });
            ui.add_space(4.0);
            let strat_desc = match mapping_mode {
                FolderMappingMode::PerRemote => "Each account syncs its own chosen offline folders independently (or assign specific folders to 'All Remotes').",
                FolderMappingMode::MirrorAll => "Every offline folder in Smart Sync is mirrored identically across all accounts with Offline Sync enabled.",
            };
            ui.label(RichText::new(strat_desc).size(11.5).color(p.text_muted));
            if !self.setup_ui.remotes_draft.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for r in &self.setup_ui.remotes_draft {
                        let cnt = self.snap.config.count_offline_folders_for_remote(&r.name);
                        let lbl = if !r.sync_enabled {
                            format!("{}: Offline Sync off", r.name)
                        } else {
                            format!("{}: {} folder{}", r.name, cnt, if cnt == 1 { "" } else { "s" })
                        };
                        pill(ui, &lbl, if cnt > 0 { p.accent_cyan } else { p.text_muted }, p.is_dark);
                    }
                });
            }
        });
    }

    fn render_telemetry(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        ui.label(RichText::new("SSD Temperature & Disk Throughput History").size(22.0).strong());
        ui.label(
            RichText::new("Optional in-RAM live recorder (OFF by default). Uses ~34 KB RAM, 0 extra disk I/O, and stops repainting when minimized to tray.")
                .size(12.5)
                .color(p.text_muted),
        );
        ui.add_space(12.0);

        let st = &self.snap.state;
        let mut recording = st.record_telemetry;
        let sample_secs = st.history_sample_secs;
        let samples: Vec<_> = st.history.iter().cloned().collect();
        let policy = st.thermal_policy;
        let latest_r = st.latest_thermal.clone();
        let live_r = st.live_read_mb_s;
        let live_w = st.live_write_mb_s;

        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let rec_changed = ui
                    .checkbox(&mut recording, RichText::new("Record Live History").strong().size(14.0))
                    .changed();
                if rec_changed {
                    self.dispatch(
                        UiAction::SetTelemetryRecording {
                            enabled: recording,
                            sample_secs,
                        },
                        true,
                    );
                }

                ui.add_space(16.0);
                ui.label(RichText::new("Sample every:").color(p.text_muted));
                for secs in [5u64, 15, 30] {
                    if filter_chip_button(ui, &format!("{}s", secs), sample_secs == secs, p.accent_cyan, p).clicked() {
                        self.dispatch(
                            UiAction::SetTelemetryRecording {
                                enabled: recording,
                                sample_secs: secs,
                            },
                            true,
                        );
                    }
                }

                ui.add_space(16.0);
                if ui.button("Clear History").clicked() {
                    self.dispatch(UiAction::ClearHistory, false);
                }
                if ui.button("Export CSV").clicked() {
                    let out_path = export_csv_dir().join(format!(
                        "cloudstream_telemetry_{}.csv",
                        Local::now().format("%Y%m%d_%H%M%S")
                    ));
                    let mut csv = String::from("timestamp_local,composite_c,peak_controller_c,read_mb_s,write_mb_s\n");
                    for s in &samples {
                        csv.push_str(&format!(
                            "{},{},{},{:.2},{:.2}\n",
                            s.timestamp_utc.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S"),
                            s.composite_temp_c,
                            s.peak_temp_c,
                            s.read_mb_s,
                            s.write_mb_s
                        ));
                    }
                    match std::fs::write(&out_path, csv) {
                        Ok(()) => self.set_toast(ToastKind::Success, format!("Exported {} samples to {}", samples.len(), out_path.display())),
                        Err(e) => self.set_toast(ToastKind::Error, format!("CSV export failed: {}", e)),
                    }
                }
            });

            ui.add_space(8.0);
            let t_txt = latest_r
                .as_ref()
                .map(|r| r.summary_line())
                .unwrap_or_else(|| "SSD Telemetry: Standby (enable optional SSD Sensor Helper for live temps)".into());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(t_txt).size(12.5).color(if latest_r.is_some() { p.accent_cyan } else { p.accent_amber }));
                #[cfg(windows)]
                if latest_r.is_none() {
                    let is_busy = self.setup_ui.bg_rx.is_some();
                    if ui
                        .add_enabled(
                            !is_busy,
                            egui::Button::new(RichText::new("Enable Helper (1-Click)").size(11.5).strong().color(p.text_on_accent))
                                .fill(p.accent_cyan),
                        )
                        .clicked()
                    {
                        self.trigger_thermal_helper_install();
                    }
                }
            });
            if recording && latest_r.is_none() {
                ui.label(
                    RichText::new("Recording is ON, but no SSD sensor is active yet — enable the helper above to plot samples.")
                        .size(11.5)
                        .color(p.accent_amber),
                );
            }
            ui.label(
                RichText::new(format!(
                    "Live Throughput: Read {:.2} MB/s  •  Write {:.2} MB/s  •  Samples: {}",
                    live_r,
                    live_w,
                    samples.len()
                ))
                .size(12.0)
                .color(p.text_muted),
            );
        });

        ui.add_space(12.0);

        // Dual-Panel Vector Chart
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Temperature (°C)").strong().color(p.text_primary));
                ui.add_space(12.0);
                ui.label(RichText::new("■ Peak / Controller").size(12.0).color(p.accent_amber));
                ui.label(RichText::new("■ NAND / Composite").size(12.0).color(p.accent_cyan));
                if let Some((soft, pause, _)) = policy.thresholds() {
                    ui.label(
                        RichText::new(format!("■ Soft {}°C / Pause {}°C", soft, pause))
                            .size(12.0)
                            .color(p.accent_coral),
                    );
                }
            });
            ui.add_space(6.0);
            draw_temp_chart(ui, &samples, policy.thresholds(), p);

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Disk Throughput (MB/s)").strong().color(p.text_primary));
                ui.add_space(12.0);
                ui.label(RichText::new("■ Read MB/s").size(12.0).color(p.accent_emerald));
                ui.label(RichText::new("■ Write MB/s").size(12.0).color(p.accent_violet));
            });
            ui.add_space(6.0);
            draw_throughput_chart(ui, &samples, p);
        });
    }

    fn render_smart_sync(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        ui.label(RichText::new("Smart Sync & Offline Folders").size(22.0).strong());
        ui.label(
            RichText::new("Passive OS kernel watcher promotes active folders to Tier 0 (Hot) and cools idle archives down automatically — 0% idle disk scanning.")
                .size(12.5)
                .color(p.text_muted),
        );
        ui.add_space(12.0);

        let mode = self.snap.state.sync_mode;
        let mapping_mode = self.snap.config.bisync.mapping_mode;

        // 1. Unmistakable Segmented Mode Toggle Card + Multi-Remote Mapping Toggle
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Sync Mode:").size(13.5).strong());
                ui.add_space(4.0);
                if mode_toggle_button(ui, "Smart Sync (Adaptive Tiers)", mode == SyncMode::Smart, p).clicked() {
                    if mode != SyncMode::Smart {
                        self.tier_filter = TierFilter::All;
                        self.dispatch(UiAction::SetSyncMode(SyncMode::Smart), true);
                    }
                }
                if mode_toggle_button(ui, "Scheduled Sync (Fixed Tiers)", mode == SyncMode::Scheduled, p).clicked() {
                    if mode != SyncMode::Scheduled {
                        self.tier_filter = TierFilter::All;
                        self.dispatch(UiAction::SetSyncMode(SyncMode::Scheduled), true);
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Multi-Remote:").size(12.5).strong().color(p.text_muted));
                if filter_chip_button(
                    ui,
                    "Separate Folders per Remote",
                    mapping_mode == FolderMappingMode::PerRemote,
                    p.accent_emerald,
                    p,
                )
                .clicked()
                    && mapping_mode != FolderMappingMode::PerRemote
                {
                    self.dispatch(UiAction::SetFolderMappingMode(FolderMappingMode::PerRemote), true);
                }
                if filter_chip_button(
                    ui,
                    "Mirror Folders to All Active Remotes",
                    mapping_mode == FolderMappingMode::MirrorAll,
                    p.accent_violet,
                    p,
                )
                .clicked()
                    && mapping_mode != FolderMappingMode::MirrorAll
                {
                    self.dispatch(UiAction::SetFolderMappingMode(FolderMappingMode::MirrorAll), true);
                }
            });
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                let mut delta_on = self.snap.config.smart_sync.cloud_delta_enabled;
                if ui
                    .checkbox(&mut delta_on, "Cloud Change Alerts (Delta Watch)")
                    .on_hover_text("Polls OneDrive / Google Drive / Dropbox cursor APIs (~1 KB every 2 min) to pull cloud edits quickly and skip redundant bisync scans when nothing changed.")
                    .changed()
                {
                    self.dispatch(UiAction::SetCloudDeltaEnabled(delta_on), true);
                }
                if self.snap.config.smart_sync.cloud_delta_enabled {
                    let active = &self.snap.state.cloud_delta_active_remotes;
                    let skipped = self.snap.state.cloud_delta_skipped;
                    let triggers = self.snap.state.cloud_delta_triggers;
                    if !active.is_empty() {
                        let mut txt = format!(
                            "Delta Active ({}) · {} idle scan{} skipped",
                            active.join(", "),
                            skipped,
                            if skipped == 1 { "" } else { "s" }
                        );
                        if triggers > 0 {
                            txt.push_str(&format!(" · {} cloud pull{}", triggers, if triggers == 1 { "" } else { "s" }));
                        }
                        pill(ui, &txt, p.accent_emerald, p.is_dark);
                    } else {
                        pill(ui, "Delta Initializing...", p.accent_amber, p.is_dark);
                    }
                }
            });
            ui.add_space(5.0);
            let mode_desc = match (mode, mapping_mode) {
                (SyncMode::Smart, FolderMappingMode::PerRemote) => "Smart Sync adapts intervals automatically. Each folder syncs to its assigned remote (or pick 'All Remotes (Mirror)' per folder).",
                (SyncMode::Smart, FolderMappingMode::MirrorAll) => "Smart Sync adapts intervals automatically and mirrors every folder below across all sync-enabled cloud accounts.",
                (SyncMode::Scheduled, FolderMappingMode::PerRemote) => "Scheduled Sync runs fixed intervals per tier. Each folder syncs to its assigned remote (or 'All Remotes (Mirror)').",
                (SyncMode::Scheduled, FolderMappingMode::MirrorAll) => "Scheduled Sync runs fixed intervals and mirrors every folder below across all sync-enabled cloud accounts.",
            };
            ui.label(RichText::new(mode_desc).size(11.5).color(p.text_muted));
        });

        ui.add_space(10.0);

        // 2. Inline Schedule Editor Card (adapts to Active Mode — saves live!)
        card_frame(p).show(ui, |ui| {
            match mode {
                SyncMode::Smart => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Smart Sync Tier Intervals & Activity Windows").size(14.5).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let dirty = self.smart_dirty;
                            if ui
                                .add_enabled(
                                    dirty,
                                    egui::Button::new(
                                        RichText::new(if dirty { "Save Smart Schedule *" } else { "Schedule Saved" })
                                            .size(12.0)
                                            .strong()
                                            .color(if dirty { p.text_on_accent } else { p.text_muted }),
                                    )
                                    .fill(if dirty { p.accent_cyan } else { p.btn_inactive_bg }),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                let d = self.smart_draft.clone();
                                self.smart_dirty = false;
                                self.dispatch(
                                    UiAction::UpdateSmartSchedule {
                                        tier0_minutes: d.tier0_minutes,
                                        tier1_minutes: d.tier1_minutes,
                                        tier2_minutes: d.tier2_minutes,
                                        tier3_minutes: d.tier3_minutes,
                                        hot_window_hours: d.hot_window_hours,
                                        warm_window_hours: d.warm_window_hours,
                                        cool_window_days: d.cool_window_days,
                                    },
                                    true,
                                );
                            }
                            if self.smart_dirty {
                                if ui.button("Reset").clicked() {
                                    self.smart_draft = self.snap.config.smart_sync.clone();
                                    self.smart_dirty = false;
                                }
                            }
                        });
                    });
                    ui.add_space(8.0);
                    egui::Grid::new("smart_schedule_grid")
                        .num_columns(4)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Tier").size(12.0).strong().color(p.text_muted));
                            ui.label(RichText::new("Sync Every (min)").size(12.0).strong().color(p.text_muted));
                            ui.label(RichText::new("Auto-Tier Window").size(12.0).strong().color(p.text_muted));
                            ui.label(RichText::new("Purpose").size(12.0).strong().color(p.text_muted));
                            ui.end_row();

                            // Tier 0
                            pill(ui, "Tier 0 (Hot)", p.accent_coral, p.is_dark);
                            if ui.add(egui::DragValue::new(&mut self.smart_draft.tier0_minutes).range(1..=120).suffix(" min")).changed() {
                                if self.smart_draft.tier1_minutes < self.smart_draft.tier0_minutes {
                                    self.smart_draft.tier1_minutes = self.smart_draft.tier0_minutes;
                                }
                                if self.smart_draft.tier2_minutes < self.smart_draft.tier1_minutes {
                                    self.smart_draft.tier2_minutes = self.smart_draft.tier1_minutes;
                                }
                                if self.smart_draft.tier3_minutes < self.smart_draft.tier2_minutes {
                                    self.smart_draft.tier3_minutes = self.smart_draft.tier2_minutes;
                                }
                                self.smart_dirty = true;
                            }
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Edited within").size(12.0).color(p.text_muted));
                                if ui.add(egui::DragValue::new(&mut self.smart_draft.hot_window_hours).range(1..=72).suffix(" hrs")).changed() {
                                    if self.smart_draft.warm_window_hours < self.smart_draft.hot_window_hours {
                                        self.smart_draft.warm_window_hours = self.smart_draft.hot_window_hours;
                                    }
                                    self.smart_dirty = true;
                                }
                            });
                            ui.label(RichText::new("Files you are actively editing right now").size(11.5).color(p.text_muted));
                            ui.end_row();

                            // Tier 1
                            pill(ui, "Tier 1 (Warm)", p.accent_amber, p.is_dark);
                            let t1_min = self.smart_draft.tier0_minutes.max(5);
                            if ui.add(egui::DragValue::new(&mut self.smart_draft.tier1_minutes).range(t1_min..=360).suffix(" min")).changed() {
                                if self.smart_draft.tier2_minutes < self.smart_draft.tier1_minutes {
                                    self.smart_draft.tier2_minutes = self.smart_draft.tier1_minutes;
                                }
                                if self.smart_draft.tier3_minutes < self.smart_draft.tier2_minutes {
                                    self.smart_draft.tier3_minutes = self.smart_draft.tier2_minutes;
                                }
                                self.smart_dirty = true;
                            }
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Edited within").size(12.0).color(p.text_muted));
                                let w_min = self.smart_draft.hot_window_hours.max(2);
                                if ui.add(egui::DragValue::new(&mut self.smart_draft.warm_window_hours).range(w_min..=336).suffix(" hrs")).changed() {
                                    let min_days = (self.smart_draft.warm_window_hours + 23) / 24;
                                    if self.smart_draft.cool_window_days < min_days {
                                        self.smart_draft.cool_window_days = min_days;
                                    }
                                    self.smart_dirty = true;
                                }
                            });
                            ui.label(RichText::new("Recent daily & weekly work").size(11.5).color(p.text_muted));
                            ui.end_row();

                            // Tier 2
                            pill(ui, "Tier 2 (Cool)", p.accent_cyan, p.is_dark);
                            let t2_min = self.smart_draft.tier1_minutes.max(15);
                            if ui.add(egui::DragValue::new(&mut self.smart_draft.tier2_minutes).range(t2_min..=1440).suffix(" min")).changed() {
                                if self.smart_draft.tier3_minutes < self.smart_draft.tier2_minutes {
                                    self.smart_draft.tier3_minutes = self.smart_draft.tier2_minutes;
                                }
                                self.smart_dirty = true;
                            }
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Edited within").size(12.0).color(p.text_muted));
                                let d_min = ((self.smart_draft.warm_window_hours + 23) / 24).max(1);
                                if ui.add(egui::DragValue::new(&mut self.smart_draft.cool_window_days).range(d_min..=180).suffix(" days")).changed() {
                                    self.smart_dirty = true;
                                }
                            });
                            ui.label(RichText::new("Occasional folders & default for untouched folders").size(11.5).color(p.text_muted));
                            ui.end_row();

                            // Tier 3
                            pill(ui, "Tier 3 (Cold)", p.text_muted, p.is_dark);
                            let t3_min = self.smart_draft.tier2_minutes.max(60);
                            if ui.add(egui::DragValue::new(&mut self.smart_draft.tier3_minutes).range(t3_min..=4320).suffix(" min")).changed() {
                                self.smart_dirty = true;
                            }
                            ui.label(
                                RichText::new(format!("> {} days idle", self.smart_draft.cool_window_days))
                                    .size(12.0)
                                    .color(p.text_muted),
                            );
                            ui.label(RichText::new("Quiet archives (minimal SSD wakeups)").size(11.5).color(p.text_muted));
                            ui.end_row();
                        });
                }
                SyncMode::Scheduled => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Fixed Tier Schedules (Scheduled Sync)").size(14.5).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let dirty = self.fixed_dirty;
                            if ui
                                .add_enabled(
                                    dirty,
                                    egui::Button::new(
                                        RichText::new(if dirty { "Save Fixed Schedule *" } else { "Schedule Saved" })
                                            .size(12.0)
                                            .strong()
                                            .color(if dirty { p.text_on_accent } else { p.text_muted }),
                                    )
                                    .fill(if dirty { p.accent_cyan } else { p.btn_inactive_bg }),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                let tiers = self.fixed_tiers_draft.clone();
                                self.fixed_dirty = false;
                                self.dispatch(UiAction::UpdateFixedTiers { tiers }, true);
                            }
                            if ui.button("+ Add Tier").clicked() {
                                let n = self.fixed_tiers_draft.len() + 1;
                                self.fixed_tiers_draft.push(BisyncTier {
                                    name: format!("tier{}", n),
                                    interval_minutes: 60,
                                    folders: Vec::new(),
                                });
                                self.fixed_dirty = true;
                            }
                            if self.fixed_dirty {
                                if ui.button("Reset").clicked() {
                                    self.fixed_tiers_draft = self.snap.config.bisync.tiers.clone();
                                    self.fixed_dirty = false;
                                }
                            }
                        });
                    });
                    ui.add_space(8.0);
                    let mut remove_idx: Option<usize> = None;
                    let tier_count = self.fixed_tiers_draft.len();
                    egui::Grid::new("fixed_schedule_grid")
                        .num_columns(4)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Tier Name").size(12.0).strong().color(p.text_muted));
                            ui.label(RichText::new("Sync Every (min)").size(12.0).strong().color(p.text_muted));
                            ui.label(RichText::new("Assigned Folders").size(12.0).strong().color(p.text_muted));
                            ui.label(RichText::new("Actions").size(12.0).strong().color(p.text_muted));
                            ui.end_row();

                            for (idx, t) in self.fixed_tiers_draft.iter_mut().enumerate() {
                                if ui.add(egui::TextEdit::singleline(&mut t.name).desired_width(120.0)).changed() {
                                    self.fixed_dirty = true;
                                }
                                if ui.add(egui::DragValue::new(&mut t.interval_minutes).range(5..=4320).suffix(" min")).changed() {
                                    self.fixed_dirty = true;
                                }
                                ui.label(
                                    RichText::new(format!("{} folder{}", t.folders.len(), if t.folders.len() == 1 { "" } else { "s" }))
                                        .size(12.0)
                                        .color(p.text_muted),
                                );
                                let can_delete = tier_count > 1 && t.folders.is_empty();
                                if ui
                                    .add_enabled(can_delete, egui::Button::new("Remove").small())
                                    .on_disabled_hover_text("Move all folders out of this tier first to remove it.")
                                    .clicked()
                                {
                                    remove_idx = Some(idx);
                                }
                                ui.end_row();
                            }
                        });
                    if let Some(idx) = remove_idx {
                        self.fixed_tiers_draft.remove(idx);
                        self.fixed_dirty = true;
                    }
                }
            }
        });

        ui.add_space(10.0);

        // 3. Add Remote Folder Card (mode-aware selector + Cloud Folder Browser!)
        let cfg_snap = self.snap.config.clone();
        let remote_names: Vec<String> = cfg_snap.remotes.iter().map(|r| r.name.clone()).collect();
        if self.new_folder_tier >= cfg_snap.bisync.tiers.len() {
            self.new_folder_tier = 0;
        }
        if self.new_folder_remote != "*"
            && !remote_names.iter().any(|n| n.eq_ignore_ascii_case(&self.new_folder_remote))
        {
            self.new_folder_remote = remote_names.first().cloned().unwrap_or_else(|| "*".into());
        }
        let mut req_browse_subpath: Option<(String, String)> = None;
        let mut req_add_folder = false;
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Add Remote Folder:").strong());
                let path_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.new_folder_input)
                        .hint_text("e.g. Documents/ActiveProject")
                        .desired_width(210.0),
                );
                if path_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    req_add_folder = true;
                }
                let browse_target = if self.new_folder_remote == "*" {
                    remote_names.first().cloned().unwrap_or_default()
                } else {
                    self.new_folder_remote.clone()
                };
                if ui
                    .add_enabled(
                        !browse_target.is_empty() && !self.browse_loading,
                        egui::Button::new("Browse Cloud..."),
                    )
                    .on_hover_text("Pick an existing folder directly from your cloud account (no typing typos!)")
                    .clicked()
                {
                    if self.browse_open && self.browse_remote.eq_ignore_ascii_case(&browse_target) {
                        self.browse_open = false;
                    } else {
                        self.browse_open = true;
                        req_browse_subpath = Some((browse_target, String::new()));
                    }
                }
                let label_for_remote = |rn: &str| -> String {
                    cfg_snap
                        .remotes
                        .iter()
                        .find(|r| r.name.eq_ignore_ascii_case(rn))
                        .map(|r| r.display_label())
                        .unwrap_or_else(|| rn.to_string())
                };
                let rem_disp = if self.new_folder_remote == "*" {
                    "All Remotes (Mirror)".to_string()
                } else {
                    label_for_remote(&self.new_folder_remote)
                };
                egui::ComboBox::from_id_salt("remote_select_add")
                    .selected_text(rem_disp)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.new_folder_remote, "*".into(), "All Remotes (Mirror)");
                        for rn in &remote_names {
                            let lbl = label_for_remote(rn);
                            ui.selectable_value(&mut self.new_folder_remote, rn.clone(), lbl);
                        }
                    });
                match mode {
                    SyncMode::Smart => {
                        let pin_lbl = match self.new_folder_smart_pin.as_deref() {
                            None => "Auto (Smart Adaptive)".into(),
                            Some("tier0") => "Pin: Tier 0 (Hot)".into(),
                            Some("tier1") => "Pin: Tier 1 (Warm)".into(),
                            Some("tier2") => "Pin: Tier 2 (Cool)".into(),
                            Some("tier3") => "Pin: Tier 3 (Cold)".into(),
                            Some(other) => other.to_string(),
                        };
                        egui::ComboBox::from_id_salt("smart_pin_add")
                            .selected_text(pin_lbl)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.new_folder_smart_pin, None, "Auto (Smart Adaptive)");
                                for opt in [
                                    SmartTier::Tier0Hot,
                                    SmartTier::Tier1Warm,
                                    SmartTier::Tier2Cool,
                                    SmartTier::Tier3Cold,
                                ] {
                                    ui.selectable_value(
                                        &mut self.new_folder_smart_pin,
                                        Some(opt.as_key().to_string()),
                                        format!("Pin: {}", opt.label()),
                                    );
                                }
                            });
                    }
                    SyncMode::Scheduled => {
                        let sel_name = cfg_snap
                            .bisync
                            .tiers
                            .get(self.new_folder_tier)
                            .map(|t| format!("{} ({}m)", t.name, t.interval_minutes))
                            .unwrap_or_else(|| "tier1".into());
                        egui::ComboBox::from_id_salt("tier_select_add")
                            .selected_text(sel_name)
                            .show_ui(ui, |ui| {
                                for (idx, t) in cfg_snap.bisync.tiers.iter().enumerate() {
                                    ui.selectable_value(
                                        &mut self.new_folder_tier,
                                        idx,
                                        format!("{} ({}m)", t.name, t.interval_minutes),
                                    );
                                }
                            });
                    }
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("+ Add Folder").strong().color(p.text_on_accent))
                            .fill(p.accent_cyan),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    req_add_folder = true;
                }
            });

            if req_add_folder {
                let clean = self.new_folder_input.trim().replace('\\', "/").trim_matches('/').to_string();
                if !clean.is_empty() {
                    let tier_idx = self.new_folder_tier;
                    let target = Some(self.new_folder_remote.clone());
                    let smart_pin = if mode == SyncMode::Smart {
                        self.new_folder_smart_pin.clone()
                    } else {
                        None
                    };
                    self.new_folder_input.clear();
                    self.browse_open = false;
                    self.dispatch(
                        UiAction::AddFolder {
                            folder: clean,
                            tier_idx,
                            remote_target: target,
                            smart_pin,
                        },
                        true,
                    );
                }
            }

            // Inline Cloud Folder Browser
            if self.browse_open {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Browsing '{}:/{}'",
                            self.browse_remote, self.browse_subpath
                        ))
                        .size(12.0)
                        .strong()
                        .color(p.accent_cyan),
                    );
                    if !self.browse_subpath.is_empty() && ui.small_button("Up").clicked() {
                        let parent = self
                            .browse_subpath
                            .rsplit_once('/')
                            .map(|(a, _)| a.to_string())
                            .unwrap_or_default();
                        req_browse_subpath = Some((self.browse_remote.clone(), parent));
                    }
                    if !self.browse_subpath.is_empty()
                        && ui
                            .add(
                                egui::Button::new(
                                    RichText::new("+ Sync This Folder Offline")
                                        .size(11.5)
                                        .strong()
                                        .color(p.text_on_accent),
                                )
                                .fill(p.accent_emerald),
                            )
                            .clicked()
                    {
                        let clean = self.browse_subpath.trim().replace('\\', "/").trim_matches('/').to_string();
                        if !clean.is_empty() {
                            let target = Some(self.new_folder_remote.clone());
                            let smart_pin = if mode == SyncMode::Smart {
                                self.new_folder_smart_pin.clone()
                            } else {
                                None
                            };
                            let tier_idx = self.new_folder_tier;
                            self.new_folder_input.clear();
                            self.browse_open = false;
                            self.dispatch(
                                UiAction::AddFolder {
                                    folder: clean,
                                    tier_idx,
                                    remote_target: target,
                                    smart_pin,
                                },
                                true,
                            );
                        }
                    }
                    if ui.small_button("Close").clicked() {
                        self.browse_open = false;
                    }
                });
                if self.browse_loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Listing cloud folders...").size(11.5).color(p.text_muted));
                    });
                } else if let Some(ref berr) = self.browse_error {
                    ui.label(RichText::new(berr).size(11.5).color(p.accent_coral));
                } else if self.browse_dirs.is_empty() {
                    ui.label(RichText::new("(No subfolders here)").size(11.5).color(p.text_muted));
                } else {
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .max_height(150.0)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                for dname in self.browse_dirs.clone() {
                                    let next_path = if self.browse_subpath.is_empty() {
                                        dname.clone()
                                    } else {
                                        format!("{}/{}", self.browse_subpath, dname)
                                    };
                                    if ui
                                        .button(format!("{}/", dname))
                                        .on_hover_text(format!("Click to open '{}'", next_path))
                                        .clicked()
                                    {
                                        self.new_folder_input = next_path.clone();
                                        req_browse_subpath = Some((self.browse_remote.clone(), next_path));
                                    }
                                }
                            });
                        });
                }
            }
        });
        if let Some((rem, sub)) = req_browse_subpath {
            let bin = self.setup_ui.prereq.rclone_path.clone();
            let conf = cfg_snap.rclone.config_path.clone();
            self.browse_loading = true;
            self.browse_error = None;
            let (tx, rx) = channel();
            self.setup_ui.bg_rx = Some(rx);
            std::thread::spawn(move || {
                let res = setup::list_remote_dirs(&bin, &conf, &rem, &sub).map_err(|e| e.to_string());
                let _ = tx.send(SetupBgEvent::BrowseDirsDone {
                    remote: rem,
                    subpath: sub,
                    result: res,
                });
            });
        }

        ui.add_space(10.0);

        // 4. Filterable Folder Table with Inline Tier Editing
        let temp_ledger = SmartActivityLedger {
            folders: self.snap.ledger_folders.clone(),
            dirty: false,
        };
        let all_folders = cfg_snap.all_offline_folders();

        let mut to_remove: Option<String> = None;
        let mut to_sync: Option<String> = None;
        let mut to_pin_smart: Option<(String, Option<String>)> = None;
        let mut to_move_fixed: Option<(String, usize)> = None;
        let mut to_set_remote: Option<(String, String)> = None;

        card_frame(p).show(ui, |ui| {
            // Tier Filter Bar + Remote Filter + Quick Search
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Filter:").size(12.0).strong().color(p.text_muted));
                if filter_chip_button(
                    ui,
                    &format!("All ({})", all_folders.len()),
                    self.tier_filter == TierFilter::All,
                    p.accent_cyan,
                    p,
                )
                .clicked()
                {
                    self.tier_filter = TierFilter::All;
                }

                match mode {
                    SyncMode::Smart => {
                        let tiers = [
                            (SmartTier::Tier0Hot, "Tier 0 Hot", p.accent_coral),
                            (SmartTier::Tier1Warm, "Tier 1 Warm", p.accent_amber),
                            (SmartTier::Tier2Cool, "Tier 2 Cool", p.accent_cyan),
                            (SmartTier::Tier3Cold, "Tier 3 Cold", p.text_muted),
                        ];
                        for (st_tier, lbl, col) in tiers {
                            let cnt = all_folders
                                .iter()
                                .filter(|f| temp_ledger.compute_tier(f, &cfg_snap.smart_sync) == st_tier)
                                .count();
                            if filter_chip_button(
                                ui,
                                &format!("{} ({})", lbl, cnt),
                                self.tier_filter == TierFilter::Smart(st_tier),
                                col,
                                p,
                            )
                            .clicked()
                            {
                                self.tier_filter = TierFilter::Smart(st_tier);
                            }
                        }
                    }
                    SyncMode::Scheduled => {
                        for (idx, t) in cfg_snap.bisync.tiers.iter().enumerate() {
                            if filter_chip_button(
                                ui,
                                &format!("{} ({})", t.name, t.folders.len()),
                                self.tier_filter == TierFilter::Fixed(idx),
                                p.accent_cyan,
                                p,
                            )
                            .clicked()
                            {
                                self.tier_filter = TierFilter::Fixed(idx);
                            }
                        }
                    }
                }

            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if remote_names.len() > 1 {
                    ui.label(RichText::new("Remote:").size(12.0).strong().color(p.text_muted));
                    let rf_lbl = match self.remote_filter.as_str() {
                        "all" => "All Remotes".to_string(),
                        "*" => "Mirrored".to_string(),
                        other => other.to_string(),
                    };
                    egui::ComboBox::from_id_salt("remote_filter_combo")
                        .width(120.0)
                        .selected_text(rf_lbl)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.remote_filter, "all".into(), "All Remotes");
                            ui.selectable_value(&mut self.remote_filter, "*".into(), "Mirrored (*)");
                            for rn in &remote_names {
                                ui.selectable_value(&mut self.remote_filter, rn.clone(), rn.clone());
                            }
                        });
                    ui.add_space(10.0);
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.folder_search)
                        .hint_text("Search folders...")
                        .desired_width(210.0),
                );
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            let search_q = self.folder_search.trim().to_ascii_lowercase();
            let filtered: Vec<String> = all_folders
                .into_iter()
                .filter(|folder| {
                    if !search_q.is_empty() && !folder.to_ascii_lowercase().contains(&search_q) {
                        return false;
                    }
                    if self.remote_filter != "all" {
                        let assigned = cfg_snap.assigned_remote_for(folder);
                        let matches_mirror = cfg_snap.bisync.mapping_mode == FolderMappingMode::MirrorAll
                            || assigned == "*";
                        if !matches_mirror && !assigned.eq_ignore_ascii_case(&self.remote_filter) {
                            return false;
                        }
                    }
                    match &self.tier_filter {
                        TierFilter::All => true,
                        TierFilter::Smart(t) => temp_ledger.compute_tier(folder, &cfg_snap.smart_sync) == *t,
                        TierFilter::Fixed(idx) => cfg_snap.fixed_tier_index_for(folder) == Some(*idx),
                    }
                })
                .collect();

            if filtered.is_empty() {
                ui.label(
                    RichText::new("No offline folders match the current tier/remote filter.")
                        .size(12.5)
                        .color(p.text_muted),
                );
            } else {
                egui::Grid::new("smart_sync_table")
                    .striped(true)
                    .spacing([10.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Folder").strong().color(p.text_muted));
                        ui.label(RichText::new("Remote").strong().color(p.text_muted));
                        ui.label(
                            RichText::new(if mode == SyncMode::Smart {
                                "Tier (Pin / Auto)"
                            } else {
                                "Fixed Tier"
                            })
                            .strong()
                            .color(p.text_muted),
                        );
                        ui.label(RichText::new("Interval").strong().color(p.text_muted));
                        ui.label(RichText::new("Last Modified").strong().color(p.text_muted));
                        ui.label(RichText::new("Last Synced").strong().color(p.text_muted));
                        ui.label(RichText::new("Actions").strong().color(p.text_muted));
                        ui.end_row();

                        for (row_idx, folder) in filtered.iter().enumerate() {
                            let entry = temp_ledger.folders.get(folder);
                            let last_mod = entry
                                .and_then(|e| e.last_modified_utc)
                                .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M").to_string())
                                .unwrap_or_else(|| "Never".into());
                            let last_sync = entry
                                .and_then(|e| e.last_synced_utc)
                                .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M").to_string())
                                .unwrap_or_else(|| "Pending".into());

                            let (_, raw_rel) = AppConfig::parse_folder_entry(folder);
                            let disp = if raw_rel.len() > 30 {
                                format!("...{}", &raw_rel[raw_rel.len() - 27..])
                            } else {
                                raw_rel.to_string()
                            };
                            ui.label(RichText::new(disp).size(12.5)).on_hover_text(folder);

                            if mapping_mode == FolderMappingMode::MirrorAll {
                                pill(ui, "All Remotes", p.accent_violet, p.is_dark);
                            } else {
                                let cur_rem = cfg_snap.assigned_remote_for(folder);
                                let rem_lbl = if cur_rem == "*" { "All (Mirror)" } else { &cur_rem };
                                egui::ComboBox::from_id_salt(("rem_row", row_idx))
                                    .width(96.0)
                                    .selected_text(RichText::new(rem_lbl).size(11.5).color(if cur_rem == "*" { p.accent_violet } else { p.accent_emerald }))
                                    .show_ui(ui, |ui| {
                                        if ui.selectable_label(cur_rem == "*", "All Remotes (Mirror)").clicked() && cur_rem != "*" {
                                            to_set_remote = Some((folder.clone(), "*".into()));
                                        }
                                        for rn in &remote_names {
                                            if ui.selectable_label(cur_rem.eq_ignore_ascii_case(rn), rn).clicked()
                                                && !cur_rem.eq_ignore_ascii_case(rn)
                                            {
                                                to_set_remote = Some((folder.clone(), rn.clone()));
                                            }
                                        }
                                    });
                            }

                            match mode {
                                SyncMode::Smart => {
                                    let tier = temp_ledger.compute_tier(folder, &cfg_snap.smart_sync);
                                    let mins = tier.interval_minutes(&cfg_snap.smart_sync);
                                    let pinned_key = cfg_snap.smart_sync.pinned_tier_key(folder).map(|s| s.to_string());
                                    let tcol = match tier {
                                        SmartTier::Tier0Hot => p.accent_coral,
                                        SmartTier::Tier1Warm => p.accent_amber,
                                        SmartTier::Tier2Cool => p.accent_cyan,
                                        SmartTier::Tier3Cold => p.text_muted,
                                    };
                                    let sel_lbl = if pinned_key.is_some() {
                                        format!("Pinned: {}", tier.label())
                                    } else {
                                        format!("Auto: {}", tier.label())
                                    };
                                    egui::ComboBox::from_id_salt(("smart_tier_row", row_idx))
                                        .width(158.0)
                                        .selected_text(RichText::new(sel_lbl).size(11.5).strong().color(tcol))
                                        .show_ui(ui, |ui| {
                                            if ui
                                                .selectable_label(pinned_key.is_none(), "Auto (Smart Adaptive)")
                                                .clicked()
                                            {
                                                to_pin_smart = Some((folder.clone(), None));
                                            }
                                            for opt in [
                                                SmartTier::Tier0Hot,
                                                SmartTier::Tier1Warm,
                                                SmartTier::Tier2Cool,
                                                SmartTier::Tier3Cold,
                                            ] {
                                                let k = opt.as_key();
                                                let is_sel = pinned_key.as_deref() == Some(k);
                                                if ui
                                                    .selectable_label(is_sel, format!("Pin: {}", opt.label()))
                                                    .clicked()
                                                {
                                                    to_pin_smart = Some((folder.clone(), Some(k.to_string())));
                                                }
                                            }
                                        });
                                    ui.label(format!("{}m", mins));
                                }
                                SyncMode::Scheduled => {
                                    let cur_idx = cfg_snap.fixed_tier_index_for(folder).unwrap_or(0);
                                    let cur_tier = cfg_snap.bisync.tiers.get(cur_idx);
                                    let sel_lbl = cur_tier
                                        .map(|t| t.name.clone())
                                        .unwrap_or_else(|| "tier1".into());
                                    let mins = cur_tier.map(|t| t.interval_minutes).unwrap_or(60);
                                    egui::ComboBox::from_id_salt(("fixed_tier_row", row_idx))
                                        .width(132.0)
                                        .selected_text(RichText::new(sel_lbl).size(12.0).strong().color(p.accent_cyan))
                                        .show_ui(ui, |ui| {
                                            for (t_idx, t) in cfg_snap.bisync.tiers.iter().enumerate() {
                                                if ui
                                                    .selectable_label(
                                                        cur_idx == t_idx,
                                                        format!("{} ({}m)", t.name, t.interval_minutes),
                                                    )
                                                    .clicked()
                                                    && cur_idx != t_idx
                                                {
                                                    to_move_fixed = Some((folder.clone(), t_idx));
                                                }
                                            }
                                        });
                                    ui.label(format!("{}m", mins));
                                }
                            }

                            ui.label(RichText::new(last_mod).size(12.0).color(p.text_muted));
                            ui.label(RichText::new(last_sync).size(12.0).color(p.text_muted));

                            ui.horizontal(|ui| {
                                if ui.small_button("Sync").clicked() {
                                    to_sync = Some(folder.clone());
                                }
                                if ui
                                    .small_button("Open")
                                    .on_hover_text("Open local offline folder")
                                    .clicked()
                                {
                                    if let Some((_, _, lp)) = cfg_snap.target_remotes_for_folder(folder).first() {
                                        let _ = std::fs::create_dir_all(lp);
                                        open_path_in_shell(&lp.to_string_lossy());
                                    }
                                }
                                let is_conf = self.confirm_remove_folder.as_deref() == Some(folder.as_str());
                                if is_conf {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("Remove").size(11.0).color(Color32::WHITE))
                                                .fill(p.accent_coral),
                                        )
                                        .clicked()
                                    {
                                        to_remove = Some(folder.clone());
                                        self.confirm_remove_folder = None;
                                    }
                                    if ui.small_button("Keep").clicked() {
                                        self.confirm_remove_folder = None;
                                    }
                                } else if ui
                                    .small_button("×")
                                    .on_hover_text("Remove from offline sync (cloud files are NOT deleted)")
                                    .clicked()
                                {
                                    self.confirm_remove_folder = Some(folder.clone());
                                }
                            });
                            ui.end_row();
                        }
                    });
            }
        });

        if let Some(f) = to_sync {
            self.dispatch(UiAction::SyncSingleFolder(f), true);
        }
        if let Some(rem) = to_remove {
            self.dispatch(UiAction::RemoveFolder { folder: rem }, true);
        }
        if let Some((folder, tier_key)) = to_pin_smart {
            self.dispatch(UiAction::SetFolderSmartPin { folder, tier_key }, true);
        }
        if let Some((folder, tier_idx)) = to_move_fixed {
            self.dispatch(UiAction::SetFolderFixedTier { folder, tier_idx }, true);
        }
        if let Some((folder, remote_target)) = to_set_remote {
            self.dispatch(UiAction::SetFolderRemote { folder, remote_target }, true);
        }
    }

    fn render_perf_thermal(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        ui.label(RichText::new("Decoupled Performance & Thermal Guard").size(22.0).strong());
        ui.label(
            RichText::new("Performance controls your speed while the SSD is cool. Thermal Guard operates independently and overrides speed ONLY if the SSD gets warm or hot.")
                .size(12.5)
                .color(p.text_muted),
        );
        ui.add_space(14.0);

        let st = self.snap.state.clone();
        let mut chosen_perf: Option<PerformanceProfile> = None;
        let mut chosen_pol: Option<ThermalPolicy> = None;

        ui.columns(2, |cols| {
            // Left: Performance Profile
            card_frame(p).show(&mut cols[0], |ui| {
                ui.label(RichText::new("Performance Profile (When Cool)").size(16.0).strong().color(p.accent_cyan));
                ui.add_space(10.0);

                let profiles = [
                    (PerformanceProfile::Quiet, "Quiet", "15 MB/s cap, 1 transfer — ultra-gentle background I/O"),
                    (PerformanceProfile::Normal, "Normal (Recommended)", "40 MB/s cap, 2 transfers — fast & cool"),
                    (PerformanceProfile::FullSpeed, "Full Speed", "Uncapped throughput, 4 transfers — maximum speed when SSD is cool"),
                ];
                for (prof, title, desc) in profiles {
                    let selected = st.performance == prof;
                    if ui.radio(selected, RichText::new(title).strong().size(14.0)).clicked() {
                        chosen_perf = Some(prof);
                    }
                    ui.indent(format!("perf_desc_{}", title), |ui| {
                        ui.add(egui::Label::new(RichText::new(desc).size(12.0).color(p.text_muted)).wrap());
                    });
                    ui.add_space(8.0);
                }
            });

            // Right: Thermal Guard Policy
            card_frame(p).show(&mut cols[1], |ui| {
                ui.label(RichText::new("Thermal Guard (Overrides Speed When Hot)").size(16.0).strong().color(p.accent_amber));
                ui.add_space(10.0);

                let policies = [
                    (ThermalPolicy::Conservative, "Conservative", "Soft-throttle 62°C  •  Pause 68°C  •  Resume 62°C"),
                    (ThermalPolicy::Balanced, "Balanced (Recommended)", "Soft-throttle 65°C  •  Pause 72°C  •  Resume 66°C"),
                    (ThermalPolicy::Relaxed, "Relaxed", "Soft-throttle 70°C  •  Pause 76°C  •  Resume 70°C"),
                    (ThermalPolicy::Off, "Off", "Disable thermal overrides (not recommended on thin laptops)"),
                ];
                for (pol, title, desc) in policies {
                    let selected = st.thermal_policy == pol;
                    if ui.radio(selected, RichText::new(title).strong().size(14.0)).clicked() {
                        chosen_pol = Some(pol);
                    }
                    ui.indent(format!("therm_desc_{}", title), |ui| {
                        ui.add(egui::Label::new(RichText::new(desc).size(12.0).color(p.text_muted)).wrap());
                    });
                    ui.add_space(8.0);
                }
            });
        });

        if let Some(prof) = chosen_perf {
            self.dispatch(UiAction::SetPerformance(prof), true);
        }
        if let Some(pol) = chosen_pol {
            self.dispatch(UiAction::SetThermalPolicy(pol), true);
        }

        ui.add_space(12.0);
        card_frame(p).show(ui, |ui| {
            let eff = match st.effective_speed() {
                Some((bw, tr)) => format!(
                    "Current Effective Speed: {} ({} transfer{})  —  Thermal State: {}",
                    if bw == "0" { "Uncapped" } else { bw },
                    tr,
                    if tr == 1 { "" } else { "s" },
                    st.thermal_override.label()
                ),
                None => format!("Current Effective Speed: PAUSED  —  {}", st.thermal_override.label()),
            };
            ui.label(RichText::new(eff).size(14.0).strong().color(p.accent_emerald));
        });
    }

    fn render_settings(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Settings").size(22.0).strong());
                ui.label(
                    RichText::new("Configure CloudStream directly below — no manual TOML editing required.")
                        .size(12.5)
                        .color(p.text_muted),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let dirty = self.settings_dirty;
                let save_lbl = if dirty {
                    "Save Settings *"
                } else {
                    "All Settings Saved"
                };
                if ui
                    .add_enabled(
                        dirty,
                        egui::Button::new(
                            RichText::new(save_lbl)
                                .size(13.0)
                                .strong()
                                .color(if dirty { p.text_on_accent } else { p.text_muted }),
                        )
                        .fill(if dirty { p.accent_cyan } else { p.btn_inactive_bg })
                        .min_size(Vec2::new(146.0, 32.0)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    let draft = self.settings_draft.clone();
                    self.settings_dirty = false;
                    self.dispatch(UiAction::SaveAppSettings(draft), true);
                }
                if self.settings_dirty {
                    if ui
                        .add(egui::Button::new("Discard").min_size(Vec2::new(76.0, 32.0)))
                        .clicked()
                    {
                        self.settings_draft = self.snap.config.clone();
                        self.settings_dirty = false;
                    }
                }
            });
        });

        ui.add_space(12.0);

        // Card 1: Startup & Virtual Cloud Mount (WinFsp / FUSE / NFS)
        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("General & Virtual Cloud Drive").size(15.0).strong());
                if self.snap.config.remotes.len() > 1 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Manage All Account Drives ↗").clicked() {
                            self.tab = Tab::SetupAccounts;
                        }
                    });
                }
            });
            if self.snap.config.remotes.len() > 1 {
                ui.label(
                    RichText::new("Drive letter & CFAPI below apply to your Primary account; VFS Cache Cap, Eviction Age, Read Chunk & Network Mode apply to all drives live.")
                        .size(11.5)
                        .color(p.text_muted),
                );
            }
            ui.add_space(8.0);

            let mut auto_start = self.startup_enabled;
            if ui
                .checkbox(&mut auto_start, "Start CloudStream automatically on login (minimized in tray)")
                .changed()
            {
                if auto_start {
                    match startup::enable_startup() {
                        Ok(c) => {
                            self.startup_enabled = true;
                            self.set_toast(ToastKind::Success, format!("Startup enabled: {}", c));
                        }
                        Err(e) => self.set_toast(ToastKind::Error, format!("Startup error: {}", e)),
                    }
                } else {
                    let _ = startup::disable_startup();
                    self.startup_enabled = false;
                    self.set_toast(ToastKind::Info, "Startup disabled.");
                }
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            let engine = winfsp::mount_engine_name();
            ui.horizontal(|ui| {
                if ui
                    .checkbox(
                        &mut self.settings_draft.winfsp.enabled,
                        RichText::new(format!("Enable {} Virtual Drive Mount", engine)).strong(),
                    )
                    .changed()
                {
                    self.settings_dirty = true;
                }
                if cfg!(windows) {
                    ui.add_space(12.0);
                    if ui
                        .checkbox(&mut self.settings_draft.winfsp.network_mode, "Network Mode (blocks Search/Defender crawl)")
                        .changed()
                    {
                        self.settings_dirty = true;
                    }
                }
            });
            ui.add_space(6.0);

            egui::Grid::new("settings_winfsp_grid")
                .num_columns(2)
                .spacing([16.0, 8.0])
                .show(ui, |ui| {
                    ui.label(RichText::new(if cfg!(windows) { "Drive Letter" } else { "Mount Directory" }).color(p.text_muted));
                    ui.horizontal(|ui| {
                        if ui.add(egui::TextEdit::singleline(&mut self.settings_draft.winfsp.drive_letter).desired_width(180.0)).changed() {
                            self.settings_dirty = true;
                        }
                        ui.add_space(12.0);
                        ui.label(RichText::new("Volume Name:").color(p.text_muted));
                        if ui.add(egui::TextEdit::singleline(&mut self.settings_draft.winfsp.volume_name).desired_width(160.0)).changed() {
                            if let Some(first) = self.settings_draft.remotes.first_mut() {
                                first.volume_name = self.settings_draft.winfsp.volume_name.clone();
                            }
                            self.settings_dirty = true;
                        }
                    });
                    ui.end_row();

                    ui.label(RichText::new("VFS Cache Cap").color(p.text_muted));
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(egui::TextEdit::singleline(&mut self.settings_draft.winfsp.vfs_cache_max_size).desired_width(80.0)).changed() {
                            self.settings_dirty = true;
                        }
                        for preset in ["512M", "1G", "2G", "5G", "10G"] {
                            let active = self.settings_draft.winfsp.vfs_cache_max_size.eq_ignore_ascii_case(preset);
                            if filter_chip_button(ui, preset, active, p.accent_cyan, p).clicked() {
                                self.settings_draft.winfsp.vfs_cache_max_size = preset.to_string();
                                self.settings_dirty = true;
                            }
                        }
                    });
                    ui.end_row();

                    ui.label(RichText::new("Cache Eviction Age").color(p.text_muted));
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(egui::TextEdit::singleline(&mut self.settings_draft.winfsp.vfs_cache_max_age).desired_width(80.0)).changed() {
                            self.settings_dirty = true;
                        }
                        for preset in ["30m", "1h", "6h", "24h"] {
                            let active = self.settings_draft.winfsp.vfs_cache_max_age.eq_ignore_ascii_case(preset);
                            if filter_chip_button(ui, preset, active, p.accent_cyan, p).clicked() {
                                self.settings_draft.winfsp.vfs_cache_max_age = preset.to_string();
                                self.settings_dirty = true;
                            }
                        }
                        ui.add_space(12.0);
                        ui.label(RichText::new("Read Chunk:").color(p.text_muted));
                        if ui.add(egui::TextEdit::singleline(&mut self.settings_draft.winfsp.vfs_read_chunk_size).desired_width(64.0)).changed() {
                            self.settings_dirty = true;
                        }
                    });
                    ui.end_row();
                });

            if !self.settings_draft.remotes.is_empty() {
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Account & Mount Names").size(13.5).strong());
                ui.label(
                    RichText::new("Customize how each linked account appears in File Explorer and CloudStream (e.g. Google_rahulraj, OneDrive_work). Saving reloads mounts live.")
                        .size(11.5)
                        .color(p.text_muted),
                );
                ui.add_space(6.0);
                egui::Grid::new("settings_account_names_grid")
                    .num_columns(3)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Account ID").size(11.5).strong().color(p.text_muted));
                        ui.label(RichText::new("Drive").size(11.5).strong().color(p.text_muted));
                        ui.label(RichText::new("Mount / Display Name").size(11.5).strong().color(p.text_muted));
                        ui.end_row();
                        let mut first_vol_updated: Option<String> = None;
                        for (idx, rem) in self.settings_draft.remotes.iter_mut().enumerate() {
                            ui.label(RichText::new(&rem.name).monospace().size(11.5).color(p.text_secondary));
                            ui.label(RichText::new(&rem.mount_target).size(11.5).color(p.text_muted));
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut rem.volume_name)
                                        .hint_text("e.g. Google_rahulraj")
                                        .desired_width(220.0),
                                )
                                .changed()
                            {
                                if idx == 0 {
                                    first_vol_updated = Some(rem.volume_name.clone());
                                }
                                self.settings_dirty = true;
                            }
                            ui.end_row();
                        }
                        if let Some(v) = first_vol_updated {
                            self.settings_draft.winfsp.volume_name = v;
                        }
                    });
            }
        });

        ui.add_space(10.0);

        // Card 2: CFAPI (Windows) + Offline Bisync + rclone Backend
        ui.columns(2, |cols| {
            card_frame(p).show(&mut cols[0], |ui| {
                ui.label(RichText::new("Offline Sync & CFAPI Sync Root").size(15.0).strong());
                ui.add_space(8.0);

                if ui
                    .checkbox(&mut self.settings_draft.bisync.enabled, RichText::new("Enable Offline Bisync Engine").strong())
                    .changed()
                {
                    self.settings_dirty = true;
                }
                ui.label(RichText::new("Offline Mirror Folder").size(11.5).color(p.text_muted));
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.settings_draft.bisync.offline_root)
                            .desired_width(ui.available_width() - 8.0),
                    )
                    .changed()
                {
                    self.settings_dirty = true;
                }

                ui.add_space(8.0);
                if ui
                    .checkbox(
                        &mut self.settings_draft.smart_sync.cloud_delta_enabled,
                        "Cloud Change Alerts (OneDrive / Google Drive / Dropbox)",
                    )
                    .changed()
                {
                    self.settings_dirty = true;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Poll every:").size(11.5).color(p.text_muted));
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.settings_draft.smart_sync.cloud_delta_poll_secs)
                                .range(30..=600)
                                .suffix("s"),
                        )
                        .changed()
                    {
                        self.settings_dirty = true;
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new("Safety full check:").size(11.5).color(p.text_muted));
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.settings_draft.smart_sync.safety_reconcile_hours)
                                .range(1..=72)
                                .suffix("h"),
                        )
                        .changed()
                    {
                        self.settings_dirty = true;
                    }
                });

                if cfg!(windows) {
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(8.0);

                    if ui
                        .checkbox(&mut self.settings_draft.cfapi.enabled, RichText::new("Enable Windows CFAPI Sync Root (Optional)").strong())
                        .changed()
                    {
                        self.settings_dirty = true;
                    }
                    ui.label(RichText::new("CFAPI Sync Root Folder").size(11.5).color(p.text_muted));
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.settings_draft.cfapi.sync_root_path)
                                .desired_width(ui.available_width() - 8.0),
                        )
                        .changed()
                    {
                        self.settings_dirty = true;
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .checkbox(&mut self.settings_draft.cfapi.upload_watcher_enabled, "Auto-upload saved files")
                            .changed()
                        {
                            self.settings_dirty = true;
                        }
                        ui.label(RichText::new("Debounce:").size(11.5).color(p.text_muted));
                        if ui
                            .add(egui::DragValue::new(&mut self.settings_draft.cfapi.upload_debounce_secs).range(2..=60).suffix("s"))
                            .changed()
                        {
                            self.settings_dirty = true;
                        }
                    });
                }
            });

            card_frame(p).show(&mut cols[1], |ui| {
                ui.label(RichText::new("rclone Backend & SSD Telemetry").size(15.0).strong());
                ui.add_space(8.0);

                egui::Grid::new("settings_rclone_grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("rclone Binary").size(12.0).color(p.text_muted));
                        if ui.add(egui::TextEdit::singleline(&mut self.settings_draft.rclone.binary_path).desired_width(220.0)).changed() {
                            self.settings_dirty = true;
                        }
                        ui.end_row();

                        ui.label(RichText::new("rclone.conf").size(12.0).color(p.text_muted));
                        if ui.add(egui::TextEdit::singleline(&mut self.settings_draft.rclone.config_path).desired_width(220.0)).changed() {
                            self.settings_dirty = true;
                        }
                        ui.end_row();

                        ui.label(RichText::new("rcd Local Port").size(12.0).color(p.text_muted));
                        if ui.add(egui::DragValue::new(&mut self.settings_draft.rclone.rcd_port).range(1024..=65500)).changed() {
                            self.settings_dirty = true;
                        }
                        ui.end_row();

                        ui.label(RichText::new("SSD Drive Index").size(12.0).color(p.text_muted));
                        ui.horizontal(|ui| {
                            if ui.add(egui::DragValue::new(&mut self.settings_draft.thermal.drive_index).range(0..=15)).changed() {
                                self.settings_dirty = true;
                            }
                            ui.add_space(8.0);
                            ui.label(RichText::new("Poll:").size(12.0).color(p.text_muted));
                            if ui.add(egui::DragValue::new(&mut self.settings_draft.thermal.poll_interval_secs).range(3..=120).suffix("s")).changed() {
                                self.settings_dirty = true;
                            }
                        });
                        ui.end_row();

                        ui.label(RichText::new("SSD Monitor").size(12.0).color(p.text_muted));
                        ui.vertical(|ui| {
                            egui::ComboBox::from_id_salt("ssd_monitor_method")
                                .selected_text(self.settings_draft.thermal.monitor_method.label())
                                .width(220.0)
                                .show_ui(ui, |ui| {
                                    for &m in ThermalMonitorMethod::all() {
                                        if ui
                                            .selectable_value(
                                                &mut self.settings_draft.thermal.monitor_method,
                                                m,
                                                m.label(),
                                            )
                                            .changed()
                                        {
                                            self.settings_dirty = true;
                                        }
                                    }
                                });
                            let detected_hint = self
                                .snap
                                .state
                                .latest_thermal
                                .as_ref()
                                .and_then(|r| match (&r.drive_model, &r.drive_bus) {
                                    (Some(m), Some(b)) => Some(format!("Detected: {} ({}) • {}", m, b, r.source)),
                                    _ => None,
                                })
                                .unwrap_or_else(|| "Auto detects NVMe / SATA / ATA / USB".into());
                            ui.label(RichText::new(detected_hint).size(10.5).color(p.text_muted));
                        });
                        ui.end_row();
                    });
            });
        });

        ui.add_space(10.0);

        // Secondary Advanced Section (Raw TOML as fallback only)
        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Advanced Configuration (Secondary)").size(13.0).strong());
                    ui.label(
                        RichText::new(format!("{}", self.cfg_path.display()))
                            .monospace()
                            .size(11.5)
                            .color(p.text_muted),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("Open cloudstream.toml (Advanced)")
                        .on_hover_text("Secondary power-user fallback to inspect or hand-edit the raw TOML file.")
                        .clicked()
                    {
                        open_path_in_shell(&self.cfg_path.to_string_lossy());
                    }
                });
            });
        });
    }

    fn render_logs(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        let logs: Vec<String> = self.snap.state.logs.iter().cloned().collect();
        let logs_dir = self.logs_dir.clone();

        ui.label(RichText::new("Activity Logs & Diagnostics").size(22.0).strong());
        ui.label(
            RichText::new("Inspect live CloudStream events plus on-disk mount, bisync, and rclone engine logs directly in-app.")
                .size(12.5)
                .color(p.text_muted),
        );
        ui.add_space(10.0);

        ui.horizontal_wrapped(|ui| {
            let tabs = [
                (LogViewTab::Live, "Live Activity"),
                (LogViewTab::Mount, "Mount Logs"),
                (LogViewTab::Bisync, "Bisync Log"),
                (LogViewTab::Rcd, "Engine (rcd)"),
            ];
            for (lt, lbl) in tabs {
                if mode_toggle_button(ui, lbl, self.log_tab == lt, p).clicked() && self.log_tab != lt {
                    self.log_tab = lt;
                    if lt != LogViewTab::Live {
                        self.reload_disk_log();
                    }
                }
            }
            ui.add_space(12.0);
            if self.log_tab != LogViewTab::Live && ui.button("Refresh").clicked() {
                self.reload_disk_log();
            }
            if ui
                .add(
                    egui::Button::new(RichText::new("Open Logs Folder").color(p.text_on_accent).strong())
                        .fill(p.accent_cyan),
                )
                .on_hover_text("Opens mount_*.log, bisync.log, and rcd.log folder")
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                let _ = std::fs::create_dir_all(&logs_dir);
                open_path_in_shell(&logs_dir.to_string_lossy());
            }
            if ui.button("Copy Shown").clicked() {
                let txt = if self.log_tab == LogViewTab::Live {
                    logs.join("\n")
                } else {
                    self.disk_log_content.clone()
                };
                ui.ctx().copy_text(txt);
                self.set_toast(ToastKind::Success, "Copied log output to clipboard.");
            }
            if self.log_tab == LogViewTab::Live && ui.button("Clear Live").clicked() {
                self.dispatch(UiAction::ClearLogs, false);
            }
        });

        ui.add_space(10.0);

        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                let title = match self.log_tab {
                    LogViewTab::Live => format!("Live Events ({})", logs.len()),
                    LogViewTab::Mount => "Virtual Drive Mount Logs (tail)".into(),
                    LogViewTab::Bisync => "Offline Bisync Log (tail)".into(),
                    LogViewTab::Rcd => "rclone rcd Log (tail)".into(),
                };
                ui.label(RichText::new(title).size(14.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let loc = if self.log_tab == LogViewTab::Live {
                        format!("Disk logs: {}", logs_dir.display())
                    } else {
                        self.disk_log_file_label.clone()
                    };
                    ui.label(
                        RichText::new(loc)
                            .monospace()
                            .size(11.0)
                            .color(p.text_muted),
                    );
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            egui::Frame::none()
                .fill(p.bg_chart)
                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                .rounding(Rounding::same(6.0))
                .inner_margin(egui::Margin::same(10.0))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(430.0)
                        .max_height(470.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            if self.log_tab == LogViewTab::Live {
                                if logs.is_empty() {
                                    ui.label(
                                        RichText::new("No activity recorded yet. Sync events, thermal guard transitions, and config saves appear here.")
                                            .color(p.text_muted),
                                    );
                                } else {
                                    for line in &logs {
                                        let col = if line.contains("error") || line.contains("Error") || line.contains("failed") || line.contains("CRITICAL") {
                                            p.accent_coral
                                        } else if line.contains("warning") || line.contains("Warning") {
                                            p.accent_amber
                                        } else {
                                            p.text_primary
                                        };
                                        ui.label(RichText::new(line).monospace().size(11.5).color(col));
                                    }
                                }
                            } else {
                                ui.add(egui::Label::new(RichText::new(&self.disk_log_content).monospace().size(11.0).color(p.text_primary)).wrap());
                            }
                        });
                });
        });
    }

    fn render_about(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        let st = self.snap.state.clone();
        let winfsp_ok = winfsp::is_winfsp_installed();

        // Hero Identity Card
        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.image(egui::load::SizedTexture::new(
                    self.logo_tex.id(),
                    Vec2::splat(64.0),
                ));
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("CloudStream")
                                .size(24.0)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.add_space(8.0);
                        pill(ui, &format!("v{}", env!("CARGO_PKG_VERSION")), p.accent_cyan, p.is_dark);
                        pill(ui, "Apache-2.0", p.accent_emerald, p.is_dark);
                        pill(ui, &platform_badge_label(), p.accent_violet, p.is_dark);
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Lightweight, zero-bloat Rust cloud streaming, Smart Sync, and universal SSD Thermal Guard for Windows, Linux & macOS.")
                            .size(13.0)
                            .color(p.text_muted),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Copyright © 2026 Rahul Raj  •  Licensed under the Apache License, Version 2.0")
                            .size(11.5)
                            .color(p.text_muted),
                    );
                });
            });
        });

        ui.add_space(12.0);

        // Official Web Links & Resources
        card_frame(p).show(ui, |ui| {
            ui.label(RichText::new("Official Links & Documentation").size(15.0).strong());
            ui.add_space(4.0);
            ui.label(
                RichText::new("Open project resources, guides, release downloads, and issue tracking in your default browser.")
                    .size(12.0)
                    .color(p.text_muted),
            );
            ui.add_space(10.0);

            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("GitHub Repository  ↗")
                                .strong()
                                .color(p.text_on_accent),
                        )
                        .fill(p.accent_cyan)
                        .min_size(Vec2::new(165.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_REPO);
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("User Guide & Docs  ↗").size(13.0))
                            .min_size(Vec2::new(160.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_DOCS);
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Releases & Updates  ↗").size(13.0))
                            .min_size(Vec2::new(160.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_RELEASES);
                }

                let is_busy = self.setup_ui.bg_rx.is_some();
                if ui
                    .add_enabled(
                        !is_busy,
                        egui::Button::new(RichText::new("Check for Updates").size(13.0))
                            .min_size(Vec2::new(145.0, 34.0)),
                    )
                    .clicked()
                {
                    let (tx, rx) = channel();
                    self.setup_ui.bg_rx = Some(rx);
                    self.setup_ui.bg_busy_label = Some("Checking latest CloudStream release...".into());
                    std::thread::spawn(move || {
                        let res = setup::check_cloudstream_latest_release().map_err(|e| e.to_string());
                        let _ = tx.send(SetupBgEvent::AppUpdateChecked(res));
                    });
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Report an Issue  ↗").size(13.0))
                            .min_size(Vec2::new(145.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_ISSUES);
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Apache-2.0 License  ↗").size(13.0))
                            .min_size(Vec2::new(155.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_LICENSE);
                }
            });

            if let Some((up_to_date, ver, url)) = self.setup_ui.app_update_status.clone() {
                ui.add_space(10.0);
                let accent = if up_to_date { p.accent_emerald } else { p.accent_cyan };
                egui::Frame::none()
                    .fill(p.bg_toast)
                    .stroke(Stroke::new(1.0_f32, accent))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if up_to_date {
                                ui.label(
                                    RichText::new(format!("You are on the latest version (CloudStream {}).", ver))
                                        .size(12.5)
                                        .strong()
                                        .color(p.accent_emerald),
                                );
                                if ui.small_button("Reinstall / Open Release Page Anyway ↗").clicked() {
                                    open_path_in_shell(&url);
                                }
                            } else {
                                ui.label(
                                    RichText::new(format!("Update available: CloudStream {} is ready to download.", ver))
                                        .size(12.5)
                                        .strong()
                                        .color(p.accent_cyan),
                                );
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(format!("Download CloudStream {} ↗", ver))
                                                .size(11.5)
                                                .strong()
                                                .color(p.text_on_accent),
                                        )
                                        .fill(p.accent_cyan),
                                    )
                                    .clicked()
                                {
                                    open_path_in_shell(&url);
                                }
                            }
                            if ui.small_button("Dismiss").clicked() {
                                self.setup_ui.app_update_status = None;
                            }
                        });
                    });
            }

            ui.add_space(8.0);
            ui.label(
                RichText::new(URL_REPO)
                    .monospace()
                    .size(11.5)
                    .color(p.accent_cyan),
            );
        });

        ui.add_space(12.0);

        // Two-Column Bottom Row: Environment Diagnostics + Open-Source Credits
        ui.columns(2, |cols| {
            card_frame(p).show(&mut cols[0], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Environment & Diagnostics").size(15.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Copy Diagnostics").clicked() {
                            let therm_status = st
                                .latest_thermal
                                .as_ref()
                                .map(|r| r.compact_label())
                                .unwrap_or_else(|| "Standby / N/A".into());
                            let diag = format!(
                                "CloudStream: v{}\nOS/Arch: {} ({})\nrclone: {}\nWinFsp: {}\nSync Mode: {:?}\nPerformance: {}\nThermal Guard: {} ({})\nEngines: rcd={}, WinFsp={}, CFAPI={}",
                                env!("CARGO_PKG_VERSION"),
                                std::env::consts::OS,
                                std::env::consts::ARCH,
                                self.rclone_version,
                                if winfsp_ok { "Installed" } else { "Not installed" },
                                st.sync_mode,
                                st.performance.label(),
                                st.thermal_policy.label(),
                                therm_status,
                                st.rcd_online,
                                st.winfsp_mounted,
                                st.cfapi_connected,
                            );
                            ui.ctx().copy_text(diag);
                            self.set_toast(
                                ToastKind::Success,
                                "Copied privacy-safe diagnostics summary to clipboard.",
                            );
                        }
                    });
                });
                ui.add_space(8.0);

                egui::Grid::new("about_env_grid")
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Version").size(12.0).color(p.text_muted));
                        ui.label(
                            RichText::new(format!("CloudStream v{}", env!("CARGO_PKG_VERSION")))
                                .size(12.0)
                                .strong(),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Platform").size(12.0).color(p.text_muted));
                        ui.label(RichText::new(platform_badge_label()).size(12.0));
                        ui.end_row();

                        ui.label(RichText::new("rclone Backend").size(12.0).color(p.text_muted));
                        ui.label(RichText::new(&self.rclone_version).size(12.0));
                        ui.end_row();

                        ui.label(
                            RichText::new(format!("{} Runtime", winfsp::mount_engine_name()))
                                .size(12.0)
                                .color(p.text_muted),
                        );
                        ui.label(
                            RichText::new(if winfsp_ok { "Available" } else { "Not detected" })
                                .size(12.0)
                                .color(if winfsp_ok { p.accent_emerald } else { p.accent_amber }),
                        );
                        ui.end_row();

                        ui.label(RichText::new("SSD Telemetry").size(12.0).color(p.text_muted));
                        let t_lbl = st
                            .latest_thermal
                            .as_ref()
                            .map(|r| format!("Active ({})", r.compact_label()))
                            .unwrap_or_else(|| "Standby (elevated helper optional)".into());
                        ui.label(RichText::new(t_lbl).size(12.0));
                        ui.end_row();
                    });
            });

            card_frame(p).show(&mut cols[1], |ui| {
                ui.label(RichText::new("Powered By & Credits").size(15.0).strong());
                ui.add_space(8.0);

                let credits = [
                    (
                        "rclone",
                        "MIT License — Unmodified external cloud transport (70+ providers)",
                        URL_RCLONE,
                    ),
                    (
                        "WinFsp",
                        "GPLv3 + FLOSS Exception — Optional runtime virtual drive driver",
                        URL_WINFSP,
                    ),
                    (
                        "egui / eframe",
                        "MIT / Apache-2.0 — Native Rust immediate-mode desktop GUI",
                        URL_EGUI,
                    ),
                ];

                for (name, desc, url) in credits {
                    ui.horizontal(|ui| {
                        let lbl = ui.add(
                            egui::Label::new(
                                RichText::new(format!("{}  ↗", name))
                                    .size(13.0)
                                    .strong()
                                    .color(p.accent_cyan),
                            )
                            .sense(Sense::click()),
                        );
                        if lbl.clicked() {
                            open_path_in_shell(url);
                        }
                        lbl.on_hover_cursor(egui::CursorIcon::PointingHand);
                    });
                    ui.label(RichText::new(desc).size(11.5).color(p.text_muted));
                    ui.add_space(6.0);
                }
            });
        });
    }
}

/// Custom sidebar navigation button with active cyan left-accent bar and crisp vector icon.
fn draw_nav_item(ui: &mut egui::Ui, tab: Tab, label: &str, selected: bool, dirty: bool, p: &ThemePalette) -> bool {
    let desired = Vec2::new(198.0, 30.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let hovered = resp.hovered();

    let bg = if selected {
        p.bg_nav_active
    } else if hovered {
        p.bg_nav_hover
    } else {
        Color32::TRANSPARENT
    };

    let painter = ui.painter();
    painter.rect_filled(rect, Rounding::same(7.0), bg);

    if selected {
        let bar = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, rect.top() + 6.0),
            Pos2::new(rect.left() + 5.0, rect.bottom() - 6.0),
        );
        painter.rect_filled(bar, Rounding::same(2.0), p.accent_cyan);
    }

    let icon_col = if selected { p.accent_cyan } else { p.text_muted };
    let text_col = if selected { p.text_primary } else { p.text_secondary };

    let icon_center = Pos2::new(rect.left() + 21.0, rect.center().y);
    draw_tab_icon(painter, tab, icon_center, icon_col);

    painter.text(
        Pos2::new(rect.left() + 38.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        text_col,
    );

    if dirty {
        painter.circle_filled(Pos2::new(rect.right() - 10.0, rect.center().y), 3.6, p.accent_amber);
    }

    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn draw_tab_icon(painter: &egui::Painter, tab: Tab, c: Pos2, col: Color32) {
    let st = Stroke::new(1.5_f32, col);
    match tab {
        Tab::Dashboard => {
            for (dx, dy) in [(-5.5, -5.5), (1.0, -5.5), (-5.5, 1.0), (1.0, 1.0)] {
                let r = Rect::from_min_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(4.5));
                painter.rect_stroke(r, Rounding::same(1.0), st);
            }
        }
        Tab::SetupAccounts => {
            // Cloud silhouette with small plus/plug feel
            painter.circle_stroke(Pos2::new(c.x - 2.0, c.y + 0.5), 3.6, st);
            painter.circle_stroke(Pos2::new(c.x + 2.5, c.y + 1.0), 2.8, st);
            painter.line_segment([Pos2::new(c.x - 5.0, c.y + 4.1), Pos2::new(c.x + 4.8, c.y + 4.1)], st);
            painter.line_segment([Pos2::new(c.x + 4.8, c.y - 5.5), Pos2::new(c.x + 4.8, c.y - 1.5)], Stroke::new(1.4_f32, col));
            painter.line_segment([Pos2::new(c.x + 2.8, c.y - 3.5), Pos2::new(c.x + 6.8, c.y - 3.5)], Stroke::new(1.4_f32, col));
        }
        Tab::Telemetry => {
            let pts = vec![
                Pos2::new(c.x - 6.5, c.y + 2.0),
                Pos2::new(c.x - 3.0, c.y + 2.0),
                Pos2::new(c.x - 1.0, c.y - 4.5),
                Pos2::new(c.x + 1.5, c.y + 4.5),
                Pos2::new(c.x + 3.5, c.y - 1.0),
                Pos2::new(c.x + 6.5, c.y - 1.0),
            ];
            painter.add(egui::Shape::line(pts, st));
        }
        Tab::SmartSync => {
            painter.line_segment([Pos2::new(c.x - 5.5, c.y - 2.5), Pos2::new(c.x + 5.5, c.y - 2.5)], st);
            painter.line_segment([Pos2::new(c.x + 2.5, c.y - 5.0), Pos2::new(c.x + 5.5, c.y - 2.5)], st);
            painter.line_segment([Pos2::new(c.x - 5.5, c.y + 2.5), Pos2::new(c.x + 5.5, c.y + 2.5)], st);
            painter.line_segment([Pos2::new(c.x - 2.5, c.y + 5.0), Pos2::new(c.x - 5.5, c.y + 2.5)], st);
        }
        Tab::PerformanceThermal => {
            let pts = vec![
                Pos2::new(c.x, c.y - 6.0),
                Pos2::new(c.x + 5.5, c.y - 3.5),
                Pos2::new(c.x + 4.5, c.y + 2.5),
                Pos2::new(c.x, c.y + 6.0),
                Pos2::new(c.x - 4.5, c.y + 2.5),
                Pos2::new(c.x - 5.5, c.y - 3.5),
                Pos2::new(c.x, c.y - 6.0),
            ];
            painter.add(egui::Shape::line(pts, st));
        }
        Tab::Settings => {
            for (dy, knob_x) in [(-4.0, -2.0), (0.0, 2.5), (4.0, -1.0)] {
                painter.line_segment(
                    [Pos2::new(c.x - 6.0, c.y + dy), Pos2::new(c.x + 6.0, c.y + dy)],
                    Stroke::new(1.3_f32, col),
                );
                painter.circle_filled(Pos2::new(c.x + knob_x, c.y + dy), 2.0, col);
            }
        }
        Tab::Logs => {
            // Terminal / log document lines icon
            let box_r = Rect::from_center_size(c, Vec2::new(12.0, 12.0));
            painter.rect_stroke(box_r, Rounding::same(2.0), st);
            painter.line_segment([Pos2::new(c.x - 3.5, c.y - 2.5), Pos2::new(c.x + 3.5, c.y - 2.5)], Stroke::new(1.2_f32, col));
            painter.line_segment([Pos2::new(c.x - 3.5, c.y + 0.3), Pos2::new(c.x + 3.5, c.y + 0.3)], Stroke::new(1.2_f32, col));
            painter.line_segment([Pos2::new(c.x - 3.5, c.y + 3.0), Pos2::new(c.x + 1.2, c.y + 3.0)], Stroke::new(1.2_f32, col));
        }
        Tab::About => {
            painter.circle_stroke(c, 6.0, st);
            painter.circle_filled(Pos2::new(c.x, c.y - 2.6), 1.1, col);
            painter.line_segment([Pos2::new(c.x, c.y - 0.3), Pos2::new(c.x, c.y + 3.4)], st);
        }
    }
}

/// Custom zero-bloat vector line chart for SSD Peak/Controller & NAND temperatures with threshold guides.
fn draw_temp_chart(
    ui: &mut egui::Ui,
    samples: &[TelemetrySample],
    thresholds: Option<(i32, i32, i32)>,
    p: &ThemePalette,
) {
    let desired = Vec2::new(ui.available_width(), 170.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, Rounding::same(6.0), p.bg_chart);
    painter.rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, p.border_subtle));

    let min_t = 25.0f32;
    let max_t = 90.0f32;
    let map_y = |c: f32| -> f32 {
        let frac = ((c - min_t) / (max_t - min_t)).clamp(0.0, 1.0);
        rect.bottom() - 16.0 - frac * (rect.height() - 28.0)
    };

    for deg in [30, 45, 60, 75, 85] {
        let y = map_y(deg as f32);
        painter.line_segment(
            [Pos2::new(rect.left() + 34.0, y), Pos2::new(rect.right() - 8.0, y)],
            Stroke::new(0.7_f32, p.grid_line),
        );
        painter.text(
            Pos2::new(rect.left() + 6.0, y),
            egui::Align2::LEFT_CENTER,
            format!("{}°", deg),
            FontId::monospace(10.0),
            p.text_muted,
        );
    }

    if let Some((soft, pause, _)) = thresholds {
        let ys = map_y(soft as f32);
        let yp = map_y(pause as f32);
        painter.line_segment(
            [Pos2::new(rect.left() + 34.0, ys), Pos2::new(rect.right() - 8.0, ys)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(p.accent_amber.r(), p.accent_amber.g(), p.accent_amber.b(), 140)),
        );
        painter.line_segment(
            [Pos2::new(rect.left() + 34.0, yp), Pos2::new(rect.right() - 8.0, yp)],
            Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(p.accent_coral.r(), p.accent_coral.g(), p.accent_coral.b(), 165)),
        );
    }

    if samples.len() < 2 {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Enable 'Record Live History' above to plot SSD temperatures over time",
            FontId::proportional(12.5),
            p.text_muted,
        );
        return;
    }

    let plot_left = rect.left() + 38.0;
    let plot_w = (rect.right() - 10.0 - plot_left).max(1.0);
    let step = plot_w / ((samples.len() - 1) as f32);

    let peak_pts: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, s)| Pos2::new(plot_left + i as f32 * step, map_y(s.peak_temp_c as f32)))
        .collect();
    let comp_pts: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, s)| Pos2::new(plot_left + i as f32 * step, map_y(s.composite_temp_c as f32)))
        .collect();

    painter.add(egui::Shape::line(comp_pts, Stroke::new(1.8_f32, p.accent_cyan)));
    painter.add(egui::Shape::line(peak_pts, Stroke::new(2.2_f32, p.accent_amber)));

    if let Some(pos) = response.hover_pos() {
        let idx = (((pos.x - plot_left) / step).round() as isize)
            .clamp(0, (samples.len() - 1) as isize) as usize;
        let s = &samples[idx];
        let x = plot_left + idx as f32 * step;
        painter.line_segment(
            [Pos2::new(x, rect.top() + 4.0), Pos2::new(x, rect.bottom() - 4.0)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(p.text_primary.r(), p.text_primary.g(), p.text_primary.b(), 90)),
        );
        response.on_hover_text(format!(
            "{}\nPeak/Controller: {}°C  |  NAND: {}°C\nRead: {:.2} MB/s  |  Write: {:.2} MB/s",
            s.timestamp_utc.with_timezone(&Local).format("%H:%M:%S"),
            s.peak_temp_c,
            s.composite_temp_c,
            s.read_mb_s,
            s.write_mb_s
        ));
    }
}

/// Custom zero-bloat vector bar chart for SSD Read & Write throughput (MB/s).
fn draw_throughput_chart(ui: &mut egui::Ui, samples: &[TelemetrySample], p: &ThemePalette) {
    let desired = Vec2::new(ui.available_width(), 120.0);
    let (rect, _response) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, Rounding::same(6.0), p.bg_chart);
    painter.rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, p.border_subtle));

    if samples.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No throughput samples recorded yet",
            FontId::proportional(12.0),
            p.text_muted,
        );
        return;
    }

    let max_mb = samples
        .iter()
        .fold(10.0f64, |acc, s| acc.max(s.read_mb_s).max(s.write_mb_s))
        .max(10.0);

    let plot_left = rect.left() + 44.0;
    let plot_w = (rect.right() - 10.0 - plot_left).max(1.0);
    let plot_h = (rect.height() - 20.0).max(1.0);
    let base_y = rect.bottom() - 10.0;

    painter.text(
        Pos2::new(rect.left() + 6.0, rect.top() + 12.0),
        egui::Align2::LEFT_CENTER,
        format!("{:.0}M", max_mb),
        FontId::monospace(10.0),
        p.text_muted,
    );
    painter.text(
        Pos2::new(rect.left() + 6.0, base_y),
        egui::Align2::LEFT_CENTER,
        "0M",
        FontId::monospace(10.0),
        p.text_muted,
    );

    let bar_slot = (plot_w / (samples.len() as f32)).max(2.0);
    let bar_w = (bar_slot * 0.42).clamp(1.5, 8.0);

    for (i, s) in samples.iter().enumerate() {
        let x = plot_left + i as f32 * bar_slot;
        let rh = ((s.read_mb_s / max_mb) as f32 * plot_h).clamp(0.0, plot_h);
        let wh = ((s.write_mb_s / max_mb) as f32 * plot_h).clamp(0.0, plot_h);

        if rh > 0.5 {
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(x, base_y - rh), Pos2::new(x + bar_w, base_y)),
                Rounding::same(1.0),
                p.accent_emerald,
            );
        }
        if wh > 0.5 {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x + bar_w + 1.0, base_y - wh),
                    Pos2::new(x + bar_w * 2.0 + 1.0, base_y),
                ),
                Rounding::same(1.0),
                p.accent_violet,
            );
        }
    }
}
