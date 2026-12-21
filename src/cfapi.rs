#[cfg(windows)]
mod imp {
use crate::config::CfApiConfig;
use crate::rclone_backend::{RcloneBackend, RcloneListItem};
use anyhow::{anyhow, Context, Result};
use chrono::DateTime;
use serde::Deserialize;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use tracing::{error, info, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, NTSTATUS};
use windows::Win32::Storage::CloudFilters::{
    CfCloseHandle, CfConnectSyncRoot, CfCreatePlaceholders, CfDehydratePlaceholder,
    CfDisconnectSyncRoot, CfExecute, CfHydratePlaceholder, CfOpenFileWithOplock,
    CfRegisterSyncRoot, CfSetPinState, CfUnregisterSyncRoot, CF_CALLBACK_INFO,
    CF_CALLBACK_PARAMETERS, CF_CALLBACK_REGISTRATION, CF_CALLBACK_TYPE_CANCEL_FETCH_DATA,
    CF_CALLBACK_TYPE_FETCH_DATA, CF_CALLBACK_TYPE_FETCH_PLACEHOLDERS,
    CF_CALLBACK_TYPE_NONE, CF_CALLBACK_TYPE_NOTIFY_DEHYDRATE, CF_CONNECTION_KEY,
    CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH, CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO,
    CF_CREATE_FLAG_NONE, CF_DEHYDRATE_FLAG_BACKGROUND, CF_FS_METADATA, CF_HYDRATION_POLICY,
    CF_HYDRATION_POLICY_MODIFIER_AUTO_DEHYDRATION_ALLOWED, CF_HYDRATION_POLICY_PARTIAL,
    CF_HYDRATION_POLICY_PRIMARY, CF_HYDRATE_FLAG_NONE,
    CF_INSYNC_POLICY_PRESERVE_INSYNC_FOR_SYNC_ENGINE, CF_OPEN_FILE_FLAG_WRITE_ACCESS,
    CF_OPERATION_ACK_DEHYDRATE_FLAG_NONE, CF_OPERATION_INFO, CF_OPERATION_PARAMETERS,
    CF_OPERATION_PARAMETERS_0, CF_OPERATION_PARAMETERS_0_1, CF_OPERATION_PARAMETERS_0_6,
    CF_OPERATION_PARAMETERS_0_7, CF_OPERATION_TRANSFER_DATA_FLAGS,
    CF_OPERATION_TRANSFER_PLACEHOLDERS_FLAG_DISABLE_ON_DEMAND_POPULATION,
    CF_OPERATION_TYPE_ACK_DEHYDRATE, CF_OPERATION_TYPE_TRANSFER_DATA,
    CF_OPERATION_TYPE_TRANSFER_PLACEHOLDERS, CF_PIN_STATE_PINNED, CF_PIN_STATE_UNPINNED,
    CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC, CF_PLACEHOLDER_CREATE_INFO, CF_POPULATION_POLICY,
    CF_POPULATION_POLICY_FULL, CF_POPULATION_POLICY_MODIFIER_NONE, CF_POPULATION_POLICY_PRIMARY,
    CF_REGISTER_FLAG_NONE, CF_REGISTER_FLAG_UPDATE, CF_SET_PIN_FLAG_NONE,
    CF_SET_PIN_FLAG_RECURSE, CF_SYNC_POLICIES, CF_SYNC_REGISTRATION,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
};

const PATH_IDENTITY_PREFIX: &str = "p:";

#[derive(Debug, Deserialize)]
struct ListResp {
    list: Vec<RcloneListItem>,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rfc3339_to_filetime(s: &str) -> i64 {
    const WINDOWS_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        let secs = dt.timestamp() + WINDOWS_EPOCH_OFFSET_SECS;
        secs * 10_000_000 + (dt.timestamp_subsec_nanos() as i64 / 100)
    } else {
        0
    }
}

/// Decodes a placeholder's FileIdentity blob into its remote subpath (empty string for root).
fn decode_identity(raw: &[u8], root_subpath: &str) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        if let Some(rest) = s.strip_prefix(PATH_IDENTITY_PREFIX) {
            return rest.trim_start_matches('/').to_string();
        }
    }
    root_subpath.trim_start_matches('/').to_string()
}

