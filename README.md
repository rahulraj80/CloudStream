# CloudStream

**A lightweight, zero-bloat cross-platform Rust cloud streaming & Smart Sync engine for Windows, Linux, and macOS — powered by unmodified `rclone`, native OS mounts (Windows CFAPI/WinFsp, Linux FUSE3, macOS NFS/macFUSE), and a universal SSD Thermal Guard.**

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Platforms: Windows | Linux | macOS](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-0078D6.svg)](#requirements)
[![Built with Rust](https://img.shields.io/badge/rust-2021-orange.svg)](#installing--building-from-source)
[![User Guide](https://img.shields.io/badge/docs-User%20Guide-10b981.svg)](docs/USER_GUIDE.md)

<p align="center">
  <img src="docs/screenshots/dashboard.png" alt="CloudStream Native Rust Desktop Dashboard" width="880" />
</p>

> 📖 **New to CloudStream?** Read the full visual **[User Guide](docs/USER_GUIDE.md)** for screenshots of every screen, setup instructions, System Tray controls, and what to expect.

---

## The Origin Story: How Microsoft OneDrive Nearly Killed a Healthy Laptop SSD

CloudStream wasn't built as an academic exercise — it was built out of necessity after diagnosing a thin-and-light laptop (**HP Spectre x360 13-ae0xx**, 16 GB RAM, OEM **Samsung PM981** 512 GB NVMe SSD) that was crashing relentlessly with Windows Blue Screens of Death.

### The Crash Pareto (41 of 42 Recent BSODs = 97.6% Storage Drops)

Pulling the Windows System Event Log revealed a textbook crash Pareto:

| BugCheck Code | Meaning | Count | Share |
| :--- | :--- | :---: | :---: |
| **`0x7A`** | `KERNEL_DATA_INPAGE_ERROR` | **18** | **42.9%** |
| **`0xEF`** | `CRITICAL_PROCESS_DIED` | **16** | **38.1%** |
| **`0x1E`** (`0xC0000006`) | `KMODE_EXCEPTION_NOT_HANDLED` *(In-Page I/O Error)* | **4** | **9.5%** |
| **`0xC000021A`** | `WINLOGON_FATAL_ERROR` | **2** | **4.8%** |
| **`0x3B`** (`0xC0000006`) | `SYSTEM_SERVICE_EXCEPTION` *(In-Page I/O Error)* | **1** | **2.4%** |
| *Other* | Unrelated | 1 | 2.4% |

Every single one of those 41 crashes was paired with **`volmgr Event 161` (*"Dump file creation failed"*)** — meaning the NVMe SSD didn't merely throw a bad block; the entire drive **vanished off the PCIe bus mid-flight** before Windows could even write a crash dump.

### The Hardware Forensics — and the OEM Support Dead End

Reading the raw NVMe SMART log page (`0x02`) and Identify Controller data told a surprising story:

- **Media Errors:** **`0`**
- **Available Spare:** **`100%`**
- **NAND Wear (`Percentage Used`):** Only **`17%`** after 19,414 Power-On Hours
- **Factory Thermal Limits:** Warning (`WCTEMP`) = **`81°C`**, Critical (`CCTEMP`) = **`82°C`**
- **Actual Temperatures Under Normal Use:** NAND **`44°C`**, **NVMe Controller ASIC `67°C` idle → spiking to `81°C`**

The flash memory was completely healthy. The problem was the **OEM Samsung PM981 (`MZVLB512HAJQ-000H1`, firmware `EXA72H1Q`)** controller overheating and dropping off PCIe under sustained I/O — and the user was trapped in classic OEM vendor ping-pong:

- **HP** provides no updated NVMe firmware or storage driver for this laptop.
- **Samsung** refuses firmware updates and blocks Samsung Magician because it is an **OEM** drive.

With zero firmware support from either vendor, the only way to save the machine was to cap NVMe power draw (`DISKMAXPOWER = 50%` → operational `PS2` at `3.50 W` instead of `7.02 W` `PS0`, plus disabling aggressive APST idle drops) — **and hunt down whatever software was hammering the SSD nonstop**.

### The Real Culprit: Microsoft's Official `OneDrive.exe`

Live process telemetry caught `OneDrive.exe` red-handed:

- **RAM:** **2,100+ MB** (on a 16 GB laptop!)
- **CPU:** **124% CPU** sustained across cores
- **Disk I/O:** **2,263 continuous IOPS**, endlessly re-scanning and grinding ~609,000 cloud files
- **Bonus insult:** Constantly flashing phantom sync error icons even when nothing was actually broken

A background cloud sync client should be invisible. Instead, Microsoft's bloated desktop client was turning a thin laptop into a space heater, cooking an unpatched OEM NVMe controller past its `81°C` thermal cliff, and causing dozens of `0x7A` kernel panics.

### Before vs. After Replacing OneDrive with CloudStream

| Metric | Official `OneDrive.exe` | **CloudStream** *(Minimized Daemon + `rclone`)* |
| :--- | :---: | :---: |
| **Background RAM** | **2,100+ MB** | **~21 MB** daemon *(~125 MB total incl. `rclone` mount + `rcd`)* |
| **Idle CPU** | **124% CPU** | **`0.0%` CPU** *(on-demand UI exits completely on close)* |
| **Idle Disk IOPS** | **2,263 IOPS** *(constant crawl)* | **`0` IOPS** *(passive OS kernel watcher)* |
| **SSD Controller Temp** | **67°C idle / 81°C crash cliff** | **48–50°C** *(NAND 36–37°C — ~18°C cooler)* |
| **Cloud Provider Lock-In** | OneDrive only | **70+ remotes** via unmodified `rclone` |
| **`0x7A` Storage Crashes** | 41 crashes | **Eliminated** |

---

## Why CloudStream?

**CloudStream** keeps your official, unmodified **`rclone`** binary as the universal cloud transport (giving you instant support for **OneDrive, Google Drive, Dropbox, S3, SharePoint, WebDAV, and 70+ providers**) and provides the entire native OS integration layer in a single lightweight Rust binary for **Windows, Linux, and macOS**:

- **First-Class Native Rust GUI (`eframe`/`egui`)** — modern 8-tab desktop app (*Overview, Setup & Accounts, Temp & Throughput, Smart Sync & Folders, Speed & Thermal Guard, Settings, Logs, About & Links*) with a bottom-left **Dark / Light / System** theme toggle, full GUI-first Settings with **live hot-reload**, **customizable `<Provider>_<account>` mount naming** (e.g. `Google_rahulraj`, editable during setup and later in **Settings**), **direct credential login forms** (MEGA, Nextcloud/WebDAV, S3/R2, B2, SFTP, SMB, FTP), **built-in step-by-step beginner provider guides** with verified direct console links (including Google Drive's 3-minute personal Client ID recipe), **3-row per-account streaming & folder mapping cards**, a plain-English **Edit** drawer with collapsible advanced options, an inline 1-click **Cloud Folder Browser**, built-in **Mount / Bisync / Engine log viewer tabs**, **version-checked updaters** with explicit same-version reinstall confirmation, and **100% zero-preinstall 1-click setup**, running as an **on-demand UI process** over localhost IPC for **true `0.0%` idle CPU, `0%` GPU, and ~17–21 MB daemon RAM**
- **Optional Live Temp & Throughput History Graph (OFF by default)** — plots SSD Controller/NAND temperatures alongside live Read/Write MB/s using a ~34 KB in-RAM ring buffer and **0 extra disk I/O**, with CSV export
- **Native On-Demand Streaming on Every OS:**
  - **Windows:** Native **Cloud Files API (`CldFlt`)** Explorer placeholders + lazy browsing + `Pin`/`Unpin` + **WinFsp Virtual Drive (`O:\`)** (`--network-mode`) + Win32 Job Object automatic child cleanup
  - **Linux:** Native **FUSE3** mount (`~/CloudStream`) — zero extra driver installs required
  - **macOS:** Built-in **`rclone nfsmount`** (no kext/SIP drama) or optional **macFUSE**
- **Smart Sync (Adaptive Tiers) + Cloud Delta Change Alerts** — passively watches your offline folders via OS kernel events (`ReadDirectoryChangesW` on Windows, `inotify` on Linux, `FSEvents` on macOS — **0% idle CPU, 0 disk scanning**), pairs them with a lightweight **~1 KB/account Cloud Delta Watcher** for **OneDrive, Google Drive & Dropbox** (pulling cloud edits within ~1–2 minutes while **skipping redundant `bisync` runs** on unchanged folders!), instantly promotes actively edited folders to **Tier 0 (5 min)** while cooling untouched folders down to **Tier 3 (12 hr)**, uses `--fast-list` + `NOTICE`-level logging + conditional filter writes to minimize SSD wear, and applies automatic 30-minute failure backoff on missing remote paths
- **Decoupled Performance & Universal SSD Thermal Guard** — lets your SSD run at full speed while cool, and automatically soft-throttles or pauses background sync *only* if your SSD approaches unsafe temperatures (**rootless `/sys/class/hwmon` + `/proc/diskstats` on Linux**, NVMe SMART / Windows Storage Temp on Windows, optional `smartctl` on macOS)
- **Native System Tray** — Win32 tray on Windows & pure-Rust D-Bus StatusNotifierItem (`ksni 0.3`) on Linux; left-click opens the dashboard immediately, hover displays a live 4-line tooltip (sync state, SSD NAND/Controller temps, live Read/Write MB/s throughput, and active speed/guard profile), and right-click gives OneDrive-style timed pause (`2h / 8h / 24h / Indefinite`), `Sync Immediately`, mode toggles, and auto-start (`HKCU\Run` / XDG `.desktop` / macOS `LaunchAgent`)

---

## Screenshots

| Zero-Preinstall Setup & Multi-Cloud Accounts | Multi-Remote Smart Sync, Schedules & Filters |
| :---: | :---: |
| ![Setup and Cloud Accounts](docs/screenshots/setup_accounts.png) | ![Smart Sync](docs/screenshots/smart_sync.png) |

| Multi-Remote Dashboard (`Dark / Light / System`) | GUI-First Settings (No TOML Required) |
| :---: | :---: |
| ![Light Mode Dashboard](docs/screenshots/dashboard_light.png) | ![Settings](docs/screenshots/settings.png) |

| Live SSD Temp & Throughput Graph *(Opt-in)* | Dedicated Activity Logs |
| :---: | :---: |
| ![Temp & Throughput](docs/screenshots/telemetry_graph.png) | ![Activity Logs](docs/screenshots/logs.png) |

See the **[User Guide](docs/USER_GUIDE.md)** for a complete walkthrough of every view, folder, and sync tier.

---

## Architecture

```mermaid
flowchart TD
    User["File Explorer / Finder / Linux Files"]
    UI["On-Demand Native Rust GUI (cloudstream ui)\nExits cleanly on close -> 0.0% CPU / 0% GPU"]

    subgraph Daemon["CloudStream Headless Daemon (~21 MB RAM, 0.0% Idle CPU)"]
        Tray["Native System Tray\n(Win32 / Linux ksni D-Bus)\nLive 4-Line Hover Tooltip"]
        IPC["Localhost JSON IPC (127.0.0.1:55722)"]
        Mount["On-Demand Streaming Layer\nWindows: CFAPI (CldFlt) + WinFsp O:\\\nLinux: FUSE3  |  macOS: nfsmount/macFUSE"]
        Smart["Smart Sync Engine\nPassive ReadDirectoryChangesW / inotify / FSEvents\nTier 0 (5m) -> Tier 3 (12h)"]
        Therm["Universal SSD Thermal Guard\nWin: NVMe SMART / StorageTemp\nLinux: Rootless hwmon + /proc/diskstats"]
        Sched["Decoupled Performance + Thermal\nOverride Scheduler (with Hysteresis)"]
    end

    Rclone["Official Unmodified rclone\n(rcd HTTP Range + mount + bisync)"]
    Cloud["OneDrive / Google Drive / S3 / 70+ Remotes"]

    UI <-->|Localhost HTTP/JSON| IPC
    Tray -->|Left-Click Spawns UI| UI
    Tray <--> Sched
    IPC <--> Sched
    User <--> Mount
    User <--> Smart
    Mount <--> Rclone
    Smart --> Sched
    Therm -->|Overrides Speed Only When Hot| Sched
    Sched --> Rclone
    Rclone <--> Cloud
```

---

## Key Features

### 1. Three Purpose-Built Cloud Locations + `rclone rcd` *(Per Account!)*
CloudStream separates on-demand streaming from offline mirrors so your SSD never gets ground by cold archives — and now supports **multiple cloud accounts simultaneously** (with live hot-reload, no restart required):
- **Virtual Cloud Drive (`O:`, `G:`, ... WinFsp on Windows · FUSE3 on Linux · `nfsmount`/macFUSE on macOS):** Mounts each enabled account on demand with a configurable local **VFS Cache Cap** (default `1G`, auto-evicted after `1h`) — keep it small (`512M–1G`) on warm laptops or raise it (`5G–20G`) in **Settings** if you work with multi-GB media/archives. On Windows, `--network-mode` blocks Windows Search Indexer and Defender from crawling your cloud.
- **CFAPI Sync Root (`C:\Users\<you>\CloudStream`, Windows only, optional):** Native Windows Cloud Files API (`CldFlt`) placeholder folders (`0` bytes on disk until opened) with Explorer **Pin / Unpin** and a 5-second debounced auto-upload watcher — enable independently for **any** connected account (`OneDrive`, `Google Drive`, `S3`, `Dropbox`, etc.).
- **Offline Sync Folder (`C:\Users\<you>\CloudStream_Offline`):** True local mirror for your chosen always-offline folders, synchronized two-way via `rclone bisync`. Choose between **`Separate Folders per Remote`** (assign each folder to its own backend or pick `All Remotes` per folder) or **`Mirror Folders to All Active Remotes`** for automatic multi-cloud redundancy!
- **`rclone rcd` (Background Engine):** One shared localhost-only official `rclone` daemon (`127.0.0.1:55721`) powering listings, CFAPI streaming, and quota checks across all remotes using your existing `rclone.conf`.

### 2. Smart Sync Tiers vs. Scheduled Sync (Why Multiple Tiers Save Your SSD)
Instead of scanning every folder continuously like `OneDrive.exe`, CloudStream splits offline folders across **4 adaptive tiers** driven by a passive OS kernel watcher (`ReadDirectoryChangesW` on Windows, `inotify` on Linux, `FSEvents` on macOS — **0% idle CPU and 0 disk IOPS**). Active folders sync every **5 minutes**, while untouched archives cool down to **12 hours**:

| Smart Tier | Default Interval | Adaptive Rule |
| :--- | :---: | :--- |
| **Tier 0 (Hot)** | **5 min** | Modified within the last **2 hours** *(instant promotion on save)* |
| **Tier 1 (Warm)** | **30 min** | Modified within the last **48 hours** |
| **Tier 2 (Cool)** | **2 hours** | Modified within the last **14 days** *(default for untouched folders)* |
| **Tier 3 (Cold)** | **12 hours** | Untouched for **>14 days** |

Everything is customizable **live directly inside the Smart Sync & Folders tab**: edit tier intervals & promotion windows, switch to **Scheduled Sync** with custom fixed tiers (`tier1`, `tier2`, `+ Add Tier`), filter folders by tier, or **Pin / override** any individual folder's tier. *(See [User Guide — Sync Tiers & Folders](docs/USER_GUIDE.md#understanding-the-three-folders--rclone-rcd) for full details.)*

### 3. Decoupled Performance & Universal SSD Thermal Guard
CloudStream separates **how fast you want to sync** from **thermal protection**:
- **Performance Profile (when cool):** `Quiet` (`15 MB/s`, 1 transfer) · `Normal` (`40 MB/s`, 2 transfers) · `Full Speed` (`Uncapped`, 4 transfers)
- **Thermal Guard (overrides speed only when warm/hot, with 6°C hysteresis):**
  - `Conservative`: Soft-throttle `15 MB/s` at `62°C`, pause at `68°C`
  - `Balanced` *(default)*: Soft-throttle at `65°C`, pause at `72°C`
  - `Relaxed`: Soft-throttle at `70°C`, pause at `76°C`
  - `Off`: Disable thermal override

#### Cross-SSD & Cross-OS Compatibility
Different SSD brands expose temperatures differently (for example, Samsung NVMe drives expose NAND on Sensor 1 and a hotter Controller ASIC on Sensor 2, while other NVMe or SATA drives expose only a single composite sensor). CloudStream adapts automatically:
- **Windows:** Automatic drive bus-type detection via `StorageDeviceProperty (0)` chooses the optimal probe order across (1) NVMe SMART Log Page `0x02` (all 8 standard sensors + peak + factory `WCTEMP`/`CCTEMP`), (2) ATA/SATA SMART (`SMART_RCV_DRIVE_DATA 0x0007C088` — temp attrs `194`/`190`, Micron/Samsung wear attrs `202`/`231`, power-on hours, unsafe shutdowns, media errors), and (3) `StorageDeviceTemperatureProperty` (`PropertyId 54` for SAS/USB-UASP/generic) — all paired with `IOCTL_DISK_PERFORMANCE` byte counters and selectable via `monitor_method` (`auto | nvme_smart | ata_smart | windows_storage_temp`) or in **Settings → SSD Monitor**, with shared telemetry JSON from the optional elevated `cloudstream thermal-daemon`.
- **Linux:** Rootless `/sys/class/hwmon/` (`nvme` / `drivetemp`) for all drive sensors + `/proc/diskstats` for zero-I/O Read/Write MB/s — **no root daemon needed**.
- **macOS:** Optional `smartctl` JSON probe with graceful standby when unavailable.

---

## Zero Pre-Installs Required (Single "Smart Thin" Binary)

Just download the single **CloudStream** executable for your platform and launch it. The built-in **`Setup & Accounts`** tab automatically installs everything fresh from official upstream sources (**no `winget`, Homebrew, `curl`, `unzip`, or manual PowerShell needed**):
- **`rclone`:** Direct HTTPS download from `downloads.rclone.org` + SHA-256 verification + in-memory extraction (zero admin)
- **Windows:** Direct signed **`WinFsp` MSI** download (`msiexec /passive`) + 1-click **`SSD Sensor Helper`** (`schtasks.exe`)
- **Linux (`x86_64` / `aarch64`):** `pkexec` auto-install for `fuse3` (`apt-get` / `dnf` / `zypper` / `pacman` / `apk`) + rootless `/sys/class/hwmon` SSD telemetry
- **macOS (`arm64` / `x86_64`):** Built-in `rclone nfsmount` works out of the box (no kernel extensions needed)

---

## Installing & Building from Source

### Pre-Built Binaries (Windows & Linux)
Download the latest release binary from **[GitHub Releases](https://github.com/rahulraj80/CloudStream/releases)**:
- `cloudstream-v0.6.4-windows-x64.exe` — Windows 10/11 (x64)
- `cloudstream-v0.6.4-linux-x64` — Linux (Intel/AMD 64-bit)
- `cloudstream-v0.6.4-linux-aarch64` — Linux (ARM64 / Raspberry Pi / OCI ARM)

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
# 1. Generate default config (%APPDATA%\CloudStream\cloudstream.toml or ~/.config/CloudStream/cloudstream.toml)
.\cloudstream.exe init-config

# 2. Inspect system status, SSD temperature & Smart Sync table
.\cloudstream.exe status
.\cloudstream.exe temp
.\cloudstream.exe smart-status

# 3. Run the background daemon + System Tray (and open the desktop dashboard)
.\cloudstream.exe run

# 4. Or start quietly minimized in the System Tray (0.0% CPU, ~21 MB RAM)
.\cloudstream.exe run --minimized

# 5. Native Windows CFAPI Pin / Unpin on any placeholder inside your Sync Root
.\cloudstream.exe pin "C:\Users\<you>\CloudStream\Documents\Active"
.\cloudstream.exe unpin "C:\Users\<you>\CloudStream\Documents\Active"

# 6. Trigger an immediate offline bisync from CLI
.\cloudstream.exe sync-now --tier all

# 7. Enable self-contained login auto-start (Windows Registry / Linux XDG / macOS LaunchAgent)
.\cloudstream.exe startup enable
```

*(For full installation steps, optional elevated `thermal-daemon` setup on Windows, and troubleshooting, see [docs/USER_GUIDE.md](docs/USER_GUIDE.md).)*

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
drive_letter = 'O:'         # On Linux/macOS, set a mount directory like '/home/<you>/CloudStream'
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
monitor_method = 'auto'     # auto | nvme_smart | ata_smart | windows_storage_temp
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
CloudStream does **not** bundle or link `rclone` or `WinFsp`; it invokes your locally installed official `rclone` binary (MIT License) as an external process. `WinFsp` (GPLv3 with FLOSS License Exception) is used only at runtime by `rclone mount` when the optional Windows virtual drive feature is enabled. All Rust crate dependencies are permissively licensed (`MIT` / `Apache-2.0`).

---

## ☕ Support CloudStream

CloudStream is 100% free, open-source, and privacy-respecting — built and maintained independently with zero telemetry, zero bloat, and zero subscriptions.

If CloudStream saved your laptop's SSD, freed gigabytes of RAM, or replaced a sluggish cloud sync client for you, please consider supporting its continued development! Your sponsorship directly funds:
* 💻 **Cross-Platform Maintenance**: Ongoing testing and native builds across Windows (CFAPI/WinFsp), Linux (FUSE3/hwmon), and macOS.
* 🌡️ **SSD Thermal & Hardware Compatibility**: Expanding NVMe/SATA thermal telemetry, safe disk-throttling profiles, and Smart Sync reliability across more hardware.
* 🚀 **Independent Open-Source Development**: Keeping CloudStream completely free, ad-free, and actively maintained.

Every little bit helps keep the project active and maintained.

<p align="center">
  <a href="https://razorpay.me/@rahulraj593" target="_blank" rel="noopener noreferrer">
    <img src="assets/support.svg" alt="Support CloudStream — pay via UPI QR (GPay / PhonePe / Paytm) or Razorpay for international cards / PayPal" width="760" />
  </a>
</p>

*International supporters: click the card above to pay by card or PayPal via Razorpay. In India: scan the UPI QR in the card, or pay to **`rahul.raj@okicici`**.*
