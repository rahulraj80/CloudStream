use crate::config::{RcloneConfig, WinFspConfig};
use anyhow::{anyhow, Context, Result};
use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use tracing::info;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Checks whether the WinFsp runtime driver/DLL is installed on this Windows machine.
pub fn is_winfsp_installed() -> bool {
    Path::new(r"C:\Program Files (x86)\WinFsp\bin\winfsp-x64.dll").exists()
        || Path::new(r"C:\Program Files\WinFsp\bin\winfsp-x64.dll").exists()
}

/// Manages a WinFsp virtual drive mount (e.g. O:\) backed by unmodified `rclone mount`
/// with SSD-protective VFS cache caps and network-mode anti-crawl flags.
pub struct WinFspMount {
    rclone_cfg: RcloneConfig,
    mount_cfg: WinFspConfig,
    child: Option<Child>,
}

impl WinFspMount {
    pub fn new(rclone_cfg: RcloneConfig, mount_cfg: WinFspConfig) -> Self {
        Self {
            rclone_cfg,
            mount_cfg,
            child: None,
        }
    }

    pub fn is_drive_mounted(&self) -> bool {
        let root = format!("{}\\", self.mount_cfg.drive_letter.trim_end_matches('\\'));
        Path::new(&root).exists()
    }

    pub fn start(&mut self) -> Result<()> {
        if !self.mount_cfg.enabled {
            return Ok(());
        }
        if !is_winfsp_installed() {
            return Err(anyhow!(
                "WinFsp runtime not detected (expected winfsp-x64.dll). Install WinFsp first."
            ));
        }
        if self.is_drive_mounted() {
            info!(
                "WinFsp drive {} is already mounted; reusing active mount.",
                self.mount_cfg.drive_letter
            );
            return Ok(());
        }

        fs::create_dir_all(&self.mount_cfg.cache_dir)?;
        let local_app = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
        let log_dir = format!(r"{}\CloudStream\logs", local_app);
        fs::create_dir_all(&log_dir)?;
        let log_file = format!(r"{}\winfsp_mount.log", log_dir);

        let remote_spec = format!("{}:", self.rclone_cfg.remote_name);
        let mut args = vec![
            "mount".to_string(),
            remote_spec,
            self.mount_cfg.drive_letter.clone(),
            "--config".into(),
            self.rclone_cfg.config_path.clone(),
            "--volname".into(),
            self.mount_cfg.volume_name.clone(),
            "--vfs-cache-mode".into(),
            "full".into(),
            "--vfs-cache-max-size".into(),
            self.mount_cfg.vfs_cache_max_size.clone(),
            "--vfs-cache-max-age".into(),
            self.mount_cfg.vfs_cache_max_age.clone(),
            "--vfs-write-back".into(),
            "5s".into(),
            "--vfs-read-chunk-size".into(),
            self.mount_cfg.vfs_read_chunk_size.clone(),
            "--vfs-read-chunk-size-limit".into(),
            self.mount_cfg.vfs_read_chunk_size_limit.clone(),
            "--dir-cache-time".into(),
            "5m".into(),
            "--poll-interval".into(),
            "1m".into(),
            "--transfers".into(),
            "2".into(),
            "--cache-dir".into(),
            self.mount_cfg.cache_dir.clone(),
            "--log-file".into(),
            log_file,
            "--log-level".into(),
            "INFO".into(),
        ];

        if self.mount_cfg.network_mode {
            args.push("--network-mode".into());
        }

        info!(
            "Mounting WinFsp virtual drive {} ({})...",
            self.mount_cfg.drive_letter, self.mount_cfg.volume_name
        );

        let mut cmd = Command::new(&self.rclone_cfg.binary_path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd
            .spawn()
            .with_context(|| "Failed to spawn rclone WinFsp mount")?;
        self.child = Some(child);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            info!("Stopping WinFsp mount ({})...", self.mount_cfg.drive_letter);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for WinFspMount {
    fn drop(&mut self) {
        self.stop();
    }
}
