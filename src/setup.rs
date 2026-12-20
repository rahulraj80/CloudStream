use crate::config::app_local_data_dir;
use crate::winfsp;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zip::ZipArchive;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Curated layman-friendly cloud providers shown as 1-click preset tiles in the Setup Wizard.
pub struct PopularProvider {
    pub label: &'static str,
    pub rclone_type: &'static str,
    pub suggested_name: &'static str,
    pub hint: &'static str,
}

pub const POPULAR_PROVIDERS: &[PopularProvider] = &[
    PopularProvider {
        label: "Microsoft OneDrive",
        rclone_type: "onedrive",
        suggested_name: "onedrive",
        hint: "Personal, Work / School & SharePoint",
    },
    PopularProvider {
        label: "Google Drive",
        rclone_type: "drive",
        suggested_name: "gdrive",
        hint: "Personal Gmail & Google Workspace",
    },
    PopularProvider {
        label: "Dropbox",
        rclone_type: "dropbox",
        suggested_name: "dropbox",
        hint: "Personal & Business Dropbox",
    },
    PopularProvider {
        label: "Box",
        rclone_type: "box",
        suggested_name: "box",
        hint: "Box cloud storage",
    },
    PopularProvider {
        label: "pCloud",
        rclone_type: "pcloud",
        suggested_name: "pcloud",
        hint: "Encrypted cloud drive",
    },
    PopularProvider {
        label: "MEGA",
        rclone_type: "mega",
        suggested_name: "mega",
        hint: "Email & password login",
    },
    PopularProvider {
        label: "Nextcloud / WebDAV",
        rclone_type: "webdav",
        suggested_name: "webdav",
        hint: "Nextcloud, ownCloud, Synology & WebDAV",
    },
    PopularProvider {
        label: "S3 / R2 / B2",
        rclone_type: "s3",
        suggested_name: "s3",
        hint: "AWS S3, Cloudflare R2, Backblaze, MinIO",
    },
    PopularProvider {
        label: "SFTP / SSH",
        rclone_type: "sftp",
        suggested_name: "sftp",
        hint: "Home server, NAS or VPS over SSH",
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrereqStatus {
    pub rclone_installed: bool,
    pub rclone_path: String,
    pub rclone_version: String,
    pub mount_engine_name: String,
    pub mount_driver_installed: bool,
    pub thermal_helper_active: bool,
    pub available_drive_letters: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedRemote {
    pub name: String,
    #[serde(rename = "type")]
    pub remote_type: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Prefix")]
    pub prefix: String,
    #[serde(rename = "Description")]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RcloneOptionExample {
    #[serde(rename = "Value")]
    pub value: String,
    #[serde(rename = "Help")]
    pub help: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RcloneOption {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Help", default)]
    pub help: String,
    #[serde(rename = "Default", default)]
    pub default: Option<serde_json::Value>,
    #[serde(rename = "Examples", default)]
    pub examples: Option<Vec<RcloneOptionExample>>,
    #[serde(rename = "Required", default)]
    pub required: bool,
    #[serde(rename = "IsPassword", default)]
    pub is_password: bool,
    #[serde(rename = "Type", default)]
    pub opt_type: String,
    #[serde(rename = "Exclusive", default)]
    pub exclusive: bool,
}

impl RcloneOption {
    pub fn default_as_string(&self) -> String {
        match &self.default {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Bool(b)) => b.to_string(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            _ => String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WizardPrompt {
    #[serde(rename = "State", default)]
    pub state: String,
    #[serde(rename = "Option", default)]
    pub option: Option<RcloneOption>,
    #[serde(rename = "Error", default)]
    pub error: String,
}

pub fn rclone_bin_filename() -> &'static str {
    if cfg!(windows) {
        "rclone.exe"
    } else {
        "rclone"
    }
}

pub fn portable_rclone_path() -> PathBuf {
    app_local_data_dir().join("bin").join(rclone_bin_filename())
}

pub fn friendly_provider_name(rclone_type: &str) -> String {
    match rclone_type.to_ascii_lowercase().as_str() {
        "onedrive" => "Microsoft OneDrive".into(),
        "drive" => "Google Drive".into(),
        "dropbox" => "Dropbox".into(),
        "box" => "Box".into(),
        "pcloud" => "pCloud".into(),
        "mega" => "MEGA".into(),
        "webdav" => "WebDAV / Nextcloud".into(),
        "s3" => "S3-Compatible".into(),
        "sftp" => "SFTP / SSH".into(),
        "b2" => "Backblaze B2".into(),
        "azureblob" => "Azure Blob".into(),
        "crypt" => "Encrypted (Crypt)".into(),
        "local" => "Local Disk".into(),
        "smb" => "SMB / Network Share".into(),
        other => other.to_string(),
    }
}

pub fn available_windows_drive_letters() -> Vec<String> {
    #[cfg(windows)]
    {
        let mut free = Vec::new();
        for ch in b'D'..=b'Z' {
            let letter = ch as char;
            let root = format!("{}:\\", letter);
            if !Path::new(&root).exists() {
                free.push(format!("{}:", letter));
            }
        }
        free
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

pub fn suggest_next_drive_letter(used_targets: &[String]) -> String {
    #[cfg(windows)]
    {
        let preferred = ["O:", "G:", "P:", "M:", "N:", "Q:", "R:", "S:", "T:", "U:", "V:", "W:", "X:", "Y:", "Z:"];
        let free = available_windows_drive_letters();
        for p in preferred {
            let taken = used_targets.iter().any(|u| u.eq_ignore_ascii_case(p));
            if !taken && free.iter().any(|f| f.eq_ignore_ascii_case(p)) {
                return p.to_string();
            }
        }
        for f in free {
            if !used_targets.iter().any(|u| u.eq_ignore_ascii_case(&f)) {
                return f;
            }
        }
        "O:".to_string()
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let base = format!("{}/CloudStream", home);
        if !used_targets.iter().any(|u| u == &base) {
            return base;
        }
        for i in 2..=20 {
            let cand = format!("{}/CloudStream_{}", home, i);
            if !used_targets.iter().any(|u| u == &cand) {
                return cand;
            }
        }
        base
    }
}

fn probe_rclone_version(path: &Path) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.arg("version")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let txt = String::from_utf8_lossy(&out.stdout);
    txt.lines()
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Probes configured path, portable CloudStream bin dir, standard OS install locations, and PATH.
pub fn detect_rclone_binary(configured: &str) -> Option<(PathBuf, String)> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        candidates.push(PathBuf::from(trimmed));
    }
    candidates.push(portable_rclone_path());

    #[cfg(windows)]
    {
        candidates.push(PathBuf::from(r"C:\Program Files\rclone\rclone.exe"));
        candidates.push(PathBuf::from(r"C:\Program Files (x86)\rclone\rclone.exe"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(&local)
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links")
                    .join("rclone.exe"),
            );
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            candidates.push(PathBuf::from(&profile).join("scoop").join("shims").join("rclone.exe"));
        }
        candidates.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin\rclone.exe"));
    }
    #[cfg(not(windows))]
    {
        candidates.push(PathBuf::from("/usr/local/bin/rclone"));
        candidates.push(PathBuf::from("/usr/bin/rclone"));
        candidates.push(PathBuf::from("/opt/homebrew/bin/rclone"));
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            candidates.push(dir.join(rclone_bin_filename()));
        }
    }

    for cand in candidates {
        if cand.exists() {
            if let Some(ver) = probe_rclone_version(&cand) {
                return Some((cand, ver));
            }
        }
    }
    None
}

pub fn check_thermal_helper_active() -> bool {
    #[cfg(windows)]
    {
        let cfg = crate::config::AppConfig::default_for_current_user();
        crate::thermal::read_ssd_thermal(&cfg.thermal).is_ok()
    }
    #[cfg(target_os = "linux")]
    {
        // Linux reads /sys/class/hwmon and /proc/diskstats natively without root!
        true
    }
    #[cfg(target_os = "macos")]
    {
        Path::new("/opt/homebrew/sbin/smartctl").exists()
            || Path::new("/usr/local/sbin/smartctl").exists()
            || std::env::var("PATH")
                .map(|p| std::env::split_paths(&p).any(|d| d.join("smartctl").exists()))
                .unwrap_or(false)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

pub fn check_prerequisites(configured_rclone: &str) -> PrereqStatus {
    let (rclone_installed, rclone_path, rclone_version) = match detect_rclone_binary(configured_rclone) {
        Some((p, ver)) => (true, p.to_string_lossy().into_owned(), ver),
        None => (false, configured_rclone.to_string(), "Not installed".into()),
    };
    PrereqStatus {
        rclone_installed,
        rclone_path,
        rclone_version,
        mount_engine_name: winfsp::mount_engine_name().to_string(),
        mount_driver_installed: winfsp::is_winfsp_installed(),
        thermal_helper_active: check_thermal_helper_active(),
        available_drive_letters: available_windows_drive_letters(),
    }
}

/// Zero-admin 1-click download & SHA-256-verified in-memory install of official unmodified `rclone`.
pub fn install_rclone_portable(progress: impl Fn(&str)) -> Result<(PathBuf, String)> {
    let os_slug = match std::env::consts::OS {
        "windows" => "windows",
        "linux" => "linux",
        "macos" => "osx",
        other => return Err(anyhow!("Unsupported OS for automatic rclone download: {}", other)),
    };
    let arch_slug = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => return Err(anyhow!("Unsupported CPU architecture for automatic rclone download: {}", other)),
    };

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(format!("CloudStream/{}", env!("CARGO_PKG_VERSION")))
        .build()?;

    progress("Checking latest official rclone release...");
    let version = client
        .get("https://downloads.rclone.org/version.txt")
        .send()?
        .error_for_status()?
        .text()?;
    let ver = version.trim();
    if ver.is_empty() || !ver.starts_with("rclone v") {
        let ver_clean = ver.trim_start_matches("rclone ").trim();
        if ver_clean.is_empty() {
            return Err(anyhow!("Unexpected version.txt response from downloads.rclone.org"));
        }
    }
    let ver_tag = ver.trim_start_matches("rclone ").trim();
    let zip_name = format!("rclone-{}-{}-{}.zip", ver_tag, os_slug, arch_slug);

    progress(&format!("Fetching official SHA256SUMS for {}...", ver_tag));
    let sums_url = format!("https://downloads.rclone.org/{}/SHA256SUMS", ver_tag);
    let sums_text = client
        .get(&sums_url)
        .send()?
        .error_for_status()?
        .text()?;
    let expected_hash = sums_text
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let file = parts.next()?.trim_start_matches('*');
            if file == zip_name {
                Some(hash.to_ascii_lowercase())
            } else {
                None
            }
        })
        .ok_or_else(|| anyhow!("Could not find {} in official SHA256SUMS", zip_name))?;

    progress(&format!("Downloading {}...", zip_name));
    let zip_url = format!("https://downloads.rclone.org/{}/{}", ver_tag, zip_name);
    let bytes = client
        .get(&zip_url)
        .send()?
        .error_for_status()?
        .bytes()?;

    progress("Verifying SHA-256 checksum...");
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let actual_hash = format!("{:x}", hasher.finalize());
    if actual_hash != expected_hash {
        return Err(anyhow!(
            "SHA-256 mismatch for {}! Expected {}, got {}",
            zip_name,
            expected_hash,
            actual_hash
        ));
    }

    progress("Extracting rclone binary (no admin rights required)...");
    let dest = portable_rclone_path();
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    let cursor = Cursor::new(bytes.as_ref());
    let mut archive = ZipArchive::new(cursor)?;
    let target_name = rclone_bin_filename();
    let mut extracted = false;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let entry_name = Path::new(entry.name())
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if entry_name.eq_ignore_ascii_case(target_name) {
            let mut buf = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut buf)?;
            let tmp_dest = dest.with_extension("tmp");
            fs::write(&tmp_dest, &buf)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = fs::metadata(&tmp_dest)?.permissions();
                perms.set_mode(0o755);
                fs::set_permissions(&tmp_dest, perms)?;
            }
            if dest.exists() {
                let _ = fs::remove_file(&dest);
            }
            fs::rename(&tmp_dest, &dest)?;
            extracted = true;
            break;
        }
    }

    if !extracted {
        return Err(anyhow!("Could not locate {} inside {}", target_name, zip_name));
    }

    let ver_line = probe_rclone_version(&dest).unwrap_or_else(|| format!("rclone {}", ver_tag));
    Ok((dest, ver_line))
}

/// 1-click zero-preinstall driver installer:
/// - Windows: Downloads the official signed WinFsp MSI directly from GitHub Releases and runs built-in `msiexec /passive` (no `winget` required!).
/// - Linux: Runs `pkexec` with distro-native package manager (`apt-get update && install`, `dnf`, `zypper`, `pacman`, `apk`).
/// - macOS: Built-in `rclone nfsmount` works out of the box with zero installs.
pub fn install_mount_driver(progress: impl Fn(&str)) -> Result<String> {
    #[cfg(windows)]
    {
        if winfsp::is_winfsp_installed() {
            return Ok("WinFsp is already installed.".into());
        }

        progress("Fetching latest official WinFsp MSI from GitHub Releases...");
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .user_agent(format!("CloudStream/{}", env!("CARGO_PKG_VERSION")))
            .build()?;
        let release_json: serde_json::Value = client
            .get("https://api.github.com/repos/winfsp/winfsp/releases/latest")
            .send()?
            .error_for_status()?
            .json()?;
        let msi_url = release_json["assets"]
            .as_array()
            .and_then(|assets| {
                assets.iter().find_map(|a| {
                    let name = a["name"].as_str()?;
                    if name.to_ascii_lowercase().ends_with(".msi") {
                        a["browser_download_url"].as_str().map(|s| s.to_string())
                    } else {
                        None
                    }
                })
            })
            .ok_or_else(|| anyhow!("No WinFsp MSI found in latest GitHub release."))?;

        progress("Downloading official signed WinFsp installer (no winget needed)...");
        let msi_bytes = client
            .get(&msi_url)
            .send()?
            .error_for_status()?
            .bytes()?;
        let msi_path = std::env::temp_dir().join("cloudstream-winfsp.msi");
        fs::write(&msi_path, &msi_bytes)?;

        progress("Installing WinFsp (approve UAC prompt if shown)...");
        let msi_str = msi_path.to_string_lossy().into_owned();
        let mut status = Command::new("msiexec.exe")
            .args(["/i", &msi_str, "/passive"])
            .status()
            .context("Failed to launch Windows Installer (msiexec.exe)")?;

        if !winfsp::is_winfsp_installed() {
            progress("Opening interactive WinFsp installer window...");
            status = Command::new("msiexec.exe")
                .args(["/i", &msi_str])
                .status()
                .context("Failed to launch interactive msiexec.exe")?;
        }
        let _ = fs::remove_file(&msi_path);

        if winfsp::is_winfsp_installed() {
            Ok("WinFsp installed successfully!".into())
        } else {
            Err(anyhow!(
                "WinFsp installer exited with {} and WinFsp was not detected.",
                status
            ))
        }
    }

    #[cfg(target_os = "linux")]
    {
        if winfsp::is_winfsp_installed() {
            return Ok("FUSE3 is already installed and ready.".into());
        }
        progress("Installing fuse3 via system package manager (pkexec)...");
        let status = if Path::new("/usr/bin/apt-get").exists() {
            Command::new("pkexec")
                .args(["sh", "-c", "apt-get update && apt-get install -y fuse3"])
                .status()
        } else if Path::new("/usr/bin/dnf").exists() {
            Command::new("pkexec")
                .args(["dnf", "install", "-y", "fuse3"])
                .status()
        } else if Path::new("/usr/bin/zypper").exists() {
            Command::new("pkexec")
                .args(["zypper", "--non-interactive", "install", "fuse3"])
                .status()
        } else if Path::new("/usr/bin/pacman").exists() {
            Command::new("pkexec")
                .args(["pacman", "-S", "--noconfirm", "fuse3"])
                .status()
        } else if Path::new("/sbin/apk").exists() || Path::new("/usr/bin/apk").exists() {
            Command::new("pkexec")
                .args(["apk", "add", "fuse3"])
                .status()
        } else {
            return Err(anyhow!(
                "No supported package manager detected. Please install `fuse3` manually."
            ));
        }
        .context("Failed to launch pkexec for fuse3 installation")?;

        if status.success() && winfsp::is_winfsp_installed() {
            Ok("FUSE3 installed successfully!".into())
        } else {
            Err(anyhow!("Package manager exited with {}", status))
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = progress;
        Ok("macOS built-in NFS mount (rclone nfsmount) is ready out of the box!".into())
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = progress;
        Err(anyhow!("Automatic mount driver install is not available on this OS."))
    }
}

/// Optional zero-Homebrew direct `macFUSE` installer on macOS.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub fn install_optional_macfuse(progress: impl Fn(&str)) -> Result<String> {
    if Path::new("/Library/Filesystems/macfuse.fs").exists() {
        return Ok("macFUSE is already installed.".into());
    }
    progress("Fetching latest official macFUSE release from GitHub...");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(format!("CloudStream/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let release_json: serde_json::Value = client
        .get("https://api.github.com/repos/macfuse/macfuse/releases/latest")
        .send()?
        .error_for_status()?
        .json()?;
    let dmg_url = release_json["assets"]
        .as_array()
        .and_then(|assets| {
            assets.iter().find_map(|a| {
                let name = a["name"].as_str()?;
                if name.to_ascii_lowercase().ends_with(".dmg") {
                    a["browser_download_url"].as_str().map(|s| s.to_string())
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| anyhow!("No macFUSE DMG found in latest GitHub release."))?;

    progress("Downloading official macFUSE disk image...");
    let dmg_bytes = client.get(&dmg_url).send()?.error_for_status()?.bytes()?;
    let dmg_path = std::env::temp_dir().join("cloudstream-macfuse.dmg");
    fs::write(&dmg_path, &dmg_bytes)?;

    progress("Mounting macFUSE installer...");
    let _ = Command::new("/usr/bin/hdiutil")
        .args(["attach", &dmg_path.to_string_lossy(), "-nobrowse"])
        .status();
    let _ = Command::new("/usr/bin/open")
        .arg("/Volumes/macFUSE/Install macFUSE.pkg")
        .status();
    Ok("Opened official macFUSE installer. Restart CloudStream after completing installation.".into())
}

/// Installs and starts the elevated `CloudStream-ThermalDaemon` scheduled task using built-in `schtasks.exe`.
/// Must be called from an elevated process (`cloudstream install-thermal-daemon`).
pub fn install_thermal_daemon_elevated(cfg_path: &Path) -> Result<String> {
    #[cfg(windows)]
    {
        let current_exe = std::env::current_exe().context("Could not locate current executable")?;
        let target_dir = PathBuf::from(r"C:\Program Files\CloudStream");
        let target_exe = target_dir.join("cloudstream.exe");
        fs::create_dir_all(&target_dir)
            .with_context(|| format!("Failed to create {}", target_dir.display()))?;

        let same_path = current_exe
            .to_string_lossy()
            .eq_ignore_ascii_case(&target_exe.to_string_lossy());
        if !same_path {
            let _ = Command::new("schtasks.exe")
                .args(["/End", "/TN", "CloudStream-ThermalDaemon"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status();
            std::thread::sleep(Duration::from_millis(300));
            fs::copy(&current_exe, &target_exe)
                .with_context(|| format!("Failed copying binary to {}", target_exe.display()))?;
        }

        let task_tr = format!(
            "\"{}\" --config \"{}\" thermal-daemon",
            target_exe.display(),
            cfg_path.display()
        );
        let create_status = Command::new("schtasks.exe")
            .args([
                "/Create",
                "/TN",
                "CloudStream-ThermalDaemon",
                "/TR",
                &task_tr,
                "/SC",
                "ONSTART",
                "/RU",
                "SYSTEM",
                "/RL",
                "HIGHEST",
                "/F",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .context("Failed to execute schtasks.exe /Create")?;
        if !create_status.success() {
            return Err(anyhow!(
                "schtasks.exe /Create exited with {} (Administrator privileges required).",
                create_status
            ));
        }

        let run_status = Command::new("schtasks.exe")
            .args(["/Run", "/TN", "CloudStream-ThermalDaemon"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .context("Failed to execute schtasks.exe /Run")?;
        if !run_status.success() {
            return Err(anyhow!("schtasks.exe /Run exited with {}", run_status));
        }
        Ok("CloudStream-ThermalDaemon installed and running!".into())
    }
    #[cfg(not(windows))]
    {
        let _ = cfg_path;
        Ok("Thermal helper daemon is only needed on Windows (Linux uses rootless hwmon natively).".into())
    }
}

/// Triggers a UAC-elevated `cloudstream install-thermal-daemon` call from the non-admin GUI (zero PowerShell needed!).
pub fn trigger_elevated_thermal_helper_install(cfg_path: &Path) -> Result<String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

        let exe = std::env::current_exe().context("Could not locate current executable")?;
        let verb_w: Vec<u16> = "runas\0".encode_utf16().collect();
        let file_w: Vec<u16> = exe
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let params = format!("--config \"{}\" install-thermal-daemon", cfg_path.display());
        let params_w: Vec<u16> = params
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let hinst = unsafe {
            ShellExecuteW(
                HWND::default(),
                PCWSTR(verb_w.as_ptr()),
                PCWSTR(file_w.as_ptr()),
                PCWSTR(params_w.as_ptr()),
                PCWSTR::null(),
                SW_HIDE,
            )
        };
        if (hinst.0 as isize) <= 32 {
            return Err(anyhow!(
                "UAC prompt was cancelled or declined (ShellExecute code {}).",
                hinst.0 as isize
            ));
        }

        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(500));
            if check_thermal_helper_active() {
                return Ok("Live SSD Thermal Helper enabled and streaming sensor data!".into());
            }
        }
        Ok("Thermal helper setup launched — sensor data will appear within a few seconds.".into())
    }
    #[cfg(not(windows))]
    {
        let _ = cfg_path;
        Ok("Linux/macOS do not require the Windows thermal helper daemon.".into())
    }
}

fn new_rclone_cmd(bin: &str, config_path: &str) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(["--config", config_path])
        .stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Ensures `rclone.conf` parent directory and file exist before running config commands.
fn ensure_rclone_conf(config_path: &str) {
    let p = Path::new(config_path);
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
}

pub fn list_remotes(bin: &str, config_path: &str) -> Result<Vec<DetectedRemote>> {
    ensure_rclone_conf(config_path);
    let out = new_rclone_cmd(bin, config_path)
        .args(["listremotes", "--json"])
        .output()
        .context("Failed to run rclone listremotes --json")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("Config file") && stderr.contains("not found") {
            return Ok(Vec::new());
        }
        return Err(anyhow!("rclone listremotes failed: {}", stderr.trim()));
    }
    let parsed: Vec<DetectedRemote> = serde_json::from_slice(&out.stdout).unwrap_or_default();
    Ok(parsed)
}

pub fn list_all_providers(bin: &str, config_path: &str) -> Result<Vec<ProviderInfo>> {
    let out = new_rclone_cmd(bin, config_path)
        .args(["config", "providers"])
        .output()
        .context("Failed to run rclone config providers")?;
    if !out.status.success() {
        return Err(anyhow!(
            "rclone config providers failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let mut list: Vec<ProviderInfo> = serde_json::from_slice(&out.stdout)?;
    list.sort_by(|a, b| a.description.to_lowercase().cmp(&b.description.to_lowercase()));
    Ok(list)
}

fn format_bytes_human(bytes: f64) -> String {
    if bytes >= 1_099_511_627_776.0 {
        format!("{:.2} TB", bytes / 1_099_511_627_776.0)
    } else if bytes >= 1_073_741_824.0 {
        format!("{:.1} GB", bytes / 1_073_741_824.0)
    } else if bytes >= 1_048_576.0 {
        format!("{:.1} MB", bytes / 1_048_576.0)
    } else {
        format!("{:.0} B", bytes)
    }
}

/// Tests connectivity to a remote and returns a human-readable quota/status summary.
pub fn test_remote_quota(bin: &str, config_path: &str, remote_name: &str) -> Result<String> {
    let spec = format!("{}:", remote_name);
    let out = new_rclone_cmd(bin, config_path)
        .args(["about", &spec, "--json"])
        .output()
        .context("Failed to run rclone about")?;
    if out.status.success() {
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
            let used = val["used"].as_f64();
            let total = val["total"].as_f64();
            let free = val["free"].as_f64();
            if let (Some(u), Some(t)) = (used, total) {
                if t > 0.0 {
                    let pct = (u / t * 100.0).clamp(0.0, 100.0);
                    return Ok(format!(
                        "Connected · {} / {} used ({:.0}%)",
                        format_bytes_human(u),
                        format_bytes_human(t),
                        pct
                    ));
                }
            }
            if let Some(f) = free {
                return Ok(format!("Connected · {} free", format_bytes_human(f)));
            }
            if let Some(u) = used {
                return Ok(format!("Connected · {} used", format_bytes_human(u)));
            }
            return Ok("Connected (quota supported)".into());
        }
    }

    // Fallback for remotes that do not support `rclone about` (e.g. S3 buckets, SFTP)
    let lsf = new_rclone_cmd(bin, config_path)
        .args(["lsf", &spec, "--max-depth", "1"])
        .output()
        .context("Failed to run rclone lsf")?;
    if lsf.status.success() {
        let count = String::from_utf8_lossy(&lsf.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        Ok(format!("Connected · {} top-level item{}", count, if count == 1 { "" } else { "s" }))
    } else {
        let err = String::from_utf8_lossy(&lsf.stderr);
        let first_line = err.lines().next().unwrap_or("Connection failed").trim();
        Err(anyhow!("{}", first_line))
    }
}

fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k == "type"
        || k.contains("token")
        || k.contains("pass")
        || k.contains("secret")
        || k.contains("private_key")
        || k.contains("key_pem")
}

/// Reads non-secret editable options for `remote_name` from `rclone config dump`.
pub fn get_editable_remote_options(
    bin: &str,
    config_path: &str,
    remote_name: &str,
) -> Result<BTreeMap<String, String>> {
    let out = new_rclone_cmd(bin, config_path)
        .args(["config", "dump"])
        .output()
        .context("Failed to run rclone config dump")?;
    if !out.status.success() {
        return Err(anyhow!(
            "rclone config dump failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let mut map = BTreeMap::new();
    if let Some(obj) = val.get(remote_name).and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if is_secret_key(k) {
                continue;
            }
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            } else {
                map.insert(k.clone(), v.to_string());
            }
        }
    }
    Ok(map)
}

pub fn update_remote_options(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    kvs: &BTreeMap<String, String>,
) -> Result<()> {
    let mut cmd = new_rclone_cmd(bin, config_path);
    cmd.args(["config", "update", remote_name, "--non-interactive"]);
    for (k, v) in kvs {
        cmd.arg(format!("{}={}", k.trim(), v));
    }
    let out = cmd.output().context("Failed to run rclone config update")?;
    if out.status.success() {
        Ok(())
    } else {
        Err(anyhow!(
            "rclone config update failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

pub fn delete_remote(bin: &str, config_path: &str, remote_name: &str) -> Result<()> {
    let out = new_rclone_cmd(bin, config_path)
        .args(["config", "delete", remote_name])
        .output()
        .context("Failed to run rclone config delete")?;
    if out.status.success() {
        Ok(())
    } else {
        Err(anyhow!(
            "rclone config delete failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn run_cancellable_rclone(
    mut cmd: Command,
    cancel_pid: &Arc<Mutex<Option<u32>>>,
) -> Result<std::process::Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let child = cmd.spawn().context("Failed to spawn rclone config wizard")?;
    let pid = child.id();
    if let Ok(mut g) = cancel_pid.lock() {
        *g = Some(pid);
    }
    let out = child.wait_with_output();
    if let Ok(mut g) = cancel_pid.lock() {
        if *g == Some(pid) {
            *g = None;
        }
    }
    Ok(out?)
}

pub fn cancel_active_wizard(cancel_pid: &Arc<Mutex<Option<u32>>>) {
    let pid_opt = cancel_pid.lock().ok().and_then(|mut g| g.take());
    if let Some(pid) = pid_opt {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW);
            let _ = cmd.status();
        }
        #[cfg(unix)]
        unsafe {
            let _ = libc::kill(pid as i32, libc::SIGTERM);
        }
    }
}

fn parse_wizard_output(out: std::process::Output) -> Result<WizardPrompt> {
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !stdout.is_empty() {
        if let Ok(prompt) = serde_json::from_str::<WizardPrompt>(&stdout) {
            return Ok(prompt);
        }
    }
    if !out.status.success() {
        let msg = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("rclone exited with {}", out.status)
        };
        return Err(anyhow!("{}", msg));
    }
    Ok(WizardPrompt {
        state: String::new(),
        option: None,
        error: String::new(),
    })
}

/// Starts a new remote setup using rclone's official `--non-interactive` JSON state machine.
pub fn wizard_start_create(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    provider_type: &str,
    cancel_pid: &Arc<Mutex<Option<u32>>>,
) -> Result<WizardPrompt> {
    ensure_rclone_conf(config_path);
    let mut cmd = Command::new(bin);
    cmd.args([
        "--config",
        config_path,
        "config",
        "create",
        remote_name,
        provider_type,
        "--non-interactive",
    ]);
    let out = run_cancellable_rclone(cmd, cancel_pid)?;
    parse_wizard_output(out)
}

/// Starts browser re-authentication for an existing remote using `--non-interactive`.
pub fn wizard_start_reconnect(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    cancel_pid: &Arc<Mutex<Option<u32>>>,
) -> Result<WizardPrompt> {
    ensure_rclone_conf(config_path);
    let remote_spec = format!("{}:", remote_name.trim_end_matches(':'));
    let mut cmd = Command::new(bin);
    cmd.args([
        "--config",
        config_path,
        "config",
        "reconnect",
        &remote_spec,
        "--non-interactive",
    ]);
    let out = run_cancellable_rclone(cmd, cancel_pid)?;
    parse_wizard_output(out)
}

/// Advances either a `create` or `reconnect` wizard step with the user's answer.
pub fn wizard_continue(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    is_reconnect: bool,
    state_token: &str,
    result_value: &str,
    cancel_pid: &Arc<Mutex<Option<u32>>>,
) -> Result<WizardPrompt> {
    ensure_rclone_conf(config_path);
    let mut cmd = Command::new(bin);
    cmd.args(["--config", config_path, "config"]);
    if is_reconnect {
        let remote_spec = format!("{}:", remote_name.trim_end_matches(':'));
        cmd.args([
            "reconnect",
            &remote_spec,
            "--continue",
            "--state",
            state_token,
            "--result",
            result_value,
            "--non-interactive",
        ]);
    } else {
        cmd.args([
            "update",
            remote_name,
            "--continue",
            "--state",
            state_token,
            "--result",
            result_value,
            "--non-interactive",
        ]);
    }
    let out = run_cancellable_rclone(cmd, cancel_pid)?;
    parse_wizard_output(out)
}
