use crate::config::{ThermalConfig, ThermalPolicy};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
#[cfg(windows)]
use windows::Win32::System::Ioctl::{IOCTL_DISK_PERFORMANCE, IOCTL_STORAGE_QUERY_PROPERTY};
#[cfg(windows)]
use windows::Win32::System::IO::DeviceIoControl;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SsdThermalReading {
    /// Telemetry source: "nvme_smart", "windows_storage_temp", or "shared_telemetry"
    pub source: String,
    pub timestamp_utc: DateTime<Utc>,
    /// Primary / Composite SSD temperature in Celsius
    pub composite_temp_c: i32,
    /// All implemented NVMe / storage sensors (Celsius), in sensor order
    pub sensors_c: Vec<i32>,
    /// Highest temperature across composite + all sensors (universal across single- & multi-sensor SSDs)
    pub peak_temp_c: i32,
    /// Optional factory warning / critical thresholds (from NVMe Identify or Windows descriptor)
    pub warning_threshold_c: Option<i32>,
    pub critical_threshold_c: Option<i32>,
    /// Optional NVMe health fields
    pub critical_warning: Option<u8>,
    pub available_spare_pct: Option<u8>,
    pub percentage_used: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    /// Cumulative physical disk bytes read & written (extracted for free from SMART or IOCTL_DISK_PERFORMANCE)
    #[serde(default)]
    pub total_bytes_read: Option<u64>,
    #[serde(default)]
    pub total_bytes_written: Option<u64>,
}

/// Single point in the optional in-RAM temperature + throughput history ring buffer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySample {
    pub timestamp_utc: DateTime<Utc>,
    pub composite_temp_c: i32,
    pub peak_temp_c: i32,
    pub read_mb_s: f64,
    pub write_mb_s: f64,
}

impl SsdThermalReading {
    pub fn summary_line(&self) -> String {
        let sensor_str = if self.sensors_c.len() >= 2 {
            format!(
                "NAND={}°C | Controller={}°C | Peak={}°C",
                self.sensors_c[0], self.sensors_c[1], self.peak_temp_c
            )
        } else {
            format!("Temp={}°C", self.peak_temp_c)
        };
        let health = match (self.available_spare_pct, self.percentage_used) {
            (Some(sp), Some(wear)) => format!(" | Spare={}% | Wear={}%", sp, wear),
            _ => String::new(),
        };
        format!("SSD {} ({}){}", sensor_str, self.source, health)
    }

    pub fn compact_label(&self) -> String {
        if self.sensors_c.len() >= 2 {
            format!(
                "NAND {}°C / Ctrl {}°C",
                self.sensors_c[0], self.sensors_c[1]
            )
        } else {
            format!("{}°C", self.peak_temp_c)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThermalOverrideState {
    Cool,
    SoftThrottle,
    ThermalPause,
}

impl ThermalOverrideState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cool => "Cool (No Throttle)",
            Self::SoftThrottle => "Warm (Soft Throttle 15 MB/s)",
            Self::ThermalPause => "Hot (Paused for Cool-down)",
        }
    }
}

/// Evaluates whether Thermal Guard should override PerformanceProfile (with hysteresis).
pub fn evaluate_thermal_override(
    reading: Option<&SsdThermalReading>,
    policy: ThermalPolicy,
    max_composite_c: i32,
    currently_paused: bool,
) -> ThermalOverrideState {
    let Some((soft_c, pause_c, resume_c)) = policy.thresholds() else {
        return ThermalOverrideState::Cool;
    };
    let Some(r) = reading else {
        return ThermalOverrideState::Cool;
    };

    let effective_pause = match r.warning_threshold_c {
        Some(wc) if wc > 40 => pause_c.min(wc - 4),
        _ => pause_c,
    };

    if currently_paused {
        if r.peak_temp_c > resume_c || r.composite_temp_c > (max_composite_c - 4) {
            return ThermalOverrideState::ThermalPause;
        }
    }

    if r.peak_temp_c >= effective_pause || r.composite_temp_c >= max_composite_c {
        ThermalOverrideState::ThermalPause
    } else if r.peak_temp_c >= soft_c {
        ThermalOverrideState::SoftThrottle
    } else {
        ThermalOverrideState::Cool
    }
}