/// Registers a local NTFS folder as a native Windows Cloud Files API (CldFlt) Sync Root.
/// Passing `identity_suffix = None` preserves the legacy primary root identity seamlessly.
pub fn register_sync_root_for_remote(
    cfg: &CfApiConfig,
    sync_root_path: &str,
    display_name: &str,
    identity_suffix: Option<&str>,
) -> Result<()> {
    let root = Path::new(sync_root_path);
    fs::create_dir_all(root)
        .with_context(|| format!("Failed to create CFAPI sync root directory {}", root.display()))?;

    let root_w = to_wide_null(sync_root_path);
    let provider_label = match identity_suffix {
        Some(suf) => format!("{} ({})", cfg.provider_name, suf),
        None => cfg.provider_name.clone(),
    };
    let provider_w = to_wide_null(&provider_label);
    let version_w = to_wide_null(env!("CARGO_PKG_VERSION"));
    let root_identity = match identity_suffix {
        Some(suf) => format!("root:{}:{}", cfg.provider_name, suf),
        None => format!("root:{}", cfg.provider_name),
    };
    let identity_bytes = root_identity.as_bytes();

    // Unique deterministic ProviderId GUID per secondary root so Windows CldFlt accepts multiple roots cleanly
    let provider_guid = match identity_suffix {
        None => windows::core::GUID::from_u128(0xC10D_57EA_4B12_4E9A_9B01_A1B2C3D4E5F6),
        Some(suf) => {
            use sha2::{Digest, Sha256};
            let mut h = Sha256::new();
            h.update(b"CloudStream.CFAPI.ProviderId:");
            h.update(suf.as_bytes());
            let d = h.finalize();
            let mut b = [0u8; 16];
            b.copy_from_slice(&d[..16]);
            b[6] = (b[6] & 0x0f) | 0x50;
            b[8] = (b[8] & 0x3f) | 0x80;
            windows::core::GUID::from_u128(u128::from_be_bytes(b))
        }
    };

    let reg = CF_SYNC_REGISTRATION {
        StructSize: std::mem::size_of::<CF_SYNC_REGISTRATION>() as u32,
        ProviderName: PCWSTR(provider_w.as_ptr()),
        ProviderVersion: PCWSTR(version_w.as_ptr()),
        SyncRootIdentity: identity_bytes.as_ptr() as *const c_void,
        SyncRootIdentityLength: identity_bytes.len() as u32,
        FileIdentity: identity_bytes.as_ptr() as *const c_void,
        FileIdentityLength: identity_bytes.len() as u32,
        ProviderId: provider_guid,
    };

    let policies = CF_SYNC_POLICIES {
        StructSize: std::mem::size_of::<CF_SYNC_POLICIES>() as u32,
        Hydration: CF_HYDRATION_POLICY {
            Primary: CF_HYDRATION_POLICY_PRIMARY(CF_HYDRATION_POLICY_PARTIAL.0),
            Modifier: CF_HYDRATION_POLICY_MODIFIER_AUTO_DEHYDRATION_ALLOWED,
        },
        Population: CF_POPULATION_POLICY {
            Primary: CF_POPULATION_POLICY_PRIMARY(CF_POPULATION_POLICY_FULL.0),
            Modifier: CF_POPULATION_POLICY_MODIFIER_NONE,
        },
        InSync: CF_INSYNC_POLICY_PRESERVE_INSYNC_FOR_SYNC_ENGINE,
        HardLink: windows::Win32::Storage::CloudFilters::CF_HARDLINK_POLICY_NONE,
        PlaceholderManagement:
            windows::Win32::Storage::CloudFilters::CF_PLACEHOLDER_MANAGEMENT_POLICY_DEFAULT,
    };

    let reg_res = unsafe {
        CfRegisterSyncRoot(
            PCWSTR(root_w.as_ptr()),
            &reg,
            &policies,
            CF_REGISTER_FLAG_NONE,
        )
        .or_else(|_| {
            CfRegisterSyncRoot(
                PCWSTR(root_w.as_ptr()),
                &reg,
                &policies,
                CF_REGISTER_FLAG_UPDATE,
            )
        })
    };
    reg_res.map_err(|e| anyhow!("CfRegisterSyncRoot failed for {}: {}", sync_root_path, e))?;

    info!(
        "Registered Windows Cloud Files Sync Root at {} ({})",
        sync_root_path, display_name
    );
    Ok(())
}

