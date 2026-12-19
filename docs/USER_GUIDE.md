# CloudStream User Guide

Welcome to **CloudStream** — a lightweight, cross-platform native Rust cloud streaming, adaptive offline sync, and SSD thermal protection suite for **Windows, Linux, and macOS** powered by unmodified [`rclone`](https://rclone.org).

This guide walks you through setup, daily usage, every tab in the desktop GUI, the System Tray menu, and CLI commands so you know exactly what to expect.

---

## Table of Contents

1. [What to Expect](#what-to-expect)
2. [Installation & First-Time Setup](#installation--first-time-setup)
3. [GUI Walkthrough](#gui-walkthrough)
   - [Overview (Dashboard)](#1-overview-dashboard)
   - [Temp & Throughput Graph](#2-temp--throughput-graph)
   - [Smart Sync & Folders](#3-smart-sync--folders)
   - [Speed & Thermal Guard](#4-speed--thermal-guard)
   - [Settings & Logs](#5-settings--logs)
   - [About & Links](#6-about--links)
4. [System Tray Quick Controls](#system-tray-quick-controls)
5. [Two Ways to Access Your Cloud Files](#two-ways-to-access-your-cloud-files)
6. [Optional: Live SSD Temperature Helper](#optional-live-ssd-temperature-helper)
7. [CLI Reference](#cli-reference)
8. [Troubleshooting](#troubleshooting)

---

## What to Expect

- **Tiny Footprint:** ~22 MB RAM and **0.0% idle CPU / 0% idle GPU** when minimized in the System Tray; **0 idle disk scanning**.
- **On-Demand Streaming:** Browse hundreds of gigabytes of cloud files without downloading them locally. Files stream on demand when opened and upload automatically after saving.
- **No Lock-In:** Your cloud credentials stay inside official `rclone.conf`. CloudStream never modifies `rclone` and works with OneDrive, Google Drive, Dropbox, SharePoint, S3, WebDAV, and 70+ remotes.
- **SSD Protection:** Runs at full chosen speed while your SSD is cool, and automatically steps down or pauses background sync *only* when your SSD controller or NAND approaches warm/hot thresholds.

---

## Installation & First-Time Setup

### Prerequisites

#### Windows (10 / 11, 64-bit)
1. Install official **`rclone`** and configure at least one remote:
   ```powershell
   winget install Rclone.Rclone
   rclone config
   ```
2. *(Optional, for `O:\` virtual drive mode)* Install **WinFsp**:
   ```powershell
   winget install WinFsp.WinFsp
   ```
3. Download `cloudstream-v0.4.0-windows-x64.exe` from [Releases](https://github.com/rahulraj80/CloudStream/releases), rename to `cloudstream.exe`, and run `cloudstream.exe init-config` then `cloudstream.exe run`.

#### Linux (`x86_64` & `aarch64`)
1. Install **`rclone`** and **`fuse3`** (usually pre-installed):
   ```bash
   sudo apt install rclone fuse3
   rclone config
   ```
2. Download `cloudstream-v0.4.0-linux-x64` (or `linux-aarch64`) from [Releases](https://github.com/rahulraj80/CloudStream/releases) (or run `cargo install --git https://github.com/rahulraj80/CloudStream`):
   ```bash
   chmod +x cloudstream-v0.4.0-linux-x64
   sudo mv cloudstream-v0.4.0-linux-x64 /usr/local/bin/cloudstream
   cloudstream init-config
   cloudstream run
   ```
   - Config lives at `~/.config/CloudStream/cloudstream.toml`.
   - Default FUSE3 mount is `~/CloudStream`, and SSD temperature + throughput telemetry work **without root** via `/sys/class/hwmon` and `/proc/diskstats`.
   - Login auto-start (`cloudstream startup enable`) creates `~/.config/autostart/cloudstream.desktop`.

#### macOS (`arm64` & `x86_64`)
1. Install **`rclone`** (and optionally `smartmontools` for SSD temps) via Homebrew:
   ```bash
   brew install rclone
   rclone config
   ```
2. Install CloudStream via Cargo:
   ```bash
   cargo install --git https://github.com/rahulraj80/CloudStream
   cloudstream init-config
   cloudstream run
   ```
   - Uses built-in `rclone nfsmount` by default (no kernel extension/SIP changes required), or `rclone mount` automatically if `macFUSE` is installed.
   - Login auto-start (`cloudstream startup enable`) creates `~/Library/LaunchAgents/com.cloudstream.agent.plist`.

---

## GUI Walkthrough

Launching CloudStream opens the native dark-mode desktop interface. Clicking the window close button (`×`) or **Minimize to Tray** hides the window quietly in the System Tray (0% GPU/CPU) while keeping streaming and Smart Sync active. Left-clicking the tray icon brings the window back instantly.

### 1. Overview (Dashboard)

![CloudStream Dashboard](screenshots/dashboard.png)

The **Overview** tab gives you an at-a-glance view of everything running:
- **SSD Thermal & Health Card:** Live Peak/Controller temperature, Composite/NAND temperature, live Read/Write MB/s throughput, SMART spare/wear indicators, and a progress bar relative to your SSD's factory warning temperature (`WCTEMP`).
- **Sync Controls Card:** Trigger **Sync All Now** or **Sync Tier 0 (Hot)** on demand, or pause background sync OneDrive-style for **2h / 8h / 24h / Indefinite** (with a one-click **Resume** button whenever paused).
- **Cloud Engines & Quick Access Card:** Live online status pills and one-click folder launchers for your **WinFsp Drive (`O:`)**, **CFAPI Sync Root (`C:\Users\<you>\CloudStream`)**, and **Offline Sync Folder**.

---

### 2. Temp & Throughput Graph

![CloudStream Temp and Throughput Graph](screenshots/telemetry_graph.png)

The **Temp & Throughput** tab provides an optional, ultra-lightweight live recorder (**OFF by default** so it consumes zero extra resources unless you turn it on):
- Toggle **Record Live History** to start plotting:
  - **Top Panel — Temperature (°C):** Amber curve tracks **Peak / Controller** temperature, Cyan curve tracks **NAND / Composite** temperature, with horizontal guide lines showing your active **Soft Throttle** and **Thermal Pause** thresholds. Hover anywhere on the chart for exact per-sample tooltips.
  - **Bottom Panel — Disk Throughput (MB/s):** Emerald bars show **Read MB/s** and Violet bars show **Write MB/s**, computed from cumulative kernel/SMART I/O counters (**0 extra disk I/O**).
- Choose a sample cadence (`5s`, `15s`, or `30s`), clear the ~34 KB in-RAM ring buffer, or click **Export CSV** to save a timestamped log to your Desktop.

---

### 3. Smart Sync & Folders

![CloudStream Smart Sync and Folders](screenshots/smart_sync.png)

The **Smart Sync & Folders** tab lets you control which cloud folders stay mirrored offline and how frequently they synchronize:
- **Smart Sync (Default):** Uses a passive Win32 `ReadDirectoryChangesW` kernel watcher (**0% idle CPU, 0 disk scanning**). Whenever you save a file inside an offline folder, that folder is immediately promoted to **Tier 0 (Hot — 5 min)**; folders untouched for days automatically cool down to **Tier 2 (2 hours)** or **Tier 3 (12 hours)**.
- **Scheduled Sync:** Switch with one click if you prefer fixed tier intervals defined in `cloudstream.toml`.
- **Add / Remove / Sync Now:** Add any remote folder path right from the GUI, trigger a single-folder immediate **Sync**, or remove a folder from offline mirroring without deleting your cloud copy.

---

### 4. Speed & Thermal Guard

![CloudStream Speed and Thermal Guard](screenshots/perf_thermal.png)

CloudStream keeps **Performance** and **Thermal Protection** strictly decoupled:
- **Performance Profile (Left):** Sets your preferred throughput while the SSD is cool:
  - **Quiet:** `15 MB/s`, 1 transfer
  - **Normal (Recommended):** `40 MB/s`, 2 transfers
  - **Full Speed:** Uncapped, 4 transfers
- **Thermal Guard (Right):** Independent safety override with **6°C hysteresis** that intervenes *only* if your SSD heats up:
  - **Conservative:** Soft-throttle `62°C` · Pause `68°C` · Resume `62°C`
  - **Balanced (Recommended):** Soft-throttle `65°C` · Pause `72°C` · Resume `66°C`
  - **Relaxed:** Soft-throttle `70°C` · Pause `76°C` · Resume `70°C`
  - **Off:** Disables thermal overrides
- The green summary bar at the bottom always displays your **current effective speed** and live thermal state.

---

### 5. Settings & Logs

From **Settings & Logs** you can:
- Toggle **Start CloudStream automatically when Windows starts** (`HKCU\...\Run` launching `run --minimized`).
- Open `cloudstream.toml` directly in your default text editor.
- Inspect detected paths for `rclone.exe`, `rclone.conf`, and `WinFsp`.
- View or clear the live in-RAM activity log (last 200 events).

---

### 6. About & Links

![CloudStream About and Links](screenshots/about.png)

The **About & Links** tab gives quick access to:
- Installed version, license (`Apache-2.0`), and platform details.
- Direct browser buttons to the **GitHub Repository**, **User Guide & Docs**, **Releases & Updates**, **Issue Tracker**, and **Apache-2.0 License**.
- **Environment & Diagnostics:** Detected `rclone` version, `WinFsp` status, thermal telemetry status, and a one-click **Copy Diagnostics** button (copies a privacy-safe summary with no personal paths or filenames for easy bug reporting).

---

## System Tray Quick Controls

Right-clicking the CloudStream icon in the Windows notification area gives instant access without even opening the window:

- **Open CloudStream Dashboard** *(or left-click the tray icon)*
- **Sync Immediately** → `Sync All`, `Tier 0 (Hot)`, `Tier 1`, `Tier 2`
- **Pause Sync** → `2 Hours`, `8 Hours`, `24 Hours`, `Indefinite`, `Resume Sync Now`
- **Sync Mode** → `Smart Sync` / `Scheduled Sync`
- **Performance (When Cool)** → `Quiet` / `Normal` / `Full Speed`
- **Thermal Guard (Overrides Speed)** → Live temp readout + `Conservative` / `Balanced` / `Relaxed` / `Off`
- **Quick Open** → CFAPI Folder, WinFsp `O:` Drive, Offline Folder, `cloudstream.toml`
- **About CloudStream...** & **Project Website (GitHub)**
- **Exit CloudStream**

Hovering over the tray icon displays a live 4-line status summary (sync state, SSD NAND & Controller temperatures + thermal guard state, live Read/Write MB/s throughput, and active performance/guard profile):
```text
CloudStream — Smart Sync
SSD: NAND 36°C / Ctrl 48°C (Cool)
I/O: R 1.2 / W 0.4 MB/s
Normal 40M | Guard: Balanced
```
Left-clicking the tray icon opens/focuses the dashboard immediately; right-clicking opens the full control menu.

---

## Two Ways to Access Your Cloud Files

CloudStream provides two complementary on-demand access methods — use either or both:

| Access Method | Default Location | Best For | How Edits Upload |
| :--- | :--- | :--- | :--- |
| **WinFsp Virtual Drive** | `O:\` | Browsing huge cloud libraries & cold archives (`--network-mode` prevents Windows Search & Defender from crawling it) | Automatic write-back via `rclone` VFS cache (`5s` after file save/close) |
| **Windows Cloud Files API (CFAPI)** | `C:\Users\<you>\CloudStream` | Native Windows Explorer placeholders with `Pin` (*Always keep offline*) & `Unpin` (*Free up space*) | Automatic single-file upload via passive 5-second debounced watcher |
| **Offline Sync Folders** | `C:\Users\<you>\CloudStream_Offline` | Folders you always need locally even with zero internet connection | Smart Sync (`5m` when active → `12h` when idle) via `rclone bisync` |

---

## Optional: Live SSD Temperature Helper

On Windows, reading raw NVMe SMART sensors (`\\.\PhysicalDrive0`) requires Administrator privileges, while your desktop GUI/tray runs cleanly as a normal non-admin user.

To enable live NVMe/SATA temperatures and disk throughput in a non-admin session, register an elevated startup task once (from an **Administrator PowerShell**):

```powershell
$action = New-ScheduledTaskAction -Execute "C:\Program Files\CloudStream\cloudstream.exe" `
    -Argument "--config `"$env:APPDATA\CloudStream\cloudstream.toml`" thermal-daemon"
$trigger = New-ScheduledTaskTrigger -AtStartup
$principal = New-ScheduledTaskPrincipal -UserId "NT AUTHORITY\SYSTEM" -RunLevel Highest
Register-ScheduledTask -TaskName "CloudStream-ThermalDaemon" -Action $action -Trigger $trigger -Principal $principal -Force
Start-ScheduledTask -TaskName "CloudStream-ThermalDaemon"
```

The daemon polls every 5 seconds (~10 MB RAM, 0% CPU) and publishes sanitized sensor metrics to `C:\ProgramData\CloudStream\thermal.json`.

---

## CLI Reference

```powershell
cloudstream.exe                             # Launch GUI + System Tray + engines (default)
cloudstream.exe run --minimized             # Start quietly minimized in System Tray
cloudstream.exe run --no-gui                # System Tray only (headless background mode)
cloudstream.exe init-config                 # Generate default cloudstream.toml
cloudstream.exe status                      # Print engine, mount, startup & SSD status
cloudstream.exe temp                        # Print live SSD sensors, factory limits & guard decision
cloudstream.exe smart-status                # Print Smart Sync tier table for all offline folders
cloudstream.exe sync-now --tier all         # Trigger immediate thermal-checked bisync
cloudstream.exe pin "<path>"                # CFAPI Pin ("Always keep on this device")
cloudstream.exe unpin "<path>"              # CFAPI Unpin ("Free up space" / cloud-only)
cloudstream.exe startup enable|disable|status
cloudstream.exe thermal-daemon              # Elevated telemetry publisher (for SYSTEM task)
```

---

## Troubleshooting

- **SSD Temperature shows `N/A`:** Install the optional `CloudStream-ThermalDaemon` scheduled task above, or run `cloudstream temp` from an elevated terminal. Some virtual machines and USB bridges do not expose SMART temperature sensors; in that case Thermal Guard stays in safe standby without blocking sync.
- **`O:\` drive does not appear:** Ensure `WinFsp` is installed (`winget install WinFsp.WinFsp`) and `rclone.remote_name` matches a working remote in `rclone listremotes`.
- **Single-instance behavior:** Launching `cloudstream.exe` when it is already running in the tray automatically brings the existing window to the foreground instead of spawning duplicate daemons.
- **Check logs:** Engine logs are written under `%LOCALAPPDATA%\CloudStream\logs\` (`rcd.log`, `winfsp_mount.log`) and live events appear in the **Settings & Logs** tab.