/// Universal SSD temperature + disk throughput reader with OS-native fallback chain:
/// - Windows: NVMe SMART Log Page 0x02 -> `StorageDeviceTemperatureProperty` -> shared telemetry JSON
/// - Linux:   Rootless `/sys/class/hwmon/` (nvme/drivetemp) + `/proc/diskstats` -> shared telemetry JSON
/// - macOS:   Optional `smartctl` JSON probe -> shared telemetry JSON
pub fn read_ssd_thermal(cfg: &ThermalConfig) -> Result<SsdThermalReading> {
    if let Ok(r) = read_direct_thermal(cfg.drive_index) {
        return Ok(r);
    }
    if let Ok(r) = read_shared_telemetry(&cfg.shared_telemetry_path) {
        return Ok(r);
    }
    #[cfg(windows)]
    {
        Err(anyhow!(
            "SSD thermal telemetry unavailable (run elevated or start `cloudstream thermal-daemon`)"
        ))
    }
    #[cfg(not(windows))]
    {
        Err(anyhow!(
            "SSD thermal telemetry unavailable on this host/VM (Thermal Guard in safe standby)"
        ))
    }
}

/// Reads SSD temperature directly from the OS hardware interface (used by `read_ssd_thermal` and `thermal-daemon`).
pub fn read_direct_thermal(drive_index: u32) -> Result<SsdThermalReading> {
    #[cfg(windows)]
    {
        read_nvme_smart_direct(drive_index)
            .or_else(|_| read_windows_storage_temp_direct(drive_index))
    }
    #[cfg(target_os = "linux")]
    {
        read_linux_hwmon_thermal(drive_index)
    }
    #[cfg(target_os = "macos")]
    {
        read_macos_smartctl_thermal(drive_index)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = drive_index;
        Err(anyhow!("Direct SSD telemetry not implemented on this OS"))
    }
}

pub fn write_shared_telemetry(path: &str, reading: &SsdThermalReading) -> Result<()> {
    let p = Path::new(path);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = format!("{}.tmp", path);
    let json = serde_json::to_string_pretty(reading)?;
    fs::write(&tmp, json)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn read_shared_telemetry(path: &str) -> Result<SsdThermalReading> {
    let text = fs::read_to_string(path)?;
    let mut r: SsdThermalReading = serde_json::from_str(&text)?;
    let age_secs = (Utc::now() - r.timestamp_utc).num_seconds();
    if age_secs > 120 {
        return Err(anyhow!("Shared telemetry is stale ({}s old)", age_secs));
    }
    r.source = "shared_telemetry".to_string();
    Ok(r)
}

#[cfg(windows)]
fn open_physical_drive(drive_index: u32) -> Result<HANDLE> {
    let device_path = format!(r"\\.\PhysicalDrive{}", drive_index);
    let wide: Vec<u16> = device_path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            HANDLE::default(),
        )
    }
    .map_err(|e| anyhow!("CreateFileW({}) failed: {}", device_path, e))
}

/// Zero-I/O kernel counter read via `IOCTL_DISK_PERFORMANCE` (returns cumulative BytesRead, BytesWritten).
#[cfg(windows)]
fn query_disk_perf_bytes(handle: HANDLE) -> Option<(u64, u64)> {
    let mut out = [0u8; 256];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_PERFORMANCE,
            None,
            0,
            Some(out.as_mut_ptr() as *mut c_void),
            out.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    if ok.is_ok() && returned >= 16 {
        let read_b = i64::from_le_bytes(out[0..8].try_into().unwrap()).max(0) as u64;
        let write_b = i64::from_le_bytes(out[8..16].try_into().unwrap()).max(0) as u64;
        Some((read_b, write_b))
    } else {
        None
    }
}

#[cfg(windows)]
pub fn read_nvme_smart_direct(drive_index: u32) -> Result<SsdThermalReading> {
    let handle = open_physical_drive(drive_index)?;
    let smart_res = query_nvme_log_page_02(handle);
    let thresholds = query_nvme_identify_temps(handle).ok();
    let disk_perf = query_disk_perf_bytes(handle);
    unsafe {
        let _ = CloseHandle(handle);
    }

    let mut reading = smart_res?;
    if let Some((wc, cc)) = thresholds {
        reading.warning_threshold_c = Some(wc);
        reading.critical_threshold_c = Some(cc);
    }
    // Prefer exact byte-granularity IOCTL_DISK_PERFORMANCE if available (better resolution than 512KB NVMe units)
    if let Some((rb, wb)) = disk_perf {
        reading.total_bytes_read = Some(rb);
        reading.total_bytes_written = Some(wb);
    }
    Ok(reading)
}

