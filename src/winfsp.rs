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

/// Human-friendly name of the native virtual filesystem mount engine on this OS.
pub fn mount_engine_name() -> &'static str {
    #[cfg(windows)]
    {
        "WinFsp"
    }
    #[cfg(target_os = "linux")]
    {
        "FUSE3"
    }
    #[cfg(target_os = "macos")]
    {
        "NFS / macFUSE"
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        "FUSE"
    }
}

/// Checks whether the OS virtual filesystem mount driver/runtime is available.
/// - Windows: WinFsp (`winfsp-x64.dll`)
/// - Linux:   Kernel FUSE (`/dev/fuse` + `fusermount3`/`fusermount`)
/// - macOS:   Built-in `rclone nfsmount` (always available) or `macFUSE`
pub fn is_winfsp_installed() -> bool {
    #[cfg(windows)]
    {
        Path::new(r"C:\Program Files (x86)\WinFsp\bin\winfsp-x64.dll").exists()
            || Path::new(r"C:\Program Files\WinFsp\bin\winfsp-x64.dll").exists()
    }
    #[cfg(target_os = "linux")]
    {
        Path::new("/dev/fuse").exists()
            || Path::new("/usr/bin/fusermount3").exists()
            || Path::new("/bin/fusermount3").exists()
            || Path::new("/usr/bin/fusermount").exists()
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

/// Detects the installed virtual filesystem mount driver version (best-effort, zero network I/O).
pub fn detect_mount_driver_version() -> Option<String> {
    #[cfg(windows)]
    {
        for dll in [
            r"C:\Program Files (x86)\WinFsp\bin\winfsp-x64.dll",
            r"C:\Program Files\WinFsp\bin\winfsp-x64.dll",
        ] {
            let p = Path::new(dll);
            if !p.exists() {
                continue;
            }
            if let Ok(bytes) = fs::read(p) {
                const SIG: [u8; 8] = [0xBD, 0x04, 0xEF, 0xFE, 0x00, 0x00, 0x01, 0x00];
                if let Some(idx) = bytes.windows(SIG.len()).position(|w| w == SIG) {
                    if idx + 16 <= bytes.len() {
                        let ms = u32::from_le_bytes([
                            bytes[idx + 8],
                            bytes[idx + 9],
                            bytes[idx + 10],
                            bytes[idx + 11],
                        ]);
                        let ls = u32::from_le_bytes([
                            bytes[idx + 12],
                            bytes[idx + 13],
                            bytes[idx + 14],
                            bytes[idx + 15],
                        ]);
                        let major = ms >> 16;
                        let minor = ms & 0xFFFF;
                        let build = ls >> 16;
                        let rev = ls & 0xFFFF;
                        if major > 0 {
                            if rev > 0 {
                                return Some(format!("v{}.{}.{}.{}", major, minor, build, rev));
                            } else if build > 0 {
                                return Some(format!("v{}.{}.{}", major, minor, build));
                            } else {
                                return Some(format!("v{}.{}", major, minor));
                            }
                        }
                    }
                }
            }
        }
        // Fallback: fsptool-x64.exe ver
        for tool in [
            r"C:\Program Files (x86)\WinFsp\bin\fsptool-x64.exe",
            r"C:\Program Files\WinFsp\bin\fsptool-x64.exe",
        ] {
            if !Path::new(tool).exists() {
                continue;
            }
            if let Ok(out) = Command::new(tool)
                .arg("ver")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            {
                if out.status.success() {
                    let txt = String::from_utf8_lossy(&out.stdout);
                    if let Some(first) = txt.split_whitespace().next() {
                        let v = first.trim_start_matches('v').trim_start_matches('V');
                        if !v.is_empty() && v.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                            return Some(format!("v{}", v));
                        }
                    }
                }
            }
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        for bin in [
            "/usr/bin/fusermount3",
            "/bin/fusermount3",
            "/usr/bin/fusermount",
            "fusermount3",
            "fusermount",
        ] {
            if let Ok(out) = Command::new(bin)
                .arg("-V")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            {
                if out.status.success() {
                    let txt = String::from_utf8_lossy(&out.stdout);
                    let ver = crate::setup::normalize_version_tag(&txt);
                    if ver.starts_with('v') && ver.len() > 1 {
                        return Some(ver);
                    }
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        if Path::new("/Library/Filesystems/macfuse.fs").exists() {
            Some("macFUSE".into())
        } else {
            Some("Built-in NFS".into())
        }
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Manages a virtual cloud mount (`O:` via WinFsp on Windows, `~/CloudStream` via FUSE3 on Linux,
/// or `rclone nfsmount`/macFUSE on macOS) backed by unmodified `rclone`.
pub struct WinFspMount {
    rclone_cfg: RcloneConfig,
    mount_cfg: WinFspConfig,
    log_path: std::path::PathBuf,
    child: Option<Child>,
}

impl WinFspMount {
    pub fn new(rclone_cfg: RcloneConfig, mount_cfg: WinFspConfig) -> Self {
        let safe_remote = crate::config::sanitize_segment(&rclone_cfg.remote_name);
        let log_path = crate::config::app_local_data_dir()
            .join("logs")
            .join(format!("mount_{}.log", safe_remote));
        Self {
            rclone_cfg,
            mount_cfg,
            log_path,
            child: None,
        }
    }

    pub fn remote_name(&self) -> &str {
        &self.rclone_cfg.remote_name
    }

    pub fn drive_target(&self) -> &str {
        &self.mount_cfg.drive_letter
    }

    /// Checks whether the spawned `rclone mount` child exited unexpectedly.
    /// Returns `Some(human_readable_reason)` if it exited, or `None` if still running (or reused).
    pub fn check_exited_error(&mut self) -> Option<String> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                self.child = None;
                let detail = crate::rclone_backend::last_error_from_log_file(&self.log_path)
                    .unwrap_or_else(|| format!("mount process exited ({})", status));
                Some(detail)
            }
            Ok(None) => None,
            Err(_) => None,
        }
    }

    pub fn is_drive_mounted(&self) -> bool {
        #[cfg(windows)]
        {
            let trimmed = self.mount_cfg.drive_letter.trim();
            if let Some(ch) = trimmed.chars().next() {
                let up = ch.to_ascii_uppercase();
                if ('A'..='Z').contains(&up) {
                    let bit = 1u32 << ((up as u8) - b'A');
                    return (crate::setup::logical_drives_bitmask() & bit) != 0;
                }
            }
            false
        }
        #[cfg(target_os = "linux")]
        {
            let target = self.mount_cfg.drive_letter.trim_end_matches('/');
            if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
                return mounts
                    .lines()
                    .any(|line| line.split_whitespace().nth(1) == Some(target));
            }
            false
        }
        #[cfg(target_os = "macos")]
        {
            let target = self.mount_cfg.drive_letter.trim_end_matches('/');
            if let Ok(out) = Command::new("mount").output() {
                let txt = String::from_utf8_lossy(&out.stdout);
                let needle = format!(" on {} ", target);
                return txt.contains(&needle);
            }
            false
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            false
        }
    }

    pub fn start(&mut self) -> Result<()> {
        if !self.mount_cfg.enabled {
            return Ok(());
        }
        if !is_winfsp_installed() {
            return Err(anyhow!(
                "{} runtime not detected. Install {} first.",
                mount_engine_name(),
                mount_engine_name()
            ));
        }
        if self.is_drive_mounted() {
            info!(
                "{} mount '{}' is already active; reusing mount.",
                mount_engine_name(),
                self.mount_cfg.drive_letter
            );
            return Ok(());
        }

        fs::create_dir_all(&self.mount_cfg.cache_dir)?;

        #[cfg(not(windows))]
        {
            fs::create_dir_all(&self.mount_cfg.drive_letter)?;
        }

        let log_dir = crate::config::app_local_data_dir().join("logs");
        fs::create_dir_all(&log_dir)?;
        let log_file = self.log_path.to_string_lossy().into_owned();
        // Truncate prior mount log so exit diagnostics always reflect the current launch attempt
        let _ = fs::write(&self.log_path, "");

        let remote_spec = format!("{}:", self.rclone_cfg.remote_name);

        #[cfg(target_os = "macos")]
        let subcommand = if Path::new("/Library/Filesystems/macfuse.fs").exists() {
            "mount"
        } else {
            "nfsmount"
        };
        #[cfg(not(target_os = "macos"))]
        let subcommand = "mount";

        #[allow(unused_mut)]
        let mut args = vec![
            subcommand.to_string(),
            remote_spec,
            self.mount_cfg.drive_letter.clone(),
            "--config".into(),
            self.rclone_cfg.config_path.clone(),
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

        #[cfg(windows)]
        {
            args.push("--volname".into());
            args.push(self.mount_cfg.volume_name.clone());
            if self.mount_cfg.network_mode {
                args.push("--network-mode".into());
            }
        }

        info!(
            "Mounting {} virtual drive {} ({})...",
            mount_engine_name(),
            self.mount_cfg.drive_letter,
            self.mount_cfg.volume_name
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
            .with_context(|| format!("Failed to spawn rclone {}", subcommand))?;
        crate::rclone_backend::assign_child_to_job(&child);
        self.child = Some(child);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            info!(
                "Stopping {} mount ({})...",
                mount_engine_name(),
                self.mount_cfg.drive_letter
            );
            let _ = child.kill();
            let _ = child.wait();

            #[cfg(target_os = "linux")]
            {
                let _ = Command::new("fusermount3")
                    .args(["-u", &self.mount_cfg.drive_letter])
                    .status()
                    .or_else(|_| {
                        Command::new("fusermount")
                            .args(["-u", &self.mount_cfg.drive_letter])
                            .status()
                    });
            }
            #[cfg(target_os = "macos")]
            {
                let _ = Command::new("umount")
                    .arg(&self.mount_cfg.drive_letter)
                    .status();
            }
        }
    }
}

impl Drop for WinFspMount {
    fn drop(&mut self) {
        self.stop();
    }
}
