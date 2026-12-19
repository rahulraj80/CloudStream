use crate::config::{AppConfig, PerformanceProfile, SyncMode, ThermalPolicy};
use crate::scheduler::{RuntimeState, SyncCommand, SyncCommandSender};
use crate::smart_sync::{SmartActivityLedger, SmartTier};
use crate::startup;
use crate::thermal::{TelemetrySample, ThermalOverrideState};
use crate::tray::open_path_in_shell;
use crate::winfsp;
use anyhow::Result;
use chrono::Local;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

const URL_REPO: &str = "https://github.com/rahulraj80/CloudStream";
const URL_DOCS: &str = "https://github.com/rahulraj80/CloudStream/blob/main/docs/USER_GUIDE.md";
const URL_RELEASES: &str = "https://github.com/rahulraj80/CloudStream/releases";
const URL_ISSUES: &str = "https://github.com/rahulraj80/CloudStream/issues";
const URL_LICENSE: &str = "https://github.com/rahulraj80/CloudStream/blob/main/LICENSE";
const URL_RCLONE: &str = "https://rclone.org";
const URL_WINFSP: &str = "https://winfsp.dev";
const URL_EGUI: &str = "https://www.egui.rs";

// Modern Slate-Dark Palette
const BG_CANVAS: Color32 = Color32::from_rgb(11, 17, 30);
const BG_SIDEBAR: Color32 = Color32::from_rgb(15, 23, 40);
const BG_CARD: Color32 = Color32::from_rgb(22, 32, 51);
const BG_NAV_ACTIVE: Color32 = Color32::from_rgb(22, 46, 72);
const BG_NAV_HOVER: Color32 = Color32::from_rgb(28, 41, 66);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(41, 56, 82);
const ACCENT_CYAN: Color32 = Color32::from_rgb(56, 189, 248);
const ACCENT_EMERALD: Color32 = Color32::from_rgb(52, 211, 153);
const ACCENT_AMBER: Color32 = Color32::from_rgb(251, 191, 36);
const ACCENT_CORAL: Color32 = Color32::from_rgb(251, 113, 133);
const ACCENT_VIOLET: Color32 = Color32::from_rgb(167, 139, 250);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 245, 249);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Telemetry,
    SmartSync,
    PerformanceThermal,
    SettingsLogs,
    About,
}

pub struct CloudStreamGui {
    cfg: Arc<Mutex<AppConfig>>,
    cfg_path: PathBuf,
    state: Arc<Mutex<RuntimeState>>,
    ledger: Arc<Mutex<SmartActivityLedger>>,
    cmd_tx: SyncCommandSender,
    show_gui: Arc<AtomicBool>,
    open_about: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    logo_tex: egui::TextureHandle,
    rclone_version: String,
    tab: Tab,
    window_hidden: bool,
    new_folder_input: String,
    new_folder_tier: usize,
    toast_msg: Option<String>,
}

fn platform_badge_label() -> String {
    let os = match std::env::consts::OS {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "macOS",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        other => other,
    };
    format!("{} {}", os, arch)
}

fn format_mount_open_path(drive_or_mount: &str) -> String {
    #[cfg(windows)]
    {
        format!("{}\\", drive_or_mount.trim_end_matches('\\'))
    }
    #[cfg(not(windows))]
    {
        drive_or_mount.to_string()
    }
}

fn export_csv_dir() -> PathBuf {
    if let Some(ud) = directories::UserDirs::new() {
        if let Some(desk) = ud.desktop_dir() {
            return desk.to_path_buf();
        }
        return ud.home_dir().to_path_buf();
    }
    PathBuf::from(".")
}

fn detect_rclone_version(binary_path: &str) -> String {
    let mut cmd = Command::new(binary_path);
    cmd.arg("version");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let txt = String::from_utf8_lossy(&out.stdout);
            txt.lines()
                .next()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Detected".into())
        }
        _ => "Not detected".into(),
    }
}

pub fn launch_gui(
    cfg: Arc<Mutex<AppConfig>>,
    cfg_path: PathBuf,
    state: Arc<Mutex<RuntimeState>>,
    ledger: Arc<Mutex<SmartActivityLedger>>,
    cmd_tx: SyncCommandSender,
    show_gui: Arc<AtomicBool>,
    open_about: Arc<AtomicBool>,
    gui_ctx: Arc<Mutex<Option<egui::Context>>>,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    let icon_rgba = include_bytes!("../assets/cloudstream_64.rgba").to_vec();
    let icon_data = Arc::new(egui::IconData {
        rgba: icon_rgba.clone(),
        width: 64,
        height: 64,
    });
    let rclone_bin = cfg.lock().unwrap().rclone.binary_path.clone();
    let rclone_version = detect_rclone_version(&rclone_bin);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("CloudStream v{}", env!("CARGO_PKG_VERSION")))
            .with_icon(icon_data)
            .with_inner_size([980.0, 650.0])
            .with_min_inner_size([820.0, 540.0]),
        ..Default::default()
    };

    eframe::run_native(
        "CloudStream",
        options,
        Box::new(move |cc| {
            configure_theme(&cc.egui_ctx);
            if let Ok(mut g) = gui_ctx.lock() {
                *g = Some(cc.egui_ctx.clone());
            }
            let logo_img = egui::ColorImage::from_rgba_unmultiplied([64, 64], &icon_rgba);
            let logo_tex = cc.egui_ctx.load_texture(
                "cloudstream_logo",
                logo_img,
                egui::TextureOptions::LINEAR,
            );
            let initial_tab = if open_about.swap(false, Ordering::Relaxed) {
                Tab::About
            } else {
                Tab::Dashboard
            };
            show_gui.store(false, Ordering::Relaxed);
            Ok(Box::new(CloudStreamGui {
                cfg,
                cfg_path,
                state,
                ledger,
                cmd_tx,
                show_gui,
                open_about,
                shutdown,
                logo_tex,
                rclone_version,
                tab: initial_tab,
                window_hidden: false,
                new_folder_input: String::new(),
                new_folder_tier: 0,
                toast_msg: None,
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe GUI exited with error: {}", e))
}

fn configure_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(11.0, 6.0);
    ctx.set_style(style);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_CANVAS;
    visuals.extreme_bg_color = Color32::from_rgb(9, 13, 22);
    visuals.faint_bg_color = BG_CARD;
    visuals.hyperlink_color = ACCENT_CYAN;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(30, 41, 61);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(47, 63, 92));
    visuals.widgets.inactive.rounding = Rounding::same(7.0);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(43, 59, 86);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(71, 95, 135));
    visuals.widgets.hovered.rounding = Rounding::same(7.0);
    visuals.widgets.active.bg_fill = Color32::from_rgb(28, 78, 128);
    visuals.widgets.active.rounding = Rounding::same(7.0);
    visuals.selection.bg_fill = Color32::from_rgb(14, 116, 144);
    ctx.set_visuals(visuals);
}

fn card_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .rounding(Rounding::same(10.0))
        .inner_margin(egui::Margin::same(14.0))
}

fn pill(ui: &mut egui::Ui, label: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28);
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, color))
        .rounding(Rounding::same(12.0))
        .inner_margin(egui::Margin::symmetric(10.0, 3.0))
        .show(ui, |ui| {
            ui.label(RichText::new(label).color(color).size(12.0).strong());
        });
}

