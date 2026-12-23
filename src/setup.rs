use crate::config::app_local_data_dir;
use crate::winfsp;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zip::ZipArchive;

static WIZARD_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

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
    #[serde(default)]
    pub mount_driver_version: String,
    pub thermal_helper_active: bool,
    #[serde(default)]
    pub thermal_helper_version: String,
    pub available_drive_letters: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum UpdateOutcome<T> {
    AlreadyUpToDate {
        installed_ver: String,
        #[allow(dead_code)]
        latest_ver: String,
    },
    Updated(T),
}

/// Extracts the first numeric dotted version sequence (e.g. "rclone v1.73.5" -> [1, 73, 5]).
pub fn parse_version_tuple(raw: &str) -> Vec<u64> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut has_dot = false;
            let mut end = i;
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_digit() {
                    end += 1;
                } else if b == b'.'
                    && end + 1 < bytes.len()
                    && bytes[end + 1].is_ascii_digit()
                {
                    has_dot = true;
                    end += 1;
                } else {
                    break;
                }
            }
            if has_dot {
                let slice = &raw[start..end];
                let parts: Vec<u64> = slice
                    .split('.')
                    .filter_map(|p| p.parse::<u64>().ok())
                    .collect();
                if !parts.is_empty() {
                    return parts;
                }
            }
            i = end + 1;
        } else {
            i += 1;
        }
    }
    Vec::new()
}

/// Formats a raw version string into canonical "vA.B.C" form when numeric parts are found.
pub fn normalize_version_tag(raw: &str) -> String {
    let parts = parse_version_tuple(raw);
    if parts.is_empty() {
        raw.trim().to_string()
    } else {
        let joined = parts
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(".");
        format!("v{}", joined)
    }
}

/// Compares two dotted numeric version tuples, treating missing trailing components as 0.
pub fn compare_version_tuples(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            std::cmp::Ordering::Equal => continue,
            non_eq => return non_eq,
        }
    }
    std::cmp::Ordering::Equal
}

/// Returns true only when both strings parse to numeric versions and `installed >= latest`.
pub fn is_installed_up_to_date(installed: &str, latest: &str) -> bool {
    let inst = parse_version_tuple(installed);
    let lat = parse_version_tuple(latest);
    if inst.is_empty() || lat.is_empty() {
        return false;
    }
    compare_version_tuples(&inst, &lat) != std::cmp::Ordering::Less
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
    #[serde(default)]
    pub has_auth: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Prefix")]
    pub prefix: String,
    #[serde(rename = "Description")]
    pub description: String,
    #[serde(rename = "Options", default)]
    pub options: Vec<RcloneOption>,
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
    #[serde(rename = "Advanced", default)]
    pub advanced: bool,
    #[serde(rename = "Type", default)]
    pub opt_type: String,
    #[serde(rename = "Exclusive", default)]
    pub exclusive: bool,
}

/// Describes a clean inline form field shown before launching `rclone config create` or `Update Login`.
#[derive(Debug, Clone)]
pub struct LoginFieldSpec {
    pub key: String,
    pub label: String,
    pub hint: String,
    pub required: bool,
    pub is_password: bool,
    pub default_val: String,
    pub choices: Vec<(String, String)>,
}

pub struct ProviderGuideLink {
    pub label: &'static str,
    pub url: &'static str,
}

pub struct ProviderCopySnippet {
    pub button_label: &'static str,
    pub value: &'static str,
}

pub struct ProviderGuide {
    pub summary: &'static str,
    pub steps: &'static [&'static str],
    pub links: &'static [ProviderGuideLink],
    pub snippets: &'static [ProviderCopySnippet],
    pub user_guide_anchor: &'static str,
}

pub fn provider_uses_oauth(rclone_type: &str) -> bool {
    matches!(
        rclone_type.to_ascii_lowercase().as_str(),
        "onedrive"
            | "drive"
            | "dropbox"
            | "box"
            | "pcloud"
            | "yandex"
            | "koofr"
            | "jottacloud"
            | "hidrive"
            | "mailru"
            | "putio"
            | "premiumizeme"
            | "sharefile"
            | "sugarsync"
            | "zoho"
    )
}

pub fn friendly_wizard_option_title(opt_name: &str) -> String {
    match opt_name {
        "config_is_local" => "Sign in using this computer's web browser?".into(),
        "config_token" => "Browser Authorization Token".into(),
        "config_type" => "Choose Account / Drive Type".into(),
        "config_driveid" => "Select Which Drive to Connect".into(),
        "config_driveid_ok" => "Confirm Selected Drive?".into(),
        "config_change_team_drive" => "Connect to a Google Shared Drive (Team Drive)?".into(),
        "config_site_url" => "SharePoint Site URL".into(),
        "config_fs_advanced" => "Edit Advanced Options? (Usually No)".into(),
        "config_refresh_token" => "Refresh Existing Sign-In Token?".into(),
        other => other.replace('_', " "),
    }
}

