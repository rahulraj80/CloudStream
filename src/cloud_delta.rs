use crate::config::AppConfig;
use crate::scheduler::RuntimeState;
use crate::setup;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use reqwest::blocking::Client;
use std::collections::{HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{info, warn};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone)]
enum DeltaCursor {
    OneDrive { delta_link: String },
    GoogleDrive {
        page_token: String,
        #[allow(dead_code)]
        team_drive: String,
    },
    Dropbox { cursor: String },
    Unsupported,
}

#[derive(Debug, Default)]
struct CloudDeltaState {
    cursors: HashMap<String, DeltaCursor>,
    last_ok: HashMap<String, DateTime<Utc>>,
    dirty_folders: HashSet<String>,
    skipped_bisyncs: u64,
    cloud_triggers: u64,
}

/// Shared, RAM-only cursor tracker linking the Cloud Delta Watcher with the sync scheduler.
#[derive(Clone, Default)]
pub struct CloudDeltaTracker {
    inner: Arc<Mutex<CloudDeltaState>>,
}

impl CloudDeltaTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_remote_delta_active(&self, remote_name: &str, max_age_secs: u64) -> bool {
        let Ok(st) = self.inner.lock() else {
            return false;
        };
        let key = remote_name.to_ascii_lowercase();
        let supported = match st.cursors.get(&key) {
            Some(DeltaCursor::OneDrive { .. })
            | Some(DeltaCursor::GoogleDrive { .. })
            | Some(DeltaCursor::Dropbox { .. }) => true,
            _ => false,
        };
        if !supported {
            return false;
        }
        match st.last_ok.get(&key) {
            Some(ts) => (Utc::now() - *ts) <= ChronoDuration::seconds(max_age_secs as i64),
            None => false,
        }
    }

    pub fn take_dirty_folders(&self) -> Vec<String> {
        let Ok(mut st) = self.inner.lock() else {
            return Vec::new();
        };
        st.dirty_folders.drain().collect()
    }

    pub fn clear_dirty_folder(&self, folder: &str) {
        if let Ok(mut st) = self.inner.lock() {
            st.dirty_folders.retain(|f| !f.eq_ignore_ascii_case(folder));
        }
    }

    pub fn record_skipped_bisync(&self) -> u64 {
        if let Ok(mut st) = self.inner.lock() {
            st.skipped_bisyncs = st.skipped_bisyncs.saturating_add(1);
            st.skipped_bisyncs
        } else {
            0
        }
    }

    fn sync_into_runtime_state(&self, state: &Arc<Mutex<RuntimeState>>, max_age_secs: u64) {
        let (active, skipped, triggers) = if let Ok(st) = self.inner.lock() {
            let now = Utc::now();
            let mut active: Vec<String> = st
                .cursors
                .iter()
                .filter(|(k, c)| {
                    !matches!(c, DeltaCursor::Unsupported)
                        && st
                            .last_ok
                            .get(*k)
                            .map(|ts| (now - *ts) <= ChronoDuration::seconds(max_age_secs as i64))
                            .unwrap_or(false)
                })
                .map(|(k, _)| k.clone())
                .collect();
            active.sort();
            (active, st.skipped_bisyncs, st.cloud_triggers)
        } else {
            return;
        };
        if let Ok(mut rs) = state.lock() {
            rs.cloud_delta_active_remotes = active;
            rs.cloud_delta_skipped = skipped;
            rs.cloud_delta_triggers = triggers;
        }
    }
}

/// Normalizes a Graph/Dropbox parent path (stripping `/drive/root:`) and matches any configured
/// offline folder entry that is affected by a change at `changed_rel`.
pub fn match_onedrive_path_to_folders(changed_rel: &str, folders: &[String]) -> Vec<String> {
    let mut norm = changed_rel.trim().replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    if let Some(pos) = lower.find("/drive/root:") {
        norm = norm[pos + "/drive/root:".len()..].to_string();
    } else if lower.starts_with("drive/root:") {
        norm = norm["drive/root:".len()..].to_string();
    }
    let clean = norm.trim_matches('/').to_ascii_lowercase();
    if clean.is_empty() {
        return Vec::new();
    }

    let mut matched = Vec::new();
    for entry in folders {
        let (_, rel_raw) = AppConfig::parse_folder_entry(entry);
        let fclean = rel_raw
            .trim()
            .replace('\\', "/")
            .trim_matches('/')
            .to_ascii_lowercase();
        if fclean.is_empty() {
            continue;
        }
        if clean == fclean
            || clean.starts_with(&format!("{}/", fclean))
            || fclean.starts_with(&format!("{}/", clean))
        {
            matched.push(entry.clone());
        }
    }
    matched
}

