# CloudStream User Guide

Welcome to **CloudStream** — a lightweight, cross-platform native Rust cloud streaming, adaptive offline sync, and SSD thermal protection suite for **Windows, Linux, and macOS** powered by unmodified [`rclone`](https://rclone.org).

This guide walks you through setup, the three cloud access folders, `rclone rcd`, sync tiers and schedules, every tab in the desktop GUI (in both Dark and Light themes), the System Tray menu, and CLI commands.

---

## Table of Contents

1. [What to Expect](#what-to-expect)
2. [Understanding the Three Folders & `rclone rcd`](#understanding-the-three-folders--rclone-rcd)
   - [1. WinFsp Virtual Drive & Cache Cap (`O:\`)](#1-winfsp-virtual-drive--cache-cap-o)
   - [2. CFAPI Sync Root (`C:\Users\<you>\CloudStream`)](#2-cfapi-sync-root-cusersyoucloudstream)
   - [3. Offline Sync Folder (`C:\Users\<you>\CloudStream_Offline`)](#3-offline-sync-folder-cusersyoucloudstream_offline)
   - [4. What is `rclone rcd`?](#4-what-is-rclone-rcd)
3. [Sync Tiers Explained: Why Multiple Tiers Exist & How to Customize Schedules](#sync-tiers-explained-why-multiple-tiers-exist--how-to-customize-schedules)
4. [Installation & First-Time Setup](#installation--first-time-setup)
5. [GUI Walkthrough (7 Tabs + Dark / Light / System Theme)](#gui-walkthrough-7-tabs--dark--light--system-theme)
   - [Overview (Dashboard)](#1-overview-dashboard)
   - [Temp & Throughput Graph](#2-temp--throughput-graph)
   - [Smart Sync & Folders](#3-smart-sync--folders)
   - [Speed & Thermal Guard](#4-speed--thermal-guard)
   - [Settings (GUI-First)](#5-settings-gui-first)
   - [Logs](#6-logs)
   - [About & Links](#7-about--links)
6. [System Tray Quick Controls](#system-tray-quick-controls)
7. [Optional: Live SSD Temperature Helper](#optional-live-ssd-temperature-helper)
8. [CLI Reference](#cli-reference)
9. [Troubleshooting](#troubleshooting)

---

## What to Expect

- **Tiny Footprint:** ~16–21 MB daemon RAM and **0.0% idle CPU / 0% idle GPU** when minimized in the System Tray; **0 idle disk scanning**.
- **On-Demand Streaming:** Browse hundreds of gigabytes of cloud files without downloading them locally. Files stream on demand when opened and upload automatically after saving.
- **GUI-First Configuration:** Change mount settings, VFS cache caps, tier schedules, folder pins, and Dark / Light / System themes directly in the app — raw TOML editing is strictly optional.
- **No Lock-In:** Your cloud credentials stay inside official `rclone.conf`. CloudStream never modifies `rclone` and works with OneDrive, Google Drive, Dropbox, SharePoint, S3, WebDAV, and 70+ remotes.
- **SSD Protection:** Runs at full chosen speed while your SSD is cool, and automatically steps down or pauses background sync *only* when your SSD controller or NAND approaches warm/hot thresholds.

---

## Understanding the Three Folders & `rclone rcd`

CloudStream separates **on-demand browsing**, **native Windows placeholders**, and **guaranteed offline mirrors** into three clean locations so each stays fast, predictable, and gentle on your SSD:

| Location | Default Path | What It Does | Works Without Internet? | How Edits Upload |
| :--- | :--- | :--- | :---: | :--- |
| **1. WinFsp Virtual Drive** *(FUSE3 on Linux / NFS on macOS)* | `O:\` *(or `~/CloudStream`)* | Live on-demand view of your **entire cloud account** (`--network-mode` prevents Search/Defender grinding) | No *(streams on demand)* | Automatic write-back via `rclone` VFS cache (~5s after save/close) |
| **2. CFAPI Sync Root** *(Windows only, optional)* | `C:\Users\<you>\CloudStream` | Native Windows Explorer `0`-byte cloud placeholders with per-file **Pin / Unpin** | Only for **Pinned** files | Automatic single-file upload via 5-second debounced watcher |
| **3. Offline Sync Folder** | `C:\Users\<you>\CloudStream_Offline` | True local mirror of your chosen **always-offline folders** | **Yes (100% offline)** | Bidirectional `rclone bisync` on Smart Sync or Scheduled tiers |

### 1. WinFsp Virtual Drive & Cache Cap (`O:\`)

- **What it is:** A lightweight virtual drive mounted to your full cloud remote. Every folder and file in your cloud appears immediately under `O:\` without taking up disk space. On Windows, CloudStream mounts it with `--network-mode` so Windows Search Indexer and Microsoft Defender never crawl your cold cloud archives in the background.
- **What is the VFS Cache Cap (`vfs_cache_max_size`, default `1G`)?**
  - When you open or edit a file on `O:\`, `rclone`'s Virtual File System (VFS) temporarily caches just the file or byte-range chunks you are actively using on your local SSD (under `%LOCALAPPDATA%\rclone\vfs` on Windows or `~/.cache/rclone` on Linux/macOS).
  - After you save and close a file, `rclone` uploads your edit in the background (~5 seconds later). Once cached files age past **Cache Eviction Age** (`vfs_cache_max_age`, default `1h`) or total cache size reaches the **Cache Cap**, old cached entries are automatically evicted to keep your SSD clean.
- **How to change it:**
  - Open **Settings → General & Virtual Cloud Drive → VFS Cache Cap** (pick a one-click preset like `512M`, `1G`, `2G`, `5G`, `10G` or type any custom size such as `20G`) and click **Save Settings**, then restart CloudStream from the tray.
  - *(Secondary fallback: edit `vfs_cache_max_size` / `vfs_cache_max_age` under `[winfsp]` in `cloudstream.toml`.)*
- **When to change it — and why:**
  - **Keep it small (`512M`–`1G`, default):** Ideal for thin laptops, smaller SSDs, or everyday Office/PDF/code work. It prevents `rclone` from filling your drive or creating large background write bursts that heat up an NVMe controller.
  - **Increase it (`5G`–`20G`):** Recommended if you regularly open or edit **large single files** on `O:\` (videos, large ZIPs, CAD/Photoshop files, Outlook `.pst` archives, multi-GB datasets) or reopen the same large files repeatedly and want instant local hits without re-downloading.
  - **Rule of thumb:** Set the VFS Cache Cap slightly **larger than the biggest single file** you expect to open or edit on `O:\`, because `rclone` keeps a file in cache while an application holds it open.

### 2. CFAPI Sync Root (`C:\Users\<you>\CloudStream`)

- **What it is & why it exists:** On Windows 10/11, CloudStream can register a native **Windows Cloud Files API (`CldFlt`)** Sync Root — the exact same kernel placeholder API used by OneDrive's "Files On-Demand" — so File Explorer displays `0`-byte cloud placeholder files with cloud/checkmark status icons and per-file **Pin** (*Always keep on this device*) / **Unpin** (*Free up space*) support, without OneDrive's 2 GB background indexer.
- **Do you need to do anything with it?**
  - **No — it is 100% optional.** If you prefer using `O:\` for on-demand streaming and `CloudStream_Offline` for always-offline folders, you can leave CFAPI in `Standby` or disable it in **Settings → Offline Sync & CFAPI Sync Root**.
- **When should you open and check this folder?**
  - When you want **per-file Pin / Unpin** inside Windows Explorer without committing an entire folder to `bisync`.
  - When a legacy Windows application refuses to open files from a network drive letter (`O:\`) and insists on a local `C:\Users\...` path.
  - When you want to check individual placeholder statuses or verify files you saved directly inside the Sync Root (edited files upload automatically after the configurable debounce window, default `5s`).

### 3. Offline Sync Folder (`C:\Users\<you>\CloudStream_Offline`)

- **What it is:** A normal local folder on your SSD containing the specific cloud folders you want **100% available offline** (on flights, offline travel, or instant local-disk access for active projects).
- CloudStream keeps each selected folder two-way synchronized with your cloud via `rclone bisync` using the tiered scheduler described below — never touching or syncing the rest of your cloud account.

### 4. What is `rclone rcd`?

- **`rclone rcd` is NOT a folder** — it is official, unmodified `rclone`'s **Remote Control Daemon** running strictly on localhost (`127.0.0.1:55721`, never exposed to your network or the internet).
- CloudStream displays `● rclone rcd: Online` in the top-right header of the **Cloud Engines & Quick Access** card so you can confirm at a glance that the shared cloud backend is healthy.
- Behind the scenes, `rclone rcd` handles authenticated directory listings, byte-range HTTP streaming for CFAPI placeholders, and remote connectivity checks using your existing `rclone.conf` — meaning CloudStream never parses or touches your OAuth tokens.

---

## Sync Tiers Explained: Why Multiple Tiers Exist & How to Customize Schedules

### Why Different Sync Tiers?

Traditional sync clients like `OneDrive.exe` treat every folder identically — scanning and polling archive folders you haven't opened in 6 months at the exact same rate as the document you edited 30 seconds ago. That constant flat scanning is what drives thousands of unnecessary IOPS, high CPU, and SSD overheating.

CloudStream replaces flat polling with **4 frequency tiers** so **active work syncs rapidly while quiet archives sleep**:

| Tier | Name | Default Interval | Smart Sync Automatic Window | Why This Tier Exists |
| :--- | :--- | :---: | :--- | :--- |
| **Tier 0** | **Hot** | Every **5 min** | Modified within last **2 hours** | Near-real-time backup for folders you are actively editing right now |
| **Tier 1** | **Warm** | Every **30 min** | Modified within last **48 hours** | Frequent sync for active daily/weekly projects |
| **Tier 2** | **Cool** | Every **2 hours** | Modified within last **14 days** *(also starting tier for untouched folders)* | Keeps occasional reference folders fresh without waking the SSD often |
| **Tier 3** | **Cold** | Every **12 hours** | Untouched for **> 14 days** | Stable offline archives stay backed up with near-zero SSD/API overhead |

### Smart Sync (Adaptive) vs. Scheduled Sync (Fixed Tiers)

- **Smart Sync (Default — Recommended):** Attaches a passive OS kernel watcher (`ReadDirectoryChangesW` on Windows, `inotify` on Linux, `FSEvents` on macOS) to your Offline Sync folder. While idle, it consumes **0% CPU and 0 disk IOPS**. The instant you save a file in any offline folder, that folder is promoted in RAM to **Tier 0 (Hot — 5 min)**; as hours and days pass without edits, it automatically cools down through Tiers 1, 2, and 3.
  - Need a specific folder to stay fast (or stay quiet) regardless of edits? Click its **Tier dropdown** in **Smart Sync & Folders** to **Pin** it to any tier (`Tier 0`–`Tier 3`), or switch it back to **`Auto (Smart Adaptive)`** anytime.
- **Scheduled Sync (Fixed Tiers):** Runs each folder strictly on its assigned fixed tier interval (`tier1`, `tier2`, or any custom tiers you create), ignoring edit recency.

### How to Change Schedules & Folder Tiers (No TOML Needed!)

Everything can be edited directly in **Smart Sync & Folders** and applies **live immediately**:
1. **Switch Modes:** Click either **`Smart Sync (Adaptive Tiers)`** or **`Scheduled Sync (Fixed Tiers)`** in the top **Sync Mode** card.
2. **Edit Smart Sync Intervals & Windows:** In Smart Sync mode, adjust any tier's **Sync Every (min)** or **Auto-Tier Window** (`hrs` / `days`) in the **Smart Sync Tier Intervals & Activity Windows** card and click **Save Smart Schedule**. *(Safety minimums enforced automatically: Tier 0 ≥ `1m`, Tier 1 ≥ `5m`, Tier 2 ≥ `15m`, Tier 3 ≥ `60m`.)*
3. **Edit Fixed Tier Schedules:** Switch to **Scheduled Sync** to edit each tier's name and `interval (min)`, click **`+ Add Tier`** to create additional custom tiers (e.g., `tier3` every `360 min`), or remove empty tiers, then click **Save Fixed Schedule**.
4. **Filter & Edit Individual Folders:** Use the **Filter** chips (`All`, `Tier 0 Hot`, `Tier 1 Warm`, `Tier 2 Cool`, `Tier 3 Cold` — or fixed tier names in Scheduled mode) and the search box to find folders quickly. Click the **Tier dropdown** on any row to **Pin / Auto** (Smart mode) or **move between tiers** (Scheduled mode).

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
3. Download `cloudstream-v0.5.0-windows-x64.exe` from [Releases](https://github.com/rahulraj80/CloudStream/releases), rename to `cloudstream.exe`, and run `cloudstream.exe init-config` then `cloudstream.exe run`.

#### Linux (`x86_64` & `aarch64`)
1. Install **`rclone`** and **`fuse3`** (usually pre-installed):
   ```bash
   sudo apt install rclone fuse3
   rclone config
   ```
2. Download `cloudstream-v0.5.0-linux-x64` (or `linux-aarch64`) from [Releases](https://github.com/rahulraj80/CloudStream/releases) (or run `cargo install --git https://github.com/rahulraj80/CloudStream`):
   ```bash
   chmod +x cloudstream-v0.5.0-linux-x64
   sudo mv cloudstream-v0.5.0-linux-x64 /usr/local/bin/cloudstream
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

## GUI Walkthrough (7 Tabs + Dark / Light / System Theme)

Launching CloudStream opens the native desktop interface. Clicking the window close button (`×`) or **Minimize to Tray** exits the UI process completely (keeping idle CPU at **0.0%** and GPU at **0%**) while the background daemon and System Tray remain active. Left-clicking the tray icon reopens the window instantly.

Use the **Dark | Light | System** toggle at the **bottom-left of the sidebar** to switch themes instantaneously (persisted automatically).

### 1. Overview (Dashboard)

| Dark Theme | Light Theme |
| :---: | :---: |
| ![CloudStream Dashboard Dark](screenshots/dashboard.png) | ![CloudStream Dashboard Light](screenshots/dashboard_light.png) |

The **Overview** tab gives you an at-a-glance summary of every engine:
- **SSD Thermal & Health Card:** Live Peak/Controller temperature, Composite/NAND temperature, live Read/Write MB/s throughput, SMART spare/wear indicators, and a progress bar relative to your SSD's factory warning temperature (`WCTEMP`).
- **Sync Controls Card:** Trigger **Sync All Now** or **Sync Tier 0 (Hot)** on demand, or pause background sync OneDrive-style for **2h / 8h / 24h / Indefinite** (with a one-click **Resume** button whenever paused).
- **Cloud Engines & Quick Access Card:** Displays `● rclone rcd: Online` in the header, quiet status dots for your **WinFsp Drive (`O:`)**, **CFAPI Sync Root**, and **Offline Sync**, and prominent colored **Open…** action buttons below.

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

The **Smart Sync & Folders** tab gives full GUI control over offline mirroring and schedules:
- **Sync Mode Switcher:** Crisp segmented buttons to switch between **Smart Sync (Adaptive Tiers)** and **Scheduled Sync (Fixed Tiers)**.
- **Inline Schedule Editor:** Edit Smart Sync intervals & promotion/cooldown windows — or Fixed Tier names & intervals (including `+ Add Tier`) — and save live without restarting.
- **Add Remote Folder:** Type any remote path, choose its fixed tier, and click **`+ Add Folder`**.
- **Tier Filter Bar & Search:** Filter folders by tier with live counts (`All`, `Tier 0 Hot`, `Tier 1 Warm`, `Tier 2 Cool`, `Tier 3 Cold`, or fixed tier names) and search by folder name.
- **Inline Tier Pinning / Editing:** Click any folder's Tier dropdown to **Pin** a Smart Tier (or return to `Auto`) in Smart mode, or move the folder to another fixed tier in Scheduled mode.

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

### 5. Settings (GUI-First)

![CloudStream Settings](screenshots/settings.png)

The dedicated **Settings** tab lets you configure CloudStream directly without editing config files:
- **General & Virtual Cloud Drive:** Login auto-start toggle, WinFsp/FUSE mount enable, Drive Letter / Mount Directory, Volume Name, Windows Network Mode, **VFS Cache Cap** (`512M` / `1G` / `2G` / `5G` / `10G` presets + custom input), **Cache Eviction Age** (`30m` / `1h` / `6h` / `24h`), and Read Chunk Size.
- **Offline Sync & CFAPI Sync Root:** Toggle Offline Bisync, set Offline Mirror Folder, toggle optional Windows CFAPI Sync Root, configure Auto-upload & Debounce seconds.
- **rclone Backend & SSD Telemetry:** Configure Remote Name, `rclone` binary path, `rclone.conf` path, `rcd` local port, SSD Drive Index, and telemetry poll interval.
- **Save Settings:** Click **Save Settings** in the top-right to persist immediately (CloudStream tells you right away if a mount/engine change needs a quick restart).
- **Advanced Configuration (Secondary):** A secondary **Open `cloudstream.toml` (Advanced)** button at the bottom remains available for power users.

---

### 6. Logs

![CloudStream Activity Logs](screenshots/logs.png)

The dedicated **Logs** tab gives you a clean, full-height event console:
- Inspect the live in-RAM event ring buffer (sync completions, thermal guard transitions, pause/resume actions, config saves).
- One-click **Open Engine Logs Folder** (opens `%LOCALAPPDATA%\CloudStream\logs` containing `rcd.log` and `winfsp_mount.log`), **Copy All Logs**, and **Clear Logs**.

---

### 7. About & Links

![CloudStream About and Links](screenshots/about.png)

The **About & Links** tab gives quick access to:
- Installed version, license (`Apache-2.0`), and platform details.
- Direct browser buttons to the **GitHub Repository**, **User Guide & Docs**, **Releases & Updates**, **Issue Tracker**, and **Apache-2.0 License**.
- **Environment & Diagnostics:** Detected `rclone` version, `WinFsp` status, thermal telemetry status, and a one-click **Copy Diagnostics** button (copies a privacy-safe summary with no personal paths or filenames).

---

## System Tray Quick Controls

Right-clicking the CloudStream icon in the Windows notification area (or Linux StatusNotifierItem tray) gives instant access without opening the window:

- **Open CloudStream Dashboard** *(or left-click the tray icon)*
- **Sync Immediately** → `Sync All`, `Tier 0 (Hot)`, `Tier 1`, `Tier 2`
- **Pause Sync** → `2 Hours`, `8 Hours`, `24 Hours`, `Indefinite`, `Resume Sync Now`
- **Sync Mode** → `Smart Sync` / `Scheduled Sync`
- **Performance (When Cool)** → `Quiet` / `Normal` / `Full Speed`
- **Thermal Guard (Overrides Speed)** → Live temp readout + `Conservative` / `Balanced` / `Relaxed` / `Off`
- **Quick Open** → CFAPI Folder, WinFsp `O:` Drive, Offline Folder, `cloudstream.toml`
- **About CloudStream...** & **Project Website (GitHub)**
- **Exit CloudStream**

Hovering over the tray icon displays a live 4-line status summary:
```text
CloudStream — Smart Sync
SSD: NAND 36°C / Ctrl 48°C (Cool)
I/O: R 1.2 / W 0.4 MB/s
Normal 40M | Guard: Balanced
```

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
cloudstream.exe ui [--tab settings]         # Open the on-demand GUI (optional --tab / --theme)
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
- **`O:\` drive does not appear:** Ensure `WinFsp` is installed (`winget install WinFsp.WinFsp`) and `rclone.remote_name` in **Settings** matches a working remote in `rclone listremotes`.
- **Single-instance behavior:** Launching `cloudstream.exe` when it is already running in the tray automatically brings the existing window to the foreground instead of spawning duplicate daemons.
- **Check logs:** Open the dedicated **Logs** tab in the GUI or click **Open Engine Logs Folder** (`%LOCALAPPDATA%\CloudStream\logs\` containing `rcd.log` and `winfsp_mount.log`).
