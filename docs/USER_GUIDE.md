# CloudStream User Guide

Welcome to **CloudStream** — a lightweight, cross-platform native Rust cloud streaming, adaptive offline sync, and SSD thermal protection suite for **Windows, Linux, and macOS** powered by unmodified [`rclone`](https://rclone.org).

This guide is designed to be **the only guide you need** — from downloading a single executable with zero pre-installs, to connecting Google Drive, OneDrive, MEGA, Dropbox, Nextcloud/WebDAV, S3/R2/B2, or a home NAS with step-by-step instructions and direct console links.

---

## Table of Contents

1. [Quick Decision Guide: What Do I Actually Need?](#quick-decision-guide-what-do-i-actually-need)
2. [What to Expect](#what-to-expect)
3. [Zero-Preinstall First-Time Setup (`Setup & Accounts`)](#zero-preinstall-first-time-setup-setup--accounts)
4. [Step-by-Step Provider Setup Guides](#step-by-step-provider-setup-guides)
   - [Google Drive (Quick Sign-In & 3-Minute Personal Client ID)](#google-drive-quick-sign-in--3-minute-personal-client-id)
   - [Microsoft OneDrive & SharePoint](#microsoft-onedrive--sharepoint)
   - [MEGA (Email + Password / 2FA)](#mega-email--password--2fa)
   - [Dropbox, Box & pCloud](#dropbox-box--pcloud)
   - [Nextcloud, ownCloud & WebDAV](#nextcloud-owncloud--webdav)
   - [Cloudflare R2, AWS S3, Backblaze B2 & MinIO](#cloudflare-r2-aws-s3-backblaze-b2--minio)
   - [Home NAS & VPS via SFTP (SSH) & SMB](#home-nas--vps-via-sftp-ssh--smb)
5. [Understanding the Three Folders & `rclone rcd`](#understanding-the-three-folders--rclone-rcd)
   - [1. WinFsp Virtual Drive & Cache Cap (`O:\`)](#1-winfsp-virtual-drive--cache-cap-o)
   - [2. CFAPI Sync Root (`C:\Users\<you>\CloudStream`)](#2-cfapi-sync-root-cusersyoucloudstream)
   - [3. Offline Sync Folder (`C:\Users\<you>\CloudStream_Offline`)](#3-offline-sync-folder-cusersyoucloudstream_offline)
   - [4. What is `rclone rcd`?](#4-what-is-rclone-rcd)
6. [Sync Tiers Explained: Why Multiple Tiers Exist & How to Customize Schedules](#sync-tiers-explained-why-multiple-tiers-exist--how-to-customize-schedules)
7. [GUI Walkthrough (8 Tabs + Dark / Light / System Theme)](#gui-walkthrough-8-tabs--dark--light--system-theme)
   - [Overview (Dashboard)](#1-overview-dashboard)
   - [Setup & Accounts (Zero-Preinstall + Multi-Cloud)](#2-setup--accounts-zero-preinstall--multi-cloud)
   - [Temp & Throughput Graph](#3-temp--throughput-graph)
   - [Smart Sync & Folders](#4-smart-sync--folders)
   - [Speed & Thermal Guard](#5-speed--thermal-guard)
   - [Settings (GUI-First, Live Hot-Reload)](#6-settings-gui-first-live-hot-reload)
   - [Logs (Built-In Viewer)](#7-logs-built-in-viewer)
   - [About & Links](#8-about--links)
8. [System Tray Quick Controls](#system-tray-quick-controls)
9. [Optional: Live SSD Temperature Helper](#optional-live-ssd-temperature-helper)
10. [CLI Reference](#cli-reference)
11. [Troubleshooting](#troubleshooting)

---

## Quick Decision Guide: What Do I Actually Need?

| If you want to... | Use this feature | Setup time |
| :--- | :--- | :---: |
| **Browse your entire cloud without filling your SSD** | **WinFsp / FUSE Virtual Drive (`O:\`)** | 1 click |
| **Keep specific folders working offline on flights / travel** | **Smart Sync & Folders (`CloudStream_Offline`)** | 1 minute |
| **Right-click individual files in Windows Explorer to Pin / Unpin** | **CFAPI Sync Root (`C:\Users\<you>\CloudStream`)** *(optional)* | 1 checkbox |
| **Connect Google Drive without future rate-limit errors** | **Personal Google `Client ID` guide below** | ~3 minutes |
| **Connect MEGA, Nextcloud, S3, R2, B2, or a home NAS** | **Direct Login form inside Step 3** | ~1 minute |
| **Stop a warm laptop SSD from overheating during sync** | **1-Click SSD Sensor Helper + Balanced Thermal Guard** | 1 click |

---

## What to Expect

- **Tiny Footprint:** ~16–21 MB daemon RAM and **0.0% idle CPU / 0% idle GPU** when minimized in the System Tray; **0 idle disk scanning**.
- **On-Demand Streaming:** Browse hundreds of gigabytes of cloud files without downloading them locally. Files stream on demand when opened and upload automatically after saving.
- **No Pre-Installs Required:** Download one executable; CloudStream installs `rclone`, `WinFsp`/`FUSE3`, and the optional Windows SSD Sensor Helper directly from official sources — no `winget`, Homebrew, or terminal commands required.
- **GUI-First & Live Hot-Reload:** Change drive letters, VFS cache caps, tier schedules, folder assignments, cloud logins, and Dark / Light / System themes directly in the app. Changes reload live with zero manual restarts.
- **Zero Lock-In:** Credentials live solely in standard `rclone.conf` (passwords obscured via `rclone --obscure`). CloudStream never modifies `rclone` and works with 70+ cloud providers.
- **Honest Status & Error Recovery:** CloudStream verifies authentication *before* mounting a virtual drive, rolls back cancelled/failed account stubs automatically, uses Win32 `GetLogicalDrives()` so dead mounts can never freeze the UI, and surfaces real engine errors in-app.

---

## Zero-Preinstall First-Time Setup (`Setup & Accounts`)

### Download & Launch
- **Windows (10/11, x64):** Download `cloudstream-v0.6.4-windows-x64.exe` from [Releases](https://github.com/rahulraj80/CloudStream/releases), rename to `cloudstream.exe`, and double-click to launch.
- **Linux (`x86_64` / `aarch64`):** Download `cloudstream-v0.6.4-linux-x64` (or `linux-aarch64`), run `chmod +x` and launch `./cloudstream`.
- **macOS (`arm64` / `x86_64`):** Install via `cargo install --git https://github.com/rahulraj80/CloudStream` and run `cloudstream`.

On a brand-new install, CloudStream opens cleanly to **`Setup & Accounts`** (no fake pre-filled remotes or missing folders):

1. **Step 1 — Prerequisites (1-Click Install):**
   - **`rclone` Cloud Engine (Required):** Direct HTTPS download from `downloads.rclone.org` with SHA-256 checksum verification and pure-Rust in-memory extraction (**no admin rights required**). Already have `rclone`? Click **Auto-Detect**.
   - **Virtual Drive Driver (Optional):**
     - **Windows (`WinFsp`):** Downloads the official signed WinFsp MSI directly from GitHub Releases and runs built-in `msiexec.exe /passive` (**no `winget` needed**).
     - **Linux (`FUSE3`):** Installs `fuse3` via `pkexec` (`apt-get`, `dnf`, `zypper`, `pacman`, or `apk`).
     - **macOS:** Built-in `rclone nfsmount` works out of the box with zero installs.
   - **SSD Sensor Helper (Windows, Optional):** Click **`Enable Helper (1-Click)`** and approve the UAC prompt to enable live NVMe/SATA temperatures and automatic thermal protection (uses built-in `schtasks.exe` — zero PowerShell scripts). *(Linux reads `/sys/class/hwmon` natively without root.)*
   - **Version-Checked Updates Everywhere:** Clicking **Update rclone**, **Update WinFsp / FUSE3**, or **Update Helper** checks the installed version against the latest upstream release first and **never downloads or reinstalls the same version** without your explicit confirmation.
2. **Step 2 — Connected Cloud Accounts & Streaming:**
   - Newly authenticated accounts auto-activate with smart provider-aware drive letters (`G:` for Google Drive, `O:` for OneDrive, `M:` for MEGA, etc.) and clean local folders (`CloudStream_Offline_<account>`). Unauthenticated stubs are ignored.
   - Each account card separates streaming and offline sync into 3 clear rows:
     1. **Stream full cloud as virtual drive:** Pick a drive letter (collision-safe), check live **`Mounted`** status, and click **`Open <Drive>`**.
     2. **Explorer Placeholders (Windows, optional):** 0-byte cloud placeholders with right-click **Pin / Unpin**.
     3. **Sync selected folders for offline access:** Shows your mapped folder count, **`Choose Cloud Folders...`** (jumps straight to **Smart Sync & Folders** with the cloud browser open for that account), and **`Open Local Folder`**.
   - Click **`Test & Quota`** to verify login, **`Reconnect`** (OAuth browser) or **`Update Login`** (direct credentials), **`Edit`** (plain-English **Drive Label**, relevant local folder paths, and a collapsed **`▶ Advanced Provider Options`** drawer for `client_id` / Shared Drive / backend keys), **`Set Primary`**, or 2-click **`Remove`** (immediately drops the account, unmounts its drive, unregisters any CFAPI root, and prunes its exclusive folder mappings).
   - Click **`Save & Reload Drives *`** when you change toggles or drive letters — drives mount/unmount live with no restart.
3. **Step 3 — Add a Cloud Account (Direct Login OR Browser Sign-In):**
   - Pick any popular provider tile (or click **`All 70+ Providers...`**).
   - **Pick Your Account / Mount Name (`Google_rahulraj`, `OneDrive_work`):** CloudStream suggests a `<Provider>_<account>` name so parallel accounts from the same provider are easy to distinguish everywhere. Direct-login providers auto-fill from your username/email; OAuth providers detect your signed-in account handle automatically if left at the default placeholder. You can customize it right here **or rename it anytime later in Settings → Account & Mount Names**.
   - **OAuth Providers** (OneDrive, Google Drive, Dropbox, Box, pCloud) launch browser sign-in with plain-English prompts and an optional collapsible **Client ID / Secret** section. Leaving your browser open after `"Success!"` never blocks setup.
   - **Direct Login Providers** (MEGA, Nextcloud/WebDAV, S3/R2, Backblaze B2, SFTP, SMB, FTP) show inline login fields with a **Show passwords** toggle, required-field validation, and `Enter`-to-submit.
   - Click **`Need Help? Step-by-Step Guide`** inside Step 3 anytime to expand the built-in checklist, direct console links, and 1-click copy buttons right next to the form.
4. **Step 4 — Offline Folder Mapping Strategy:**
   - Choose **`Separate Folders per Account`** (each account syncs its own chosen folders independently) or **`Mirror Same Folders Across All Accounts`** (identical folders mirrored across every sync-enabled account), with live per-account folder counts and a shortcut to **`Manage Offline Folders →`**.

---

## Step-by-Step Provider Setup Guides

Every section below gives exact, tested steps and **direct links** to the exact console page — no hunting through huge CLI manuals.

### Google Drive (Quick Sign-In & 3-Minute Personal Client ID)

> **Important (2026–2027):** Google is retiring `rclone`'s shared default Client ID, which causes rate-limiting and errors. Creating your own free personal Client ID takes ~3 minutes and gives you dedicated quota (`10` transactions/sec) that never gets shared with other users.

1. **Create a Google Cloud Project**
   - Open **[Create Project](https://console.cloud.google.com/projectcreate)**.
   - Name it **`CloudStream`** (or anything you like) and click **Create**.
2. **Enable the Google Drive API**
   - Open **[Google Drive API Library](https://console.cloud.google.com/apis/library/drive.googleapis.com)**.
   - Confirm **`CloudStream`** is selected in the project dropdown at the top, then click **Enable**.
3. **Configure the OAuth Consent Screen**
   - Open **[Google Auth Platform](https://console.cloud.google.com/auth/overview)** and click **Get started**.
   - **App name:** `CloudStream`
   - **User support email:** your Gmail address
   - **Audience:** choose **External** *(Google Workspace users who only access their own org can choose **Internal** and skip Step 5)*
   - **Contact information:** your Gmail address → agree to terms → click **Create**.
4. **Add the 3 Required Scopes**
   - In the left menu, click **Data Access** → **Add or remove scopes**.
   - Scroll down to **Manually add scopes**, paste this exact line (or click **Copy Google Drive Scopes** inside CloudStream Step 3):
     ```text
     https://www.googleapis.com/auth/docs,https://www.googleapis.com/auth/drive,https://www.googleapis.com/auth/drive.metadata.readonly
     ```
   - Click **Add to table** → **Update** → **Save** (at the bottom of the page).
5. **Add Yourself & Publish App *(prevents 7-day token expiry!)***
   - In the left menu, click **Audience**.
   - Under **Test users**, click **+ Add users**, enter your Gmail address, and click **Save**.
   - Click **PUBLISH APP** and confirm.
     - *Tip:* If **PUBLISH APP** is greyed out, open **Branding** in the left menu and fill in **Application home page** and **Application privacy policy link** (a free GitHub repo/Pages URL works fine for a personal single-user app), add its domain under **Authorized domains**, click **Save**, then return to **Audience** and click **PUBLISH APP**.
6. **Create the OAuth Desktop Client**
   - Open **[Create OAuth Client](https://console.cloud.google.com/auth/clients/create)**.
   - **Application type:** choose **`Desktop app`**.
   - Click **Create**. Copy the **Client ID** and **Client Secret** shown in the popup.
7. **Connect Inside CloudStream**
   - In **Setup & Accounts → Step 3**, select **Google Drive**.
   - Check **`Use My Own Client ID & Secret (Recommended for Google Drive)`**, paste both values, and click **Sign In & Connect Google Drive**.
   - Click **Yes** when asked *"Sign in using this computer's web browser?"*.
   - When Google displays *"Google hasn't verified this app"*, click **Advanced → Go to CloudStream (unsafe)** — this is your own private app running only on your PC.
   - Return to CloudStream — it verifies authentication automatically before mounting your virtual drive!

---

### Microsoft OneDrive & SharePoint

**Quick Setup (Recommended for most users):**
1. In **Setup & Accounts → Step 3**, click **Microsoft OneDrive** and click **Sign In & Connect Microsoft OneDrive**.
2. Choose **Yes** to sign in using your web browser and complete Microsoft login.
3. Choose your drive type (**OneDrive Personal / Business** or **SharePoint**), confirm the detected Drive ID, and CloudStream verifies login and mounts automatically.

**Optional: Custom Azure App ID *(only if you experience throttling)*:**
1. Open **[Azure App Registrations](https://portal.azure.com/#view/Microsoft_AAD_IAM/ActiveDirectoryMenuBlade/~/RegisteredApps)** and click **New registration**.
2. Enter a name (e.g., `CloudStream`).
3. Choose **Accounts in any organizational directory and personal Microsoft accounts**.
4. Under **Redirect URI**, select **Web** and enter:
   ```text
   http://localhost:53682/
   ```
   *(Click **Copy Redirect URI** inside CloudStream Step 3 to copy this cleanly.)*
5. Click **Register**, then copy **Application (client) ID**.
6. Open **Certificates & secrets → New client secret** (24 months), and copy the secret **Value** *(not the Secret ID — shown only once)*.
7. Open **API permissions → Add a permission → Microsoft Graph → Delegated permissions**, and add:
   - `Files.Read`, `Files.ReadWrite`, `Files.Read.All`, `Files.ReadWrite.All`, `offline_access`, `User.Read`, `Sites.Read.All`
8. Paste the Application ID and secret Value into CloudStream's **Optional: Use My Own Client ID / App Key** drawer and click **Sign In & Connect**.

---

### MEGA (Email + Password / 2FA)

MEGA does **not** use browser OAuth — it uses direct email and password login right inside CloudStream:

1. **Brand-new MEGA account?** First log in once at **[MEGA Web Login](https://mega.nz/login)** in a browser so MEGA initializes your account's encryption keys.
2. In **Setup & Accounts → Step 3**, click **MEGA**.
3. Enter:
   - **MEGA Email \*** (your exact MEGA account email)
   - **MEGA Password \*** (click **Show passwords** if you want to verify typing)
   - **2FA Code (optional)** — enter only if two-factor authentication is enabled on your MEGA account
4. Click **Connect MEGA**. CloudStream obscures your password inside `rclone.conf`, tests login immediately, and only mounts your drive once verified.
5. Need to change your password or 2FA later? Click **`Update Login`** on the MEGA card in Step 2!

> **Troubleshooting MEGA:**
> - If login fails with `Object not found`, double-check that you can log in at [mega.nz/login](https://mega.nz/login).
> - Some older accounts with unusual special characters in passwords have reported issues in `rclone`'s MEGA library; if verified credentials fail, testing with an alphanumeric password resolves it.

---

### Dropbox, Box & pCloud

All three work immediately with **1-click browser sign-in** — leave Client ID & Secret blank and click **Sign In & Connect**.

**Optional: Custom Dropbox App Key *(for dedicated API limits)*:**
1. Open **[Dropbox App Console](https://www.dropbox.com/developers/apps)** → **Create app**.
2. Choose **Scoped access** → **Full Dropbox** → give your app a unique name → **Create app**.
3. Open the **Permissions** tab, check `account_info.read`, `files.metadata.write`, `files.content.write`, `files.content.read`, and `sharing.write`, then click **Submit**.
4. Open the **Settings** tab, add Redirect URI **`http://localhost:53682/`**, click **Add**, and paste **App key** (Client ID) and **App secret** (Client Secret) into CloudStream.

---

### Nextcloud, ownCloud & WebDAV

1. **Find your exact WebDAV URL:**
   - **Nextcloud / ownCloud:** Log into the web interface, open **Files → Settings** (bottom-left cog), and copy the **WebDAV URL**. It normally looks like:
     ```text
     https://cloud.example.com/remote.php/dav/files/USERNAME/
     ```
   - *(Synology, Fastmail, and generic WebDAV servers show their WebDAV URL in their Files/Storage settings.)*
2. **Use an App Password if 2FA or SSO is active:**
   - In Nextcloud/ownCloud, go to **Settings → Security → Devices & sessions**, create a new **App password** named `CloudStream`, and use that instead of your main account password.
3. In **Setup & Accounts → Step 3**, select **Nextcloud / WebDAV**, pick your **Server Type**, paste URL/Username/Password, and click **Connect**.

---

### Cloudflare R2, AWS S3, Backblaze B2 & MinIO

- **Cloudflare R2 (via `S3 / R2 / B2` tile):**
  1. Open **[Cloudflare Dashboard](https://dash.cloudflare.com/)** → **R2** → **Manage R2 API Tokens** → **Create API Token** (*Object Read & Write*).
  2. In CloudStream, set **S3 Provider** to `Cloudflare`, **Region** to `auto`, and **Endpoint URL** to:
     ```text
     https://<ACCOUNT_ID>.r2.cloudflarestorage.com
     ```
  3. Paste **Access Key ID** and **Secret Access Key**, then click **Connect**.
- **Amazon AWS S3:**
  1. Open **[AWS IAM](https://console.aws.amazon.com/iam/)** → **Users** → **Security credentials** → **Create access key**.
  2. Set **S3 Provider** to `AWS`, **Region** to your bucket region (e.g. `us-east-1`), leave **Endpoint URL** blank, and paste your Access Key ID & Secret Access Key.
- **Backblaze B2 (Native B2 API via `All 70+ Providers` → `b2`):**
  1. Open **[Backblaze App Keys](https://secure.backblaze.com/app_keys.htm)** → **Add a New Application Key** *(recommended over Master Key)*.
  2. Copy **`keyID`** into Account ID / App Key ID and **`applicationKey`** into Application Key immediately (shown once).

---

### Home NAS & VPS via SFTP (SSH) & SMB

- **SFTP / SSH:** Enter **SSH Host / IP** (e.g. `192.168.1.50` or `vps.example.com`), **Port** (default `22`), **SSH Username**, and either **SSH Password** *or* leave Password blank and provide **Private Key Path** (e.g. `C:\Users\you\.ssh\id_ed25519`).
- **SMB / Windows Share / NAS:** Select **`All 70+ Providers...` → `smb`**, enter **SMB Server / NAS IP**, **Username**, **Password**, **Port** (`445`), and **Domain / Workgroup** (`WORKGROUP`).

---

## Understanding the Three Folders & `rclone rcd`

CloudStream separates **on-demand browsing**, **native Windows placeholders**, and **guaranteed offline mirrors** into three clean locations so each stays fast, predictable, and gentle on your SSD:

| Location | Default Path | What It Does | Works Without Internet? | How Edits Upload |
| :--- | :--- | :--- | :---: | :--- |
| **1. WinFsp Virtual Drive** *(FUSE3 on Linux / NFS on macOS)* | `O:\` *(or `~/CloudStream`)* | Live on-demand view of your **entire cloud account** (`--network-mode` prevents Search/Defender grinding) | No *(streams on demand)* | Automatic write-back via `rclone` VFS cache (~5s after save/close) |
| **2. CFAPI Sync Root** *(Windows only, optional)* | `C:\Users\<you>\CloudStream` | Native Windows Explorer `0`-byte cloud placeholders with per-file **Pin / Unpin** | Only for **Pinned** files | Automatic single-file upload via 5-second debounced watcher |
| **3. Offline Sync Folder** | `C:\Users\<you>\CloudStream_Offline` | True local mirror of your chosen **always-offline folders** | **Yes (100% offline)** | Bidirectional `rclone bisync` on Smart Sync or Scheduled tiers |

### 1. WinFsp Virtual Drive & Cache Cap (`O:\`)

- **What it is:** A lightweight virtual drive mounted to your full cloud remote. On Windows, `--network-mode` stops Windows Search Indexer and Defender from crawling cold archives in the background.
- **VFS Cache Cap (`vfs_cache_max_size`, default `1G`):** Temporarily caches active files/chunks on your SSD while open and evicts them after **Cache Eviction Age** (`vfs_cache_max_age`, default `1h`) or when total cache hits the cap.
- **When to change it:** Keep **`512M`–`1G`** on warm laptops and everyday Office/PDF work. Raise to **`5G`–`20G`** if you edit large videos, ZIPs, CAD files, or multi-GB datasets — rule of thumb: set it slightly **larger than the biggest single file** you edit on `O:\`.
- **How to change it:** Open **Settings → General & Virtual Cloud Drive → VFS Cache Cap** and click **Save Settings** — changes **hot-reload live** without restarting.

### 2. CFAPI Sync Root (`C:\Users\<you>\CloudStream`)

- **100% optional** native Windows Cloud Files API (`CldFlt`) placeholder root with per-file **Pin** (*Always keep on this device*) / **Unpin** (*Free up space*) support and a 5-second auto-upload watcher.
- Useful if a legacy Windows program insists on a local `C:\Users\...` path instead of a drive letter (`O:\`), or when you want to pin single files without adding their whole folder to `bisync`.

### 3. Offline Sync Folder (`C:\Users\<you>\CloudStream_Offline`)

- A regular local folder holding the exact cloud folders you choose for **100% offline availability**. Secondary remotes automatically get isolated folders (`CloudStream_Offline_<remote>`) with zero collisions.

### 4. What is `rclone rcd`?

- **`rclone rcd` is NOT a folder** — it is official, unmodified `rclone`'s localhost-only Remote Control Daemon (`127.0.0.1:55721`, never exposed outside your PC).
- Shown as `● rclone rcd: Online` in the header of **Cloud Engines & Quick Access** on **Overview**.

---

## Sync Tiers Explained: Why Multiple Tiers Exist & How to Customize Schedules

Traditional sync clients scan every folder equally — grinding old archives at the same rate as the document you edited 30 seconds ago. CloudStream uses **4 adaptive tiers** so **active work syncs rapidly while quiet archives sleep**:

| Tier | Name | Default Interval | Smart Sync Automatic Window | Purpose |
| :--- | :--- | :---: | :--- | :--- |
| **Tier 0** | **Hot** | Every **5 min** | Modified within last **2 hours** | Near-real-time backup for folders you are actively editing |
| **Tier 1** | **Warm** | Every **30 min** | Modified within last **48 hours** | Frequent sync for daily/weekly projects |
| **Tier 2** | **Cool** | Every **2 hours** | Modified within last **14 days** *(default for untouched folders)* | Keeps occasional reference folders fresh gently |
| **Tier 3** | **Cold** | Every **12 hours** | Untouched for **> 14 days** | Stable archives with near-zero SSD/API wakeups |

- **Smart Sync (Default — Recommended):** Passive kernel watcher (`ReadDirectoryChangesW` / `inotify` / `FSEvents`, **0% idle CPU, 0 disk IOPS**) automatically promotes touched folders to **Tier 0 (Hot)** — even folders you just added, **no restart required**! Pin any folder to a fixed tier or switch back to `Auto (Smart Adaptive)` directly in the table.
- **Scheduled Sync:** Fixed intervals (`tier1`, `tier2`, or custom `+ Add Tier`), ignoring edit recency.
- **Cloud Folder Browser (`Browse Cloud...`):** Pick existing cloud folders straight from your remote in **Smart Sync & Folders** instead of typing case-sensitive paths by hand.
- **Cloud Change Alerts (Delta Watch — OneDrive, Google Drive & Dropbox):** Alongside the passive local watcher, CloudStream polls a single ~1 KB cursor endpoint per account every 2 minutes (**0 SSD I/O**). Cloud edits made on your phone/web trigger `bisync` within ~1–2 minutes, while unchanged folders skip launching `rclone bisync` completely (with a configurable 12-hour safety full check). Toggle it directly in **Smart Sync & Folders** or tune intervals in **Settings**.
- **Safety Guardrails:** Smart Schedule automatically clamps intervals/windows so they can never invert (`Tier 0 ≤ Tier 1 ≤ Tier 2 ≤ Tier 3`), and removing a folder uses 2-click confirmation (`Remove` / `Keep`) without touching cloud files.

---

## GUI Walkthrough (8 Tabs + Dark / Light / System Theme)

Closing the window (`×`) or clicking **Minimize to Tray** exits the UI process completely (**0.0% idle CPU / 0% GPU**). Left-click the tray icon to reopen instantly. Tabs with unsaved edits display an amber dot (`•`) in the sidebar.

Use the **Dark | Light | System** toggle at the **bottom-left of the sidebar** to switch themes instantaneously.

### 1. Overview (Dashboard)

| Dark Theme | Light Theme |
| :---: | :---: |
| ![CloudStream Dashboard Dark](screenshots/dashboard.png) | ![CloudStream Dashboard Light](screenshots/dashboard_light.png) |

- Live **SSD Thermal & Health** card (with an inline 1-click **`Enable SSD Sensor Helper`** button on Windows if not yet enabled).
- **Sync Controls** card showing live `"Syncing now: <remote>:<folder>"`, one-click **Sync All Now** / **Sync Tier 0 (Hot)**, and OneDrive-style **Pause Sync** (`2h / 8h / 24h / Indefinite`).
- **Cloud Engines & Quick Access** card with honest live mount status (`Online` / `Error` / `Standby`) — if a drive fails to mount, it shows a clickable **`Fix in Setup >`** link instead of a broken button.

### 2. Setup & Accounts (Zero-Preinstall + Multi-Cloud)

![CloudStream Setup and Cloud Accounts](screenshots/setup_accounts.png)

Complete 4-step onboarding: **1-Click Version-Checked Prerequisites**, **Connected Accounts with 3-Row Streaming & Folder Mapping** (`Choose Cloud Folders...`, plain-English `Edit` drawer, instant `Remove`), **Add a Cloud Account** (inline Direct Login forms, optional Custom OAuth Client ID, expandable Beginner Guides), and **Offline Folder Mapping Strategy**.

### 3. Temp & Throughput Graph

![CloudStream Temp and Throughput Graph](screenshots/telemetry_graph.png)

Optional in-RAM live recorder (**OFF by default**, ~34 KB RAM, 0 extra disk I/O). Plots Peak/Controller and NAND temperatures alongside Read/Write MB/s throughput, with CSV export.

### 4. Smart Sync & Folders

![CloudStream Smart Sync and Folders](screenshots/smart_sync.png)

Mode-aware **Add Remote Folder** bar (picks `Auto / Pin Tier 0..3` in Smart Sync mode or Fixed Tiers in Scheduled mode), inline **`Browse Cloud...`** folder picker, **Multi-Remote** strategy toggle (`Separate Folders per Remote` vs `Mirror Folders to All Active Remotes`), tier/remote filter chips, search, per-row `Sync` / `Open` / 2-click `×` remove, and live-clamped inline schedule editor.

### 5. Speed & Thermal Guard

![CloudStream Speed and Thermal Guard](screenshots/perf_thermal.png)

Decoupled **Performance Profile** (`Quiet 15M` / `Normal 40M` / `Full Speed`) and independent **Thermal Guard** override (`Conservative 62/68°C` / `Balanced 65/72°C` / `Relaxed 70/76°C` / `Off`, 6°C hysteresis).

### 6. Settings (GUI-First, Live Hot-Reload)

![CloudStream Settings](screenshots/settings.png)

Change startup behavior, Virtual Drive settings, **Account & Mount Names** (rename any linked account's Explorer label live), **Cloud Change Alerts (Delta Watch)** polling/safety intervals, VFS Cache Cap, Cache Eviction Age, CFAPI Sync Root, `rclone` paths, and SSD telemetry polling directly without editing TOML — **Save Settings** syncs cleanly and **hot-reloads streaming engines live** with zero restart required. Raw `cloudstream.toml` remains available as a secondary advanced button at the bottom.

### 7. Logs (Built-In Viewer)

![CloudStream Activity Logs](screenshots/logs.png)

Switch directly between **`Live Activity`**, **`Mount Logs`**, **`Bisync Log`**, and **`Engine (rcd)`** inside the app — errors highlight in coral, warnings in amber, and you can refresh, copy, or open the logs folder with one click.

### 8. About & Links

![CloudStream About and Links](screenshots/about.png)

Version, `Apache-2.0` license, **`Check for Updates`** button (compares your installed version against the latest GitHub release before offering any download), direct browser links to GitHub/Docs/Releases/Issues, and privacy-safe **Copy Diagnostics**.

---

## System Tray Quick Controls

Right-clicking the CloudStream tray icon gives instant access to controls — and **every mode, speed, and thermal change persists to `cloudstream.toml` automatically**:

- **Open CloudStream Dashboard** *(or left-click the tray icon)*
- **Sync Immediately** → adapts to active mode (`Tier 0 Hot` in Smart Sync, Fixed Tiers in Scheduled Sync) + `Sync All`
- **Pause Sync** → `2h`, `8h`, `24h`, `Indefinite`, `Resume Sync Now`
- **Sync Mode** / **Performance (When Cool)** / **Thermal Guard (Overrides Speed)**
- **Quick Open** → live CFAPI folder, live Virtual Drive letter (e.g. `WinFsp O:`), live Offline Folder, **`Restart Cloud Streaming Engines`**, `cloudstream.toml`
- **About CloudStream...**, **Project Website (GitHub)**, and **Exit CloudStream**

---

## Optional: Live SSD Temperature Helper

On Windows, raw NVMe SMART sensors (`\\.\PhysicalDrive0`) require Administrator privileges while your desktop app runs cleanly as a normal user.

The easiest way to enable live temperatures is simply clicking **`Enable Helper (1-Click)`** in **Setup & Accounts → Step 1** (or inline on **Overview** / **Temp & Throughput**) and approving the Windows UAC prompt — CloudStream registers the `CloudStream-ThermalDaemon` startup task automatically via built-in `schtasks.exe`.

*(Linux reads `/sys/class/hwmon` and `/proc/diskstats` natively without root.)*

---

## CLI Reference

```powershell
cloudstream.exe                             # Launch GUI + System Tray + engines (default)
cloudstream.exe run --minimized             # Start quietly minimized in System Tray
cloudstream.exe run --no-gui                # System Tray only (headless background mode)
cloudstream.exe ui [--tab setup]            # Open the on-demand GUI (optional --tab / --theme)
cloudstream.exe init-config                 # Generate default cloudstream.toml
cloudstream.exe status                      # Print engine, mount, startup & SSD status
cloudstream.exe temp                        # Print live SSD sensors, factory limits & guard decision
cloudstream.exe smart-status                # Print Smart Sync tier table for all offline folders
cloudstream.exe sync-now --tier all         # Trigger immediate thermal-checked bisync
cloudstream.exe pin "<path>"                # CFAPI Pin ("Always keep on this device")
cloudstream.exe unpin "<path>"              # CFAPI Unpin ("Free up space" / cloud-only)
cloudstream.exe startup enable|disable|status
cloudstream.exe install-thermal-daemon      # Register & start elevated SSD sensor task (admin)
cloudstream.exe thermal-daemon              # Elevated telemetry publisher (for SYSTEM task)
```

---

## Troubleshooting

- **Account setup failed or cancelled:** CloudStream automatically rolls back incomplete stubs from `rclone.conf` so broken accounts never get mounted. Check the inline error message and verify credentials using **Step-by-Step Guide** in Step 3.
- **Google Drive warns `"App not verified"`:** Normal when using your own personal Client ID. Click **Advanced → Go to CloudStream (unsafe)**.
- **Google Drive asks to sign in again every 7 days:** Open [Google Auth Platform → Audience](https://console.cloud.google.com/auth/overview) and click **PUBLISH APP** (Step 5 in the Google Drive guide above).
- **MEGA fails with `"Object not found"`:** Log in once at [mega.nz/login](https://mega.nz/login) in a web browser first so MEGA creates your encryption keys, then click **`Update Login`** on MEGA in Step 2.
- **Mount shows `Error` on Overview:** Click **`Fix in Setup >`** on the account card or open **Logs → Mount Logs** directly in-app to inspect the exact `rclone` error line.
- **SSD Temperature shows `Standby`:** Click **`Enable Helper (1-Click)`** in **Overview** or **Setup & Accounts → Step 1** and approve UAC. (Some VMs and USB enclosures do not expose SMART temperature sensors.)
- **Single-instance behavior:** Launching `cloudstream.exe` when already running brings the existing window to the front instead of spawning duplicate daemons.
