use crate::config::{AppConfig, SmartSyncConfig};
use anyhow::Result;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tracing::{info, warn};

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SmartTier {
    /// Hot — active within `hot_window_hours` (default 2h) -> 5 min sync
    Tier0Hot,
    /// Warm — active within `warm_window_hours` (default 48h) -> 30 min sync
    Tier1Warm,
    /// Cool — active within `cool_window_days` (default 14d) -> 2 hr sync
    Tier2Cool,
    /// Cold — untouched for >14 days -> 12 hr sync
    Tier3Cold,
}

impl SmartTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tier0Hot => "Tier 0 (Hot)",
            Self::Tier1Warm => "Tier 1 (Warm)",
            Self::Tier2Cool => "Tier 2 (Cool)",
            Self::Tier3Cold => "Tier 3 (Cold)",
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Tier0Hot => "tier0",
            Self::Tier1Warm => "tier1",
            Self::Tier2Cool => "tier2",
            Self::Tier3Cold => "tier3",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "tier0" | "hot" => Some(Self::Tier0Hot),
            "tier1" | "warm" => Some(Self::Tier1Warm),
            "tier2" | "cool" => Some(Self::Tier2Cool),
            "tier3" | "cold" => Some(Self::Tier3Cold),
            _ => None,
        }
    }

    pub fn interval_minutes(self, cfg: &SmartSyncConfig) -> u64 {
        match self {
            Self::Tier0Hot => cfg.tier0_minutes.max(1),
            Self::Tier1Warm => cfg.tier1_minutes.max(5),
            Self::Tier2Cool => cfg.tier2_minutes.max(15),
            Self::Tier3Cold => cfg.tier3_minutes.max(60),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderActivity {
    pub folder: String,
    pub last_modified_utc: Option<DateTime<Utc>>,
    pub last_synced_utc: Option<DateTime<Utc>>,
    pub recent_touches: u64,
    #[serde(default)]
    pub has_pending_local_changes: bool,
}

/// In-RAM activity ledger flushed lazily to disk (at most once every 5 minutes, only if dirty).
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SmartActivityLedger {
    pub folders: HashMap<String, FolderActivity>,
    #[serde(skip)]
    pub dirty: bool,
}

impl SmartActivityLedger {
    pub fn default_state_path() -> PathBuf {
        crate::config::app_local_data_dir().join("smart_state.json")
    }

    pub fn load_or_init(cfg: &AppConfig) -> Self {
        let path = Self::default_state_path();
        let mut ledger: Self = if let Ok(text) = fs::read_to_string(&path) {
            serde_json::from_str(&text).unwrap_or_default()
        } else {
            Self::default()
        };

        for f in cfg.all_offline_folders() {
            ledger.folders.entry(f.clone()).or_insert_with(|| FolderActivity {
                folder: f,
                last_modified_utc: None,
                last_synced_utc: None,
                recent_touches: 0,
                has_pending_local_changes: false,
            });
        }
        ledger
    }

    pub fn flush_if_dirty(&mut self) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let path = Self::default_state_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        fs::write(&path, json)?;
        self.dirty = false;
        Ok(())
    }

    /// Records a passive kernel write notification purely in RAM (0 disk I/O!).
    pub fn record_touch(&mut self, folder: &str) {
        let entry = self
            .folders
            .entry(folder.to_string())
            .or_insert_with(|| FolderActivity {
                folder: folder.to_string(),
                last_modified_utc: None,
                last_synced_utc: None,
                recent_touches: 0,
                has_pending_local_changes: false,
            });
        entry.last_modified_utc = Some(Utc::now());
        entry.recent_touches = entry.recent_touches.saturating_add(1);
        entry.has_pending_local_changes = true;
        self.dirty = true;
    }

    pub fn mark_synced(&mut self, folder: &str) {
        if let Some(entry) = self.folders.get_mut(folder) {
            entry.last_synced_utc = Some(Utc::now());
            entry.has_pending_local_changes = false;
            self.dirty = true;
        }
    }

    pub fn compute_tier(&self, folder: &str, smart_cfg: &SmartSyncConfig) -> SmartTier {
        if let Some(pin_key) = smart_cfg.pinned_tier_key(folder) {
            if let Some(pinned) = SmartTier::from_key(pin_key) {
                return pinned;
            }
        }
        let now = Utc::now();
        let Some(entry) = self.folders.get(folder) else {
            return SmartTier::Tier1Warm;
        };
        let Some(last_mod) = entry.last_modified_utc else {
            // Never touched yet: default to Tier 2 Cool until user edits it
            return SmartTier::Tier2Cool;
        };

        let elapsed = now - last_mod;
        if elapsed <= ChronoDuration::hours(smart_cfg.hot_window_hours) {
            SmartTier::Tier0Hot
        } else if elapsed <= ChronoDuration::hours(smart_cfg.warm_window_hours) {
            SmartTier::Tier1Warm
        } else if elapsed <= ChronoDuration::days(smart_cfg.cool_window_days) {
            SmartTier::Tier2Cool
        } else {
            SmartTier::Tier3Cold
        }
    }

    pub fn is_due_for_sync(&self, folder: &str, smart_cfg: &SmartSyncConfig) -> bool {
        let tier = self.compute_tier(folder, smart_cfg);
        let interval = ChronoDuration::minutes(tier.interval_minutes(smart_cfg) as i64);
        let Some(entry) = self.folders.get(folder) else {
            return true;
        };
        match entry.last_synced_utc {
            None => true,
            Some(last_sync) => (Utc::now() - last_sync) >= interval,
        }
    }
}

/// Returns true if a relative filename matches temp/OS/Office lock junk that should never trigger sync.
pub fn is_ignored_filename(rel_path: &str) -> bool {
    let name = Path::new(rel_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(rel_path)
        .to_ascii_lowercase();

    name.starts_with("~$")
        || name.ends_with(".tmp")
        || name.ends_with(".part")
        || name == ".ds_store"
        || name == "thumbs.db"
        || name == "desktop.ini"
        || name == ".lock"
}

/// Spawns a passive, 0%-idle-CPU Windows kernel `ReadDirectoryChangesW` watcher on `offline_root`.
/// Maps incoming NTFS write notifications to the owning configured offline folder and promotes it
/// to Smart Sync Tier 0 (5 min) purely in RAM.
#[cfg(windows)]
pub fn spawn_offline_activity_watcher(
    offline_root: String,
    cfg: Arc<Mutex<AppConfig>>,
    ledger: Arc<Mutex<SmartActivityLedger>>,
    shutdown: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let root_path = Path::new(&offline_root);
        let _ = fs::create_dir_all(root_path);

        let wide: Vec<u16> = offline_root
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let dir_handle: HANDLE = match unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                HANDLE::default(),
            )
        } {
            Ok(h) => h,
            Err(e) => {
                warn!("Offline watcher could not open {}: {}", offline_root, e);
                return;
            }
        };

        info!(
            "Smart Sync passive watcher active on {} (0% idle CPU / 0 idle disk IOPS)",
            offline_root
        );

        let mut buf = vec![0u8; 64 * 1024];
        let notify_filter =
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE;

        while !shutdown.load(Ordering::Relaxed) {
            let mut bytes_returned: u32 = 0;
            let ok = unsafe {
                ReadDirectoryChangesW(
                    dir_handle,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    true,
                    notify_filter,
                    Some(&mut bytes_returned),
                    None,
                    None,
                )
            };

            if ok.is_err() || bytes_returned == 0 {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            }

            let mut offset = 0usize;
            while offset < bytes_returned as usize {
                let info_ptr = unsafe { buf.as_ptr().add(offset) as *const FILE_NOTIFY_INFORMATION };
                let info_ref = unsafe { &*info_ptr };
                let name_len_u16 = (info_ref.FileNameLength as usize) / 2;
                let name_slice = unsafe {
                    std::slice::from_raw_parts(info_ref.FileName.as_ptr(), name_len_u16)
                };
                let rel_win = String::from_utf16_lossy(name_slice);
                let rel_slash = rel_win.replace('\\', "/");

                if !is_ignored_filename(&rel_slash) {
                    let configured_folders = cfg
                        .lock()
                        .map(|c| c.all_offline_folders())
                        .unwrap_or_default();
                    let rl = rel_slash.to_ascii_lowercase();
                    if let Some(matched) = configured_folders.iter().find(|f| {
                        let (_, raw_rel) = AppConfig::parse_folder_entry(f);
                        let fl = raw_rel.replace('\\', "/").trim_matches('/').to_ascii_lowercase();
                        !fl.is_empty() && (rl == fl || rl.starts_with(&format!("{}/", fl)))
                    }) {
                        if let Ok(mut guard) = ledger.lock() {
                            guard.record_touch(matched);
                        }
                        info!(
                            "Smart Sync: '{}' touched -> promoted to Tier 0 (Hot)",
                            matched
                        );
                    }
                }

                if info_ref.NextEntryOffset == 0 {
                    break;
                }
                offset += info_ref.NextEntryOffset as usize;
            }
        }

        unsafe {
            let _ = CloseHandle(dir_handle);
        }
    });
}