/// Registers the primary local NTFS folder as a native Windows Cloud Files API (CldFlt) Sync Root.
pub fn register_sync_root(cfg: &CfApiConfig) -> Result<()> {
    register_sync_root_for_remote(cfg, &cfg.sync_root_path, &cfg.display_name, None)
}

/// Unregisters a Windows Cloud Files Sync Root by local folder path.
pub fn unregister_sync_root_path(sync_root_path: &str) -> Result<()> {
    if sync_root_path.trim().is_empty() {
        return Ok(());
    }
    let root_w = to_wide_null(sync_root_path);
    unsafe { CfUnregisterSyncRoot(PCWSTR(root_w.as_ptr())) }
        .map_err(|e| anyhow!("CfUnregisterSyncRoot failed: {}", e))?;
    info!("Unregistered CFAPI Sync Root at {}", sync_root_path);
    Ok(())
}

/// Unregisters the Windows Cloud Files Sync Root.
pub fn unregister_sync_root(cfg: &CfApiConfig) -> Result<()> {
    unregister_sync_root_path(&cfg.sync_root_path)
}

/// Optional explicit top-level placeholder pre-population (CLI `register-root`).
pub async fn populate_directory(
    cfg: &CfApiConfig,
    backend: &RcloneBackend,
    rel_subpath: &str,
) -> Result<usize> {
    let items = backend.list_dir(rel_subpath).await?;
    if items.is_empty() {
        return Ok(0);
    }

    let base_dir = if rel_subpath.is_empty() {
        Path::new(&cfg.sync_root_path).to_path_buf()
    } else {
        Path::new(&cfg.sync_root_path).join(rel_subpath.replace('/', "\\"))
    };
    fs::create_dir_all(&base_dir)?;

    let base_w = to_wide_null(&base_dir.to_string_lossy());
    let mut created_count = 0usize;

    for item in items {
        let name_w = to_wide_null(&item.name);
        let id_str = format!("{}{}", PATH_IDENTITY_PREFIX, item.path);
        let identity_bytes = id_str.as_bytes();
        let ft = rfc3339_to_filetime(&item.mod_time);
        let attrs = if item.is_dir {
            FILE_ATTRIBUTE_DIRECTORY.0
        } else {
            FILE_ATTRIBUTE_NORMAL.0
        };

        let mut placeholder = CF_PLACEHOLDER_CREATE_INFO {
            RelativeFileName: PCWSTR(name_w.as_ptr()),
            FsMetadata: CF_FS_METADATA {
                BasicInfo: FILE_BASIC_INFO {
                    CreationTime: ft,
                    LastAccessTime: ft,
                    LastWriteTime: ft,
                    ChangeTime: ft,
                    FileAttributes: attrs,
                },
                FileSize: if item.is_dir { 0 } else { item.size.max(0) },
            },
            FileIdentity: identity_bytes.as_ptr() as *const c_void,
            FileIdentityLength: identity_bytes.len() as u32,
            Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
            Result: windows::core::HRESULT(0),
            CreateUsn: 0,
        };

        let mut processed: u32 = 0;
        let res = unsafe {
            CfCreatePlaceholders(
                PCWSTR(base_w.as_ptr()),
                std::slice::from_mut(&mut placeholder),
                CF_CREATE_FLAG_NONE,
                Some(&mut processed as *mut u32),
            )
        };

        if res.is_ok() {
            created_count += processed as usize;
        }
    }

    info!(
        "Populated {} CFAPI cloud placeholders under '{}'",
        created_count,
        base_dir.display()
    );
    Ok(created_count)
}

