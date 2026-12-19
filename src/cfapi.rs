use crate::config::CfApiConfig;
use crate::rclone_backend::RcloneBackend;
use anyhow::{anyhow, Context, Result};
use chrono::DateTime;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use tracing::{error, info, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, NTSTATUS};
use windows::Win32::Storage::CloudFilters::{
    CfConnectSyncRoot, CfCreatePlaceholders, CfDehydratePlaceholder, CfDisconnectSyncRoot,
    CfExecute, CfHydratePlaceholder, CfRegisterSyncRoot, CfSetPinState, CfUnregisterSyncRoot,
    CF_CALLBACK_INFO, CF_CALLBACK_PARAMETERS, CF_CALLBACK_REGISTRATION,
    CF_CALLBACK_TYPE_CANCEL_FETCH_DATA, CF_CALLBACK_TYPE_FETCH_DATA, CF_CALLBACK_TYPE_NONE,
    CF_CONNECTION_KEY, CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH,
    CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO, CF_CREATE_FLAG_NONE, CF_DEHYDRATE_FLAG_NONE,
    CF_FS_METADATA, CF_HYDRATION_POLICY, CF_HYDRATION_POLICY_MODIFIER_NONE,
    CF_HYDRATION_POLICY_PARTIAL, CF_HYDRATION_POLICY_PRIMARY, CF_HYDRATE_FLAG_NONE,
    CF_INSYNC_POLICY_PRESERVE_INSYNC_FOR_SYNC_ENGINE, CF_OPERATION_INFO, CF_OPERATION_PARAMETERS,
    CF_OPERATION_PARAMETERS_0, CF_OPERATION_PARAMETERS_0_6, CF_OPERATION_TRANSFER_DATA_FLAGS,
    CF_OPERATION_TYPE_TRANSFER_DATA, CF_PIN_STATE_PINNED,
    CF_PIN_STATE_UNPINNED, CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
    CF_PLACEHOLDER_CREATE_INFO, CF_POPULATION_POLICY, CF_POPULATION_POLICY_FULL,
    CF_POPULATION_POLICY_MODIFIER_NONE, CF_POPULATION_POLICY_PRIMARY,
    CF_REGISTER_FLAG_NONE, CF_REGISTER_FLAG_UPDATE, CF_SET_PIN_FLAG_NONE, CF_SYNC_POLICIES,
    CF_SYNC_REGISTRATION,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
};

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Converts an RFC3339 timestamp string from rclone into Windows FILETIME (100ns ticks since 1601-01-01).
fn rfc3339_to_filetime(s: &str) -> i64 {
    const WINDOWS_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        let secs = dt.timestamp() + WINDOWS_EPOCH_OFFSET_SECS;
        secs * 10_000_000 + (dt.timestamp_subsec_nanos() as i64 / 100)
    } else {
        0
    }
}