/// Spawns a passive `ReadDirectoryChangesW` watcher on the CFAPI Sync Root (e.g. `C:\Users\<user>\CloudStream`).
/// Whenever the user saves/modifies any file inside the Sync Root, it queues a debounced single-file
/// upload straight to the cloud remote via `rclone copyto` (0 disk scanning!).
#[cfg(windows)]
pub fn spawn_cfapi_upload_watcher(
    sync_root: String,
    upload_tx: tokio::sync::mpsc::UnboundedSender<String>,
    shutdown: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let root_path = Path::new(&sync_root);
        let _ = fs::create_dir_all(root_path);

        let wide: Vec<u16> = sync_root
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let dir_handle: HANDLE = match unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                HANDLE::default(),
            )
        } {
            Ok(h) => h,
            Err(e) => {
                warn!("CFAPI upload watcher could not open {}: {}", sync_root, e);
                return;
            }
        };

        info!(
            "CFAPI single-file upload watcher active on {} (passive NTFS events)",
            sync_root
        );

        let mut buf = vec![0u8; 64 * 1024];
        let notify_filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE;

        while !shutdown.load(Ordering::Relaxed) {
            let mut bytes_returned: u32 = 0;
            let ok = unsafe {
                ReadDirectoryChangesW(
                    dir_handle,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    true,
                    notify_filter,
                    Some(&mut bytes_returned),
                    None,
                    None,
                )
            };

            if ok.is_err() || bytes_returned == 0 {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            }

            let mut offset = 0usize;
            while offset < bytes_returned as usize {
                let info_ptr = unsafe { buf.as_ptr().add(offset) as *const FILE_NOTIFY_INFORMATION };
                let info_ref = unsafe { &*info_ptr };
                let name_len_u16 = (info_ref.FileNameLength as usize) / 2;
                let name_slice = unsafe {
                    std::slice::from_raw_parts(info_ref.FileName.as_ptr(), name_len_u16)
                };
                let rel_win = String::from_utf16_lossy(name_slice);
                let rel_slash = rel_win.replace('\\', "/");
                let full_path = root_path.join(&rel_win);

                if !is_ignored_filename(&rel_slash) && full_path.is_file() {
                    let _ = upload_tx.send(rel_slash);
                }

                if info_ref.NextEntryOffset == 0 {
                    break;
                }
                offset += info_ref.NextEntryOffset as usize;
            }
        }

        unsafe {
            let _ = CloseHandle(dir_handle);
        }
    });
}