/// Native Windows Cloud Files API Pin / Unpin (mirrors right-click "Always keep on this device" / "Free up space").
pub fn set_pin_state(file_path: &Path, pin: bool) -> Result<()> {
    let path_w = to_wide_null(&file_path.to_string_lossy());
    let is_dir = file_path.is_dir();

    // 1. Update CFAPI pin state first and close the attribute handle before hydrating/dehydrating.
    let handle: HANDLE = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            (FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            HANDLE::default(),
        )
    }
    .with_context(|| format!("Failed to open {} for pin state update", file_path.display()))?;

    let state = if pin {
        CF_PIN_STATE_PINNED
    } else {
        CF_PIN_STATE_UNPINNED
    };
    let pin_flags = if is_dir {
        CF_SET_PIN_FLAG_RECURSE
    } else {
        CF_SET_PIN_FLAG_NONE
    };

    let pin_res = unsafe {
        let r = CfSetPinState(handle, state, pin_flags, None);
        let _ = CloseHandle(handle);
        r
    };
    pin_res.map_err(|e| anyhow!("CfSetPinState failed for {}: {}", file_path.display(), e))?;

    // 2. For individual files, trigger hydration (pin) or background oplock-safe dehydration (unpin).
    if !is_dir {
        if pin {
            if let Ok(h) = unsafe {
                CreateFileW(
                    PCWSTR(path_w.as_ptr()),
                    (FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES).0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                    HANDLE::default(),
                )
            } {
                if let Err(e) = unsafe { CfHydratePlaceholder(h, 0, -1, CF_HYDRATE_FLAG_NONE, None) }
                {
                    warn!("CfHydratePlaceholder note for {}: {}", file_path.display(), e);
                }
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        } else {
            match unsafe {
                CfOpenFileWithOplock(PCWSTR(path_w.as_ptr()), CF_OPEN_FILE_FLAG_WRITE_ACCESS)
            } {
                Ok(h) => {
                    if let Err(e) = unsafe {
                        CfDehydratePlaceholder(h, 0, -1, CF_DEHYDRATE_FLAG_BACKGROUND, None)
                    } {
                        warn!(
                            "CfDehydratePlaceholder note for {} (pin state is already UNPINNED): {}",
                            file_path.display(),
                            e
                        );
                    }
                    unsafe {
                        CfCloseHandle(h);
                    }
                }
                Err(e) => {
                    warn!(
                        "CfOpenFileWithOplock skipped immediate dehydrate for {} (pin state is UNPINNED): {}",
                        file_path.display(),
                        e
                    );
                }
            }
        }
    }

    info!("Set CFAPI pin={} on {}", pin, file_path.display());
    Ok(())
}

/// Shared context passed into CldFlt kernel callbacks.
struct CallbackContext {
    rcd_base_url: String,
    remote_name: String,
    root_subpath: String,
    chunk_size: usize,
    rt_handle: tokio::runtime::Handle,
    http: reqwest::Client,
}

/// Live CFAPI Sync Root connection handle; disconnects cleanly on Drop.
pub struct CfApiConnection {
    key: CF_CONNECTION_KEY,
    _ctx: Box<CallbackContext>,
}

impl CfApiConnection {
    pub fn connect_for_remote(
        cfg: &CfApiConfig,
        sync_root_path: &str,
        display_name: &str,
        identity_suffix: Option<&str>,
        rcd_base_url: String,
        remote_name: String,
        rt_handle: tokio::runtime::Handle,
    ) -> Result<Self> {
        register_sync_root_for_remote(cfg, sync_root_path, display_name, identity_suffix)?;

        let ctx = Box::new(CallbackContext {
            rcd_base_url,
            remote_name,
            root_subpath: cfg.root_subpath.clone(),
            chunk_size: cfg.chunk_size_bytes.max(64 * 1024),
            rt_handle,
            http: reqwest::Client::new(),
        });
        let ctx_ptr: *const c_void = (&*ctx as *const CallbackContext) as *const c_void;

        let callbacks = [
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_FETCH_PLACEHOLDERS,
                Callback: Some(on_fetch_placeholders),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_FETCH_DATA,
                Callback: Some(on_fetch_data),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_CANCEL_FETCH_DATA,
                Callback: Some(on_cancel_fetch_data),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_NOTIFY_DEHYDRATE,
                Callback: Some(on_notify_dehydrate),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_NONE,
                Callback: None,
            },
        ];

