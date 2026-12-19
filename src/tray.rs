use crate::config::{PerformanceProfile, SyncMode, ThermalPolicy};
use crate::scheduler::{RuntimeState, SyncCommand, SyncCommandSender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::info;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage,
    HWND_BROADCAST, IDI_APPLICATION, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    MSG, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};

const WM_TRAYICON: u32 = WM_APP + 1;
const TIMER_TOOLTIP_ID: usize = 1;
static WM_SHOW_EXISTING: OnceLock<u32> = OnceLock::new();

pub fn show_existing_message_id() -> u32 {
    *WM_SHOW_EXISTING.get_or_init(|| {
        let name = to_wide("CloudStream_ShowDashboard_Msg");
        unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
    })
}

/// Signals an already-running CloudStream tray instance to bring its GUI window to the front.
pub fn notify_existing_instance_to_show() {
    let msg = show_existing_message_id();
    if msg != 0 {
        unsafe {
            let _ = PostMessageW(HWND_BROADCAST, msg, WPARAM(0), LPARAM(0));
        }
    }
}

const CMD_OPEN_GUI: usize = 1001;

const CMD_SYNC_ALL: usize = 1101;
const CMD_SYNC_TIER0: usize = 1102;
const CMD_SYNC_TIER1: usize = 1103;
const CMD_SYNC_TIER2: usize = 1104;

const CMD_PAUSE_2H: usize = 1201;
const CMD_PAUSE_8H: usize = 1202;
const CMD_PAUSE_24H: usize = 1203;
const CMD_PAUSE_INDEF: usize = 1204;
const CMD_RESUME: usize = 1205;

const CMD_MODE_SMART: usize = 1301;
const CMD_MODE_SCHEDULED: usize = 1302;

const CMD_PERF_QUIET: usize = 1401;
const CMD_PERF_NORMAL: usize = 1402;
const CMD_PERF_FULL: usize = 1403;

const CMD_THERM_CONSERVATIVE: usize = 1501;
const CMD_THERM_BALANCED: usize = 1502;
const CMD_THERM_RELAXED: usize = 1503;
const CMD_THERM_OFF: usize = 1504;

const CMD_OPEN_CFAPI: usize = 1601;
const CMD_OPEN_WINFSP: usize = 1602;
const CMD_OPEN_OFFLINE: usize = 1603;
const CMD_OPEN_CONFIG: usize = 1604;
const CMD_OPEN_ABOUT: usize = 1605;
const CMD_OPEN_WEBSITE: usize = 1606;
const CMD_EXIT: usize = 1699;

struct TrayContext {
    cfapi_path: String,
    winfsp_drive: String,
    offline_root: String,
    config_path: String,
    state: Arc<Mutex<RuntimeState>>,
    cmd_tx: SyncCommandSender,
    show_gui: Arc<AtomicBool>,
    open_about: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
}