#[cfg(windows)]
fn query_nvme_log_page_02(handle: HANDLE) -> Result<SsdThermalReading> {
    const HEADER_SIZE: usize = 8;
    const PROTO_SIZE: usize = 40;
    const LOG_SIZE: usize = 512;
    let mut buffer = vec![0u8; HEADER_SIZE + PROTO_SIZE + LOG_SIZE];

    for prop_id in [50i32, 49i32] {
        buffer.fill(0);
        buffer[0..4].copy_from_slice(&prop_id.to_le_bytes());
        buffer[4..8].copy_from_slice(&0i32.to_le_bytes());
        buffer[8..12].copy_from_slice(&3i32.to_le_bytes());
        buffer[12..16].copy_from_slice(&2i32.to_le_bytes());
        buffer[16..20].copy_from_slice(&2i32.to_le_bytes());
        buffer[20..24].copy_from_slice(&0i32.to_le_bytes());
        buffer[24..28].copy_from_slice(&(PROTO_SIZE as i32).to_le_bytes());
        buffer[28..32].copy_from_slice(&(LOG_SIZE as i32).to_le_bytes());

        let mut bytes_returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some(buffer.as_ptr() as *const c_void),
                buffer.len() as u32,
                Some(buffer.as_mut_ptr() as *mut c_void),
                buffer.len() as u32,
                Some(&mut bytes_returned),
                None,
            )
        };

        if ok.is_ok() {
            let data_offset = 8 + i32::from_le_bytes(buffer[24..28].try_into().unwrap()) as usize;
            let data_len = i32::from_le_bytes(buffer[28..32].try_into().unwrap()) as usize;
            if data_len >= 512 && data_offset + 512 <= buffer.len() {
                return Ok(parse_nvme_smart(&buffer[data_offset..data_offset + 512]));
            }
        }
    }
    Err(anyhow!("NVMe SMART Log Page 0x02 query failed"))
}

#[cfg(windows)]
fn query_nvme_identify_temps(handle: HANDLE) -> Result<(i32, i32)> {
    const HEADER_SIZE: usize = 8;
    const PROTO_SIZE: usize = 40;
    const ID_SIZE: usize = 4096;
    let mut buffer = vec![0u8; HEADER_SIZE + PROTO_SIZE + ID_SIZE];

    for prop_id in [49i32, 50i32] {
        buffer.fill(0);
        buffer[0..4].copy_from_slice(&prop_id.to_le_bytes());
        buffer[4..8].copy_from_slice(&0i32.to_le_bytes());
        buffer[8..12].copy_from_slice(&3i32.to_le_bytes());
        buffer[12..16].copy_from_slice(&1i32.to_le_bytes());
        buffer[16..20].copy_from_slice(&1i32.to_le_bytes());
        buffer[20..24].copy_from_slice(&0i32.to_le_bytes());
        buffer[24..28].copy_from_slice(&(PROTO_SIZE as i32).to_le_bytes());
        buffer[28..32].copy_from_slice(&(ID_SIZE as i32).to_le_bytes());

        let mut bytes_returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some(buffer.as_ptr() as *const c_void),
                buffer.len() as u32,
                Some(buffer.as_mut_ptr() as *mut c_void),
                buffer.len() as u32,
                Some(&mut bytes_returned),
                None,
            )
        };
        if ok.is_ok() {
            let off = 8 + i32::from_le_bytes(buffer[24..28].try_into().unwrap()) as usize;
            let len = i32::from_le_bytes(buffer[28..32].try_into().unwrap()) as usize;
            if len >= 4096 && off + 4096 <= buffer.len() {
                let id = &buffer[off..off + 4096];
                let wc_k = u16::from_le_bytes([id[266], id[267]]) as i32;
                let cc_k = u16::from_le_bytes([id[268], id[269]]) as i32;
                if wc_k > 273 && cc_k > 273 {
                    return Ok((wc_k - 273, cc_k - 273));
                }
            }
        }
    }
    Err(anyhow!("Identify Controller temperature thresholds unavailable"))
}