        let root_w = to_wide_null(sync_root_path);
        let key = unsafe {
            CfConnectSyncRoot(
                PCWSTR(root_w.as_ptr()),
                callbacks.as_ptr(),
                Some(ctx_ptr),
                CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH,
            )
        }
        .map_err(|e| anyhow!("CfConnectSyncRoot failed: {}", e))?;

        info!(
            "Connected CFAPI Sync Root callbacks (FETCH_PLACEHOLDERS + FETCH_DATA) on {}",
            sync_root_path
        );
        Ok(Self { key, _ctx: ctx })
    }

    #[allow(dead_code)]
    pub fn connect(
        cfg: &CfApiConfig,
        rcd_base_url: String,
        remote_name: String,
        rt_handle: tokio::runtime::Handle,
    ) -> Result<Self> {
        Self::connect_for_remote(
            cfg,
            &cfg.sync_root_path,
            &cfg.display_name,
            None,
            rcd_base_url,
            remote_name,
            rt_handle,
        )
    }
}

impl Drop for CfApiConnection {
    fn drop(&mut self) {
        unsafe {
            let _ = CfDisconnectSyncRoot(self.key);
        }
        info!("Disconnected CFAPI Sync Root callbacks.");
    }
}

/// Kernel callback invoked by `CldFlt.sys` whenever Explorer or any app opens a folder inside the Sync Root.
/// Dynamically fetches that directory's entries from `rclone rcd` (`/operations/list`) and returns them via
/// `CfExecute(CF_OPERATION_TYPE_TRANSFER_PLACEHOLDERS)` — enabling instant lazy browsing of every nested subfolder!
unsafe extern "system" fn on_fetch_placeholders(
    callback_info: *const CF_CALLBACK_INFO,
    _callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    if callback_info.is_null() {
        return;
    }

    let info_ref = &*callback_info;
    let ctx = &*(info_ref.CallbackContext as *const CallbackContext);

    let remote_subpath = if !info_ref.FileIdentity.is_null() && info_ref.FileIdentityLength > 0 {
        let slice = std::slice::from_raw_parts(
            info_ref.FileIdentity as *const u8,
            info_ref.FileIdentityLength as usize,
        );
        decode_identity(slice, &ctx.root_subpath)
    } else {
        ctx.root_subpath.trim_start_matches('/').to_string()
    };

    info!("CFAPI FETCH_PLACEHOLDERS dir='{}'", remote_subpath);

    let url = format!("{}/operations/list", ctx.rcd_base_url);
    let fs_spec = format!("{}:", ctx.remote_name);
    let sub = remote_subpath.clone();
    let http = ctx.http.clone();

    let list_res: Result<Vec<RcloneListItem>> = ctx.rt_handle.block_on(async move {
        let resp = http
            .post(&url)
            .json(&serde_json::json!({
                "fs": fs_spec,
                "remote": sub,
            }))
            .send()
            .await?
            .error_for_status()?;
        let parsed: ListResp = resp.json().await?;
        Ok(parsed.list)
    });

    let op_info = CF_OPERATION_INFO {
        StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_TRANSFER_PLACEHOLDERS,
        ConnectionKey: info_ref.ConnectionKey,
        TransferKey: info_ref.TransferKey,
        CorrelationVector: std::ptr::null(),
        SyncStatus: std::ptr::null(),
        RequestKey: info_ref.RequestKey,
    };

    match list_res {
        Ok(items) => {
            // Keep wide strings and identity buffers alive until CfExecute finishes!
            let mut wide_names: Vec<Vec<u16>> = Vec::with_capacity(items.len());
            let mut identities: Vec<Vec<u8>> = Vec::with_capacity(items.len());
            let mut filtered: Vec<RcloneListItem> = Vec::with_capacity(items.len());

            for item in items {
                // Skip invalid Windows filename characters (e.g. '?' or ':') so one bad cloud name never fails the whole folder
                if item.name.is_empty()
                    || item
                        .name
                        .chars()
                        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
                {
                    warn!(
                        "Skipping cloud item with Windows-invalid filename: '{}'",
                        item.name
                    );
                    continue;
                }
                wide_names.push(to_wide_null(&item.name));
                identities.push(format!("{}{}", PATH_IDENTITY_PREFIX, item.path).into_bytes());
                filtered.push(item);
            }

            let mut placeholders: Vec<CF_PLACEHOLDER_CREATE_INFO> =
                Vec::with_capacity(filtered.len());
            for (i, item) in filtered.iter().enumerate() {
                let ft = rfc3339_to_filetime(&item.mod_time);
                let attrs = if item.is_dir {
                    FILE_ATTRIBUTE_DIRECTORY.0
                } else {
                    FILE_ATTRIBUTE_NORMAL.0
                };
                placeholders.push(CF_PLACEHOLDER_CREATE_INFO {
                    RelativeFileName: PCWSTR(wide_names[i].as_ptr()),
                    FsMetadata: CF_FS_METADATA {
                        BasicInfo: FILE_BASIC_INFO {
                            CreationTime: ft,
                            LastAccessTime: ft,
                            LastWriteTime: ft,
                            ChangeTime: ft,
                            FileAttributes: attrs,
                        },
                        FileSize: if item.is_dir { 0 } else { item.size.max(0) },
                    },
                    FileIdentity: identities[i].as_ptr() as *const c_void,
                    FileIdentityLength: identities[i].len() as u32,
                    Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
                    Result: windows::core::HRESULT(0),
                    CreateUsn: 0,
                });
            }

            let total = placeholders.len();
            let ptr = if placeholders.is_empty() {
                std::ptr::null_mut()
            } else {
                placeholders.as_mut_ptr()
            };

            let mut op_params = CF_OPERATION_PARAMETERS {
                ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
                Anonymous: CF_OPERATION_PARAMETERS_0 {
                    TransferPlaceholders: CF_OPERATION_PARAMETERS_0_7 {
                        Flags: CF_OPERATION_TRANSFER_PLACEHOLDERS_FLAG_DISABLE_ON_DEMAND_POPULATION,
                        CompletionStatus: NTSTATUS(0), // STATUS_SUCCESS
                        PlaceholderTotalCount: total as i64,
                        PlaceholderArray: ptr,
                        PlaceholderCount: total as u32,
                        EntriesProcessed: 0,
                    },
                },
            };

            if let Err(e) = CfExecute(&op_info, &mut op_params) {
                error!(
                    "CfExecute TRANSFER_PLACEHOLDERS failed for '{}': {}",
                    remote_subpath, e
                );
            } else {
                info!(
                    "CFAPI transferred {} placeholder(s) for '{}'",
                    total, remote_subpath
                );
            }
        }
        Err(e) => {
            error!(
                "CFAPI FETCH_PLACEHOLDERS list failed for '{}': {}",
                remote_subpath, e
            );
            let mut op_params = CF_OPERATION_PARAMETERS {
                ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
                Anonymous: CF_OPERATION_PARAMETERS_0 {
                    TransferPlaceholders: CF_OPERATION_PARAMETERS_0_7 {
                        Flags: CF_OPERATION_TRANSFER_PLACEHOLDERS_FLAG_DISABLE_ON_DEMAND_POPULATION,
                        CompletionStatus: NTSTATUS(0xC0000185u32 as i32), // STATUS_IO_DEVICE_ERROR
                        PlaceholderTotalCount: 0,
                        PlaceholderArray: std::ptr::null_mut(),
                        PlaceholderCount: 0,
                        EntriesProcessed: 0,
                    },
                },
            };
            let _ = CfExecute(&op_info, &mut op_params);
        }
    }
}

