use crate::config::{BisyncConfig, RcloneConfig};
use anyhow::{anyhow, Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tracing::{info, warn};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Assigns a spawned `rclone` child process to a shared Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Guarantees zero orphaned `rclone.exe` processes even
/// if `cloudstream.exe` exits unexpectedly or is force-terminated.
#[cfg(windows)]
pub fn assign_child_to_job(child: &Child) {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    static JOB_HANDLE: OnceLock<isize> = OnceLock::new();
    let job_raw = *JOB_HANDLE.get_or_init(|| unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else {
            return 0;
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        job.0 as isize
    });

    if job_raw != 0 {
        unsafe {
            let job = HANDLE(job_raw as *mut c_void);
            let proc_handle = HANDLE(child.as_raw_handle() as *mut c_void);
            let _ = AssignProcessToJobObject(job, proc_handle);
        }
    }
}

#[cfg(not(windows))]
pub fn assign_child_to_job(_child: &Child) {}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RcloneListItem {
    #[serde(rename = "Path")]
    pub path: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Size")]
    pub size: i64,
    #[serde(rename = "MimeType")]
    pub mime_type: Option<String>,
    #[serde(rename = "ModTime")]
    pub mod_time: String,
    #[serde(rename = "IsDir")]
    pub is_dir: bool,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct ListResponse {
    list: Vec<RcloneListItem>,
}

/// Extracts the most useful human-readable error line from rclone stderr or log text.
pub fn extract_last_error_line(text: &str) -> Option<String> {
    let mut fallback: Option<String> = None;
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = strip_rclone_log_prefix(trimmed);
        if cleaned.is_empty() {
            continue;
        }
        let up = trimmed.to_ascii_uppercase();
        if up.contains("CRITICAL") || up.contains("ERROR") || up.contains("FAILED TO") {
            return Some(cleaned.to_string());
        }
        if fallback.is_none() && !up.contains("NOTICE:") && !up.contains("INFO  :") {
            fallback = Some(cleaned.to_string());
        }
    }
    fallback
}

fn strip_rclone_log_prefix(line: &str) -> &str {
    let mut s = line.trim();
    // Strip leading "YYYY/MM/DD HH:MM:SS "
    if s.len() > 20
        && s.as_bytes().get(4) == Some(&b'/')
        && s.as_bytes().get(7) == Some(&b'/')
        && s.as_bytes().get(10) == Some(&b' ')
    {
        s = s[20..].trim();
    }
    for prefix in ["CRITICAL:", "ERROR :", "ERROR:", "NOTICE:", "WARNING:", "INFO :"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim();
        }
    }
    s
}

/// Reads the tail of an rclone log file (up to 16 KB) and extracts the latest error line.
pub fn last_error_from_log_file(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(16 * 1024);
    let _ = f.seek(SeekFrom::Start(start));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let txt = String::from_utf8_lossy(&buf);
    extract_last_error_line(&txt)
}

/// Manages an unmodified official `rclone rcd` daemon and provides typed async access
/// to cloud listings, byte-range streaming (for CFAPI FETCH_DATA), single-file upload, and bisync.
pub struct RcloneBackend {
    cfg: RcloneConfig,
    base_url: String,
    http: Client,
    rcd_child: Option<Child>,
}

impl RcloneBackend {
    pub fn new(cfg: RcloneConfig) -> Self {
        let base_url = format!("http://127.0.0.1:{}", cfg.rcd_port);
        let http = Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .expect("Failed to construct reqwest client");
        Self {
            cfg,
            base_url,
            http,
            rcd_child: None,
        }
    }