static TRAY_CTX: OnceLock<TrayContext> = OnceLock::new();

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn open_path_in_shell(path: &str) {
    let op = to_wide("open");
    let target = to_wide(path);
    unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn update_tooltip(hwnd: HWND, tip: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    for (i, ch) in tip.encode_utf16().take(127).enumerate() {
        nid.szTip[i] = ch;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn run_tray_thread(
    cfapi_path: String,
    winfsp_drive: String,
    offline_root: String,
    config_path: String,
    state: Arc<Mutex<RuntimeState>>,
    cmd_tx: SyncCommandSender,
    show_gui: Arc<AtomicBool>,
    open_about: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
) {
    std::thread::spawn(move || unsafe {
        let _ = TRAY_CTX.set(TrayContext {
            cfapi_path,
            winfsp_drive,
            offline_root,
            config_path,
            state,
            cmd_tx,
            show_gui,
            open_about,
            shutdown,
        });

        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = to_wide("CloudStreamTrayClassV3");

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };

        let embedded_icon = LoadIconW(hinstance, PCWSTR(1 as *const u16))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: embedded_icon,
            ..Default::default()
        };
        let tip = "CloudStream — Smart Sync";
        for (i, ch) in tip.encode_utf16().take(127).enumerate() {
            nid.szTip[i] = ch;
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        let _ = SetTimer(hwnd, TIMER_TOOLTIP_ID, 5_000, None);
        let _ = show_existing_message_id();
        info!("System tray icon initialized.");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    });
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg != 0 && Some(msg) == WM_SHOW_EXISTING.get().copied() {
        if let Some(ctx) = TRAY_CTX.get() {
            ctx.show_gui.store(true, Ordering::Relaxed);
        }
        return LRESULT(0);
    }
    match msg {
        WM_TIMER if wparam.0 == TIMER_TOOLTIP_ID => {
            if let Some(ctx) = TRAY_CTX.get() {
                if ctx.shutdown.load(Ordering::Relaxed) {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                if let Ok(st) = ctx.state.lock() {
                    update_tooltip(hwnd, &st.tooltip_text());
                }
            }
            LRESULT(0)
        }
        WM_TRAYICON => {
            let ev = lparam.0 as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                if let Some(ctx) = TRAY_CTX.get() {
                    ctx.show_gui.store(true, Ordering::Relaxed);
                }
            } else if ev == WM_RBUTTONUP {
                show_context_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            handle_menu_command(hwnd, cmd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let Some(ctx) = TRAY_CTX.get() else { return };
    let Ok(st) = ctx.state.lock() else { return };

    let Ok(menu) = CreatePopupMenu() else { return };

    let open_gui = to_wide("Open CloudStream Dashboard");
    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_GUI, PCWSTR(open_gui.as_ptr()));
    let hdr = to_wide(&st.tooltip_text());
    let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(hdr.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

    if let Ok(sub_sync) = CreatePopupMenu() {
        let s_all = to_wide("Sync All Offline Folders Now");
        let s_t0 = to_wide("Sync Tier 0 (Hot / Active) Now");
        let s_t1 = to_wide("Sync Tier 1 Now");
        let s_t2 = to_wide("Sync Tier 2 Now");
        let _ = AppendMenuW(sub_sync, MF_STRING, CMD_SYNC_ALL, PCWSTR(s_all.as_ptr()));
        let _ = AppendMenuW(sub_sync, MF_STRING, CMD_SYNC_TIER0, PCWSTR(s_t0.as_ptr()));
        let _ = AppendMenuW(sub_sync, MF_STRING, CMD_SYNC_TIER1, PCWSTR(s_t1.as_ptr()));
        let _ = AppendMenuW(sub_sync, MF_STRING, CMD_SYNC_TIER2, PCWSTR(s_t2.as_ptr()));
        let lbl = to_wide("Sync Immediately");
        let _ = AppendMenuW(menu, MF_POPUP, sub_sync.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    if let Ok(sub_pause) = CreatePopupMenu() {
        let p2 = to_wide("Pause for 2 Hours");
        let p8 = to_wide("Pause for 8 Hours");
        let p24 = to_wide("Pause for 24 Hours");
        let pinf = to_wide("Pause Indefinitely");
        let pres = to_wide("Resume Sync Now");
        let _ = AppendMenuW(sub_pause, MF_STRING, CMD_PAUSE_2H, PCWSTR(p2.as_ptr()));
        let _ = AppendMenuW(sub_pause, MF_STRING, CMD_PAUSE_8H, PCWSTR(p8.as_ptr()));
        let _ = AppendMenuW(sub_pause, MF_STRING, CMD_PAUSE_24H, PCWSTR(p24.as_ptr()));
        let _ = AppendMenuW(sub_pause, MF_STRING, CMD_PAUSE_INDEF, PCWSTR(pinf.as_ptr()));
        let _ = AppendMenuW(sub_pause, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(sub_pause, MF_STRING, CMD_RESUME, PCWSTR(pres.as_ptr()));
        let lbl = to_wide(if st.pause_status_text().is_some() {
            "Pause Sync (Currently Paused)"
        } else {
            "Pause Sync"
        });
        let _ = AppendMenuW(menu, MF_POPUP, sub_pause.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    if let Ok(sub_mode) = CreatePopupMenu() {
        let m_smart = to_wide("Smart Sync (Adaptive: 5m / 30m / 2h / 12h)");
        let m_sched = to_wide("Scheduled Sync (Fixed Tiers)");
        let f_smart = MF_STRING | if st.sync_mode == SyncMode::Smart { MF_CHECKED } else { Default::default() };
        let f_sched = MF_STRING | if st.sync_mode == SyncMode::Scheduled { MF_CHECKED } else { Default::default() };
        let _ = AppendMenuW(sub_mode, f_smart, CMD_MODE_SMART, PCWSTR(m_smart.as_ptr()));
        let _ = AppendMenuW(sub_mode, f_sched, CMD_MODE_SCHEDULED, PCWSTR(m_sched.as_ptr()));
        let lbl = to_wide("Sync Mode");
        let _ = AppendMenuW(menu, MF_POPUP, sub_mode.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    if let Ok(sub_perf) = CreatePopupMenu() {
        let q = to_wide("Quiet (15 MB/s, 1 transfer)");
        let n = to_wide("Normal (40 MB/s, 2 transfers)");
        let f = to_wide("Full Speed (Uncapped, 4 transfers)");
        let fq = MF_STRING | if st.performance == PerformanceProfile::Quiet { MF_CHECKED } else { Default::default() };
        let fn_ = MF_STRING | if st.performance == PerformanceProfile::Normal { MF_CHECKED } else { Default::default() };
        let ff = MF_STRING | if st.performance == PerformanceProfile::FullSpeed { MF_CHECKED } else { Default::default() };
        let _ = AppendMenuW(sub_perf, fq, CMD_PERF_QUIET, PCWSTR(q.as_ptr()));
        let _ = AppendMenuW(sub_perf, fn_, CMD_PERF_NORMAL, PCWSTR(n.as_ptr()));
        let _ = AppendMenuW(sub_perf, ff, CMD_PERF_FULL, PCWSTR(f.as_ptr()));
        let lbl = to_wide("Performance (When Cool)");
        let _ = AppendMenuW(menu, MF_POPUP, sub_perf.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    if let Ok(sub_therm) = CreatePopupMenu() {
        let live_txt = match &st.latest_thermal {
            Some(r) => format!("Live: {} | {}", r.compact_label(), st.thermal_override.label()),
            None => "Live: N/A (install Thermal Daemon)".into(),
        };
        let live_w = to_wide(&live_txt);
        let _ = AppendMenuW(sub_therm, MF_STRING | MF_GRAYED, 0, PCWSTR(live_w.as_ptr()));
        let _ = AppendMenuW(sub_therm, MF_SEPARATOR, 0, PCWSTR::null());

        let tc = to_wide("Conservative (Throttle 62°C / Pause 68°C)");
        let tb = to_wide("Balanced (Throttle 65°C / Pause 72°C)");
        let tr = to_wide("Relaxed (Throttle 70°C / Pause 76°C)");
        let to = to_wide("Off (No Thermal Override)");

        let fc = MF_STRING | if st.thermal_policy == ThermalPolicy::Conservative { MF_CHECKED } else { Default::default() };
        let fb = MF_STRING | if st.thermal_policy == ThermalPolicy::Balanced { MF_CHECKED } else { Default::default() };
        let fr = MF_STRING | if st.thermal_policy == ThermalPolicy::Relaxed { MF_CHECKED } else { Default::default() };
        let fo = MF_STRING | if st.thermal_policy == ThermalPolicy::Off { MF_CHECKED } else { Default::default() };

        let _ = AppendMenuW(sub_therm, fc, CMD_THERM_CONSERVATIVE, PCWSTR(tc.as_ptr()));
        let _ = AppendMenuW(sub_therm, fb, CMD_THERM_BALANCED, PCWSTR(tb.as_ptr()));
        let _ = AppendMenuW(sub_therm, fr, CMD_THERM_RELAXED, PCWSTR(tr.as_ptr()));
        let _ = AppendMenuW(sub_therm, fo, CMD_THERM_OFF, PCWSTR(to.as_ptr()));

        let lbl = to_wide("Thermal Guard (Overrides Speed)");
        let _ = AppendMenuW(menu, MF_POPUP, sub_therm.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

    let o1 = to_wide("Open CloudStream Folder (CFAPI)");
    let o2 = to_wide("Open Virtual Drive (WinFsp O:)");
    let o3 = to_wide("Open Offline Folder");
    let o4 = to_wide("Open Config (cloudstream.toml)");
    let o_about = to_wide("About CloudStream...");
    let o_web = to_wide("Project Website (GitHub)");
    let o5 = to_wide("Exit CloudStream");

    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_CFAPI, PCWSTR(o1.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_WINFSP, PCWSTR(o2.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_OFFLINE, PCWSTR(o3.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_CONFIG, PCWSTR(o4.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_ABOUT, PCWSTR(o_about.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_WEBSITE, PCWSTR(o_web.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, PCWSTR(o5.as_ptr()));

    drop(st);

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_BOTTOMALIGN | TPM_LEFTALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
}

fn handle_menu_command(hwnd: HWND, cmd: usize) {
    let Some(ctx) = TRAY_CTX.get() else { return };
    match cmd {
        CMD_OPEN_GUI => {
            ctx.show_gui.store(true, Ordering::Relaxed);
        }
        CMD_SYNC_ALL => {
            let _ = ctx.cmd_tx.send(SyncCommand::SyncAllNow);
        }
        CMD_SYNC_TIER0 => {
            let _ = ctx.cmd_tx.send(SyncCommand::SyncTier0Now);
        }
        CMD_SYNC_TIER1 => {
            let _ = ctx.cmd_tx.send(SyncCommand::SyncNamedTierNow("tier1".into()));
        }
        CMD_SYNC_TIER2 => {
            let _ = ctx.cmd_tx.send(SyncCommand::SyncNamedTierNow("tier2".into()));
        }
        CMD_PAUSE_2H => {
            if let Ok(mut st) = ctx.state.lock() {
                st.pause_for_hours(2);
                update_tooltip(hwnd, &st.tooltip_text());
            }
        }
        CMD_PAUSE_8H => {
            if let Ok(mut st) = ctx.state.lock() {
                st.pause_for_hours(8);
                update_tooltip(hwnd, &st.tooltip_text());
            }
        }
        CMD_PAUSE_24H => {
            if let Ok(mut st) = ctx.state.lock() {
                st.pause_for_hours(24);
                update_tooltip(hwnd, &st.tooltip_text());
            }
        }
        CMD_PAUSE_INDEF => {
            if let Ok(mut st) = ctx.state.lock() {
                st.pause_indefinitely();
                update_tooltip(hwnd, &st.tooltip_text());
            }
        }
        CMD_RESUME => {
            if let Ok(mut st) = ctx.state.lock() {
                st.resume();
                update_tooltip(hwnd, &st.tooltip_text());
            }
        }
        CMD_MODE_SMART => {
            if let Ok(mut st) = ctx.state.lock() {
                st.sync_mode = SyncMode::Smart;
                st.push_log("Switched to Smart Sync mode.");
                update_tooltip(hwnd, &st.tooltip_text());
            }
        }
        CMD_MODE_SCHEDULED => {
            if let Ok(mut st) = ctx.state.lock() {
                st.sync_mode = SyncMode::Scheduled;
                st.push_log("Switched to Scheduled Sync mode.");
                update_tooltip(hwnd, &st.tooltip_text());
            }
        }
        CMD_PERF_QUIET => {
            if let Ok(mut st) = ctx.state.lock() {
                st.performance = PerformanceProfile::Quiet;
                st.push_log("Performance set to Quiet (15 MB/s).");
            }
        }
        CMD_PERF_NORMAL => {
            if let Ok(mut st) = ctx.state.lock() {
                st.performance = PerformanceProfile::Normal;
                st.push_log("Performance set to Normal (40 MB/s).");
            }
        }
        CMD_PERF_FULL => {
            if let Ok(mut st) = ctx.state.lock() {
                st.performance = PerformanceProfile::FullSpeed;
                st.push_log("Performance set to Full Speed.");
            }
        }
        CMD_THERM_CONSERVATIVE => {
            if let Ok(mut st) = ctx.state.lock() {
                st.thermal_policy = ThermalPolicy::Conservative;
                st.push_log("Thermal Guard set to Conservative.");
            }
        }
        CMD_THERM_BALANCED => {
            if let Ok(mut st) = ctx.state.lock() {
                st.thermal_policy = ThermalPolicy::Balanced;
                st.push_log("Thermal Guard set to Balanced.");
            }
        }
        CMD_THERM_RELAXED => {
            if let Ok(mut st) = ctx.state.lock() {
                st.thermal_policy = ThermalPolicy::Relaxed;
                st.push_log("Thermal Guard set to Relaxed.");
            }
        }
        CMD_THERM_OFF => {
            if let Ok(mut st) = ctx.state.lock() {
                st.thermal_policy = ThermalPolicy::Off;
                st.push_log("Thermal Guard disabled.");
            }
        }
        CMD_OPEN_CFAPI => open_path_in_shell(&ctx.cfapi_path),
        CMD_OPEN_WINFSP => open_path_in_shell(&format!("{}\\", ctx.winfsp_drive.trim_end_matches('\\'))),
        CMD_OPEN_OFFLINE => open_path_in_shell(&ctx.offline_root),
        CMD_OPEN_CONFIG => open_path_in_shell(&ctx.config_path),
        CMD_OPEN_ABOUT => {
            ctx.open_about.store(true, Ordering::Relaxed);
            ctx.show_gui.store(true, Ordering::Relaxed);
        }
        CMD_OPEN_WEBSITE => open_path_in_shell("https://github.com/rahulraj80/CloudStream"),
        CMD_EXIT => {
            ctx.shutdown.store(true, Ordering::Relaxed);
            ctx.show_gui.store(true, Ordering::Relaxed);
            unsafe { PostQuitMessage(0) };
        }
        _ => {}
    }
}
