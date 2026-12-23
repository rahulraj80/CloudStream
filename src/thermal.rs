use crate::config::{ThermalConfig, ThermalMonitorMethod, ThermalPolicy};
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedDriveInfo {
    pub model: String,
    pub bus_type: String,
    pub recommended_method: ThermalMonitorMethod,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SsdThermalReading {
    /// Telemetry source: "nvme_smart", "windows_storage_temp", "ata_smart", or "shared:<source>"
    pub source: String,
    pub timestamp_utc: DateTime<Utc>,
    /// Detected physical drive model (e.g. "MTFDDAV256TBN")
    #[serde(default)]
    pub drive_model: Option<String>,
    /// Detected physical drive bus type (e.g. "SATA", "NVMe", "USB")
    #[serde(default)]
    pub drive_bus: Option<String>,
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
/// - Windows: Auto-detects drive bus type via `StorageDeviceProperty (0)` and runs the appropriate
///            probe order across NVMe SMART Log Page 0x02, ATA/SATA SMART (`SMART_RCV_DRIVE_DATA`),
///            and `StorageDeviceTemperatureProperty (54)`, falling back to shared telemetry JSON
/// - Linux:   Rootless `/sys/class/hwmon/` (nvme/drivetemp) + `/proc/diskstats` -> shared telemetry JSON
/// - macOS:   Optional `smartctl` JSON probe -> shared telemetry JSON
pub fn read_ssd_thermal(cfg: &ThermalConfig) -> Result<SsdThermalReading> {
    if let Ok(r) = read_direct_thermal(cfg.drive_index, cfg.monitor_method) {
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

/// Parses a Windows `STORAGE_DEVICE_DESCRIPTOR` buffer from `IOCTL_STORAGE_QUERY_PROPERTY (PropertyId=0)`.
#[cfg(any(windows, test))]
pub fn parse_storage_device_descriptor(buf: &[u8]) -> Option<DetectedDriveInfo> {
    if buf.len() < 29 {
        return None;
    }
    let vendor_off = u32::from_le_bytes(buf[12..16].try_into().ok()?) as usize;
    let product_off = u32::from_le_bytes(buf[16..20].try_into().ok()?) as usize;
    let bus_code = buf[28];

    let read_cstr = |off: usize| -> String {
        if off == 0 || off >= buf.len() {
            return String::new();
        }
        let slice = &buf[off..];
        let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        String::from_utf8_lossy(&slice[..end]).trim().to_string()
    };

    let vendor = read_cstr(vendor_off);
    let product = read_cstr(product_off);
    let model = match (vendor.is_empty(), product.is_empty()) {
        (false, false) => format!("{} {}", vendor, product),
        (true, false) => product,
        (false, true) => vendor,
        (true, true) => "PhysicalDrive".to_string(),
    };

    let (bus_type, recommended_method) = match bus_code {
        17 => ("NVMe", ThermalMonitorMethod::NvmeSmart),
        11 => ("SATA", ThermalMonitorMethod::AtaSmart),
        3 => ("ATA", ThermalMonitorMethod::AtaSmart),
        10 => ("SAS", ThermalMonitorMethod::WindowsStorageTemp),
        7 => ("USB", ThermalMonitorMethod::WindowsStorageTemp),
        8 => ("RAID", ThermalMonitorMethod::WindowsStorageTemp),
        14 | 15 => ("Virtual", ThermalMonitorMethod::WindowsStorageTemp),
        _ => ("Unknown", ThermalMonitorMethod::Auto),
    };

    Some(DetectedDriveInfo {
        model,
        bus_type: bus_type.to_string(),
        recommended_method,
    })
}

/// Detects physical drive model and bus type (metadata-only, works non-elevated on Windows when permitted).
pub fn detect_drive_info(drive_index: u32) -> Option<DetectedDriveInfo> {
    #[cfg(windows)]
    {
        let device_path = format!(r"\\.\PhysicalDrive{}", drive_index);
        let wide: Vec<u16> = device_path.encode_utf16().chain(std::iter::once(0)).collect();
        let open_with_access = |access: u32| unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                HANDLE::default(),
            )
        };
        let handle = open_with_access(0)
            .or_else(|_| open_with_access(FILE_GENERIC_READ.0))
            .ok()?;

        let query = [0u8; 12]; // StorageDeviceProperty (0), PropertyStandardQuery (0)
        let mut out = vec![0u8; 1024];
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
        unsafe {
            let _ = CloseHandle(handle);
        }
        if ok.is_ok() {
            parse_storage_device_descriptor(&out[..returned as usize])
        } else {
            None
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut candidates: Vec<String> = fs::read_dir("/sys/block")
            .ok()?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("nvme") || name.starts_with("sd") {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        candidates.sort();
        let dev = candidates.get(drive_index as usize).or_else(|| candidates.first())?;
        let model = fs::read_to_string(format!("/sys/block/{}/device/model", dev))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| dev.clone());
        let bus_type = if dev.starts_with("nvme") { "NVMe" } else { "SATA" }.to_string();
        Some(DetectedDriveInfo {
            model,
            bus_type,
            recommended_method: ThermalMonitorMethod::Auto,
        })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = drive_index;
        None
    }
}

/// Reads SSD temperature directly from the OS hardware interface (used by `read_ssd_thermal` and `thermal-daemon`).
pub fn read_direct_thermal(
    drive_index: u32,
    method: ThermalMonitorMethod,
) -> Result<SsdThermalReading> {
    #[cfg(windows)]
    {
        let info = detect_drive_info(drive_index);
        let mut reading = match method {
            ThermalMonitorMethod::NvmeSmart => read_nvme_smart_direct(drive_index),
            ThermalMonitorMethod::WindowsStorageTemp => read_windows_storage_temp_direct(drive_index),
            ThermalMonitorMethod::AtaSmart => read_ata_smart_direct(drive_index),
            ThermalMonitorMethod::Auto => match info.as_ref().map(|i| i.bus_type.as_str()) {
                Some("NVMe") => read_nvme_smart_direct(drive_index)
                    .or_else(|_| read_windows_storage_temp_direct(drive_index))
                    .or_else(|_| read_ata_smart_direct(drive_index)),
                Some("SATA") | Some("ATA") => read_ata_smart_direct(drive_index)
                    .or_else(|_| read_windows_storage_temp_direct(drive_index))
                    .or_else(|_| read_nvme_smart_direct(drive_index)),
                _ => read_windows_storage_temp_direct(drive_index)
                    .or_else(|_| read_nvme_smart_direct(drive_index))
                    .or_else(|_| read_ata_smart_direct(drive_index)),
            },
        }?;
        if let Some(i) = info {
            reading.drive_model = Some(i.model);
            reading.drive_bus = Some(i.bus_type);
        }
        Ok(reading)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = method;
        let mut reading = read_linux_hwmon_thermal(drive_index)?;
        if let Some(i) = detect_drive_info(drive_index) {
            reading.drive_model = Some(i.model);
            reading.drive_bus = Some(i.bus_type);
        }
        Ok(reading)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = method;
        read_macos_smartctl_thermal(drive_index)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (drive_index, method);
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
    if !r.source.starts_with("shared") {
        r.source = format!("shared:{}", r.source);
    }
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
        drive_model: None,
        drive_bus: None,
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
        drive_model: None,
        drive_bus: None,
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

/// Stage-3 Windows fallback for AHCI/IDE SATA SSDs via `SMART_RCV_DRIVE_DATA` (`0x0007C088`,
/// ATA command `0xB0` / feature `0xD0` READ SMART DATA) + `IOCTL_DISK_PERFORMANCE`.
#[cfg(windows)]
pub fn read_ata_smart_direct(drive_index: u32) -> Result<SsdThermalReading> {
    const SMART_RCV_DRIVE_DATA: u32 = 0x0007_C088;
    const SENDCMDINPARAMS_LEN: usize = 33; // packed: u32 + 8-byte irDriveRegs + u8 + [u8;3] + [u32;4]
    const SENDCMDOUTPARAMS_HDR: usize = 16; // u32 cBufferSize + 12-byte DRIVERSTATUS

    let handle = open_physical_drive(drive_index)?;

    let mut in_buf = [0u8; SENDCMDINPARAMS_LEN];
    in_buf[0..4].copy_from_slice(&512u32.to_le_bytes()); // cBufferSize
    in_buf[4] = 0xD0; // bFeaturesReg: SMART READ DATA
    in_buf[5] = 0x01; // bSectorCountReg
    in_buf[6] = 0x01; // bSectorNumberReg
    in_buf[7] = 0x4F; // bCylLowReg
    in_buf[8] = 0xC2; // bCylHighReg
    in_buf[9] = 0xA0; // bDriveHeadReg
    in_buf[10] = 0xB0; // bCommandReg: SMART
    in_buf[12] = drive_index as u8; // bDriveNumber

    let mut out_buf = [0u8; SENDCMDOUTPARAMS_HDR + 512];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            SMART_RCV_DRIVE_DATA,
            Some(in_buf.as_ptr() as *const c_void),
            in_buf.len() as u32,
            Some(out_buf.as_mut_ptr() as *mut c_void),
            out_buf.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    let disk_perf = query_disk_perf_bytes(handle);
    unsafe {
        let _ = CloseHandle(handle);
    }

    ok.map_err(|e| anyhow!("SMART_RCV_DRIVE_DATA failed: {}", e))?;
    if (returned as usize) < SENDCMDOUTPARAMS_HDR + 362 {
        return Err(anyhow!(
            "SMART_RCV_DRIVE_DATA returned too few bytes ({})",
            returned
        ));
    }
    parse_ata_smart(&out_buf[SENDCMDOUTPARAMS_HDR..SENDCMDOUTPARAMS_HDR + 512], disk_perf)
}

#[cfg(any(windows, test))]
fn parse_ata_smart(s: &[u8], disk_perf: Option<(u64, u64)>) -> Result<SsdThermalReading> {
    if s.len() < 362 {
        return Err(anyhow!("ATA SMART data buffer too short ({})", s.len()));
    }
    let mut temp_194: Option<i32> = None;
    let mut temp_190: Option<i32> = None;
    let mut poh: Option<u64> = None;
    let mut wear_pct: Option<u8> = None;
    let mut unsafe_shutdowns: Option<u64> = None;
    let mut media_errors: Option<u64> = None;

    for i in 0..30 {
        let off = 2 + i * 12;
        let id = s[off];
        if id == 0 {
            continue;
        }
        let cur = s[off + 3];
        let raw0 = s[off + 5];
        let raw_u32 = u32::from_le_bytes([s[off + 5], s[off + 6], s[off + 7], s[off + 8]]);

        match id {
            194 => {
                let t = raw0 as i8 as i32;
                if (-20..=120).contains(&t) {
                    temp_194 = Some(t);
                }
            }
            190 => {
                let t = raw0 as i8 as i32;
                if (-20..=120).contains(&t) {
                    temp_190 = Some(t);
                }
            }
            9 => {
                poh = Some(raw_u32 as u64);
            }
            202 => {
                // Micron/Crucial Percent Lifetime Used
                if raw0 <= 100 {
                    wear_pct = Some(raw0);
                }
            }
            231 => {
                // Samsung/Intel/SanDisk SSD Life Left (normalized 100 -> 0)
                if wear_pct.is_none() && cur <= 100 {
                    wear_pct = Some(100u8.saturating_sub(cur));
                }
            }
            174 | 192 => {
                unsafe_shutdowns = Some(raw_u32 as u64);
            }
            187 | 5 => {
                let prev = media_errors.unwrap_or(0);
                media_errors = Some(prev.saturating_add(raw_u32 as u64));
            }
            _ => {}
        }
    }

    let temp_c = temp_194
        .or(temp_190)
        .ok_or_else(|| anyhow!("No valid ATA SMART temperature attribute (194/190)"))?;

    Ok(SsdThermalReading {
        source: "ata_smart".into(),
        timestamp_utc: Utc::now(),
        drive_model: None,
        drive_bus: None,
        composite_temp_c: temp_c,
        sensors_c: vec![temp_c],
        peak_temp_c: temp_c,
        warning_threshold_c: None,
        critical_threshold_c: None,
        critical_warning: None,
        available_spare_pct: wear_pct.map(|w| 100u8.saturating_sub(w)),
        percentage_used: wear_pct,
        power_on_hours: poh,
        unsafe_shutdowns,
        media_errors,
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
                drive_model: None,
                drive_bus: None,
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
        drive_model: None,
        drive_bus: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn put_attr(buf: &mut [u8], slot: usize, id: u8, cur: u8, worst: u8, raw: u64) {
        let off = 2 + slot * 12;
        buf[off] = id;
        buf[off + 3] = cur;
        buf[off + 4] = worst;
        buf[off + 5..off + 11].copy_from_slice(&raw.to_le_bytes()[..6]);
    }

    #[test]
    fn parse_ata_smart_micron_sata_and_disk_perf() {
        let mut s = [0u8; 512];
        put_attr(&mut s, 0, 9, 100, 100, 2235);
        put_attr(&mut s, 1, 194, 55, 36, 274_879_283_245); // low byte = 45°C
        put_attr(&mut s, 2, 202, 81, 81, 19); // 19% lifetime used

        let r = parse_ata_smart(&s, Some((324_419_276_288, 121_694_820_352))).unwrap();
        assert_eq!(r.source, "ata_smart");
        assert_eq!(r.composite_temp_c, 45);
        assert_eq!(r.peak_temp_c, 45);
        assert_eq!(r.sensors_c, vec![45]);
        assert_eq!(r.percentage_used, Some(19));
        assert_eq!(r.available_spare_pct, Some(81));
        assert_eq!(r.power_on_hours, Some(2235));
        assert_eq!(r.total_bytes_read, Some(324_419_276_288));
        assert_eq!(r.total_bytes_written, Some(121_694_820_352));
    }

    #[test]
    fn parse_ata_smart_falls_back_to_attr_190_and_231() {
        let mut s = [0u8; 512];
        put_attr(&mut s, 0, 190, 62, 50, 38);
        put_attr(&mut s, 1, 231, 90, 90, 0); // 90% life left -> 10% used

        let r = parse_ata_smart(&s, None).unwrap();
        assert_eq!(r.composite_temp_c, 38);
        assert_eq!(r.percentage_used, Some(10));
        assert_eq!(r.available_spare_pct, Some(90));
        assert_eq!(r.total_bytes_read, None);
    }

    #[test]
    fn parse_ata_smart_errors_without_temp_attribute() {
        let mut s = [0u8; 512];
        put_attr(&mut s, 0, 9, 100, 100, 500);
        assert!(parse_ata_smart(&s, None).is_err());
    }

    fn build_storage_desc(vendor: &str, product: &str, bus_code: u8) -> Vec<u8> {
        let mut buf = vec![0u8; 128];
        buf[28] = bus_code;
        let mut cursor = 40usize;
        if !vendor.is_empty() {
            buf[12..16].copy_from_slice(&(cursor as u32).to_le_bytes());
            buf[cursor..cursor + vendor.len()].copy_from_slice(vendor.as_bytes());
            cursor += vendor.len() + 1;
        }
        if !product.is_empty() {
            buf[16..20].copy_from_slice(&(cursor as u32).to_le_bytes());
            buf[cursor..cursor + product.len()].copy_from_slice(product.as_bytes());
        }
        buf
    }

    #[test]
    fn parse_storage_device_descriptor_sata_micron() {
        let buf = build_storage_desc("", "MTFDDAV256TBN", 11);
        let info = parse_storage_device_descriptor(&buf).unwrap();
        assert_eq!(info.model, "MTFDDAV256TBN");
        assert_eq!(info.bus_type, "SATA");
        assert_eq!(info.recommended_method, ThermalMonitorMethod::AtaSmart);
    }

    #[test]
    fn parse_storage_device_descriptor_nvme_samsung() {
        let buf = build_storage_desc("Samsung", "PM981", 17);
        let info = parse_storage_device_descriptor(&buf).unwrap();
        assert_eq!(info.model, "Samsung PM981");
        assert_eq!(info.bus_type, "NVMe");
        assert_eq!(info.recommended_method, ThermalMonitorMethod::NvmeSmart);
    }

    #[test]
    fn parse_storage_device_descriptor_usb() {
        let buf = build_storage_desc("SanDisk", "Extreme", 7);
        let info = parse_storage_device_descriptor(&buf).unwrap();
        assert_eq!(info.model, "SanDisk Extreme");
        assert_eq!(info.bus_type, "USB");
        assert_eq!(info.recommended_method, ThermalMonitorMethod::WindowsStorageTemp);
    }
}