/// Kernel callback invoked by `CldFlt.sys` whenever Explorer or any app reads a cloud file placeholder.
unsafe extern "system" fn on_fetch_data(
    callback_info: *const CF_CALLBACK_INFO,
    callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    if callback_info.is_null() || callback_params.is_null() {
        return;
    }

    let info_ref = &*callback_info;
    let params_ref = &*callback_params;
    let ctx = &*(info_ref.CallbackContext as *const CallbackContext);

    let identity_slice = if !info_ref.FileIdentity.is_null() && info_ref.FileIdentityLength > 0 {
        std::slice::from_raw_parts(
            info_ref.FileIdentity as *const u8,
            info_ref.FileIdentityLength as usize,
        )
    } else {
        error!("CFAPI FETCH_DATA missing FileIdentity");
        return;
    };

    let raw_str = match std::str::from_utf8(identity_slice) {
        Ok(s) => s,
        Err(e) => {
            error!("CFAPI FileIdentity UTF-8 decode error: {}", e);
            return;
        }
    };
    let remote_rel_path = raw_str
        .strip_prefix(PATH_IDENTITY_PREFIX)
        .unwrap_or(raw_str)
        .to_string();

    let fetch = params_ref.Anonymous.FetchData;
    let req_offset = fetch.RequiredFileOffset as u64;
    let req_length = fetch.RequiredLength as u64;
    let conn_key = info_ref.ConnectionKey;
    let transfer_key = info_ref.TransferKey;

    info!(
        "CFAPI FETCH_DATA '{}' offset={} len={}",
        remote_rel_path, req_offset, req_length
    );

    let encoded_path = remote_rel_path
        .trim_start_matches('/')
        .split('/')
        .map(|seg| urlencoding::encode(seg).into_owned())
        .collect::<Vec<_>>()
        .join("/");
    let url = format!("{}/[{}:]/{}", ctx.rcd_base_url, ctx.remote_name, encoded_path);

    let mut current_offset = req_offset;
    let mut remaining = req_length;

    while remaining > 0 {
        let to_read = remaining.min(ctx.chunk_size as u64);
        let range_hdr = format!("bytes={}-{}", current_offset, current_offset + to_read - 1);
        let http = ctx.http.clone();
        let u = url.clone();

        let chunk_res: Result<Vec<u8>> = ctx.rt_handle.block_on(async move {
            let resp = http
                .get(&u)
                .header("Range", range_hdr)
                .send()
                .await?
                .error_for_status()?;
            Ok(resp.bytes().await?.to_vec())
        });

        match chunk_res {
            Ok(data) if !data.is_empty() => {
                let actual_len = data.len() as i64;
                let op_info = CF_OPERATION_INFO {
                    StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
                    Type: CF_OPERATION_TYPE_TRANSFER_DATA,
                    ConnectionKey: conn_key,
                    TransferKey: transfer_key,
                    CorrelationVector: std::ptr::null(),
                    SyncStatus: std::ptr::null(),
                    RequestKey: info_ref.RequestKey,
                };
                let mut op_params = CF_OPERATION_PARAMETERS {
                    ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
                    Anonymous: CF_OPERATION_PARAMETERS_0 {
                        TransferData: CF_OPERATION_PARAMETERS_0_6 {
                            Flags: CF_OPERATION_TRANSFER_DATA_FLAGS(0),
                            CompletionStatus: NTSTATUS(0),
                            Buffer: data.as_ptr() as *const c_void,
                            Offset: current_offset as i64,
                            Length: actual_len,
                        },
                    },
                };

                if let Err(e) = CfExecute(&op_info, &mut op_params) {
                    error!("CfExecute TRANSFER_DATA failed: {}", e);
                    return;
                }
                current_offset += actual_len as u64;
                remaining = remaining.saturating_sub(actual_len as u64);
            }
            Ok(_) => break,
            Err(e) => {
                error!("CFAPI chunk fetch failed for '{}': {}", remote_rel_path, e);
                let op_info = CF_OPERATION_INFO {
                    StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
                    Type: CF_OPERATION_TYPE_TRANSFER_DATA,
                    ConnectionKey: conn_key,
                    TransferKey: transfer_key,
                    CorrelationVector: std::ptr::null(),
                    SyncStatus: std::ptr::null(),
                    RequestKey: info_ref.RequestKey,
                };
                let mut op_params = CF_OPERATION_PARAMETERS {
                    ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
                    Anonymous: CF_OPERATION_PARAMETERS_0 {
                        TransferData: CF_OPERATION_PARAMETERS_0_6 {
                            Flags: CF_OPERATION_TRANSFER_DATA_FLAGS(0),
                            CompletionStatus: NTSTATUS(0xC0000185u32 as i32),
                            Buffer: std::ptr::null(),
                            Offset: current_offset as i64,
                            Length: 0,
                        },
                    },
                };
                let _ = CfExecute(&op_info, &mut op_params);
                return;
            }
        }
    }
}

