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

#[derive(Debug, Deserialize)]
struct ListResponse {
    list: Vec<RcloneListItem>,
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

    /// Uploads a single locally modified file (e.g. saved inside the CFAPI Sync Root) to the cloud remote.
    pub fn upload_single_file(
        &self,
        local_file: &Path,
        remote_rel_path: &str,
        bwlimit: &str,
    ) -> Result<()> {
        if !local_file.exists() || !local_file.is_file() {
            return Ok(());
        }
        let remote_dst = format!(
            "{}:{}",
            self.cfg.remote_name,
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
            .stderr(Stdio::null());

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd.spawn()?;
        assign_child_to_job(&child);
        let status = child.wait()?;
        if status.success() {
            info!("Uploaded '{}' cleanly.", remote_rel_path);
            Ok(())
        } else {
            Err(anyhow!(
                "rclone copyto failed for '{}' (exit {})",
                remote_rel_path,
                status
            ))
        }
    }

    /// Runs a single folder `rclone bisync` with dynamic `(bwlimit, transfers)` from Performance/Thermal controller.
    pub fn run_bisync_folder(
        &self,
        bisync: &BisyncConfig,
        rel_folder: &str,
        effective_bwlimit: &str,
        effective_transfers: u32,
    ) -> Result<()> {
        let data_dir = crate::config::app_local_data_dir();
        let state_dir = data_dir.join("bisync_work");
        let log_dir = data_dir.join("logs");
        fs::create_dir_all(&state_dir)?;
        fs::create_dir_all(&log_dir)?;

        let filter_path = state_dir.join("filters.txt");
        fs::write(&filter_path, bisync.ignore_patterns.join("\n"))?;

        let local_path = rel_folder
            .split('/')
            .filter(|s| !s.is_empty())
            .fold(PathBuf::from(&bisync.offline_root), |acc, seg| acc.join(seg));
        fs::create_dir_all(&local_path)?;

        let remote_path = format!("{}:{}", self.cfg.remote_name, rel_folder);
        let safe_key: String = rel_folder
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let marker = state_dir.join(format!("{}.initialized", safe_key));
        let log_file = log_dir.join("bisync.log");

        let mut args = vec![
            "bisync".to_string(),
            local_path.to_string_lossy().into_owned(),
            remote_path,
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
            "INFO".into(),
        ];

        if effective_bwlimit != "0" && !effective_bwlimit.is_empty() {
            args.push("--bwlimit".into());
            args.push(effective_bwlimit.to_string());
        }

        if !marker.exists() {
            args.push("--resync".into());
            args.push("--resync-mode".into());
            args.push("path2".into());
        }

        info!(
            "Running rclone bisync for '{}' (bwlimit={}, transfers={})",
            rel_folder, effective_bwlimit, effective_transfers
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
            let _ = fs::write(&marker, chrono::Utc::now().to_rfc3339());
            info!("Bisync succeeded for '{}'", rel_folder);
            Ok(())
        } else {
            warn!("Bisync exited with {} for '{}'", status, rel_folder);
            Err(anyhow!(
                "rclone bisync failed for '{}' (exit {})",
                rel_folder,
                status
            ))
        }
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