#[cfg(windows)]
fn parse_nvme_smart(s: &[u8]) -> SsdThermalReading {
    let composite_c = (u16::from_le_bytes([s[1], s[2]]) as i32) - 273;
    let mut sensors = Vec::new();
    for i in 0..8 {
        let off = 200 + i * 2;
        let k = u16::from_le_bytes([s[off], s[off + 1]]) as i32;
        if k > 200 && k < 500 {
            sensors.push(k - 273);
        }
    }
    let peak = sensors.iter().copied().fold(composite_c, i32::max);
    let data_units_read = u64::from_le_bytes(s[32..40].try_into().unwrap());
    let data_units_written = u64::from_le_bytes(s[48..56].try_into().unwrap());

    SsdThermalReading {
        source: "nvme_smart".into(),
        timestamp_utc: Utc::now(),
        composite_temp_c: composite_c,
        sensors_c: sensors,
        peak_temp_c: peak,
        warning_threshold_c: None,
        critical_threshold_c: None,
        critical_warning: Some(s[0]),
        available_spare_pct: Some(s[3]),
        percentage_used: Some(s[5]),
        power_on_hours: Some(u64::from_le_bytes(s[128..136].try_into().unwrap())),
        unsafe_shutdowns: Some(u64::from_le_bytes(s[144..152].try_into().unwrap())),
        media_errors: Some(u64::from_le_bytes(s[160..168].try_into().unwrap())),
        total_bytes_read: Some(data_units_read.saturating_mul(512_000)),
        total_bytes_written: Some(data_units_written.saturating_mul(512_000)),
    }
}

#[cfg(windows)]
pub fn read_windows_storage_temp_direct(drive_index: u32) -> Result<SsdThermalReading> {
    let handle = open_physical_drive(drive_index)?;
    let mut query = [0u8; 12];
    query[0..4].copy_from_slice(&54i32.to_le_bytes());
    query[4..8].copy_from_slice(&0i32.to_le_bytes());

    let mut out = vec![0u8; 512];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(query.as_ptr() as *const c_void),
            query.len() as u32,
            Some(out.as_mut_ptr() as *mut c_void),
            out.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    let disk_perf = query_disk_perf_bytes(handle);
    unsafe {
        let _ = CloseHandle(handle);
    }
    ok.map_err(|e| anyhow!("StorageDeviceTemperatureProperty failed: {}", e))?;

    if (returned as usize) < 40 {
        return Err(anyhow!("StorageDeviceTemperatureProperty returned too few bytes"));
    }
    let crit = i16::from_le_bytes([out[8], out[9]]) as i32;
    let warn = i16::from_le_bytes([out[10], out[11]]) as i32;
    let count = u16::from_le_bytes([out[12], out[13]]) as usize;

    let mut sensors = Vec::new();
    for i in 0..count.min(16) {
        let off = 24 + i * 16;
        if off + 4 <= out.len() {
            let t = i16::from_le_bytes([out[off + 2], out[off + 3]]) as i32;
            if t > -40 && t < 150 {
                sensors.push(t);
            }
        }
    }
    if sensors.is_empty() {
        return Err(anyhow!("No valid temperature sensors in StorageDeviceTemperatureProperty"));
    }
    let composite = sensors[0];
    let peak = sensors.iter().copied().fold(composite, i32::max);

    Ok(SsdThermalReading {
        source: "windows_storage_temp".into(),
        timestamp_utc: Utc::now(),
        composite_temp_c: composite,
        sensors_c: sensors,
        peak_temp_c: peak,
        warning_threshold_c: if warn > 0 && warn < 150 { Some(warn) } else { None },
        critical_threshold_c: if crit > 0 && crit < 150 { Some(crit) } else { None },
        critical_warning: None,
        available_spare_pct: None,
        percentage_used: None,
        power_on_hours: None,
        unsafe_shutdowns: None,
        media_errors: None,
        total_bytes_read: disk_perf.map(|p| p.0),
        total_bytes_written: disk_perf.map(|p| p.1),
    })
}