unsafe extern "system" fn on_cancel_fetch_data(
    _callback_info: *const CF_CALLBACK_INFO,
    _callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    warn!("CFAPI FETCH_DATA cancelled by caller.");
}

/// Kernel callback invoked by `CldFlt.sys` when a hydrated placeholder is being dehydrated ("Free up space").
/// Acknowledges dehydration immediately so `cloudstream unpin` and Explorer "Free up space" never hang.
unsafe extern "system" fn on_notify_dehydrate(
    callback_info: *const CF_CALLBACK_INFO,
    _callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    if callback_info.is_null() {
        return;
    }
    let info_ref = &*callback_info;
    let op_info = CF_OPERATION_INFO {
        StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_ACK_DEHYDRATE,
        ConnectionKey: info_ref.ConnectionKey,
        TransferKey: info_ref.TransferKey,
        CorrelationVector: std::ptr::null(),
        SyncStatus: std::ptr::null(),
        RequestKey: info_ref.RequestKey,
    };
    let mut op_params = CF_OPERATION_PARAMETERS {
        ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
        Anonymous: CF_OPERATION_PARAMETERS_0 {
            AckDehydrate: CF_OPERATION_PARAMETERS_0_1 {
                Flags: CF_OPERATION_ACK_DEHYDRATE_FLAG_NONE,
                CompletionStatus: NTSTATUS(0), // STATUS_SUCCESS
                FileIdentity: std::ptr::null(),
                FileIdentityLength: 0,
            },
        },
    };
    if let Err(e) = CfExecute(&op_info, &mut op_params) {
        error!("CfExecute ACK_DEHYDRATE failed: {}", e);
    } else {
        info!("CFAPI ACK_DEHYDRATE succeeded.");
    }
}
} // mod imp