impl eframe::App for CloudStreamGui {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 1. Exit cleanly if tray "Exit CloudStream" triggered shutdown
        if self.shutdown.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // 2. Intercept window 'X' close -> hide quietly to System Tray (0% CPU/GPU: no repaint timer!)
        if ctx.input(|i| i.viewport().close_requested()) && !self.shutdown.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.window_hidden = true;
        }

        // 3. Re-show & focus immediately when Tray icon is left-clicked or "Open Dashboard" / "About" is chosen
        if self.open_about.swap(false, Ordering::Relaxed) {
            self.tab = Tab::About;
        }
        if self.show_gui.swap(false, Ordering::Relaxed) {
            self.window_hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // CRITICAL ZERO-CPU GUARD: When hidden in the System Tray, DO NOT schedule
        // `request_repaint_after(...)`! On Windows/OpenGL, hidden repaint timers spin winit
        // without VSync at 100% CPU. Instead, `tray.rs` calls `egui_ctx.request_repaint()`
        // purely on demand when the user clicks the tray icon or exits.
        if self.window_hidden {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(2));

        // Left Sidebar Navigation
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(226.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::same(14.0)),
            )
            .show(ctx, |ui| {
                // Branded Header with Custom App Icon
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.image(egui::load::SizedTexture::new(
                        self.logo_tex.id(),
                        Vec2::splat(36.0),
                    ));
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("CloudStream")
                                .size(19.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(format!("v{}  •  Native Engine", env!("CARGO_PKG_VERSION")))
                                .size(11.0)
                                .color(ACCENT_CYAN),
                        );
                    });
                });

                ui.add_space(14.0);
                ui.separator();
                ui.add_space(8.0);

                let nav_items = [
                    (Tab::Dashboard, "Overview"),
                    (Tab::Telemetry, "Temp & Throughput"),
                    (Tab::SmartSync, "Smart Sync & Folders"),
                    (Tab::PerformanceThermal, "Speed & Thermal Guard"),
                    (Tab::SettingsLogs, "Settings & Logs"),
                    (Tab::About, "About & Links"),
                ];
                for (t, label) in nav_items {
                    if draw_nav_item(ui, t, label, self.tab == t) {
                        self.tab = t;
                    }
                    ui.add_space(3.0);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    // Subtle Web Links Footer
                    ui.horizontal(|ui| {
                        let gh = ui.add(
                            egui::Label::new(RichText::new("GitHub ↗").size(11.0).color(ACCENT_CYAN))
                                .sense(Sense::click()),
                        );
                        if gh.clicked() {
                            open_path_in_shell(URL_REPO);
                        }
                        gh.on_hover_cursor(egui::CursorIcon::PointingHand);

                        ui.label(RichText::new("•").size(11.0).color(TEXT_MUTED));

                        let docs = ui.add(
                            egui::Label::new(RichText::new("Guide ↗").size(11.0).color(TEXT_MUTED))
                                .sense(Sense::click()),
                        );
                        if docs.clicked() {
                            open_path_in_shell(URL_DOCS);
                        }
                        docs.on_hover_cursor(egui::CursorIcon::PointingHand);

                        ui.label(RichText::new("•").size(11.0).color(TEXT_MUTED));
                        ui.label(RichText::new("Apache-2.0").size(11.0).color(TEXT_MUTED));
                    });

                    ui.add_space(8.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Minimize to Tray").size(12.5).color(TEXT_MUTED),
                            )
                            .min_size(Vec2::new(196.0, 30.0)),
                        )
                        .clicked()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                        self.window_hidden = true;
                    }
                    ui.add_space(8.0);

                    if let Ok(st) = self.state.lock() {
                        let (temp_str, col) = match &st.latest_thermal {
                            Some(r) => {
                                let c = match st.thermal_override {
                                    ThermalOverrideState::Cool => ACCENT_EMERALD,
                                    ThermalOverrideState::SoftThrottle => ACCENT_AMBER,
                                    ThermalOverrideState::ThermalPause => ACCENT_CORAL,
                                };
                                (format!("SSD: {}", r.compact_label()), c)
                            }
                            None => ("SSD Temp: N/A".into(), TEXT_MUTED),
                        };
                        pill(ui, &temp_str, col);
                        ui.add_space(6.0);

                        if let Some(p) = st.pause_status_text() {
                            pill(ui, &p, ACCENT_AMBER);
                        } else if st.is_syncing {
                            pill(ui, "Syncing...", ACCENT_CYAN);
                        } else {
                            let mode_lbl = match st.sync_mode {
                                SyncMode::Smart => "Smart Sync Active",
                                SyncMode::Scheduled => "Scheduled Active",
                            };
                            pill(ui, mode_lbl, ACCENT_EMERALD);
                        }
                    }
                });
            });

        // Main Content Canvas
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_CANVAS).inner_margin(egui::Margin::same(20.0)))
            .show(ctx, |ui| {
                if let Some(msg) = self.toast_msg.clone() {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(20, 48, 66))
                        .stroke(Stroke::new(1.0_f32, ACCENT_CYAN))
                        .rounding(Rounding::same(7.0))
                        .inner_margin(egui::Margin::symmetric(12.0, 7.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(msg).color(ACCENT_CYAN).size(12.5));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("×").clicked() {
                                        self.toast_msg = None;
                                    }
                                });
                            });
                        });
                    ui.add_space(10.0);
                }

                egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                    Tab::Dashboard => self.render_dashboard(ui),
                    Tab::Telemetry => self.render_telemetry(ui),
                    Tab::SmartSync => self.render_smart_sync(ui),
                    Tab::PerformanceThermal => self.render_perf_thermal(ui),
                    Tab::SettingsLogs => self.render_settings_logs(ui),
                    Tab::About => self.render_about(ui),
                });
            });
    }
}

impl CloudStreamGui {
    fn persist_runtime_to_config(&mut self) {
        let mut cfg = self.cfg.lock().unwrap();
        if let Ok(st) = self.state.lock() {
            cfg.smart_sync.mode = st.sync_mode;
            cfg.performance.profile = st.performance;
            cfg.thermal.policy = st.thermal_policy;
            cfg.thermal.enabled = st.thermal_policy != ThermalPolicy::Off;
            cfg.thermal.record_telemetry_history = st.record_telemetry;
            cfg.thermal.history_sample_secs = st.history_sample_secs;
        }
        match cfg.save(&self.cfg_path) {
            Ok(()) => self.toast_msg = Some(format!("Saved settings to {}", self.cfg_path.display())),
            Err(e) => self.toast_msg = Some(format!("Failed saving config: {}", e)),
        }
    }

