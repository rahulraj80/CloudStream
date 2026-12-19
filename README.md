# CloudStream

**A lightweight, zero-bloat cross-platform Rust cloud streaming & Smart Sync engine for Windows, Linux, and macOS — powered by unmodified `rclone`, native OS mounts (Windows CFAPI/WinFsp, Linux FUSE3, macOS NFS/macFUSE), and a universal SSD Thermal Guard.**

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Platforms: Windows | Linux | macOS](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-0078D6.svg)](#requirements)
[![Built with Rust](https://img.shields.io/badge/rust-2021-orange.svg)](#building-from-source)
[![User Guide](https://img.shields.io/badge/docs-User%20Guide-10b981.svg)](docs/USER_GUIDE.md)

<p align="center">
  <img src="docs/screenshots/dashboard.png" alt="CloudStream Native Rust Desktop Dashboard" width="880" />
</p>

> 📖 **New to CloudStream?** Read the full visual **[User Guide](docs/USER_GUIDE.md)** for screenshots of every screen, setup instructions, System Tray controls, and what to expect.

---

## Why CloudStream?

Official desktop cloud sync clients (like Microsoft OneDrive) can consume **2+ GB of RAM**, burn continuous background CPU, and grind laptop SSDs with thousands of IOPS when indexing large cloud libraries (hundreds of thousands of files) — causing thermal throttling, shortened SSD lifespan, and even `0x7A` (`KERNEL_DATA_INPAGE_ERROR`) crashes on aging NVMe controllers.

**CloudStream** keeps your official, unmodified **`rclone`** binary as the universal cloud transport (giving you instant support for **OneDrive, Google Drive, Dropbox, S3, SharePoint, WebDAV, and 70+ providers**) and provides the entire native OS integration layer in a single lightweight Rust binary for **Windows, Linux, and macOS**:

- **First-Class Native Rust GUI (`eframe`/`egui`)** — modern dark-mode 6-tab desktop app (*Overview, Temp & Throughput, Smart Sync & Folders, Speed & Thermal Guard, Settings & Logs, About & Links*) with **true 0.0% idle CPU & ~22 MB RAM** when minimized to the tray
- **Optional Live Temp & Throughput History Graph (OFF by default)** — plots SSD Controller/NAND temperatures alongside live Read/Write MB/s using a ~34 KB in-RAM ring buffer and **0 extra disk I/O**, with CSV export
- **Native On-Demand Streaming on Every OS:**
  - **Windows:** Native **Cloud Files API (`CldFlt`)** Explorer placeholders + `Pin`/`Unpin` + **WinFsp Virtual Drive (`O:\`)** (`--network-mode`)
  - **Linux:** Native **FUSE3** mount (`~/CloudStream`) — zero extra driver installs required
  - **macOS:** Built-in **`rclone nfsmount`** (no kext/SIP drama) or optional **macFUSE**
- **Smart Sync (Adaptive Tiers)** — passively watches your offline folders via OS kernel events (`ReadDirectoryChangesW` on Windows, `inotify` on Linux, `FSEvents` on macOS — **0% idle CPU, 0 disk scanning**), instantly promoting actively edited folders to **Tier 0 (5 min)** while cooling untouched folders down to **Tier 3 (12 hr)**
- **Decoupled Performance & Universal SSD Thermal Guard** — lets your SSD run at full speed while cool, and automatically soft-throttles or pauses background sync *only* if your SSD approaches unsafe temperatures (**rootless `/sys/class/hwmon` + `/proc/diskstats` on Linux**, NVMe SMART / Windows Storage Temp on Windows, optional `smartctl` on macOS)
- **Native System Tray** — Win32 tray on Windows & pure-Rust D-Bus StatusNotifierItem (`ksni`) on Linux; left-click opens the dashboard, hover displays live temps + throughput + profile settings, right-click gives OneDrive-style timed pause (`2h / 8h / 24h / Indefinite`), `Sync Immediately`, mode toggles, and auto-start (`HKCU\Run` / XDG `.desktop` / macOS `LaunchAgent`)

---

## Screenshots

| Live SSD Temp & Throughput Graph *(Opt-in)* | Smart Sync & Adaptive Offline Tiers |
| :---: | :---: |
| ![Temp & Throughput](docs/screenshots/telemetry_graph.png) | ![Smart Sync](docs/screenshots/smart_sync.png) |

| Decoupled Speed & Thermal Guard | About, Web Links & Diagnostics |
| :---: | :---: |
| ![Speed & Thermal Guard](docs/screenshots/perf_thermal.png) | ![About & Links](docs/screenshots/about.png) |

See the **[User Guide](docs/USER_GUIDE.md)** for a complete walkthrough of every view and control.

---

## Architecture

```mermaid
flowchart TD
    User["Windows File Explorer & Apps"]
    GUI["Native Rust GUI + Win32 System Tray\n(Dashboard / Charts / Smart Sync / Thermal / About)"]

    subgraph CS["CloudStream (Single Rust Binary)"]
        CFAPI["Windows Cloud Files API (CldFlt)\nLazy Placeholders + On-Demand Streaming\n+ Pin/Unpin + 5s Debounced Upload"]
        WinFsp["WinFsp Virtual Drive Supervisor\n(O:\\ --network-mode, Capped VFS Cache)"]
        Smart["Smart Sync Engine\nPassive ReadDirectoryChangesW\nTier 0 (5m) → Tier 3 (12h)"]
        Therm["Universal SSD Thermal Guard\nNVMe SMART (All 8 Sensors) →\nWindows Storage Temp → Shared JSON"]
        Sched["Decoupled Performance + Thermal\nOverride Scheduler (with Hysteresis)"]
    end

    Rclone["Official Unmodified rclone\n(rcd HTTP Range + mount + bisync)"]
    Cloud["OneDrive / Google Drive / S3 / 70+ Remotes"]

    User <--> CFAPI
    User <--> WinFsp
    User <--> Smart
    GUI <--> Sched
    CFAPI <--> Rclone
    WinFsp <--> Rclone
    Smart --> Sched
    Therm -->|Overrides Speed Only When Hot| Sched
    Sched --> Rclone
    Rclone <--> Cloud
```

---

## Key Features

### 1. Dual On-Demand Streaming Engines
- **Windows Cloud Files API (`CldFlt` / `cldapi.dll`):** Registers a native NTFS Sync Root (e.g., `C:\Users\<you>\CloudStream`) with lazy on-demand folder population (`FETCH_PLACEHOLDERS`) and chunked byte-range streaming (`FETCH_DATA`) straight from `rclone rcd --rc-serve`. Saving a file triggers a passive 5-second debounced single-file upload — zero background folder crawls.
- **WinFsp Virtual Drive (`O:\`):** Mounts your entire remote as a network-mode drive letter with a strict local cache ceiling (`1G` max, `1h` auto-eviction). Ideal for huge cold archives (e.g., 200+ GB backups) without creating NTFS placeholders.

### 2. Smart Sync vs Scheduled Sync (Zero Disk Grind)
Instead of polling or crawling your disk, CloudStream attaches a single passive Win32 `ReadDirectoryChangesW` watcher to your offline folders. While idle, the watcher sleeps inside the OS kernel at **0% CPU and 0 disk IOPS**. Activity timestamps live in RAM and flush lazily at most once every 5 minutes (only if dirty).

| Smart Tier | Sync Interval | Adaptive Rule |
| :--- | :---: | :--- |
| **Tier 0 (Hot)** | **5 min** | Modified within the last **2 hours** *(instant promotion on save)* |
| **Tier 1 (Warm)** | **30 min** | Modified within the last **48 hours** |
| **Tier 2 (Cool)** | **2 hours** | Modified within the last **14 days** |
| **Tier 3 (Cold)** | **12 hours** | Untouched for **>14 days** |

Prefer fixed intervals? Switch to **Scheduled Sync** right from the GUI, System Tray menu, or `cloudstream.toml`.

### 3. Decoupled Performance & Universal SSD Thermal Guard
CloudStream separates **how fast you want to sync** from **thermal protection**:
- **Performance Profile (when cool):** `Quiet` (`15 MB/s`, 1 transfer) · `Normal` (`40 MB/s`, 2 transfers) · `Full Speed` (`Uncapped`, 4 transfers)
- **Thermal Guard (overrides speed only when warm/hot, with 6°C hysteresis):**
  - `Conservative`: Soft-throttle `15 MB/s` at `62°C`, pause at `68°C`
  - `Balanced` *(default)*: Soft-throttle at `65°C`, pause at `72°C`
  - `Relaxed`: Soft-throttle at `70°C`, pause at `76°C`
  - `Off`: Disable thermal override

#### Cross-SSD Compatibility
Different SSD brands expose temperatures differently (for example, Samsung NVMe drives expose NAND on Sensor 1 and a hotter Controller ASIC on Sensor 2, while other NVMe or SATA drives expose only a single composite sensor). CloudStream uses a **3-stage universal fallback chain**:
1. **Standard NVMe SMART Log Page `0x02`** (`IOCTL_STORAGE_QUERY_PROPERTY`) — reads Composite Temp **plus all 8 standard NVMe sensors** (`Sensors 1..8`), takes the **peak** temperature across all implemented sensors, and reads factory `WCTEMP` / `CCTEMP` limits from NVMe Identify Controller (`CNS=1`) so Thermal Guard never exceeds `WCTEMP - 4°C`.
2. **Protocol-Agnostic Windows `StorageDeviceTemperatureProperty` (`PropertyId 54`)** — works across **SATA, SAS, NVMe, and USB-UASP** SSDs via Windows' built-in storage driver.
3. **Shared Telemetry Bridge (`cloudstream thermal-daemon`)** — because raw `\\.\PhysicalDrive0` IOCTLs require Administrator rights on Windows while desktop tray apps run non-elevated, an optional lightweight elevated `thermal-daemon` publishes live readings to `C:\ProgramData\CloudStream\thermal.json` for your normal user session. If unavailable on a VM or unsupported controller, Thermal Guard gracefully enters standby without blocking sync.

---

## Requirements

- **Official [`rclone`](https://rclone.org/downloads/)** installed with at least one configured remote (`rclone config`)
- **Windows 10 (1903+) / Windows 11 (64-bit):** Optional [`WinFsp`](https://winfsp.dev/) runtime (`winget install WinFsp.WinFsp`) for `O:\` virtual drive mode
- **Linux (`x86_64` / `aarch64`):** Built-in `fuse3` (`fusermount3`) for on-demand mounts; works on both X11 and Wayland; rootless SSD thermal/throughput telemetry via `/sys/class/hwmon` & `/proc/diskstats`
- **macOS (`arm64` / `x86_64`):** Uses built-in `rclone nfsmount` out of the box (or optional `macFUSE`); optional `smartmontools` for SSD temperature readings

---

## Installing & Building from Source

### Pre-Built Binaries (Windows & Linux)
Download the latest release binary from **[GitHub Releases](https://github.com/rahulraj80/CloudStream/releases)**:
- `cloudstream-v0.4.0-windows-x64.exe` — Windows 10/11 (x64)
- `cloudstream-v0.4.0-linux-x64` — Linux (Intel/AMD 64-bit)
- `cloudstream-v0.4.0-linux-aarch64` — Linux (ARM64 / Raspberry Pi / OCI ARM)

### Install or Build via Cargo (Windows, Linux & macOS)

```bash
# Install directly from GitHub on any platform (requires Rust stable toolchain):
cargo install --git https://github.com/rahulraj80/CloudStream

# Or clone and build locally:
git clone https://github.com/rahulraj80/CloudStream.git
cd CloudStream
cargo build --release
```

The single self-contained executable is output at `target/release/cloudstream` (`target\release\cloudstream.exe` on Windows).

---

## Quick Start

```powershell
# 1. Generate default config at %APPDATA%\CloudStream\cloudstream.toml
.\cloudstream.exe init-config

# 2. Inspect system status, SSD temperature & Smart Sync table
.\cloudstream.exe status
.\cloudstream.exe temp
.\cloudstream.exe smart-status

# 3. Run the native desktop GUI + System Tray + streaming engines
.\cloudstream.exe run

# 4. Native CFAPI Pin / Unpin on any placeholder inside your Sync Root
.\cloudstream.exe pin "C:\Users\<you>\CloudStream\Documents\Active"
.\cloudstream.exe unpin "C:\Users\<you>\CloudStream\Documents\Active"

# 5. Trigger an immediate offline bisync from CLI
.\cloudstream.exe sync-now --tier all

# 6. Enable self-contained Windows login auto-start (HKCU\...\Run)
.\cloudstream.exe startup enable
```

*(For full installation steps, optional elevated `thermal-daemon` setup, and troubleshooting, see [docs/USER_GUIDE.md](docs/USER_GUIDE.md).)*

---

## Configuration (`cloudstream.toml`)

```toml
[rclone]
binary_path = 'C:\Program Files\rclone\rclone.exe'
config_path = 'C:\Users\<you>\AppData\Roaming\rclone\rclone.conf'
remote_name = 'onedrive'
rcd_port = 55721

[cfapi]
enabled = true
sync_root_path = 'C:\Users\<you>\CloudStream'
display_name = 'CloudStream'
provider_name = 'CloudStream.SyncProvider'
chunk_size_bytes = 1048576
upload_watcher_enabled = true
upload_debounce_secs = 5

[winfsp]
enabled = true
drive_letter = 'O:'
volume_name = 'CloudStream'
network_mode = true
vfs_cache_max_size = '1G'
vfs_cache_max_age = '1h'

[performance]
profile = 'normal'          # quiet | normal | full_speed

[thermal]
enabled = true
policy = 'balanced'         # conservative | balanced | relaxed | off
drive_index = 0
max_composite_temp_c = 62
poll_interval_secs = 15
record_telemetry_history = false   # opt-in live chart recording (OFF by default)

[smart_sync]
mode = 'smart'              # smart | scheduled
tier0_minutes = 5
tier1_minutes = 30
tier2_minutes = 120
tier3_minutes = 720
hot_window_hours = 2
warm_window_hours = 48
cool_window_days = 14

[bisync]
enabled = true
offline_root = 'C:\Users\<you>\CloudStream_Offline'
ignore_patterns = ['- ~$*', '- *.tmp', '- .DS_Store', '- Thumbs.db', '- desktop.ini']

[[bisync.tiers]]
name = 'tier1'
interval_minutes = 30
folders = ['Documents/Active', 'Notes']
```

---

## License

Licensed under the **Apache License, Version 2.0** ([LICENSE](LICENSE)).

### Third-Party Runtime Tools
CloudStream does **not** bundle or link `rclone` or `WinFsp`; it invokes your locally installed official `rclone` binary (MIT License) as an external process. `WinFsp` (GPLv3 with FLOSS License Exception) is used only at runtime by `rclone mount` when the optional virtual drive feature is enabled. All Rust crate dependencies are permissively licensed (`MIT` / `Apache-2.0`).