pub fn login_fields_for_provider(
    rclone_type: &str,
    catalog: &[ProviderInfo],
) -> Vec<LoginFieldSpec> {
    let t = rclone_type.to_ascii_lowercase();
    let f = |k: &str, lbl: &str, hint: &str, req: bool, pwd: bool, def: &str| LoginFieldSpec {
        key: k.into(),
        label: lbl.into(),
        hint: hint.into(),
        required: req,
        is_password: pwd,
        default_val: def.into(),
        choices: Vec::new(),
    };
    let fc = |k: &str, lbl: &str, hint: &str, req: bool, def: &str, choices: &[(&str, &str)]| LoginFieldSpec {
        key: k.into(),
        label: lbl.into(),
        hint: hint.into(),
        required: req,
        is_password: false,
        default_val: def.into(),
        choices: choices.iter().map(|(v, h)| (v.to_string(), h.to_string())).collect(),
    };

    match t.as_str() {
        "mega" => vec![
            f("user", "MEGA Email *", "you@example.com", true, false, ""),
            f("pass", "MEGA Password *", "Your MEGA account password", true, true, ""),
            f("2fa", "2FA Code (optional)", "Only if 2FA is enabled on MEGA", false, false, ""),
        ],
        "webdav" => vec![
            f(
                "url",
                "WebDAV URL *",
                "e.g. https://cloud.example.com/remote.php/dav/files/USER/",
                true,
                false,
                "",
            ),
            fc(
                "vendor",
                "Server Type",
                "Pick your server software",
                false,
                "nextcloud",
                &[
                    ("nextcloud", "Nextcloud"),
                    ("owncloud", "ownCloud"),
                    ("sharepoint", "SharePoint Online"),
                    ("sharepoint-ntlm", "SharePoint NTLM"),
                    ("rclone", "rclone serve webdav"),
                    ("other", "Other / Synology / Generic"),
                ],
            ),
            f("user", "Username", "Account username or email", false, false, ""),
            f("pass", "Password / App Password", "Use App Password if 2FA/SSO is enabled", false, true, ""),
            f("bearer_token", "Bearer Token (optional)", "Only if server uses token auth", false, true, ""),
        ],
        "sftp" => vec![
            f("host", "SSH Host / IP *", "e.g. 192.168.1.50 or myserver.com", true, false, ""),
            f("port", "Port", "22", false, false, "22"),
            f("user", "SSH Username *", "e.g. ubuntu or admin", true, false, ""),
            f("pass", "SSH Password", "Leave blank if using Private Key", false, true, ""),
            f("key_file", "Private Key Path (optional)", r"e.g. C:\Users\you\.ssh\id_ed25519", false, false, ""),
        ],
        "s3" => vec![
            fc(
                "provider",
                "S3 Provider",
                "Select your S3-compatible service",
                false,
                "Cloudflare",
                &[
                    ("Cloudflare", "Cloudflare R2"),
                    ("AWS", "Amazon AWS S3"),
                    ("Backblaze", "Backblaze B2 (S3 API)"),
                    ("Wasabi", "Wasabi"),
                    ("DigitalOcean", "DigitalOcean Spaces"),
                    ("Minio", "MinIO / Self-Hosted"),
                    ("Other", "Other S3 Compatible"),
                ],
            ),
            f("access_key_id", "Access Key ID *", "Paste your Access Key ID", true, false, ""),
            f("secret_access_key", "Secret Access Key *", "Paste your Secret Access Key", true, true, ""),
            f("region", "Region", "auto (for R2) or us-east-1", false, false, "auto"),
            f("endpoint", "Endpoint URL", "Required for R2 / MinIO / Wasabi", false, false, ""),
        ],
        "b2" => vec![
            f("account", "Account ID or App Key ID *", "From Backblaze App Keys page", true, false, ""),
            f("key", "Application Key *", "Secret key shown once on creation", true, true, ""),
        ],
        "smb" => vec![
            f("host", "SMB Server / NAS IP *", "e.g. 192.168.1.10 or mynas.local", true, false, ""),
            f("user", "Username", "NAS / Windows share user", false, false, ""),
            f("pass", "Password", "Share password", false, true, ""),
            f("port", "Port", "445", false, false, "445"),
            f("domain", "Domain / Workgroup", "WORKGROUP", false, false, "WORKGROUP"),
        ],
        "ftp" => vec![
            f("host", "FTP Host *", "e.g. ftp.example.com", true, false, ""),
            f("port", "Port", "21", false, false, "21"),
            f("user", "Username", "FTP username", false, false, ""),
            f("pass", "Password", "FTP password", false, true, ""),
            fc(
                "explicit_tls",
                "Require Explicit FTPS?",
                "Use true if server supports TLS",
                false,
                "false",
                &[("false", "No (plain/default)"), ("true", "Yes (Explicit FTPS)")],
            ),
        ],
        _ if provider_uses_oauth(&t) => Vec::new(),
        _ => {
            if let Some(info) = catalog.iter().find(|p| p.prefix.eq_ignore_ascii_case(&t)) {
                info.options
                    .iter()
                    .filter(|o| !o.advanced && !o.name.eq_ignore_ascii_case("client_id") && !o.name.eq_ignore_ascii_case("client_secret"))
                    .take(8)
                    .map(|o| {
                        let first_line = o.help.lines().next().unwrap_or("").trim();
                        let choices = o
                            .examples
                            .as_ref()
                            .map(|exs| {
                                exs.iter()
                                    .take(10)
                                    .map(|e| (e.value.clone(), e.help.clone()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        LoginFieldSpec {
                            key: o.name.clone(),
                            label: if o.required {
                                format!("{} *", o.name.replace('_', " "))
                            } else {
                                o.name.replace('_', " ")
                            },
                            hint: first_line.chars().take(70).collect(),
                            required: o.required,
                            is_password: o.is_password,
                            default_val: o.default_as_string(),
                            choices,
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
    }
}

pub fn provider_setup_guide(rclone_type: &str) -> ProviderGuide {
    match rclone_type.to_ascii_lowercase().as_str() {
        "drive" => ProviderGuide {
            summary: "Google is retiring rclone's shared Client ID in 2026–2027. Creating your own free personal Client ID takes ~3 minutes and prevents rate-limit errors.",
            steps: &[
                "1. Open Create Project (link below), name it 'CloudStream', and click Create.",
                "2. Open Enable Google Drive API (link below) — make sure your new project is selected — and click Enable.",
                "3. Open Google Auth Platform, click Get started, enter App Name 'CloudStream', your email, Audience 'External', and click Create.",
                "4. Click Data Access > Add or remove scopes > scroll to Manually add scopes, click 'Copy Google Drive Scopes' below, paste, Add to table > Update > Save.",
                "5. Click Audience > + Add users (add your Gmail). Then click Publish App so tokens do not expire every 7 days. (If greyed out, add any homepage/privacy URL under Branding first.)",
                "6. Click Create OAuth Client (link below), choose Application type 'Desktop app', click Create, and copy the Client ID and Client Secret.",
                "7. Paste them into the Optional Client ID section above and click Sign In. If Google warns 'App not verified', click Advanced > Go to CloudStream (unsafe) — this is your own private app.",
            ],
            links: &[
                ProviderGuideLink {
                    label: "1. Create Project ↗",
                    url: "https://console.cloud.google.com/projectcreate",
                },
                ProviderGuideLink {
                    label: "2. Enable Drive API ↗",
                    url: "https://console.cloud.google.com/apis/library/drive.googleapis.com",
                },
                ProviderGuideLink {
                    label: "3. Auth Platform ↗",
                    url: "https://console.cloud.google.com/auth/overview",
                },
                ProviderGuideLink {
                    label: "6. Create OAuth Client ↗",
                    url: "https://console.cloud.google.com/auth/clients/create",
                },
            ],
            snippets: &[ProviderCopySnippet {
                button_label: "Copy Google Drive Scopes",
                value: "https://www.googleapis.com/auth/docs,https://www.googleapis.com/auth/drive,https://www.googleapis.com/auth/drive.metadata.readonly",
            }],
            user_guide_anchor: "#google-drive-quick-sign-in--3-minute-personal-client-id",
        },
        "onedrive" => ProviderGuide {
            summary: "Works immediately with 1-click browser sign-in for Personal, Work / School, and SharePoint. Creating your own Azure App ID is optional (only if you see throttling).",
            steps: &[
                "1. Normally leave Client ID & Secret blank and click 'Sign In & Connect'.",
                "2. In the step prompt, choose 'Yes' to sign in using your browser, then pick Personal or Business/SharePoint drive.",
                "3. Optional Custom App ID: open Azure App Registrations > New registration, set Redirect URI type 'Web' to http://localhost:53682/ (copy button below).",
                "4. Under Certificates & secrets create a Client Secret (copy Value, not Secret ID), and under API permissions add delegated Microsoft Graph permissions: Files.ReadWrite.All, offline_access, User.Read, Sites.Read.All.",
            ],
            links: &[ProviderGuideLink {
                label: "Azure App Registrations ↗",
                url: "https://portal.azure.com/#view/Microsoft_AAD_IAM/ActiveDirectoryMenuBlade/~/RegisteredApps",
            }],
            snippets: &[ProviderCopySnippet {
                button_label: "Copy Redirect URI",
                value: "http://localhost:53682/",
            }],
            user_guide_anchor: "#microsoft-onedrive--sharepoint",
        },
        "mega" => ProviderGuide {
            summary: "Direct email & password login (no browser OAuth). CloudStream obscures your password inside rclone.conf and verifies login before mounting.",
            steps: &[
                "1. Brand-new MEGA account? Sign in at mega.nz in a browser once first so MEGA generates your encryption keys.",
                "2. Enter your exact MEGA email and password above (add 6-digit 2FA code only if 2FA is active on your account).",
                "3. Click 'Connect MEGA'. CloudStream checks login right away before creating your virtual drive.",
                "4. Tip: If rclone reports 'Object not found' on a valid login, verify the account opens cleanly at mega.nz.",
            ],
            links: &[ProviderGuideLink {
                label: "MEGA Web Login ↗",
                url: "https://mega.nz/login",
            }],
            snippets: &[],
            user_guide_anchor: "#mega-email--password--2fa",
        },
        "dropbox" => ProviderGuide {
            summary: "1-click browser sign-in works out of the box. Optional: create your own Dropbox App Key if you want dedicated API rate limits.",
            steps: &[
                "1. Normally leave App Key & Secret blank and click 'Sign In & Connect Dropbox'.",
                "2. Optional custom App Key: open Dropbox App Console > Create App > Scoped access > Full Dropbox.",
                "3. Permissions tab: enable account_info.read, files.metadata.write, files.content.write, files.content.read, sharing.write, then click Submit.",
                "4. Settings tab: add Redirect URI http://localhost:53682/ and copy App key (Client ID) + App secret.",
            ],
            links: &[ProviderGuideLink {
                label: "Dropbox App Console ↗",
                url: "https://www.dropbox.com/developers/apps",
            }],
            snippets: &[ProviderCopySnippet {
                button_label: "Copy Redirect URI",
                value: "http://localhost:53682/",
            }],
            user_guide_anchor: "#dropbox-box--pcloud",
        },
        "box" | "pcloud" => ProviderGuide {
            summary: "1-click browser sign-in works immediately with no developer keys required.",
            steps: &[
                "1. Pick a nickname and click 'Sign In & Connect' above.",
                "2. Approve access in the browser tab that opens, then return to CloudStream.",
            ],
            links: &[],
            snippets: &[],
            user_guide_anchor: "#dropbox-box--pcloud",
        },
        "webdav" => ProviderGuide {
            summary: "Connect Nextcloud, ownCloud, Synology, Fastmail, or any WebDAV server using its WebDAV URL and an App Password.",
            steps: &[
                "1. In Nextcloud/ownCloud web UI, open Files > Settings (bottom-left) and copy the WebDAV URL (usually ends with /remote.php/dav/files/USERNAME/).",
                "2. If your server uses 2FA or SSO, create an App Password under Settings > Security > Devices & sessions and paste that as Password.",
                "3. Choose your Server Type above and click Connect.",
            ],
            links: &[ProviderGuideLink {
                label: "rclone WebDAV Notes ↗",
                url: "https://rclone.org/webdav/#nextcloud",
            }],
            snippets: &[],
            user_guide_anchor: "#nextcloud-owncloud--webdav",
        },
        "s3" => ProviderGuide {
            summary: "Connect Cloudflare R2, AWS S3, Backblaze B2 (S3 API), Wasabi, DigitalOcean Spaces, or MinIO using API Access Keys.",
            steps: &[
                "1. Cloudflare R2: Open Dashboard > R2 > Manage R2 API Tokens > Create API Token (Object Read & Write). Set Region to 'auto' and Endpoint to https://<ACCOUNT_ID>.r2.cloudflarestorage.com.",
                "2. AWS S3: Open IAM > Users > Security credentials > Create access key. Leave Endpoint blank and set Region (e.g. us-east-1).",
                "3. Paste Access Key ID & Secret Access Key above and click Connect.",
            ],
            links: &[
                ProviderGuideLink {
                    label: "Cloudflare R2 ↗",
                    url: "https://dash.cloudflare.com/",
                },
                ProviderGuideLink {
                    label: "AWS IAM Keys ↗",
                    url: "https://console.aws.amazon.com/iam/",
                },
            ],
            snippets: &[ProviderCopySnippet {
                button_label: "Copy R2 Endpoint Template",
                value: "https://<ACCOUNT_ID>.r2.cloudflarestorage.com",
            }],
            user_guide_anchor: "#cloudflare-r2-aws-s3-backblaze-b2--minio",
        },
        "b2" => ProviderGuide {
            summary: "Connect Backblaze B2 using an Application Key (recommended over the Master Key).",
            steps: &[
                "1. Open Backblaze App Keys page (link below) and click 'Add a New Application Key'.",
                "2. Copy 'keyID' into Account ID / App Key ID and 'applicationKey' into Application Key immediately (shown once).",
                "3. Click Connect to verify bucket access.",
            ],
            links: &[ProviderGuideLink {
                label: "Backblaze App Keys ↗",
                url: "https://secure.backblaze.com/app_keys.htm",
            }],
            snippets: &[],
            user_guide_anchor: "#cloudflare-r2-aws-s3-backblaze-b2--minio",
        },
        "sftp" | "smb" => ProviderGuide {
            summary: "Connect a home NAS, VPS, Raspberry Pi, or LAN file share directly using host/IP and credentials.",
            steps: &[
                "1. Enter the server IP or hostname (e.g. 192.168.1.50 or nas.local) and username.",
                "2. Enter your password — or for SFTP key authentication, leave Password blank and provide your private key path.",
                "3. Click Connect. CloudStream tests folder listing before mounting the virtual drive.",
            ],
            links: &[],
            snippets: &[],
            user_guide_anchor: "#home-nas--vps-via-sftp-ssh--smb",
        },
        _ => ProviderGuide {
            summary: "Fill in the required fields above (or click Sign In if this provider uses browser OAuth). CloudStream verifies login before mounting.",
            steps: &[
                "1. Fill in any fields marked with * above.",
                "2. Click Connect. If browser sign-in is required, follow the prompts shown here.",
            ],
            links: &[ProviderGuideLink {
                label: "rclone Docs ↗",
                url: "https://rclone.org/docs/",
            }],
            snippets: &[],
            user_guide_anchor: "#step-by-step-provider-setup-guides",
        },
    }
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

/// Short human prefix for standardized `<Provider>_<account>` labels (e.g. `Google_rahulraj`).
pub fn short_provider_prefix(rclone_type: &str) -> String {
    match rclone_type.to_ascii_lowercase().as_str() {
        "drive" | "google cloud storage" | "gcs" => "Google".into(),
        "onedrive" => "OneDrive".into(),
        "dropbox" => "Dropbox".into(),
        "box" => "Box".into(),
        "pcloud" => "pCloud".into(),
        "mega" => "MEGA".into(),
        "webdav" => "WebDAV".into(),
        "s3" => "S3".into(),
        "b2" => "B2".into(),
        "sftp" => "SFTP".into(),
        "smb" => "SMB".into(),
        "azureblob" => "Azure".into(),
        other => {
            let t = other.trim();
            let mut chars = t.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Cloud".into(),
            }
        }
    }
}

/// Extracts a clean filesystem/mount-safe handle from an email or username (substring before `@`).
pub fn sanitize_handle(raw: &str) -> String {
    let local = raw.trim().split('@').next().unwrap_or("").trim();
    let mut out = String::with_capacity(local.len().min(24));
    for c in local.chars() {
        if out.len() >= 24 {
            break;
        }
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
        } else if c.is_whitespace() || c == '.' {
            if !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
        }
    }
    out.trim_matches(|c| c == '_' || c == '-').to_string()
}

/// Suggests a standardized `<Provider>_<handle>` account name (e.g. `Google_rahulraj`).
pub fn suggested_account_name(provider_type: &str, handle_opt: Option<&str>) -> String {
    let prefix = short_provider_prefix(provider_type);
    if let Some(h) = handle_opt {
        let clean = sanitize_handle(h);
        if !clean.is_empty() {
            let pref_tag = format!("{}_", prefix.to_ascii_lowercase());
            if clean.to_ascii_lowercase().starts_with(&pref_tag) {
                return clean;
            }
            return format!("{}_{}", prefix, clean);
        }
    }
    format!("{}_account", prefix)
}

/// Formats a sensible default drive/mount display label for an existing or new remote.
pub fn format_default_volume_name(
    remote_name: &str,
    provider_type: &str,
    handle_opt: Option<&str>,
) -> String {
    if let Some(h) = handle_opt {
        if !sanitize_handle(h).is_empty() {
            return suggested_account_name(provider_type, Some(h));
        }
    }
    let trimmed = remote_name.trim();
    if trimmed.contains('_') || trimmed.contains('-') {
        return trimmed.to_string();
    }
    let prefix = short_provider_prefix(provider_type);
    if trimmed.eq_ignore_ascii_case(&prefix) {
        return prefix;
    }
    suggested_account_name(provider_type, Some(trimmed))
}

/// Returns true when the rclone backend supports single-request recursive listings (`--fast-list`).
pub fn backend_supports_fast_list(rclone_type: &str) -> bool {
    matches!(
        rclone_type.to_ascii_lowercase().as_str(),
        "drive" | "s3" | "b2" | "google cloud storage" | "gcs" | "azureblob" | "pcloud"
    )
}

/// Best-effort lookup of the signed-in account handle (email prefix or username) for suggesting
/// names like `Google_rahulraj`. Never logs tokens and returns `None` quietly on any error.
pub fn detect_account_handle(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    provider_type: &str,
) -> Option<String> {
    let out = new_rclone_cmd(bin, config_path)
        .args(["config", "dump"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let dump: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let entry = dump.get(remote_name)?;
    let ptype = provider_type.to_ascii_lowercase();

    if matches!(ptype.as_str(), "mega" | "webdav" | "sftp" | "smb" | "ftp") {
        let user = entry.get("user")?.as_str()?;
        let clean = sanitize_handle(user);
        return if clean.is_empty() { None } else { Some(clean) };
    }

    let token_str = entry.get("token")?.as_str()?;
    let token_json: serde_json::Value = serde_json::from_str(token_str).ok()?;
    let access_token = token_json.get("access_token")?.as_str()?.trim();
    if access_token.is_empty() {
        return None;
    }

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(4))
        .user_agent(format!("CloudStream/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()?;

    match ptype.as_str() {
        "drive" => {
            let v: serde_json::Value = client
                .get("https://www.googleapis.com/drive/v3/about?fields=user(emailAddress,displayName)")
                .bearer_auth(access_token)
                .send()
                .ok()?
                .error_for_status()
                .ok()?
                .json()
                .ok()?;
            let raw = v["user"]["emailAddress"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| v["user"]["displayName"].as_str())?;
            let clean = sanitize_handle(raw);
            if clean.is_empty() { None } else { Some(clean) }
        }
        "onedrive" => {
            let v: serde_json::Value = client
                .get("https://graph.microsoft.com/v1.0/me?$select=userPrincipalName,mail,displayName")
                .bearer_auth(access_token)
                .send()
                .ok()?
                .error_for_status()
                .ok()?
                .json()
                .ok()?;
            let raw = v["mail"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| v["userPrincipalName"].as_str().filter(|s| !s.trim().is_empty()))
                .or_else(|| v["displayName"].as_str())?;
            let clean = sanitize_handle(raw);
            if clean.is_empty() { None } else { Some(clean) }
        }
        "dropbox" => {
            let v: serde_json::Value = client
                .post("https://api.dropboxapi.com/2/users/get_current_account")
                .bearer_auth(access_token)
                .send()
                .ok()?
                .error_for_status()
                .ok()?
                .json()
                .ok()?;
            let raw = v["email"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| v["name"]["display_name"].as_str())?;
            let clean = sanitize_handle(raw);
            if clean.is_empty() { None } else { Some(clean) }
        }
        _ => None,
    }
}

/// Returns the Win32 `GetLogicalDrives()` bitmask in nanoseconds with zero filesystem or WinFsp I/O.
#[cfg(windows)]
pub fn logical_drives_bitmask() -> u32 {
    unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() }
}

pub fn available_windows_drive_letters() -> Vec<String> {
    #[cfg(windows)]
    {
        let mask = logical_drives_bitmask();
        let mut free = Vec::new();
        for ch in b'D'..=b'Z' {
            let bit = 1u32 << (ch - b'A');
            if (mask & bit) == 0 {
                free.push(format!("{}:", ch as char));
            }
        }
        free
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Suggests a provider-aware free drive letter on Windows (e.g. `G:` for Google Drive,
/// `O:` for OneDrive, `M:` for MEGA) or a unique mount folder on Linux/macOS.
pub fn suggest_drive_letter_for_remote(
    remote_name: &str,
    provider_type: &str,
    used_targets: &[String],
) -> String {
    #[cfg(windows)]
    {
        let ptype = provider_type.to_ascii_lowercase();
        let preferred_for_provider: Option<&str> = match ptype.as_str() {
            "drive" | "google cloud storage" => Some("G:"),
            "onedrive" => Some("O:"),
            "mega" => Some("M:"),
            "pcloud" => Some("P:"),
            "webdav" => Some("N:"),
            "dropbox" => Some("D:"),
            "box" => Some("B:"),
            "s3" | "b2" | "sftp" | "smb" => Some("S:"),
            _ => None,
        };
        if let Some(pref) = preferred_for_provider {
            let free = available_windows_drive_letters();
            let taken = used_targets.iter().any(|u| u.eq_ignore_ascii_case(pref));
            if !taken && free.iter().any(|f| f.eq_ignore_ascii_case(pref)) {
                return pref.to_string();
            }
        }
        let _ = remote_name;
        suggest_next_drive_letter(used_targets)
    }
    #[cfg(not(windows))]
    {
        let _ = provider_type;
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        if used_targets.is_empty() {
            return format!("{}/CloudStream", home);
        }
        let clean = crate::config::sanitize_segment(remote_name);
        let cand = format!("{}/CloudStream_{}", home, clean);
        if !used_targets.iter().any(|u| u == &cand) {
            return cand;
        }
        suggest_next_drive_letter(used_targets)
    }
}

/// Returns a plain-English label and short hint for common raw `rclone.conf` option keys.
pub fn friendly_rclone_option_label(key: &str) -> (&'static str, &'static str) {
    match key.to_ascii_lowercase().as_str() {
        "client_id" => ("OAuth Client ID", "Your personal developer app ID (blank = rclone default)"),
        "scope" => ("Access Scope", "Permissions granted to rclone (e.g. drive)"),
        "root_folder_id" => ("Root Folder ID", "Optional cloud folder ID to treat as the drive root"),
        "team_drive" => ("Shared / Team Drive ID", "Leave blank for personal My Drive"),
        "drive_id" => ("OneDrive / SharePoint Drive ID", "Detected automatically during sign-in"),
        "drive_type" => ("Account Type", "personal, business, or documentLibrary"),
        "region" => ("Cloud Region", "Bucket or service region (e.g. auto, us-east-1)"),
        "endpoint" => ("Custom Endpoint URL", "Used by R2, MinIO, Wasabi & S3-compatible hosts"),
        "provider" => ("Storage Provider", "S3-compatible vendor name (AWS, Cloudflare, etc.)"),
        "url" => ("Server URL", "WebDAV / Nextcloud / server base URL"),
        "vendor" => ("Server Type", "nextcloud, owncloud, sharepoint, or other"),
        "user" => ("Username / Email", "Account login identifier"),
        "host" => ("Host / IP Address", "Server hostname or LAN IP"),
        "port" => ("Port", "Network port (e.g. 22 for SFTP, 445 for SMB)"),
        "domain" => ("Domain / Workgroup", "Windows / SMB workgroup name"),
        "key_file" => ("Private Key Path", "Path to SSH private key file"),
        "env_auth" => ("Use Environment Credentials", "true / false"),
        _ => ("", "Advanced rclone backend option"),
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

pub fn probe_installed_thermal_helper_version() -> Option<String> {
    #[cfg(windows)]
    {
        let helper_exe = Path::new(r"C:\Program Files\CloudStream\cloudstream.exe");
        if !helper_exe.exists() {
            return None;
        }
        let out = Command::new(helper_exe)
            .arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let txt = String::from_utf8_lossy(&out.stdout);
        let norm = normalize_version_tag(&txt);
        if norm.starts_with('v') {
            Some(norm)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn check_prerequisites(configured_rclone: &str) -> PrereqStatus {
    let (rclone_installed, rclone_path, rclone_version) = match detect_rclone_binary(configured_rclone) {
        Some((p, ver)) => (true, p.to_string_lossy().into_owned(), ver),
        None => (false, configured_rclone.to_string(), "Not installed".into()),
    };
    let mount_driver_installed = winfsp::is_winfsp_installed();
    let mount_driver_version = if mount_driver_installed {
        winfsp::detect_mount_driver_version().unwrap_or_default()
    } else {
        String::new()
    };
    let thermal_helper_active = check_thermal_helper_active();
    let thermal_helper_version = if cfg!(windows) {
        probe_installed_thermal_helper_version().unwrap_or_default()
    } else {
        String::new()
    };
    PrereqStatus {
        rclone_installed,
        rclone_path,
        rclone_version,
        mount_engine_name: winfsp::mount_engine_name().to_string(),
        mount_driver_installed,
        mount_driver_version,
        thermal_helper_active,
        thermal_helper_version,
        available_drive_letters: available_windows_drive_letters(),
    }
}

/// Zero-admin 1-click check/update/install of official unmodified `rclone`.
/// When `!force_reinstall` and `installed_version >= latest`, returns `UpdateOutcome::AlreadyUpToDate`
/// without downloading or modifying any binary or config.
pub fn check_or_update_rclone(
    installed_version: &str,
    force_reinstall: bool,
    progress: impl Fn(&str),
) -> Result<UpdateOutcome<(PathBuf, String)>> {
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

    if !force_reinstall
        && !installed_version.trim().is_empty()
        && is_installed_up_to_date(installed_version, ver_tag)
    {
        return Ok(UpdateOutcome::AlreadyUpToDate {
            installed_ver: normalize_version_tag(installed_version),
            latest_ver: normalize_version_tag(ver_tag),
        });
    }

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
    Ok(UpdateOutcome::Updated((dest, ver_line)))
}

#[allow(dead_code)]
pub fn install_rclone_portable(progress: impl Fn(&str)) -> Result<(PathBuf, String)> {
    match check_or_update_rclone("", true, progress)? {
        UpdateOutcome::Updated(v) => Ok(v),
        UpdateOutcome::AlreadyUpToDate { installed_ver, .. } => {
            Err(anyhow!("Unexpected up-to-date state for {}", installed_ver))
        }
    }
}

/// 1-click zero-preinstall driver check/update/installer:
/// - Windows: Checks GitHub Releases latest MSI version against installed `winfsp-x64.dll` version before downloading.
/// - Linux: Runs `pkexec` with distro-native package manager (`apt-get`, `dnf`, `zypper`, `pacman`, `apk`).
/// - macOS: Built-in `rclone nfsmount` works out of the box with zero installs.
pub fn check_or_update_mount_driver(
    installed_version: &str,
    force_reinstall: bool,
    progress: impl Fn(&str),
) -> Result<UpdateOutcome<String>> {
    #[cfg(windows)]
    {
        progress("Checking latest official WinFsp release...");
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .user_agent(format!("CloudStream/{}", env!("CARGO_PKG_VERSION")))
            .build()?;
        let release_json: serde_json::Value = client
            .get("https://api.github.com/repos/winfsp/winfsp/releases/latest")
            .send()?
            .error_for_status()?
            .json()?;
        let (msi_name, msi_url) = release_json["assets"]
            .as_array()
            .and_then(|assets| {
                assets.iter().find_map(|a| {
                    let name = a["name"].as_str()?;
                    if name.to_ascii_lowercase().ends_with(".msi") {
                        a["browser_download_url"]
                            .as_str()
                            .map(|url| (name.to_string(), url.to_string()))
                    } else {
                        None
                    }
                })
            })
            .ok_or_else(|| anyhow!("No WinFsp MSI found in latest GitHub release."))?;

        let raw_latest = if !parse_version_tuple(&msi_name).is_empty() {
            msi_name.as_str()
        } else {
            release_json["tag_name"].as_str().unwrap_or("")
        };
        let latest_ver = normalize_version_tag(raw_latest);
        let cur_ver = if !installed_version.trim().is_empty() {
            installed_version.trim().to_string()
        } else {
            winfsp::detect_mount_driver_version().unwrap_or_default()
        };

        if winfsp::is_winfsp_installed()
            && !force_reinstall
            && !cur_ver.is_empty()
            && is_installed_up_to_date(&cur_ver, &latest_ver)
        {
            return Ok(UpdateOutcome::AlreadyUpToDate {
                installed_ver: normalize_version_tag(&cur_ver),
                latest_ver,
            });
        }

        progress(&format!(
            "Downloading official signed WinFsp {} installer (no winget needed)...",
            latest_ver
        ));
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
            Ok(UpdateOutcome::Updated(format!(
                "WinFsp {} installed and ready!",
                latest_ver
            )))
        } else {
            Err(anyhow!(
                "WinFsp installer exited with {} and WinFsp was not detected.",
                status
            ))
        }
    }

    #[cfg(target_os = "linux")]
    {
        if winfsp::is_winfsp_installed() && !force_reinstall {
            let ver = if installed_version.trim().is_empty() {
                "installed".to_string()
            } else {
                normalize_version_tag(installed_version)
            };
            return Ok(UpdateOutcome::AlreadyUpToDate {
                installed_ver: ver,
                latest_ver: "system package".into(),
            });
        }
        progress("Installing fuse3 via system package manager (pkexec)...");
        let status = if Path::new("/usr/bin/apt-get").exists() {
            let cmd_str = if force_reinstall {
                "apt-get update && apt-get install --reinstall -y fuse3"
            } else {
                "apt-get update && apt-get install -y fuse3"
            };
            Command::new("pkexec").args(["sh", "-c", cmd_str]).status()
        } else if Path::new("/usr/bin/dnf").exists() {
            let sub = if force_reinstall { "reinstall" } else { "install" };
            Command::new("pkexec").args(["dnf", sub, "-y", "fuse3"]).status()
        } else if Path::new("/usr/bin/zypper").exists() {
            if force_reinstall {
                Command::new("pkexec")
                    .args(["zypper", "--non-interactive", "install", "--force", "fuse3"])
                    .status()
            } else {
                Command::new("pkexec")
                    .args(["zypper", "--non-interactive", "install", "fuse3"])
                    .status()
            }
        } else if Path::new("/usr/bin/pacman").exists() {
            Command::new("pkexec")
                .args(["pacman", "-S", "--noconfirm", "fuse3"])
                .status()
        } else if Path::new("/sbin/apk").exists() || Path::new("/usr/bin/apk").exists() {
            Command::new("pkexec").args(["apk", "add", "fuse3"]).status()
        } else {
            return Err(anyhow!(
                "No supported package manager detected. Please install `fuse3` manually."
            ));
        }
        .context("Failed to launch pkexec for fuse3 installation")?;

        if status.success() && winfsp::is_winfsp_installed() {
            Ok(UpdateOutcome::Updated("FUSE3 installed and ready!".into()))
        } else {
            Err(anyhow!("Package manager exited with {}", status))
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = (installed_version, force_reinstall, progress);
        Ok(UpdateOutcome::AlreadyUpToDate {
            installed_ver: "Built-in NFS".into(),
            latest_ver: "Built-in NFS".into(),
        })
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (installed_version, force_reinstall, progress);
        Err(anyhow!("Automatic mount driver install is not available on this OS."))
    }
}

#[allow(dead_code)]
pub fn install_mount_driver(progress: impl Fn(&str)) -> Result<String> {
    match check_or_update_mount_driver("", true, progress)? {
        UpdateOutcome::Updated(msg) => Ok(msg),
        UpdateOutcome::AlreadyUpToDate { installed_ver, .. } => {
            Ok(format!("Mount driver {} is already up to date.", installed_ver))
        }
    }
}

/// Checks the latest published CloudStream GitHub release against `CARGO_PKG_VERSION`.
/// Returns `(display_version_tag, release_html_url, is_up_to_date)`.
pub fn check_cloudstream_latest_release() -> Result<(String, String, bool)> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(format!("CloudStream/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let json: serde_json::Value = client
        .get("https://api.github.com/repos/rahulraj80/CloudStream/releases/latest")
        .send()?
        .error_for_status()?
        .json()?;
    let tag_name = json["tag_name"]
        .as_str()
        .ok_or_else(|| anyhow!("Missing tag_name in GitHub release response"))?;
    let html_url = json["html_url"]
        .as_str()
        .unwrap_or("https://github.com/rahulraj80/CloudStream/releases")
        .to_string();
    let up_to_date = is_installed_up_to_date(env!("CARGO_PKG_VERSION"), tag_name);
    let display_ver = if up_to_date {
        normalize_version_tag(env!("CARGO_PKG_VERSION"))
    } else {
        normalize_version_tag(tag_name)
    };
    Ok((display_ver, html_url, up_to_date))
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
#[allow(dead_code)]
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
    let mut parsed: Vec<DetectedRemote> = serde_json::from_slice(&out.stdout).unwrap_or_default();

    // Best-effort check whether each remote has credentials saved so half-created stubs never auto-mount.
    let dump_map = new_rclone_cmd(bin, config_path)
        .args(["config", "dump"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok());

    const AUTH_KEYS: &[&str] = &[
        "token",
        "pass",
        "user",
        "access_key_id",
        "secret_access_key",
        "account",
        "key",
        "host",
        "url",
        "key_file",
    ];
    for d in &mut parsed {
        let rt = d.remote_type.to_ascii_lowercase();
        if rt == "local" || rt == "alias" {
            d.has_auth = true;
            continue;
        }
        d.has_auth = match dump_map.as_ref().and_then(|v| v.get(&d.name)).and_then(|o| o.as_object()) {
            Some(obj) => AUTH_KEYS.iter().any(|k| {
                obj.get(*k)
                    .and_then(|val| val.as_str())
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
            }),
            None => true,
        };
    }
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

/// Verifies authentication & connectivity with short timeouts so failed logins are caught before mounting.
pub fn test_remote_quota(bin: &str, config_path: &str, remote_name: &str) -> Result<String> {
    let spec = format!("{}:", remote_name.trim_end_matches(':'));
    let lsf = new_rclone_cmd(bin, config_path)
        .args([
            "lsf",
            &spec,
            "--max-depth",
            "1",
            "--contimeout",
            "10s",
            "--timeout",
            "18s",
            "--retries",
            "1",
        ])
        .output()
        .context("Failed to run rclone lsf")?;
    if !lsf.status.success() {
        let stderr = String::from_utf8_lossy(&lsf.stderr);
        let reason = crate::rclone_backend::extract_last_error_line(&stderr)
            .unwrap_or_else(|| "Authentication or connection failed".into());
        return Err(anyhow!("{}", reason));
    }
    let count = String::from_utf8_lossy(&lsf.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();

    // Try quota lookup quickly; ignore if provider doesn't support `about`
    if let Ok(out) = new_rclone_cmd(bin, config_path)
        .args([
            "about",
            &spec,
            "--json",
            "--contimeout",
            "6s",
            "--timeout",
            "8s",
            "--retries",
            "1",
        ])
        .output()
    {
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
            }
        }
    }

    Ok(format!(
        "Connected · {} top-level item{}",
        count,
        if count == 1 { "" } else { "s" }
    ))
}

/// Lists subdirectories at `remote:subpath` for the GUI Cloud Folder Browser.
pub fn list_remote_dirs(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    subpath: &str,
) -> Result<Vec<String>> {
    let clean_sub = subpath.trim().replace('\\', "/").trim_matches('/').to_string();
    let spec = if clean_sub.is_empty() {
        format!("{}:", remote_name.trim_end_matches(':'))
    } else {
        format!("{}:{}", remote_name.trim_end_matches(':'), clean_sub)
    };
    let out = new_rclone_cmd(bin, config_path)
        .args([
            "lsf",
            &spec,
            "--dirs-only",
            "--contimeout",
            "10s",
            "--timeout",
            "15s",
            "--retries",
            "1",
        ])
        .output()
        .context("Failed to browse remote folders")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let reason = crate::rclone_backend::extract_last_error_line(&stderr)
            .unwrap_or_else(|| "Could not list cloud folders".into());
        return Err(anyhow!("{}", reason));
    }
    let mut dirs: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().trim_end_matches('/').to_string())
        .filter(|l| !l.is_empty())
        .collect();
    dirs.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    Ok(dirs)
}

/// Updates credentials on an existing non-OAuth remote (obscuring password fields via `--obscure`)
/// and verifies authentication immediately before returning.
pub fn update_remote_login(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    params: &BTreeMap<String, String>,
) -> Result<String> {
    let mut cmd = new_rclone_cmd(bin, config_path);
    cmd.args(["config", "update", remote_name, "--non-interactive", "--obscure"]);
    for (k, v) in params {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            cmd.arg(format!("{}={}", k.trim(), trimmed));
        }
    }
    let out = cmd.output().context("Failed to update remote login")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let reason = crate::rclone_backend::extract_last_error_line(&stderr)
            .unwrap_or_else(|| format!("exit {}", out.status));
        return Err(anyhow!("Could not update login: {}", reason));
    }
    test_remote_quota(bin, config_path, remote_name)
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

/// Returns true when `remote_name` already has a non-empty OAuth `token` saved in `rclone.conf`.
pub fn remote_has_oauth_token(bin: &str, config_path: &str, remote_name: &str) -> bool {
    let Ok(out) = new_rclone_cmd(bin, config_path)
        .args(["config", "dump"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return false;
    };
    val.get(remote_name)
        .and_then(|r| r.get("token"))
        .and_then(|t| t.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

/// Runs a cancellable `rclone` config command capturing stdout/stderr into shared temp files
/// and waiting strictly on the `rclone` process handle (`child.wait()`).
/// This prevents Windows pipe-handle inheritance deadlocks when `rclone` launches a browser
/// process for OAuth sign-in that stays open after `rclone` exits.
fn run_cancellable_rclone(
    mut cmd: Command,
    cancel_pid: &Arc<Mutex<Option<u32>>>,
) -> Result<std::process::Output> {
    let tmp_dir = app_local_data_dir().join("tmp");
    fs::create_dir_all(&tmp_dir)
        .with_context(|| format!("Failed to create wizard temp dir {}", tmp_dir.display()))?;
    let seq = WIZARD_TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let my_pid = std::process::id();
    let out_path = tmp_dir.join(format!("rclone_wiz_{}_{}.out", my_pid, seq));
    let err_path = tmp_dir.join(format!("rclone_wiz_{}_{}.err", my_pid, seq));

    let open_shared = |p: &Path| -> Result<fs::File> {
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
            opts.share_mode(0x0000_0007);
        }
        opts.open(p)
            .with_context(|| format!("Failed to open wizard capture file {}", p.display()))
    };

    let out_file = open_shared(&out_path)?;
    let err_file = open_shared(&err_path)?;

    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file));
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().context("Failed to spawn rclone config wizard")?;
    let pid = child.id();
    if let Ok(mut g) = cancel_pid.lock() {
        *g = Some(pid);
    }
    let status = child.wait();
    if let Ok(mut g) = cancel_pid.lock() {
        if *g == Some(pid) {
            *g = None;
        }
    }

    let stdout = fs::read(&out_path).unwrap_or_default();
    let stderr = fs::read(&err_path).unwrap_or_default();
    let _ = fs::remove_file(&out_path);
    let _ = fs::remove_file(&err_path);

    Ok(std::process::Output {
        status: status?,
        stdout,
        stderr,
    })
}

fn rclone_remote_clean(remote_name: &str) -> &str {
    remote_name.trim_end_matches(':')
}

/// Queries Microsoft Graph `/v1.0/me/drive` using the remote's saved access token to identify
/// the true primary OneDrive ID (avoiding phantom `b!...` containers in `/me/drives`).
/// Falls back to the remote's configured `drive_id` if the Graph call fails.
pub fn detect_onedrive_primary_drive_id(
    bin: &str,
    config_path: &str,
    remote_name: &str,
) -> Option<String> {
    let clean = rclone_remote_clean(remote_name);
    let out = new_rclone_cmd(bin, config_path)
        .args(["config", "dump"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let dump: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let entry = dump.get(clean)?;
    let fallback_id = entry
        .get("drive_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let access_token = entry
        .get("token")
        .and_then(|v| v.as_str())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .and_then(|j| {
            j.get("access_token")
                .and_then(|t| t.as_str())
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty());

    if let Some(tok) = access_token {
        if let Ok(client) = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent(format!("CloudStream/{}", env!("CARGO_PKG_VERSION")))
            .build()
        {
            if let Ok(resp) = client
                .get("https://graph.microsoft.com/v1.0/me/drive?$select=id,driveType,name")
                .bearer_auth(&tok)
                .send()
            {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<serde_json::Value>() {
                        if let Some(id) = v
                            .get("id")
                            .and_then(|x| x.as_str())
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                        {
                            return Some(id.to_string());
                        }
                    }
                }
            }
        }
    }

    fallback_id
}

/// Reorders OneDrive `config_driveid` choices so the real primary drive appears first and is
/// pre-selected, avoiding broken phantom `b!...` personal containers (`ObjectHandle is Invalid`).
pub fn enrich_onedrive_drive_choices(opt: &mut RcloneOption, primary_drive_id: Option<&str>) {
    if opt.name != "config_driveid" {
        return;
    }
    let Some(ref mut examples) = opt.examples else {
        return;
    };
    if examples.is_empty() {
        return;
    }

    let is_phantom = |v: &str| v.len() >= 2 && v.as_bytes()[0].eq_ignore_ascii_case(&b'b') && v.as_bytes()[1] == b'!';

    let best_idx = primary_drive_id
        .and_then(|pid| {
            let trimmed = pid.trim();
            if trimmed.is_empty() {
                None
            } else {
                examples.iter().position(|e| e.value.eq_ignore_ascii_case(trimmed))
            }
        })
        .or_else(|| {
            examples.iter().position(|e| {
                !is_phantom(&e.value) && e.help.to_ascii_lowercase().contains("personal")
            })
        })
        .or_else(|| examples.iter().position(|e| !is_phantom(&e.value)))
        .unwrap_or(0);

    if best_idx > 0 {
        let best = examples.remove(best_idx);
        examples.insert(0, best);
    }

    const REC_TAG: &str = " (Recommended — Primary OneDrive)";
    if !examples[0].help.contains("Recommended") {
        examples[0].help.push_str(REC_TAG);
    }
    opt.default = Some(serde_json::Value::String(examples[0].value.clone()));

    const NOTE: &str = "Note: Some personal OneDrive accounts list an internal 'b!...' container first that fails with 'ObjectHandle is Invalid'. The pre-selected primary drive is recommended.";
    if !opt.help.contains("ObjectHandle is Invalid") {
        if !opt.help.trim().is_empty() {
            opt.help.push_str("\n\n");
        }
        opt.help.push_str(NOTE);
    }
}

fn enrich_wizard_prompt(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    prompt: &mut WizardPrompt,
) {
    let needs_drive_id = prompt
        .option
        .as_ref()
        .map(|o| o.name == "config_driveid")
        .unwrap_or(false);
    if !needs_drive_id {
        return;
    }
    let primary_id = detect_onedrive_primary_drive_id(bin, config_path, remote_name);
    if let Some(ref mut opt) = prompt.option {
        enrich_onedrive_drive_choices(opt, primary_id.as_deref());
    }
}

fn finish_or_prompt_wizard(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    mut prompt: WizardPrompt,
    cancel_pid: &Arc<Mutex<Option<u32>>>,
) -> Result<WizardPrompt> {
    let clean_name = rclone_remote_clean(remote_name);
    for _ in 0..6 {
        if prompt.state.trim().is_empty()
            || prompt.option.is_some()
            || !prompt.error.trim().is_empty()
        {
            break;
        }
        let mut cmd = Command::new(bin);
        cmd.args([
            "--config",
            config_path,
            "config",
            "update",
            clean_name,
            "--continue",
            "--state",
            &prompt.state,
            "--result",
            "",
            "--non-interactive",
        ]);
        let out = run_cancellable_rclone(cmd, cancel_pid)?;
        prompt = parse_wizard_output(out)?;
    }
    enrich_wizard_prompt(bin, config_path, clean_name, &mut prompt);
    Ok(prompt)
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

/// Starts a new remote setup using rclone's official `--non-interactive` JSON state machine,
/// passing any pre-collected login/client-id parameters with `--obscure`.
pub fn wizard_start_create(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    provider_type: &str,
    params: &BTreeMap<String, String>,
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
    ]);
    let mut has_params = false;
    for (k, v) in params {
        let val = v.trim();
        if !val.is_empty() {
            cmd.arg(format!("{}={}", k.trim(), val));
            has_params = true;
        }
    }
    if has_params {
        cmd.arg("--obscure");
    }
    cmd.arg("--non-interactive");
    let out = run_cancellable_rclone(cmd, cancel_pid)?;
    let prompt = parse_wizard_output(out)?;
    finish_or_prompt_wizard(bin, config_path, remote_name, prompt, cancel_pid)
}

/// Starts browser re-authentication for an existing remote using `rclone config update --non-interactive`
/// (note: `rclone config reconnect` does not support `--non-interactive` or `--continue`).
pub fn wizard_start_reconnect(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    cancel_pid: &Arc<Mutex<Option<u32>>>,
) -> Result<WizardPrompt> {
    ensure_rclone_conf(config_path);
    let clean_name = rclone_remote_clean(remote_name);
    let mut cmd = Command::new(bin);
    cmd.args([
        "--config",
        config_path,
        "config",
        "update",
        clean_name,
        "config_refresh_token=true",
        "--non-interactive",
    ]);
    let out = run_cancellable_rclone(cmd, cancel_pid)?;
    let prompt = parse_wizard_output(out)?;
    finish_or_prompt_wizard(bin, config_path, clean_name, prompt, cancel_pid)
}

/// Advances either a `create` or `reconnect` wizard step with the user's answer.
pub fn wizard_continue(
    bin: &str,
    config_path: &str,
    remote_name: &str,
    _is_reconnect: bool,
    state_token: &str,
    result_value: &str,
    cancel_pid: &Arc<Mutex<Option<u32>>>,
) -> Result<WizardPrompt> {
    ensure_rclone_conf(config_path);
    let clean_name = rclone_remote_clean(remote_name);
    let mut cmd = Command::new(bin);
    cmd.args([
        "--config",
        config_path,
        "config",
        "update",
        clean_name,
        "--continue",
        "--state",
        state_token,
        "--result",
        result_value,
        "--non-interactive",
    ]);
    let out = run_cancellable_rclone(cmd, cancel_pid)?;
    let prompt = parse_wizard_output(out)?;
    finish_or_prompt_wizard(bin, config_path, clean_name, prompt, cancel_pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_and_comparison() {
        assert_eq!(parse_version_tuple("rclone v1.73.5"), vec![1, 73, 5]);
        assert_eq!(parse_version_tuple("winfsp-2.2.26323.msi"), vec![2, 2, 26323]);
        assert_eq!(parse_version_tuple("cloudstream 0.6.2"), vec![0, 6, 2]);
        assert_eq!(normalize_version_tag("rclone v1.73.5"), "v1.73.5");
        assert_eq!(normalize_version_tag("winfsp-2.2.26323.msi"), "v2.2.26323");

        assert!(is_installed_up_to_date("rclone v1.73.5", "rclone v1.73.5"));
        assert!(!is_installed_up_to_date("rclone v1.73.4", "rclone v1.73.5"));
        assert!(is_installed_up_to_date("v2.2.26323", "winfsp-2.2.26323.msi"));
        assert!(is_installed_up_to_date("0.6.2", "v0.6.1"));
        assert!(!is_installed_up_to_date("0.6.1", "v0.6.2"));
        assert!(!is_installed_up_to_date("Checking...", "v1.73.5"));
    }

    #[test]
    fn clean_paths_and_remove_remote_mappings() {
        let (off, cf) = crate::config::AppConfig::clean_secondary_account_paths(
            "gdrive",
            r"C:\Users\Alex\OneDrive_Offline",
            r"C:\Users\Alex\CloudStream",
        );
        assert!(off.ends_with("CloudStream_Offline_gdrive"), "got {}", off);
        assert!(!off.contains("OneDrive_Offline_gdrive"), "got {}", off);
        assert!(cf.ends_with("CloudStream - gdrive"), "got {}", cf);

        let mut cfg = crate::config::AppConfig::default_for_current_user();
        cfg.remotes = vec![
            crate::config::RemoteProfile {
                name: "onedrive".into(),
                sync_enabled: true,
                mount_enabled: true,
                mount_target: "O:".into(),
                volume_name: "OneDrive".into(),
                cfapi_enabled: true,
                cfapi_sync_root: r"C:\Users\Alex\CloudStream".into(),
                offline_root: r"C:\Users\Alex\OneDrive_Offline".into(),
            },
            crate::config::RemoteProfile {
                name: "gdrive".into(),
                sync_enabled: true,
                mount_enabled: true,
                mount_target: "G:".into(),
                volume_name: "Google Drive".into(),
                cfapi_enabled: false,
                cfapi_sync_root: cf,
                offline_root: off,
            },
        ];
        cfg.bisync.tiers[0].folders = vec!["SharedDocs".into(), "WorkDrive".into(), "SharedAll".into()];
        cfg.set_folder_remote("WorkDrive", "gdrive");
        cfg.set_folder_remote("SharedAll", "*");
        cfg.smart_sync.set_pinned_tier("WorkDrive", Some("tier0".into()));

        assert_eq!(cfg.count_offline_folders_for_remote("gdrive"), 2);
        let removed = cfg.remove_remote_and_mappings("gdrive");
        assert!(removed.is_some());
        assert_eq!(cfg.remotes.len(), 1);
        assert_eq!(cfg.bisync.tiers[0].folders, vec!["SharedDocs", "SharedAll"]);
        assert!(cfg.smart_sync.pinned_tier_key("WorkDrive").is_none());
        assert_eq!(cfg.assigned_remote_for("SharedAll"), "*");
    }

    #[test]
    fn provider_account_naming_and_fast_list() {
        assert_eq!(
            suggested_account_name("drive", Some("rahulraj@gmail.com")),
            "Google_rahulraj"
        );
        assert_eq!(
            suggested_account_name("mega", Some("alice.work@example.com")),
            "MEGA_alice_work"
        );
        assert_eq!(
            suggested_account_name("drive", Some("Google_personal")),
            "Google_personal"
        );
        assert_eq!(suggested_account_name("drive", None), "Google_account");
        assert_eq!(
            format_default_volume_name("onedrive", "onedrive", None),
            "OneDrive"
        );
        assert_eq!(
            format_default_volume_name("Google_rahulraj", "drive", None),
            "Google_rahulraj"
        );
        assert!(backend_supports_fast_list("drive"));
        assert!(backend_supports_fast_list("s3"));
        assert!(!backend_supports_fast_list("onedrive"));
        assert!(!backend_supports_fast_list("sftp"));
    }

    #[test]
    fn enrich_onedrive_drive_choices_prefers_graph_primary_over_phantom_b_container() {
        let mut opt = RcloneOption {
            name: "config_driveid".into(),
            help: "Select drive you want to use".into(),
            default: Some(serde_json::Value::String("".into())),
            examples: Some(vec![
                RcloneOptionExample {
                    value: "b!eRlgVFRodUiZXPi3Yp0QfobK".into(),
                    help: "C022FB8E-9907-45F9-BF47-A403283F090E (personal)".into(),
                },
                RcloneOptionExample {
                    value: "2DFB44298D75330E".into(),
                    help: "OneDrive (personal)".into(),
                },
            ]),
            required: false,
            is_password: false,
            advanced: false,
            opt_type: "string".into(),
            exclusive: true,
        };
        enrich_onedrive_drive_choices(&mut opt, Some("2dfb44298d75330e"));
        assert_eq!(opt.default_as_string(), "2DFB44298D75330E");
        let exs = opt.examples.as_ref().unwrap();
        assert_eq!(exs[0].value, "2DFB44298D75330E");
        assert!(exs[0].help.contains("Recommended"));
        assert!(opt.help.contains("ObjectHandle is Invalid"));
    }

    #[test]
    fn enrich_onedrive_drive_choices_falls_back_to_non_b_personal_drive() {
        let mut opt = RcloneOption {
            name: "config_driveid".into(),
            help: "Select drive you want to use".into(),
            default: None,
            examples: Some(vec![
                RcloneOptionExample {
                    value: "b!phantomContainer".into(),
                    help: "Internal (personal)".into(),
                },
                RcloneOptionExample {
                    value: "99AABBCCDDEE".into(),
                    help: "SharePoint (documentLibrary)".into(),
                },
                RcloneOptionExample {
                    value: "2DFB44298D75330E".into(),
                    help: "OneDrive (personal)".into(),
                },
            ]),
            required: false,
            is_password: false,
            advanced: false,
            opt_type: "string".into(),
            exclusive: true,
        };
        enrich_onedrive_drive_choices(&mut opt, None);
        assert_eq!(opt.default_as_string(), "2DFB44298D75330E");
        assert_eq!(opt.examples.as_ref().unwrap()[0].value, "2DFB44298D75330E");
    }
}