/// Registers the local NTFS folder as a native Windows Cloud Files API (CldFlt) Sync Root.
pub fn register_sync_root(cfg: &CfApiConfig) -> Result<()> {
    let root = Path::new(&cfg.sync_root_path);
    fs::create_dir_all(root)
        .with_context(|| format!("Failed to create CFAPI sync root directory {}", root.display()))?;

    let root_w = to_wide_null(&cfg.sync_root_path);
    let provider_w = to_wide_null(&cfg.provider_name);
    let version_w = to_wide_null(env!("CARGO_PKG_VERSION"));
    let identity_bytes = cfg.provider_name.as_bytes();

    let reg = CF_SYNC_REGISTRATION {
        StructSize: std::mem::size_of::<CF_SYNC_REGISTRATION>() as u32,
        ProviderName: PCWSTR(provider_w.as_ptr()),
        ProviderVersion: PCWSTR(version_w.as_ptr()),
        SyncRootIdentity: identity_bytes.as_ptr() as *const c_void,
        SyncRootIdentityLength: identity_bytes.len() as u32,
        FileIdentity: std::ptr::null(),
        FileIdentityLength: 0,
        ProviderId: windows::core::GUID::from_u128(0xC10D_57EA_4B12_4E9A_9B01_A1B2C3D4E5F6),
    };

    let policies = CF_SYNC_POLICIES {
        StructSize: std::mem::size_of::<CF_SYNC_POLICIES>() as u32,
        Hydration: CF_HYDRATION_POLICY {
            Primary: CF_HYDRATION_POLICY_PRIMARY(CF_HYDRATION_POLICY_PARTIAL.0),
            Modifier: CF_HYDRATION_POLICY_MODIFIER_NONE,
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
    reg_res.map_err(|e| anyhow!("CfRegisterSyncRoot failed for {}: {}", cfg.sync_root_path, e))?;

    info!(
        "Registered Windows Cloud Files Sync Root at {} ({})",
        cfg.sync_root_path, cfg.display_name
    );
    Ok(())
}

/// Unregisters the Windows Cloud Files Sync Root.
pub fn unregister_sync_root(cfg: &CfApiConfig) -> Result<()> {
    let root_w = to_wide_null(&cfg.sync_root_path);
    unsafe { CfUnregisterSyncRoot(PCWSTR(root_w.as_ptr())) }
        .map_err(|e| anyhow!("CfUnregisterSyncRoot failed: {}", e))?;
    info!("Unregistered CFAPI Sync Root at {}", cfg.sync_root_path);
    Ok(())
}

/// Populates a directory inside the CFAPI Sync Root with lightweight cloud placeholders
/// fetched from `rclone rcd` `operations/list` (zero local file data downloaded!).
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
        // Store the exact remote relative path in the placeholder's FileIdentity blob
        // so FETCH_DATA callbacks know immediately what to stream from rclone!
        let identity_bytes = item.path.as_bytes();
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

    let res = unsafe {
        let r = CfSetPinState(handle, state, CF_SET_PIN_FLAG_NONE, None);
        if r.is_ok() {
            if pin {
                let _ = CfHydratePlaceholder(handle, 0, -1, CF_HYDRATE_FLAG_NONE, None);
            } else {
                let _ = CfDehydratePlaceholder(handle, 0, -1, CF_DEHYDRATE_FLAG_NONE, None);
            }
        }
        let _ = CloseHandle(handle);
        r
    };

    res.map_err(|e| anyhow!("CfSetPinState failed for {}: {}", file_path.display(), e))?;
    info!(
        "Set CFAPI pin={} on {}",
        pin,
        file_path.display()
    );
    Ok(())
}

/// Shared context passed into CldFlt kernel callbacks.
struct CallbackContext {
    rcd_base_url: String,
    remote_name: String,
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
    pub fn connect(
        cfg: &CfApiConfig,
        rcd_base_url: String,
        remote_name: String,
        rt_handle: tokio::runtime::Handle,
    ) -> Result<Self> {
        register_sync_root(cfg)?;

        let ctx = Box::new(CallbackContext {
            rcd_base_url,
            remote_name,
            chunk_size: cfg.chunk_size_bytes.max(64 * 1024),
            rt_handle,
            http: reqwest::Client::new(),
        });
        let ctx_ptr: *const c_void = (&*ctx as *const CallbackContext) as *const c_void;

        let callbacks = [
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_FETCH_DATA,
                Callback: Some(on_fetch_data),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_CANCEL_FETCH_DATA,
                Callback: Some(on_cancel_fetch_data),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_NONE,
                Callback: None,
            },
        ];

        let root_w = to_wide_null(&cfg.sync_root_path);
        let key = unsafe {
            CfConnectSyncRoot(
                PCWSTR(root_w.as_ptr()),
                callbacks.as_ptr(),
                Some(ctx_ptr),
                CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH,
            )
        }
        .map_err(|e| anyhow!("CfConnectSyncRoot failed: {}", e))?;

        info!("Connected CFAPI Sync Root callbacks on {}", cfg.sync_root_path);
        Ok(Self { key, _ctx: ctx })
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

/// Kernel callback invoked by `CldFlt.sys` whenever Windows Explorer or any app reads a cloud placeholder.
/// Streams the requested byte range directly from `rclone rcd --rc-serve` in chunks via `CfExecute`.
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

    // Extract remote relative path from the placeholder's FileIdentity blob
    let identity_slice = if !info_ref.FileIdentity.is_null() && info_ref.FileIdentityLength > 0 {
        std::slice::from_raw_parts(
            info_ref.FileIdentity as *const u8,
            info_ref.FileIdentityLength as usize,
        )
    } else {
        error!("CFAPI FETCH_DATA missing FileIdentity");
        return;
    };

    let remote_rel_path = match std::str::from_utf8(identity_slice) {
        Ok(s) => s.to_string(),
        Err(e) => {
            error!("CFAPI FileIdentity UTF-8 decode error: {}", e);
            return;
        }
    };

    let fetch = params_ref.Anonymous.FetchData;
    let req_offset = fetch.RequiredFileOffset as u64;
    let req_length = fetch.RequiredLength as u64;
    let conn_key = info_ref.ConnectionKey;
    let transfer_key = info_ref.TransferKey;

    info!(
        "CFAPI FETCH_DATA '{}' offset={} len={}",
        remote_rel_path, req_offset, req_length
    );

    // Stream in chunks from rclone rcd HTTP endpoint directly into CfExecute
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
                            CompletionStatus: NTSTATUS(0), // STATUS_SUCCESS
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
                            CompletionStatus: NTSTATUS(0xC0000185u32 as i32), // STATUS_IO_DEVICE_ERROR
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
