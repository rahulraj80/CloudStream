use crate::config::{AppConfig, BisyncTier, PerformanceProfile, SyncMode, ThermalPolicy};
use crate::scheduler::{RuntimeState, SyncCommand, SyncCommandSender};
use crate::smart_sync::{FolderActivity, SmartActivityLedger};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tracing::{info, warn};

/// Returns the localhost IPC port derived cleanly from `rcd_port` (default `55722`).
pub fn ipc_port_for(cfg: &AppConfig) -> u16 {
    cfg.rclone.rcd_port.saturating_add(1)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub config: AppConfig,
    pub config_path: String,
    pub state: RuntimeState,
    pub ledger_folders: HashMap<String, FolderActivity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UiAction {
    SyncAllNow,
    SyncTier0Now,
    SyncSingleFolder(String),
    PauseHours(i64),
    PauseIndefinitely,
    Resume,
    SetSyncMode(SyncMode),
    SetPerformance(PerformanceProfile),
    SetThermalPolicy(ThermalPolicy),
    SetTelemetryRecording { enabled: bool, sample_secs: u64 },
    ClearHistory,
    ClearLogs,
    AddFolder { folder: String, tier_idx: usize },
    RemoveFolder { folder: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResponse {
    pub ok: bool,
    pub message: String,
}

/// Spawns a tiny localhost-only HTTP/JSON IPC server inside the headless daemon so the
/// on-demand `cloudstream ui` process can render live state and dispatch actions without
/// the daemon ever touching OpenGL/winit.
pub async fn spawn_ipc_server(
    port: u16,
    cfg: Arc<Mutex<AppConfig>>,
    cfg_path: PathBuf,
    state: Arc<Mutex<RuntimeState>>,
    ledger: Arc<Mutex<SmartActivityLedger>>,
    cmd_tx: SyncCommandSender,
    shutdown: Arc<AtomicBool>,
) {
    let addr = format!("127.0.0.1:{}", port);
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => {
            info!("Localhost UI IPC server listening on http://{}", addr);
            l
        }
        Err(e) => {
            warn!("Failed to bind localhost UI IPC on {}: {}", addr, e);
            return;
        }
    };

    while !shutdown.load(Ordering::Relaxed) {
        tokio::select! {
            accept_res = listener.accept() => {
                if let Ok((mut stream, _)) = accept_res {
                    let cfg = cfg.clone();
                    let cfg_path = cfg_path.clone();
                    let state = state.clone();
                    let ledger = ledger.clone();
                    let cmd_tx = cmd_tx.clone();
                    tokio::spawn(async move {
                        let _ = handle_connection(&mut stream, &cfg, &cfg_path, &state, &ledger, &cmd_tx).await;
                    });
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}

async fn handle_connection(
    stream: &mut tokio::net::TcpStream,
    cfg: &Arc<Mutex<AppConfig>>,
    cfg_path: &PathBuf,
    state: &Arc<Mutex<RuntimeState>>,
    ledger: &Arc<Mutex<SmartActivityLedger>>,
    cmd_tx: &SyncCommandSender,
) -> Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return Ok(());
        }
    }

    let (first_line, content_len) = {
        let headers_str = String::from_utf8_lossy(&buf[..header_end]);
        let fl = headers_str.lines().next().unwrap_or("").to_string();
        let cl: usize = headers_str
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0)
            .min(1024 * 1024);
        (fl, cl)
    };

    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    let body = &buf[header_end..(header_end + content_len).min(buf.len())];

    let (status_line, resp_json) = if first_line.starts_with("GET /snapshot") {
        let snap = UiSnapshot {
            config: cfg.lock().unwrap().clone(),
            config_path: cfg_path.to_string_lossy().into_owned(),
            state: state.lock().unwrap().clone(),
            ledger_folders: ledger.lock().unwrap().folders.clone(),
        };
        (
            "HTTP/1.1 200 OK",
            serde_json::to_string(&snap).unwrap_or_else(|_| "{}".into()),
        )
    } else if first_line.starts_with("POST /action") {
        match serde_json::from_slice::<UiAction>(body) {
            Ok(action) => {
                let res = apply_action(action, cfg, cfg_path, state, cmd_tx);
                (
                    "HTTP/1.1 200 OK",
                    serde_json::to_string(&res).unwrap_or_else(|_| "{}".into()),
                )
            }
            Err(e) => {
                let res = ActionResponse {
                    ok: false,
                    message: format!("Invalid action JSON: {}", e),
                };
                (
                    "HTTP/1.1 400 Bad Request",
                    serde_json::to_string(&res).unwrap_or_else(|_| "{}".into()),
                )
            }
        }
    } else {
        (
            "HTTP/1.1 404 Not Found",
            r#"{"ok":false,"message":"Not found"}"#.into(),
        )
    };

    let http_resp = format!(
        "{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status_line,
        resp_json.len(),
        resp_json
    );
    stream.write_all(http_resp.as_bytes()).await?;
    let _ = stream.shutdown().await;
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn persist_config(
    cfg: &Arc<Mutex<AppConfig>>,
    cfg_path: &PathBuf,
    state: &Arc<Mutex<RuntimeState>>,
) -> ActionResponse {
    let mut c = cfg.lock().unwrap();
    if let Ok(st) = state.lock() {
        c.smart_sync.mode = st.sync_mode;
        c.performance.profile = st.performance;
        c.thermal.policy = st.thermal_policy;
        c.thermal.enabled = st.thermal_policy != ThermalPolicy::Off;
        c.thermal.record_telemetry_history = st.record_telemetry;
        c.thermal.history_sample_secs = st.history_sample_secs;
    }
    match c.save(cfg_path) {
        Ok(()) => ActionResponse {
            ok: true,
            message: format!("Saved settings to {}", cfg_path.display()),
        },
        Err(e) => ActionResponse {
            ok: false,
            message: format!("Failed saving config: {}", e),
        },
    }
}

fn apply_action(
    action: UiAction,
    cfg: &Arc<Mutex<AppConfig>>,
    cfg_path: &PathBuf,
    state: &Arc<Mutex<RuntimeState>>,
    cmd_tx: &SyncCommandSender,
) -> ActionResponse {
    match action {
        UiAction::SyncAllNow => {
            let _ = cmd_tx.send(SyncCommand::SyncAllNow);
            ActionResponse {
                ok: true,
                message: "Triggered immediate bisync for all offline folders.".into(),
            }
        }
        UiAction::SyncTier0Now => {
            let _ = cmd_tx.send(SyncCommand::SyncTier0Now);
            ActionResponse {
                ok: true,
                message: "Triggered immediate Tier 0 (Hot) sync.".into(),
            }
        }
        UiAction::SyncSingleFolder(folder) => {
            let _ = cmd_tx.send(SyncCommand::SyncSingleFolderNow(folder.clone()));
            ActionResponse {
                ok: true,
                message: format!("Queued immediate sync for '{}'", folder),
            }
        }
        UiAction::PauseHours(h) => {
            state.lock().unwrap().pause_for_hours(h);
            ActionResponse {
                ok: true,
                message: format!("Paused sync for {} hours.", h),
            }
        }
        UiAction::PauseIndefinitely => {
            state.lock().unwrap().pause_indefinitely();
            ActionResponse {
                ok: true,
                message: "Paused sync indefinitely.".into(),
            }
        }
        UiAction::Resume => {
            state.lock().unwrap().resume();
            ActionResponse {
                ok: true,
                message: "Resumed sync.".into(),
            }
        }
        UiAction::SetSyncMode(mode) => {
            state.lock().unwrap().sync_mode = mode;
            persist_config(cfg, cfg_path, state)
        }
        UiAction::SetPerformance(perf) => {
            state.lock().unwrap().performance = perf;
            persist_config(cfg, cfg_path, state)
        }
        UiAction::SetThermalPolicy(pol) => {
            state.lock().unwrap().thermal_policy = pol;
            persist_config(cfg, cfg_path, state)
        }
        UiAction::SetTelemetryRecording {
            enabled,
            sample_secs,
        } => {
            {
                let mut st = state.lock().unwrap();
                st.record_telemetry = enabled;
                st.history_sample_secs = sample_secs.max(2);
                st.push_log(format!(
                    "Live telemetry history recording set to {} ({}s).",
                    enabled,
                    sample_secs.max(2)
                ));
            }
            persist_config(cfg, cfg_path, state)
        }
        UiAction::ClearHistory => {
            state.lock().unwrap().history.clear();
            ActionResponse {
                ok: true,
                message: "Cleared telemetry history buffer.".into(),
            }
        }
        UiAction::ClearLogs => {
            state.lock().unwrap().logs.clear();
            ActionResponse {
                ok: true,
                message: "Cleared activity log.".into(),
            }
        }
        UiAction::AddFolder { folder, tier_idx } => {
            let clean = folder.trim().replace('\\', "/").trim_matches('/').to_string();
            if !clean.is_empty() {
                let mut c = cfg.lock().unwrap();
                while c.bisync.tiers.len() <= tier_idx {
                    let next_num = c.bisync.tiers.len() + 1;
                    c.bisync.tiers.push(BisyncTier {
                        name: format!("tier{}", next_num),
                        interval_minutes: 60,
                        folders: Vec::new(),
                    });
                }
                if !c.bisync.tiers[tier_idx]
                    .folders
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(&clean))
                {
                    c.bisync.tiers[tier_idx].folders.push(clean);
                }
            }
            persist_config(cfg, cfg_path, state)
        }
        UiAction::RemoveFolder { folder } => {
            {
                let mut c = cfg.lock().unwrap();
                for t in &mut c.bisync.tiers {
                    t.folders.retain(|f| !f.eq_ignore_ascii_case(&folder));
                }
            }
            persist_config(cfg, cfg_path, state)
        }
    }
}

/// Lightweight synchronous localhost IPC client used by the short-lived `cloudstream ui` window.
#[derive(Clone)]
pub struct IpcClient {
    addr: SocketAddr,
}

impl IpcClient {
    pub fn new(port: u16) -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
        }
    }

    pub fn fetch_snapshot(&self) -> Result<UiSnapshot> {
        let body = self.request("GET /snapshot HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")?;
        let snap: UiSnapshot = serde_json::from_slice(&body)?;
        Ok(snap)
    }

    pub fn send_action(&self, action: &UiAction) -> Result<ActionResponse> {
        let payload = serde_json::to_string(action)?;
        let req = format!(
            "POST /action HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let body = self.request(&req)?;
        let resp: ActionResponse = serde_json::from_slice(&body)?;
        Ok(resp)
    }

    fn request(&self, raw_http: &str) -> Result<Vec<u8>> {
        let mut stream = TcpStream::connect_timeout(&self.addr, Duration::from_millis(600))?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        stream.write_all(raw_http.as_bytes())?;
        let mut raw = Vec::with_capacity(4096);
        stream.read_to_end(&mut raw)?;
        let pos = find_subslice(&raw, b"\r\n\r\n")
            .ok_or_else(|| anyhow!("Malformed IPC response from daemon"))?;
        Ok(raw[pos + 4..].to_vec())
    }
}
