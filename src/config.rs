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

        Self {
            rclone: RcloneConfig {
                binary_path: rclone_bin,
                config_path: rclone_conf,
                remote_name: "onedrive".to_string(),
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
                tiers: vec![
                    BisyncTier {
                        name: "tier1".into(),
                        interval_minutes: 30,
                        folders: vec!["Documents/Active".into(), "Notes".into()],
                    },
                    BisyncTier {
                        name: "tier2".into(),
                        interval_minutes: 120,
                        folders: vec!["Documents/Archive".into()],
                    },
                ],
            },
            ui: UiConfig::default(),
        }
    }

    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            let text = fs::read_to_string(path)
                .with_context(|| format!("Failed to read config at {}", path.display()))?;
            let cfg: AppConfig = toml::from_str(&text)
                .with_context(|| format!("Failed to parse TOML config at {}", path.display()))?;
            Ok(cfg)
        } else {
            let cfg = Self::default_for_current_user();
            cfg.save(path)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let toml_str = toml::to_string_pretty(self)?;
        fs::write(path, toml_str)?;
        Ok(())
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