/// Rootless Linux NVMe / SATA SSD thermal + disk throughput reader via `/sys/class/hwmon/` and `/proc/diskstats`.
#[cfg(target_os = "linux")]
fn read_linux_hwmon_thermal(drive_index: u32) -> Result<SsdThermalReading> {
    let hwmon_root = Path::new("/sys/class/hwmon");
    let mut storage_hwmons: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(hwmon_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Ok(name) = fs::read_to_string(p.join("name")) {
                let n = name.trim().to_ascii_lowercase();
                if n == "nvme" || n == "drivetemp" || n.starts_with("sata") || n.starts_with("scsi") {
                    storage_hwmons.push(p);
                }
            }
        }
    }
    storage_hwmons.sort();

    let disk_io = read_linux_proc_diskstats();

    if let Some(dir) = storage_hwmons.get(drive_index as usize).or_else(|| storage_hwmons.first()) {
        let mut sensors = Vec::new();
        let mut warn_c: Option<i32> = None;
        let mut crit_c: Option<i32> = None;

        for idx in 1..=8 {
            let inp = dir.join(format!("temp{}_input", idx));
            if let Ok(raw) = fs::read_to_string(&inp) {
                if let Ok(mc) = raw.trim().parse::<i32>() {
                    let c = mc / 1000;
                    if c > -40 && c < 150 {
                        sensors.push(c);
                    }
                }
            }
            if warn_c.is_none() {
                if let Ok(raw) = fs::read_to_string(dir.join(format!("temp{}_max", idx))) {
                    if let Ok(mc) = raw.trim().parse::<i32>() {
                        let c = mc / 1000;
                        if c > 40 && c < 130 {
                            warn_c = Some(c);
                        }
                    }
                }
            }
            if crit_c.is_none() {
                if let Ok(raw) = fs::read_to_string(dir.join(format!("temp{}_crit", idx))) {
                    if let Ok(mc) = raw.trim().parse::<i32>() {
                        let c = mc / 1000;
                        if c > 40 && c < 140 {
                            crit_c = Some(c);
                        }
                    }
                }
            }
        }

        if !sensors.is_empty() {
            let composite = sensors[0];
            let peak = sensors.iter().copied().fold(composite, i32::max);
            return Ok(SsdThermalReading {
                source: "linux_hwmon".into(),
                timestamp_utc: Utc::now(),
                composite_temp_c: composite,
                sensors_c: sensors,
                peak_temp_c: peak,
                warning_threshold_c: warn_c,
                critical_threshold_c: crit_c,
                critical_warning: None,
                available_spare_pct: None,
                percentage_used: None,
                power_on_hours: None,
                unsafe_shutdowns: None,
                media_errors: None,
                total_bytes_read: disk_io.map(|d| d.0),
                total_bytes_written: disk_io.map(|d| d.1),
            });
        }
    }

    Err(anyhow!(
        "No Linux storage hwmon sensor found (nvme/drivetemp); Thermal Guard in standby"
    ))
}

#[cfg(target_os = "linux")]
fn read_linux_proc_diskstats() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/diskstats").ok()?;
    let mut read_sectors: u64 = 0;
    let mut write_sectors: u64 = 0;
    let mut found = false;

    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let dev = cols[2];
        let is_whole_nvme = dev.starts_with("nvme") && !dev.contains('p');
        let is_whole_sd = (dev.starts_with("sd") || dev.starts_with("vd"))
            && dev.len() == 3
            && dev.chars().nth(2).map(|c| c.is_ascii_alphabetic()).unwrap_or(false);
        if is_whole_nvme || is_whole_sd {
            if let (Ok(rs), Ok(ws)) = (cols[5].parse::<u64>(), cols[9].parse::<u64>()) {
                read_sectors = read_sectors.saturating_add(rs);
                write_sectors = write_sectors.saturating_add(ws);
                found = true;
            }
        }
    }

    if found {
        Some((read_sectors.saturating_mul(512), write_sectors.saturating_mul(512)))
    } else {
        None
    }
}

/// Optional macOS SSD thermal reader via `smartctl -j -A /dev/diskN` if `smartmontools` is installed.
#[cfg(target_os = "macos")]
fn read_macos_smartctl_thermal(drive_index: u32) -> Result<SsdThermalReading> {
    let dev = format!("/dev/disk{}", drive_index);
    let out = std::process::Command::new("smartctl")
        .args(["-j", "-A", &dev])
        .output()?;
    let val: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let temp = val
        .get("temperature")
        .and_then(|t| t.get("current"))
        .and_then(|c| c.as_i64())
        .ok_or_else(|| anyhow!("No temperature field in smartctl JSON"))? as i32;
    let spare = val
        .get("nvme_smart_health_information_log")
        .and_then(|l| l.get("available_spare"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u8);
    let wear = val
        .get("nvme_smart_health_information_log")
        .and_then(|l| l.get("percentage_used"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u8);

    Ok(SsdThermalReading {
        source: "macos_smartctl".into(),
        timestamp_utc: Utc::now(),
        composite_temp_c: temp,
        sensors_c: vec![temp],
        peak_temp_c: temp,
        warning_threshold_c: None,
        critical_threshold_c: None,
        critical_warning: None,
        available_spare_pct: spare,
        percentage_used: wear,
        power_on_hours: None,
        unsafe_shutdowns: None,
        media_errors: None,
        total_bytes_read: None,
        total_bytes_written: None,
    })
}