#[cfg(windows)]
pub use imp::{
    populate_directory, register_sync_root, set_pin_state, unregister_sync_root,
    unregister_sync_root_path, CfApiConnection,
};

#[cfg(not(windows))]
mod non_windows {
    use crate::config::CfApiConfig;
    use crate::rclone_backend::RcloneBackend;
    use anyhow::{anyhow, Result};
    use std::path::Path;

    pub struct CfApiConnection;

    impl CfApiConnection {
        pub fn connect_for_remote(
            _cfg: &CfApiConfig,
            _sync_root_path: &str,
            _display_name: &str,
            _identity_suffix: Option<&str>,
            _rcd_base_url: String,
            _remote_name: String,
            _rt_handle: tokio::runtime::Handle,
        ) -> Result<Self> {
            Err(anyhow!(
                "Windows Cloud Files API (CFAPI) is Windows-only; use the native FUSE/NFS mount on Linux/macOS."
            ))
        }

        #[allow(dead_code)]
        pub fn connect(
            _cfg: &CfApiConfig,
            _rcd_base_url: String,
            _remote_name: String,
            _rt_handle: tokio::runtime::Handle,
        ) -> Result<Self> {
            Err(anyhow!(
                "Windows Cloud Files API (CFAPI) is Windows-only; use the native FUSE/NFS mount on Linux/macOS."
            ))
        }
    }

    pub fn register_sync_root(_cfg: &CfApiConfig) -> Result<()> {
        Err(anyhow!("CFAPI Sync Root is Windows-only; use the FUSE/NFS mount on Linux/macOS."))
    }

    pub fn unregister_sync_root(_cfg: &CfApiConfig) -> Result<()> {
        Err(anyhow!("CFAPI Sync Root is Windows-only."))
    }

    pub fn unregister_sync_root_path(_sync_root_path: &str) -> Result<()> {
        Ok(())
    }

    pub async fn populate_directory(
        _cfg: &CfApiConfig,
        _backend: &RcloneBackend,
        _rel_subpath: &str,
    ) -> Result<usize> {
        Err(anyhow!("CFAPI Sync Root is Windows-only."))
    }

    pub fn set_pin_state(_file_path: &Path, _pin: bool) -> Result<()> {
        Err(anyhow!(
            "CFAPI Pin/Unpin is Windows-only; on Linux/macOS add folders to Smart Sync offline tiers instead."
        ))
    }
}

#[cfg(not(windows))]
pub use non_windows::{
    populate_directory, register_sync_root, set_pin_state, unregister_sync_root,
    unregister_sync_root_path, CfApiConnection,
};