/// Passive kernel filesystem watcher (`inotify` on Linux, `FSEvents` on macOS) for Smart Sync.
/// Sleeps at 0% idle CPU and promotes touched offline folders to Tier 0 (5 min) in RAM.
#[cfg(unix)]
pub fn spawn_offline_activity_watcher(
    offline_root: String,
    cfg: Arc<Mutex<AppConfig>>,
    ledger: Arc<Mutex<SmartActivityLedger>>,
    shutdown: Arc<AtomicBool>,
) {
    use notify::{EventKind, RecursiveMode, Watcher};
    use std::sync::mpsc;
    use std::time::Duration;

    std::thread::spawn(move || {
        let root_path = PathBuf::from(&offline_root);
        let _ = fs::create_dir_all(&root_path);

        let (tx, rx) = mpsc::channel();
        let mut watcher = match notify::recommended_watcher(move |res| {
            let _ = tx.send(res);
        }) {
            Ok(w) => w,
            Err(e) => {
                warn!("Smart Sync Unix watcher init failed: {}", e);
                return;
            }
        };

        if let Err(e) = watcher.watch(&root_path, RecursiveMode::Recursive) {
            warn!(
                "Smart Sync Unix watcher could not watch {}: {}",
                offline_root, e
            );
            return;
        }

        info!(
            "Smart Sync passive watcher active on {} (0% idle CPU / kernel events)",
            offline_root
        );

        while !shutdown.load(Ordering::Relaxed) {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(Ok(event)) => {
                    if !matches!(
                        event.kind,
                        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                    ) {
                        continue;
                    }
                    for p in event.paths {
                        let Ok(rel) = p.strip_prefix(&root_path) else {
                            continue;
                        };
                        let rel_slash = rel.to_string_lossy().replace('\\', "/");
                        if is_ignored_filename(&rel_slash) {
                            continue;
                        }
                        let configured_folders = cfg
                            .lock()
                            .map(|c| c.all_offline_folders())
                            .unwrap_or_default();
                        let rl = rel_slash.to_ascii_lowercase();
                        if let Some(matched) = configured_folders.iter().find(|f| {
                            let (_, raw_rel) = AppConfig::parse_folder_entry(f);
                            let fl = raw_rel.replace('\\', "/").trim_matches('/').to_ascii_lowercase();
                            !fl.is_empty() && (rl == fl || rl.starts_with(&format!("{}/", fl)))
                        }) {
                            if let Ok(mut guard) = ledger.lock() {
                                guard.record_touch(matched);
                            }
                            info!(
                                "Smart Sync: '{}' touched -> promoted to Tier 0 (Hot)",
                                matched
                            );
                        }
                    }
                }
                Ok(Err(e)) => warn!("Smart Sync watcher error: {}", e),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn spawn_cfapi_upload_watcher(
    _sync_root: String,
    _upload_tx: tokio::sync::mpsc::UnboundedSender<String>,
    _shutdown: Arc<AtomicBool>,
) {
    // CFAPI is Windows-only; Linux/macOS rely on rclone FUSE/NFS VFS write-back.
}