fn mapped_folders_for_remote(cfg: &AppConfig, remote_name: &str) -> Vec<String> {
    cfg.all_offline_folders()
        .into_iter()
        .filter(|entry| {
            let targets = cfg.target_remotes_for_folder(entry);
            targets
                .iter()
                .any(|(prof, _, _)| prof.name.eq_ignore_ascii_case(remote_name))
        })
        .collect()
}

fn read_rclone_dump(bin: &str, config_path: &str) -> Option<serde_json::Value> {
    let mut cmd = Command::new(bin);
    cmd.args(["--config", config_path, "config", "dump"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

fn extract_access_token(entry: &serde_json::Value) -> Option<String> {
    let token_str = entry.get("token")?.as_str()?;
    let token_json: serde_json::Value = serde_json::from_str(token_str).ok()?;
    let tok = token_json.get("access_token")?.as_str()?.trim();
    if tok.is_empty() {
        None
    } else {
        Some(tok.to_string())
    }
}

/// Asks unmodified `rclone` to perform a tiny `about` call, forcing `rclone` to refresh an expired
/// OAuth token on disk cleanly without any custom refresh-token code in CloudStream.
fn refresh_token_via_rclone(client: &Client, cfg: &AppConfig, remote_name: &str) {
    let rcd_url = format!("http://127.0.0.1:{}/operations/about", cfg.rclone.rcd_port);
    let body = serde_json::json!({ "fs": format!("{}:", remote_name) });
    if let Ok(resp) = client.post(&rcd_url).json(&body).send() {
        if resp.status().is_success() {
            return;
        }
    }
    let mut cmd = Command::new(&cfg.rclone.binary_path);
    cmd.args([
        "about",
        &format!("{}:", remote_name),
        "--config",
        &cfg.rclone.config_path,
        "--contimeout",
        "8s",
        "--timeout",
        "10s",
        "--retries",
        "1",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let _ = cmd.status();
}

enum PollResult {
    Initialized(DeltaCursor),
    Changes {
        next_cursor: DeltaCursor,
        dirty: Vec<String>,
    },
    Unauthorized,
    Unsupported,
    Error(String),
}

fn poll_onedrive(
    client: &Client,
    token: &str,
    drive_id: &str,
    cursor_opt: Option<&DeltaCursor>,
    mapped: &[String],
) -> PollResult {
    let Some(DeltaCursor::OneDrive { delta_link }) = cursor_opt else {
        let base = if !drive_id.trim().is_empty() {
            format!(
                "https://graph.microsoft.com/v1.0/drives/{}/root/delta?token=latest",
                drive_id.trim()
            )
        } else {
            "https://graph.microsoft.com/v1.0/me/drive/root/delta?token=latest".to_string()
        };
        let resp = match client.get(&base).bearer_auth(token).send() {
            Ok(r) => r,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if resp.status().as_u16() == 401 {
            return PollResult::Unauthorized;
        }
        if !resp.status().is_success() {
            return PollResult::Error(format!("Graph delta init HTTP {}", resp.status()));
        }
        let val: serde_json::Value = match resp.json() {
            Ok(v) => v,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        return match val["@odata.deltaLink"].as_str() {
            Some(link) if !link.is_empty() => PollResult::Initialized(DeltaCursor::OneDrive {
                delta_link: link.to_string(),
            }),
            _ => PollResult::Error("Missing @odata.deltaLink in OneDrive response".into()),
        };
    };

    let mut next_url = Some(delta_link.clone());
    let mut final_delta_link = delta_link.clone();
    let mut dirty_set: HashSet<String> = HashSet::new();

    for _ in 0..8 {
        let Some(url) = next_url.take() else { break };
        let resp = match client.get(&url).bearer_auth(token).send() {
            Ok(r) => r,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if resp.status().as_u16() == 401 {
            return PollResult::Unauthorized;
        }
        if resp.status().as_u16() == 410 {
            // Cursor expired — re-initialize and flag mapped folders once
            return PollResult::Changes {
                next_cursor: DeltaCursor::Unsupported,
                dirty: mapped.to_vec(),
            };
        }
        if !resp.status().is_success() {
            return PollResult::Error(format!("Graph delta poll HTTP {}", resp.status()));
        }
        let val: serde_json::Value = match resp.json() {
            Ok(v) => v,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if let Some(items) = val["value"].as_array() {
            for item in items {
                let is_deleted = item.get("deleted").is_some();
                let parent_path = item["parentReference"]["path"].as_str().unwrap_or("");
                let name = item["name"].as_str().unwrap_or("");
                if is_deleted || parent_path.is_empty() {
                    // Deletion or root-level rename — reconcile all mapped folders for this remote
                    for m in mapped {
                        dirty_set.insert(m.clone());
                    }
                } else {
                    let full_rel = format!("{}/{}", parent_path.trim_end_matches('/'), name);
                    for m in match_onedrive_path_to_folders(&full_rel, mapped) {
                        dirty_set.insert(m);
                    }
                }
            }
        }
        if let Some(nl) = val["@odata.nextLink"].as_str() {
            next_url = Some(nl.to_string());
        } else if let Some(dl) = val["@odata.deltaLink"].as_str() {
            final_delta_link = dl.to_string();
        }
    }

    PollResult::Changes {
        next_cursor: DeltaCursor::OneDrive {
            delta_link: final_delta_link,
        },
        dirty: dirty_set.into_iter().collect(),
    }
}

fn poll_gdrive(
    client: &Client,
    token: &str,
    team_drive: &str,
    cursor_opt: Option<&DeltaCursor>,
    mapped: &[String],
) -> PollResult {
    let Some(DeltaCursor::GoogleDrive { page_token, .. }) = cursor_opt else {
        let mut url = "https://www.googleapis.com/drive/v3/changes/startPageToken".to_string();
        if !team_drive.trim().is_empty() {
            url.push_str(&format!(
                "?supportsAllDrives=true&driveId={}",
                urlencoding::encode(team_drive.trim())
            ));
        }
        let resp = match client.get(&url).bearer_auth(token).send() {
            Ok(r) => r,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if resp.status().as_u16() == 401 {
            return PollResult::Unauthorized;
        }
        if !resp.status().is_success() {
            return PollResult::Error(format!("Drive startPageToken HTTP {}", resp.status()));
        }
        let val: serde_json::Value = match resp.json() {
            Ok(v) => v,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        return match val["startPageToken"].as_str() {
            Some(tok) if !tok.is_empty() => PollResult::Initialized(DeltaCursor::GoogleDrive {
                page_token: tok.to_string(),
                team_drive: team_drive.to_string(),
            }),
            _ => PollResult::Error("Missing startPageToken".into()),
        };
    };

    let mut cur_tok = page_token.clone();
    let mut saw_change = false;
    for _ in 0..8 {
        let mut url = format!(
            "https://www.googleapis.com/drive/v3/changes?pageToken={}&fields=nextPageToken,newStartPageToken,changes(fileId,removed)&pageSize=50",
            urlencoding::encode(&cur_tok)
        );
        if !team_drive.trim().is_empty() {
            url.push_str(&format!(
                "&includeItemsFromAllDrives=true&supportsAllDrives=true&driveId={}",
                urlencoding::encode(team_drive.trim())
            ));
        }
        let resp = match client.get(&url).bearer_auth(token).send() {
            Ok(r) => r,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if resp.status().as_u16() == 401 {
            return PollResult::Unauthorized;
        }
        if !resp.status().is_success() {
            return PollResult::Error(format!("Drive changes.list HTTP {}", resp.status()));
        }
        let val: serde_json::Value = match resp.json() {
            Ok(v) => v,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if val["changes"].as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            saw_change = true;
        }
        if let Some(next_pg) = val["nextPageToken"].as_str() {
            cur_tok = next_pg.to_string();
            continue;
        }
        if let Some(new_start) = val["newStartPageToken"].as_str() {
            cur_tok = new_start.to_string();
        }
        break;
    }

    PollResult::Changes {
        next_cursor: DeltaCursor::GoogleDrive {
            page_token: cur_tok,
            team_drive: team_drive.to_string(),
        },
        dirty: if saw_change { mapped.to_vec() } else { Vec::new() },
    }
}

fn poll_dropbox(
    client: &Client,
    token: &str,
    cursor_opt: Option<&DeltaCursor>,
    mapped: &[String],
) -> PollResult {
    let Some(DeltaCursor::Dropbox { cursor }) = cursor_opt else {
        let resp = match client
            .post("https://api.dropboxapi.com/2/files/list_folder/get_latest_cursor")
            .bearer_auth(token)
            .json(&serde_json::json!({ "path": "", "recursive": true }))
            .send()
        {
            Ok(r) => r,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if resp.status().as_u16() == 401 {
            return PollResult::Unauthorized;
        }
        if !resp.status().is_success() {
            return PollResult::Error(format!("Dropbox cursor init HTTP {}", resp.status()));
        }
        let val: serde_json::Value = match resp.json() {
            Ok(v) => v,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        return match val["cursor"].as_str() {
            Some(c) if !c.is_empty() => PollResult::Initialized(DeltaCursor::Dropbox {
                cursor: c.to_string(),
            }),
            _ => PollResult::Error("Missing Dropbox cursor".into()),
        };
    };

    let mut cur = cursor.clone();
    let mut dirty_set: HashSet<String> = HashSet::new();
    for _ in 0..8 {
        let resp = match client
            .post("https://api.dropboxapi.com/2/files/list_folder/continue")
            .bearer_auth(token)
            .json(&serde_json::json!({ "cursor": cur }))
            .send()
        {
            Ok(r) => r,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if resp.status().as_u16() == 401 {
            return PollResult::Unauthorized;
        }
        if !resp.status().is_success() {
            return PollResult::Error(format!("Dropbox continue HTTP {}", resp.status()));
        }
        let val: serde_json::Value = match resp.json() {
            Ok(v) => v,
            Err(e) => return PollResult::Error(e.to_string()),
        };
        if let Some(entries) = val["entries"].as_array() {
            for ent in entries {
                if let Some(path_disp) = ent["path_display"].as_str() {
                    let hits = match_onedrive_path_to_folders(path_disp, mapped);
                    if hits.is_empty() && ent[".tag"].as_str() == Some("deleted") {
                        for m in mapped {
                            dirty_set.insert(m.clone());
                        }
                    } else {
                        for m in hits {
                            dirty_set.insert(m);
                        }
                    }
                }
            }
        }
        if let Some(nc) = val["cursor"].as_str() {
            cur = nc.to_string();
        }
        if !val["has_more"].as_bool().unwrap_or(false) {
            break;
        }
    }

    PollResult::Changes {
        next_cursor: DeltaCursor::Dropbox { cursor: cur },
        dirty: dirty_set.into_iter().collect(),
    }
}

fn poll_all_remotes_blocking(cfg: &AppConfig, tracker: &CloudDeltaTracker) {
    let client = match Client::builder()
        .timeout(Duration::from_secs(12))
        .user_agent(format!("CloudStream/{}", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(c) => c,
        Err(_) => return,
    };
    let remotes = setup::list_remotes(&cfg.rclone.binary_path, &cfg.rclone.config_path)
        .unwrap_or_default();
    let Some(mut dump) = read_rclone_dump(&cfg.rclone.binary_path, &cfg.rclone.config_path) else {
        return;
    };

    for rem in remotes {
        let mapped = mapped_folders_for_remote(cfg, &rem.name);
        if mapped.is_empty() {
            continue;
        }
        let rtype = rem.remote_type.to_ascii_lowercase();
        if !matches!(rtype.as_str(), "onedrive" | "drive" | "dropbox") {
            if let Ok(mut st) = tracker.inner.lock() {
                st.cursors
                    .insert(rem.name.to_ascii_lowercase(), DeltaCursor::Unsupported);
            }
            continue;
        }

        let key = rem.name.to_ascii_lowercase();
        let existing_cursor = tracker
            .inner
            .lock()
            .ok()
            .and_then(|st| st.cursors.get(&key).cloned())
            .filter(|c| !matches!(c, DeltaCursor::Unsupported));

        let mut attempt = 0;
        loop {
            attempt += 1;
            let Some(entry) = dump.get(&rem.name) else {
                break;
            };
            let Some(token) = extract_access_token(entry) else {
                if attempt == 1 {
                    refresh_token_via_rclone(&client, cfg, &rem.name);
                    if let Some(d2) =
                        read_rclone_dump(&cfg.rclone.binary_path, &cfg.rclone.config_path)
                    {
                        dump = d2;
                        continue;
                    }
                }
                break;
            };
            let drive_id = entry["drive_id"].as_str().unwrap_or("");
            let team_drive = entry["team_drive"].as_str().unwrap_or("");

            let res = match rtype.as_str() {
                "onedrive" => poll_onedrive(&client, &token, drive_id, existing_cursor.as_ref(), &mapped),
                "drive" => poll_gdrive(&client, &token, team_drive, existing_cursor.as_ref(), &mapped),
                "dropbox" => poll_dropbox(&client, &token, existing_cursor.as_ref(), &mapped),
                _ => PollResult::Unsupported,
            };

            match res {
                PollResult::Initialized(cur) => {
                    info!("Cloud Delta cursor initialized for '{}' ({})", rem.name, rtype);
                    if let Ok(mut st) = tracker.inner.lock() {
                        st.cursors.insert(key, cur);
                        st.last_ok.insert(rem.name.to_ascii_lowercase(), Utc::now());
                    }
                    break;
                }
                PollResult::Changes { next_cursor, dirty } => {
                    if let Ok(mut st) = tracker.inner.lock() {
                        if matches!(next_cursor, DeltaCursor::Unsupported) {
                            st.cursors.remove(&key);
                        } else {
                            st.cursors.insert(key, next_cursor);
                            st.last_ok.insert(rem.name.to_ascii_lowercase(), Utc::now());
                        }
                        if !dirty.is_empty() {
                            st.cloud_triggers = st.cloud_triggers.saturating_add(dirty.len() as u64);
                            for f in dirty {
                                st.dirty_folders.insert(f);
                            }
                        }
                    }
                    break;
                }
                PollResult::Unauthorized if attempt == 1 => {
                    refresh_token_via_rclone(&client, cfg, &rem.name);
                    if let Some(d2) =
                        read_rclone_dump(&cfg.rclone.binary_path, &cfg.rclone.config_path)
                    {
                        dump = d2;
                        continue;
                    }
                    break;
                }
                PollResult::Error(e) => {
                    warn!("Cloud Delta poll note [{}]: {}", rem.name, e);
                    break;
                }
                _ => break,
            }
        }
    }
}

/// Passive ~1 KB/account cursor-based Cloud Delta Watcher for OneDrive, Google Drive & Dropbox.
pub async fn spawn_cloud_delta_watcher(
    cfg: Arc<Mutex<AppConfig>>,
    state: Arc<Mutex<RuntimeState>>,
    tracker: CloudDeltaTracker,
    shutdown: Arc<AtomicBool>,
) {
    // Wait briefly so rclone rcd finishes starting
    tokio::time::sleep(Duration::from_secs(20)).await;

    while !shutdown.load(Ordering::Relaxed) {
        let cfg_snap = cfg.lock().unwrap().clone();
        let poll_secs = cfg_snap.smart_sync.cloud_delta_poll_secs.clamp(30, 600);
        let max_age_secs = poll_secs * 3 + 60;
        let user_paused = state
            .lock()
            .map(|mut st| st.is_user_paused())
            .unwrap_or(false);

        if cfg_snap.bisync.enabled && cfg_snap.smart_sync.cloud_delta_enabled && !user_paused {
            let tr = tracker.clone();
            let cs = cfg_snap.clone();
            let _ = tokio::task::spawn_blocking(move || {
                poll_all_remotes_blocking(&cs, &tr);
            })
            .await;
            tracker.sync_into_runtime_state(&state, max_age_secs);
        } else if let Ok(mut rs) = state.lock() {
            rs.cloud_delta_active_remotes.clear();
        }

        for _ in 0..poll_secs {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_onedrive_and_dropbox_delta_paths() {
        let folders = vec![
            "Apps/Codes".to_string(),
            "Documents/Courts/MASTER".to_string(),
            "Pictures/Zoom_Backgrounds".to_string(),
        ];

        assert_eq!(
            match_onedrive_path_to_folders("/drive/root:/Apps/Codes/main.rs", &folders),
            vec!["Apps/Codes"]
        );
        assert_eq!(
            match_onedrive_path_to_folders("/drive/root:/Documents/Courts", &folders),
            vec!["Documents/Courts/MASTER"]
        );
        assert_eq!(
            match_onedrive_path_to_folders("/Pictures/Zoom_Backgrounds", &folders),
            vec!["Pictures/Zoom_Backgrounds"]
        );
        assert!(
            match_onedrive_path_to_folders("/drive/root:/Videos/Movies/clip.mp4", &folders)
                .is_empty()
        );
    }
}