    pub fn binary_exists(&self) -> bool {
        let p = Path::new(&self.cfg.binary_path);
        if p.exists() {
            return true;
        }
        // Also support bare binary name (e.g. "rclone") resolved from PATH
        if !self.cfg.binary_path.contains('/') && !self.cfg.binary_path.contains('\\') {
            if let Ok(path_var) = std::env::var("PATH") {
                for dir in std::env::split_paths(&path_var) {
                    if dir.join(&self.cfg.binary_path).exists() {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn config_exists(&self) -> bool {
        Path::new(&self.cfg.config_path).exists()
    }

    #[allow(dead_code)]
    pub fn remote_name(&self) -> &str {
        &self.cfg.remote_name
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Launches `rclone rcd --rc-no-auth --rc-serve` bound strictly to 127.0.0.1.
    pub async fn start_rcd(&mut self) -> Result<()> {
        if !self.binary_exists() {
            return Err(anyhow!(
                "Official rclone binary not found at {}",
                self.cfg.binary_path
            ));
        }

        if self.ping().await.is_ok() {
            info!("Connected to existing rclone rcd at {}", self.base_url);
            return Ok(());
        }

        let addr = format!("127.0.0.1:{}", self.cfg.rcd_port);
        info!("Starting unmodified rclone rcd on {}...", addr);

        let log_dir = crate::config::app_local_data_dir().join("logs");
        let _ = fs::create_dir_all(&log_dir);
        let rcd_log = log_dir.join("rcd.log");
        let rcd_log_str = rcd_log.to_string_lossy().into_owned();

        let mut cmd = Command::new(&self.cfg.binary_path);
        cmd.args([
            "rcd",
            "--rc-addr",
            &addr,
            "--rc-no-auth",
            "--rc-serve",
            "--config",
            &self.cfg.config_path,
            "--log-file",
            &rcd_log_str,
            "--log-level",
            "NOTICE",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn {}", self.cfg.binary_path))?;
        assign_child_to_job(&child);

        for _ in 0..30 {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(anyhow!(
                    "rclone rcd exited early with {} (see {})",
                    status,
                    rcd_log.display()
                ));
            }
            if self.ping().await.is_ok() {
                info!("rclone rcd is online at {}", self.base_url);
                self.rcd_child = Some(child);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        self.rcd_child = Some(child);
        Err(anyhow!(
            "Timed out waiting for rclone rcd to start on {} (see {})",
            addr,
            rcd_log.display()
        ))
    }

    pub async fn ping(&self) -> Result<()> {
        let resp = self
            .http
            .post(format!("{}/rc/noop", self.base_url))
            .json(&serde_json::json!({}))
            .send()
            .await?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(anyhow!("rclone rcd noop returned {}", resp.status()))
        }
    }

    /// Lists entries in `<remote>:<subpath>` via `operations/list`.
    #[allow(dead_code)]
    pub async fn list_dir(&self, subpath: &str) -> Result<Vec<RcloneListItem>> {
        let fs_spec = format!("{}:", self.cfg.remote_name);
        let resp = self
            .http
            .post(format!("{}/operations/list", self.base_url))
            .json(&serde_json::json!({
                "fs": fs_spec,
                "remote": subpath.trim_start_matches('/'),
            }))
            .send()
            .await?
            .error_for_status()?;

        let parsed: ListResponse = resp.json().await?;
        Ok(parsed.list)
    }

    /// Fetches a specific byte range `[offset, offset + length - 1]` of a remote file.
    #[allow(dead_code)]
    pub async fn fetch_range(&self, remote_rel_path: &str, offset: u64, length: u64) -> Result<Vec<u8>> {
        if length == 0 {
            return Ok(Vec::new());
        }
        let encoded_path = remote_rel_path
            .trim_start_matches('/')
            .split('/')
            .map(|seg| urlencoding::encode(seg).into_owned())
            .collect::<Vec<_>>()
            .join("/");

        let url = format!(
            "{}/[{}:]/{}",
            self.base_url, self.cfg.remote_name, encoded_path
        );
        let end = offset + length - 1;
        let range_header = format!("bytes={}-{}", offset, end);

        let resp = self
            .http
            .get(&url)
            .header("Range", range_header)
            .send()
            .await?
            .error_for_status()?;

        let bytes = resp.bytes().await?;
        Ok(bytes.to_vec())
    }

    /// Uploads a single locally modified file (e.g. saved inside a CFAPI Sync Root) to a specific remote.
    pub fn upload_single_file_to_remote(
        &self,
        remote_name: &str,
        local_file: &Path,
        remote_rel_path: &str,
        bwlimit: &str,
    ) -> Result<()> {
        if !local_file.exists() || !local_file.is_file() {
            return Ok(());
        }
        let remote_dst = format!(
            "{}:{}",
            remote_name,
            remote_rel_path.trim_start_matches('/')
        );

        let mut args = vec![
            "copyto".to_string(),
            local_file.to_string_lossy().into_owned(),
            remote_dst.clone(),
            "--config".into(),
            self.cfg.config_path.clone(),
            "--log-level".into(),
            "NOTICE".into(),
        ];
        if bwlimit != "0" && !bwlimit.is_empty() {
            args.push("--bwlimit".into());
            args.push(bwlimit.to_string());
        }

        info!("Uploading single modified file '{}' -> {}", local_file.display(), remote_dst);
        let mut cmd = Command::new(&self.cfg.binary_path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd.spawn()?;
        assign_child_to_job(&child);
        let out = child.wait_with_output()?;
        if out.status.success() {
            info!("Uploaded '{}' to '{}' cleanly.", remote_rel_path, remote_name);
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let reason = extract_last_error_line(&stderr)
                .unwrap_or_else(|| format!("exit {}", out.status));
            Err(anyhow!(
                "Upload failed for '{}' -> '{}': {}",
                remote_rel_path,
                remote_name,
                reason
            ))
        }
    }

    /// Runs a single folder `rclone bisync` against a specific remote and local path, isolating bisync
    /// state per remote (while preserving legacy primary-remote state so existing folders never re-resync).
    pub fn run_bisync_for_remote(
        &self,
        remote_name: &str,
        remote_type: &str,
        is_primary_remote: bool,
        local_path: &Path,
        ignore_patterns: &[String],
        rel_folder: &str,
        effective_bwlimit: &str,
        effective_transfers: u32,
        allow_remote_mkdir_if_local_nonempty: bool,
    ) -> Result<()> {
        let data_dir = crate::config::app_local_data_dir();
        let legacy_state_dir = data_dir.join("bisync_work");
        let safe_remote = crate::config::sanitize_segment(remote_name);
        let remote_state_dir = legacy_state_dir.join(&safe_remote);
        let log_dir = data_dir.join("logs");
        fs::create_dir_all(&legacy_state_dir)?;
        fs::create_dir_all(&remote_state_dir)?;
        fs::create_dir_all(&log_dir)?;

        let safe_key = crate::config::sanitize_segment(rel_folder);
        let legacy_marker = legacy_state_dir.join(format!("{}.initialized", safe_key));
        let remote_marker = remote_state_dir.join(format!("{}.initialized", safe_key));

        // Preserve existing primary-remote bisync workdir so users upgrading from v0.5.0 do not trigger a resync
        let (state_dir, marker) = if is_primary_remote && legacy_marker.exists() && !remote_marker.exists() {
            (legacy_state_dir, legacy_marker)
        } else {
            (remote_state_dir, remote_marker)
        };

        // Write filters.txt ONLY if missing or contents actually changed (reduces SSD writes)
        let filter_path = state_dir.join("filters.txt");
        let desired_filters = ignore_patterns.join("\n");
        let needs_filter_write = fs::read_to_string(&filter_path)
            .map(|cur| cur != desired_filters)
            .unwrap_or(true);
        if needs_filter_write {
            fs::write(&filter_path, desired_filters)?;
        }
        fs::create_dir_all(local_path)?;

        let remote_path = format!("{}:{}", remote_name, rel_folder);
        let log_file = log_dir.join("bisync.log");

        let mut args = vec![
            "bisync".to_string(),
            local_path.to_string_lossy().into_owned(),
            remote_path.clone(),
            "--config".into(),
            self.cfg.config_path.clone(),
            "--filters-file".into(),
            filter_path.to_string_lossy().into_owned(),
            "--workdir".into(),
            state_dir.to_string_lossy().into_owned(),
            "--transfers".into(),
            effective_transfers.max(1).to_string(),
            "--checkers".into(),
            "4".into(),
            "--resilient".into(),
            "--recover".into(),
            "--conflict-resolve".into(),
            "newer".into(),
            "--log-file".into(),
            log_file.to_string_lossy().into_owned(),
            "--log-level".into(),
            "NOTICE".into(),
        ];

        if crate::setup::backend_supports_fast_list(remote_type) {
            args.push("--fast-list".into());
        }

        if effective_bwlimit != "0" && !effective_bwlimit.is_empty() {
            args.push("--bwlimit".into());
            args.push(effective_bwlimit.to_string());
        }

        if !marker.exists() {
            let local_has_entries = fs::read_dir(local_path)
                .ok()
                .and_then(|mut it| it.next())
                .is_some();
            if allow_remote_mkdir_if_local_nonempty && local_has_entries {
                let mut mk = Command::new(&self.cfg.binary_path);
                mk.args(["mkdir", &remote_path, "--config", &self.cfg.config_path])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                #[cfg(windows)]
                mk.creation_flags(CREATE_NO_WINDOW);
                let _ = mk.status();
                args.push("--resync".into());
                args.push("--resync-mode".into());
                args.push("newer".into());
            } else {
                args.push("--resync".into());
                args.push("--resync-mode".into());
                args.push("path2".into());
            }
        }

        info!(
            "Running rclone bisync [{}] for '{}' (bwlimit={}, transfers={})",
            remote_name, rel_folder, effective_bwlimit, effective_transfers
        );
        let mut cmd = Command::new(&self.cfg.binary_path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd.spawn()?;
        assign_child_to_job(&child);
        let status = child.wait()?;
        if status.success() {
            if !marker.exists() {
                let _ = fs::write(&marker, chrono::Utc::now().to_rfc3339());
            }
            info!("Bisync [{}] succeeded for '{}'", remote_name, rel_folder);
            Ok(())
        } else {
            let detail = last_error_from_log_file(&log_file)
                .unwrap_or_else(|| format!("exit {}", status));
            warn!("Bisync [{}] failed for '{}': {}", remote_name, rel_folder, detail);
            Err(anyhow!(
                "Bisync failed for '{}:{}': {}",
                remote_name,
                rel_folder,
                detail
            ))
        }
    }

    /// Runs a single folder `rclone bisync` with dynamic `(bwlimit, transfers)` from Performance/Thermal controller.
    #[allow(dead_code)]
    pub fn run_bisync_folder(
        &self,
        bisync: &BisyncConfig,
        rel_folder: &str,
        effective_bwlimit: &str,
        effective_transfers: u32,
    ) -> Result<()> {
        let local_path = rel_folder
            .split('/')
            .filter(|s| !s.is_empty())
            .fold(PathBuf::from(&bisync.offline_root), |acc, seg| acc.join(seg));
        self.run_bisync_for_remote(
            &self.cfg.remote_name,
            "",
            true,
            &local_path,
            &bisync.ignore_patterns,
            rel_folder,
            effective_bwlimit,
            effective_transfers,
            false,
        )
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.rcd_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for RcloneBackend {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Recursively removes stale `rclone bisync` lock files (`*.lck`) left behind after an abrupt stop.
pub fn cleanup_stale_bisync_locks_in(root: &Path) -> usize {
    if !root.exists() {
        return 0;
    }
    let mut removed = 0usize;
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            removed += cleanup_stale_bisync_locks_in(&p);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lck"))
            .unwrap_or(false)
        {
            if fs::remove_file(&p).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// Removes stale `*.lck` files under `%LOCALAPPDATA%\CloudStream\bisync_work` at daemon startup.
pub fn cleanup_stale_bisync_locks() -> usize {
    let root = crate::config::app_local_data_dir().join("bisync_work");
    cleanup_stale_bisync_locks_in(&root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_stale_bisync_locks_removes_only_lck_files() {
        let base = std::env::temp_dir().join(format!(
            "cloudstream_lck_test_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let sub = base.join("OneDrive_test");
        fs::create_dir_all(&sub).unwrap();
        let lck1 = base.join("root.lck");
        let lck2 = sub.join("folder.LCK");
        let lst = sub.join("folder.path1.lst");
        let init = sub.join("folder.initialized");
        fs::write(&lck1, "pid").unwrap();
        fs::write(&lck2, "pid").unwrap();
        fs::write(&lst, "data").unwrap();
        fs::write(&init, "ok").unwrap();

        let removed = cleanup_stale_bisync_locks_in(&base);
        assert_eq!(removed, 2);
        assert!(!lck1.exists());
        assert!(!lck2.exists());
        assert!(lst.exists());
        assert!(init.exists());

        let _ = fs::remove_dir_all(&base);
    }
}
