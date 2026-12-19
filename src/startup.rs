#[cfg(windows)]
mod imp {
    use anyhow::{anyhow, Result};
    use std::path::PathBuf;
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
    };

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "CloudStream";

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Registers `cloudstream.exe run --minimized` in HKCU\...\Run so CloudStream starts quietly in the tray.
    pub fn enable_startup() -> Result<String> {
        let exe: PathBuf = std::env::current_exe()?;
        let cmd = format!("\"{}\" run --minimized", exe.display());

        let subkey_w = to_wide(RUN_KEY);
        let name_w = to_wide(VALUE_NAME);
        let data_w = to_wide(&cmd);

        unsafe {
            let mut hkey = HKEY::default();
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                0,
                KEY_WRITE,
                &mut hkey,
            )
            .ok()
            .map_err(|e| anyhow!("RegOpenKeyExW failed: {}", e))?;

            let bytes = std::slice::from_raw_parts(
                data_w.as_ptr() as *const u8,
                data_w.len() * std::mem::size_of::<u16>(),
            );
            let res = RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(bytes)).ok();
            let _ = RegCloseKey(hkey);
            res.map_err(|e| anyhow!("RegSetValueExW failed: {}", e))?;
        }

        Ok(cmd)
    }

    /// Removes CloudStream from HKCU\...\Run.
    pub fn disable_startup() -> Result<()> {
        let subkey_w = to_wide(RUN_KEY);
        let name_w = to_wide(VALUE_NAME);

        unsafe {
            let mut hkey = HKEY::default();
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                0,
                KEY_WRITE,
                &mut hkey,
            )
            .ok()
            .map_err(|e| anyhow!("RegOpenKeyExW failed: {}", e))?;

            let _ = RegDeleteValueW(hkey, PCWSTR(name_w.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
        Ok(())
    }

    /// Returns the currently registered startup command if enabled.
    pub fn get_startup_command() -> Option<String> {
        let subkey_w = to_wide(RUN_KEY);
        let name_w = to_wide(VALUE_NAME);

        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                0,
                KEY_READ,
                &mut hkey,
            )
            .is_err()
            {
                return None;
            }

            let mut buf = vec![0u8; 1024];
            let mut buf_len = buf.len() as u32;
            let ok = RegQueryValueExW(
                hkey,
                PCWSTR(name_w.as_ptr()),
                None,
                None,
                Some(buf.as_mut_ptr()),
                Some(&mut buf_len),
            )
            .is_ok();
            let _ = RegCloseKey(hkey);

            if !ok || buf_len < 2 {
                return None;
            }
            let u16_slice =
                std::slice::from_raw_parts(buf.as_ptr() as *const u16, (buf_len as usize) / 2);
            let trimmed = u16_slice
                .iter()
                .copied()
                .take_while(|&c| c != 0)
                .collect::<Vec<_>>();
            Some(String::from_utf16_lossy(&trimmed))
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use anyhow::Result;
    use directories::BaseDirs;
    use std::fs;
    use std::path::PathBuf;

    fn desktop_entry_path() -> PathBuf {
        if let Some(dirs) = BaseDirs::new() {
            dirs.config_dir().join("autostart").join("cloudstream.desktop")
        } else {
            PathBuf::from(".config/autostart/cloudstream.desktop")
        }
    }

    /// Creates `~/.config/autostart/cloudstream.desktop` for XDG login auto-start.
    pub fn enable_startup() -> Result<String> {
        let exe = std::env::current_exe()?;
        let exec_line = format!("\"{}\" run --minimized", exe.display());
        let path = desktop_entry_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=CloudStream\nComment=Lightweight cloud streaming, Smart Sync & SSD thermal guard\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            exec_line
        );
        fs::write(&path, content)?;
        Ok(path.display().to_string())
    }

    pub fn disable_startup() -> Result<()> {
        let path = desktop_entry_path();
        if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    pub fn get_startup_command() -> Option<String> {
        let path = desktop_entry_path();
        let text = fs::read_to_string(&path).ok()?;
        text.lines()
            .find_map(|l| l.strip_prefix("Exec=").map(|v| v.trim().to_string()))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use anyhow::Result;
    use std::fs;
    use std::path::PathBuf;

    fn plist_path() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join("com.cloudstream.agent.plist")
    }

    /// Creates a macOS LaunchAgent plist so CloudStream launches quietly on login.
    pub fn enable_startup() -> Result<String> {
        let exe = std::env::current_exe()?;
        let path = plist_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.cloudstream.agent</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>run</string>
        <string>--minimized</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#,
            exe.display()
        );
        fs::write(&path, plist)?;
        Ok(path.display().to_string())
    }

    pub fn disable_startup() -> Result<()> {
        let path = plist_path();
        if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    pub fn get_startup_command() -> Option<String> {
        let path = plist_path();
        if path.exists() {
            Some(path.display().to_string())
        } else {
            None
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    use anyhow::{anyhow, Result};
    pub fn enable_startup() -> Result<String> {
        Err(anyhow!("Auto-start is not implemented for this OS"))
    }
    pub fn disable_startup() -> Result<()> {
        Ok(())
    }
    pub fn get_startup_command() -> Option<String> {
        None
    }
}

pub use imp::{disable_startup, enable_startup, get_startup_command};