    fn render_dashboard(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Overview").size(22.0).strong().color(TEXT_PRIMARY));
        ui.label(
            RichText::new("Lightweight cloud streaming, adaptive offline sync, and real-time SSD thermal protection.")
                .size(12.5)
                .color(TEXT_MUTED),
        );
        ui.add_space(14.0);

        let st = self.state.lock().unwrap().clone();
        let cfg = self.cfg.lock().unwrap().clone();

        // Top Row: SSD Thermal Health + Sync Controls
        ui.columns(2, |cols| {
            // Card 1: SSD Thermal & Health
            card_frame().show(&mut cols[0], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("SSD Thermal & Health").size(15.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let col = match st.thermal_override {
                            ThermalOverrideState::Cool => ACCENT_EMERALD,
                            ThermalOverrideState::SoftThrottle => ACCENT_AMBER,
                            ThermalOverrideState::ThermalPause => ACCENT_CORAL,
                        };
                        pill(ui, st.thermal_override.label(), col);
                    });
                });
                ui.add_space(10.0);

                if let Some(ref r) = st.latest_thermal {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Peak / Controller").size(11.5).color(TEXT_MUTED));
                            let tcol = if r.peak_temp_c >= 72 {
                                ACCENT_CORAL
                            } else if r.peak_temp_c >= 65 {
                                ACCENT_AMBER
                            } else {
                                ACCENT_EMERALD
                            };
                            ui.label(RichText::new(format!("{}°C", r.peak_temp_c)).size(28.0).strong().color(tcol));
                        });
                        ui.add_space(24.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Composite / NAND").size(11.5).color(TEXT_MUTED));
                            ui.label(RichText::new(format!("{}°C", r.composite_temp_c)).size(28.0).strong().color(ACCENT_CYAN));
                        });
                        ui.add_space(24.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Live Disk I/O").size(11.5).color(TEXT_MUTED));
                            ui.label(
                                RichText::new(format!(
                                    "R {:.1}  /  W {:.1} MB/s",
                                    st.live_read_mb_s, st.live_write_mb_s
                                ))
                                .size(13.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                            );
                            if let (Some(sp), Some(w)) = (r.available_spare_pct, r.percentage_used) {
                                ui.label(
                                    RichText::new(format!("Spare {}%  •  Wear {}%", sp, w))
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                            }
                        });
                    });
                    ui.add_space(8.0);
                    let max_t = r.warning_threshold_c.unwrap_or(80) as f32;
                    let frac = ((r.peak_temp_c as f32) / max_t).clamp(0.0, 1.0);
                    let bar_col = if frac > 0.85 {
                        ACCENT_CORAL
                    } else if frac > 0.72 {
                        ACCENT_AMBER
                    } else {
                        ACCENT_EMERALD
                    };
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .fill(bar_col)
                            .text(format!("{}°C / {}°C factory warning limit", r.peak_temp_c, max_t as i32)),
                    );
                } else {
                    ui.label(
                        RichText::new("Live NVMe SMART telemetry requires elevated helper (`cloudstream thermal-daemon`).")
                            .size(12.5)
                            .color(TEXT_MUTED),
                    );
                }
            });

            // Card 2: Quick Sync Controls
            card_frame().show(&mut cols[1], |ui| {
                ui.label(RichText::new("Sync Controls").size(15.0).strong());
                ui.add_space(8.0);

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Sync All Now").strong().color(Color32::BLACK))
                                .fill(ACCENT_CYAN)
                                .min_size(Vec2::new(112.0, 32.0)),
                        )
                        .clicked()
                    {
                        let _ = self.cmd_tx.send(SyncCommand::SyncAllNow);
                        self.toast_msg = Some("Triggered immediate bisync for all offline folders.".into());
                    }
                    if ui
                        .add(egui::Button::new("Sync Tier 0 (Hot)").min_size(Vec2::new(115.0, 32.0)))
                        .clicked()
                    {
                        let _ = self.cmd_tx.send(SyncCommand::SyncTier0Now);
                        self.toast_msg = Some("Triggered immediate Tier 0 (Hot) sync.".into());
                    }
                });

                ui.add_space(10.0);
                ui.label(RichText::new("Pause Sync (OneDrive-style)").size(12.0).color(TEXT_MUTED));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("2h").clicked() {
                        self.state.lock().unwrap().pause_for_hours(2);
                    }
                    if ui.button("8h").clicked() {
                        self.state.lock().unwrap().pause_for_hours(8);
                    }
                    if ui.button("24h").clicked() {
                        self.state.lock().unwrap().pause_for_hours(24);
                    }
                    if ui.button("Indefinite").clicked() {
                        self.state.lock().unwrap().pause_indefinitely();
                    }
                    if st.pause_status_text().is_some() {
                        if ui
                            .add(egui::Button::new(RichText::new("Resume").color(Color32::BLACK)).fill(ACCENT_EMERALD))
                            .clicked()
                        {
                            self.state.lock().unwrap().resume();
                        }
                    }
                });

                ui.add_space(8.0);
                let eff_txt = match st.effective_speed() {
                    Some((bw, tr)) => format!(
                        "Effective Speed: {} ({} transfers)  •  Mode: {:?}",
                        if bw == "0" { "Uncapped" } else { bw },
                        tr,
                        st.sync_mode
                    ),
                    None => "Effective Speed: PAUSED by Thermal Guard".into(),
                };
                ui.label(RichText::new(eff_txt).size(12.0).color(TEXT_MUTED));
            });
        });

        ui.add_space(14.0);

        // Engine Status & Quick Open Row
        card_frame().show(ui, |ui| {
            ui.label(RichText::new("Cloud Engines & Quick Access").size(15.0).strong());
            ui.add_space(10.0);
            ui.columns(3, |cols| {
                let engine = winfsp::mount_engine_name();
                cols[0].vertical(|ui| {
                    let mount_pill = if st.winfsp_mounted {
                        format!("{} Mount: ONLINE", engine)
                    } else {
                        format!("{} Mount: STANDBY", engine)
                    };
                    pill(
                        ui,
                        &mount_pill,
                        if st.winfsp_mounted { ACCENT_EMERALD } else { ACCENT_AMBER },
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "{}  (Cache cap {})",
                            cfg.winfsp.drive_letter, cfg.winfsp.vfs_cache_max_size
                        ))
                        .size(12.0)
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(6.0);
                    if ui.button(format!("Open {}", cfg.winfsp.drive_letter)).clicked() {
                        open_path_in_shell(&format_mount_open_path(&cfg.winfsp.drive_letter));
                    }
                });

                cols[1].vertical(|ui| {
                    if cfg!(windows) {
                        pill(
                            ui,
                            if st.cfapi_connected { "CFAPI Sync Root: ONLINE" } else { "CFAPI Sync Root: STANDBY" },
                            if st.cfapi_connected { ACCENT_EMERALD } else { ACCENT_AMBER },
                        );
                        ui.add_space(4.0);
                        ui.label(RichText::new(&cfg.cfapi.sync_root_path).size(11.5).color(TEXT_MUTED));
                        ui.add_space(6.0);
                        if ui.button("Open CFAPI Folder").clicked() {
                            open_path_in_shell(&cfg.cfapi.sync_root_path);
                        }
                    } else {
                        pill(ui, "Native OS Mount Mode", ACCENT_CYAN);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("On-demand streaming runs directly via native FUSE/NFS mount.")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    }
                });

                cols[2].vertical(|ui| {
                    pill(
                        ui,
                        if st.rcd_online { "rclone rcd: ONLINE" } else { "rclone rcd: OFFLINE" },
                        if st.rcd_online { ACCENT_EMERALD } else { ACCENT_CORAL },
                    );
                    ui.add_space(4.0);
                    ui.label(RichText::new(&cfg.bisync.offline_root).size(11.5).color(TEXT_MUTED));
                    ui.add_space(6.0);
                    if ui.button("Open Offline Folder").clicked() {
                        open_path_in_shell(&cfg.bisync.offline_root);
                    }
                });
            });
        });
    }

    fn render_telemetry(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("SSD Temperature & Disk Throughput History").size(22.0).strong());
        ui.label(
            RichText::new("Optional in-RAM live recorder (OFF by default). Uses ~34 KB RAM, 0 extra disk I/O, and stops repainting when minimized to tray.")
                .size(12.5)
                .color(TEXT_MUTED),
        );
        ui.add_space(12.0);

        let (mut recording, mut sample_secs, samples, policy, latest_r, live_r, live_w) = {
            let st = self.state.lock().unwrap();
            (
                st.record_telemetry,
                st.history_sample_secs,
                st.history.iter().cloned().collect::<Vec<_>>(),
                st.thermal_policy,
                st.latest_thermal.clone(),
                st.live_read_mb_s,
                st.live_write_mb_s,
            )
        };

        card_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let rec_changed = ui
                    .checkbox(&mut recording, RichText::new("Record Live History").strong().size(14.0))
                    .changed();
                if rec_changed {
                    let mut st = self.state.lock().unwrap();
                    st.record_telemetry = recording;
                    st.push_log(format!("Live telemetry history recording set to {}.", recording));
                    drop(st);
                    self.persist_runtime_to_config();
                }

                ui.add_space(16.0);
                ui.label(RichText::new("Sample every:").color(TEXT_MUTED));
                for secs in [5u64, 15, 30] {
                    if ui.selectable_label(sample_secs == secs, format!("{}s", secs)).clicked() {
                        sample_secs = secs;
                        self.state.lock().unwrap().history_sample_secs = secs;
                        self.persist_runtime_to_config();
                    }
                }

                ui.add_space(16.0);
                if ui.button("Clear History").clicked() {
                    self.state.lock().unwrap().history.clear();
                }
                if ui.button("Export CSV").clicked() {
                    let out_path = export_csv_dir().join(format!(
                        "cloudstream_telemetry_{}.csv",
                        Local::now().format("%Y%m%d_%H%M%S")
                    ));
                    let mut csv = String::from("timestamp_local,composite_c,peak_controller_c,read_mb_s,write_mb_s\n");
                    for s in &samples {
                        csv.push_str(&format!(
                            "{},{},{},{:.2},{:.2}\n",
                            s.timestamp_utc.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S"),
                            s.composite_temp_c,
                            s.peak_temp_c,
                            s.read_mb_s,
                            s.write_mb_s
                        ));
                    }
                    match std::fs::write(&out_path, csv) {
                        Ok(()) => self.toast_msg = Some(format!("Exported {} samples to {}", samples.len(), out_path.display())),
                        Err(e) => self.toast_msg = Some(format!("CSV export failed: {}", e)),
                    }
                }
            });

            ui.add_space(8.0);
            let t_txt = latest_r
                .as_ref()
                .map(|r| r.summary_line())
                .unwrap_or_else(|| "SSD Telemetry: N/A (requires elevated thermal-daemon)".into());
            ui.label(RichText::new(t_txt).size(12.5).color(ACCENT_CYAN));
            ui.label(
                RichText::new(format!(
                    "Live Throughput: Read {:.2} MB/s  •  Write {:.2} MB/s  •  Samples: {}",
                    live_r,
                    live_w,
                    samples.len()
                ))
                .size(12.0)
                .color(TEXT_MUTED),
            );
        });

        ui.add_space(12.0);

        // Dual-Panel Vector Chart
        card_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Temperature (°C)").strong().color(TEXT_PRIMARY));
                ui.add_space(12.0);
                ui.label(RichText::new("■ Peak / Controller").size(12.0).color(ACCENT_AMBER));
                ui.label(RichText::new("■ NAND / Composite").size(12.0).color(ACCENT_CYAN));
                if let Some((soft, pause, _)) = policy.thresholds() {
                    ui.label(
                        RichText::new(format!("■ Soft {}°C / Pause {}°C", soft, pause))
                            .size(12.0)
                            .color(ACCENT_CORAL),
                    );
                }
            });
            ui.add_space(6.0);
            draw_temp_chart(ui, &samples, policy.thresholds());

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Disk Throughput (MB/s)").strong().color(TEXT_PRIMARY));
                ui.add_space(12.0);
                ui.label(RichText::new("■ Read MB/s").size(12.0).color(ACCENT_EMERALD));
                ui.label(RichText::new("■ Write MB/s").size(12.0).color(ACCENT_VIOLET));
            });
            ui.add_space(6.0);
            draw_throughput_chart(ui, &samples);
        });
    }

    fn render_smart_sync(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Smart Sync & Offline Folders").size(22.0).strong());
        ui.label(
            RichText::new("Passive NTFS kernel watcher promotes active folders to Tier 0 (5 min) and cools idle ones down to 12 hours — 0% idle disk scanning.")
                .size(12.5)
                .color(TEXT_MUTED),
        );
        ui.add_space(12.0);

        // Sync Mode Toggle Card
        card_frame().show(ui, |ui| {
            let mut mode = self.state.lock().unwrap().sync_mode;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Active Mode:").strong());
                if ui.selectable_label(mode == SyncMode::Smart, "Smart Sync (Adaptive 5m / 30m / 2h / 12h)").clicked() {
                    mode = SyncMode::Smart;
                    self.state.lock().unwrap().sync_mode = mode;
                    self.persist_runtime_to_config();
                }
                if ui.selectable_label(mode == SyncMode::Scheduled, "Scheduled Sync (Fixed Tiers)").clicked() {
                    mode = SyncMode::Scheduled;
                    self.state.lock().unwrap().sync_mode = mode;
                    self.persist_runtime_to_config();
                }
            });
        });

        ui.add_space(12.0);

        // Add Folder Card
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Add Remote Folder to Offline Sync:").strong());
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_folder_input)
                        .hint_text("e.g. Documents/ActiveProject")
                        .desired_width(280.0),
                );
                egui::ComboBox::from_id_salt("tier_select")
                    .selected_text(if self.new_folder_tier == 0 { "tier1" } else { "tier2" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.new_folder_tier, 0, "tier1");
                        ui.selectable_value(&mut self.new_folder_tier, 1, "tier2");
                    });
                if ui.button("+ Add").clicked() {
                    let clean = self.new_folder_input.trim().replace('\\', "/").trim_matches('/').to_string();
                    if !clean.is_empty() {
                        {
                            let mut cfg = self.cfg.lock().unwrap();
                            if cfg.bisync.tiers.len() <= self.new_folder_tier {
                                cfg.bisync.tiers.push(crate::config::BisyncTier {
                                    name: format!("tier{}", self.new_folder_tier + 1),
                                    interval_minutes: 60,
                                    folders: Vec::new(),
                                });
                            }
                            if !cfg.bisync.tiers[self.new_folder_tier].folders.contains(&clean) {
                                cfg.bisync.tiers[self.new_folder_tier].folders.push(clean.clone());
                            }
                        }
                        self.new_folder_input.clear();
                        self.persist_runtime_to_config();
                    }
                }
            });
        });

        ui.add_space(12.0);

        // Live Folder Table
        let cfg_snap = self.cfg.lock().unwrap().clone();
        let ledger_snap = self.ledger.lock().unwrap().folders.clone();
        let mut to_remove: Option<String> = None;

        card_frame().show(ui, |ui| {
            egui::Grid::new("smart_sync_table")
                .striped(true)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Folder").strong().color(TEXT_MUTED));
                    ui.label(RichText::new("Smart Tier").strong().color(TEXT_MUTED));
                    ui.label(RichText::new("Interval").strong().color(TEXT_MUTED));
                    ui.label(RichText::new("Last Modified").strong().color(TEXT_MUTED));
                    ui.label(RichText::new("Last Synced").strong().color(TEXT_MUTED));
                    ui.label(RichText::new("Actions").strong().color(TEXT_MUTED));
                    ui.end_row();

                    for folder in cfg_snap.all_offline_folders() {
                        let tier = {
                            let l = self.ledger.lock().unwrap();
                            l.compute_tier(&folder, &cfg_snap.smart_sync)
                        };
                        let mins = tier.interval_minutes(&cfg_snap.smart_sync);
                        let entry = ledger_snap.get(&folder);
                        let last_mod = entry
                            .and_then(|e| e.last_modified_utc)
                            .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M").to_string())
                            .unwrap_or_else(|| "Never".into());
                        let last_sync = entry
                            .and_then(|e| e.last_synced_utc)
                            .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M").to_string())
                            .unwrap_or_else(|| "Pending".into());

                        let disp = if folder.len() > 42 {
                            format!("...{}", &folder[folder.len() - 39..])
                        } else {
                            folder.clone()
                        };
                        ui.label(RichText::new(disp).size(12.5)).on_hover_text(&folder);

                        let tcol = match tier {
                            SmartTier::Tier0Hot => ACCENT_CORAL,
                            SmartTier::Tier1Warm => ACCENT_AMBER,
                            SmartTier::Tier2Cool => ACCENT_CYAN,
                            SmartTier::Tier3Cold => TEXT_MUTED,
                        };
                        pill(ui, tier.label(), tcol);
                        ui.label(format!("{}m", mins));
                        ui.label(RichText::new(last_mod).size(12.0).color(TEXT_MUTED));
                        ui.label(RichText::new(last_sync).size(12.0).color(TEXT_MUTED));

                        ui.horizontal(|ui| {
                            if ui.small_button("Sync").clicked() {
                                let _ = self.cmd_tx.send(SyncCommand::SyncSingleFolderNow(folder.clone()));
                                self.toast_msg = Some(format!("Queued immediate sync for '{}'", folder));
                            }
                            if ui.small_button("×").on_hover_text("Remove from offline sync").clicked() {
                                to_remove = Some(folder.clone());
                            }
                        });
                        ui.end_row();
                    }
                });
        });

        if let Some(rem) = to_remove {
            {
                let mut cfg = self.cfg.lock().unwrap();
                for t in &mut cfg.bisync.tiers {
                    t.folders.retain(|f| !f.eq_ignore_ascii_case(&rem));
                }
            }
            self.persist_runtime_to_config();
        }
    }

    fn render_perf_thermal(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Decoupled Performance & Thermal Guard").size(22.0).strong());
        ui.label(
            RichText::new("Performance controls your speed while the SSD is cool. Thermal Guard operates independently and overrides speed ONLY if the SSD gets warm or hot.")
                .size(12.5)
                .color(TEXT_MUTED),
        );
        ui.add_space(14.0);

        let st = self.state.lock().unwrap().clone();

        ui.columns(2, |cols| {
            // Left: Performance Profile
            card_frame().show(&mut cols[0], |ui| {
                ui.label(RichText::new("Performance Profile (When Cool)").size(16.0).strong().color(ACCENT_CYAN));
                ui.add_space(10.0);

                let profiles = [
                    (PerformanceProfile::Quiet, "Quiet", "15 MB/s cap, 1 transfer — ultra-gentle background I/O"),
                    (PerformanceProfile::Normal, "Normal (Recommended)", "40 MB/s cap, 2 transfers — fast & cool"),
                    (PerformanceProfile::FullSpeed, "Full Speed", "Uncapped throughput, 4 transfers — maximum speed when SSD is cool"),
                ];
                for (p, title, desc) in profiles {
                    let selected = st.performance == p;
                    if ui.radio(selected, RichText::new(title).strong().size(14.0)).clicked() {
                        self.state.lock().unwrap().performance = p;
                        self.persist_runtime_to_config();
                    }
                    ui.indent(format!("perf_desc_{}", title), |ui| {
                        ui.add(egui::Label::new(RichText::new(desc).size(12.0).color(TEXT_MUTED)).wrap());
                    });
                    ui.add_space(8.0);
                }
            });

            // Right: Thermal Guard Policy
            card_frame().show(&mut cols[1], |ui| {
                ui.label(RichText::new("Thermal Guard (Overrides Speed When Hot)").size(16.0).strong().color(ACCENT_AMBER));
                ui.add_space(10.0);

                let policies = [
                    (ThermalPolicy::Conservative, "Conservative", "Soft-throttle 62°C  •  Pause 68°C  •  Resume 62°C"),
                    (ThermalPolicy::Balanced, "Balanced (Recommended)", "Soft-throttle 65°C  •  Pause 72°C  •  Resume 66°C"),
                    (ThermalPolicy::Relaxed, "Relaxed", "Soft-throttle 70°C  •  Pause 76°C  •  Resume 70°C"),
                    (ThermalPolicy::Off, "Off", "Disable thermal overrides (not recommended on thin laptops)"),
                ];
                for (pol, title, desc) in policies {
                    let selected = st.thermal_policy == pol;
                    if ui.radio(selected, RichText::new(title).strong().size(14.0)).clicked() {
                        self.state.lock().unwrap().thermal_policy = pol;
                        self.persist_runtime_to_config();
                    }
                    ui.indent(format!("therm_desc_{}", title), |ui| {
                        ui.add(egui::Label::new(RichText::new(desc).size(12.0).color(TEXT_MUTED)).wrap());
                    });
                    ui.add_space(8.0);
                }
            });
        });

        ui.add_space(12.0);
        card_frame().show(ui, |ui| {
            let eff = match st.effective_speed() {
                Some((bw, tr)) => format!(
                    "Current Effective Speed: {} ({} transfer{})  —  Thermal State: {}",
                    if bw == "0" { "Uncapped" } else { bw },
                    tr,
                    if tr == 1 { "" } else { "s" },
                    st.thermal_override.label()
                ),
                None => format!("Current Effective Speed: PAUSED  —  {}", st.thermal_override.label()),
            };
            ui.label(RichText::new(eff).size(14.0).strong().color(ACCENT_EMERALD));
        });
    }

    fn render_settings_logs(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Settings & Live Activity Log").size(22.0).strong());
        ui.add_space(12.0);

        let cfg = self.cfg.lock().unwrap().clone();
        let startup_cmd = startup::get_startup_command();

        card_frame().show(ui, |ui| {
            ui.label(RichText::new("System Integration").size(15.0).strong());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let mut auto_start = startup_cmd.is_some();
                if ui.checkbox(&mut auto_start, "Start CloudStream automatically on login").changed() {
                    if auto_start {
                        match startup::enable_startup() {
                            Ok(c) => self.toast_msg = Some(format!("Startup enabled: {}", c)),
                            Err(e) => self.toast_msg = Some(format!("Startup error: {}", e)),
                        }
                    } else {
                        let _ = startup::disable_startup();
                        self.toast_msg = Some("Startup disabled.".into());
                    }
                }
                ui.add_space(16.0);
                if ui.button("Open cloudstream.toml").clicked() {
                    open_path_in_shell(&self.cfg_path.to_string_lossy());
                }
            });
            ui.add_space(8.0);
            ui.label(RichText::new(format!("rclone binary : {}", cfg.rclone.binary_path)).size(12.0).color(TEXT_MUTED));
            ui.label(RichText::new(format!("rclone.conf   : {}", cfg.rclone.config_path)).size(12.0).color(TEXT_MUTED));
            ui.label(
                RichText::new(format!(
                    "{} runtime: available={}",
                    winfsp::mount_engine_name(),
                    winfsp::is_winfsp_installed()
                ))
                .size(12.0)
                .color(TEXT_MUTED),
            );
            ui.label(RichText::new(format!("Config file   : {}", self.cfg_path.display())).size(12.0).color(TEXT_MUTED));
        });

        ui.add_space(12.0);

        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Live Activity Log (In-RAM Ring Buffer)").size(15.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Clear").clicked() {
                        self.state.lock().unwrap().logs.clear();
                    }
                });
            });
            ui.add_space(6.0);
            let logs: Vec<String> = self.state.lock().unwrap().logs.iter().cloned().collect();
            egui::ScrollArea::vertical().max_height(260.0).stick_to_bottom(true).show(ui, |ui| {
                if logs.is_empty() {
                    ui.label(RichText::new("No activity yet.").color(TEXT_MUTED));
                } else {
                    for line in logs {
                        ui.label(RichText::new(line).monospace().size(11.5).color(TEXT_PRIMARY));
                    }
                }
            });
        });
    }

    fn render_about(&mut self, ui: &mut egui::Ui) {
        let st = self.state.lock().unwrap().clone();
        let winfsp_ok = winfsp::is_winfsp_installed();

        // Hero Identity Card
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.image(egui::load::SizedTexture::new(
                    self.logo_tex.id(),
                    Vec2::splat(64.0),
                ));
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("CloudStream")
                                .size(24.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.add_space(8.0);
                        pill(ui, &format!("v{}", env!("CARGO_PKG_VERSION")), ACCENT_CYAN);
                        pill(ui, "Apache-2.0", ACCENT_EMERALD);
                        pill(ui, &platform_badge_label(), ACCENT_VIOLET);
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Lightweight, zero-bloat Rust cloud streaming, Smart Sync, and universal SSD Thermal Guard for Windows, Linux & macOS.")
                            .size(13.0)
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Copyright © 2026 Rahul Raj  •  Licensed under the Apache License, Version 2.0")
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
            });
        });

        ui.add_space(12.0);

        // Official Web Links & Resources
        card_frame().show(ui, |ui| {
            ui.label(RichText::new("Official Links & Documentation").size(15.0).strong());
            ui.add_space(4.0);
            ui.label(
                RichText::new("Open project resources, guides, release downloads, and issue tracking in your default browser.")
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.add_space(10.0);

            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("GitHub Repository  ↗")
                                .strong()
                                .color(Color32::BLACK),
                        )
                        .fill(ACCENT_CYAN)
                        .min_size(Vec2::new(165.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_REPO);
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("User Guide & Docs  ↗").size(13.0))
                            .min_size(Vec2::new(160.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_DOCS);
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Releases & Updates  ↗").size(13.0))
                            .min_size(Vec2::new(160.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_RELEASES);
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Report an Issue  ↗").size(13.0))
                            .min_size(Vec2::new(145.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_ISSUES);
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Apache-2.0 License  ↗").size(13.0))
                            .min_size(Vec2::new(155.0, 34.0)),
                    )
                    .clicked()
                {
                    open_path_in_shell(URL_LICENSE);
                }
            });

            ui.add_space(8.0);
            ui.label(
                RichText::new(URL_REPO)
                    .monospace()
                    .size(11.5)
                    .color(ACCENT_CYAN),
            );
        });

        ui.add_space(12.0);

        // Two-Column Bottom Row: Environment Diagnostics + Open-Source Credits
        ui.columns(2, |cols| {
            card_frame().show(&mut cols[0], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Environment & Diagnostics").size(15.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Copy Diagnostics").clicked() {
                            let therm_status = st
                                .latest_thermal
                                .as_ref()
                                .map(|r| r.compact_label())
                                .unwrap_or_else(|| "Standby / N/A".into());
                            let diag = format!(
                                "CloudStream: v{}\nOS/Arch: {} ({})\nrclone: {}\nWinFsp: {}\nSync Mode: {:?}\nPerformance: {}\nThermal Guard: {} ({})\nEngines: rcd={}, WinFsp={}, CFAPI={}",
                                env!("CARGO_PKG_VERSION"),
                                std::env::consts::OS,
                                std::env::consts::ARCH,
                                self.rclone_version,
                                if winfsp_ok { "Installed" } else { "Not installed" },
                                st.sync_mode,
                                st.performance.label(),
                                st.thermal_policy.label(),
                                therm_status,
                                st.rcd_online,
                                st.winfsp_mounted,
                                st.cfapi_connected,
                            );
                            ui.ctx().copy_text(diag);
                            self.toast_msg =
                                Some("Copied privacy-safe diagnostics summary to clipboard.".into());
                        }
                    });
                });
                ui.add_space(8.0);

                egui::Grid::new("about_env_grid")
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Version").size(12.0).color(TEXT_MUTED));
                        ui.label(
                            RichText::new(format!("CloudStream v{}", env!("CARGO_PKG_VERSION")))
                                .size(12.0)
                                .strong(),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Platform").size(12.0).color(TEXT_MUTED));
                        ui.label(
                            RichText::new(platform_badge_label())
                                .size(12.0),
                        );
                        ui.end_row();

                        ui.label(RichText::new("rclone Backend").size(12.0).color(TEXT_MUTED));
                        ui.label(RichText::new(&self.rclone_version).size(12.0));
                        ui.end_row();

                        ui.label(
                            RichText::new(format!("{} Runtime", winfsp::mount_engine_name()))
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                        ui.label(
                            RichText::new(if winfsp_ok { "Available" } else { "Not detected" })
                                .size(12.0)
                                .color(if winfsp_ok { ACCENT_EMERALD } else { ACCENT_AMBER }),
                        );
                        ui.end_row();

                        ui.label(RichText::new("SSD Telemetry").size(12.0).color(TEXT_MUTED));
                        let t_lbl = st
                            .latest_thermal
                            .as_ref()
                            .map(|r| format!("Active ({})", r.compact_label()))
                            .unwrap_or_else(|| "Standby (elevated helper optional)".into());
                        ui.label(RichText::new(t_lbl).size(12.0));
                        ui.end_row();
                    });
            });

            card_frame().show(&mut cols[1], |ui| {
                ui.label(RichText::new("Powered By & Credits").size(15.0).strong());
                ui.add_space(8.0);

                let credits = [
                    (
                        "rclone",
                        "MIT License — Unmodified external cloud transport (70+ providers)",
                        URL_RCLONE,
                    ),
                    (
                        "WinFsp",
                        "GPLv3 + FLOSS Exception — Optional runtime virtual drive driver",
                        URL_WINFSP,
                    ),
                    (
                        "egui / eframe",
                        "MIT / Apache-2.0 — Native Rust immediate-mode desktop GUI",
                        URL_EGUI,
                    ),
                ];

                for (name, desc, url) in credits {
                    ui.horizontal(|ui| {
                        let lbl = ui.add(
                            egui::Label::new(
                                RichText::new(format!("{}  ↗", name))
                                    .size(13.0)
                                    .strong()
                                    .color(ACCENT_CYAN),
                            )
                            .sense(Sense::click()),
                        );
                        if lbl.clicked() {
                            open_path_in_shell(url);
                        }
                        lbl.on_hover_cursor(egui::CursorIcon::PointingHand);
                    });
                    ui.label(RichText::new(desc).size(11.5).color(TEXT_MUTED));
                    ui.add_space(6.0);
                }
            });
        });
    }
}

