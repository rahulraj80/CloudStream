use anyhow::{Context, Result};
use directories::BaseDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    /// Adaptive frequency: promotes active folders to Tier 0 (5m) and cools idle folders down to Tier 3 (12h).
    Smart,
    /// Fixed schedule using the intervals defined in `[[bisync.tiers]]`.
    Scheduled,
}

impl Default for SyncMode {
    fn default() -> Self {
        Self::Smart
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceProfile {
    /// Gentle background I/O (15 MB/s, 1 concurrent transfer)
    Quiet,
    /// Everyday balanced speed (40 MB/s, 2 concurrent transfers)
    Normal,
    /// Uncapped throughput when the SSD is cool (unlimited, 4 concurrent transfers)
    FullSpeed,
}

impl Default for PerformanceProfile {
    fn default() -> Self {
        Self::Normal
    }
}

impl PerformanceProfile {
    pub fn bwlimit_and_transfers(self) -> (&'static str, u32) {
        match self {
            Self::Quiet => ("15M", 1),
            Self::Normal => ("40M", 2),
            Self::FullSpeed => ("0", 4),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Quiet => "Quiet (15 MB/s)",
            Self::Normal => "Normal (40 MB/s)",
            Self::FullSpeed => "Full Speed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalPolicy {
    /// Soft-throttle at 62°C, pause at 68°C (resume at 62°C)
    Conservative,
    /// Soft-throttle at 65°C, pause at 72°C (resume at 66°C)
    Balanced,
    /// Soft-throttle at 70°C, pause at 76°C (resume at 70°C)
    Relaxed,
    /// Disable thermal overrides
    Off,
}

impl Default for ThermalPolicy {
    fn default() -> Self {
        Self::Balanced
    }
}

impl ThermalPolicy {
    /// Returns `(soft_throttle_c, pause_c, resume_c)` for peak SSD sensor temperature.
    pub fn thresholds(self) -> Option<(i32, i32, i32)> {
        match self {
            Self::Conservative => Some((62, 68, 62)),
            Self::Balanced => Some((65, 72, 66)),
            Self::Relaxed => Some((70, 76, 70)),
            Self::Off => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Conservative => "Conservative (62/68°C)",
            Self::Balanced => "Balanced (65/72°C)",
            Self::Relaxed => "Relaxed (70/76°C)",
            Self::Off => "Off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalMonitorMethod {
    /// Detect drive bus type (NVMe / SATA / ATA / USB / SAS) and pick the best probe order automatically
    Auto,
    /// Force NVMe SMART Log Page 0x02
    NvmeSmart,
    /// Force Windows StorageDeviceTemperatureProperty (PropertyId 54)
    WindowsStorageTemp,
    /// Force ATA/SATA SMART (SMART_RCV_DRIVE_DATA 0x0007C088)
    AtaSmart,
}

impl Default for ThermalMonitorMethod {
    fn default() -> Self {
        Self::Auto
    }
}

impl ThermalMonitorMethod {
    pub fn all() -> &'static [Self] {
        &[
            Self::Auto,
            Self::NvmeSmart,
            Self::WindowsStorageTemp,
            Self::AtaSmart,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Detect Drive Type)",
            Self::NvmeSmart => "NVMe SMART (Log 0x02)",
            Self::WindowsStorageTemp => "Windows Storage Temp (Prop 54)",
            Self::AtaSmart => "ATA / SATA SMART",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    Dark,
    Light,
    System,
}

impl Default for ThemePreference {
    fn default() -> Self {
        Self::Dark
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfig {
    #[serde(default)]
    pub theme: ThemePreference,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: ThemePreference::Dark,
        }
    }
}

/// Multi-remote offline folder mapping strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderMappingMode {
    /// Each offline folder maps to its assigned backend (or "*" for Mirror on that folder).
    PerRemote,
    /// Mirror every configured offline folder sequentially to all sync-enabled remotes.
    MirrorAll,
}

impl Default for FolderMappingMode {
    fn default() -> Self {
        Self::PerRemote
    }
}

/// Per-account streaming & offline sync settings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteProfile {
    /// Remote name inside `rclone.conf` (e.g. "onedrive", "gdrive")
    pub name: String,
    /// Include this remote in offline bisync (Smart Sync / Scheduled Sync)
    #[serde(default = "default_true")]
    pub sync_enabled: bool,
    /// Stream this remote as an on-demand virtual drive (WinFsp / FUSE3 / NFS)
    #[serde(default)]
    pub mount_enabled: bool,
    /// Drive letter on Windows (e.g. "O:") or mount directory on Linux/macOS
    #[serde(default)]
    pub mount_target: String,
    /// Display volume name on Windows
    #[serde(default)]
    pub volume_name: String,
    /// Enable Windows Explorer Cloud Files API (CFAPI) placeholders with Pin/Unpin
    #[serde(default)]
    pub cfapi_enabled: bool,
    /// Local NTFS folder registered for this remote's CFAPI Sync Root
    #[serde(default)]
    pub cfapi_sync_root: String,
    /// Local folder root for separate offline sync folders owned solely by this remote
    #[serde(default)]
    pub offline_root: String,
}

impl RemoteProfile {
    /// Human-friendly account/mount label (e.g. "Google_rahulraj" or "OneDrive_work"),
    /// falling back to the internal `rclone.conf` remote name.
    pub fn display_label(&self) -> String {
        let vol = self.volume_name.trim();
        if !vol.is_empty() && !vol.eq_ignore_ascii_case("CloudStream") {
            vol.to_string()
        } else {
            self.name.clone()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub rclone: RcloneConfig,
    pub cfapi: CfApiConfig,
    pub winfsp: WinFspConfig,
    #[serde(default)]
    pub performance: PerformanceConfig,
    pub thermal: ThermalConfig,
    #[serde(default)]
    pub smart_sync: SmartSyncConfig,
    pub bisync: BisyncConfig,
    #[serde(default)]
    pub ui: UiConfig,
    /// Configured per-account streaming & sync profiles (primary remote first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remotes: Vec<RemoteProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RcloneConfig {
    /// Path to unmodified official rclone.exe
    pub binary_path: String,
    /// Path to rclone.conf
    pub config_path: String,
    /// Remote name inside rclone.conf (e.g., "onedrive")
    pub remote_name: String,
    /// Local port for rclone rcd JSON-RPC + HTTP streaming server
    pub rcd_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CfApiConfig {
    /// Enable Windows Cloud Files API (CldFlt) native Explorer sync root
    pub enabled: bool,
    /// Local NTFS directory registered as the Windows Cloud Sync Root
    pub sync_root_path: String,
    /// Display name shown in File Explorer navigation pane
    pub display_name: String,
    /// Unique provider ID
    pub provider_name: String,
    /// Chunk size (bytes) streamed per CFAPI FETCH_DATA transfer (default 1 MiB)
    pub chunk_size_bytes: usize,
    /// Optional subpaths inside remote to expose as CFAPI placeholders (empty = root)
    pub root_subpath: String,
    /// Automatically upload modified files saved inside the CFAPI Sync Root after debounce
    #[serde(default = "default_true")]
    pub upload_watcher_enabled: bool,
    /// Debounce seconds before uploading a saved file inside CFAPI Sync Root
    #[serde(default = "default_upload_debounce")]
    pub upload_debounce_secs: u64,
}

fn default_true() -> bool {
    true
}
fn default_upload_debounce() -> u64 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WinFspConfig {
    /// Enable WinFsp virtual drive letter mount via rclone
    pub enabled: bool,
    /// Drive letter to mount (e.g., "O:")
    pub drive_letter: String,
    /// Volume label displayed in This PC
    pub volume_name: String,
    /// Mount in Windows network-mode (prevents Search Indexer & Defender crawling)
    pub network_mode: bool,
    /// Maximum local VFS cache size (e.g., "1G")
    pub vfs_cache_max_size: String,
    /// Auto-evict cached files after this duration (e.g., "1h")
    pub vfs_cache_max_age: String,
    /// Chunk size for on-demand streaming (e.g., "16M")
    pub vfs_read_chunk_size: String,
    /// Max chunk size growth (e.g., "64M")
    pub vfs_read_chunk_size_limit: String,
    /// Local VFS cache directory
    pub cache_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceConfig {
    /// Desired sync speed profile when the SSD is cool (overridden dynamically by Thermal Guard if hot)
    #[serde(default)]
    pub profile: PerformanceProfile,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            profile: PerformanceProfile::Normal,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThermalConfig {
    /// Enable SSD thermal guard (overrides PerformanceProfile only when drive gets warm/hot)
    pub enabled: bool,
    /// Preset thermal policy (Conservative / Balanced / Relaxed / Off)
    #[serde(default)]
    pub policy: ThermalPolicy,
    /// Physical drive number (0 = PhysicalDrive0)
    pub drive_index: u32,
    /// Drive monitoring strategy: auto-detect bus type or force a specific probe
    #[serde(default)]
    pub monitor_method: ThermalMonitorMethod,
    /// Max allowed composite/NAND temperature (°C) before pausing sync
    pub max_composite_temp_c: i32,
    /// Poll interval in seconds
    pub poll_interval_secs: u64,
    /// Optional shared JSON telemetry file written by `cloudstream thermal-daemon` for non-admin sessions
    #[serde(default = "default_shared_thermal_path")]
    pub shared_telemetry_path: String,
    /// Opt-in live recording of SSD temperature & disk throughput history (OFF by default to stay ultra-light)
    #[serde(default)]
    pub record_telemetry_history: bool,
    /// Sample interval (seconds) when live telemetry recording is enabled (default 5s)
    #[serde(default = "default_history_sample_secs")]
    pub history_sample_secs: u64,
    /// Maximum in-RAM samples retained in the ring buffer (default 720 = 1h at 5s)
    #[serde(default = "default_history_max_points")]
    pub history_max_points: usize,
}

fn default_shared_thermal_path() -> String {
    #[cfg(windows)]
    {
        r"C:\ProgramData\CloudStream\thermal.json".to_string()
    }
    #[cfg(not(windows))]
    {
        "/tmp/cloudstream_thermal.json".to_string()
    }
}
fn default_history_sample_secs() -> u64 {
    5
}
fn default_history_max_points() -> usize {
    720
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartSyncConfig {
    /// Sync mode: "smart" (adaptive Tier 0..3) or "scheduled" (fixed [[bisync.tiers]])
    #[serde(default)]
    pub mode: SyncMode,
    /// Tier 0 (Hot) sync interval in minutes (default: 5 min)
    #[serde(default = "default_t0")]
    pub tier0_minutes: u64,
    /// Tier 1 (Warm) sync interval in minutes (default: 30 min)
    #[serde(default = "default_t1")]
    pub tier1_minutes: u64,
    /// Tier 2 (Cool) sync interval in minutes (default: 120 min)
    #[serde(default = "default_t2")]
    pub tier2_minutes: u64,
    /// Tier 3 (Cold) sync interval in minutes (default: 720 min / 12 hrs)
    #[serde(default = "default_t3")]
    pub tier3_minutes: u64,
    /// Hours since last modification to stay in Tier 0 (Hot)
    #[serde(default = "default_hot_hrs")]
    pub hot_window_hours: i64,
    /// Hours since last modification to stay in Tier 1 (Warm)
    #[serde(default = "default_warm_hrs")]
    pub warm_window_hours: i64,
    /// Days since last modification to stay in Tier 2 (Cool); older cools to Tier 3
    #[serde(default = "default_cool_days")]
    pub cool_window_days: i64,
    /// Optional per-folder Smart Tier overrides (e.g. "Documents/Active" = "tier0" | "tier1" | "tier2" | "tier3")
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pinned_tiers: BTreeMap<String, String>,
    /// Enable lightweight cursor-based Cloud Delta polling (OneDrive / Google Drive / Dropbox)
    #[serde(default = "default_true")]
    pub cloud_delta_enabled: bool,
    /// Seconds between Cloud Delta cursor checks per active account (default: 120s)
    #[serde(default = "default_delta_poll_secs")]
    pub cloud_delta_poll_secs: u64,
    /// Periodic full safety reconciliation interval (hours) when delta-skipping unchanged folders
    #[serde(default = "default_safety_reconcile_hours")]
    pub safety_reconcile_hours: u64,
}

impl SmartSyncConfig {
    pub fn pinned_tier_key(&self, folder: &str) -> Option<&str> {
        self.pinned_tiers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(folder))
            .map(|(_, v)| v.as_str())
    }

    pub fn set_pinned_tier(&mut self, folder: &str, tier_key: Option<String>) {
        self.pinned_tiers
            .retain(|k, _| !k.eq_ignore_ascii_case(folder));
        if let Some(key) = tier_key {
            if matches!(key.as_str(), "tier0" | "tier1" | "tier2" | "tier3") {
                self.pinned_tiers.insert(folder.to_string(), key);
            }
        }
    }
}

fn default_t0() -> u64 {
    5
}
fn default_t1() -> u64 {
    30
}
fn default_t2() -> u64 {
    120
}
fn default_t3() -> u64 {
    720
}
fn default_hot_hrs() -> i64 {
    2
}
fn default_warm_hrs() -> i64 {
    48
}
fn default_cool_days() -> i64 {
    14
}
fn default_delta_poll_secs() -> u64 {
    120
}
fn default_safety_reconcile_hours() -> u64 {
    12
}

impl Default for SmartSyncConfig {
    fn default() -> Self {
        Self {
            mode: SyncMode::Smart,
            tier0_minutes: default_t0(),
            tier1_minutes: default_t1(),
            tier2_minutes: default_t2(),
            tier3_minutes: default_t3(),
            hot_window_hours: default_hot_hrs(),
            warm_window_hours: default_warm_hrs(),
            cool_window_days: default_cool_days(),
            pinned_tiers: BTreeMap::new(),
            cloud_delta_enabled: true,
            cloud_delta_poll_secs: default_delta_poll_secs(),
            safety_reconcile_hours: default_safety_reconcile_hours(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BisyncConfig {
    /// Enable offline bisync engine
    pub enabled: bool,
    /// Local directory for offline synced copies
    pub offline_root: String,
    /// Fallback bandwidth cap when PerformanceProfile is not overriding
    #[serde(default = "default_bwlimit")]
    pub bwlimit: String,
    /// Fallback transfer count
    #[serde(default = "default_transfers")]
    pub transfers: u32,
    /// Ignore patterns (lock files, OS junk)
    pub ignore_patterns: Vec<String>,
    /// Multi-remote mapping mode: "per_remote" (default) or "mirror_all"
    #[serde(default)]
    pub mapping_mode: FolderMappingMode,
    /// Optional per-folder remote assignment (`folder_key -> "<remote>" | "*"` for mirror)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub folder_remotes: BTreeMap<String, String>,
    /// Named sync tiers (used directly in Scheduled mode, and as the folder list in Smart Sync mode)
    pub tiers: Vec<BisyncTier>,
}

fn default_bwlimit() -> String {
    "40M".into()
}
fn default_transfers() -> u32 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BisyncTier {
    pub name: String,
    pub interval_minutes: u64,
    pub folders: Vec<String>,
}

/// Cross-platform per-user local data directory for logs, Smart Sync state, and bisync workdir.
/// - Windows: `%LOCALAPPDATA%\CloudStream`
/// - Linux:   `~/.local/share/CloudStream`
/// - macOS:   `~/Library/Application Support/CloudStream`
pub fn app_local_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local_app).join("CloudStream");
        }
    }
    if let Some(dirs) = BaseDirs::new() {
        dirs.data_local_dir().join("CloudStream")
    } else {
        PathBuf::from(".cloudstream")
    }
}

impl AppConfig {
    pub fn default_config_path() -> PathBuf {
        if let Some(dirs) = BaseDirs::new() {
            dirs.config_dir().join("CloudStream").join("cloudstream.toml")
        } else {
            PathBuf::from("cloudstream.toml")
        }
    }

    /// Generates clean, generic default configuration for Windows, Linux, or macOS.
    pub fn default_for_current_user() -> Self {
        #[cfg(windows)]
        let (rclone_bin, rclone_conf, cfapi_enabled, cfapi_root, mount_target, net_mode, cache_dir, offline_root) = {
            let user_profile = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\User".into());
            let local_app = std::env::var("LOCALAPPDATA")
                .unwrap_or_else(|_| format!(r"{}\AppData\Local", user_profile));
            let roaming_app = std::env::var("APPDATA")
                .unwrap_or_else(|_| format!(r"{}\AppData\Roaming", user_profile));
            (
                r"C:\Program Files\rclone\rclone.exe".to_string(),
                format!(r"{}\rclone\rclone.conf", roaming_app),
                true,
                format!(r"{}\CloudStream", user_profile),
                "O:".to_string(),
                true,
                format!(r"{}\rclone\cache", local_app),
                format!(r"{}\CloudStream_Offline", user_profile),
            )
        };

        #[cfg(target_os = "linux")]
        let (rclone_bin, rclone_conf, cfapi_enabled, cfapi_root, mount_target, net_mode, cache_dir, offline_root) = {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
            let bin = if Path::new("/usr/bin/rclone").exists() {
                "/usr/bin/rclone".to_string()
            } else {
                "rclone".to_string()
            };
            (
                bin,
                format!("{}/.config/rclone/rclone.conf", home),
                false,
                format!("{}/CloudStream", home),
                format!("{}/CloudStream", home),
                false,
                format!("{}/.cache/rclone", home),
                format!("{}/CloudStream_Offline", home),
            )
        };

        #[cfg(target_os = "macos")]
        let (rclone_bin, rclone_conf, cfapi_enabled, cfapi_root, mount_target, net_mode, cache_dir, offline_root) = {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/user".into());
            let bin = if Path::new("/opt/homebrew/bin/rclone").exists() {
                "/opt/homebrew/bin/rclone".to_string()
            } else if Path::new("/usr/local/bin/rclone").exists() {
                "/usr/local/bin/rclone".to_string()
            } else {
                "rclone".to_string()
            };
            (
                bin,
                format!("{}/.config/rclone/rclone.conf", home),
                false,
                format!("{}/CloudStream", home),
                format!("{}/CloudStream", home),
                false,
                format!("{}/Library/Caches/rclone", home),
                format!("{}/CloudStream_Offline", home),
            )
        };

        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        let (rclone_bin, rclone_conf, cfapi_enabled, cfapi_root, mount_target, net_mode, cache_dir, offline_root) = {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
            (
                "rclone".to_string(),
                format!("{}/.config/rclone/rclone.conf", home),
                false,
                format!("{}/CloudStream", home),
                format!("{}/CloudStream", home),
                false,
                format!("{}/.cache/rclone", home),
                format!("{}/CloudStream_Offline", home),
            )
        };

        // Avoid inventing a ghost "onedrive" remote or non-existent sample folders on brand-new installs.
        let has_existing_onedrive = fs::read_to_string(&rclone_conf)
            .map(|t| t.lines().any(|l| l.trim().eq_ignore_ascii_case("[onedrive]")))
            .unwrap_or(false);

        let mut cfg = Self {
            rclone: RcloneConfig {
                binary_path: rclone_bin,
                config_path: rclone_conf,
                remote_name: if has_existing_onedrive {
                    "onedrive".to_string()
                } else {
                    String::new()
                },
                rcd_port: 55721,
            },
            cfapi: CfApiConfig {
                enabled: cfapi_enabled,
                sync_root_path: cfapi_root,
                display_name: "CloudStream".to_string(),
                provider_name: "CloudStream.SyncProvider".to_string(),
                chunk_size_bytes: 1024 * 1024, // 1 MiB
                root_subpath: String::new(),
                upload_watcher_enabled: true,
                upload_debounce_secs: 5,
            },
            winfsp: WinFspConfig {
                enabled: true,
                drive_letter: mount_target,
                volume_name: "CloudStream".to_string(),
                network_mode: net_mode,
                vfs_cache_max_size: "1G".to_string(),
                vfs_cache_max_age: "1h".to_string(),
                vfs_read_chunk_size: "16M".to_string(),
                vfs_read_chunk_size_limit: "64M".to_string(),
                cache_dir,
            },
            performance: PerformanceConfig::default(),
            thermal: ThermalConfig {
                enabled: true,
                policy: ThermalPolicy::Balanced,
                drive_index: 0,
                monitor_method: ThermalMonitorMethod::Auto,
                max_composite_temp_c: 62,
                poll_interval_secs: 15,
                shared_telemetry_path: default_shared_thermal_path(),
                record_telemetry_history: false,
                history_sample_secs: default_history_sample_secs(),
                history_max_points: default_history_max_points(),
            },
            smart_sync: SmartSyncConfig::default(),
            bisync: BisyncConfig {
                enabled: true,
                offline_root,
                bwlimit: "40M".to_string(),
                transfers: 2,
                ignore_patterns: vec![
                    "- ~$*".into(),
                    "- *.tmp".into(),
                    "- .DS_Store".into(),
                    "- Thumbs.db".into(),
                    "- desktop.ini".into(),
                    "- .venv/.lock".into(),
                    "- Personal Vault.lnk".into(),
                ],
                mapping_mode: FolderMappingMode::PerRemote,
                folder_remotes: BTreeMap::new(),
                tiers: vec![
                    BisyncTier {
                        name: "tier1".into(),
                        interval_minutes: 30,
                        folders: Vec::new(),
                    },
                    BisyncTier {
                        name: "tier2".into(),
                        interval_minutes: 120,
                        folders: Vec::new(),
                    },
                ],
            },
            ui: UiConfig::default(),
            remotes: Vec::new(),
        };
        cfg.normalize_remotes();
        cfg
    }

    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            let text = fs::read_to_string(path)
                .with_context(|| format!("Failed to read config at {}", path.display()))?;
            let mut cfg: AppConfig = toml::from_str(&text)
                .with_context(|| format!("Failed to parse TOML config at {}", path.display()))?;
            cfg.normalize_remotes();
            Ok(cfg)
        } else {
            let mut cfg = Self::default_for_current_user();
            cfg.normalize_remotes();
            cfg.save(path)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut normalized = self.clone();
        normalized.normalize_remotes();
        let toml_str = toml::to_string_pretty(&normalized)?;
        fs::write(path, toml_str)?;
        Ok(())
    }

    pub fn clean_secondary_account_paths(
        remote_name: &str,
        primary_offline_root: &str,
        primary_cfapi_root: &str,
    ) -> (String, String) {
        let seg = sanitize_segment(remote_name);
        let fallback_home = BaseDirs::new()
            .map(|d| d.home_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let off_parent = Path::new(primary_offline_root.trim_end_matches(&['\\', '/'][..]))
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| fallback_home.clone());
        let cf_parent = Path::new(primary_cfapi_root.trim_end_matches(&['\\', '/'][..]))
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or(fallback_home);
        let offline_root = off_parent
            .join(format!("CloudStream_Offline_{}", seg))
            .to_string_lossy()
            .into_owned();
        let cfapi_root = cf_parent
            .join(format!("CloudStream - {}", seg))
            .to_string_lossy()
            .into_owned();
        (offline_root, cfapi_root)
    }

    /// Normalizes `self.remotes` while preserving 100% backward compatibility with legacy single-remote fields.
    pub fn normalize_remotes(&mut self) {
        let base_offline = self.bisync.offline_root.trim_end_matches(&['\\', '/'][..]).to_string();
        let base_cfapi = self.cfapi.sync_root_path.trim_end_matches(&['\\', '/'][..]).to_string();

        if self.remotes.is_empty() {
            let name = self.rclone.remote_name.trim().to_string();
            if !name.is_empty() {
                self.remotes.push(RemoteProfile {
                    name,
                    sync_enabled: true,
                    mount_enabled: self.winfsp.enabled,
                    mount_target: self.winfsp.drive_letter.clone(),
                    volume_name: if self.winfsp.volume_name.trim().is_empty() {
                        "CloudStream".into()
                    } else {
                        self.winfsp.volume_name.clone()
                    },
                    cfapi_enabled: self.cfapi.enabled,
                    cfapi_sync_root: self.cfapi.sync_root_path.clone(),
                    offline_root: self.bisync.offline_root.clone(),
                });
            }
        }

        // Deduplicate by remote name (case-insensitive) preserving order
        let mut seen: Vec<String> = Vec::new();
        self.remotes.retain(|r| {
            let key = r.name.trim().to_ascii_lowercase();
            if key.is_empty() || seen.contains(&key) {
                false
            } else {
                seen.push(key);
                true
            }
        });

        for (idx, r) in self.remotes.iter_mut().enumerate() {
            r.name = r.name.trim().to_string();
            if r.volume_name.trim().is_empty() {
                r.volume_name = if idx == 0 {
                    "CloudStream".into()
                } else {
                    format!("CloudStream - {}", r.name)
                };
            }
            if r.offline_root.trim().is_empty() {
                let (clean_off, _) =
                    Self::clean_secondary_account_paths(&r.name, &base_offline, &base_cfapi);
                r.offline_root = if idx == 0 {
                    self.bisync.offline_root.clone()
                } else {
                    clean_off
                };
            }
            if r.cfapi_sync_root.trim().is_empty() {
                let (_, clean_cf) =
                    Self::clean_secondary_account_paths(&r.name, &base_offline, &base_cfapi);
                r.cfapi_sync_root = if idx == 0 {
                    self.cfapi.sync_root_path.clone()
                } else {
                    clean_cf
                };
            }
            if r.mount_target.trim().is_empty() {
                #[cfg(windows)]
                {
                    if idx == 0 && !self.winfsp.drive_letter.trim().is_empty() {
                        r.mount_target = self.winfsp.drive_letter.clone();
                    }
                }
                #[cfg(not(windows))]
                {
                    let base_mount = self.winfsp.drive_letter.trim_end_matches('/');
                    r.mount_target = if idx == 0 {
                        self.winfsp.drive_letter.clone()
                    } else if !base_mount.is_empty() {
                        format!("{}/{}", base_mount, sanitize_segment(&r.name))
                    } else {
                        format!("~/CloudStream/{}", sanitize_segment(&r.name))
                    };
                }
            }
        }

        // Keep legacy single-remote fields mirrored from primary remote (index 0)
        if let Some(primary) = self.remotes.first() {
            self.rclone.remote_name = primary.name.clone();
            self.winfsp.enabled = primary.mount_enabled;
            if !primary.mount_target.trim().is_empty() {
                self.winfsp.drive_letter = primary.mount_target.clone();
            }
            self.winfsp.volume_name = primary.volume_name.clone();
            self.cfapi.enabled = primary.cfapi_enabled;
            if !primary.cfapi_sync_root.trim().is_empty() {
                self.cfapi.sync_root_path = primary.cfapi_sync_root.clone();
            }
        }
    }

    /// Splits a folder entry of the form `"remote::path"` into `(Some("remote"), "path")`,
    /// or `(None, entry)` for plain paths.
    pub fn parse_folder_entry(entry: &str) -> (Option<&str>, &str) {
        if let Some((rem, rel)) = entry.split_once("::") {
            let rem_t = rem.trim();
            let rel_t = rel.trim().trim_start_matches('/');
            if !rem_t.is_empty() && !rel_t.is_empty() {
                return (Some(rem_t), rel_t);
            }
        }
        (None, entry.trim().trim_start_matches('/'))
    }

    /// Returns the assigned remote key (`"*"` for Mirror All Active Remotes, or a specific remote name).
    pub fn assigned_remote_for(&self, folder_entry: &str) -> String {
        if let (Some(prefix_rem), _) = Self::parse_folder_entry(folder_entry) {
            return prefix_rem.to_string();
        }
        if let Some((_, val)) = self
            .bisync
            .folder_remotes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(folder_entry))
        {
            if !val.trim().is_empty() {
                return val.trim().to_string();
            }
        }
        self.remotes
            .first()
            .map(|r| r.name.clone())
            .unwrap_or_else(|| self.rclone.remote_name.clone())
    }

    pub fn set_folder_remote(&mut self, folder_entry: &str, remote_target: &str) {
        self.bisync
            .folder_remotes
            .retain(|k, _| !k.eq_ignore_ascii_case(folder_entry));
        let clean_target = remote_target.trim();
        let primary = self
            .remotes
            .first()
            .map(|r| r.name.as_str())
            .unwrap_or(&self.rclone.remote_name);
        if clean_target == "*" || (!clean_target.is_empty() && !clean_target.eq_ignore_ascii_case(primary)) {
            self.bisync
                .folder_remotes
                .insert(folder_entry.to_string(), clean_target.to_string());
        }
    }

    /// Resolves `(RemoteProfile, clean_remote_rel_path, local_folder_path)` targets for a folder entry.
    pub fn target_remotes_for_folder(&self, entry: &str) -> Vec<(RemoteProfile, String, PathBuf)> {
        let mut cfg = self.clone();
        cfg.normalize_remotes();
        let (prefix_rem, rel_raw) = Self::parse_folder_entry(entry);
        let rel = rel_raw.replace('\\', "/").trim_matches('/').to_string();
        if rel.is_empty() {
            return Vec::new();
        }

        let join_local = |root: &str| -> PathBuf {
            rel.split('/')
                .filter(|s| !s.is_empty())
                .fold(PathBuf::from(root), |acc, seg| acc.join(seg))
        };

        let shared_local = join_local(&cfg.bisync.offline_root);
        let sync_enabled_remotes: Vec<RemoteProfile> = cfg
            .remotes
            .iter()
            .filter(|r| r.sync_enabled)
            .cloned()
            .collect();

        match cfg.bisync.mapping_mode {
            FolderMappingMode::MirrorAll => {
                if sync_enabled_remotes.is_empty() {
                    if let Some(first) = cfg.remotes.first() {
                        return vec![(first.clone(), rel, shared_local)];
                    }
                    return Vec::new();
                }
                sync_enabled_remotes
                    .into_iter()
                    .map(|r| (r, rel.clone(), shared_local.clone()))
                    .collect()
            }
            FolderMappingMode::PerRemote => {
                let target_key = prefix_rem
                    .map(|s| s.to_string())
                    .or_else(|| {
                        cfg.bisync
                            .folder_remotes
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(entry))
                            .map(|(_, v)| v.clone())
                    })
                    .unwrap_or_else(|| {
                        cfg.remotes
                            .first()
                            .map(|r| r.name.clone())
                            .unwrap_or_else(|| cfg.rclone.remote_name.clone())
                    });

                if target_key.trim() == "*" {
                    return sync_enabled_remotes
                        .into_iter()
                        .map(|r| (r, rel.clone(), shared_local.clone()))
                        .collect();
                }

                if let Some((idx, profile)) = cfg
                    .remotes
                    .iter()
                    .enumerate()
                    .find(|(_, r)| r.name.eq_ignore_ascii_case(&target_key))
                {
                    let local_path = if idx == 0 {
                        shared_local
                    } else {
                        join_local(&profile.offline_root)
                    };
                    vec![(profile.clone(), rel, local_path)]
                } else {
                    // Fallback to remote name even if not yet listed in `remotes`
                    let (clean_off, _) = Self::clean_secondary_account_paths(
                        &target_key,
                        &cfg.bisync.offline_root,
                        &cfg.cfapi.sync_root_path,
                    );
                    let fallback = RemoteProfile {
                        name: target_key.clone(),
                        sync_enabled: true,
                        mount_enabled: false,
                        mount_target: String::new(),
                        volume_name: format!("CloudStream ({})", target_key),
                        cfapi_enabled: false,
                        cfapi_sync_root: String::new(),
                        offline_root: clean_off,
                    };
                    let lp = join_local(&fallback.offline_root);
                    vec![(fallback, rel, lp)]
                }
            }
        }
    }

    /// Returns unique local offline roots that should be monitored by passive kernel watchers.
    pub fn all_offline_roots(&self) -> Vec<String> {
        let mut out = vec![self.bisync.offline_root.clone()];
        for r in &self.remotes {
            if !r.offline_root.trim().is_empty()
                && !out.iter().any(|x| x.eq_ignore_ascii_case(&r.offline_root))
            {
                out.push(r.offline_root.clone());
            }
        }
        out
    }

    /// Returns the number of configured offline folders actively synced for `remote_name`.
    pub fn count_offline_folders_for_remote(&self, remote_name: &str) -> usize {
        let sync_on = self
            .remotes
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case(remote_name))
            .map(|r| r.sync_enabled)
            .unwrap_or(true);
        if !sync_on {
            return 0;
        }
        let all = self.all_offline_folders();
        if self.bisync.mapping_mode == FolderMappingMode::MirrorAll {
            return all.len();
        }
        all.iter()
            .filter(|f| {
                let a = self.assigned_remote_for(f);
                a == "*" || a.eq_ignore_ascii_case(remote_name)
            })
            .count()
    }

    /// Removes `remote_name` from `remotes` and prunes exclusive folder mappings assigned to it.
    /// Returns the removed `RemoteProfile` if one existed (used to unregister CFAPI roots).
    pub fn remove_remote_and_mappings(&mut self, remote_name: &str) -> Option<RemoteProfile> {
        let removed = self
            .remotes
            .iter()
            .position(|r| r.name.eq_ignore_ascii_case(remote_name))
            .map(|idx| self.remotes.remove(idx));

        let mut exclusive_folders: Vec<String> = Vec::new();
        for tier in &self.bisync.tiers {
            for f in &tier.folders {
                let has_prefix = matches!(
                    Self::parse_folder_entry(f).0,
                    Some(rem) if rem.eq_ignore_ascii_case(remote_name)
                );
                let mapped_exclusive = self
                    .bisync
                    .folder_remotes
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case(f) && v.eq_ignore_ascii_case(remote_name));
                if has_prefix || mapped_exclusive {
                    exclusive_folders.push(f.clone());
                }
            }
        }

        if !exclusive_folders.is_empty() {
            for tier in &mut self.bisync.tiers {
                tier.folders.retain(|f| {
                    !exclusive_folders
                        .iter()
                        .any(|ex| ex.eq_ignore_ascii_case(f))
                });
            }
            for ex in &exclusive_folders {
                self.bisync
                    .folder_remotes
                    .retain(|k, _| !k.eq_ignore_ascii_case(ex));
                self.smart_sync
                    .pinned_tiers
                    .retain(|k, _| !k.eq_ignore_ascii_case(ex));
            }
        }
        self.bisync
            .folder_remotes
            .retain(|_, v| !v.eq_ignore_ascii_case(remote_name));

        if self.rclone.remote_name.eq_ignore_ascii_case(remote_name) {
            self.rclone.remote_name = self
                .remotes
                .first()
                .map(|r| r.name.clone())
                .unwrap_or_default();
        }
        self.normalize_remotes();
        removed
    }

    /// Finds the primary remote profile (index 0).
    pub fn primary_remote_name(&self) -> &str {
        self.remotes
            .first()
            .map(|r| r.name.as_str())
            .unwrap_or(&self.rclone.remote_name)
    }

    /// Returns a deduplicated list of all configured offline folders across all tiers.
    pub fn all_offline_folders(&self) -> Vec<String> {
        let mut out = Vec::new();
        for tier in &self.bisync.tiers {
            for f in &tier.folders {
                if !out.iter().any(|x: &String| x.eq_ignore_ascii_case(f)) {
                    out.push(f.clone());
                }
            }
        }
        out
    }

    /// Returns the index in `bisync.tiers` that currently owns `folder` (case-insensitive).
    pub fn fixed_tier_index_for(&self, folder: &str) -> Option<usize> {
        self.bisync.tiers.iter().position(|t| {
            t.folders
                .iter()
                .any(|f| f.eq_ignore_ascii_case(folder))
        })
    }

    /// Moves `folder` into `bisync.tiers[target_tier_idx]`, removing duplicates from other tiers.
    pub fn set_folder_fixed_tier(&mut self, folder: &str, target_tier_idx: usize) {
        let clean = folder.trim().replace('\\', "/").trim_matches('/').to_string();
        if clean.is_empty() {
            return;
        }
        while self.bisync.tiers.len() <= target_tier_idx {
            let next_num = self.bisync.tiers.len() + 1;
            self.bisync.tiers.push(BisyncTier {
                name: format!("tier{}", next_num),
                interval_minutes: 60,
                folders: Vec::new(),
            });
        }
        for tier in &mut self.bisync.tiers {
            tier.folders.retain(|f| !f.eq_ignore_ascii_case(&clean));
        }
        self.bisync.tiers[target_tier_idx].folders.push(clean);
    }
}

pub fn sanitize_segment(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}