/// Custom sidebar navigation button with active cyan left-accent bar and crisp vector icon.
fn draw_nav_item(ui: &mut egui::Ui, tab: Tab, label: &str, selected: bool) -> bool {
    let desired = Vec2::new(196.0, 36.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let hovered = resp.hovered();

    let bg = if selected {
        BG_NAV_ACTIVE
    } else if hovered {
        BG_NAV_HOVER
    } else {
        Color32::TRANSPARENT
    };

    let painter = ui.painter();
    painter.rect_filled(rect, Rounding::same(7.0), bg);

    if selected {
        let bar = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, rect.top() + 7.0),
            Pos2::new(rect.left() + 5.0, rect.bottom() - 7.0),
        );
        painter.rect_filled(bar, Rounding::same(2.0), ACCENT_CYAN);
    }

    let icon_col = if selected { ACCENT_CYAN } else { TEXT_MUTED };
    let text_col = if selected { TEXT_PRIMARY } else { Color32::from_rgb(203, 213, 225) };

    // Crisp 14x14 vector icon aligned inside the left side of the button
    let icon_center = Pos2::new(rect.left() + 21.0, rect.center().y);
    draw_tab_icon(painter, tab, icon_center, icon_col);

    painter.text(
        Pos2::new(rect.left() + 38.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        text_col,
    );

    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn draw_tab_icon(painter: &egui::Painter, tab: Tab, c: Pos2, col: Color32) {
    let st = Stroke::new(1.5_f32, col);
    match tab {
        Tab::Dashboard => {
            // 2x2 grid icon
            for (dx, dy) in [(-5.5, -5.5), (1.0, -5.5), (-5.5, 1.0), (1.0, 1.0)] {
                let r = Rect::from_min_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(4.5));
                painter.rect_stroke(r, Rounding::same(1.0), st);
            }
        }
        Tab::Telemetry => {
            // Pulse / waveform line
            let pts = vec![
                Pos2::new(c.x - 6.5, c.y + 2.0),
                Pos2::new(c.x - 3.0, c.y + 2.0),
                Pos2::new(c.x - 1.0, c.y - 4.5),
                Pos2::new(c.x + 1.5, c.y + 4.5),
                Pos2::new(c.x + 3.5, c.y - 1.0),
                Pos2::new(c.x + 6.5, c.y - 1.0),
            ];
            painter.add(egui::Shape::line(pts, st));
        }
        Tab::SmartSync => {
            // Two opposing sync arrows
            painter.line_segment([Pos2::new(c.x - 5.5, c.y - 2.5), Pos2::new(c.x + 5.5, c.y - 2.5)], st);
            painter.line_segment([Pos2::new(c.x + 2.5, c.y - 5.0), Pos2::new(c.x + 5.5, c.y - 2.5)], st);
            painter.line_segment([Pos2::new(c.x - 5.5, c.y + 2.5), Pos2::new(c.x + 5.5, c.y + 2.5)], st);
            painter.line_segment([Pos2::new(c.x - 2.5, c.y + 5.0), Pos2::new(c.x - 5.5, c.y + 2.5)], st);
        }
        Tab::PerformanceThermal => {
            // Shield / gauge silhouette
            let pts = vec![
                Pos2::new(c.x, c.y - 6.0),
                Pos2::new(c.x + 5.5, c.y - 3.5),
                Pos2::new(c.x + 4.5, c.y + 2.5),
                Pos2::new(c.x, c.y + 6.0),
                Pos2::new(c.x - 4.5, c.y + 2.5),
                Pos2::new(c.x - 5.5, c.y - 3.5),
                Pos2::new(c.x, c.y - 6.0),
            ];
            painter.add(egui::Shape::line(pts, st));
        }
        Tab::SettingsLogs => {
            // Horizontal sliders
            for (dy, knob_x) in [(-4.0, -2.0), (0.0, 2.5), (4.0, -1.0)] {
                painter.line_segment(
                    [Pos2::new(c.x - 6.0, c.y + dy), Pos2::new(c.x + 6.0, c.y + dy)],
                    Stroke::new(1.3_f32, col),
                );
                painter.circle_filled(Pos2::new(c.x + knob_x, c.y + dy), 2.0, col);
            }
        }
        Tab::About => {
            // Info circle ("i")
            painter.circle_stroke(c, 6.0, st);
            painter.circle_filled(Pos2::new(c.x, c.y - 2.6), 1.1, col);
            painter.line_segment([Pos2::new(c.x, c.y - 0.3), Pos2::new(c.x, c.y + 3.4)], st);
        }
    }
}

/// Custom zero-bloat vector line chart for SSD Peak/Controller & NAND temperatures with threshold guides.
fn draw_temp_chart(ui: &mut egui::Ui, samples: &[TelemetrySample], thresholds: Option<(i32, i32, i32)>) {
    let desired = Vec2::new(ui.available_width(), 170.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, Rounding::same(6.0), Color32::from_rgb(12, 18, 30));
    painter.rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, BORDER_SUBTLE));

    let min_t = 25.0f32;
    let max_t = 90.0f32;
    let map_y = |c: f32| -> f32 {
        let frac = ((c - min_t) / (max_t - min_t)).clamp(0.0, 1.0);
        rect.bottom() - 16.0 - frac * (rect.height() - 28.0)
    };

    // Grid lines
    for deg in [30, 45, 60, 75, 85] {
        let y = map_y(deg as f32);
        painter.line_segment(
            [Pos2::new(rect.left() + 34.0, y), Pos2::new(rect.right() - 8.0, y)],
            Stroke::new(0.6_f32, Color32::from_rgb(30, 41, 59)),
        );
        painter.text(
            Pos2::new(rect.left() + 6.0, y),
            egui::Align2::LEFT_CENTER,
            format!("{}°", deg),
            FontId::monospace(10.0),
            TEXT_MUTED,
        );
    }

    // Threshold guides
    if let Some((soft, pause, _)) = thresholds {
        let ys = map_y(soft as f32);
        let yp = map_y(pause as f32);
        painter.line_segment(
            [Pos2::new(rect.left() + 34.0, ys), Pos2::new(rect.right() - 8.0, ys)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(251, 191, 36, 130)),
        );
        painter.line_segment(
            [Pos2::new(rect.left() + 34.0, yp), Pos2::new(rect.right() - 8.0, yp)],
            Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(251, 113, 133, 160)),
        );
    }

    if samples.len() < 2 {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Enable 'Record Live History' above to plot SSD temperatures over time",
            FontId::proportional(12.5),
            TEXT_MUTED,
        );
        return;
    }

    let plot_left = rect.left() + 38.0;
    let plot_w = (rect.right() - 10.0 - plot_left).max(1.0);
    let step = plot_w / ((samples.len() - 1) as f32);

    let peak_pts: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, s)| Pos2::new(plot_left + i as f32 * step, map_y(s.peak_temp_c as f32)))
        .collect();
    let comp_pts: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, s)| Pos2::new(plot_left + i as f32 * step, map_y(s.composite_temp_c as f32)))
        .collect();

    painter.add(egui::Shape::line(comp_pts, Stroke::new(1.8_f32, ACCENT_CYAN)));
    painter.add(egui::Shape::line(peak_pts, Stroke::new(2.2_f32, ACCENT_AMBER)));

    // Hover crosshair tooltip
    if let Some(pos) = response.hover_pos() {
        let idx = (((pos.x - plot_left) / step).round() as isize)
            .clamp(0, (samples.len() - 1) as isize) as usize;
        let s = &samples[idx];
        let x = plot_left + idx as f32 * step;
        painter.line_segment(
            [Pos2::new(x, rect.top() + 4.0), Pos2::new(x, rect.bottom() - 4.0)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(241, 245, 249, 90)),
        );
        response.on_hover_text(format!(
            "{}\nPeak/Controller: {}°C  |  NAND: {}°C\nRead: {:.2} MB/s  |  Write: {:.2} MB/s",
            s.timestamp_utc.with_timezone(&Local).format("%H:%M:%S"),
            s.peak_temp_c,
            s.composite_temp_c,
            s.read_mb_s,
            s.write_mb_s
        ));
    }
}

/// Custom zero-bloat vector bar chart for SSD Read & Write throughput (MB/s).
fn draw_throughput_chart(ui: &mut egui::Ui, samples: &[TelemetrySample]) {
    let desired = Vec2::new(ui.available_width(), 120.0);
    let (rect, _response) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, Rounding::same(6.0), Color32::from_rgb(12, 18, 30));
    painter.rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, BORDER_SUBTLE));

    if samples.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No throughput samples recorded yet",
            FontId::proportional(12.0),
            TEXT_MUTED,
        );
        return;
    }

    let max_mb = samples
        .iter()
        .fold(10.0f64, |acc, s| acc.max(s.read_mb_s).max(s.write_mb_s))
        .max(10.0);

    let plot_left = rect.left() + 44.0;
    let plot_w = (rect.right() - 10.0 - plot_left).max(1.0);
    let plot_h = (rect.height() - 20.0).max(1.0);
    let base_y = rect.bottom() - 10.0;

    painter.text(
        Pos2::new(rect.left() + 6.0, rect.top() + 12.0),
        egui::Align2::LEFT_CENTER,
        format!("{:.0}M", max_mb),
        FontId::monospace(10.0),
        TEXT_MUTED,
    );
    painter.text(
        Pos2::new(rect.left() + 6.0, base_y),
        egui::Align2::LEFT_CENTER,
        "0M",
        FontId::monospace(10.0),
        TEXT_MUTED,
    );

    let bar_slot = (plot_w / (samples.len() as f32)).max(2.0);
    let bar_w = (bar_slot * 0.42).clamp(1.5, 8.0);

    for (i, s) in samples.iter().enumerate() {
        let x = plot_left + i as f32 * bar_slot;
        let rh = ((s.read_mb_s / max_mb) as f32 * plot_h).clamp(0.0, plot_h);
        let wh = ((s.write_mb_s / max_mb) as f32 * plot_h).clamp(0.0, plot_h);

        if rh > 0.5 {
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(x, base_y - rh), Pos2::new(x + bar_w, base_y)),
                Rounding::same(1.0),
                ACCENT_EMERALD,
            );
        }
        if wh > 0.5 {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x + bar_w + 1.0, base_y - wh),
                    Pos2::new(x + bar_w * 2.0 + 1.0, base_y),
                ),
                Rounding::same(1.0),
                ACCENT_VIOLET,
            );
        }
    }
}
